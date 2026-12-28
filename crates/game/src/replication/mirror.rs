//! Per-seat authoritative mirror of client actor state for full-map broadcast replication.
//!
//! Each seat maintains one [`ClientActorMirror`] inside its `tower_aggro::View`.
//! Every outbound declaration, inventory mutation, move-speed attribute change,
//! teleport, movement order, stop, and correction updates this mirror so that:
//! - All gameplay entities stream continuously across the full map (1:1 Official SEMC
//!   4.13.4 architecture) while `0x042B ModifyVisibility` and `0x03F2.visibility_mask[8]`
//!   authoritatively hide/reveal actors client-side with zero Enter-AoI `0x0409` snaps.
//! - Dead-reckoned prediction error gates protective `0x042E` micro-corrections
//!   (`0.6u..=5.0u`) and promotes abnormal `>5.0u` hero desyncs to `0x0409(0) + 0x042E`.

mod rise;

use super::slots::{
    point_move,
    tower_aggro::{View, hero_index},
};
use super::{Batch, VisibilityRow, messages::wire_id};
use halcyon_protocol::{
    ActorDeadBody, ActorResource, ActorRespawnBody, AttributeChange, BuffApplication, BuffChange,
    BuffDefinition, BuffMutation, BuffPrefix, BuffStack, ConsumeItemBody, DeathBody,
    EntitySpawnBody, Fields, ForcedMove, ForcedMoveMode, HeroDeathState, HeroSpawnBody, ImpactBody,
    ItemGrantBody, Message, MoveAndFaceBody, MoveToBody, Opcode, PositionBody, ResourceChange,
    ServerMoveBody, StopActorBody, TeleportToBody, VisibilityBody, ce::KnownQueue,
};
use halcyon_sim::emotes::{
    EMOTE_TAUNT_TICKS, EMOTE_TAUNT_VOICE_COOLDOWN_TICKS, EmoteEffect, EmoteSnapshot,
};
use halcyon_sim::{
    ActiveSimBuff, ActorShieldState, ForcedMoveKind, Kind, MoveSpeedSnapshot, Position,
    SimBuffKind, TICK_HZ, World,
};
use std::collections::HashMap;

/// `StatBlock.stat[18]` wire index for movement speed.
pub(crate) const MOVE_SPEED_ATTRIBUTE_INDEX: u8 = 18;
/// Flat move-speed modifier layer (`stat[18]` layer 1).
pub(crate) const MOVE_SPEED_FLAT_LAYER: u8 = 1;
/// Percentage move-speed modifier layer (`stat[18]` layer 2).
pub(crate) const MOVE_SPEED_PCT_LAYER: u8 = 2;
/// Minimum change in flat move speed (`u/s`) to trigger a live `0x041C` sync.
/// Tuned to emit on real tier transitions (boots/travel/buffs/zero-resets) rather than micro-decay.
const LIVE_SPEED_FLAT_EPSILON: f32 = 0.15;
/// Minimum change in percentage move speed to trigger a live `0x041C` sync.
const LIVE_SPEED_PCT_EPSILON: f32 = 0.02;
/// Strict epsilon used on Enter-AoI reconciliation or zero-reset.
const EXACT_SPEED_EPSILON: f32 = 1e-3;
/// A 0409 with this flag approaches the respawn pad while a death is pending.
pub(crate) const RESPAWN_APPROACH_FLAG: u8 = 1;
/// Minimum dead-reckoning drift (`u`) before sending a protective `0x042E` correction.
pub(crate) const PROTECTIVE_CORRECTION_MIN_DIST: f32 = 0.6;
/// Maximum drift (`u`) handled by `0x042E` smoothing; larger desyncs snap via `0x0409(0)`.
pub(crate) const PROTECTIVE_CORRECTION_MAX_DIST: f32 = 5.0;
/// Split a two-second Pursuit (up to 5.5 units of extra travel) at the
/// midpoint of the smoothing range. A preceding boosted leg can already
/// have consumed some of the available distance at the last checkpoint.
const PURSUIT_ANCHOR_DISTANCE: f32 =
    (PROTECTIVE_CORRECTION_MAX_DIST + PROTECTIVE_CORRECTION_MIN_DIST) * 0.5;

/// Official Recall (`Withdraw`) primary channel buff definition (`0x0019`).
const RECALL_BUFF_PRIMARY_DEF: u16 = 25;
/// Official Recall (`Withdraw`) secondary channel buff definition (`0x001A`).
const RECALL_BUFF_SECONDARY_DEF: u16 = 26;
/// Base instance namespace for per-hero Recall channel buffs (disjoint from `spawn_stage` `0x30_xxxx`).
const RECALL_BUFF_INSTANCE_BASE: u32 = 0x31_0000;

/// Stable per-hero `(def=25, def=26)` Recall channel buff instance IDs.
pub(crate) const fn recall_buff_instances(actor_id: u32) -> [u32; 2] {
    [
        RECALL_BUFF_INSTANCE_BASE + actor_id * 2,
        RECALL_BUFF_INSTANCE_BASE + actor_id * 2 + 1,
    ]
}

/// Resolves the hero's `Ability__Withdraw` selector index in its `AbilitySet`
/// (`default_basic_selector - 4`, verified across official captures: Kestrel=3, Catherine=3, Krul=5, Reza=9).
pub(crate) fn withdraw_selector(type_id: u16) -> Option<u8> {
    halcyon_data::hero_basic_attack_profile_by_raw(type_id)
        .and_then(|profile| profile.default_selector.checked_sub(4))
}

/// Encodes official Recall start cast + dual channel buffs (`0x0415` + `0x043E` def 25 & 26).
pub(crate) fn encode_recall_started_cast_and_buffs(
    actor_id: u32,
    type_id: u16,
    duration_ticks: u64,
    out: &mut Batch,
) {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return;
    }
    let wire_actor = u32::from(wire);
    if let Some(selector) = withdraw_selector(type_id) {
        out.push(Message::ability_target_used(wire_actor, u32::MAX, selector));
    }
    let duration_seconds = (duration_ticks as f32 / TICK_HZ as f32).max(0.5);
    let [inst_primary, inst_secondary] = recall_buff_instances(actor_id);
    for (instance, definition) in [
        (inst_primary, RECALL_BUFF_PRIMARY_DEF),
        (inst_secondary, RECALL_BUFF_SECONDARY_DEF),
    ] {
        let mut prefix = BuffPrefix::timed_self(
            wire_actor,
            instance,
            halcyon_protocol::BuffDefinition::Withdraw,
            duration_seconds,
        );
        prefix.definition = definition;
        if let Ok(msg) = (BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        })
        .to_message()
        {
            out.push(msg);
        }
    }
}

/// Encodes official Recall interruption cancellations (`0x0445` for both channel buff instances).
pub(crate) fn encode_recall_cancel_buffs(actor_id: u32, out: &mut Batch) {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return;
    }
    let wire_actor = u32::from(wire);
    for instance in recall_buff_instances(actor_id) {
        if let Ok(msg) = (BuffMutation {
            target: wire_actor,
            instance,
            change: BuffChange::Cancel,
            padding: &[],
        })
        .to_message()
        {
            out.push(msg);
        }
    }
}

/// First internal instance of the taunt buffs, two per taunt, below the minion
/// stat instances at `0x50_0000`.
const EMOTE_TAUNT_BUFF_INSTANCE_BASE: u32 = 0x34_0000;
const EMOTE_TAUNT_INSTANCE_PAIRS: u32 = 0x8_0000;

/// The animation and voice cooldown instances of one taunt.
const fn emote_taunt_buff_instances(application: u32) -> [u32; 2] {
    let first = EMOTE_TAUNT_BUFF_INSTANCE_BASE + application % EMOTE_TAUNT_INSTANCE_PAIRS * 2;
    [first, first + 1]
}

/// Share the encoded start across viewers, but consume each viewer's own path.
pub(crate) struct TauntStart {
    actor: u32,
    position: Position,
    was_moving: bool,
    pub(crate) messages: Batch,
}

impl TauntStart {
    pub(crate) fn new(
        world: &World,
        actor: u32,
        application: u32,
        voice: bool,
        was_moving: bool,
    ) -> Option<Self> {
        let index = world.entities.gameplay_index(actor)?;
        let mut messages = Vec::new();
        encode_emote_taunt_started(
            actor,
            world.entities[index].type_id,
            application,
            voice,
            &mut messages,
        );
        (!messages.is_empty()).then(|| Self {
            actor,
            position: world.entities.position(index),
            was_moving,
            messages,
        })
    }

    pub(crate) fn deliver(&self, world: &World, view: &mut View, stops: &mut Batch) {
        let had_path = view.movement.remove(self.actor);
        // ARAL spectators receive the immediate route through publish_aral,
        // outside the seat movement projector. Only bridge the pending step.
        let just_sent = view
            .mirror
            .actors
            .get(&self.actor)
            .and_then(|actor| actor.active_move)
            .is_some_and(|path| world.tick.saturating_sub(path.tick) <= 1);
        if (had_path || just_sent || self.was_moving)
            && view
                .mirror
                .try_emit_tracked_stop(self.actor, self.position, world.tick)
        {
            stops.push(point_move::stop(world, self.actor, self.position));
        }
        view.restore_emotes(&self.messages);
    }
}

pub(crate) fn interrupt_taunt(view: &mut View, actor: u32, application: u32, out: &mut Batch) {
    let [taunt, _] = emote_taunt_buff_instances(application);
    if let Some(index) = hero_index(actor)
        && view.emote_taunts[index] == Some(taunt)
    {
        view.emote_taunts[index] = None;
        encode_emote_taunt_interrupted(actor, application, out);
    }
}

/// `0415`, `043E`/41 and, unless the voice line is still cooling down, `043E`/42
/// (b98d3255 #10198..#10200). A taunt has no `0428`.
pub(crate) fn encode_emote_taunt_started(
    actor_id: u32,
    type_id: u16,
    application: u32,
    starts_voice_cooldown: bool,
    out: &mut Batch,
) {
    let wire = wire_id(actor_id);
    let Some(selector) = crate::abilities::catalog::emote_taunt_selector(type_id) else {
        return;
    };
    if wire == u16::MAX {
        return;
    }
    let actor = u32::from(wire);
    out.push(Message::ability_target_used(actor, u32::MAX, selector));
    append_emote_buffs(
        actor,
        EmoteSnapshot {
            animation: Some(EmoteEffect {
                application,
                remaining_ticks: EMOTE_TAUNT_TICKS,
            }),
            voice_cooldown: starts_voice_cooldown.then_some(EmoteEffect {
                application,
                remaining_ticks: EMOTE_TAUNT_VOICE_COOLDOWN_TICKS,
            }),
        },
        out,
    );
}

fn append_emote_buffs(actor: u32, snapshot: EmoteSnapshot, out: &mut Batch) {
    let animation = snapshot.animation.map(|effect| {
        let [instance, _] = emote_taunt_buff_instances(effect.application);
        (instance, BuffDefinition::EmoteTaunt, effect.remaining_ticks)
    });
    let voice = snapshot.voice_cooldown.map(|effect| {
        let [_, instance] = emote_taunt_buff_instances(effect.application);
        (
            instance,
            BuffDefinition::EmoteTauntVoCooldown,
            effect.remaining_ticks,
        )
    });
    for (instance, definition, ticks) in animation.into_iter().chain(voice) {
        out.extend(
            BuffApplication {
                prefix: BuffPrefix::timed_self(
                    actor,
                    instance,
                    definition,
                    ticks as f32 / TICK_HZ as f32,
                ),
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .ok(),
        );
    }
}

/// `0445` for the animation only. b98d3255 lets the voice cooldown run out.
pub(crate) fn encode_emote_taunt_interrupted(actor_id: u32, application: u32, out: &mut Batch) {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return;
    }
    let [taunt, _] = emote_taunt_buff_instances(application);
    out.extend(
        BuffMutation {
            target: u32::from(wire),
            instance: taunt,
            change: BuffChange::Cancel,
            padding: &[0; 6],
        }
        .to_message()
        .ok(),
    );
}

/// Encodes Recall completion and returns any cancellation to flush after landing heals.
/// In Solo Rise (c65272bb at 120.872s), only Withdraw (25) gets a timeout callback
/// before the finish effect and a cancellation later that tick. Its companion (26)
/// expires locally. A channel interrupt still cancels both without a callback.
pub(crate) fn encode_recall_complete(
    queue: Option<KnownQueue>,
    actor_id: u32,
    destination: Position,
    height: f32,
    out: &mut Batch,
) -> Option<Message> {
    const SOLO_RISE_LANDING_FLAG: u8 = 0;
    const DEFAULT_LANDING_FLAG: u8 = 1;

    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return None;
    }
    let wire_actor = u32::from(wire);
    let solo_rise = queue == Some(KnownQueue::SoloBots);
    let cleanup = solo_rise.then(|| {
        let timeout = BuffMutation {
            target: wire_actor,
            instance: recall_buff_instances(actor_id)[0],
            change: BuffChange::Timeout,
            padding: &[0; 6],
        };
        out.push(timeout.to_message().expect("fixed Withdraw timeout body"));
        BuffMutation {
            change: BuffChange::Cancel,
            ..timeout
        }
        .to_message()
        .expect("fixed Withdraw cancellation body")
    });
    let pos = [destination.x, height, destination.y];
    out.push(
        crate::abilities::hero_wire::packets::play_withdraw_finish_pfx(wire_actor, destination),
    );
    let flag = if solo_rise {
        SOLO_RISE_LANDING_FLAG
    } else {
        DEFAULT_LANDING_FLAG
    };
    out.push(Message::actor_relocation(wire_actor, pos, flag));
    cleanup
}

/// Permanent buff duration encoding (`-1.0` in IEEE-754 binary16).
const PERMANENT_BUFF_DURATION_BITS: u16 = 0xBC00;

/// Encodes one [`ActiveSimBuff`] into compact `0x043E` (plus `0x0443` stacks if `> 1`).
pub(crate) fn encode_active_sim_buff(buff: &ActiveSimBuff, out: &mut Batch) {
    let Some(definition) = crate::abilities::sim_buff_to_wire(buff.kind) else {
        return;
    };
    encode_buff_definition(buff, definition, out);
}

fn encode_buff_definition(buff: &ActiveSimBuff, definition: BuffDefinition, out: &mut Batch) {
    let target_wire = wire_id(buff.target);
    if target_wire == u16::MAX {
        return;
    }
    let source_wire = if buff.source == 0 {
        u32::MAX
    } else {
        let w = wire_id(buff.source);
        if w == u16::MAX {
            u32::from(target_wire)
        } else {
            u32::from(w)
        }
    };
    let target = u32::from(target_wire);
    if crate::abilities::hero_wire::alpha::is_overload(definition) {
        out.push(crate::abilities::hero_wire::alpha::overload_snapshot(
            target,
            buff.instance,
            definition,
            buff.remaining_seconds,
            buff.stacks,
        ));
        return;
    }
    let prefix = if buff.remaining_seconds < 0.0 || !buff.remaining_seconds.is_finite() {
        BuffPrefix {
            target,
            source: source_wire,
            duration_bits: PERMANENT_BUFF_DURATION_BITS,
            instance: buff.instance,
            definition: definition.as_raw(),
        }
    } else {
        let mut p = BuffPrefix::timed_self(
            target,
            buff.instance,
            definition,
            buff.remaining_seconds.max(0.05),
        );
        p.source = source_wire;
        p
    };
    if let Ok(msg) = (BuffApplication {
        prefix,
        extras: None,
        suffix: &[],
    })
    .to_message()
    {
        out.push(msg);
    }
    if buff.stacks > 1
        && let Ok(stack_msg) = (BuffStack {
            target,
            instance: buff.instance,
            count: buff.stacks,
            suffix: &[],
        })
        .to_message()
    {
        out.push(stack_msg);
    }
}

/// Encodes all live runtime [`ActiveSimBuff`]s on `actor_id` (excluding spawn-stage opening buffs)
/// with remaining durations for mid-match reconnect recovery.
pub(crate) fn append_active_sim_buffs_snapshot(
    world: &World,
    wire: &crate::abilities::AbilityWireState,
    actor_id: u32,
    out: &mut Batch,
) {
    append_allowed_buffs(world, wire, actor_id, |_| true, out);
}

/// Actors whose current state was actually declared on this connection.
/// Public roster placeholders are sufficient for naming a player on the
/// scoreboard, but they do not authorize another player's live effects.
/// Finalize after both hero and lane declarations so every source exists.
#[derive(Default)]
pub(crate) struct StatusSnapshot {
    targets: std::collections::BTreeSet<u32>,
    dead_sources: std::collections::BTreeSet<u32>,
}

impl StatusSnapshot {
    pub(crate) fn declare(&mut self, actor: u32) {
        self.targets.insert(actor);
    }

    /// Only a roster declaration in this opening can name a defeated caster.
    pub(crate) fn declare_dead_hero(&mut self, actor: u32) {
        self.dead_sources.insert(actor);
    }

    pub(crate) fn append(
        self,
        world: &World,
        wire: &crate::abilities::AbilityWireState,
        out: &mut Batch,
    ) {
        for &target in &self.targets {
            append_allowed_buffs(
                world,
                wire,
                target,
                |source| {
                    source == 0
                        || self.targets.contains(&source)
                        || self.dead_sources.contains(&source)
                },
                out,
            );
        }
    }

    /// Observer templates have no slot assignments. A full wave or a
    /// rejected declaration must suppress both the status and its stacks.
    pub(crate) fn append_registered(
        mut self,
        world: &World,
        wire: &crate::abilities::AbilityWireState,
        view: &mut crate::replication::slots::tower_aggro::View,
        out: &mut Batch,
    ) {
        if self.targets.is_empty() {
            return;
        }
        self.targets.retain(|&id| view.knows(id));
        self.dead_sources.retain(|&id| view.knows(id));
        let start = out.len();
        wire.resume_markers(world.tick, |id| self.targets.contains(&id), out);
        self.append(world, wire, out);
        view.restore_scene(world, &out[start..]);
    }
}

fn append_allowed_buffs(
    world: &World,
    wire: &crate::abilities::AbilityWireState,
    actor_id: u32,
    allowed: impl Fn(u32) -> bool,
    out: &mut Batch,
) {
    if allowed(actor_id) {
        append_emote_buffs(
            u32::from(wire_id(actor_id)),
            world.emote_snapshot(actor_id),
            out,
        );
    }
    if let Some(grant) = world.displacement(actor_id)
        && allowed(grant.source)
    {
        crate::abilities::hero_wire::displacement::statuses(
            actor_id,
            grant.source,
            grant.lock,
            grant.remaining_seconds,
            out,
        );
    }
    for mut buff in world.active_actor_buffs(actor_id) {
        if !allowed(buff.source)
            || matches!(
                buff.kind,
                SimBuffKind::SpawnStageMatchStartSpeedBoost
                    | SimBuffKind::BaptisteOrdainedTether
                    | SimBuffKind::SpawnStageRechargeAndSpeed
                    | SimBuffKind::SkyeTargetLock
            )
        {
            continue;
        }
        let Some(definition) =
            crate::abilities::hero_wire::resolve_sim_buff_for_actor(world, &mut buff)
        else {
            continue;
        };
        if buff.kind == SimBuffKind::FortifiedHealth {
            out.extend(wire.resume_fortification(world.tick, &buff));
            continue;
        }
        let definition = wire.resume_instance(world.tick, &mut buff, definition);
        encode_buff_definition(&buff, definition, out);
    }
}

/// The route used for interruption, keyframes and landing prediction must
/// use exactly the speed sent in 0403, including a heavily clipped slide.
fn slide_speed(origin: Position, destination: Position, speed: f32, duration: f32) -> f32 {
    if speed.is_finite() && speed > 0.1 {
        return speed;
    }
    let distance = (destination.x - origin.x).hypot(destination.y - origin.y);
    let seconds = if duration.is_finite() && duration > 0.01 {
        duration
    } else {
        0.25
    };
    (distance / seconds).max(6.)
}

/// One tick of a fast leap, so a cast sampled on either side of a tick still
/// counts as being on the announced path.
const LEAP_ANCHOR_TOLERANCE: f32 = 1.0;

/// Encodes a `CombatEvent::ForcedMove` into its wire displacement frame(s):
/// - `Dash` / `Knockback` / `Pull` -> `0x0403 AutoMoveTo`
/// - `Blink` -> `0x0409 TeleportTo(flag = 1)`
/// - `Bounce` -> `0x0402 AutoActorBounce` (plus `0x0403` if also displaced horizontally)
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_forced_move(
    world: &World,
    actor_id: u32,
    kind: ForcedMoveKind,
    origin: Position,
    destination: Position,
    speed: f32,
    height: f32,
    duration_seconds: f32,
    out: &mut Batch,
) {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return;
    }
    let actor = u32::from(wire);
    let safe_speed = slide_speed(origin, destination, speed, duration_seconds);
    match kind {
        ForcedMoveKind::Dash => {
            let mut point = super::messages::movement_point(world, destination);
            if world.is_aral_lane()
                && let Some(y) = world.dash_height(destination)
            {
                point[1] = y;
            }
            out.push(
                ForcedMove {
                    actor,
                    speed: safe_speed,
                    destination: point,
                    mode: ForcedMoveMode::Dash,
                }
                .encode_padded(),
            );
        }
        ForcedMoveKind::Knockback | ForcedMoveKind::Pull => {
            out.push(
                ForcedMove {
                    actor,
                    speed: safe_speed,
                    destination: super::messages::movement_point(world, destination),
                    mode: ForcedMoveMode::Knockback,
                }
                .encode_padded(),
            );
        }
        ForcedMoveKind::Portal => {
            // A portal can resolve before ordinary movement. The launch
            // suppresses this tick's walk order, so include that step in
            // the snap only if it is still the actor's final placement.
            let destination = world
                .entities
                .gameplay_index(actor_id)
                .and_then(|index| {
                    world
                        .entities
                        .walked_position(index, world.tick)
                        .filter(|&step| step == world.entities.position(index))
                })
                .unwrap_or(destination);
            out.push(Message::actor_relocation(
                actor,
                super::messages::movement_point(world, destination),
                0,
            ));
            out.push(Message::position(wire, destination.x, destination.y));
        }
        ForcedMoveKind::Blink => {
            out.push(Message::actor_relocation(
                actor,
                super::messages::movement_point(world, destination),
                1,
            ));
        }
        ForcedMoveKind::Bounce => {
            let h = if height.is_finite() && height > 0.0 {
                height
            } else {
                2.5
            };
            let dur = if duration_seconds.is_finite() && duration_seconds > 0.05 {
                duration_seconds
            } else {
                0.5
            };
            out.push(Message::actor_bounce(actor, h, dur));
            let dist = (destination.x - origin.x).hypot(destination.y - origin.y);
            if dist > 0.1 {
                out.push(
                    ForcedMove {
                        actor,
                        speed: safe_speed,
                        destination: super::messages::movement_point(world, destination),
                        mode: ForcedMoveMode::Knockback,
                    }
                    .encode_padded(),
                );
            }
        }
    }
}

// Distance inferred from a mirrored origin can be stale. Bound that estimate
// without shortening a declared control interval such as Malene's 1.5 s B2.
const MAX_INFERRED_FLIGHT_TICKS: u64 = 24;

fn forced_move_flight_ticks(
    origin: Position,
    destination: Position,
    speed: f32,
    duration_seconds: f32,
) -> u64 {
    let dist = (destination.x - origin.x).hypot(destination.y - origin.y);
    let declared = if duration_seconds.is_finite() && duration_seconds > 0.0 {
        (duration_seconds * TICK_HZ as f32).ceil() as u64
    } else {
        0
    };
    let inferred = if speed.is_finite() && speed > 0.1 && dist > 0.05 {
        ((dist / speed * TICK_HZ as f32).ceil() as u64).min(MAX_INFERRED_FLIGHT_TICKS)
    } else {
        0
    };
    declared.max(inferred).max(1)
}

fn is_field_pulse(def: BuffDefinition) -> bool {
    matches!(
        def,
        BuffDefinition::Slow
            | BuffDefinition::Cleanse
            | BuffDefinition::FlickerBSlow
            | BuffDefinition::KarasWindBlur
            | BuffDefinition::SamuelBStandingInDarkField
    )
}

fn is_slow(def: BuffDefinition) -> bool {
    use BuffDefinition::*;
    matches!(
        def,
        Slow | ItemFrostburnSlow
            | ItemPulseweaveSlow
            | RonaStandingOnRupturedGround
            | RingoAchillesShotSlow
            | AdagioArcaneFireSlow
            | SkaarfUltSlow
            | SkaarfGoopPoolSlow
            | SkaarfBurningGoopSlow
            | VoxSoundwaveSlow
            | BaronASlow
            | SkyeBarrageHit
            | SkyeVolleySlow
            | PhinnGroundSlamSlow
            | ReimFrostSlow
            | ReimCSlow
            | LyraHeavyAttackSlow
            | GwenSlow
            | GrumpjawABiteSlow
            | LyraBulwarkSlow
            | LorelaiSplashdownSlow
            | KineticA2Slow
            | InaraASlow
            | CaineASlow
            | KarasGustSlow
            | JouleRocketLeapSlow
            | KrulShadowsEmpowerMeSlow
            | KrulHellrazorSlow
            | AlphaSelfDestructSelfSlow
            | AlphaASlow
            | OzoBounceSlow
            | KenseiASlow
            | LeoBSlow
            | ShinBSlow
            | ArdanASlow
            | FortressSlow
            | FlickerBSlow
            | YatesCSlow
            | BaptisteACc
    )
}

/// Both a reconnect and a standalone seek must start from the same
/// layer as the next per-seat delta, including a charge held across death.
pub(crate) fn project_aral_charge(
    world: &World,
    index: usize,
    seat: usize,
    hero: &mut HeroSpawnBody,
) -> bool {
    if index != seat && matches!(world.ylva_charge_slow(index), Some((_, true))) {
        let speed = world.actor_move_speed_for_view(index, true);
        hero.move_speed_pct = speed.pct_amp;
        hero.move_speed_bonus = speed.flat_bonus + (speed.base - hero.move_speed);
        return true;
    }
    false
}

/// Represent each interval of a known linear ramp by its arithmetic mean, from
/// application through the final active tick. For d units/s lost per tick and an
/// interval of n ticks the worst prefix distance error is d*n²/(8*TICK_HZ).
/// The full interval integrates exactly. Other modifiers are sampled live.
pub(super) fn projected_flat_bonus(speed: MoveSpeedSnapshot, tick: u64) -> Option<f32> {
    const MAX_DRIFT: f32 = 0.1;
    let decay = speed.flat_decay?;
    if tick < decay.start || tick >= decay.until {
        return None;
    }
    let span = decay.until - decay.start;
    let slope = decay.amount / span as f32;
    let max_slope = slope * (1. + speed.pct_amp).max(1.);
    let limit = ((8. * MAX_DRIFT * TICK_HZ as f32 / max_slope).sqrt() as u64).max(1);
    let width = span.div_ceil(span.div_ceil(limit));
    let first = tick - (tick - decay.start) % width;
    let count = width.min(decay.until - first);
    if decay.runner_up > (decay.until - first - count + 1) as f32 * slope {
        return None;
    }
    let offset = (tick - first) as f32 - (count - 1) as f32 * 0.5;
    let bonus = speed.flat_bonus + offset * slope;
    if (speed.base + bonus) * (1. + speed.pct_amp).max(1.) > MoveSpeedSnapshot::MAX_HERO_SPEED {
        return None;
    }
    Some(bonus)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MirroredMove {
    pub(crate) destination: Position,
    pub(crate) target: Option<u32>,
    pub(crate) tick: u64,
    pub(crate) speed: f32,
}

/// Fields recovered from this connection's hero declaration and subsequent
/// messages. Prediction may advance last_known_pos even without a wire update.
#[derive(Clone, Debug)]
pub(crate) struct HeroPresentation {
    pub(crate) template: u32,
    pub(crate) skin: u32,
    pub(crate) team: u32,
    pub(crate) secondary: f32,
    max_secondary: f32,
    /// Fold and Blitz publish purchases before a level earned on the same tick.
    published_max_hp: f32,
    pub(crate) position: [f32; 3],
    /// Only 03F8 and 03F9 actually delivered to this seat establish a route.
    pub(crate) waypoint: Option<Position>,
    pub(crate) death: HeroDeathState,
    pub(crate) required: [u8; 8],
    pub(crate) mask: [u8; 8],
    pub(crate) aux: [u8; 8],
    /// Set only while a paired Solo Rise 0432 is waiting for its flush.
    pending_respawn_hp: Option<f32>,
}

impl HeroPresentation {
    /// Solo Rise c65272bb sends flat 0409 and 0432 pad coordinates, but the
    /// checkpoint retains elevation. ARAL supplies the actual pad height.
    fn place_at_respawn_pad(&mut self, [x, y, z]: [f32; 3]) {
        self.position = [x, if y == 0. { self.position[1] } else { y }, z];
        self.waypoint = None;
    }
}

#[derive(Clone, Copy, Debug)]
struct ForcedSlide {
    kind: ForcedMoveKind,
    origin: Position,
    destination: Position,
    start: u64,
    until_tick: u64,
    speed: f32,
    /// A dash can also publish a planar position at an exact simulation
    /// tick. Never derive that clock from a received 0403 alone.
    dash_ticks: u64,
    sent: Option<ForcedMove>,
}

#[derive(Clone, Debug)]
pub(crate) struct MirroredActor {
    pub(crate) slot: u8,
    pub(crate) is_hero: bool,
    pub(crate) is_summon: bool,
    pub(crate) hero: Option<HeroPresentation>,
    rise_unit: Option<Box<rise::RiseUnit>>,
    pub(crate) visible: bool,
    pub(crate) dead: bool,
    /// True iff this seat has observed `0x0430 ActorDeath` without a matching `0x0432 ActorRespawn`
    /// yet. `0x0431 ActorDead` never sets this flag because `libGameKindred.so` only releases the
    /// process-global `MinimapIcon` pool slot on `0x0430`.
    pub(crate) client_dead_via_0430: bool,
    pub(crate) last_known_hp: f32,
    /// Negative while this seat has no known energy balance.
    pub(crate) last_known_energy: f32,
    pub(crate) last_known_pos: Position,
    pub(crate) predicted_pos: Position,
    pub(crate) predicted_tick: u64,
    pub(crate) move_speed_base: f32,
    pub(crate) move_speed_flat: f32,
    pub(crate) move_speed_pct: f32,
    flat_decay_active: bool,
    // Pursuit can advertise only the armed attack, without its speed grant.
    pursuit_until: u64,
    pursuit_extra_distance: f32,
    pursuit_walk: f32,
    // Rally is a local, decaying speed grant. Its latest pulse can outlast sight.
    rally_speed: Option<u32>,
    // First short leg out of the fountain, as seen without local Homeguard.
    departure_walk: Option<Position>,
    pub(crate) inventory_instances: halcyon_protocol::ItemStacks,
    pub(crate) shields: ActorShieldState,
    /// Shield balance after every wire record so far. Frame assembly advances
    /// `shields` ahead of the batch, so 041E absorption needs its own copy.
    pub(crate) hp_shields: ActorShieldState,
    /// Last advertised expiry by instance. Explicit mutations retire entries.
    pub(crate) active_buffs: HashMap<u32, u64>,
    // A swallowed hero has no walk order. Fold projects this attachment
    // through the mirror instead of the Rise and Blitz contact stream.
    fold_devour: Option<u32>,
    lance_strafing: Option<u32>,
    pub(crate) rise_homeguard: Option<u32>,
    pub(crate) gwen_boomstick: Option<u32>,
    pub(crate) malene_dark_form: Option<u32>,
    // A timed attack buff can expire in fog before its explicit slot clears arrive.
    pub(crate) malene_attack: Option<(u32, BuffDefinition)>,
    // A grant alone does not install attack slots. Reconnect can send the
    // overrides later in the batch, after unrelated grants.
    pending_attack: Option<(u32, BuffDefinition)>,
    pub(crate) attack_override: Option<(u32, BuffDefinition)>,
    /// Actual grants survive loss of sight. Rechecking source visibility
    /// instead would slow a continuously connected client twice.
    field_and_slow_grants: Vec<(u32, u32, BuffDefinition, u64)>,
    pub(crate) active_move: Option<MirroredMove>,
    pub(crate) stopped_sent: bool,
    pub(crate) last_visible_tick: Option<u64>,
    pub(crate) forced_move_until_tick: Option<u64>,
    forced_move_dedup: Option<(ForcedMoveKind, u64)>,
    pub(crate) forced_move_dest: Option<Position>,
    slide: Option<ForcedSlide>,
    cast_origin: Option<(u64, Position, Position)>,
    /// Horizontal slides admitted on the current tick awaiting their emitted `0x0403`.
    pending_slides: Vec<ForcedSlide>,
    pub(crate) pending_release_position: bool,
    pub(crate) last_stop_tick: Option<u64>,
    pursuit_restart: Option<u64>,
    pub(crate) last_corr_tick: Option<u64>,
    last_lane_correction: Option<Position>,
}

impl MirroredActor {
    pub(crate) fn missing_recast_grant(&self, actor: u32, message: &Message) -> bool {
        let Ok(Fields::BuffApplication(app)) = message.fields() else {
            return false;
        };
        let grant = app.prefix;
        grant.target == actor
            && grant.source == actor
            && !self.active_buffs.contains_key(&grant.instance)
            && matches!(
                BuffDefinition::from_raw(grant.definition),
                Some(
                    BuffDefinition::InaraCHasDashAvailable
                        | BuffDefinition::VaryaBControl
                        | BuffDefinition::VaryaBComboASwapInIcon
                        | BuffDefinition::VaryaBComboAPressable
                        | BuffDefinition::VaryaBChargingFx
                        | BuffDefinition::VaryaBDoubleDash
                        | BuffDefinition::VaryaBMoveAvailable
                        | BuffDefinition::VaryaBMoveDefaultAvailable
                )
            )
    }

    // ARAL 00 #47715 still sends all 4.46 HP when less than one point
    // is missing. Clamp each published change before a later impact in
    // the same frame. Only the public maximum may be read through fog.
    fn cap_hero_hp(&mut self, id: u32, hp_cap_world: Option<&World>) {
        if self.is_hero
            && let Some(world) = hp_cap_world
            && let Some(index) = world.entities.gameplay_index(id)
        {
            self.last_known_hp = if self.dead {
                0.
            } else if world.entities[index].type_id == halcyon_data::EntityTemplate::Alpha.as_raw()
                && matches!(
                    world.alpha_reboot_timer(id),
                    Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                )
                && let Some((_, capacity)) = world.actor_alt_hp(id)
            {
                self.last_known_hp.min(capacity)
            } else {
                self.last_known_hp.min(world.entities.max_hp(index))
            };
        }
    }

    fn cap_hero_energy(&mut self, id: u32, world: Option<&World>) {
        if self.is_hero
            && let Some(world) = world
            && let Some(index) = world.entities.gameplay_index(id)
        {
            self.last_known_energy = self.last_known_energy.min(world.entities.max_energy(index));
        }
    }

    fn apply_hp_shield_resource(&mut self, change: &ResourceChange) {
        let value = match change.resource() {
            ActorResource::Barrier => &mut self.hp_shields.barrier,
            ActorResource::FortifiedHealth => &mut self.hp_shields.fortified_health,
            _ => return,
        };
        let balance = if change.set_mode != 0 {
            change.value
        } else {
            *value + change.value
        };
        *value = balance.max(0.0);
    }

    /// The operand includes damage taken by shields. Barrier absorbs first,
    /// then fortified health takes half of what is left.
    fn health_after_absorption(&mut self, operand: f32) -> f32 {
        if operand >= 0.0 {
            return operand;
        }
        let mut damage = -operand;
        let blocked = self.hp_shields.barrier.min(damage);
        self.hp_shields.barrier -= blocked;
        damage -= blocked;
        // The client never lets fortified health absorb more than the current HP.
        let fortified = self
            .hp_shields
            .fortified_health
            .min(self.last_known_hp.max(0.0))
            .min(damage * 0.5);
        self.hp_shields.fortified_health -= fortified;
        damage -= fortified;
        -damage
    }

    /// The ordinary mirror already holds the destination. A stun interrupt
    /// needs the point reached on this seat's actual 0403 instead.
    pub(crate) fn slide_position(&self, tick: u64) -> Option<Position> {
        let slide = self.slide?;
        let end = self.forced_move_dest?;
        if self.dead || tick >= self.forced_move_until_tick? {
            return None;
        }
        let step = slide.speed * tick.checked_sub(slide.start)? as f32 / TICK_HZ as f32;
        let dx = end.x - slide.origin.x;
        let dy = end.y - slide.origin.y;
        let distance = dx.hypot(dy);
        if step >= distance {
            return Some(end);
        }
        Some(Position {
            x: slide.origin.x + dx * (step / distance),
            y: slide.origin.y + dy * (step / distance),
        })
    }

    pub(crate) fn stage_cast_origin(&mut self, tick: u64, origin: Position, destination: Position) {
        if self.is_hero {
            self.cast_origin = Some((tick, origin, destination));
        }
    }

    /// A cast or an attack can release before a knockback lands. Only use
    /// this view's route if it owns the simulated endpoint. A launch admitted
    /// earlier in this tick is still waiting for the same batch to flush.
    pub(crate) fn knockback_position(&self, tick: u64, endpoint: Position) -> Option<Position> {
        if let Some((at, origin, end)) = self.cast_origin
            && at == tick
            && endpoint == end
        {
            return Some(origin);
        }
        let slide = self.slide?;
        if !self.is_hero
            || slide.kind != ForcedMoveKind::Knockback
            || self.forced_move_dest != Some(endpoint)
            || (slide.sent.is_none() && slide.start != tick)
        {
            return None;
        }
        self.slide_position(tick)
    }

    /// A leaping hero can cast before landing (Baron's Jump Jets). The leap
    /// already puts it at `point`, and a `0x042E` there would end the flight.
    pub(crate) fn leap_covers(&self, tick: u64, point: Position) -> bool {
        self.is_hero
            && self
                .slide
                .is_some_and(|slide| slide.kind == ForcedMoveKind::Bounce && slide.sent.is_some())
            && self.forced_move_dest != Some(point)
            && self
                .slide_position(tick)
                .is_some_and(|at| (at.x - point.x).hypot(at.y - point.y) <= LEAP_ANCHOR_TOLERANCE)
    }

    /// A basic attack released inside a delivered leap keeps its play on time
    /// and owes one position once the hero has landed.
    pub(crate) fn defer_leap_release(&mut self, tick: u64, point: Position) -> bool {
        if self.dead || !self.leap_covers(tick, point) {
            return false;
        }
        self.pending_release_position = true;
        true
    }

    /// A mid-flight contact can anchor either the delivered 0403 or the
    /// fixed-duration dash. Accept only the exact point at this tick. In
    /// particular a repeated correction from a previous tick is a redirect.
    fn follows_slide(&self, tick: u64, point: Position) -> bool {
        let Some(projected) = self.slide_position(tick) else {
            return false;
        };
        if projected == point {
            return true;
        }
        let (Some(slide), Some(goal)) = (self.slide, self.forced_move_dest) else {
            return false;
        };
        let elapsed = tick - slide.start;
        elapsed < slide.dash_ticks
            && slide.origin.timed_step(goal, elapsed, slide.dash_ticks) == point
    }

    /// A seek needs the original mode, terrain height and speed. Do not infer
    /// a path from a bare destination or from an unsent simulation event.
    pub(crate) fn slide_snapshot(&self, tick: u64) -> Option<(Position, ForcedMove)> {
        let motion = self.slide?.sent?;
        let current = self.slide_position(tick)?;
        (Some(current) != self.forced_move_dest).then_some((current, motion))
    }

    /// A leap's horizontal leg uses the knockback wire mode. Only the
    /// launch mirror can distinguish that leg from an actual knockback.
    pub(crate) fn sight_entry_motion(
        &self,
        tick: u64,
    ) -> Option<(Position, ForcedMove, ForcedMoveKind)> {
        let (point, motion) = self.slide_snapshot(tick)?;
        let kind = self.slide?.kind;
        match (kind, motion.mode) {
            (ForcedMoveKind::Dash, ForcedMoveMode::Dash)
            | (ForcedMoveKind::Bounce, ForcedMoveMode::Knockback) => Some((point, motion, kind)),
            _ => None,
        }
    }

    pub(crate) fn effective_speed(&self) -> f32 {
        (self.move_speed_base + self.move_speed_flat) * (1.0 + self.move_speed_pct)
    }

    // A short closing order after a long leg can finish before the next
    // correction. Give it a current origin. Longer legs must keep the
    // client's walk, including any distance covered by a local sprint.
    fn needs_turn_anchor(&self, position: Position, tick: u64) -> bool {
        const LONG_LEG_TICKS: u64 = 3 * TICK_HZ;
        self.active_move.is_some_and(|path| {
            path.tick == tick
                && path.target.is_none()
                && (path.destination.x - position.x).hypot(path.destination.y - position.y)
                    <= path.speed * ClientActorMirror::HERO_CORRECTION_MIN_TICKS as f32
                        / TICK_HZ as f32
        }) && self
            .last_corr_tick
            .is_some_and(|last| tick >= last + LONG_LEG_TICKS)
            && (position.x - self.last_known_pos.x).hypot(position.y - self.last_known_pos.y)
                > PROTECTIVE_CORRECTION_MAX_DIST
    }

    fn resumes_from_release(&self, point: Position, tick: u64) -> bool {
        let Some(path) = self.active_move else {
            return false;
        };
        let distance = (point.x - self.last_known_pos.x).hypot(point.y - self.last_known_pos.y);
        path.tick == tick
            && path.target.is_some()
            && (path.destination.x - point.x).hypot(path.destination.y - point.y)
                <= path.speed * ClientActorMirror::HERO_CORRECTION_MIN_TICKS as f32 / TICK_HZ as f32
            && self.last_corr_tick.is_some_and(|last| tick > last + 1)
            && self.predicted_pos == self.last_known_pos
            && distance > 0.
            && distance <= path.speed / TICK_HZ as f32 + 0.00001
    }

    fn has_rally_speed(&self, tick: u64) -> bool {
        self.rally_speed
            .and_then(|id| self.active_buffs.get(&id))
            .is_some_and(|&end| end > tick)
    }

    fn needs_pursuit_anchor(&self, position: Position, tick: u64) -> bool {
        let Some(last) = self.last_corr_tick else {
            return false;
        };
        if self.active_move.is_none()
            || self.last_stop_tick.is_some_and(|stop| stop > last)
            || tick < last + ClientActorMirror::HERO_CORRECTION_MIN_TICKS
        {
            return false;
        }
        let ordinary = self.effective_speed().max(0.) * (tick - last) as f32 / TICK_HZ as f32;
        let distance =
            (position.x - self.last_known_pos.x).hypot(position.y - self.last_known_pos.y);
        // Rally refreshes during a pursuit. A new target waypoint can
        // inherit a stale origin even when the old leg was predicted
        // perfectly at the locally boosted speed.
        let threshold = if self.has_rally_speed(tick)
            && self.active_move.is_some_and(|path| path.target.is_some())
        {
            PROTECTIVE_CORRECTION_MIN_DIST
        } else {
            PROTECTIVE_CORRECTION_MAX_DIST - PROTECTIVE_CORRECTION_MIN_DIST
        };
        distance - ordinary >= threshold
    }

    /// Dead-reckons the client's rendered position forward to `tick`.
    pub(crate) fn advance_prediction(&mut self, tick: u64) {
        if tick <= self.predicted_tick {
            return;
        }
        let dt_ticks = tick - self.predicted_tick;
        self.predicted_tick = tick;
        let Some(active) = self.active_move else {
            return;
        };
        // A hero's walk sample includes client-local slows and boosts. StatBlock
        // 18 alone can be faster than the walk (e.g. Grumpjaw's bite).
        let speed = if self.is_hero {
            active.speed
        } else {
            active.speed.max(self.effective_speed())
        };
        if speed <= 0.0 {
            return;
        }
        let step = speed * (dt_ticks as f32 / TICK_HZ as f32);
        let next = advance_towards(self.predicted_pos, active.destination, step);
        if let Some(origin) = self.departure_walk {
            let ordinary = self.effective_speed().max(0.) * dt_ticks as f32 / TICK_HZ as f32;
            self.departure_walk = Some(advance_towards(origin, active.destination, ordinary));
        }
        if tick < self.pursuit_until {
            // Bound the gap to a viewer advancing solely on the advertised
            // walk speed. A short waypoint cannot consume the whole step.
            let walked = (next.x - self.predicted_pos.x).hypot(next.y - self.predicted_pos.y);
            let ordinary = self.effective_speed().max(0.) * dt_ticks as f32 / TICK_HZ as f32;
            self.pursuit_extra_distance += (walked - ordinary).max(0.);
        }
        self.predicted_pos = next;
    }
}

fn advance_towards(origin: Position, destination: Position, step: f32) -> Position {
    let dx = destination.x - origin.x;
    let dy = destination.y - origin.y;
    let dist = dx.hypot(dy);
    if dist <= step || dist <= 1e-4 {
        return destination;
    }
    let ratio = step / dist;
    Position {
        x: origin.x + dx * ratio,
        y: origin.y + dy * ratio,
    }
}

/// Per-seat mirror of every actor currently declared on that connection.
#[derive(Default)]
pub(crate) struct ClientActorMirror {
    /// Owner's paid cast that must wait for a capped ARAL energy pulse
    /// in the current event plan, even if the owner is disconnected.
    pub(crate) after_energy_cap: Option<usize>,
    pub(crate) dash_after_portal: Option<usize>,
    actors: HashMap<u32, MirroredActor>,
    slots: HashMap<u8, u32>,
    // Presentation children use their own slot range and never enter actor reconciliation.
    child_slots: HashMap<u8, u32>,
}

impl ClientActorMirror {
    /// A charged indicator is indefinite on the wire. Losing sight cannot
    /// retire it, even when the finite charge control times out in fog.
    pub(crate) fn witnessed_charge_end(&self, source: u32, message: &Message) -> bool {
        use halcyon_sim::{SimBuffKind, sim_buff_instance};
        let Some(end) = message
            .buff_mutation()
            .filter(|_| message.is(Opcode::CancelBuff))
        else {
            return false;
        };
        end.target == u32::from(wire_id(source))
            && [
                SimBuffKind::AmaelCharged,
                SimBuffKind::YlvaCharged,
                SimBuffKind::ViolaTempestaReady,
                SimBuffKind::ViolaBallataReady,
                SimBuffKind::ViolaDissonanzaReady,
                SimBuffKind::ViolaLullabyReady,
            ]
            .iter()
            .any(|&kind| end.instance == sim_buff_instance(source, kind))
            && self
                .get(source)
                .is_some_and(|actor| actor.active_buffs.get(&end.instance) == Some(&u64::MAX))
    }

    /// End a witnessed slot before its next compact grant. An upgrade
    /// may have already cancelled its component in an earlier phase.
    pub(crate) fn close_replaced_grants(
        &self,
        tick: u64,
        frame: &mut super::SeatTickFrame,
        definitions: &[BuffDefinition],
    ) {
        let mut ended = Vec::new();
        for batch in [
            &mut frame.phase1_declare_aoi,
            &mut frame.phase2_movement,
            &mut frame.phase3_cast_launch,
            &mut frame.phase4_impacts_health,
            &mut frame.phase5_cleanup_clock,
        ] {
            let mut index = 0;
            while index < batch.len() {
                let message = &batch[index];
                index += 1;
                if matches!(
                    message.known_opcode(),
                    Some(Opcode::CancelBuff | Opcode::TimeoutBuff)
                ) && let Some(end) = message.buff_mutation()
                {
                    ended.push((end.target, end.instance));
                }
                if !message.is(Opcode::ApplyBuffCompact) {
                    continue;
                }
                let Ok(Fields::BuffApplication(app)) = message.fields() else {
                    continue;
                };
                let prefix = app.prefix;
                if !definitions
                    .iter()
                    .any(|def| def.as_raw() == prefix.definition)
                    || ended.contains(&(prefix.target, prefix.instance))
                {
                    continue;
                }
                // Crucible allocates the barrier and immunity together, with
                // consecutive effect IDs. Projection already observed this
                // fresh pair. Neither slot belongs to a previous activation.
                if prefix.definition == BuffDefinition::BlockDebuffs.as_raw()
                    && batch[..index - 1].iter().rev().take(2).any(|m| {
                        matches!(m.fields(), Ok(Fields::BuffApplication(prior))
                            if prior.prefix.definition == BuffDefinition::ItemReflexBlock.as_raw()
                            && prior.prefix.target == prefix.target
                            && prior.prefix.source == prefix.source
                            && prior.prefix.instance.checked_add(1) == Some(prefix.instance))
                    })
                {
                    continue;
                }
                let Some(actor) = prefix
                    .target
                    .checked_sub(u32::from(wire_id(0)))
                    .and_then(|id| self.get(id))
                else {
                    continue;
                };
                // Sight reconciliation has already observed its own
                // opening grants. They cannot retire an unseen predecessor.
                let pulse = actor
                    .field_and_slow_grants
                    .iter()
                    .find(|&&(id, _, def, _)| {
                        id == prefix.instance
                            && def.as_raw() == prefix.definition
                            && is_field_pulse(def)
                    });
                if pulse.is_some_and(|&(_, _, _, issued)| issued == tick) {
                    continue;
                }
                if let Some(&until) = actor.active_buffs.get(&prefix.instance)
                    && (until > tick
                        || (until == tick
                            && (prefix.duration() * TICK_HZ as f32).fract() > 0.
                            && pulse.is_some_and(|&(_, source, _, _)| source == prefix.source)))
                {
                    // A 0.150024 s pulse still occupies the slot at the
                    // start of its fourth step. Retire it before handing
                    // the slot back to the field on that same step.
                    let cancel = BuffMutation {
                        target: prefix.target,
                        instance: prefix.instance,
                        change: BuffChange::Cancel,
                        padding: &[0; 6],
                    }
                    .to_message()
                    .expect("fixed buff cancellation");
                    batch.insert(index - 1, cancel);
                    ended.push((prefix.target, prefix.instance));
                    index += 1;
                }
            }
        }
    }

    pub(crate) fn knows_child(&self, slot: u8, wire: u32) -> bool {
        self.child_slots.get(&slot) == Some(&wire)
    }

    pub(crate) fn child_declared(&self, slot: u8, actor: u32, pending: &[Message]) -> bool {
        self.knows_child(slot, actor) || Self::declares_child(pending, slot, actor)
    }

    pub(crate) fn declares_child(batch: &[Message], slot: u8, actor: u32) -> bool {
        batch.iter().any(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body)
                    .is_ok_and(|body| body.actor == actor && body.slot == slot)
        })
    }

    /// Observer batches do not pass through the player seat's frame flush.
    pub(crate) fn observe_child_lifecycle(&mut self, messages: &[Message]) {
        for m in messages {
            match m.known_opcode() {
                Some(Opcode::EntitySpawn) => self.observe_child_birth(m),
                Some(Opcode::DestroyEntity) => self.drop_child(m),
                _ => {}
            }
        }
    }

    fn observe_child_birth(&mut self, m: &Message) {
        if let Ok(spawn) = EntitySpawnBody::read_body(&m.body)
            && crate::replication::slots::actor_slots::CHILD_SLOT_RANGE.contains(&spawn.slot)
        {
            self.child_slots.insert(spawn.slot, spawn.actor);
        }
    }

    fn drop_child(&mut self, m: &Message) {
        if let Ok(body) = halcyon_protocol::DestroyEntityBody::read_exact_or_padded(&m.body) {
            self.child_slots.retain(|_, actor| *actor != body.actor);
        }
    }

    pub(crate) fn get(&self, actor_id: u32) -> Option<&MirroredActor> {
        self.actors.get(&actor_id)
    }

    pub(crate) fn has_active_recall(&self, actor_id: u32, tick: u64) -> bool {
        self.get(actor_id).is_some_and(|actor| {
            recall_buff_instances(actor_id).iter().any(|instance| {
                actor
                    .active_buffs
                    .get(instance)
                    .is_some_and(|&end| end > tick)
            })
        })
    }

    pub(crate) fn get_mut(&mut self, actor_id: u32) -> Option<&mut MirroredActor> {
        self.actors.get_mut(&actor_id)
    }

    #[cfg(test)]
    pub(crate) fn knows(&self, actor_id: u32) -> bool {
        self.actors.contains_key(&actor_id)
    }

    pub(crate) fn remove(&mut self, actor_id: u32) {
        if let Some(removed) = self.actors.remove(&actor_id)
            && self.slots.get(&removed.slot) == Some(&actor_id)
        {
            self.slots.remove(&removed.slot);
        }
    }

    /// Observes a single outbound declaration (`0x03F2` / `0x03F3`) and registers
    /// or refreshes its mirrored wire state.
    pub(crate) fn observe_declaration(&mut self, message: &Message, tick: u64, visible: bool) {
        match message.known_opcode() {
            Some(Opcode::HeroSpawn) => {
                let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&message.body) else {
                    return;
                };
                if spawn.slot > 199 || spawn.slot == 0 {
                    return;
                }
                let Some(id) = spawn.actor.checked_sub(1499) else {
                    return;
                };
                let pos = Position {
                    x: spawn.position[0],
                    y: spawn.position[2],
                };
                self.insert_declared(
                    id,
                    spawn.slot,
                    Some(HeroPresentation {
                        template: spawn.template,
                        skin: spawn.skin,
                        team: spawn.team,
                        secondary: spawn.alt_energy,
                        max_secondary: spawn.max_alt_energy + spawn.max_alt_energy_bonus,
                        published_max_hp: (spawn.max_hp + spawn.max_hp_bonus)
                            * (1. + spawn.max_hp_pct),
                        position: spawn.position,
                        waypoint: None,
                        death: spawn.death_state,
                        required: spawn.visibility_required,
                        mask: spawn.visibility_mask,
                        aux: spawn.visibility_aux,
                        pending_respawn_hp: None,
                    }),
                    pos,
                    spawn.move_speed,
                    spawn.move_speed_bonus,
                    spawn.move_speed_pct,
                    spawn.death_state != HeroDeathState::Alive || spawn.hp <= 0.0,
                    spawn.hp,
                    tick,
                    visible,
                );
                if let Some(actor) = self.actors.get_mut(&id) {
                    if let Ok(items) = spawn.inventory_stacks() {
                        actor.inventory_instances.extend(items);
                    }
                    actor.shields = ActorShieldState {
                        barrier: spawn.barrier,
                        fortified_health: spawn.fortified_health,
                    };
                    actor.hp_shields = actor.shields;
                    actor.last_known_energy = spawn.energy;
                }
            }
            Some(Opcode::EntitySpawn) => {
                let Ok(spawn) = EntitySpawnBody::read_body(&message.body) else {
                    return;
                };
                if crate::replication::slots::actor_slots::CHILD_SLOT_RANGE.contains(&spawn.slot) {
                    self.child_slots.insert(spawn.slot, spawn.actor);
                    return;
                }
                if spawn.slot >= crate::replication::slots::actor_slots::ACTOR_SLOTS {
                    return;
                }
                if spawn.slot == 0 && spawn.actor != 2000 {
                    return;
                }
                let Some(id) = spawn.actor.checked_sub(1499) else {
                    return;
                };
                let pos = Position {
                    x: spawn.position[0],
                    y: spawn.position[2],
                };
                self.insert_declared(
                    id,
                    spawn.slot,
                    None,
                    pos,
                    spawn.move_speed(),
                    spawn.move_speed_bonus(),
                    spawn.move_speed_pct(),
                    false,
                    spawn.hp,
                    tick,
                    visible,
                );
                if let Some(actor) = self.actors.get_mut(&id) {
                    actor.shields.barrier = spawn.barrier();
                    use halcyon_data::CombatChildTemplate;
                    actor.is_summon = matches!(
                        u16::try_from(spawn.template)
                            .ok()
                            .and_then(CombatChildTemplate::from_raw),
                        Some(
                            CombatChildTemplate::PetalMinion | CombatChildTemplate::FortressMinion
                        )
                    );
                    actor.hp_shields.barrier = spawn.barrier();
                }
                if let Some(unit) = rise::RiseUnit::declared(spawn)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.last_known_hp = unit.spawn.hp;
                    actor.rise_unit = Some(unit);
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_declared(
        &mut self,
        id: u32,
        slot: u8,
        hero: Option<HeroPresentation>,
        pos: Position,
        move_speed_base: f32,
        move_speed_flat: f32,
        move_speed_pct: f32,
        dead: bool,
        last_known_hp: f32,
        tick: u64,
        visible: bool,
    ) {
        if let Some(old_id) = self.slots.insert(slot, id)
            && old_id != id
        {
            self.actors.remove(&old_id);
        }
        if let Some(old) = self.actors.insert(
            id,
            MirroredActor {
                slot,
                is_hero: hero.is_some(),
                is_summon: false,
                hero,
                rise_unit: None,
                visible,
                dead,
                client_dead_via_0430: false,
                last_known_hp,
                last_known_energy: -1.0,
                last_known_pos: pos,
                predicted_pos: pos,
                predicted_tick: tick,
                move_speed_base,
                move_speed_flat,
                move_speed_pct,
                flat_decay_active: false,
                pursuit_until: 0,
                pursuit_extra_distance: 0.,
                pursuit_walk: 0.,
                rally_speed: None,
                departure_walk: None,
                inventory_instances: Default::default(),
                shields: ActorShieldState::default(),
                hp_shields: ActorShieldState::default(),
                active_buffs: HashMap::new(),
                fold_devour: None,
                lance_strafing: None,
                rise_homeguard: None,
                gwen_boomstick: None,
                malene_dark_form: None,
                malene_attack: None,
                pending_attack: None,
                attack_override: None,
                field_and_slow_grants: Vec::new(),
                active_move: None,
                stopped_sent: true,
                last_visible_tick: visible.then_some(tick),
                forced_move_until_tick: None,
                forced_move_dedup: None,
                forced_move_dest: None,
                slide: None,
                cast_origin: None,
                pending_slides: Vec::new(),
                pending_release_position: false,
                last_stop_tick: None,
                pursuit_restart: None,
                last_corr_tick: None,
                last_lane_correction: None,
            },
        ) && old.slot != slot
            && self.slots.get(&old.slot) == Some(&id)
        {
            self.slots.remove(&old.slot);
        }
    }

    /// Updates mirrored client state from any outbound gameplay message sent to this seat.
    pub(crate) fn observe_sent(&mut self, message: &Message, tick: u64) {
        self.observe_with_limits(message, tick, None);
    }

    fn observe_with_limits(&mut self, message: &Message, tick: u64, hp_cap_world: Option<&World>) {
        self.observe_with_limits_in_batch(message, tick, hp_cap_world, &[]);
    }

    fn observe_with_limits_in_batch(
        &mut self,
        message: &Message,
        tick: u64,
        hp_cap_world: Option<&World>,
        rest: &[Message],
    ) {
        match message.known_opcode() {
            Some(Opcode::HeroSpawn | Opcode::EntitySpawn) => {
                self.observe_declaration(message, tick, true);
            }
            Some(Opcode::DestroyEntity) => self.drop_child(message),
            Some(Opcode::ModifyVisibility) => {
                if let Ok(row) = VisibilityBody::read_body(&message.body)
                    && let Some(id) = row.actor.checked_sub(u32::from(wire_id(0)))
                    && let Some(actor) = self.actors.get_mut(&id)
                    && usize::from(row.index) < EntitySpawnBody::VISIBILITY_ALL_REQUIRED.len()
                {
                    let i = usize::from(row.index);
                    if let Some(hero) = &mut actor.hero {
                        hero.required[i] = row.state;
                        hero.mask[i] = row.masks[0];
                        hero.aux[i] = row.masks[1];
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.spawn.visibility_required[i] = row.state;
                        unit.spawn.visibility_mask[i] = row.masks[0];
                        unit.spawn.visibility_aux[i] = row.masks[1];
                    }
                }
            }
            Some(Opcode::ModifyActorAttribute) => {
                let Some(attr) = AttributeChange::read(message) else {
                    return;
                };
                let Some(id) = attr.actor.checked_sub(1499) else {
                    return;
                };
                let Some(actor) = self.actors.get_mut(&id) else {
                    return;
                };
                if attr.index == AttributeChange::MAX_ALT_ENERGY_INDEX
                    && let Some(hero) = &mut actor.hero
                {
                    hero.max_secondary = if attr.set_mode == 0 {
                        hero.max_secondary + attr.value
                    } else {
                        attr.value
                    };
                    hero.secondary = hero.secondary.min(hero.max_secondary);
                }
                // In c65272bb, actors 1515 and 1517 gain 150 current HP
                // between the 10s and 20s snapshots solely from this flat
                // item modifier. Purchases are observed once, before flush.
                let world_vitals = hp_cap_world.and_then(|world| {
                    let index = world.entities.gameplay_index(id)?;
                    Some(world.entities.vitals(index))
                });
                let health = halcyon_sim::NativeItemStat::Health;
                if attr.index == health.wire_index()
                    && attr.layer == health.layer()
                    && attr.set_mode == 0
                    && actor.is_hero
                {
                    let maximum = if hp_cap_world.is_some_and(|w| {
                        w.blitz_state().is_some() || w.halcyon_fold_state().is_some()
                    }) && let Some(hero) = &mut actor.hero
                        && hero.published_max_hp > 0.
                    {
                        hero.published_max_hp += attr.value;
                        Some(hero.published_max_hp)
                    } else {
                        let later = later_attribute_delta(rest, attr.actor, attr.index, attr.layer);
                        world_vitals.map(|v| v.max_hp - later)
                    };
                    if actor.last_known_hp > 0.0 {
                        actor.last_known_hp =
                            resized_pool(actor.last_known_hp, attr.value, maximum);
                    }
                }
                let energy = halcyon_sim::NativeItemStat::Energy;
                if attr.index == energy.wire_index()
                    && attr.layer == energy.layer()
                    && attr.set_mode == 0
                    && actor.is_hero
                    && !actor.dead
                    && actor.last_known_energy >= 0.0
                {
                    let later = later_attribute_delta(rest, attr.actor, attr.index, attr.layer);
                    actor.last_known_energy = resized_pool(
                        actor.last_known_energy,
                        attr.value,
                        world_vitals.map(|v| v.max_energy - later),
                    );
                }
                if attr.index != MOVE_SPEED_ATTRIBUTE_INDEX {
                    return;
                }
                let set = attr.set_mode != 0;
                match attr.layer {
                    0 => {
                        actor.move_speed_base = if set {
                            attr.value
                        } else {
                            actor.move_speed_base + attr.value
                        };
                    }
                    MOVE_SPEED_FLAT_LAYER => {
                        actor.move_speed_flat = if set {
                            attr.value
                        } else {
                            actor.move_speed_flat + attr.value
                        };
                    }
                    MOVE_SPEED_PCT_LAYER => {
                        actor.move_speed_pct = if set {
                            attr.value
                        } else {
                            actor.move_speed_pct + attr.value
                        };
                    }
                    _ => {}
                }
            }
            Some(Opcode::ItemGrant) => {
                if let Ok((body, _)) = ItemGrantBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    body.apply_to(&mut actor.inventory_instances);
                }
            }
            Some(Opcode::ItemActivated) => {
                if let Some((wire, instance)) = message.self_targeted_item()
                    && let Some(id) = wire.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    halcyon_protocol::ItemStack::consume_self_targeted(
                        &mut actor.inventory_instances,
                        instance,
                    );
                }
            }
            Some(Opcode::ConsumeItem) => {
                if let Ok((body, _)) = ConsumeItemBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    body.apply_to(&mut actor.inventory_instances);
                }
            }
            Some(Opcode::TeleportTo) => {
                if let Ok((body, _)) = TeleportToBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let pos = Position {
                        x: body.position[0],
                        y: body.position[2],
                    };
                    if let Some(hero) = &mut actor.hero {
                        if actor.client_dead_via_0430 && body.flag == RESPAWN_APPROACH_FLAG {
                            hero.place_at_respawn_pad(body.position);
                        } else {
                            hero.position = body.position;
                            hero.waypoint = None;
                        }
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.place(pos);
                    }
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.pending_release_position = false;
                    actor.active_move = None;
                    actor.slide = None;
                    actor.stopped_sent = false;
                }
            }
            Some(Opcode::MoveToCorrection) => {
                if let Ok(body) = PositionBody::read_body(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let pos = Position {
                        x: body.x,
                        y: body.y,
                    };
                    // The 042E after a delivered 0403 can repeat its launch
                    // point, including on both sides of an Amael bounce.
                    // Keep the landing prediction and the live slide. A
                    // different correction really does replace the route.
                    let on_slide = actor.follows_slide(tick, pos);
                    if !on_slide {
                        actor.slide = None;
                    }
                    if !on_slide || actor.slide.is_none_or(|s| s.sent.is_none()) {
                        if let Some(hero) = &mut actor.hero {
                            hero.position[0] = body.x;
                            hero.position[2] = body.y;
                        } else if let Some(unit) = &mut actor.rise_unit {
                            unit.correct(tick, pos);
                        }
                        actor.last_known_pos = pos;
                        actor.predicted_pos = pos;
                        actor.predicted_tick = tick;
                    }
                    actor.last_corr_tick = Some(tick);
                    actor.pursuit_extra_distance = 0.;
                    actor.pursuit_walk = 0.;
                    if actor.departure_walk.is_some() {
                        actor.departure_walk = Some(pos);
                    }
                    actor.pending_release_position = false;
                }
            }
            // An orbit is driven by its center, with no walking order of
            // its own. Keep replay locomotion from stopping the owner at
            // an intermediate point when a seek crosses the attachment.
            Some(Opcode::AutoOrbit | Opcode::CancelAutoOrbit) => {
                use halcyon_protocol::OrbitAction;
                match message.orbit_action() {
                    Some(OrbitAction::Start { actor, .. }) => {
                        if let Some(sent) = actor
                            .checked_sub(u32::from(wire_id(0)))
                            .and_then(|id| self.get_mut(id))
                        {
                            sent.active_move = None;
                            sent.slide = None;
                            sent.pending_slides.clear();
                            sent.forced_move_until_tick = Some(u64::MAX);
                            sent.forced_move_dest = None;
                            sent.forced_move_dedup = None;
                        }
                    }
                    Some(OrbitAction::Cancel {
                        actor, position, ..
                    }) => {
                        if let Some(sent) = actor
                            .checked_sub(u32::from(wire_id(0)))
                            .and_then(|id| self.get_mut(id))
                            && sent.forced_move_until_tick == Some(u64::MAX)
                        {
                            sent.forced_move_until_tick = None;
                            sent.last_known_pos = Position {
                                x: f32::from_bits(position.x_bits),
                                y: f32::from_bits(position.z_bits),
                            };
                            sent.predicted_pos = sent.last_known_pos;
                            sent.predicted_tick = tick;
                        }
                    }
                    None => {}
                }
            }
            Some(Opcode::StopActor) => {
                if let Ok((body, _)) = StopActorBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let pos = Position {
                        x: body.values[0],
                        y: body.values[2],
                    };
                    if let Some(hero) = &mut actor.hero {
                        hero.position = body.values;
                        hero.waypoint = None;
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.place(pos);
                    }
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
                    if actor.slide.is_none_or(|s| s.start < tick) {
                        actor.slide = None;
                    }
                    actor.stopped_sent = true;
                }
            }
            Some(Opcode::AutoMoveTo) => {
                if let Some(body) = message.forced_move()
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let pos = Position {
                        x: body.destination[0],
                        y: body.destination[2],
                    };
                    if let Some(hero) = &mut actor.hero {
                        hero.position = body.destination;
                        hero.waypoint = None;
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.place(pos);
                    }
                    // A 0403 contains no origin. Match against the simulation
                    // slides admitted on this tick so a second same-tick 0403
                    // does not lose its route when the earlier 0403 flushes first.
                    actor.pending_slides.retain(|slide| slide.start == tick);
                    let matched = actor
                        .pending_slides
                        .iter()
                        .position(|slide| slide.destination == pos && slide.speed == body.speed)
                        .map(|idx| actor.pending_slides.remove(idx));
                    actor.slide = matched.map(|mut slide| {
                        slide.sent = Some(body);
                        slide
                    });
                    let until = if let Some(slide) = actor.slide {
                        slide.until_tick
                    } else {
                        let flight_ticks =
                            forced_move_flight_ticks(actor.last_known_pos, pos, body.speed, 0.0);
                        let inferred = tick + flight_ticks;
                        actor
                            .forced_move_until_tick
                            .map_or(inferred, |u| u.max(inferred))
                    };
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
                    actor.forced_move_until_tick = Some(until);
                    actor.forced_move_dest = Some(pos);
                    actor.stopped_sent = false;
                    // A delivered slide supersedes the preceding walk stop.
                    // Replaying that stop on a deferred cast would interrupt
                    // the slide at its endpoint before the cast's anchor.
                    if actor.last_stop_tick.is_some_and(|stop| stop < tick) {
                        actor.last_stop_tick = None;
                    }
                }
            }
            Some(Opcode::MoveTo) => {
                if let Ok(body) = MoveToBody::read_body(&message.body)
                    && let Some(&id) = self.slots.get(&body.selector)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let destination = Position {
                        x: body.x,
                        y: body.y,
                    };
                    if let Some(hero) = &mut actor.hero {
                        hero.waypoint = Some(destination);
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.walk(tick, destination);
                    }
                    actor.advance_prediction(tick);
                    let speed = actor
                        .active_move
                        .filter(|m| m.tick == tick)
                        .map_or_else(|| actor.effective_speed(), |m| m.speed);
                    actor.slide = None;
                    actor.active_move = Some(MirroredMove {
                        destination,
                        target: None,
                        tick,
                        speed,
                    });
                    actor.stopped_sent = false;
                }
            }
            Some(Opcode::MoveToServerAuthoritative) => {
                if let Ok((body, _)) = ServerMoveBody::read_with_padding(&message.body)
                    && let Some(&id) = self.slots.get(&body.selector)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let destination = Position {
                        x: body.values[0],
                        y: body.values[2],
                    };
                    if let Some(hero) = &mut actor.hero {
                        hero.waypoint = Some(destination);
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.walk(tick, destination);
                    }
                    actor.advance_prediction(tick);
                    let (speed, target) = actor
                        .active_move
                        .filter(|m| m.tick == tick)
                        .map_or((actor.effective_speed(), None), |m| (m.speed, m.target));
                    actor.slide = None;
                    actor.active_move = Some(MirroredMove {
                        destination,
                        target,
                        tick,
                        speed,
                    });
                    actor.stopped_sent = false;
                }
            }
            Some(Opcode::ActorRespawn) => {
                if let Ok((body, _)) = ActorRespawnBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let pos = Position {
                        x: body.position[0],
                        y: body.position[2],
                    };
                    actor.last_known_hp = -1.0;
                    // Respawning refills energy without its own record.
                    actor.last_known_energy = if actor.is_hero
                        && let Some(world) = hp_cap_world
                        && let Some(index) = world.entities.gameplay_index(id)
                    {
                        world.entities.max_energy(index)
                    } else {
                        -1.0
                    };
                    if let Some(hero) = &mut actor.hero {
                        hero.place_at_respawn_pad(body.position);
                        hero.death = HeroDeathState::Alive;
                        if let Some(hp) = hero.pending_respawn_hp.take() {
                            actor.last_known_hp = hp;
                        }
                    }
                    actor.dead = false;
                    actor.client_dead_via_0430 = false;
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
                    actor.stopped_sent = true;
                    actor.forced_move_until_tick = Some(tick + 1);
                    actor.slide = None;
                    actor.pending_slides.clear();
                    actor.forced_move_dedup = None;
                    actor.pending_release_position = false;
                    actor.forced_move_dest = Some(pos);
                }
            }
            Some(Opcode::ActorDeath) => {
                if let Ok(body) = DeathBody::read_body(&message.body)
                    && let Some(id) = body.victim.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    if let Some(hero) = &mut actor.hero {
                        hero.waypoint = None;
                        hero.death = HeroDeathState::Dead;
                    } else if let Some(unit) = &mut actor.rise_unit {
                        unit.fall(tick);
                    }
                    actor.dead = true;
                    actor.slide = None;
                    actor.pending_slides.clear();
                    actor.pending_release_position = false;
                    actor.client_dead_via_0430 = true;
                    actor.last_known_hp = 0.0;
                    actor.active_move = None;
                    actor.stopped_sent = true;
                    // Equipment survives death. Preserve the witnessed Travel Boots
                    // controller so an upgrade after respawn can retire it.
                    let boots = crate::modes::scene::spawn_stage::periodic_instance(
                        BuffDefinition::ItemTravelBoots,
                        id,
                    );
                    // The scene's Travel controller is also restored by a seek
                    // between respawn and the first boot purchase.
                    let travel = crate::modes::scene::spawn_stage::periodic_instance(
                        BuffDefinition::ItemTravel,
                        id,
                    );
                    actor
                        .active_buffs
                        .retain(|&instance, _| instance == boots || instance == travel);
                    actor.fold_devour = None;
                    actor.lance_strafing = None;
                    actor.rise_homeguard = None;
                    actor.gwen_boomstick = None;
                    actor.malene_dark_form = None;
                    actor.malene_attack = None;
                    actor.pending_attack = None;
                    actor.field_and_slow_grants.clear();
                    actor.shields = ActorShieldState::default();
                    actor.hp_shields = ActorShieldState::default();
                }
            }
            Some(Opcode::ActorDead) => {
                if let Ok((body, _)) = ActorDeadBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    // `0x0431 ActorDead` never releases the client's MinimapIcon slot;
                    // intentionally leave `client_dead_via_0430` unchanged.
                    if let Some(hero) = &mut actor.hero
                        && hero.death == HeroDeathState::Dead
                    {
                        hero.death = HeroDeathState::CorpseOrPending;
                    }
                    for instance in recall_buff_instances(id) {
                        actor.active_buffs.remove(&instance);
                    }
                    if let Some(instance) = actor.gwen_boomstick.take() {
                        actor.active_buffs.remove(&instance);
                    }
                    if let Some(instance) = actor.malene_dark_form.take() {
                        actor.active_buffs.remove(&instance);
                    }
                    if let Some((instance, _)) = actor.malene_attack.take() {
                        actor.active_buffs.remove(&instance);
                    }
                    actor.dead = true;
                    actor.slide = None;
                    actor.pending_slides.clear();
                    actor.last_known_hp = 0.0;
                    actor.hp_shields = ActorShieldState::default();
                    actor.active_move = None;
                    actor.stopped_sent = true;
                }
            }
            Some(Opcode::ModifyActorResource) => {
                if let Some(change) = ResourceChange::read(message)
                    && let Some(id) = change.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.apply_hp_shield_resource(&change);
                    let value = match change.resource() {
                        // ARAL 04 #62200..67222. An out-of-combat pulse
                        // on a dead hero leaves the corpse at zero until 0432.
                        ActorResource::Hp | ActorResource::Energy
                            if actor.dead && actor.hero.is_some() && change.set_mode == 0 =>
                        {
                            return;
                        }
                        ActorResource::Hp => &mut actor.last_known_hp,
                        ActorResource::Energy => &mut actor.last_known_energy,
                        ActorResource::SecondaryResource => {
                            if let Some(hero) = &mut actor.hero {
                                // Stamina pulses continue even at capacity.
                                hero.secondary = if change.set_mode == 0 {
                                    (hero.secondary + change.value)
                                        .max(0.)
                                        .min(hero.max_secondary)
                                } else {
                                    change.value
                                };
                            }
                            return;
                        }
                        ActorResource::Barrier => &mut actor.shields.barrier,
                        ActorResource::FortifiedHealth => &mut actor.shields.fortified_health,
                        _ => return,
                    };
                    if matches!(change.resource(), ActorResource::Hp)
                        && change.set_mode != 0
                        && change.value < 0.0
                        && hp_cap_world.is_some_and(|w| w.actor_alt_hp(id).is_some())
                    {
                        return;
                    }
                    if change.set_mode != 0 {
                        *value = change.value;
                    } else if *value >= 0.0 {
                        *value = (*value + change.value).max(0.0);
                    }
                    match change.resource() {
                        ActorResource::Hp => actor.cap_hero_hp(id, hp_cap_world),
                        ActorResource::Energy => actor.cap_hero_energy(id, hp_cap_world),
                        _ => {}
                    }
                }
            }
            Some(Opcode::ActorUndead) => {
                // Blitz reconciles after this frame. Start at the reboot capacity
                // so subsequent hits are counted once, before computing the delta.
                if let Some(world) = hp_cap_world
                    && let Ok(body) =
                        halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&message.body)
                    && let Some(id) = body.actor.checked_sub(u32::from(wire_id(0)))
                    && let Some((_, capacity)) = world.actor_alt_hp(id)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.last_known_hp = capacity;
                }
            }
            Some(Opcode::HealthImpact) => {
                if let Ok(impact) = ImpactBody::read_body(&message.body)
                    && let Some(id) = impact.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                    && actor.last_known_hp >= 0.0
                    // The client drops an impact on an empty bar.
                    && !(actor.is_hero && actor.last_known_hp == 0.0)
                {
                    let delta = actor.health_after_absorption(impact.operand);
                    actor.last_known_hp = (actor.last_known_hp + delta).max(0.0);
                    actor.cap_hero_hp(id, hp_cap_world);
                }
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                if let Ok(Fields::BuffApplication(buff)) = message.fields()
                    && !super::baptiste::fragment(&buff)
                    && let Some(id) = buff.prefix.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    let seconds = buff.prefix.duration();
                    let definition = BuffDefinition::from_raw(buff.prefix.definition);
                    // Field clocks also apply to a caster standing in his own
                    // field and to creeps slowed while the caster is in fog.
                    // A reveal on step three must extend the witnessed timer.
                    let tracked = definition.filter(|&def| {
                        (actor.is_hero && (is_slow(def) || def == BuffDefinition::Cleanse))
                            || matches!(
                                def,
                                BuffDefinition::SamuelBStandingInDarkField
                                    | BuffDefinition::FlickerBSlow
                                    | BuffDefinition::KarasWindBlur
                            )
                    });
                    let until = if seconds.is_finite() && seconds > 0. {
                        // Match buff_clock's advertised timer. A half-float
                        // 0.15s field grant lasts 0.150024s, so it is still
                        // present at tick three and renewed at tick four.
                        let ticks = seconds * TICK_HZ as f32;
                        tick.saturating_add(if tracked.is_some()
                            || definition == Some(BuffDefinition::GwenPerkTimer)
                        {
                            ticks.ceil()
                        } else {
                            ticks.round()
                        } as u64)
                    } else {
                        u64::MAX
                    };
                    if let Some(unit) = &mut actor.rise_unit
                        && buff.prefix.target == buff.prefix.source
                        && buff.prefix.definition == BuffDefinition::Revealed.as_raw()
                        && buff.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
                    {
                        unit.revealed_until = until;
                    }
                    match definition {
                        Some(BuffDefinition::GrumpjawEaten)
                            if hp_cap_world.is_some_and(|w| w.halcyon_fold_state().is_some()) =>
                        {
                            actor.fold_devour = Some(buff.prefix.instance);
                        }
                        Some(BuffDefinition::CatherineMercilessPursuitSpeed) => {
                            actor.pursuit_until = 0;
                        }
                        Some(BuffDefinition::InaraCSpeedBoost) => {
                            actor.rally_speed = Some(buff.prefix.instance);
                        }
                        Some(BuffDefinition::LanceCircleStrafing) => {
                            // Refreshes extend the first grant this connection
                            // saw, even after its original deadline.
                            if let Some(instance) = actor.lance_strafing
                                && let Some(end) = actor.active_buffs.get_mut(&instance)
                                && *end > tick
                            {
                                *end = until;
                            } else {
                                actor.lance_strafing = Some(buff.prefix.instance);
                            }
                        }
                        Some(BuffDefinition::SpawnStageMidMatchSpeedBoost) => {
                            actor.rise_homeguard = Some(buff.prefix.instance);
                        }
                        Some(BuffDefinition::GwenPerkReady) => {
                            actor.gwen_boomstick = Some(buff.prefix.instance);
                        }
                        Some(BuffDefinition::MaleneDarkForm) => {
                            actor.malene_dark_form = Some(buff.prefix.instance);
                        }
                        Some(
                            def @ (BuffDefinition::MaleneLightEmpAttack
                            | BuffDefinition::MaleneDarkEmpAttack),
                        ) => {
                            actor.malene_attack = Some((buff.prefix.instance, def));
                        }
                        // Double Down has its own contact plan.
                        Some(def)
                            if def != BuffDefinition::RingoDoubleDownCritNext
                                && crate::abilities::hero_wire::empowered_aa_override(def)
                                    .is_some() =>
                        {
                            actor.pending_attack = Some((buff.prefix.instance, def));
                            if def == BuffDefinition::CatherineMercilessPursuitStun
                                && actor.is_hero
                                && buff.prefix.target == buff.prefix.source
                            {
                                actor.pursuit_until = until;
                                actor.pursuit_extra_distance = 0.;
                            }
                        }
                        _ => {}
                    }
                    // Fresh pulse handles expire locally without an explicit cancel.
                    actor.active_buffs.retain(|_, end| *end > tick);
                    // Strafe handles are selected before the current tick's
                    // expirations. At the exact deadline the opening ID still
                    // belongs to the preceding attack (36d93919 #22186..22406).
                    let until = if definition == Some(BuffDefinition::SawStrafe)
                        && buff.prefix.instance
                            == crate::modes::scene::spawn_stage::periodic_instance(
                                BuffDefinition::SawStrafe,
                                id,
                            ) {
                        until.saturating_add(1)
                    } else {
                        until
                    };
                    actor.active_buffs.insert(buff.prefix.instance, until);
                    actor.field_and_slow_grants.retain(|&(id, _, _, _)| {
                        id != buff.prefix.instance
                            && actor.active_buffs.get(&id).is_some_and(|&end| end > tick)
                    });
                    if let Some(def) = tracked {
                        actor.field_and_slow_grants.push((
                            buff.prefix.instance,
                            buff.prefix.source,
                            def,
                            tick,
                        ));
                    }
                }
            }
            Some(Opcode::OverrideAbility | Opcode::ClearAbilityOverride) => {
                use crate::abilities::hero_wire::empowered_aa_override;
                let Ok(Fields::AbilityOverride {
                    actor,
                    key,
                    replacement,
                    ..
                }) = message.fields()
                else {
                    return;
                };
                let Some(sent) = actor
                    .checked_sub(u32::from(wire_id(0)))
                    .and_then(|id| self.actors.get_mut(&id))
                else {
                    return;
                };
                if let Some(replacement) = replacement {
                    if let Some((_, def)) = sent.pending_attack
                        && empowered_aa_override(def)
                            .is_some_and(|pairs| pairs[0] == (key, replacement))
                    {
                        sent.attack_override = sent.pending_attack.take();
                    }
                } else {
                    for attack in [&mut sent.malene_attack, &mut sent.attack_override] {
                        attack.take_if(|&mut (_, def)| {
                            empowered_aa_override(def).is_some_and(|pairs| pairs[0].0 == key)
                        });
                    }
                }
            }
            Some(Opcode::ModifyBuffDuration | Opcode::CancelBuff | Opcode::TimeoutBuff) => {
                if let Some(mutation) = message.buff_mutation()
                    && let Some(id) = mutation.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    if let BuffChange::Duration(seconds) = mutation.change {
                        if let Some(end) = actor.active_buffs.get_mut(&mutation.instance) {
                            *end = tick.saturating_add((seconds * TICK_HZ as f32).ceil() as u64);
                        }
                    } else {
                        actor.active_buffs.remove(&mutation.instance);
                        if actor.fold_devour == Some(mutation.instance) {
                            actor.fold_devour = None;
                        }
                        if actor.lance_strafing == Some(mutation.instance) {
                            actor.lance_strafing = None;
                        }
                        if actor.rise_homeguard == Some(mutation.instance) {
                            actor.rise_homeguard = None;
                        }
                        if actor.gwen_boomstick == Some(mutation.instance) {
                            actor.gwen_boomstick = None;
                        }
                        if actor.malene_dark_form == Some(mutation.instance) {
                            actor.malene_dark_form = None;
                        }
                        if actor
                            .malene_attack
                            .is_some_and(|(instance, _)| instance == mutation.instance)
                        {
                            actor.malene_attack = None;
                        }
                        actor
                            .field_and_slow_grants
                            .retain(|&(id, _, _, _)| id != mutation.instance);
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn observe_batch(&mut self, batch: &[Message], tick: u64) {
        for message in batch {
            self.observe_sent(message, tick);
        }
    }

    pub(crate) fn observe_batch_with_world(&mut self, batch: &[Message], tick: u64, world: &World) {
        for (pos, message) in batch.iter().enumerate() {
            self.observe_with_limits_in_batch(message, tick, Some(world), &batch[pos + 1..]);
        }
    }

    /// Observes a combined single-tick flush without double-counting additive `set_mode=0`
    /// attribute deltas or re-declaring spawn frames already observed during frame assembly.
    pub(crate) fn observe_flush(&mut self, batch: &[Message], tick: u64) {
        self.observe_frame(batch, tick, 0, None);
    }

    /// Receipts and deferred consumables were observed while building phase
    /// one. Later trap declarations also consume a unit and still need applying.
    pub(crate) fn observe_frame(
        &mut self,
        batch: &[Message],
        tick: u64,
        mut applied_items: usize,
        hp_cap_world: Option<&World>,
    ) {
        for (position, message) in batch.iter().enumerate() {
            match message.known_opcode() {
                Some(Opcode::MoveAndFace) => {
                    // A facing order alone need not relocate the actor. When
                    // followed by a matching XZ correction, keep its ground Y
                    // for the next masked hero declaration.
                    if let Some(next) = batch.get(position + 1)
                        && next.is(Opcode::MoveToCorrection)
                        && let Ok(face) = MoveAndFaceBody::read_exact_or_padded(&message.body)
                        && let Ok(fix) = PositionBody::read_body(&next.body)
                        && fix.actor == face.actor
                        && [fix.x, fix.y] == [face.values[0], face.values[2]]
                        && let Some(id) = face.actor.checked_sub(1499)
                        && let Some(actor) = self.get_mut(id)
                        && actor.slide.is_none()
                        && let Some(hero) = &mut actor.hero
                    {
                        hero.position[1] = face.values[1];
                    }
                }
                Some(Opcode::LevelUp) => {
                    self.observe_with_limits(message, tick, hp_cap_world);
                    if let Some(world) = hp_cap_world {
                        self.observe_level_growth(world, message, &batch[position + 1..]);
                    }
                }
                Some(Opcode::ItemGrant | Opcode::ConsumeItem | Opcode::ItemActivated)
                    if applied_items != 0 =>
                {
                    applied_items -= 1;
                }
                Some(Opcode::EntitySpawn) => {
                    // Dynamic child declarations are first assembled in phase 3.
                    self.observe_child_birth(message);
                }
                Some(Opcode::HeroSpawn) => continue,
                // Declarations and phase 4 already advanced each seat's balance,
                // including the shield portion of an intervening 041E.
                Some(Opcode::ModifyActorResource)
                    if ResourceChange::read(message).is_some_and(|change| {
                        matches!(
                            change.resource(),
                            ActorResource::Barrier | ActorResource::FortifiedHealth
                        )
                    }) =>
                {
                    // Only the absorption balance still has to follow wire order.
                    if let Some(change) = ResourceChange::read(message)
                        && let Some(id) = change.actor.checked_sub(1499)
                        && let Some(actor) = self.actors.get_mut(&id)
                    {
                        actor.apply_hp_shield_resource(&change);
                    }
                }
                Some(Opcode::ModifyActorAttribute)
                    if AttributeChange::read(message).is_some_and(|a| a.set_mode == 0) =>
                {
                    continue;
                }
                _ => self.observe_with_limits(message, tick, hp_cap_world),
            }
        }
        if let Some(world) = hp_cap_world
            && !world.is_aral_lane()
        {
            for (&id, actor) in &mut self.actors {
                if actor.is_hero
                    && actor.hp_shields.fortified_health > 0.0
                    && let Some(index) = world.entities.gameplay_index(id)
                {
                    actor.hp_shields.fortified_health = actor
                        .hp_shields
                        .fortified_health
                        .min(world.entities.shield_state(index).fortified_health);
                }
            }
        }
    }

    /// A level raises current HP without a health record. The client scales the
    /// gain by the filled share, so this must run in wire order: a pulse later
    /// in the frame is added to the result and is not scaled.
    /// ARAL also needs this while hidden. Otherwise the next reveal mistakes
    /// the implicit gain for healing that was never sent.
    fn observe_level_growth(&mut self, world: &World, message: &Message, rest: &[Message]) {
        if let Some((id, levels)) = level_gain(message)
            && let Some(actor) = self.actors.get_mut(&id)
            && actor.is_hero
            && let Some(index) = world.entities.gameplay_index(id)
        {
            let (per_level, energy_gain) = hero_pool_growth(world.entities[index].type_id);
            // The world already holds the maximum after every level in the frame.
            let later_levels: f32 = rest
                .iter()
                .filter_map(level_gain)
                .filter(|(other, _)| *other == id)
                .map(|(_, levels)| levels)
                .sum();
            let maximum = later_levels.mul_add(-per_level, world.entities.max_hp(index));
            if let Some(hero) = &mut actor.hero {
                hero.published_max_hp = maximum;
            }
            // A hidden ARAL hero's next declaration resumes the energy
            // balance known to this seat. LevelUp grows that balance even
            // when there is no explicit resource delta.
            if !actor.dead && actor.last_known_energy >= 0. && energy_gain > 0. {
                let cap = later_levels.mul_add(-energy_gain, world.entities.max_energy(index));
                actor.last_known_energy =
                    resized_pool(actor.last_known_energy, levels * energy_gain, Some(cap));
            }
            // ActorUndead switches current HP to the reboot body. A level
            // still grows both maxima, but neither gain heals that body.
            if !actor.dead
                && world.entities.hp(index) > 0.0
                && !matches!(
                    world.alpha_reboot_timer(id),
                    Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                )
            {
                actor.last_known_hp =
                    resized_pool(actor.last_known_hp, levels * per_level, Some(maximum))
                        .min(maximum);
            }
        }
    }

    pub(crate) fn observe_rise_frame(&mut self, world: &World, batch: &[Message]) {
        // A 041E operand includes damage absorbed by barriers. In c65272bb
        // Tony's 60-point barrier absorbs three 19.2 impacts before expiring
        // with 2.4 left. Sample the result only for a published health event,
        // including implicit health changes on level-up and Alpha's reboot.
        for message in batch {
            let wire = match message.known_opcode() {
                Some(Opcode::HealthImpact) => {
                    ImpactBody::read_body(&message.body).ok().map(|b| b.target)
                }
                Some(Opcode::ModifyActorResource) => ResourceChange::read(message)
                    .filter(|r| r.resource() == ActorResource::Hp)
                    .map(|r| r.actor),
                Some(Opcode::ModifyActorAttribute) => AttributeChange::read(message)
                    .filter(|r| r.index == halcyon_sim::NativeItemStat::Health.wire_index())
                    .map(|r| r.actor),
                Some(Opcode::LevelUp) => {
                    halcyon_protocol::LevelUpBody::read_exact_or_padded(&message.body)
                        .ok()
                        .map(|b| b.actor)
                }
                Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                    let Ok(Fields::BuffApplication(b)) = message.fields() else {
                        continue;
                    };
                    (b.prefix.source == b.prefix.target
                        && matches!(
                            BuffDefinition::from_raw(b.prefix.definition),
                            Some(BuffDefinition::Rebooting | BuffDefinition::RebootCooldown)
                        ))
                    .then_some(b.prefix.target)
                }
                _ => None,
            };
            if let Some(id) = wire.and_then(|a| a.checked_sub(u32::from(wire_id(0))))
                && let Some(sent) = self.actors.get_mut(&id)
                && (sent.is_hero || sent.rise_unit.is_some())
                && !sent.dead
                && let Some(index) = world.entities.gameplay_index(id)
                && world.entities.hp(index) > 0.
            {
                sent.last_known_hp = world.entities.hp(index);
            }
        }
        self.observe_published_walks(world);
    }

    /// c65272bb advances all 31 moving, hidden heroes along published paths.
    /// Standard Blitz also keeps issuing 03F8 and 03F9 through fog. Track
    /// ordinary walk steps only, never a later unpublished placement.
    pub(crate) fn observe_published_walks(&mut self, world: &World) {
        for (index, actor) in world
            .entities
            .iter_views()
            .enumerate()
            .take_while(|(_, a)| a.kind == Kind::Hero)
        {
            let Some(sent) = self.actors.get_mut(&actor.id) else {
                continue;
            };
            if let Some(hero) = &mut sent.hero
                && let Some(waypoint) = hero.waypoint
                && sent.active_move.is_some_and(|m| m.destination == waypoint)
                && let Some(position) = world.entities.walked_position(index, world.tick)
                && let Some((goal, _)) = world.entities.movement_step(index, world.tick)
            {
                // A changed pursuit may be coalesced before publication. Until
                // then the receiver still walks toward the previous corner.
                let pos = if goal == waypoint {
                    position
                } else if world.is_5v5_enabled()
                    && let Some(path) = sent.active_move
                {
                    // Continue from the last published step, not the origin
                    // of a previous leg. Never reveal the new hidden target.
                    let [x, _, y] = hero.position;
                    advance_towards(Position { x, y }, waypoint, path.speed / TICK_HZ as f32)
                } else {
                    sent.predicted_pos
                };
                hero.position = [
                    pos.x,
                    super::messages::spawn_stage_height(world, pos, 0.),
                    pos.y,
                ];
            }
        }
    }

    /// Returns `true` iff this seat observed `0x0430 ActorDeath` for `actor_id` without a
    /// matching `0x0432 ActorRespawn` yet (guaranteeing `0x0432` will not leak a `MinimapIcon` slot).
    pub(crate) fn can_emit_respawn(&self, actor_id: u32) -> bool {
        self.actors
            .get(&actor_id)
            .is_some_and(|actor| actor.client_dead_via_0430)
    }

    /// Marks `0x0432 ActorRespawn` as emitted immediately during frame assembly so a second
    /// `0x0432` cannot be sent on the same tick before `observe_flush` runs.
    pub(crate) fn mark_respawn_emitted(
        &mut self,
        actor_id: u32,
        pos: Position,
        tick: u64,
        respawn_hp: Option<f32>,
    ) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            if let Some(hero) = &mut actor.hero {
                hero.pending_respawn_hp = respawn_hp;
            }
            actor.dead = false;
            actor.client_dead_via_0430 = false;
            actor.last_known_hp = -1.0;
            actor.last_known_energy = -1.0;
            actor.last_known_pos = pos;
            actor.predicted_pos = pos;
            actor.predicted_tick = tick;
            actor.active_move = None;
            actor.stopped_sent = true;
            actor.forced_move_until_tick = Some(tick + 1);
            actor.slide = None;
            actor.pending_slides.clear();
            actor.forced_move_dedup = None;
            actor.pending_release_position = false;
            actor.forced_move_dest = Some(pos);
        }
    }

    /// A masked ARAL reconnect declaration establishes a slot and public
    /// counters. Its pad and full bars are placeholders until first sight.
    pub(crate) fn mask_aral_roster(&mut self, viewer: u8) {
        for actor in self.actors.values_mut() {
            if actor.hero.as_ref().is_some_and(|hero| {
                hero.team != u32::from(viewer) + 1 && hero.mask[usize::from(viewer) + 1] == 0
            }) {
                actor.visible = false;
                actor.last_visible_tick = None;
            }
        }
    }

    /// Death retires the visibility cache but can leave normal sight on the
    /// corpse. Consult the actual delivered row before reusing the hero slot.
    pub(crate) fn has_hero_sight(&self, id: u32, viewer: u8) -> bool {
        let index = usize::from(viewer) + 1;
        self.get(id)
            .and_then(|actor| actor.hero.as_ref())
            .is_some_and(|hero| {
                let required = hero.required[index];
                required != 0 && (hero.mask[index] | hero.aux[index]) & required == required
            })
    }

    /// Records the viewer-side visibility flag without disrupting continuous full-map movement.
    pub(crate) fn set_visible(&mut self, actor_id: u32, visible: bool, tick: u64) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor.visible = visible;
            if visible {
                actor.last_visible_tick = Some(tick);
            }
        }
    }

    /// Minimum ticks between `<= 5u` hero `0x042E` micro-corrections (`0.40s` at 20 Hz),
    /// eliminating `<= 0.35s` client glide-pull oscillation while preserving instant `> 5u` snaps.
    pub(crate) const HERO_CORRECTION_MIN_TICKS: u64 = 8;

    /// Returns `true` when `actor_id` is a non-hero actor that already received a `0x042E`
    /// position correction within the last `< 4 ticks` (`< 0.20s`), preventing `<= 0.15s`
    /// non-hero back-jumps across all `0x042E` emitters (`point_move` + `protective_position_sync`).
    pub(crate) fn recent_non_hero_corr(&self, actor_id: u32, tick: u64) -> bool {
        self.actors.get(&actor_id).is_some_and(|actor| {
            !actor.is_hero
                && actor
                    .last_corr_tick
                    .is_some_and(|corr_tick| tick.saturating_sub(corr_tick) < 4)
        })
    }

    /// Returns `true` when `actor_id` is a hero actor that already received a `0x042E`
    /// position correction within the last `< 8 ticks` (`< 0.40s`), preventing rapid
    /// `<= 0.35s` stop/attack/drift glide-pull spam across `point_move`, `npc_attack`,
    /// and `protective_position_sync`.
    pub(crate) fn recent_hero_corr(&self, actor_id: u32, tick: u64) -> bool {
        self.actors.get(&actor_id).is_some_and(|actor| {
            actor.is_hero
                && actor.last_corr_tick.is_some_and(|corr_tick| {
                    tick.saturating_sub(corr_tick) < Self::HERO_CORRECTION_MIN_TICKS
                })
        })
    }

    /// Returns `true` while an active `0x0403` forced-move animation is still in flight on the
    /// client, suppressing mid-dash `0x042E` glides and interrupting `0x03F8`/`0x03F9` routes.
    pub(crate) fn in_forced_move(&self, actor_id: u32, tick: u64) -> bool {
        self.actors.get(&actor_id).is_some_and(|actor| {
            actor
                .forced_move_until_tick
                .is_some_and(|until| tick < until)
        })
    }

    /// Minimum ticks (`0.20s` at 20 Hz) during which a duplicate `0x0403` forced-move to
    /// nearly the same destination (`<= 1.0u`) is suppressed even for short dashes.
    const FORCED_MOVE_DEDUP_MIN_TICKS: u64 = 4;

    /// Only repetitions of the same motion can be duplicates. In particular,
    /// a wall knockback can interrupt a dash within 1u of its endpoint.
    /// Returns `true` if a `0x0403` forced-move to nearly the same destination (`<= 1.0u`) is
    /// already in flight or within the minimum `4-tick (0.20s)` dedup floor, preventing
    /// adjacent duplicate `0x0403` resets (e.g. Kensei A 2-tick double dash).
    pub(crate) fn is_duplicate_forced_move(
        &self,
        actor_id: u32,
        kind: ForcedMoveKind,
        destination: Position,
        tick: u64,
    ) -> bool {
        self.actors.get(&actor_id).is_some_and(|actor| {
            actor
                .forced_move_dedup
                .is_some_and(|(previous, until)| previous == kind && tick < until)
                && actor.forced_move_dest.is_some_and(|prev| {
                    (prev.x - destination.x).hypot(prev.y - destination.y) <= 1.0
                })
        })
    }

    /// Records a `0x0403`/`0x0409`/`0x0402` forced-move so protective `0x042E` corrections and
    /// interrupting `0x03F8` walks are suppressed for the full client flight window.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mark_forced_move(
        &mut self,
        actor_id: u32,
        kind: ForcedMoveKind,
        origin: Position,
        destination: Position,
        speed: f32,
        duration_seconds: f32,
        tick: u64,
    ) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            let horizontal = match kind {
                ForcedMoveKind::Blink | ForcedMoveKind::Portal => false,
                ForcedMoveKind::Bounce => {
                    (destination.x - origin.x).hypot(destination.y - origin.y) > 0.1
                }
                ForcedMoveKind::Dash | ForcedMoveKind::Knockback | ForcedMoveKind::Pull => true,
            };
            let speed = if horizontal {
                slide_speed(origin, destination, speed, duration_seconds)
            } else {
                0.
            };
            let flight_ticks =
                forced_move_flight_ticks(origin, destination, speed, duration_seconds);
            actor.last_known_pos = destination;
            actor.predicted_pos = destination;
            actor.predicted_tick = tick.saturating_add(flight_ticks - 1);
            actor.active_move = None;
            let until = tick.saturating_add(flight_ticks);
            actor.forced_move_until_tick = Some(until);
            actor.pending_slides.retain(|slide| slide.start == tick);
            // A wall can clip the entire knockback. The emitted 0403 still
            // has a known origin for the stun even if its distance is zero.
            actor.slide = horizontal.then_some(ForcedSlide {
                kind,
                origin,
                destination,
                start: tick,
                until_tick: until,
                speed,
                dash_ticks: if kind == ForcedMoveKind::Dash && duration_seconds.is_finite() {
                    (duration_seconds * TICK_HZ as f32).round() as u64
                } else {
                    0
                },
                sent: None,
            });
            if let Some(slide) = actor.slide {
                actor.pending_slides.push(slide);
            } else {
                actor.pending_slides.clear();
            }
            actor.forced_move_dedup = Some((
                kind,
                tick.saturating_add(flight_ticks.max(Self::FORCED_MOVE_DEDUP_MIN_TICKS)),
            ));
            actor.forced_move_dest = Some(destination);
            actor.stopped_sent = false;
        }
    }

    /// Emits `0x041C(attr=18, set_mode=0)` incremental deltas for heroes if the client's
    /// mirrored `StatBlock[18]` layers diverge from the authoritative world `StatBlock[18]`
    /// speed. Client-local `ActionSpeedBoost` buffs (`def=254/253/278..282`, applied via
    /// `MovementComponent::MAX()` in `libGameKindred.so`) are already excluded from
    /// `target.flat_bonus` so they are never double-counted or spammed during decay.
    /// Slow and haste are excluded from `target.pct_amp` for the same reason.
    /// Non-hero units (minions/neutrals) retain their spawn/lane speed attributes and are
    /// never overwritten here.
    #[cfg(test)]
    pub(crate) fn reconcile_move_speed(
        &mut self,
        world: &World,
        index: usize,
        exact: bool,
        out: &mut Batch,
    ) {
        self.reconcile_view_speed(world, index, false, exact, out);
    }

    pub(crate) fn reconcile_view_speed(
        &mut self,
        world: &World,
        index: usize,
        remote_aral: bool,
        exact: bool,
        out: &mut Batch,
    ) {
        if world.entities[index].kind != Kind::Hero {
            return;
        }
        let actor_id = world.entities[index].id;
        let wire = wire_id(actor_id);
        if wire == u16::MAX {
            return;
        }
        let Some(mirrored) = self.actors.get_mut(&actor_id) else {
            return;
        };
        let target = world.actor_move_speed_for_view(index, remote_aral);
        if target.effective <= 0.0 {
            return;
        }
        if mirrored.move_speed_base <= 0.0 {
            mirrored.move_speed_base = target.base;
        }
        if mirrored.move_speed_base <= 0.0 {
            return;
        }
        // Only StatBlock[18] participates here. The client applies local
        // ActionSpeedBoost effects (254/253/278..282) independently.
        let desired_pct = target.pct_amp;
        let projected = if exact {
            None
        } else {
            projected_flat_bonus(target, world.tick)
        };
        let desired_flat =
            projected.unwrap_or(target.flat_bonus) + (target.base - mirrored.move_speed_base);

        // Settle expiry/cancellation even when a permanent flat bonus remains.
        let settle_decay = mirrored.flat_decay_active || projected.is_some();
        mirrored.flat_decay_active = projected.is_some();
        let flat_eps = if exact || settle_decay || desired_flat.abs() <= EXACT_SPEED_EPSILON {
            EXACT_SPEED_EPSILON
        } else {
            LIVE_SPEED_FLAT_EPSILON
        };
        let pct_eps = if exact || desired_pct.abs() <= EXACT_SPEED_EPSILON {
            EXACT_SPEED_EPSILON
        } else {
            LIVE_SPEED_PCT_EPSILON
        };

        Self::sync_flat(mirrored, wire, desired_flat, flat_eps, out);
        if !world.actor_has_pace(index) {
            Self::sync_pct(mirrored, wire, desired_pct, pct_eps, out);
        }
    }

    // A minion can step past its last published point on the first
    // tick back from pursuit. Check that it actually turned towards
    // that point and the step follows the new lane waypoint.
    fn returning_to_lane(
        origin: Position,
        step: Position,
        previous: Position,
        route: Position,
    ) -> bool {
        let dx = step.x - origin.x;
        let dy = step.y - origin.y;
        let rx = route.x - origin.x;
        let ry = route.y - origin.y;
        route.x == route.x.floor() + 0.5
            && route.y == route.y.floor() + 0.5
            && dx * (previous.x - origin.x) + dy * (previous.y - origin.y) > 0.
            && dx * rx + dy * ry > 0.
            && (dx * ry - dy * rx).abs() < 0.00001
    }

    /// On a Blitz minion's return to a combat cell or lane waypoint,
    /// the first step is already complete at publication.
    pub(crate) fn anchor_blitz_settling_steps(&mut self, world: &World, movement: &mut Batch) {
        for index in 1..movement.len() {
            let [order, anchor] = &mut movement[index - 1..=index] else {
                continue;
            };
            if !order.is(Opcode::MoveTo) || !anchor.is(Opcode::MoveToCorrection) {
                continue;
            }
            let (Ok(route), Ok(pos)) = (
                MoveToBody::read_body(&order.body),
                PositionBody::read_body(&anchor.body),
            ) else {
                continue;
            };
            let Some(&id) = self.slots.get(&route.selector) else {
                continue;
            };
            if pos.actor != u32::from(wire_id(id)) {
                continue;
            }
            let Some(sent) = self.get_mut(id).filter(|a| !a.is_hero) else {
                continue;
            };
            // Route assembly can already have observed this origin.
            // Compare with the last completed order on this slot.
            let previous = sent
                .last_lane_correction
                .replace(Position { x: pos.x, y: pos.y });
            // A minion can step over the cell edge just before turning
            // back. The previous published origin then identifies the
            // combat cell even though this tick starts outside it.
            let in_cell =
                |p: Position| route.x == p.x.floor() + 0.5 && route.y == p.y.floor() + 0.5;
            let settling =
                in_cell(Position { x: pos.x, y: pos.y }) || previous.is_some_and(in_cell);
            let Some(i) = world.entities.gameplay_index(id) else {
                continue;
            };
            let unit = world.entities.view(i);
            if unit.kind == Kind::Minion
                && unit.owner.is_none()
                && unit.walk_origin(world.tick) == Some(Position { x: pos.x, y: pos.y })
                && let Some(step) = world.entities.walked_position(i, world.tick)
                && (step.x, step.y) != (route.x, route.y)
                // A fresh turn away from the last published point must
                // retain its origin. Only settle a return towards it.
                && let Some(previous) = previous
                && if settling {
                    (step.x - previous.x).hypot(step.y - previous.y)
                        < (pos.x - previous.x).hypot(pos.y - previous.y)
                } else {
                    Self::returning_to_lane(Position {x: pos.x, y: pos.y}, step, previous, Position {x: route.x, y: route.y})
                }
            {
                sent.last_lane_correction = Some(step);
                *anchor = Message::position(wire_id(id), step.x, step.y);
            }
        }
    }

    /// Fold publishes a new pursuit after taking its first step. A stationary
    /// release has no previous path to advance, so its last correction is
    /// already one step behind when the order reaches the client.
    pub(crate) fn anchor_fold_departures(&self, world: &World, movement: &mut Batch) {
        for index in (0..movement.len()).rev() {
            let order = &movement[index];
            if !order.is(Opcode::MoveToServerAuthoritative) {
                continue;
            }
            let Ok((command, _)) = ServerMoveBody::read_with_padding(&order.body) else {
                continue;
            };
            let Some(&id) = self.slots.get(&command.selector) else {
                continue;
            };
            let Some(actor) = self.get(id) else { continue };
            if !actor.is_hero || !actor.visible || actor.dead || self.in_forced_move(id, world.tick)
            {
                continue;
            }
            let Some(seat) = world.entities.gameplay_index(id) else {
                continue;
            };
            if let Some(point) = world.entities.walked_position(seat, world.tick)
                && actor.resumes_from_release(point, world.tick)
            {
                movement.insert(index + 1, Message::position(wire_id(id), point.x, point.y));
            }
        }
    }

    /// ARAL can omit both Pursuit grants, leaving no client-side timer.
    /// Count only walked steps, since a prior stop or a turn can make the
    /// displacement from the last public position underestimate the boost.
    pub(crate) fn anchor_pursuit_walk(
        &mut self,
        id: u32,
        step: Option<(Position, f32)>,
        tick: u64,
        blitz: bool,
        movement: &mut Batch,
    ) {
        let Some(actor) = self.get_mut(id) else {
            return;
        };
        let Some((point, extra)) = step.filter(|_| {
            actor.visible
                && !actor.dead
                && actor.active_move.is_some()
                && actor.forced_move_until_tick.is_none_or(|end| tick >= end)
        }) else {
            actor.pursuit_walk = 0.;
            return;
        };
        actor.pursuit_walk += extra / TICK_HZ as f32;
        // A moving target can redirect the next leg from a stale origin.
        // At +2.75 u/s even eight ticks lose 1.1 units without a grant.
        // Fixed destinations retain the single midpoint correction.
        let anchor_due = if blitz || actor.active_move.is_some_and(|path| path.target.is_some()) {
            actor.pursuit_walk >= PROTECTIVE_CORRECTION_MIN_DIST
                && actor.last_corr_tick != Some(tick)
        } else {
            actor.pursuit_walk >= PURSUIT_ANCHOR_DISTANCE && !self.recent_hero_corr(id, tick)
        };
        if anchor_due {
            let anchor = Message::position(wire_id(id), point.x, point.y);
            self.observe_sent(&anchor, tick);
            movement.push(anchor);
        }
    }

    /// Most retail ARAL pursuits carry the post-step origin (637/689 in
    /// ff8a37e1, 201/201 in b98d3255). Restore the origin on resuming
    /// pursuit after a stop. A waypoint update on a moving path keeps its
    /// previous origin and must not repeatedly pull the client forward.
    pub(crate) fn anchor_aral_pursuits(&mut self, world: &World, movement: &mut Batch) {
        // A pursuit can start without a speed grant in the legacy stream.
        // Bound the distance from the last public anchor even when local
        // prediction already incorporates the extra speed.
        for (seat, hero) in world
            .entities
            .iter()
            .take(crate::modes::aral::SEATS)
            .enumerate()
        {
            // Platform haste already has a client-side controller. Anchoring
            // its long departure would pull the same walk forward repeatedly.
            if world.aral_spawn_speed_remaining_ticks(hero.id) != 0
                || world.aral_respawn_speed_remaining_ticks(hero.id) != 0
            {
                continue;
            }
            let Some(actor) = self.get(hero.id) else {
                continue;
            };
            let Some(position) = world.entities.walked_position(seat, world.tick) else {
                continue;
            };
            if actor.visible
                && !actor.dead
                && !self.in_forced_move(hero.id, world.tick)
                && (((hero.type_id == halcyon_data::EntityTemplate::Catherine.as_raw()
                    || actor.has_rally_speed(world.tick))
                    && actor.needs_pursuit_anchor(position, world.tick))
                    || (hero.bot && actor.needs_turn_anchor(position, world.tick)))
            {
                let anchor = Message::position(wire_id(hero.id), position.x, position.y);
                self.observe_sent(&anchor, world.tick);
                movement.push(anchor);
            }
        }
        for index in (0..movement.len()).rev() {
            let order = &movement[index];
            if !order.is(Opcode::MoveToServerAuthoritative) {
                continue;
            }
            let Ok((command, _)) = ServerMoveBody::read_with_padding(&order.body) else {
                continue;
            };
            let Some(&id) = self.slots.get(&command.selector) else {
                continue;
            };
            let Some(actor) = self.get(id) else { continue };
            if !actor.is_hero
                || actor.dead
                || !actor.visible
                || actor.pursuit_restart != Some(world.tick)
                || self.recent_hero_corr(id, world.tick)
                || self.in_forced_move(id, world.tick)
            {
                continue;
            }
            let Some(seat) = world.entities.gameplay_index(id) else {
                continue;
            };
            let Some(position) = world.entities.walked_position(seat, world.tick) else {
                continue;
            };
            if actor.active_move.is_none() || actor.predicted_pos == position {
                continue;
            }
            let anchor = Message::position(wire_id(id), position.x, position.y);
            self.observe_sent(&anchor, world.tick);
            movement.insert(index + 1, anchor);
        }
    }

    /// ARAL reserves Travel deltas in the mirror before the speed diff,
    /// but delivers them later at the hit. Never place a compensating
    /// increase before the debit that makes room for it.
    pub(crate) fn order_aral_travel(
        &mut self,
        id: u32,
        tick: u64,
        frame: &mut super::SeatTickFrame,
    ) {
        let Some(actor) = self.get(id) else { return };
        let cap = MoveSpeedSnapshot::MAX_HERO_SPEED.max(actor.move_speed_base);
        let wire = u32::from(wire_id(id));
        let flat = |m: &Message| {
            AttributeChange::read(m)
                .filter(|v| {
                    v.actor == wire
                        && v.index == MOVE_SPEED_ATTRIBUTE_INDEX
                        && v.layer == MOVE_SPEED_FLAT_LAYER
                        && v.set_mode == 0
                        && v.source == u32::MAX
                })
                .map(|v| v.value)
        };
        let impacts = &mut frame.phase4_impacts_health;
        let scale = 1. + actor.move_speed_pct;
        let speed = actor.effective_speed();
        if speed > cap && scale > 0. {
            // Travel can recover under frozen haste on a dead hero or take a
            // living hero over the cap by less than LIVE_SPEED_FLAT_EPSILON.
            let correction =
                AttributeChange::flat_move_speed(wire, (cap - speed) / scale).message();
            self.observe_sent(&correction, tick);
            frame.phase1_declare_aoi.push(correction);
        } else if let Some((j, debit)) = impacts
            .iter()
            .enumerate()
            .rev()
            .find_map(|(j, m)| flat(m).filter(|v| *v < 0.).map(|v| (j, v)))
            && speed - debit * scale > cap
        {
            if let Some(i) = frame
                .phase1_declare_aoi
                .iter()
                .position(|m| flat(m).is_some_and(|delta| delta > 0.))
            {
                impacts.insert(j + 1, frame.phase1_declare_aoi.remove(i));
            } else if let Some(i) = impacts[..j].iter().position(|m| flat(m) == Some(-debit)) {
                // Recovery and the hit that interrupts it can both be in
                // the impact phase. Keep both records, debit first.
                impacts.swap(i, j);
            }
        }
    }

    /// Run after observing the final applications and cancellations, including
    /// native replacements. Never put a hidden caster ID on the fallback.
    pub(crate) fn reconcile_pace(&mut self, world: &World, out: &mut Batch) {
        // A fresh opening already carries the seat's projected charge in
        // 03F3. The viewer team alone cannot distinguish Ylva from an ally.
        self.reconcile_pace_using(world, out, |index, actor| {
            if world.is_aral_lane() && matches!(world.ylva_charge_slow(index), Some((_, true))) {
                actor.move_speed_pct
            } else {
                world.actor_move_speed_snapshot(index).pct_amp
            }
        });
    }

    pub(crate) fn reconcile_view_pace(
        &mut self,
        world: &World,
        aral_seat: Option<usize>,
        out: &mut Batch,
    ) {
        self.reconcile_pace_using(world, out, |index, _| {
            world
                .actor_move_speed_for_view(index, aral_seat.is_some_and(|seat| seat != index))
                .pct_amp
        });
    }

    fn reconcile_pace_using(
        &mut self,
        world: &World,
        out: &mut Batch,
        base_pct: impl Fn(usize, &MirroredActor) -> f32,
    ) {
        for (index, entity) in world.entities.iter().enumerate() {
            if entity.kind != Kind::Hero || !world.actor_has_pace(index) {
                continue;
            }
            let Some(actor) = self.actors.get_mut(&entity.id) else {
                continue;
            };
            if actor.dead || (world.is_aral_lane() && !actor.visible) {
                continue;
            }
            let pace = world.actor_unrepresented_pace(index, |source, kind| {
                use halcyon_sim::{ItemSlow, SlowOrigin};
                let matches_grant = |def| match kind {
                    // Ordinary slows can be upgraded to a field or a hero
                    // marker, but never to an independent equipment or kit slot.
                    SlowOrigin::Buff(SimBuffKind::Slow) => !matches!(
                        def,
                        BuffDefinition::ItemFrostburnSlow
                            | BuffDefinition::ItemPulseweaveSlow
                            | BuffDefinition::BaronASlow
                            | BuffDefinition::SkyeBarrageHit
                            | BuffDefinition::KineticA2Slow
                            | BuffDefinition::LyraHeavyAttackSlow
                    ),
                    SlowOrigin::Buff(SimBuffKind::BaronMortarSlow) => {
                        def == BuffDefinition::BaronASlow
                    }
                    SlowOrigin::Buff(kind) => crate::abilities::sim_buff_to_wire(kind) == Some(def),
                    SlowOrigin::Equipment(ItemSlow::Frostburn) => {
                        def == BuffDefinition::ItemFrostburnSlow
                    }
                    SlowOrigin::Equipment(ItemSlow::Pulseweave) => {
                        def == BuffDefinition::ItemPulseweaveSlow
                    }
                };
                actor
                    .field_and_slow_grants
                    .iter()
                    .any(|&(id, owner, def, _)| {
                        owner == u32::from(wire_id(source))
                            && matches_grant(def)
                            && actor
                                .active_buffs
                                .get(&id)
                                .is_some_and(|&until| until > world.tick)
                    })
            });
            let desired = (1. + base_pct(index, actor)) * pace - 1.;
            Self::sync_pct(actor, wire_id(entity.id), desired, EXACT_SPEED_EPSILON, out);
        }
    }

    fn sync_flat(
        mirrored: &mut MirroredActor,
        wire: u16,
        desired_flat: f32,
        flat_eps: f32,
        out: &mut Batch,
    ) {
        if (mirrored.move_speed_flat - desired_flat).abs() > flat_eps {
            let delta_flat = desired_flat - mirrored.move_speed_flat;
            // A purchase can add boot speed while an existing boost is
            // already capped. Make room before applying the positive delta
            // so every intermediate StatBlock value stays within the cap.
            let adjustment =
                AttributeChange::flat_move_speed(u32::from(wire), delta_flat).message();
            if delta_flat < 0.
                && mirrored.effective_speed() > MoveSpeedSnapshot::MAX_HERO_SPEED
                && let Some(index) = out.iter().position(|message| {
                    AttributeChange::read(message).is_some_and(|a| {
                        a.actor == u32::from(wire)
                            && a.index == MOVE_SPEED_ATTRIBUTE_INDEX
                            && a.layer == MOVE_SPEED_FLAT_LAYER
                            && a.set_mode == 0
                            && a.value > 0.
                    })
                })
            {
                out.insert(index, adjustment);
            } else {
                out.push(adjustment);
            }
            mirrored.move_speed_flat = desired_flat;
        }
    }

    fn sync_pct(
        mirrored: &mut MirroredActor,
        wire: u16,
        desired_pct: f32,
        pct_eps: f32,
        out: &mut Batch,
    ) {
        if (mirrored.move_speed_pct - desired_pct).abs() > pct_eps {
            let delta_pct = desired_pct - mirrored.move_speed_pct;
            out.push(
                AttributeChange {
                    actor: u32::from(wire),
                    source: u32::MAX,
                    value: delta_pct,
                    index: MOVE_SPEED_ATTRIBUTE_INDEX,
                    layer: MOVE_SPEED_PCT_LAYER,
                    set_mode: 0,
                }
                .message(),
            );
            mirrored.move_speed_pct = desired_pct;
        }
    }

    /// ARAL lane units reappear with a visibility row alone. A War Treads
    /// cast while the recipient was hidden can still be active at that point,
    /// and a subsequent cast will cancel the original instance.
    pub(crate) fn resume_lane_sprints(
        &self,
        world: &World,
        wire: &crate::abilities::AbilityWireState,
        team: u8,
        frame: &mut super::SeatTickFrame,
    ) {
        let mut resumed = Batch::new();
        for message in &frame.phase1_declare_aoi {
            if !message.is(Opcode::ModifyVisibility) {
                continue;
            }
            let Ok(row) = VisibilityBody::read_body(&message.body) else {
                continue;
            };
            if row.index != team + 1
                || row.state == 0
                || (row.masks[0] | row.masks[1]) & row.state != row.state
            {
                continue;
            }
            let Some(id) = row.actor.checked_sub(u32::from(wire_id(0))) else {
                continue;
            };
            let Some(sent) = self.get(id).filter(|a| !a.is_hero && a.visible && !a.dead) else {
                continue;
            };
            for mut buff in world.active_actor_buffs(id) {
                if buff.kind != SimBuffKind::WarTreadsSpeed
                    || buff.remaining_seconds <= 0.
                    || !self.get(buff.source).is_some_and(|s| s.visible)
                {
                    continue;
                }
                wire.resume_instance(world.tick, &mut buff, BuffDefinition::ItemWarTreadsSpeed);
                if sent
                    .active_buffs
                    .get(&buff.instance)
                    .is_some_and(|&end| end > world.tick)
                    || frame
                        .phase1_declare_aoi
                        .iter()
                        .chain(&frame.phase2_movement)
                        .chain(&frame.phase3_cast_launch)
                        .chain(&frame.phase4_impacts_health)
                        .chain(&frame.phase5_cleanup_clock)
                        .chain(&resumed)
                        .any(|m| {
                            matches!(m.fields(), Ok(Fields::BuffApplication(b))
                            if b.prefix.target == row.actor && b.prefix.instance == buff.instance)
                        })
                {
                    continue;
                }
                encode_active_sim_buff(&buff, &mut resumed);
            }
        }
        frame.phase1_declare_aoi.extend(resumed);
    }

    /// Encodes `0x042B ModifyVisibility` row messages for a hero or mobile unit.
    pub(crate) fn visibility_rows_for_actor(
        actor_id: u32,
        viewer_team: u8,
        row: VisibilityRow,
        enemy_row: Option<VisibilityRow>,
    ) -> Vec<Message> {
        let mut vis = Vec::with_capacity(2);
        vis.push(row.message(actor_id, viewer_team));
        if let Some(enemy_row) = enemy_row {
            vis.push(enemy_row.message(actor_id, 1 - viewer_team));
        }
        vis
    }

    /// Evaluates whether an actor needs a protective position sync (`0x042E` for `0.6u..=5.0u`,
    /// or `0x0409(flag=0) + 0x042E` for `>5.0u` abnormal hero desync).
    /// Returns `false` when error `< 0.6u`, or when suppressed by same-tick forced-move.
    /// Sample terrain at `authoritative` only when emitting a `0x0409` snap.
    pub(crate) fn protective_position_sync(
        &mut self,
        actor_id: u32,
        authoritative: Position,
        elevation: impl FnOnce() -> f32,
        tick: u64,
        out: &mut Batch,
    ) -> bool {
        let wire = wire_id(actor_id);
        if wire == u16::MAX {
            return false;
        }
        let Some(mirrored) = self.actors.get_mut(&actor_id) else {
            return false;
        };
        if mirrored
            .forced_move_until_tick
            .is_some_and(|until| tick < until)
        {
            mirrored.last_known_pos = authoritative;
            mirrored.predicted_pos = authoritative;
            mirrored.predicted_tick = tick;
            return false;
        }
        mirrored.advance_prediction(tick);
        let error = (mirrored.predicted_pos.x - authoritative.x)
            .hypot(mirrored.predicted_pos.y - authoritative.y);
        // A full two-second Pursuit adds 5.5 units. Give the client a
        // post-step origin before that difference exceeds the glide range,
        // even if our boosted prediction still agrees with the simulation.
        let pursuit_anchor = tick < mirrored.pursuit_until
            && mirrored.active_move.is_some()
            && mirrored.pursuit_extra_distance >= PURSUIT_ANCHOR_DISTANCE;
        let departure_anchor = mirrored.active_move.is_some()
            && mirrored.departure_walk.is_some_and(|walk| {
                (walk.x - authoritative.x).hypot(walk.y - authoritative.y)
                    >= PROTECTIVE_CORRECTION_MIN_DIST
            });
        // Match the carry step in hero_wire::contacts. A victim placed
        // by the carrier cannot predict the eight ticks between ordinary
        // walk corrections. Keep the normal throttle after release.
        const CARRY_STEP: f32 = 0.5;
        let carried = mirrored.active_move.is_none()
            && mirrored
                .fold_devour
                .and_then(|id| mirrored.active_buffs.get(&id))
                // The final carrier step precedes the release on this tick.
                .is_some_and(|&end| end >= tick);
        let minimum = if carried {
            CARRY_STEP
        } else {
            PROTECTIVE_CORRECTION_MIN_DIST
        };
        if error < minimum && !pursuit_anchor && !departure_anchor {
            return false;
        }
        // Avoid firing a reversal 0x042E within 0.20s of an explicit 0x03FB stop
        // (e.g. a jungle neutral hitting leash range and immediately walking home).
        const NON_HERO_CORRECTION_MIN_TICKS: u64 = 4;
        if !carried
            && error <= PROTECTIVE_CORRECTION_MAX_DIST
            && mirrored.active_move.is_none()
            && mirrored
                .last_stop_tick
                .is_some_and(|stop_tick| tick.saturating_sub(stop_tick) < 4)
        {
            return false;
        }
        // Rate-limit `<= 5u` `0x042E` micro-corrections (heroes: >= 8 ticks / 0.40s to eliminate
        // <= 0.35s glide-pull spam; non-heroes: >= 4 ticks / 0.20s to prevent <= 0.15s back-jumps).
        // Abnormal `> 5u` hero desyncs bypass this throttle and snap immediately via `0x0409(0) + 0x042E`.
        let min_corr_ticks = if carried {
            1
        } else if mirrored.is_hero {
            Self::HERO_CORRECTION_MIN_TICKS
        } else {
            NON_HERO_CORRECTION_MIN_TICKS
        };
        if error <= PROTECTIVE_CORRECTION_MAX_DIST
            && mirrored
                .last_corr_tick
                .is_some_and(|corr_tick| tick.saturating_sub(corr_tick) < min_corr_ticks)
        {
            return false;
        }
        if error > PROTECTIVE_CORRECTION_MAX_DIST && mirrored.is_hero {
            // Abnormal hero desync > 5u: never glide via 0x042E; instant snap + zero v_corr.
            // Unowned lane minions never emit `0x0409 TeleportTo` (Gate #38).
            out.push(Message::actor_relocation(
                u32::from(wire),
                [authoritative.x, elevation(), authoritative.y],
                0,
            ));
        }
        out.push(Message::position(wire, authoritative.x, authoritative.y));
        mirrored.last_known_pos = authoritative;
        mirrored.predicted_pos = authoritative;
        mirrored.predicted_tick = tick;
        mirrored.last_corr_tick = Some(tick);
        mirrored.pursuit_extra_distance = 0.;
        if mirrored.departure_walk.is_some() {
            mirrored.departure_walk = Some(authoritative);
        }
        true
    }

    /// Deduplicates `0x03FB StopActor(flag=0)` so a halted actor never emits duplicate stops.
    #[cfg(test)]
    pub(crate) fn should_emit_stop(&mut self, actor_id: u32, pos: Position, tick: u64) -> bool {
        let Some(mirrored) = self.actors.get_mut(&actor_id) else {
            return true;
        };
        if mirrored.last_stop_tick == Some(tick)
            || (mirrored.stopped_sent && mirrored.active_move.is_none())
        {
            return false;
        }
        mirrored.stopped_sent = true;
        mirrored.last_stop_tick = Some(tick);
        mirrored.active_move = None;
        mirrored.last_known_pos = pos;
        mirrored.predicted_pos = pos;
        mirrored.predicted_tick = tick;
        true
    }

    /// Terminate the slide without discarding a new movement request.
    pub(crate) fn release_slide(&mut self, id: u32, tick: u64) -> bool {
        let Some(actor) = self.actors.get_mut(&id) else {
            return false;
        };
        // A 03F8 can precede the redirect by a tick. It already replaced
        // the projected slide, but the forced-move interval is still live.
        if actor.forced_move_until_tick.is_none_or(|end| tick > end) {
            return false;
        }
        actor.slide = None;
        actor.pending_slides.clear();
        actor.forced_move_until_tick = None;
        actor.forced_move_dest = None;
        actor.forced_move_dedup = None;
        true
    }

    /// Stop projecting the old destination when a field cuts a dash short.
    pub(crate) fn interrupt_slide(&mut self, id: u32, point: Position, tick: u64) -> bool {
        self.actors
            .get(&id)
            .is_some_and(|actor| actor.slide.is_some())
            && self.release_slide(id, tick)
            && self.try_emit_tracked_stop(id, point, tick)
    }

    /// Marks an explicit transition from an active tracked path to stopped on `tick`,
    /// suppressing only same-tick duplicate `0x03FB` frames.
    pub(crate) fn try_emit_tracked_stop(
        &mut self,
        actor_id: u32,
        pos: Position,
        tick: u64,
    ) -> bool {
        let Some(mirrored) = self.actors.get_mut(&actor_id) else {
            return true;
        };
        if mirrored.last_stop_tick == Some(tick) {
            return false;
        }
        mirrored.stopped_sent = true;
        mirrored.last_stop_tick = Some(tick);
        mirrored.active_move = None;
        mirrored.last_known_pos = pos;
        mirrored.predicted_pos = pos;
        mirrored.predicted_tick = tick;
        true
    }

    /// Updates the speed used for dead-reckoning an active move (e.g. while client-local
    /// `ActionSpeedBoost` `def=254`/`def=253` decays smoothly over time, or seeding base speed
    /// for pristine Standard Blitz `0x03F2` minion births whose wire speed field is `0.0`).
    pub(crate) fn update_active_move_speed(&mut self, actor_id: u32, speed: f32) {
        if let Some(mirrored) = self.actors.get_mut(&actor_id) {
            if !mirrored.is_hero && mirrored.move_speed_base <= 0.0 && speed > 0.0 {
                mirrored.move_speed_base = speed;
            }
            if let Some(active) = mirrored.active_move.as_mut() {
                active.speed = speed.max(0.0);
            }
        }
    }

    /// Records a newly issued `0x03F8` / `0x03F9` movement intent on this actor.
    pub(crate) fn record_move_issued(
        &mut self,
        actor_id: u32,
        destination: Position,
        target: Option<u32>,
        speed: f32,
        tick: u64,
    ) {
        if let Some(mirrored) = self.actors.get_mut(&actor_id) {
            if !mirrored.is_hero && mirrored.move_speed_base <= 0.0 && speed > 0.0 {
                mirrored.move_speed_base = speed;
            }
            mirrored.advance_prediction(tick);
            // Rise d8f6ff75: Gwen reaches the fountain corner in less
            // than a second. A receiver advancing at StatBlock speed is
            // already two units behind at the turn. Bound both predictions
            // on this first leg, retaining the normal correction throttle.
            mirrored.departure_walk = (mirrored.active_move.is_none()
                && target.is_none()
                && speed > mirrored.effective_speed()
                && (destination.x - mirrored.predicted_pos.x)
                    .hypot(destination.y - mirrored.predicted_pos.y)
                    <= speed
                && mirrored.rise_homeguard.is_some_and(|id| {
                    mirrored
                        .active_buffs
                        .get(&id)
                        .is_some_and(|end| *end > tick)
                }))
            .then_some(mirrored.predicted_pos);
            // A pursuit may run out of path before the next target update
            // without an explicit stop. The receiver then waits at the old
            // waypoint while the simulation continues past it.
            let stalled = mirrored.active_move.is_some_and(|path| {
                path.target.is_some()
                    && path.destination == mirrored.predicted_pos
                    && path.destination != destination
            });
            // A correction partway through a point walk can be the last
            // public origin when pursuit takes over at the waypoint. Rebase
            // once there, as for a walk accelerated by Rally.
            let from_waypoint = mirrored.active_move.is_some_and(|path| {
                path.target.is_none()
                    && (mirrored.has_rally_speed(tick)
                        || (mirrored.last_corr_tick.is_some_and(|last| last > path.tick)
                            && path.destination != destination
                            && (path.destination.x - mirrored.predicted_pos.x)
                                .hypot(path.destination.y - mirrored.predicted_pos.y)
                                <= path.speed / TICK_HZ as f32))
            });
            mirrored.pursuit_restart = (target.is_some()
                && (stalled
                    || from_waypoint
                    || (mirrored.active_move.is_none()
                        && mirrored.last_stop_tick.is_some_and(|stop| tick > stop + 1))))
            .then_some(tick);
            mirrored.active_move = Some(MirroredMove {
                destination,
                target,
                tick,
                speed,
            });
            mirrored.stopped_sent = false;
        }
    }
}

/// Actor ID and level count of a `0x0434` that raises a level.
fn level_gain(message: &Message) -> Option<(u32, f32)> {
    if message.known_opcode() != Some(Opcode::LevelUp) {
        return None;
    }
    let level = halcyon_protocol::LevelUpBody::read_exact_or_padded(&message.body).ok()?;
    let id = level.actor.checked_sub(1499)?;
    (level.operand > 0).then(|| (id, f32::from(level.operand as u8)))
}

/// Sum of later additive `0x041C` deltas for the same actor/index/layer in the
/// same purchase batch so intermediate component removals use the true maximum.
fn later_attribute_delta(rest: &[Message], actor: u32, index: u8, layer: u8) -> f32 {
    rest.iter()
        .filter(|m| m.known_opcode() == Some(Opcode::ModifyActorAttribute))
        .filter_map(AttributeChange::read)
        .filter(|a| a.actor == actor && a.index == index && a.layer == layer && a.set_mode == 0)
        .map(|a| a.value)
        .sum()
}

/// Current value after the client resizes a pool. The world already holds the new
/// maximum. A gain keeps the filled share, and a loss only clamps.
fn resized_pool(current: f32, delta: f32, new_maximum: Option<f32>) -> f32 {
    let Some(new_maximum) = new_maximum else {
        return if delta > 0.0 {
            current + delta
        } else {
            current
        };
    };
    let old_maximum = new_maximum - delta;
    if delta <= 0.0 {
        current.min(new_maximum).max(0.0)
    } else if current > 0.0 && old_maximum > 0.0 {
        (current + current * (delta / old_maximum)).min(new_maximum)
    } else {
        current
    }
}

fn hero_pool_growth(template: u16) -> (f32, f32) {
    use std::sync::OnceLock;
    static TABLE: OnceLock<std::collections::BTreeMap<u16, (f32, f32)>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let data = halcyon_data::GameData::builtin();
        data.manifest
            .iter()
            .filter_map(|m| {
                let name = m.name.trim_matches('*');
                data.unit(name)
                    .map(|u| (m.entity_type_id, (u.hp_per_level, u.energy_per_level)))
            })
            .collect()
    });
    table.get(&template).copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::messages;
    use super::*;
    use halcyon_protocol::Opcode;

    fn unexpected_elevation() -> f32 {
        panic!("only a hero snap may sample terrain")
    }

    #[test]
    fn aral_replacement_keeps_fractional_recharge_and_travel_through_death() {
        use crate::modes::scene::spawn_stage::periodic_instance;
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(395, 0, 1500, 1, 16);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let grant = |def, seconds| {
            BuffApplication {
                prefix: BuffPrefix::timed_self(1500, periodic_instance(def, 1), def, seconds),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let timer = BuffDefinition::GwenPerkTimer;
        let travel = BuffDefinition::ItemTravel;
        mirror.observe_sent(&grant(timer, 0.759), 1);
        assert_eq!(
            mirror.get(1).unwrap().active_buffs[&periodic_instance(timer, 1)],
            17
        );
        let controller = grant(travel, -1.);
        mirror.observe_sent(&controller, 2);
        mirror.observe_sent(&Message::actor_death(1500, 1501), 3);
        assert!(
            !mirror
                .get(1)
                .unwrap()
                .active_buffs
                .contains_key(&periodic_instance(timer, 1))
        );
        let mut frame = super::super::SeatTickFrame::default();
        frame.phase5_cleanup_clock.push(controller);
        mirror.close_replaced_grants(100, &mut frame, &[travel]);
        assert_eq!(
            frame.phase5_cleanup_clock[0]
                .buff_mutation()
                .unwrap()
                .instance,
            periodic_instance(travel, 1)
        );
    }

    #[test]
    fn fog_retires_only_a_previously_delivered_charge() {
        check_charge_end(
            halcyon_sim::SimBuffKind::AmaelCharged,
            BuffDefinition::AmaelACharged,
        );
        check_charge_end(
            halcyon_sim::SimBuffKind::ViolaDissonanzaReady,
            BuffDefinition::ViolaGrantDissonanza,
        );
    }

    fn check_charge_end(kind: halcyon_sim::SimBuffKind, def: BuffDefinition) {
        let world = World::new(7, 6);
        let hero = world.entities.view(0);
        let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
        spawn.slot = 16;
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let instance = halcyon_sim::sim_buff_instance(1, kind);
        let grant = BuffApplication {
            prefix: BuffPrefix::timed_self(spawn.actor, instance, def, -1.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let end = BuffMutation {
            target: spawn.actor,
            instance,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        assert!(!mirror.witnessed_charge_end(1, &end));
        mirror.observe_sent(&grant, 1);
        assert!(mirror.witnessed_charge_end(1, &end));
        assert!(!mirror.witnessed_charge_end(2, &end));
        assert!(!mirror.witnessed_charge_end(1, &grant));
        mirror.observe_sent(&end, 2);
        assert!(!mirror.witnessed_charge_end(1, &end));
    }

    #[test]
    fn fractional_field_slow_retires_once_on_the_replacement_step() {
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(430, 0, 1502, 1, 18);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let pulse = crate::abilities::hero_wire::packets::apply_buff(
            1502,
            1505,
            20594,
            BuffDefinition::Slow,
            0.15,
        )
        .unwrap();
        mirror.observe_sent(&pulse, 1);
        let mut opening = super::super::SeatTickFrame::default();
        opening.phase1_declare_aoi.push(pulse.clone());
        mirror.close_replaced_grants(1, &mut opening, &[BuffDefinition::Slow]);
        assert_eq!(opening.phase1_declare_aoi, std::slice::from_ref(&pulse));
        let mut frame = super::super::SeatTickFrame::default();
        frame.phase4_impacts_health.push(pulse.clone());
        for _ in 0..2 {
            mirror.close_replaced_grants(5, &mut frame, &[BuffDefinition::Slow]);
        }
        assert_eq!(frame.phase4_impacts_health.len(), 2);
        assert!(frame.phase4_impacts_health[0].is(Opcode::CancelBuff));
        assert_eq!(frame.phase4_impacts_health[1], pulse);
    }

    #[test]
    fn aral_field_pulses_keep_the_fractional_step_for_casters_heroes_and_creeps() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use BuffDefinition::{Cleanse, FlickerBSlow, SamuelBStandingInDarkField};
        // 1103a103 at 400.60 and 1104a104 at 233.65. Flicker's
        // caster returns to sight three steps into the original pulse.
        for (actor, source, instance, def) in [
            // 1104a104 +787, Malene's Shadow Dash pulses at 399.55..400.35.
            (1501, 1501, 18703, Cleanse),
            (1505, 1505, 19054, SamuelBStandingInDarkField),
            (1501, 1502, 15428, FlickerBSlow),
            (2731, 1502, 15429, FlickerBSlow),
        ] {
            let mut mirror = ClientActorMirror::default();
            let spawn = if actor == 2731 {
                EntitySpawnBody::new(266, EntitySpawnBody::MINION_SKIN, actor, 50, 2).encode()
            } else {
                HeroSpawnBody::new(430, 0, actor, 1, 18).encode()
            };
            mirror.observe_declaration(&spawn, 0, true);
            let pulse = apply_buff(actor, source, instance, def, 0.15).unwrap();
            let mut frame = super::super::SeatTickFrame::default();
            frame.phase4_impacts_health.push(pulse.clone());
            mirror.close_replaced_grants(1, &mut frame, &[def]);
            mirror.observe_sent(&pulse, 1);
            mirror.close_replaced_grants(1, &mut frame, &[def]);
            assert_eq!(frame.phase4_impacts_health, std::slice::from_ref(&pulse));
            assert_eq!(mirror.get(actor - 1499).unwrap().active_buffs[&instance], 5);
            if def == FlickerBSlow {
                let update = BuffMutation {
                    target: actor,
                    instance,
                    change: BuffChange::Duration(0.1),
                    padding: &[],
                }
                .to_message()
                .unwrap();
                mirror.observe_sent(&update, 4);
            }
            mirror.close_replaced_grants(7, &mut frame, &[def]);
            assert_eq!(frame.phase4_impacts_health, std::slice::from_ref(&pulse));
            for _ in 0..2 {
                mirror.close_replaced_grants(5, &mut frame, &[def]);
            }
            let [end, next] = frame.phase4_impacts_health.as_slice() else {
                panic!("expected one cancellation before the replacement")
            };
            let mutation = end.buff_mutation().unwrap();
            assert!(end.is(Opcode::CancelBuff));
            assert_eq!((mutation.target, mutation.instance), (actor, instance));
            assert_eq!(*next, pulse);
        }
    }

    #[test]
    fn rise_replacements_only_retire_still_live_grants_once() {
        let world = World::new(7, 6);
        let hero = world.entities.view(0);
        let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
        spawn.slot = 16;
        for def in [
            BuffDefinition::BlockDebuffs,
            BuffDefinition::BlackfeatherUltBonusDefense,
            BuffDefinition::Slow,
        ] {
            let mut mirror = ClientActorMirror::default();
            mirror.observe_declaration(&spawn.encode(), 0, true);
            let grant = BuffApplication {
                prefix: BuffPrefix::timed_self(spawn.actor, 5001, def, 0.5),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            mirror.observe_sent(&grant, 1);
            let mut frame = super::super::SeatTickFrame {
                phase4_impacts_health: vec![grant.clone()],
                ..Default::default()
            };
            mirror.close_replaced_grants(11, &mut frame, &[def]);
            assert_eq!(frame.phase4_impacts_health, std::slice::from_ref(&grant));
            mirror.close_replaced_grants(10, &mut frame, &[def]);
            mirror.close_replaced_grants(10, &mut frame, &[def]);
            let [cancel, replacement] = frame.phase4_impacts_health.as_slice() else {
                panic!("expected one retirement")
            };
            assert!(cancel.is(Opcode::CancelBuff));
            assert_eq!(cancel.buff_mutation().unwrap().instance, 5001);
            assert_eq!(*replacement, grant);
        }
    }

    #[test]
    fn visibility_toggle_preserves_continuous_movement_and_never_emits_minion_0409() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let (hero_id, hero_pos, spawn_msg) = {
            let hero = world.entities.view(1);
            let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
            spawn.slot = 15;
            (hero.id, hero.position(), spawn.encode())
        };

        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn_msg, 0, false);
        assert!(mirror.knows(hero_id));

        let dest = Position {
            x: hero_pos.x - 10.0,
            y: hero_pos.y,
        };
        mirror.record_move_issued(hero_id, dest, None, 4.0, 10);
        // Crossing into and out of visibility never resets active_move or dead-reckoning state.
        mirror.set_visible(hero_id, true, 20);
        assert!(mirror.get(hero_id).unwrap().visible);
        assert_eq!(
            mirror
                .get(hero_id)
                .unwrap()
                .active_move
                .map(|m| m.destination),
            Some(dest)
        );
        mirror.set_visible(hero_id, false, 30);
        assert!(!mirror.get(hero_id).unwrap().visible);
        assert_eq!(
            mirror
                .get(hero_id)
                .unwrap()
                .active_move
                .map(|m| m.destination),
            Some(dest)
        );

        // Unowned lane minion protective sync must NEVER emit 0x0409 even on >5u drift (Gate #38).
        let minion_spawn =
            EntitySpawnBody::new(266, EntitySpawnBody::MINION_SKIN, 2050, 50, 2).encode();
        mirror.observe_declaration(&minion_spawn, 0, false);
        let minion_id = 2050 - 1499;
        let mut out = Vec::new();
        assert!(mirror.protective_position_sync(
            minion_id,
            Position { x: 12.0, y: 0.0 },
            unexpected_elevation,
            10,
            &mut out
        ));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::MoveToCorrection]
        );
    }

    #[tokio::test]
    async fn fold_devour_follows_the_carrier_only_while_eaten() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("standard_bots_solo", None, None);
        let room = shared.lock().unwrap();
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(260, 0, 1500, 1, 16);
        spawn.position = [0.; 3];
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let grant = crate::abilities::hero_wire::packets::apply_buff(
            1500,
            1505,
            9123,
            BuffDefinition::GrumpjawEaten,
            3.,
        )
        .unwrap();
        mirror.observe_frame(&[grant], 1, 0, Some(&room.world));
        let mut out = Vec::new();
        for (tick, x, expected) in [(2, 0.22, false), (58, 0.66, true), (61, 1.32, true)] {
            assert_eq!(
                mirror.protective_position_sync(
                    1,
                    Position { x, y: 0. },
                    unexpected_elevation,
                    tick,
                    &mut out
                ),
                expected
            );
        }
        let end = BuffMutation {
            target: 1500,
            instance: 9123,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        mirror.observe_sent(&end, 61);
        assert!(!mirror.protective_position_sync(
            1,
            Position { x: 2., y: 0. },
            unexpected_elevation,
            63,
            &mut out
        ));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn hero_prediction_tracks_a_local_slow_and_its_expiry_without_corrections() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0.; 3];
        spawn.move_speed = 3.9;
        spawn.move_speed_bonus = 0.;
        spawn.move_speed_pct = 0.;
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.record_move_issued(1, Position { x: 20., y: 0. }, None, spawn.move_speed, 0);
        // Blitz 7576ff74: Grumpjaw A slows Reza by 65% for 2.5s.
        let mut pos = Position { x: 0., y: 0. };
        let mut out = Vec::new();
        for tick in 1..=4 * TICK_HZ {
            let speed = if tick <= 5 * TICK_HZ / 2 {
                spawn.move_speed * 0.35
            } else {
                spawn.move_speed
            };
            mirror.update_active_move_speed(1, speed);
            pos.x += speed / TICK_HZ as f32;
            assert!(!mirror.protective_position_sync(1, pos, unexpected_elevation, tick, &mut out));
        }
        assert!(out.is_empty());
        assert!((mirror.get(1).unwrap().predicted_pos.x - pos.x).abs() < 1e-4);
    }

    #[test]
    fn homeguard_departure_bounds_the_first_turn_for_both_walk_speeds() {
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(242, 0, 1500, 4, 16);
        spawn.position = [0.; 3];
        spawn.move_speed = 3.65;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let actor = mirror.get_mut(1).unwrap();
        actor.rise_homeguard = Some(17);
        actor.active_buffs.insert(17, 5 * TICK_HZ);
        let goal = Position { x: 4.75, y: 0. };
        let speed = spawn.move_speed + 2.;
        mirror.record_move_issued(1, goal, None, speed, 0);
        let mut walk = Position::default();
        let mut out = Vec::new();
        for tick in 1..=17 {
            walk = advance_towards(walk, goal, spawn.move_speed / TICK_HZ as f32);
            let pos = Position {
                x: (speed * tick as f32 / TICK_HZ as f32).min(goal.x),
                y: 0.,
            };
            assert!((pos.x - walk.x).hypot(pos.y - walk.y) < 1.);
            if mirror.protective_position_sync(1, pos, unexpected_elevation, tick, &mut out) {
                walk = pos;
            }
        }
        assert_eq!(out.len(), 2);
        mirror.record_move_issued(1, Position { x: 24., y: 4. }, None, speed, 18);
        assert!(mirror.get(1).unwrap().departure_walk.is_none());
    }

    #[test]
    fn capped_walk_debits_the_old_bonus_before_adding_boot_speed() {
        let mut spawn = HeroSpawnBody::new(242, 0, 1500, 4, 16);
        spawn.move_speed = 4.;
        let capped_bonus = MoveSpeedSnapshot::MAX_HERO_SPEED - spawn.move_speed;
        spawn.move_speed_bonus = capped_bonus;
        spawn.move_speed_pct = 0.;
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        assert_eq!(
            mirror.get(1).unwrap().effective_speed(),
            MoveSpeedSnapshot::MAX_HERO_SPEED
        );
        let mut out = vec![AttributeChange::flat_move_speed(spawn.actor, 0.3).message()];
        mirror.observe_sent(&out[0], 1);
        ClientActorMirror::sync_flat(
            mirror.get_mut(1).unwrap(),
            wire_id(1),
            capped_bonus,
            LIVE_SPEED_FLAT_EPSILON,
            &mut out,
        );
        let mut flat = capped_bonus;
        assert_eq!(out.len(), 2);
        for row in out {
            flat += AttributeChange::read(&row).unwrap().value;
            assert!(spawn.move_speed + flat <= MoveSpeedSnapshot::MAX_HERO_SPEED);
        }
        assert!(
            (spawn.move_speed + flat - mirror.get(1).unwrap().effective_speed()).abs() < 1e-5,
            "replayed {}, mirror {}",
            spawn.move_speed + flat,
            mirror.get(1).unwrap().effective_speed()
        );
    }

    #[test]
    fn pursuit_bounds_unadvertised_travel_without_repeating_corrections() {
        // Blitz f4fa6f7e: 371 at 242.25s, no 372, uninterrupted walking
        // until the face-target correction at 247.65s.
        for explicit_speed in [false, true] {
            let mut mirror = ClientActorMirror::default();
            let mut spawn = HeroSpawnBody::new(242, 0, 1500, 4, 16);
            spawn.position = [0.; 3];
            spawn.move_speed = 4.6;
            mirror.observe_declaration(&spawn.encode(), 0, true);
            let mut grant = |instance, definition| {
                let message = BuffApplication {
                    prefix: BuffPrefix::timed_self(spawn.actor, instance, definition, 2.),
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .unwrap();
                mirror.observe_sent(&message, 0);
            };
            grant(1, BuffDefinition::CatherineMercilessPursuitStun);
            if explicit_speed {
                grant(2, BuffDefinition::CatherineMercilessPursuitSpeed);
            }
            assert_eq!(
                mirror.get(1).unwrap().pending_attack,
                Some((1, BuffDefinition::CatherineMercilessPursuitStun))
            );
            let goal = Position { x: 40., y: 0. };
            let mut pos = Position::default();
            let mut out = Vec::new();
            let boosted = spawn.move_speed + 2.75;
            mirror.record_move_issued(1, goal, None, boosted, 0);
            for tick in 1..=3 * TICK_HZ {
                let speed = if tick < 2 * TICK_HZ {
                    boosted
                } else {
                    spawn.move_speed
                };
                pos.x += speed / TICK_HZ as f32;
                mirror.update_active_move_speed(1, speed);
                if mirror.protective_position_sync(1, pos, unexpected_elevation, tick, &mut out) {
                    let ordinary = spawn.move_speed * tick as f32 / TICK_HZ as f32;
                    assert!(pos.x - ordinary < PROTECTIVE_CORRECTION_MAX_DIST);
                    // Leave room for a preceding homeguard leg (Rise d8f6ff75).
                    assert!(pos.x - ordinary + 2. < PROTECTIVE_CORRECTION_MAX_DIST);
                    assert_eq!(out, [Message::position(wire_id(1), pos.x, pos.y)]);
                }
            }
            assert_eq!(out.len(), usize::from(!explicit_speed));
        }
    }

    #[test]
    fn recast_reveal_restores_only_unseen_self_grants() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let grant = |source, id, definition| {
            crate::abilities::hero_wire::packets::apply_buff(1500, source, id, definition, 1.)
                .unwrap()
        };
        for (id, def) in [
            (41, BuffDefinition::VaryaBChargingFx),
            (42, BuffDefinition::InaraCHasDashAvailable),
        ] {
            let original = grant(1500, id, def);
            let actor = mirror.get(1).unwrap();
            assert!(actor.missing_recast_grant(1500, &original));
            assert!(!actor.missing_recast_grant(1501, &original));
            assert!(!actor.missing_recast_grant(1500, &grant(1501, id, def)));
            assert!(
                !actor
                    .missing_recast_grant(1500, &grant(1500, id, BuffDefinition::InaraCSpeedBoost))
            );
            mirror.observe_sent(&original, 1);
            assert!(!mirror.get(1).unwrap().missing_recast_grant(1500, &original));
        }
    }

    #[test]
    fn hidden_summon_cleanup_requires_a_combat_child_declaration() {
        let mut mirror = ClientActorMirror::default();
        for (template, actor, slot, summon) in [
            (247, 2434, 40, true),
            (289, 2435, 41, false),
            (277, 2436, 42, false),
        ] {
            let spawn = EntitySpawnBody::new(template, 0, actor, slot, 2);
            mirror.observe_declaration(&spawn.encode(), 1, false);
            let declared = mirror.get(actor - 1499).unwrap();
            assert!(!declared.visible);
            assert_eq!(declared.is_summon, summon);
        }
    }

    #[test]
    fn rally_rebases_point_to_pursuit_once() {
        for boosted in [false, true] {
            let (_, mut mirror) = blitz_hero(700., 1000., 0.);
            if boosted {
                let grant = crate::abilities::hero_wire::packets::apply_buff(
                    1500,
                    1503,
                    31,
                    BuffDefinition::InaraCSpeedBoost,
                    9.,
                )
                .unwrap();
                mirror.observe_sent(&grant, 1);
            }
            let goal = Position { x: 5., y: 1. };
            mirror.record_move_issued(1, goal, None, 4., 2);
            mirror.record_move_issued(1, goal, Some(2), 4., 3);
            assert_eq!(mirror.get(1).unwrap().pursuit_restart, boosted.then_some(3));
            mirror.record_move_issued(1, goal, Some(2), 4., 4);
            assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
        }
    }

    #[test]
    fn pursuit_rebases_at_a_waypoint_after_a_mid_walk_correction() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let waypoint = Position { x: 17.06, y: 6.5 };
        let goal = Position { x: 33., y: 5.7 };
        mirror.record_move_issued(1, waypoint, None, 4.9, 1);
        mirror.observe_sent(&Message::position(1500, 11.73, 6.05), 39);
        mirror.record_move_issued(1, goal, Some(2), 4.9, 61);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, Some(61));
        mirror.record_move_issued(1, goal, Some(2), 4.9, 62);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
    }

    #[test]
    fn rally_bounds_pursuit_drift_but_leaves_point_orders_alone() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let pulse = crate::abilities::hero_wire::packets::apply_buff(
            1500,
            1503,
            32,
            BuffDefinition::InaraCSpeedBoost,
            7.,
        )
        .unwrap();
        mirror.observe_sent(&pulse, 1);
        mirror.observe_sent(&Message::position(1500, 0., 0.), 1);
        let goal = Position { x: 10., y: 0. };
        let actor = mirror.get_mut(1).unwrap();
        actor.move_speed_base = 4.;
        actor.move_speed_flat = 0.;
        actor.move_speed_pct = 0.;
        let point = Position { x: 2.4, y: 0. };
        mirror.record_move_issued(1, goal, None, 6., 2);
        assert!(!mirror.get(1).unwrap().needs_pursuit_anchor(point, 9));
        mirror.record_move_issued(1, goal, Some(2), 6., 3);
        assert!(!mirror.get(1).unwrap().needs_pursuit_anchor(point, 8));
        assert!(mirror.get(1).unwrap().needs_pursuit_anchor(point, 9));
        mirror.observe_sent(&Message::position(1500, point.x, point.y), 9);
        assert!(!mirror.get(1).unwrap().needs_pursuit_anchor(point, 10));
    }

    #[test]
    fn strafe_reserves_only_the_opening_handle_through_its_expiration_tick() {
        use crate::modes::scene::spawn_stage::periodic_instance;
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(250, 0, 1500, 1, 16);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let def = BuffDefinition::SawStrafe;
        let first = periodic_instance(def, 1);
        for id in [first, first + 1] {
            let grant =
                crate::abilities::hero_wire::packets::apply_buff(1500, 1500, id, def, 1.5).unwrap();
            mirror.observe_sent(&grant, 1622);
        }
        let buffs = &mirror.get(1).unwrap().active_buffs;
        assert_eq!(buffs[&first], 1653);
        assert_eq!(buffs[&(first + 1)], 1652);
        let cancel = BuffMutation {
            target: 1500,
            instance: first,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        mirror.observe_sent(&cancel, 1652);
        assert!(!mirror.get(1).unwrap().active_buffs.contains_key(&first));
    }

    #[test]
    fn rise_coalesced_walk_advances_only_along_the_published_leg() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(440, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.tick = 30 * TICK_HZ;
        world.entities.set_position(0, Position::default());
        world
            .command(1, halcyon_sim::Command::MoveTo(Position { x: 8., y: 0. }))
            .unwrap();
        world.step();
        assert!(world.entities.walked_position(0, world.tick).is_some());
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(261, 0, 1500, 1, 16);
        spawn.position = [8., 0., -57.];
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let old = Position { x: 4., y: -57. };
        mirror.record_move_issued(1, old, Some(2), 4.4, world.tick - 1);
        let actor = mirror.get_mut(1).unwrap();
        actor.visible = false;
        actor.hero.as_mut().unwrap().waypoint = Some(old);
        actor.predicted_pos = Position { x: 9., y: -57. };
        mirror.observe_published_walks(&world);
        let hero = mirror.get(1).unwrap().hero.as_ref().unwrap();
        assert!((hero.position[0] - 7.78).abs() < 0.0001);
        assert_eq!(hero.position[2], -57.);
        assert_eq!(hero.waypoint, Some(old));
    }

    #[test]
    fn blitz_point_walk_corrects_unpublished_speed_before_a_turn() {
        for speed_delta in [2.75, 1.74] {
            let mut mirror = ClientActorMirror::default();
            let mut spawn = HeroSpawnBody::new(242, 0, 1500, 1, 16);
            spawn.hp = 100.;
            mirror.observe_declaration(&spawn.encode(), 0, true);
            mirror.record_move_issued(1, Position { x: 40., y: 0. }, None, 7.35, 0);
            let mut movement = Vec::new();
            for tick in 1..=8 {
                let point = Position {
                    x: tick as f32 * 0.2,
                    y: 0.,
                };
                mirror.anchor_pursuit_walk(
                    1,
                    Some((point, speed_delta)),
                    tick,
                    true,
                    &mut movement,
                );
            }
            assert_eq!(movement.len(), 1);
        }
    }

    #[test]
    fn pursuit_walk_only_counts_continuous_visible_steps() {
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(242, 0, 1500, 1, 16);
        spawn.hp = 100.;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.record_move_issued(1, Position { x: 40., y: 0. }, None, 7.35, 0);
        let mut movement = Vec::new();
        for tick in 1..=42 {
            let point = Position {
                x: tick as f32 * 7.35 / TICK_HZ as f32,
                y: 0.,
            };
            mirror.get_mut(1).unwrap().visible = tick != 15;
            let step = (tick != 20).then_some((point, 2.75));
            mirror.anchor_pursuit_walk(1, step, tick, false, &mut movement);
            if tick < 41 {
                assert!(movement.is_empty());
            } else if tick == 41 {
                assert_eq!(movement, [Message::position(1500, point.x, point.y)]);
            }
        }
        assert_eq!(movement.len(), 1);
    }

    #[test]
    fn pursuit_chase_only_counts_continuous_visible_steps() {
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(242, 0, 1500, 1, 16);
        spawn.hp = 100.;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.record_move_issued(1, Position { x: 40., y: 0. }, Some(2), 7.35, 0);
        let mut movement = Vec::new();
        let mut expected = Vec::new();
        for tick in 1..=42 {
            let point = Position {
                x: tick as f32 * 7.35 / TICK_HZ as f32,
                y: 0.,
            };
            mirror.get_mut(1).unwrap().visible = tick != 5;
            let step = (tick != 10).then_some((point, 2.75));
            mirror.anchor_pursuit_walk(1, step, tick, false, &mut movement);
            if tick > 10 && tick % 5 == 0 {
                expected.push(Message::position(1500, point.x, point.y));
            }
            assert_eq!(movement, expected, "tick {tick}");
        }
    }

    #[test]
    fn attack_origin_replaces_pad_height_before_a_flat_correction() {
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(254, 0, 1500, 1, 16);
        spawn.position = [-78., 1.267, 0.88];
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let origin = [30.625, 0.007, 4.596];
        let face = MoveAndFaceBody {
            actor: 1500,
            reference: 1503,
            values: origin,
        };
        for correction in [
            Message::position(1501, origin[0], origin[2]),
            Message::position(1500, origin[0] + 1., origin[2]),
        ] {
            mirror.observe_flush(&[face.encode_padded(), correction], 1);
            assert_eq!(
                mirror.get(1).unwrap().hero.as_ref().unwrap().position[1],
                spawn.position[1]
            );
        }
        mirror.observe_flush(
            &[
                face.encode_padded(),
                Message::position(1500, origin[0], origin[2]),
            ],
            2,
        );
        assert_eq!(
            mirror.get(1).unwrap().hero.as_ref().unwrap().position,
            origin
        );
    }

    #[test]
    fn aral_rally_refresh_keeps_the_latest_walk_boost_until_its_deadline() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let pulse = |id| {
            crate::abilities::hero_wire::packets::apply_buff(
                1500,
                1503,
                id,
                BuffDefinition::InaraCSpeedBoost,
                9.,
            )
            .unwrap()
        };
        mirror.observe_sent(&pulse(31), 1);
        mirror.observe_sent(&pulse(32), 5);
        let actor = mirror.get(1).unwrap();
        assert!(actor.has_rally_speed(181));
        assert!(!actor.has_rally_speed(185));
    }

    #[test]
    fn aral_long_walk_refreshes_its_origin_only_on_a_new_point_order() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        mirror.observe_sent(&Message::position(1500, -16., 0.), 10);
        let corner = Position { x: -35., y: -1. };
        let here = Position { x: -34., y: -1. };
        mirror.record_move_issued(1, corner, None, 4.9, 40);
        assert!(
            !mirror
                .get(1)
                .unwrap()
                .needs_turn_anchor(Position { x: -23., y: 0. }, 40)
        );
        mirror.record_move_issued(1, corner, None, 4.9, 90);
        let actor = mirror.get(1).unwrap();
        assert!(actor.needs_turn_anchor(here, 90));
        assert!(!actor.needs_turn_anchor(here, 91));
        assert!(!actor.needs_turn_anchor(Position { x: -26., y: -1. }, 90));
        assert!(!actor.needs_turn_anchor(Position { x: -18., y: 0. }, 90));
        mirror.record_move_issued(1, corner, Some(2), 4.9, 92);
        assert!(!mirror.get(1).unwrap().needs_turn_anchor(here, 92));
    }

    #[test]
    fn aral_pursuit_restores_an_origin_after_stopping_or_exhausting_the_path() {
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(242, 0, 1500, 4, 16);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let pos = Position::default();
        let goal = Position { x: 5., y: 1. };
        mirror.try_emit_tracked_stop(1, pos, 5);
        mirror.observe_sent(&Message::position(1500, 0., 0.), 6);
        assert!(mirror.recent_hero_corr(1, 8));
        assert!(mirror.recent_hero_corr(1, 13));
        assert!(!mirror.recent_hero_corr(1, 14));
        mirror.record_move_issued(1, goal, Some(2), 4., 8);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, Some(8));
        mirror.record_move_issued(1, goal, Some(3), 4., 12);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
        mirror.try_emit_tracked_stop(1, pos, 15);
        mirror.record_move_issued(1, goal, None, 4., 20);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
        mirror.record_move_issued(1, goal, Some(2), 4., 21);
        mirror.record_move_issued(1, goal, Some(2), 4., 60);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
        mirror.record_move_issued(1, pos, Some(2), 4., 61);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, Some(61));
        mirror.record_move_issued(1, goal, Some(2), 4., 64);
        assert_eq!(mirror.get(1).unwrap().pursuit_restart, None);
    }

    #[test]
    fn fold_pursuit_reports_the_first_post_release_step_once() {
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(259, 0, 1504, 1, 21);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.observe_sent(&Message::position(1504, -21., 0.), 100);
        mirror.record_move_issued(5, Position { x: -19., y: 0. }, Some(6), 6.1, 103);
        let actor = mirror.get(5).unwrap();
        let point = Position { x: -20.695, y: 0. };
        assert!(actor.resumes_from_release(point, 103));
        assert!(!actor.resumes_from_release(point, 104));
        assert!(!actor.resumes_from_release(Position { x: -20., y: 0. }, 103));
    }

    #[test]
    fn orbit_keeps_the_owner_moving_across_a_checkpoint_until_detachment() {
        use halcyon_protocol::{OrbitAction, OrbitPosition};
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(
            halcyon_data::EntityTemplate::Idris.as_raw().into(),
            0,
            1500,
            1,
            17,
        );
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let position = OrbitPosition {
            x_bits: (-3.58f32).to_bits(),
            y_bits: 0,
            z_bits: 3f32.to_bits(),
        };
        let start = OrbitAction::Start {
            actor: 1500,
            unknown: [0; 2],
            center: 1505,
            parameter: 0,
            position,
            padding: None,
        };
        mirror.observe_sent(&start.to_message(), 8797);
        assert!(mirror.in_forced_move(1, 8800));
        let end = OrbitAction::Cancel {
            actor: 1500,
            position,
            padding: None,
        };
        mirror.observe_sent(&end.to_message(), 8823);
        assert!(!mirror.in_forced_move(1, 8824));
        assert_eq!(
            mirror.get(1).unwrap().predicted_pos,
            Position { x: -3.58, y: 3. }
        );
    }

    #[test]
    fn aral_pursuit_without_a_grant_uses_the_last_delivered_origin() {
        let mut mirror = ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(242, 0, 1500, 2, 21);
        spawn.move_speed = 4.6;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.observe_sent(&Message::position(1500, 30., 6.), 100);
        mirror.record_move_issued(1, Position { x: 0., y: 6. }, None, 7.35, 101);
        let actor = mirror.get(1).unwrap();
        assert!(!actor.needs_pursuit_anchor(Position { x: 20., y: 6. }, 140));
        assert!(actor.needs_pursuit_anchor(Position { x: 16., y: 6. }, 140));
        mirror.observe_sent(&Message::position(1500, 16., 6.), 140);
        assert!(
            !mirror
                .get(1)
                .unwrap()
                .needs_pursuit_anchor(Position { x: 15., y: 6. }, 141)
        );
    }

    #[test]
    fn aral_travel_debits_before_kit_haste_and_limits_dead_recovery() {
        let mut mirror = ClientActorMirror::default();
        let spawn = HeroSpawnBody::new(242, 0, 1500, 4, 16);
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let actor = mirror.get_mut(1).unwrap();
        actor.move_speed_base = 3.9;
        actor.move_speed_flat = 3.5;
        let flat = |v| AttributeChange::flat_move_speed(1500, v).message();
        let mut frame = super::super::SeatTickFrame::default();
        frame.phase1_declare_aoi.push(flat(0.4));
        frame.phase4_impacts_health.push(flat(-0.5));
        mirror.order_aral_travel(1, 1, &mut frame);
        assert_eq!(frame.into_combined(), [flat(-0.5), flat(0.4)]);

        let mut impact = super::super::SeatTickFrame::default();
        let other = AttributeChange::flat_move_speed(1501, 1. / 6.).message();
        impact.phase4_impacts_health = vec![flat(1. / 6.), other.clone(), flat(-1. / 6.)];
        mirror.order_aral_travel(1, 1, &mut impact);
        assert_eq!(
            impact.into_combined(),
            [flat(-1. / 6.), other, flat(1. / 6.)]
        );

        let mut living = super::super::SeatTickFrame::default();
        mirror.observe_sent(&flat(1. / 6.), 2);
        mirror.order_aral_travel(1, 2, &mut living);
        assert_eq!(living.phase1_declare_aoi.len(), 1);
        assert!(mirror.get(1).unwrap().effective_speed() <= 7.5);
        mirror.get_mut(1).unwrap().dead = true;
        let mut frame = super::super::SeatTickFrame::default();
        mirror.observe_sent(&flat(0.5), 2);
        mirror.order_aral_travel(1, 2, &mut frame);
        assert_eq!(frame.phase1_declare_aoi.len(), 1);
        assert!(mirror.get(1).unwrap().effective_speed() <= 7.5);
    }

    #[test]
    fn protective_sync_skips_terrain_for_walking_and_corrections_up_to_five_units() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0.; 3];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let speed = 10.;
        mirror.record_move_issued(1, Position { x: 20., y: 0. }, None, speed, 0);
        let mut out = Vec::new();
        let step = speed / TICK_HZ as f32;
        for tick in 1..=4 {
            let pos = Position {
                x: step * tick as f32,
                y: 0.,
            };
            assert!(!mirror.protective_position_sync(1, pos, unexpected_elevation, tick, &mut out));
        }
        assert!(out.is_empty());
        let pos = Position {
            x: 5. * step + 5.,
            y: 0.,
        };
        assert!(mirror.protective_position_sync(1, pos, unexpected_elevation, 5, &mut out));
        assert_eq!(out, [Message::position(1500, pos.x, pos.y)]);
    }

    #[test]
    fn protective_sync_suppresses_small_drift_smooths_medium_and_snaps_large() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0.0, 0.0, 0.0];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);

        let mut out = Vec::new();
        // 0.3u drift -> suppressed
        assert!(!mirror.protective_position_sync(
            1,
            Position { x: 0.3, y: 0.0 },
            unexpected_elevation,
            1,
            &mut out
        ));
        assert!(out.is_empty());

        // 2.0u drift -> single 0x042E correction
        assert!(mirror.protective_position_sync(
            1,
            Position { x: 2.0, y: 0.0 },
            unexpected_elevation,
            2,
            &mut out
        ));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::MoveToCorrection]
        );

        // 9.0u abnormal desync -> 0x0409(flag=0) + 0x042E
        out.clear();
        assert!(mirror.protective_position_sync(
            1,
            Position { x: 11.0, y: 0.0 },
            || 1.3,
            3,
            &mut out
        ));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::TeleportTo, Opcode::MoveToCorrection]
        );
        let (tp, _) = TeleportToBody::read_with_padding(&out[0].body).unwrap();
        assert_eq!(tp.flag, 0);
        assert_eq!(tp.position, [11.0, 1.3, 0.0]);
    }

    #[test]
    fn portal_snap_includes_a_following_walk_but_never_a_preceding_one() {
        let mut world = World::new(3, 2);
        let exit = Position::default();
        world.entities.set_position(0, exit);
        world
            .command(1, halcyon_sim::Command::MoveTo(Position { x: 8., y: 0. }))
            .unwrap();
        world.step();
        let walked = world.entities.walked_position(0, world.tick).unwrap();
        assert_ne!(walked, exit);
        let check = |world: &World, expected: Position| {
            let mut out = Vec::new();
            encode_forced_move(
                world,
                1,
                ForcedMoveKind::Portal,
                Position { x: -4., y: 0. },
                exit,
                0.,
                0.,
                0.,
                &mut out,
            );
            assert_eq!(
                out,
                [
                    Message::actor_relocation(1500, messages::movement_point(world, expected), 0),
                    Message::position(1500, expected.x, expected.y),
                ]
            );
        };
        check(&world, walked);
        world.entities.set_position(0, exit);
        check(&world, exit);
        world.entities.set_position(0, walked);
        world.tick += 1;
        check(&world, exit);
    }

    #[test]
    fn aral_blink_lands_at_the_ground_height() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
            .install_map_data(halcyon_data::GameData::builtin())
            .unwrap();
        let id = world.entities[0].id;
        let origin = world.entities.position(0);
        let pad = world.aral_hero_pad(id).unwrap();
        for destination in [pad, Position { x: 0., y: 4. }] {
            let expected = messages::movement_point(&world, destination);
            assert_ne!(expected[1], 0.);
            let mut out = Vec::new();
            encode_forced_move(
                &world,
                id,
                ForcedMoveKind::Blink,
                origin,
                destination,
                80.,
                0.,
                0.1,
                &mut out,
            );
            let relocation = out.iter().find(|m| m.is(Opcode::TeleportTo)).unwrap();
            let (sent, _) = TeleportToBody::read_with_padding(&relocation.body).unwrap();
            assert_eq!(sent.position, expected);
            assert_eq!(sent.flag, 1);
        }
    }

    #[test]
    fn stop_deduplication_suppresses_double_stop() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let pos = Position { x: 4.0, y: 1.0 };
        mirror.record_move_issued(1, pos, None, 3.5, 1);
        assert!(mirror.should_emit_stop(1, pos, 2));
        assert!(!mirror.should_emit_stop(1, pos, 2));
    }

    #[test]
    fn full_broadcast_respawn_clears_death_state_without_enter_aoi_snap() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let (hero_id, spawn_msg) = {
            let hero = world.entities.view(1);
            let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
            spawn.slot = 15;
            (hero.id, spawn.encode())
        };
        let wire = u32::from(wire_id(hero_id));
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn_msg, 0, true);
        // Client witnessed death + dead state via full-map broadcast.
        mirror.observe_sent(&Message::actor_death(wire, 1500), 10);
        mirror.observe_sent(&ActorDeadBody { actor: wire }.encode_padded(), 46);
        assert!(mirror.get(hero_id).unwrap().dead);
        assert!(mirror.can_emit_respawn(hero_id));

        // Full-map 0x0432 ActorRespawn immediately revives the mirrored hero at fountain.
        let pos = Position { x: 12.0, y: 3.0 };
        mirror.mark_respawn_emitted(hero_id, pos, 200, None);
        assert!(!mirror.get(hero_id).unwrap().dead);
        assert!(!mirror.can_emit_respawn(hero_id));
        assert_eq!(mirror.get(hero_id).unwrap().last_known_pos, pos);
    }

    #[test]
    fn flat_respawn_keeps_the_mirrored_hero_elevation() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let hero = world.entities.view(1);
        let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
        spawn.slot = 15;
        spawn.position[1] = 2.5;
        let actor = u32::from(wire_id(hero.id));
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        // Every c65272bb 0432 is flat. An ARAL 0432 carries its pad elevation.
        for (sent, kept) in [(0., 2.5), (1.3, 1.3), (0., 1.3)] {
            let respawn = ActorRespawnBody {
                actor,
                position: [12., sent, 3.],
            };
            mirror.observe_sent(&respawn.encode_padded(), 200);
            let seen = mirror.get(hero.id).unwrap().hero.as_ref().unwrap();
            assert_eq!(seen.position, [12., kept, 3.]);
        }
        // A living hero's blink uses the same flag and can land at zero.
        let landing = [8., 0., 2.];
        mirror.observe_sent(
            &Message::actor_relocation(actor, landing, RESPAWN_APPROACH_FLAG),
            201,
        );
        let seen = mirror.get(hero.id).unwrap().hero.as_ref().unwrap();
        assert_eq!(seen.position, landing);
    }

    fn blitz_steered_walks(seed: u64, roster: [&str; 6], until: u64) {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_seeded_solo_room(
                KnownQueue::BlitzBotsSolo.as_str(),
                Some(roster),
                Some(halcyon_types::BotDifficulty::Medium),
                Some(seed),
            );
        let mut room = shared.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = true;
        }
        let mut headings = std::collections::BTreeMap::new();
        let mut steered = 0;
        for tick in 1..=until {
            room.tick();
            while rx.try_recv().is_ok() {}
            let world = &room.world;
            assert_eq!(world.tick, tick);
            for (i, unit) in world.entities.iter_views().enumerate() {
                if unit.kind != Kind::Minion || unit.owner.is_some() {
                    continue;
                }
                let (Some(from), Some(step), Some((goal, _))) = (
                    unit.walk_origin(tick),
                    world.entities.walked_position(i, tick),
                    unit.lane_step(),
                ) else {
                    continue;
                };
                let (dx, dy) = (step.x - from.x, step.y - from.y);
                if let Some((at, vx, vy)) = headings.insert(unit.id, (tick, dx, dy))
                    && tick - at <= 10
                {
                    assert!(
                        vx * dx + vy * dy >= -0.25 * vx.hypot(vy) * dx.hypot(dy),
                        "actor {} tick {tick}: ({vx}, {vy}) -> ({dx}, {dy})",
                        wire_id(unit.id),
                    );
                    assert!(
                        dx * (goal.x - from.x) + dy * (goal.y - from.y) >= 0.,
                        "actor {} tick {tick}: {from:?} -> {step:?} away from {goal:?}",
                        wire_id(unit.id),
                    );
                    if (dx * (goal.y - from.y) - dy * (goal.x - from.x)).abs() > 0.001 {
                        steered += 1;
                    }
                }
            }
        }
        assert!(steered > 0, "no off-axis lane steps");
    }

    #[tokio::test]
    async fn blitz_steering_respects_the_lane_heading_during_pursuit() {
        blitz_steered_walks(
            20261536,
            ["Sanfeng", "Tony", "Lyra", "Grace", "Ozo", "Ardan"],
            4263,
        );
    }

    #[tokio::test]
    async fn blitz_steering_respects_the_lane_heading_on_return_to_contact() {
        blitz_steered_walks(
            20261539,
            ["Ylva", "Alpha", "Anka", "Fortress", "Amael", "Glaive"],
            1459,
        );
    }

    #[test]
    fn blitz_return_can_overshoot_the_previous_point_on_the_first_step() {
        let origin = Position { x: -4., y: 0. };
        let step = Position {
            x: -3.875,
            y: 0.125,
        };
        let previous = Position { x: -3.95, y: 0. };
        let route = Position { x: -2.5, y: 1.5 };
        let returning = ClientActorMirror::returning_to_lane;
        assert!(returning(origin, step, previous, route));
        assert!(!returning(origin, step, origin, route));
        assert!(!returning(
            origin,
            step,
            previous,
            Position { x: -2.5, y: 0.5 }
        ));
        assert!(!returning(
            origin,
            step,
            previous,
            Position { x: -2., y: 2. }
        ));
        assert!(!returning(
            origin,
            step,
            previous,
            Position { x: -5.5, y: -1.5 }
        ));
    }

    #[test]
    fn blitz_settling_step_requires_a_return_to_the_current_or_last_published_cell() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut mirror = ClientActorMirror::default();
        for _ in 0..60 * TICK_HZ {
            world.step();
            for unit in world
                .entities
                .iter_views()
                .filter(|e| e.kind == Kind::Minion)
            {
                let Some(from) = unit.walk_origin(world.tick) else {
                    continue;
                };
                let step = unit.position();
                let cell = Position {
                    x: from.x.floor() + 0.5,
                    y: from.y.floor() + 0.5,
                };
                if from == step || step == cell {
                    continue;
                }
                let actor = wire_id(unit.id);
                mirror.observe_declaration(
                    &EntitySpawnBody::new(
                        unit.type_id.into(),
                        EntitySpawnBody::MINION_SKIN,
                        actor.into(),
                        40,
                        unit.team + 1,
                    )
                    .encode(),
                    world.tick,
                    true,
                );
                let origin = Message::position(actor, from.x, from.y);
                let mut path = vec![
                    point_move::destination(40, cell),
                    origin.clone(),
                    point_move::destination(
                        40,
                        Position {
                            x: cell.x + 1.,
                            ..cell
                        },
                    ),
                    origin.clone(),
                ];
                mirror.get_mut(unit.id).unwrap().last_lane_correction = Some(from);
                mirror.anchor_blitz_settling_steps(&world, &mut path);
                assert_eq!(path[1], origin);
                mirror.get_mut(unit.id).unwrap().last_lane_correction = Some(step);
                mirror.anchor_blitz_settling_steps(&world, &mut path);
                assert_eq!(path[1], Message::position(actor, step.x, step.y));
                assert_eq!(path[3], origin);
                // Cross back into the last published cell from outside it.
                let previous = Position {
                    x: cell.x + (step.x - from.x).signum(),
                    y: cell.y + (step.y - from.y).signum(),
                };
                let mut turn = vec![point_move::destination(40, previous), origin];
                mirror.get_mut(unit.id).unwrap().last_lane_correction = Some(previous);
                mirror.anchor_blitz_settling_steps(&world, &mut turn);
                assert_eq!(turn[1], Message::position(actor, step.x, step.y));
                return;
            }
        }
        panic!("missing Blitz lane walk");
    }

    #[test]
    fn aral_lane_reveal_resumes_only_a_missing_sprint_from_a_visible_source() {
        use halcyon_sim::{BasicItem, Command, ItemTarget};
        let mut world = World::from_data(7, 6, halcyon_data::GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 5000);
        let instance = world
            .purchase(1, BasicItem::WarTreads)
            .unwrap()
            .granted
            .instance;
        let team = world.entities[0].team;
        let mut lane = None;
        for _ in 0..60 * TICK_HZ {
            world.step();
            lane = world
                .entities
                .iter_views()
                .position(|e| e.kind == Kind::Minion && e.team == team);
            if lane.is_some() {
                break;
            }
        }
        let minion = world.entities.view(lane.unwrap());
        let id = minion.id;
        let pos = minion.position();
        let mut spawn = EntitySpawnBody::new(
            u32::from(minion.type_id),
            EntitySpawnBody::MINION_SKIN,
            u32::from(wire_id(id)),
            40,
            team + 1,
        );
        spawn.hp = minion.hp();
        spawn.max_hp = minion.max_hp();
        world.entities.set_position(0, pos);
        world
            .command(
                1,
                Command::ActivateItem {
                    instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
        world.step();
        world.step();
        let tick = world.tick;
        let wire = crate::abilities::AbilityWireState::default();
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), tick, true);
        mirror.observe_declaration(
            &HeroSpawnBody::new(242, 0, 1500, 4, 16).encode(),
            tick,
            false,
        );
        let mut frame = crate::replication::SeatTickFrame::default();
        let reveal = Message::actor_visibility(u32::from(wire_id(id)), 2 - team, 1, [1, 0]);
        frame.phase1_declare_aoi.push(reveal.clone());
        mirror.resume_lane_sprints(&world, &wire, 1 - team, &mut frame);
        assert_eq!(frame.phase1_declare_aoi.len(), 1);
        mirror.set_visible(1, true, tick);
        mirror.resume_lane_sprints(&world, &wire, team, &mut frame);
        assert_eq!(frame.phase1_declare_aoi.len(), 1);
        mirror.resume_lane_sprints(&world, &wire, 1 - team, &mut frame);
        let grant = frame.phase1_declare_aoi.pop().unwrap();
        let Fields::BuffApplication(b) = grant.fields().unwrap() else {
            panic!("expected sprint")
        };
        assert_eq!(
            b.prefix.definition,
            BuffDefinition::ItemWarTreadsSpeed.as_raw()
        );
        assert_eq!(
            (b.prefix.target, b.prefix.source),
            (u32::from(wire_id(id)), 1500)
        );
        assert!(b.prefix.duration() > 0. && b.prefix.duration() < 3.);
        frame.phase4_impacts_health.push(grant.clone());
        mirror.resume_lane_sprints(&world, &wire, 1 - team, &mut frame);
        assert_eq!(frame.phase1_declare_aoi.len(), 1);
        frame.phase4_impacts_health.clear();
        mirror.observe_sent(&grant, tick);
        mirror.resume_lane_sprints(&world, &wire, 1 - team, &mut frame);
        assert_eq!(frame.phase1_declare_aoi.len(), 1);
    }

    #[test]
    fn reconcile_move_speed_ignores_non_hero_minions() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        while !world
            .entities
            .iter_views()
            .any(|e| e.kind == Kind::Minion && e.hp() > 0.0)
        {
            world.step();
        }
        let idx = world
            .entities
            .iter_views()
            .position(|e| e.kind == Kind::Minion && e.hp() > 0.0)
            .unwrap();
        let minion = world.entities.view(idx);
        let mut body = EntitySpawnBody::new(
            u32::from(minion.type_id),
            EntitySpawnBody::MINION_SKIN,
            u32::from(wire_id(minion.id)),
            40,
            minion.team + 1,
        );
        body.hp = minion.hp();
        body.max_hp = minion.max_hp();
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&body.encode(), world.tick, true);
        let mut out = Vec::new();
        mirror.reconcile_move_speed(&world, idx, true, &mut out);
        assert!(
            out.is_empty(),
            "minions must never be overwritten by 0x041C"
        );
    }

    #[test]
    fn reconcile_move_speed_integrates_linear_ramps_without_changing_other_layers() {
        // Lyra portal, Imperial Sigil and all three Inara rally ranks.
        for (amount, duration) in [(2.4, 1), (1.5, 2), (2.5, 7), (2.5, 8), (2.5, 9)] {
            let start = 541;
            let until = start + duration * TICK_HZ;
            let mut error = 0.0_f32;
            for tick in start..until {
                let remaining = (until - tick) as f32 / (until - start) as f32;
                // Interrupt travel in the middle of the ramp.
                let travel = if tick < start + 6 { 0.5 } else { 0. };
                let speed = MoveSpeedSnapshot {
                    base: 3.7,
                    flat_bonus: travel + amount * remaining,
                    pct_amp: 0.1,
                    flat_decay: Some(halcyon_sim::FlatSpeedDecay {
                        start,
                        until,
                        amount,
                        runner_up: 0.,
                    }),
                    ..Default::default()
                };
                let flat = projected_flat_bonus(speed, tick).unwrap();
                assert!(flat > travel, "boost ended before tick {until}");
                error += (flat - speed.flat_bonus) * (1. + speed.pct_amp) / TICK_HZ as f32;
                assert!(
                    error.abs() <= 0.100_01,
                    "{amount}/{duration}s at {tick}: {error}"
                );
            }
            assert!(
                error.abs() < 1e-5,
                "{amount}/{duration}s integrated error {error}"
            );
        }
    }

    #[test]
    fn reconcile_move_speed_projects_only_a_dominant_uncapped_ramp() {
        let mut speed = MoveSpeedSnapshot {
            base: 4.,
            flat_bonus: 2.5,
            flat_decay: Some(halcyon_sim::FlatSpeedDecay {
                start: 1,
                until: 161,
                amount: 2.5,
                runner_up: 1.2,
            }),
            ..Default::default()
        };
        // The first 32 ticks remain above 2.0. A weaker effect cannot affect this interval.
        assert!(projected_flat_bonus(speed, 1).is_some());
        speed.flat_decay.as_mut().unwrap().runner_up = 2.1;
        assert_eq!(projected_flat_bonus(speed, 1), None);
        speed.flat_decay.as_mut().unwrap().runner_up = 0.;
        // A newly acquired permanent bonus would push the mean above the speed cap.
        speed.flat_bonus = 3.4;
        assert_eq!(projected_flat_bonus(speed, 32), None);
    }

    #[test]
    fn reconcile_move_speed_inara_rally_preserves_activation_and_expiry() {
        use halcyon_sim::{AbilitySlot, CastTarget, Command};
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(7, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.select_hero(0, "Inara", data).unwrap();
        world.enable_builtin_hero_kits();
        world.set_modern_ai(true);
        world.entities.truncate(2);
        world.entities.set_level(0, 9);
        world.entities.set_ability_ranks(0, [0, 0, 2]);
        world.entities.set_energy(0, 1000.);
        world.entities.set_max_energy(0, 1000.);
        let mut mirror = ClientActorMirror::default();
        let mut body = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        body.slot = 14;
        mirror.observe_declaration(&body.encode(), world.tick, true);
        world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let mut changes = Vec::new();
        let mut total = 0.0;
        for _ in 0..=8 * TICK_HZ {
            world.step();
            let mut batch = Vec::new();
            mirror.reconcile_move_speed(&world, 0, false, &mut batch);
            for message in batch {
                let change = AttributeChange::read(&message).unwrap();
                assert_eq!((change.index, change.layer, change.set_mode), (18, 1, 0));
                total += change.value;
                changes.push(world.tick);
            }
            if world.tick == 10 {
                let snapshot =
                    messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
                assert!((snapshot.move_speed_bonus - body.move_speed_bonus - total).abs() < 1e-5);
            }
        }
        assert_eq!(changes, [1, 33, 65, 97, 129, 161]);
        assert!(total.abs() < 1e-5, "residual speed after expiry {total}");
    }

    #[test]
    fn reconcile_move_speed_excludes_client_local_action_speed_boost_254() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let hero_spawn = {
            let hero = world.entities.view(0);
            let mut body = messages::hero_spawn_body(Some(&world), hero, &[], None);
            body.slot = 14;
            body.encode()
        };
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&hero_spawn, world.tick, true);

        let mut after_travel_ramp = Vec::new();
        for step in 0..36 * TICK_HZ {
            world.step();
            let mut batch = Vec::new();
            mirror.reconcile_move_speed(&world, 0, false, &mut batch);
            for msg in &batch {
                let change = AttributeChange::read(msg).expect("0x041C change");
                assert_eq!(
                    change.set_mode, 0,
                    "0x041C[18] must always use incremental set_mode=0"
                );
            }
            if step >= 3 * TICK_HZ {
                after_travel_ramp.extend(batch);
            }
        }
        assert!(
            after_travel_ramp.is_empty(),
            "client-local def=254 decay over t=15..35s must emit zero 0x041C[18] spam, got {}",
            after_travel_ramp.len()
        );
    }

    #[test]
    fn reconcile_move_speed_excludes_client_local_slow_and_haste() {
        use halcyon_data::EntityTemplate;
        use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command};
        const RINGO: usize = 0;
        const VICTIM: usize = 1;

        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.entities[RINGO].type_id = EntityTemplate::Ringo.as_raw();
        world.entities.set_ability_ranks(RINGO, [1, 1, 0]);
        world.entities.set_energy(RINGO, 1000.);
        world.entities.set_gold(VICTIM, 10_000);
        let victim_position = world.entities.position(VICTIM);
        world.entities.set_position(
            RINGO,
            Position {
                x: victim_position.x - 3.,
                y: victim_position.y,
            },
        );
        let victim = world.entities[VICTIM].id;
        let ringo = world.entities[RINGO].id;

        let mut mirror = ClientActorMirror::default();
        for (index, slot) in [(RINGO, 14), (VICTIM, 15)] {
            let mut body =
                messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
            body.slot = slot;
            mirror.observe_declaration(&body.encode(), world.tick, true);
        }
        let mut pct_changes = |world: &World| {
            let mut batch = Vec::new();
            for index in [RINGO, VICTIM] {
                mirror.reconcile_move_speed(world, index, false, &mut batch);
            }
            batch
                .iter()
                .map(|message| AttributeChange::read(message).expect("0x041C change"))
                .filter(|change| {
                    (change.index, change.layer)
                        == (MOVE_SPEED_ATTRIBUTE_INDEX, MOVE_SPEED_PCT_LAYER)
                })
                .collect::<Vec<_>>()
        };
        let pace = |world: &World, index| {
            let speed = world.actor_move_speed_snapshot(index);
            speed.effective / (speed.base + speed.flat_bonus)
        };

        // Achilles Shot slows the victim by a percentage. The client derives it from
        // the buff, so neither edge may reach the wire.
        let shot = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(victim),
        };
        world.command(ringo, shot).unwrap();
        let mut slowed_ticks = 0;
        for _ in 0..5 * TICK_HZ {
            world.step();
            slowed_ticks += u32::from(pace(&world, VICTIM) < 0.95);
            assert_eq!(pct_changes(&world), [], "slow at tick {}", world.tick);
        }
        assert!(slowed_ticks > 0, "Achilles Shot must slow the victim");
        assert!(
            (pace(&world, VICTIM) - 1.).abs() < 1e-3,
            "the loop must also cover the slow's expiry"
        );

        // Twirling Silver's haste is a flat bonus and must not touch this layer either.
        let idle = world.actor_move_speed_snapshot(RINGO).effective;
        let twirl = Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
        };
        world.command(ringo, twirl).unwrap();
        let mut hasted_ticks = 0;
        for _ in 0..8 * TICK_HZ {
            world.step();
            let speed = world.actor_move_speed_snapshot(RINGO).effective;
            hasted_ticks += u32::from(speed > idle + 0.1);
            assert_eq!(pct_changes(&world), [], "haste at tick {}", world.tick);
        }
        assert!(hasted_ticks > 0, "Twirling Silver must speed Ringo up");

        // Permanent item amps still replicate on the same layer.
        world.purchase(victim, BasicItem::Pulseweave).unwrap();
        let changes = pct_changes(&world);
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!(changes[0].actor, u32::from(wire_id(victim)));
        assert_eq!(changes[0].value, 0.08);
        assert_eq!(changes[0].set_mode, 0);
        assert_eq!(pct_changes(&world), []);
    }

    #[test]
    fn field_slow_remains_advertised_until_its_half_float_deadline() {
        let world = World::new(7, 6);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 17;
        let mut batch = vec![spawn.encode()];
        encode_active_sim_buff(
            &ActiveSimBuff {
                target: 1,
                source: 4,
                kind: SimBuffKind::Slow,
                instance: 7244,
                remaining_seconds: 0.15,
                stacks: 1,
            },
            &mut batch,
        );
        let mut view = View::default();
        view.declarations_at(&batch, 613);
        assert_eq!(view.mirror.get(1).unwrap().active_buffs[&7244], 617);
    }

    #[test]
    fn protector_contract_on_idris_keeps_the_item_barrier() {
        use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command};
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(7, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.select_hero(2, "Idris", data).unwrap();
        world.enable_builtin_hero_kits();
        world.entities[0].inventory.push(halcyon_sim::HeldItem {
            kind: BasicItem::ProtectorContract,
            instance: 9001,
        });
        let origin = world.entities.position(0);
        world.entities.set_position(
            1,
            Position {
                x: origin.x + 2.,
                ..origin
            },
        );
        world.entities.set_position(2, origin);
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        world.entities.set_energy(0, 1000.);
        world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
        for _ in 0..TICK_HZ {
            world.step();
        }
        world.command(1, Command::Attack(2)).unwrap();
        let barrier = (0..2 * TICK_HZ)
            .find_map(|_| {
                world.step();
                world
                    .active_actor_buffs(3)
                    .into_iter()
                    .find(|b| b.kind == SimBuffKind::Barrier)
            })
            .expect("Contract granted a barrier to nearby Idris");
        let mut batch = Batch::new();
        append_allowed_buffs(&world, &Default::default(), 3, |_| true, &mut batch);
        let definitions = batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b)) if b.prefix.instance == barrier.instance => {
                    Some(b.prefix.definition)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            definitions,
            [BuffDefinition::ItemProtectorContractBarrier.as_raw()]
        );
    }

    #[test]
    fn status_snapshots_resolve_self_buffs_and_enemy_control_by_caster() {
        use BuffDefinition as Def;
        use SimBuffKind as Kind;
        use halcyon_sim::{AbilitySlot, CastTarget, Command};

        let data = halcyon_data::GameData::builtin();
        let aim = Position { x: 3., y: 0. };
        for (hero, slot, kind, expected) in [
            (
                "Idris",
                AbilitySlot::A,
                Kind::Barrier,
                Some(Def::IdrisABarrier),
            ),
            (
                "Samuel",
                AbilitySlot::C,
                Kind::Sleep,
                Some(Def::SamuelNightmare),
            ),
            (
                "Lance",
                AbilitySlot::A,
                Kind::Root,
                Some(Def::LanceImmobilize),
            ),
            ("Sayoc", AbilitySlot::A, Kind::MoveSpeedBoost, None),
            (
                "Petal",
                AbilitySlot::B,
                Kind::StatBoost,
                Some(Def::PetalBAmp),
            ),
        ] {
            let mut world = World::from_data(7, 2, data).unwrap();
            world.assign_teams(&[0, 1]).unwrap();
            world.select_hero(0, hero, data).unwrap();
            world.enable_builtin_hero_kits();
            world.entities.truncate(2);
            world.entities.set_position(0, Position { x: 0., y: 0. });
            world.entities.set_position(1, aim);
            world.entities.set_ability_ranks(0, [1; 3]);
            world.entities.set_energy(0, 1000.);
            let source = world.entities[0].id;
            let enemy = world.entities[1].id;
            let target = if matches!(kind, Kind::Root | Kind::Sleep) {
                enemy
            } else {
                source
            };
            let cast = if kind == Kind::MoveSpeedBoost {
                CastTarget::Entity(enemy)
            } else {
                CastTarget::Point(aim)
            };
            world
                .command(source, Command::Cast { slot, target: cast })
                .unwrap();
            let active = (0..3 * TICK_HZ)
                .find_map(|_| {
                    world.step();
                    world
                        .active_actor_buffs(target)
                        .into_iter()
                        .find(|b| b.source == source && b.kind == kind)
                })
                .unwrap_or_else(|| panic!("{hero} did not apply {kind:?}"));
            let check = |world: &World, expected: Option<Def>| {
                let mut batch = Batch::new();
                let wire = Default::default();
                if source == target {
                    append_active_sim_buffs_snapshot(world, &wire, target, &mut batch);
                } else {
                    let mut statuses = StatusSnapshot::default();
                    statuses.declare(source);
                    statuses.declare(target);
                    statuses.append(world, &wire, &mut batch);
                }
                let definitions: Vec<_> = batch
                    .iter()
                    .filter_map(|m| match m.fields() {
                        Ok(Fields::BuffApplication(b))
                            if b.prefix.target == u32::from(wire_id(target))
                                && b.prefix.instance == active.instance =>
                        {
                            Some(b.prefix.definition)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    definitions,
                    expected.map(|def| def.as_raw()).as_slice(),
                    "{hero}"
                );
            };
            check(&world, expected);
            if kind == Kind::StatBoost {
                // Ki's cooldown reduction no longer generates a generic boost.
                // Project Petal's boost for both heroes whose perks own the visual.
                for template in [
                    halcyon_data::EntityTemplate::Sayoc,
                    halcyon_data::EntityTemplate::Glaive,
                ] {
                    world.entities[0].type_id = template.as_raw();
                    check(&world, None);
                }
            }
        }
    }

    #[test]
    fn viola_notes_do_not_create_a_generic_stat_boost_snapshot() {
        use halcyon_sim::{AbilitySlot, CastTarget, Command};

        let data = halcyon_data::GameData::builtin();
        for (slot, note) in [
            (AbilitySlot::A, SimBuffKind::ViolaHarmonyNotes),
            (AbilitySlot::B, SimBuffKind::ViolaDiscordNotes),
        ] {
            let mut world = World::from_data(7, 2, data).unwrap();
            world.select_hero(0, "Viola", data).unwrap();
            world.enable_builtin_hero_kits();
            world.entities.set_ability_ranks(0, [1; 3]);
            world.entities.set_energy(0, 1000.);
            let source = world.entities[0].id;
            let target = if slot == AbilitySlot::A {
                CastTarget::Entity(source)
            } else {
                CastTarget::Point(Position { x: 0., y: 0. })
            };
            world
                .command(source, Command::Cast { slot, target })
                .unwrap();
            assert!(
                (0..TICK_HZ).any(|_| {
                    world.step();
                    world
                        .active_actor_buffs(source)
                        .iter()
                        .any(|buff| buff.source == source && buff.kind == note)
                }),
                "{slot:?} should grant {note:?}"
            );
            assert!(
                !world
                    .active_actor_buffs(source)
                    .iter()
                    .any(|buff| buff.kind == SimBuffKind::StatBoost)
            );

            let mut batch = Batch::new();
            append_active_sim_buffs_snapshot(&world, &Default::default(), source, &mut batch);
            assert!(!batch.iter().any(|message| matches!(
                message.fields(), Ok(Fields::BuffApplication(buff))
                    if buff.prefix.definition == BuffDefinition::TalentBonusDamageAttackSpeed.as_raw()
            )), "{slot:?} restored a generic stat boost");
        }
    }

    fn crystal_slow_world() -> World {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(440, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.tick = 30 * TICK_HZ;
        let crystal = world
            .entities
            .iter_views()
            .find(|e| e.kind == Kind::Crystal && e.team != world.entities[0].team)
            .unwrap();
        let (source, pos) = (crystal.id, crystal.position());
        let victim = world.entities[0].id;
        world.entities.set_gold(0, 10_000);
        world
            .purchase(victim, halcyon_sim::BasicItem::Pulseweave)
            .unwrap();
        world.entities.set_position(0, pos);
        for _ in 0..TICK_HZ {
            world.step();
            if world
                .active_actor_buffs(victim)
                .iter()
                .any(|b| b.source == source && b.kind == SimBuffKind::Slow)
            {
                break;
            }
        }
        assert!(
            world
                .active_actor_buffs(victim)
                .iter()
                .any(|b| b.source == source
                    && b.kind == SimBuffKind::Slow
                    && b.remaining_seconds > 0.)
        );
        world
    }

    #[test]
    fn crystal_slow_sends_neither_a_buff_nor_a_speed_delta() {
        let world = crystal_slow_world();
        let victim = world.entities[0].id;
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 17;
        // The spawn already carries the item's bonus.
        assert!((spawn.move_speed_pct - 0.08).abs() < 1e-5);
        let mut batch = vec![spawn.encode()];
        let wire = crate::abilities::AbilityWireState::default();
        append_active_sim_buffs_snapshot(&world, &wire, victim, &mut batch);
        wire.append_reconnect_frames(&world, world.entities[0].team, &mut batch);
        assert!(!batch.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::Slow.as_raw())));
        // The simulation still slows the hero. The client only gets the item.
        let speed = world.actor_move_speed_snapshot(0);
        let pace = speed.effective / ((speed.base + speed.flat_bonus) * (1. + speed.pct_amp));
        assert!((pace - 0.4).abs() < 1e-3, "{pace}");
        let pct: Vec<_> = batch
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| a.index == MOVE_SPEED_ATTRIBUTE_INDEX && a.layer == MOVE_SPEED_PCT_LAYER)
            .collect();
        assert!(pct.is_empty(), "{pct:?}");
    }

    #[test]
    fn crystal_slow_does_not_mask_a_missing_dance_of_leaves() {
        use halcyon_sim::{AbilitySlot, CastTarget, Command};
        let mut world = crystal_slow_world();
        let victim = world.entities[0].id;
        let caster = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != world.entities[0].team)
            .unwrap();
        world.enable_builtin_hero_kits();
        world.entities[caster].type_id = halcyon_data::EntityTemplate::Inara.as_raw();
        world.entities.set_ability_ranks(caster, [3, 0, 0]);
        world.entities.set_energy(caster, 1000.);
        let position = world.entities.position(0);
        world.entities.set_position(caster, position);
        world
            .command(
                world.entities[caster].id,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..TICK_HZ {
            world.step();
            if world
                .active_actor_buffs(victim)
                .iter()
                .any(|b| b.kind == SimBuffKind::InaraDanceSlow)
            {
                break;
            }
        }
        let buffs = world.active_actor_buffs(victim);
        assert!(buffs.iter().any(|b| b.kind == SimBuffKind::Slow));
        assert!(buffs.iter().any(|b| b.kind == SimBuffKind::InaraDanceSlow));
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 17;
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), world.tick, true);
        let mut out = Vec::new();
        mirror.reconcile_pace(&world, &mut out);
        assert_eq!(out.len(), 1);
        let row = AttributeChange::read(&out[0]).unwrap();
        assert_eq!(
            (row.index, row.layer, row.source, row.set_mode),
            (
                MOVE_SPEED_ATTRIBUTE_INDEX,
                MOVE_SPEED_PCT_LAYER,
                u32::MAX,
                0
            )
        );
        // The signed layer change scales the existing Pulseweave bonus.
        assert!(
            (row.value + 0.4 * (1. + spawn.move_speed_pct)).abs() < 1e-5,
            "{row:?}"
        );
    }

    #[test]
    fn rona_ground_represents_a_movement_slow_but_atlas_does_not() {
        use halcyon_protocol::{BuffApplication, BuffPrefix};
        use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command};
        const VICTIM: usize = 0;
        const CASTER: usize = 3;

        for definition in [
            BuffDefinition::RonaStandingOnRupturedGround,
            BuffDefinition::ItemAtlasPauldronSlow,
        ] {
            let mut world = World::new(7, 6);
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
            world.entities[CASTER].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
            world.entities.set_ability_ranks(CASTER, [1, 0, 0]);
            world.entities.set_energy(CASTER, 1000.);
            world.entities.set_gold(VICTIM, 10_000);
            let pos = world.entities.position(VICTIM);
            world.entities.set_position(
                CASTER,
                Position {
                    x: pos.x + 3.,
                    y: pos.y,
                },
            );
            let (victim, caster) = (world.entities[VICTIM].id, world.entities[CASTER].id);
            // Any ordinary slow from this caster. Only its marker differs.
            world
                .command(
                    caster,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Entity(victim),
                    },
                )
                .unwrap();
            for _ in 0..2 * TICK_HZ {
                world.step();
                if world.actor_has_pace(VICTIM) {
                    break;
                }
            }
            assert!(world.actor_has_pace(VICTIM));
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(VICTIM), &[], None);
            spawn.slot = 17;
            let spawn = spawn.encode();
            let marker = BuffApplication {
                prefix: BuffPrefix {
                    source: u32::from(wire_id(caster)),
                    ..BuffPrefix::timed_self(u32::from(wire_id(victim)), 7244, definition, 2.)
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            let pct = |mirror: &mut ClientActorMirror, world: &World| {
                let mut out = Vec::new();
                mirror.reconcile_pace(world, &mut out);
                out.iter()
                    .filter_map(AttributeChange::read)
                    .map(|a| {
                        assert_eq!(
                            (a.index, a.layer),
                            (MOVE_SPEED_ATTRIBUTE_INDEX, MOVE_SPEED_PCT_LAYER)
                        );
                        a.value
                    })
                    .collect::<Vec<_>>()
            };

            let mut unmarked = ClientActorMirror::default();
            unmarked.observe_declaration(&spawn, world.tick, true);
            let fallback = pct(&mut unmarked, &world);
            assert_eq!(fallback.len(), 1);
            assert!(fallback[0] < 0.);

            let mut marked = ClientActorMirror::default();
            marked.observe_declaration(&spawn, world.tick, true);
            marked.observe_batch(&[marker], world.tick);
            if definition == BuffDefinition::ItemAtlasPauldronSlow {
                // Atlas affects attack speed and weapon damage, so a missing
                // movement slow from the same caster still needs its row.
                assert_eq!(pct(&mut marked, &world), fallback);
                continue;
            }
            assert!(pct(&mut marked, &world).is_empty(), "{definition:?}");
            world.purchase(victim, BasicItem::Pulseweave).unwrap();
            let item = pct(&mut marked, &world);
            assert_eq!(item.len(), 1, "{definition:?}");
            assert!((item[0] - 0.08).abs() < 1e-5, "{definition:?}: {item:?}");
        }
    }

    fn aral_world_with_ringo_slow() -> World {
        use halcyon_sim::{AbilitySlot, CastTarget, Command};
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.use_aral_lane().unwrap();
        world.tick = 30 * TICK_HZ;
        world.entities.set_position(0, Position { x: 0., y: 4. });
        world.entities[3].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
        world.entities.set_ability_ranks(3, [1, 0, 0]);
        world.entities.set_energy(3, 1000.);
        let pos = world.entities.position(0);
        world.entities.set_position(
            3,
            Position {
                x: pos.x + 3.,
                y: pos.y,
            },
        );
        world
            .command(
                4,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(1),
                },
            )
            .unwrap();
        for _ in 0..2 * TICK_HZ {
            world.step();
            if world.actor_has_pace(0) {
                break;
            }
        }
        assert!(world.actor_has_pace(0));
        world
    }

    #[test]
    fn aral_reconnect_restores_a_slow_from_a_declared_dead_hero_only() {
        let mut world = aral_world_with_ringo_slow();
        world.entities.set_hp(3, 0.);
        let target = world.entities[0].id;
        let source = world.entities[3].id;
        for declared in [false, true] {
            let mut statuses = StatusSnapshot::default();
            statuses.declare(target);
            if declared {
                statuses.declare_dead_hero(source);
            }
            let mut batch = Batch::new();
            statuses.append(&world, &Default::default(), &mut batch);
            let grants = batch.iter().filter(|m| matches!(m.fields(),
                Ok(Fields::BuffApplication(b)) if b.prefix.source == u32::from(wire_id(source))
                    && b.prefix.target == u32::from(wire_id(target))
                    && b.prefix.definition == BuffDefinition::RingoAchillesShotSlow.as_raw()
            )).count();
            assert_eq!(grants, usize::from(declared));
        }
    }

    #[test]
    fn aral_reconnect_preserves_ylva_charge_projection_under_an_omitted_slow() {
        use halcyon_sim::{AbilitySlot, CastTarget, Command};
        let mut world = aral_world_with_ringo_slow();
        world.entities[0].type_id = halcyon_data::EntityTemplate::Ylva.as_raw();
        world.enable_builtin_hero_kits();
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        world.entities.set_energy(0, 1000.);
        world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..4 {
            world.step();
        }
        assert_eq!(world.actor_move_speed_snapshot(0).pct_amp, -0.3);
        let pace = world.actor_unrepresented_pace(0, |_, _| false);
        assert!(pace < 1.);
        for (seat, pct) in [(0, -0.3), (1, 0.)] {
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
            spawn.slot = 17;
            super::project_aral_charge(&world, 0, seat, &mut spawn);
            assert_eq!(spawn.move_speed_pct, pct);
            let mut opening = vec![spawn.encode()];
            crate::abilities::AbilityWireState::default().append_reconnect_frames(
                &world,
                0,
                &mut opening,
            );
            let changes: Vec<_> = opening
                .iter()
                .filter_map(AttributeChange::read)
                .filter(|a| {
                    a.actor == u32::from(wire_id(1))
                        && a.index == MOVE_SPEED_ATTRIBUTE_INDEX
                        && a.layer == MOVE_SPEED_PCT_LAYER
                })
                .map(|a| a.value)
                .collect();
            assert_eq!(changes, [(1. + pct) * pace - 1. - pct]);
        }
    }

    #[test]
    fn aral_reconnect_only_compensates_for_an_omitted_slow() {
        let mut world = aral_world_with_ringo_slow();
        let pos = world.entities.position(0);
        let wire = crate::abilities::AbilityWireState::default();
        let opening = |world: &World, include_source| {
            let mut statuses = StatusSnapshot::default();
            let mut batch = Vec::new();
            for i in if include_source {
                &[0, 3][..]
            } else {
                &[0][..]
            } {
                let mut spawn =
                    messages::hero_spawn_body(Some(world), world.entities.view(*i), &[], None);
                spawn.slot = 17 + *i as u8;
                batch.push(spawn.encode());
                statuses.declare(world.entities[*i].id);
            }
            statuses.append(world, &wire, &mut batch);
            wire.append_reconnect_frames(world, 0, &mut batch);
            batch
        };
        let visible = opening(&world, true);
        assert!(visible.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::RingoAchillesShotSlow.as_raw())));
        let adjustments = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(AttributeChange::read)
                .filter(|a| {
                    a.index == MOVE_SPEED_ATTRIBUTE_INDEX
                        && a.layer == MOVE_SPEED_PCT_LAYER
                        && a.actor == u32::from(wire_id(1))
                })
                .collect::<Vec<_>>()
        };
        assert!(adjustments(&visible).is_empty());
        world.entities.set_position(
            3,
            Position {
                x: pos.x + 100.,
                y: pos.y,
            },
        );
        // A continuously connected view keeps the already delivered slow.
        let mut continuous = View::default();
        continuous.restore_scene(&world, &visible);
        continuous.mirror.set_visible(4, false, world.tick);
        let mut delta = Vec::new();
        continuous.mirror.reconcile_pace(&world, &mut delta);
        assert!(adjustments(&delta).is_empty());

        let hidden = opening(&world, false);
        assert!(!hidden.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.source == u32::from(wire_id(4)))));
        let changes = adjustments(&hidden);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].source, u32::MAX);
        assert!(changes[0].value < 0.);
        let mut view = View::default();
        view.restore_scene(&world, &hidden);
        let mut out = Vec::new();
        view.mirror.reconcile_move_speed(&world, 0, false, &mut out);
        view.mirror.reconcile_pace(&world, &mut out);
        assert!(adjustments(&out).is_empty());
        world.tick += 5 * TICK_HZ;
        view.mirror.reconcile_move_speed(&world, 0, false, &mut out);
        let restore = adjustments(&out);
        assert_eq!(restore.len(), 1);
        assert!((restore[0].value + changes[0].value).abs() < 1e-5);
    }

    #[test]
    fn taunt_snapshots_keep_voice_identity_across_animations_and_restore_cancellation() {
        use halcyon_sim::Command;

        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 16;
        let snapshot = |world: &World| {
            let mut view = View::default();
            view.declarations(&[spawn.encode()]);
            let mut statuses = StatusSnapshot::default();
            statuses.declare(1);
            let mut out = Vec::new();
            statuses.append_registered(world, &Default::default(), &mut view, &mut out);
            let effects = |rows: &[Message]| {
                rows.iter()
                    .filter_map(|m| match m.fields() {
                        Ok(Fields::BuffApplication(buff))
                            if matches!(buff.prefix.definition, 41 | 42) =>
                        {
                            Some((
                                buff.prefix.definition,
                                buff.prefix.instance,
                                buff.prefix.duration(),
                            ))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let mut reconnect = Vec::new();
            append_active_sim_buffs_snapshot(world, &Default::default(), 1, &mut reconnect);
            assert_eq!(effects(&out), effects(&reconnect));
            (view, effects(&out))
        };

        world.command(1, Command::EmoteTaunt).unwrap();
        world.tick += TICK_HZ;
        assert_eq!(
            snapshot(&world).1,
            [(41, 0x34_0000, 1.), (42, 0x34_0001, 14.)]
        );
        world.tick += TICK_HZ;
        assert_eq!(snapshot(&world).1, [(42, 0x34_0001, 13.)]);
        world.command(1, Command::EmoteTaunt).unwrap();
        world.tick += TICK_HZ;
        let (mut view, effects) = snapshot(&world);
        assert_eq!(effects, [(41, 0x34_0002, 1.), (42, 0x34_0001, 12.)]);
        let mut cancels = Vec::new();
        interrupt_taunt(&mut view, 1, 0, &mut cancels);
        assert!(cancels.is_empty());
        interrupt_taunt(&mut view, 1, 1, &mut cancels);
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0].buff_mutation().unwrap().instance, 0x34_0002);
        world.tick += 12 * TICK_HZ;
        assert!(snapshot(&world).1.is_empty());
    }

    #[test]
    fn taunt_encoders_emit_the_captured_bytes() {
        // Lance as actor 1501 in b98d3255. Only the buff instances are ours.
        const ACTOR: [u8; 4] = [0, 0, 0x05, 0xdd];
        let lance = halcyon_data::EntityTemplate::Lance.as_raw();
        let actor_id = (1..=10)
            .find(|&id| wire_id(id) == 1501)
            .expect("a hero uses 1501");
        let application = |instance: u32, seconds: [u8; 2], definition: u16| {
            let body = [
                &ACTOR[..],
                &ACTOR,
                &seconds,
                &instance.to_be_bytes(),
                &definition.to_be_bytes(),
                &[0; 6],
            ]
            .concat();
            Message::known(Opcode::ApplyBuffCompact, body)
        };
        let cast = Message::known(
            Opcode::PlayTargetAbility,
            [&ACTOR[..], &[0xff; 4], &[7, 0, 0, 0, 0, 0]].concat(),
        );
        // The transport pads a short 0415 when it is sent.
        let sent = |mut batch: Batch| {
            batch.iter_mut().for_each(Message::pad_transport_body);
            batch
        };

        let mut first = Vec::new();
        encode_emote_taunt_started(actor_id, lance, 0, true, &mut first);
        assert_eq!(
            sent(first),
            [
                cast.clone(),
                application(0x34_0000, [0x40, 0], 41),
                application(0x34_0001, [0x4b, 0x80], 42),
            ]
        );

        let mut repeat = Vec::new();
        encode_emote_taunt_started(actor_id, lance, 1, false, &mut repeat);
        assert_eq!(sent(repeat), [cast, application(0x34_0002, [0x40, 0], 41)]);

        let mut cancel = Vec::new();
        encode_emote_taunt_interrupted(actor_id, 1, &mut cancel);
        let body = [&ACTOR[..], &0x34_0002_u32.to_be_bytes(), &[0; 6]].concat();
        assert_eq!(cancel, [Message::known(Opcode::CancelBuff, body)]);
    }

    #[test]
    fn recall_wire_lifecycle_emits_official_packets() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let hero = world.entities.view(0);
        let expected_sel = withdraw_selector(hero.type_id).expect("hero withdraw selector");

        let mut start_out = Vec::new();
        encode_recall_started_cast_and_buffs(hero.id, hero.type_id, 4 * TICK_HZ, &mut start_out);
        assert_eq!(start_out.len(), 3);
        assert_eq!(start_out[0].known_opcode(), Some(Opcode::PlayTargetAbility));
        let (cast, _) =
            halcyon_protocol::PlayTargetAbilityBody::read_with_padding(&start_out[0].body)
                .expect("0x0415");
        assert_eq!(cast.actor, u32::from(wire_id(hero.id)));
        assert_eq!(cast.target, u32::MAX);
        assert_eq!(cast.selector, expected_sel);
        let defs: Vec<u16> = start_out[1..]
            .iter()
            .map(|m| match m.fields().expect("0x043E") {
                Fields::BuffApplication(b) => b.prefix.definition,
                other => panic!("expected BuffApplication, got {other:?}"),
            })
            .collect();
        assert_eq!(defs, vec![25, 26]);

        let mut cancel_out = Vec::new();
        encode_recall_cancel_buffs(hero.id, &mut cancel_out);
        assert_eq!(cancel_out.len(), 2);
        assert!(cancel_out.iter().all(|m| m.is(Opcode::CancelBuff)));

        let home = Position { x: -45.0, y: 0.0 };
        let mut complete_out = Vec::new();
        let cleanup = encode_recall_complete(
            Some(KnownQueue::Blitz),
            hero.id,
            home,
            0.0,
            &mut complete_out,
        );
        assert!(cleanup.is_none());
        assert_eq!(complete_out.len(), 2);
        assert_eq!(
            complete_out[0].known_opcode(),
            Some(Opcode::PlayPfxAtLocation)
        );
        assert_eq!(complete_out[1].known_opcode(), Some(Opcode::TeleportTo));
        let (tp, _) = TeleportToBody::read_with_padding(&complete_out[1].body).expect("0x0409");
        assert_eq!(tp.actor, u32::from(wire_id(hero.id)));
        assert_eq!(tp.flag, 1);
    }

    #[tokio::test]
    async fn solo_rise_recall_times_out_only_withdraw_then_cancels_it_after_the_heal() {
        use halcyon_sim::{ActorDeltaBatch, CombatEvent, Event, HealKind, LifecycleEvent};

        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            KnownQueue::SoloBots.as_str(),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let id = room.world.entities[0].id;
        let position = room.world.entities.position(0);
        let target = u32::from(wire_id(id));
        let duration_ticks = 4 * TICK_HZ;
        let mut project = |events: &[Event]| {
            room.build_replication_frames(
                events,
                &ActorDeltaBatch::default(),
                &[Vec::new(), Vec::new()],
                &[],
                &[],
            )
            .remove(0)
            .into_combined()
        };
        let start = project(&[LifecycleEvent::RecallStarted { id, duration_ticks }.into()]);
        let channels = start
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.target == target && matches!(b.prefix.definition, 25 | 26) =>
                {
                    Some((b.prefix.definition, b.prefix.instance))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(channels.len(), 2);
        assert_eq!((channels[0].0, channels[1].0), (25, 26));

        let completed = project(&[
            LifecycleEvent::RecallComplete { id, position }.into(),
            CombatEvent::Heal {
                source: id,
                target: id,
                amount: 194.25,
                hp: 777.0,
                kind: HealKind::Fountain,
            }
            .into(),
        ]);
        let terminals = completed
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let b = m.buff_mutation()?;
                (b.target == target).then_some((i, b))
            })
            .collect::<Vec<_>>();
        let [(first, timeout), (last, cancel)] = terminals[..] else {
            panic!("expected just the two primary callbacks: {terminals:?}");
        };
        assert_eq!(timeout.change, BuffChange::Timeout);
        assert_eq!(cancel.change, BuffChange::Cancel);
        assert_eq!(timeout.instance, channels[0].1);
        assert_eq!(cancel.instance, timeout.instance);
        assert_eq!(timeout.padding, [0; 6]);
        assert_eq!(cancel.padding, [0; 6]);
        let effect = completed[first + 1].play_pfx_at_location().unwrap();
        assert_eq!((effect.effect_key, effect.actor), (0x48d9_5353, target));
        let landing = &completed[first + 2];
        assert!(landing.is(Opcode::TeleportTo));
        let (tp, _) = TeleportToBody::read_with_padding(&landing.body).unwrap();
        assert_eq!((tp.actor, tp.flag), (target, 0));
        assert!(
            completed[first + 3..last]
                .iter()
                .any(|m| m.is(Opcode::HealthImpact))
        );
    }

    #[test]
    fn non_hero_protective_sync_enforces_min_cadence_preventing_backjumps() {
        let wolf_id: u32 = 692; // wire 2191 (Fortress Wolf tpl=284)
        let mut spawn = EntitySpawnBody::new(
            284,
            EntitySpawnBody::MINION_SKIN,
            u32::from(wire_id(wolf_id)),
            55,
            1,
        );
        spawn.position = [0.0, 0.0, 0.0];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 10, true);
        assert!(!mirror.get(wolf_id).unwrap().is_hero);

        let mut out = Vec::new();
        // First 1.0u correction at tick 12 emits 0x042E.
        assert!(mirror.protective_position_sync(
            wolf_id,
            Position { x: 1.0, y: 0.0 },
            unexpected_elevation,
            12,
            &mut out
        ));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].known_opcode(), Some(Opcode::MoveToCorrection));

        // Reversal back to x=0.0 within 0.15s (ticks 14, 15) must be suppressed.
        out.clear();
        assert!(!mirror.protective_position_sync(
            wolf_id,
            Position { x: 0.0, y: 0.0 },
            unexpected_elevation,
            14,
            &mut out
        ));
        assert!(!mirror.protective_position_sync(
            wolf_id,
            Position { x: 0.0, y: 0.0 },
            unexpected_elevation,
            15,
            &mut out
        ));
        assert!(out.is_empty());

        // At tick 16 (>= 4 ticks / 0.20s later), <=5u correction is allowed again.
        assert!(mirror.protective_position_sync(
            wolf_id,
            Position { x: 0.0, y: 0.0 },
            unexpected_elevation,
            16,
            &mut out
        ));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].known_opcode(), Some(Opcode::MoveToCorrection));

        // Abnormal >5u desync on non-hero bypasses the 4-tick cadence with 0x042E ONLY
        // (never emits 0x0409 TeleportTo on minions/summons, preserving Gate #38).
        out.clear();
        assert!(mirror.protective_position_sync(
            wolf_id,
            Position { x: 8.0, y: 0.0 },
            unexpected_elevation,
            17,
            &mut out
        ));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::MoveToCorrection]
        );
    }

    #[test]
    fn respawn_0432_requires_prior_0430_and_never_fires_from_0431_alone_or_twice() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let (hero_id, spawn_msg) = {
            let hero = world.entities.view(1);
            let mut spawn = messages::hero_spawn_body(Some(&world), hero, &[], None);
            spawn.slot = 15;
            (hero.id, spawn.encode())
        };
        let wire = u32::from(wire_id(hero_id));
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn_msg, 0, false);

        // Fresh HeroSpawn must never allow 0x0432 without 0x0430.
        assert!(!mirror.can_emit_respawn(hero_id));

        // 0x0431 ActorDead alone never releases the client's MinimapIcon slot and must not arm 0x0432.
        mirror.observe_sent(&ActorDeadBody { actor: wire }.encode_padded(), 10);
        assert!(mirror.get(hero_id).unwrap().dead);
        assert!(!mirror.can_emit_respawn(hero_id));

        // Reconnect sequence `0x03F3 -> 0x0430 -> 0x0431 -> 0x0433` arms exactly one 0x0432.
        let mut reconnect_batch = vec![spawn_msg];
        world.entities.set_hp(1, 0.0);
        messages::append_dead_hero_reconnect_state(&mut reconnect_batch, &world, hero_id);
        let reconnect_ops: Vec<_> = reconnect_batch
            .iter()
            .filter_map(Message::known_opcode)
            .collect();
        assert_eq!(
            &reconnect_ops[..3],
            &[Opcode::HeroSpawn, Opcode::ActorDeath, Opcode::ActorDead]
        );
        mirror.observe_batch(&reconnect_batch, 20);
        assert!(mirror.can_emit_respawn(hero_id));

        // First 0x0432 clears the gate so a second consecutive 0x0432 is blocked.
        mirror.mark_respawn_emitted(hero_id, Position { x: 0.0, y: 0.0 }, 30, None);
        assert!(!mirror.can_emit_respawn(hero_id));
    }

    #[test]
    fn malene_shadow_b_keeps_its_full_control_window_across_wire_observation() {
        let data = halcyon_data::GameData::builtin();
        let travel = data
            .ability_for_form(
                halcyon_data::EntityTemplate::Malene,
                halcyon_data::AbilitySlot::B,
                halcyon_data::AbilityForm::Alternate,
            )
            .unwrap()
            .variable("Travel Time")
            .unwrap();
        assert_eq!(travel.ranks.as_deref().unwrap(), &[1.5; 5]);
        let mut world = World::from_data(3, 2, data).unwrap();
        world.select_hero(0, "Malene", data).unwrap();
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0., 0., 0.];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let origin = Position { x: 0., y: 0. };
        let dest = Position { x: 9., y: 0. };
        let speed = dest.x / travel.base;
        let start = 100;
        // The 0403 itself has no duration. Observing it after the sim event
        // must not truncate the sim's 30 ticks to the fallback estimate.
        assert_eq!(forced_move_flight_ticks(origin, dest, speed, 0.), 24);
        mirror.mark_forced_move(
            1,
            ForcedMoveKind::Dash,
            origin,
            dest,
            speed,
            travel.base,
            start,
        );
        mirror.observe_sent(
            &ForcedMove {
                actor: 1500,
                speed,
                destination: [dest.x, 0., dest.y],
                mode: ForcedMoveMode::Dash,
            }
            .encode_padded(),
            start,
        );
        let mut out = Vec::new();
        assert!(mirror.in_forced_move(1, start + 24));
        assert!(!mirror.protective_position_sync(
            1,
            Position { x: 7.2, y: 0. },
            unexpected_elevation,
            start + 24,
            &mut out,
        ));
        assert!(out.is_empty());
        assert!(mirror.in_forced_move(1, start + 29));
        assert!(!mirror.in_forced_move(1, start + 30));
        assert!(mirror.protective_position_sync(
            1,
            dest,
            unexpected_elevation,
            start + 30,
            &mut out
        ));
        assert_eq!(out, [Message::position(1500, dest.x, dest.y)]);
    }

    #[test]
    fn displaced_cast_anchors_only_the_matching_endpoint_before_the_slide() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let actor = mirror.get_mut(1).unwrap();
        let origin = Position {
            x: 24.103481,
            y: -0.123412,
        };
        let destination = Position {
            x: 20.658272,
            y: -6.198462,
        };
        actor.stage_cast_origin(10, origin, destination);
        assert_eq!(actor.knockback_position(10, destination), Some(origin));
        assert_eq!(actor.knockback_position(10, origin), None);
        assert_eq!(actor.knockback_position(11, destination), None);
        assert!(actor.slide.is_none());
    }

    #[test]
    fn delivered_knockback_supersedes_the_walk_stop_before_a_deferred_cast() {
        let (_, mut mirror) = blitz_hero(700., 1000., 0.);
        let origin = Position { x: 0., y: 0. };
        let end = Position { x: 3., y: 0. };
        assert!(mirror.try_emit_tracked_stop(1, origin, 10));
        mirror.mark_forced_move(1, ForcedMoveKind::Knockback, origin, end, 12., 0.25, 11);
        assert_eq!(mirror.get(1).unwrap().last_stop_tick, Some(10));
        mirror.observe_sent(
            &ForcedMove {
                actor: 1500,
                speed: 12.,
                destination: [end.x, 0., end.y],
                mode: ForcedMoveMode::Knockback,
            }
            .encode_padded(),
            11,
        );
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.last_stop_tick, None);
        assert_eq!(
            actor.knockback_position(12, end),
            Some(Position { x: 0.6, y: 0. })
        );
    }

    #[test]
    fn a_cast_inside_a_delivered_leap_needs_no_position_anchor() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 2, data).unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0., 0., 0.];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let origin = Position { x: 0., y: 0. };
        let landing = Position { x: 6.5, y: 0. };
        mirror.mark_forced_move(1, ForcedMoveKind::Bounce, origin, landing, 13., 0.5, 100);
        let airborne = Position { x: 2.6, y: 0. };
        assert!(!mirror.get(1).unwrap().leap_covers(104, airborne));
        mirror.observe_sent(
            &ForcedMove {
                actor: 1500,
                speed: 13.,
                destination: [landing.x, 0., landing.y],
                mode: ForcedMoveMode::Knockback,
            }
            .encode_padded(),
            100,
        );
        let actor = mirror.get(1).unwrap();
        assert!(actor.leap_covers(104, airborne));
        assert!(!actor.leap_covers(104, Position { x: 2.6, y: 4. }));
        assert!(!actor.leap_covers(110, landing));
    }

    /// Fold R4 at 116.75 s. Baron fired 0.2 s into a jump and the attack's own
    /// `0x042E` stopped the flight, so the landing read as a 6 u snap.
    #[test]
    fn a_fold_attack_inside_a_delivered_leap_defers_its_position_to_the_landing() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 2, data).unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0., 0., 0.];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let landing = Position { x: 6.5, y: 0. };
        let airborne = Position { x: 2.6, y: 0. };
        mirror.mark_forced_move(
            1,
            ForcedMoveKind::Bounce,
            Position { x: 0., y: 0. },
            landing,
            13.,
            0.5,
            100,
        );
        // An undelivered leap cannot stand in for the attack position.
        assert!(!mirror.get_mut(1).unwrap().defer_leap_release(104, airborne));
        assert!(!mirror.get(1).unwrap().pending_release_position);
        mirror.observe_sent(
            &ForcedMove {
                actor: 1500,
                speed: 13.,
                destination: [landing.x, 0., landing.y],
                mode: ForcedMoveMode::Knockback,
            }
            .encode_padded(),
            100,
        );
        let actor = mirror.get_mut(1).unwrap();
        // Off the announced path the client needs the correction at once.
        assert!(!actor.defer_leap_release(104, Position { x: 2.6, y: 4. }));
        assert!(!actor.pending_release_position);
        assert!(actor.defer_leap_release(104, airborne));
        assert!(actor.pending_release_position);
        // The flight survives the attack, and a landed hero anchors normally.
        assert_eq!(actor.forced_move_dest, Some(landing));
        assert!(!actor.defer_leap_release(110, landing));
    }

    #[test]
    fn knockback_origin_anchors_preserve_the_delivered_landing_until_redirected() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        let origin = Position {
            x: -12.478731,
            y: 1.2509005,
        };
        let dest = Position {
            x: -6.458518,
            y: -1.436413,
        };
        spawn.position = [origin.x, 0., origin.y];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let tick = 7778;
        let speed = 24.;
        mirror.mark_forced_move(
            1,
            ForcedMoveKind::Knockback,
            origin,
            dest,
            speed,
            0.2747,
            tick,
        );
        let launch = ForcedMove {
            actor: 1500,
            speed,
            destination: [dest.x, 0.06, dest.y],
            mode: ForcedMoveMode::Knockback,
        };
        let anchor = Message::position(1500, origin.x, origin.y);
        mirror.observe_flush(
            &[
                launch.encode_padded(),
                anchor.clone(),
                Message::actor_bounce(1500, 10., 0.2747),
                anchor.clone(),
            ],
            tick,
        );
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.slide_snapshot(tick), Some((origin, launch)));
        assert_eq!(actor.hero.as_ref().unwrap().position, launch.destination);
        assert_eq!(actor.predicted_pos, dest);
        assert_eq!(actor.last_corr_tick, Some(tick));
        let mut arriving = ClientActorMirror::default();
        arriving.actors.insert(1, actor.clone());
        let mut out = Vec::new();
        assert!(!arriving.protective_position_sync(
            1,
            dest,
            unexpected_elevation,
            tick + 6,
            &mut out
        ));
        assert!(out.is_empty());
        // The same coordinate one tick later falls behind the slide.
        mirror.observe_sent(&anchor, tick + 1);
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.slide_snapshot(tick + 1), None);
        assert_eq!(actor.predicted_pos, origin);
        assert!(mirror.protective_position_sync(1, dest, || 0.0, tick + 6, &mut out));
        assert_eq!(out.len(), 2);
        assert!(out[0].is(Opcode::TeleportTo));
    }

    #[test]
    fn forced_move_flight_window_suppresses_mid_dash_042e_and_duplicate_0403() {
        let world = World::new(3, 2);
        let mut spawn = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        spawn.slot = 14;
        spawn.position = [0.0, 0.0, 0.0];
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);

        // 8.0u dash at 16.0 u/s takes 0.50s = 10 ticks (ticks 10..20).
        let origin = Position { x: 0.0, y: 0.0 };
        let dest = Position { x: 8.0, y: 0.0 };
        mirror.mark_forced_move(1, ForcedMoveKind::Dash, origin, dest, 16.0, 0.0, 10);
        assert!(mirror.in_forced_move(1, 10));
        assert!(mirror.in_forced_move(1, 14));
        assert!(mirror.in_forced_move(1, 19));
        assert!(!mirror.in_forced_move(1, 20));

        // Duplicate 0x0403 within 1.0u during flight is detected and suppressed.
        assert!(mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 8.45, y: 0.0 },
            13
        ));
        assert!(!mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 2.0, y: 0.0 },
            13
        ));

        // Alpha interrupted by Gythian Wall during the dash in ff8a37e1.
        assert!(!mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Knockback,
            Position { x: 8.804, y: 0.0 },
            17
        ));

        // Short 2-tick dash still enforces the 4-tick (0.20s) dedup floor against double 0x0403.
        mirror.mark_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 0.0, y: 0.0 },
            Position { x: 1.0, y: 0.0 },
            16.0,
            0.0,
            30,
        );
        assert!(mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 1.34, y: 0.0 },
            32
        ));
        assert!(mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 1.34, y: 0.0 },
            33
        ));
        assert!(!mirror.is_duplicate_forced_move(
            1,
            ForcedMoveKind::Dash,
            Position { x: 1.34, y: 0.0 },
            34
        ));

        // Restore the 10-tick flight window for the protective 0x042E check below.
        mirror.mark_forced_move(1, ForcedMoveKind::Dash, origin, dest, 16.0, 0.0, 10);

        // Protective 0x042E is suppressed throughout the entire flight window.
        let mut out = Vec::new();
        assert!(!mirror.protective_position_sync(
            1,
            Position { x: 4.0, y: 0.0 },
            unexpected_elevation,
            14,
            &mut out
        ));
        assert!(out.is_empty());

        // After flight completes (tick 20), protective 0x042E works normally again.
        assert!(mirror.protective_position_sync(
            1,
            Position { x: 6.0, y: 0.0 },
            unexpected_elevation,
            20,
            &mut out
        ));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].known_opcode(), Some(Opcode::MoveToCorrection));
    }

    fn blitz_hero(hp: f32, max_hp: f32, barrier: f32) -> (World, ClientActorMirror) {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_blitz().unwrap();
        world.tick = 1;
        world.entities.set_max_hp(0, max_hp);
        world.entities.set_hp(0, hp);
        let mut spawn = HeroSpawnBody::new(243, 0, 1500, 1, 17);
        (spawn.hp, spawn.max_hp, spawn.barrier) = (hp, max_hp, barrier);
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        (world, mirror)
    }

    fn impact(operand: f32) -> Message {
        Message::health_impact(
            1500,
            1501,
            operand,
            messages::STANDARD_PRESENTATION,
            halcyon_protocol::HealthImpactType::Weapon.raw(),
            0,
        )
    }

    fn assert_reconciled(world: &World, mirror: &mut ClientActorMirror) {
        let mut out = Vec::new();
        super::super::hero_progress::reconcile_hp(world, mirror, &mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn blitz_level_during_reboot_grows_only_the_published_maximum() {
        let (mut world, mut mirror) = blitz_hero(100., 1000., 0.);
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = halcyon_data::EntityTemplate::Alpha.as_raw();
        world.tick = 60 * TICK_HZ;
        world.apply_true_damage(1, 50000.);
        let undead = halcyon_protocol::ActorUndeadBody { actor: 1500 }.encode();
        mirror.observe_frame(&[impact(-50000.), undead], world.tick, 0, Some(&world));
        let hp = world.entities.hp(0);
        world.tick += 1;
        world.entities.set_max_hp(0, 1150.);
        let level = halcyon_protocol::LevelUpBody {
            actor: 1500,
            operand: 1,
        }
        .encode_padded();
        mirror.observe_frame(&[level], world.tick, 0, Some(&world));
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.hero.as_ref().unwrap().published_max_hp, 1150.);
        assert_eq!(actor.last_known_hp, hp);
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn blitz_reboot_absorbs_later_hits_without_a_second_hp_delta() {
        let (mut world, mut mirror) = blitz_hero(100., 1000., 0.);
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = halcyon_data::EntityTemplate::Alpha.as_raw();
        let (_, capacity) = world.actor_alt_hp(1).unwrap();
        world.tick = 60 * TICK_HZ;
        world.apply_true_damage(1, 50000.);
        assert_eq!(world.entities.hp(0), capacity);
        world.apply_true_damage(1, 80.);
        assert_eq!(world.entities.hp(0), capacity - 80.);
        let undead = halcyon_protocol::ActorUndeadBody { actor: 1500 }.encode();
        mirror.observe_frame(
            &[impact(-50000.), undead, impact(-80.)],
            world.tick,
            0,
            Some(&world),
        );
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn blitz_barrier_absorbs_an_impact_before_health() {
        let (world, mut mirror) = blitz_hero(700.0, 1000.0, 200.0);
        mirror.observe_frame(&[impact(-150.0)], 1, 0, Some(&world));
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.last_known_hp, 700.0);
        assert_eq!(actor.hp_shields.barrier, 50.0);
        // Frame assembly owns the presented balance.
        assert_eq!(actor.shields.barrier, 200.0);
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn a_shield_granted_between_impacts_only_absorbs_the_later_one() {
        let (mut world, mut mirror) = blitz_hero(700.0, 1000.0, 0.0);
        world.entities.set_hp(0, 610.0);
        let fortified = ResourceChange {
            actor: 1500,
            value: 30.0,
            index: ActorResource::FortifiedHealth.raw(),
            set_mode: 0,
            flags: [1, 0],
        };
        let batch = [impact(-50.0), fortified.message(), impact(-70.0)];
        mirror.observe_frame(&batch, 1, 0, Some(&world));
        assert_eq!(mirror.get(1).unwrap().last_known_hp, 610.0);
        assert_eq!(mirror.get(1).unwrap().hp_shields.fortified_health, 0.0);
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn blitz_overheal_stops_at_the_public_maximum() {
        let (mut world, mut mirror) = blitz_hero(980.0, 1000.0, 0.0);
        world.entities.set_hp(0, 1000.0);
        mirror.observe_frame(&[impact(80.0)], 1, 0, Some(&world));
        assert_eq!(mirror.get(1).unwrap().last_known_hp, 1000.0);
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn aral_hidden_level_grows_observed_energy_without_reading_the_private_balance() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let template = halcyon_data::EntityTemplate::Celeste.as_raw();
        world.entities[0].type_id = template;
        world.entities.set_max_energy(0, 986.);
        world.entities.set_energy(0, 25.);
        for (before, after) in [(954., 986.), (477., 493.), (0., 0.)] {
            let mut spawn = HeroSpawnBody::new(u32::from(template), 0, 1500, 1, 17);
            spawn.hp = 100.;
            (spawn.energy, spawn.max_energy) = (before, 954.);
            let mut mirror = ClientActorMirror::default();
            mirror.observe_declaration(&spawn.encode(), 0, false);
            let level = halcyon_protocol::LevelUpBody {
                actor: 1500,
                operand: 1,
            };
            mirror.observe_frame(&[level.encode_padded()], 1, 0, Some(&world));
            let actor = mirror.get(1).unwrap();
            assert!(!actor.visible);
            assert_eq!(actor.last_known_energy, after);
        }
    }

    #[test]
    fn aral_hidden_level_is_already_in_the_hp_balance_on_reveal() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let template = halcyon_data::EntityTemplate::Caine.as_raw();
        world.entities[0].type_id = template;
        world.entities.set_max_hp(0, 2198.);
        world.entities.set_hp(0, 1099.);
        let mut spawn = HeroSpawnBody::new(u32::from(template), 0, 1500, 1, 17);
        (spawn.hp, spawn.max_hp) = (1040., 2080.);
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.get_mut(1).unwrap().visible = false;
        let level = halcyon_protocol::LevelUpBody {
            actor: 1500,
            operand: 1,
        };
        mirror.observe_frame(&[level.encode_padded()], 1, 0, Some(&world));
        let actor = mirror.get(1).unwrap();
        assert!(!actor.visible);
        assert_eq!(actor.last_known_hp, 1099.);
        assert_eq!(actor.hero.as_ref().unwrap().published_max_hp, 2198.);
    }

    #[test]
    fn blitz_level_while_dead_changes_capacity_without_healing() {
        let (mut world, mut mirror) = blitz_hero(0., 1000., 0.);
        let maximum = 1000. + hero_pool_growth(world.entities[0].type_id).0;
        world.entities.set_max_hp(0, maximum);
        let level = halcyon_protocol::LevelUpBody {
            actor: 1500,
            operand: 1,
        };
        mirror.observe_frame(&[level.encode_padded()], world.tick, 0, Some(&world));
        let actor = mirror.get(1).unwrap();
        assert_eq!(actor.last_known_hp, 0.);
        assert_eq!(actor.hero.as_ref().unwrap().published_max_hp, maximum);
    }

    #[test]
    fn blitz_upgrade_resizes_before_the_same_tick_level() {
        let (world, mirror) = blitz_hero(425., 1000., 0.);
        check_upgrade_then_level(world, mirror);
    }

    #[test]
    fn fold_upgrade_resizes_before_the_same_tick_level() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_halcyon_fold().unwrap();
        world.tick = 1;
        let mut spawn = HeroSpawnBody::new(243, 0, 1500, 1, 17);
        (spawn.hp, spawn.max_hp) = (425., 1000.);
        let mut mirror = ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), 0, true);
        check_upgrade_then_level(world, mirror);
    }

    fn check_upgrade_then_level(mut world: World, mut mirror: ClientActorMirror) {
        let gain = hero_pool_growth(world.entities[0].type_id).0;
        let stat = halcyon_sim::NativeItemStat::Health;
        let upgrade = [-150., 450.].map(|value| {
            AttributeChange {
                actor: 1500,
                source: u32::MAX,
                value,
                index: stat.wire_index(),
                layer: stat.layer(),
                set_mode: 0,
            }
            .message()
        });
        world.entities.set_max_hp(0, 1300. + gain);
        world.entities.set_hp(0, (1300. + gain) * 0.5);
        mirror.observe_batch_with_world(&upgrade, world.tick, &world);
        assert_eq!(mirror.get(1).unwrap().last_known_hp, 650.);
        let level = halcyon_protocol::LevelUpBody {
            actor: 1500,
            operand: 1,
        };
        mirror.observe_frame(&[level.encode_padded()], world.tick, 0, Some(&world));
        assert_reconciled(&world, &mut mirror);
    }

    #[test]
    fn blitz_level_includes_a_pulse_from_the_same_frame_once() {
        let (mut world, mut mirror) = blitz_hero(700.0, 1000.0, 0.0);
        let gain = hero_pool_growth(world.entities[0].type_id).0;
        world.entities.set_max_hp(0, 1000.0 + gain);
        let expected = 700.0 + 700.0 * (gain / 1000.0) + 5.0;
        world.entities.set_hp(0, expected);
        let level = halcyon_protocol::LevelUpBody {
            actor: 1500,
            operand: 1,
        };
        let pulse = ResourceChange {
            actor: 1500,
            value: 5.0,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        };
        let batch = [level.encode_padded(), pulse.message()];
        mirror.observe_frame(&batch, 1, 0, Some(&world));
        assert!((mirror.get(1).unwrap().last_known_hp - expected).abs() < 0.01);
        assert_reconciled(&world, &mut mirror);
    }
}
