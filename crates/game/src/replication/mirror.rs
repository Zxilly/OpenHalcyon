//! Per-seat authoritative mirror of client actor state and Enter-AoI reconciliation.
//!
//! Each seat maintains one [`ClientActorMirror`] inside its `tower_aggro::View`.
//! Every outbound declaration, visibility change, inventory mutation, move-speed
//! attribute change, teleport, movement order, stop, and correction updates this
//! mirror so that:
//! - Fog-of-war state (items, move speed, ability ranks, talents) stays aligned
//!   for all declared heroes.
//! - Enter-AoI (`!visible -> visible`) always executes the exact zero-glide
//!   reconciliation sequence verified in `libGameKindred.so`:
//!   1. `0x0409 ActionTeleportTo(actor, true_pos, flag=0)` (instant snap + clear nav)
//!   2. `0x042E MoveToCorrection(actor, true_pos)` (`dist <= 0.01f` zeroes `v_corr`)
//!   3. `0x042B ModifyVisibility`
//!   4. State / inventory / move-speed (`0x041C attr=18`) / shield / buff delta
//!   5. Active movement path (emitted in the movement phase immediately following)
//! - Dead-reckoned prediction error gates protective `0x042E` micro-corrections
//!   (`0.6u..=5.0u`) and promotes abnormal `>5.0u` desyncs to `0x0409(0) + 0x042E`.

use super::{
    Batch, VisibilityRow, hero_progress,
    messages::{self, wire_id},
};
use halcyon_protocol::{
    ActorDeadBody, ActorResource, ActorRespawnBody, AttributeChange, BuffApplication, BuffChange,
    BuffMutation, BuffPrefix, BuffStack, ConsumeItemBody, DeathBody, EntitySpawnBody, Fields,
    ForcedMove, ForcedMoveMode, HeroDeathState, HeroSpawnBody, ImpactBody, ItemGrantBody, Message,
    MoveToBody, Opcode, PositionBody, ResourceChange, ServerMoveBody, StopActorBody,
    TeleportToBody,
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
/// Minimum dead-reckoning drift (`u`) before sending a protective `0x042E` correction.
pub(crate) const PROTECTIVE_CORRECTION_MIN_DIST: f32 = 0.6;
/// Maximum drift (`u`) handled by `0x042E` smoothing; larger desyncs snap via `0x0409(0)`.
pub(crate) const PROTECTIVE_CORRECTION_MAX_DIST: f32 = 5.0;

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

/// Encodes official Recall completion (`0x0419 Effect_Withdraw_Finish` + `0x0409 TeleportTo`).
pub(crate) fn encode_recall_complete(
    actor_id: u32,
    destination: Position,
    height: f32,
    out: &mut Batch,
) {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return;
    }
    let wire_actor = u32::from(wire);
    let pos = [destination.x, height, destination.y];
    out.push(
        crate::abilities::hero_wire::packets::play_withdraw_finish_pfx(wire_actor, destination),
    );
    out.push(Message::actor_relocation(wire_actor, pos, 1));
}

/// Permanent buff duration encoding (`-1.0` in IEEE-754 binary16).
const PERMANENT_BUFF_DURATION_BITS: u16 = 0xBC00;

/// Encodes one [`ActiveSimBuff`] into compact `0x043E` (plus `0x0443` stacks if `> 1`).
pub(crate) fn encode_active_sim_buff(buff: &ActiveSimBuff, out: &mut Batch) {
    let Some(definition) = crate::abilities::sim_buff_to_wire(buff.kind) else {
        return;
    };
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
pub(crate) fn append_active_sim_buffs_snapshot(world: &World, actor_id: u32, out: &mut Batch) {
    for buff in world.active_actor_buffs(actor_id) {
        if matches!(
            buff.kind,
            SimBuffKind::SpawnStageMatchStartSpeedBoost | SimBuffKind::SpawnStageRechargeAndSpeed
        ) {
            continue;
        }
        encode_active_sim_buff(&buff, out);
    }
}

/// Encodes a `CombatEvent::ForcedMove` into its wire displacement frame(s):
/// - `Dash` / `Knockback` / `Pull` -> `0x0403 AutoMoveTo`
/// - `Blink` -> `0x0409 TeleportTo(flag = 1)`
/// - `Bounce` -> `0x0402 AutoActorBounce` (plus `0x0403` if also displaced horizontally)
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_forced_move(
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
    let safe_speed = if speed.is_finite() && speed > 0.1 {
        speed
    } else {
        let dist = (destination.x - origin.x).hypot(destination.y - origin.y);
        let dur = if duration_seconds.is_finite() && duration_seconds > 0.01 {
            duration_seconds
        } else {
            0.25
        };
        (dist / dur).max(6.0)
    };
    match kind {
        ForcedMoveKind::Dash => {
            out.push(
                ForcedMove {
                    actor,
                    speed: safe_speed,
                    destination: [destination.x, 0.0, destination.y],
                    mode: ForcedMoveMode::Dash,
                }
                .message(),
            );
        }
        ForcedMoveKind::Knockback | ForcedMoveKind::Pull => {
            out.push(
                ForcedMove {
                    actor,
                    speed: safe_speed,
                    destination: [destination.x, 0.0, destination.y],
                    mode: ForcedMoveMode::Knockback,
                }
                .message(),
            );
        }
        ForcedMoveKind::Blink => {
            out.push(Message::actor_relocation(
                actor,
                [destination.x, 0.0, destination.y],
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
                        destination: [destination.x, 0.0, destination.y],
                        mode: ForcedMoveMode::Knockback,
                    }
                    .message(),
                );
            }
        }
    }
}

fn forced_move_flight_ticks(
    origin: Position,
    destination: Position,
    speed: f32,
    duration_seconds: f32,
) -> u64 {
    let dist = (destination.x - origin.x).hypot(destination.y - origin.y);
    let mut secs = if duration_seconds.is_finite() && duration_seconds > 0.0 {
        duration_seconds
    } else {
        0.0
    };
    if speed.is_finite() && speed > 0.1 && dist > 0.05 {
        secs = secs.max(dist / speed);
    }
    if secs <= 0.0 {
        1
    } else {
        (secs * TICK_HZ as f32).ceil().clamp(1.0, 24.0) as u64
    }
}

fn world_move_speed_snapshot(world: &World, index: usize) -> MoveSpeedSnapshot {
    world.actor_move_speed_snapshot(index)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MirroredMove {
    pub(crate) destination: Position,
    pub(crate) target: Option<u32>,
    pub(crate) tick: u64,
    pub(crate) speed: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct MirroredActor {
    pub(crate) slot: u8,
    pub(crate) is_hero: bool,
    pub(crate) visible: bool,
    /// True while this actor is hidden (`vis=0`) inside the `6.0u` fog pre-sync halo so the
    /// client smoothly streams its walk right up to the fog edge before flipping `0x042B(vis=1)`.
    pub(crate) pre_synced: bool,
    pub(crate) dead: bool,
    /// True iff this seat has observed `0x0430 ActorDeath` without a matching `0x0432 ActorRespawn`
    /// yet. `0x0431 ActorDead` never sets this flag because `libGameKindred.so` only releases the
    /// process-global `MinimapIcon` pool slot on `0x0430`.
    pub(crate) client_dead_via_0430: bool,
    pub(crate) last_known_hp: f32,
    pub(crate) last_known_pos: Position,
    pub(crate) predicted_pos: Position,
    pub(crate) predicted_tick: u64,
    pub(crate) move_speed_base: f32,
    pub(crate) move_speed_flat: f32,
    pub(crate) move_speed_pct: f32,
    pub(crate) inventory_instances: Vec<u32>,
    pub(crate) shields: ActorShieldState,
    pub(crate) active_buffs: HashMap<u32, u32>,
    pub(crate) active_move: Option<MirroredMove>,
    pub(crate) stopped_sent: bool,
    pub(crate) last_visible_tick: Option<u64>,
    pub(crate) forced_move_until_tick: Option<u64>,
    pub(crate) forced_move_dedup_until_tick: Option<u64>,
    pub(crate) forced_move_dest: Option<Position>,
    pub(crate) enter_aoi_tick: Option<u64>,
    pub(crate) last_stop_tick: Option<u64>,
    pub(crate) last_corr_tick: Option<u64>,
    /// Tick when `reconcile_enter_presync` issued a hidden `0x042E` jump for an unowned minion
    /// (separate from `last_corr_tick` so `0.16u` waypoint origin updates never reset the `0.50s`
    /// glide settlement timer).
    pub(crate) presync_snap_tick: Option<u64>,
}

impl MirroredActor {
    pub(crate) fn effective_speed(&self) -> f32 {
        (self.move_speed_base + self.move_speed_flat) * (1.0 + self.move_speed_pct)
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
        let speed = active.speed.max(self.effective_speed()).max(0.0);
        if speed <= 0.0 {
            return;
        }
        let step = speed * (dt_ticks as f32 / TICK_HZ as f32);
        let dx = active.destination.x - self.predicted_pos.x;
        let dy = active.destination.y - self.predicted_pos.y;
        let dist = dx.hypot(dy);
        if dist <= step || dist <= 1e-4 {
            self.predicted_pos = active.destination;
        } else {
            let ratio = step / dist;
            self.predicted_pos = Position {
                x: self.predicted_pos.x + dx * ratio,
                y: self.predicted_pos.y + dy * ratio,
            };
        }
    }
}

/// Per-seat mirror of every actor currently declared on that connection.
#[derive(Default)]
pub(crate) struct ClientActorMirror {
    actors: HashMap<u32, MirroredActor>,
    slots: HashMap<u8, u32>,
}

impl ClientActorMirror {
    pub(crate) fn get(&self, actor_id: u32) -> Option<&MirroredActor> {
        self.actors.get(&actor_id)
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
                    true,
                    pos,
                    spawn.move_speed,
                    spawn.move_speed_bonus,
                    spawn.move_speed_pct,
                    spawn.death_state != HeroDeathState::Alive || spawn.hp <= 0.0,
                    spawn.hp,
                    tick,
                    visible,
                );
            }
            Some(Opcode::EntitySpawn) => {
                let Ok(spawn) = EntitySpawnBody::read_body(&message.body) else {
                    return;
                };
                if spawn.slot > 199 {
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
                    false,
                    pos,
                    spawn.move_speed(),
                    spawn.move_speed_bonus(),
                    spawn.move_speed_pct(),
                    false,
                    spawn.hp,
                    tick,
                    visible,
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_declared(
        &mut self,
        id: u32,
        slot: u8,
        is_hero: bool,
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
                is_hero,
                visible,
                pre_synced: false,
                dead,
                client_dead_via_0430: false,
                last_known_hp,
                last_known_pos: pos,
                predicted_pos: pos,
                predicted_tick: tick,
                move_speed_base,
                move_speed_flat,
                move_speed_pct,
                inventory_instances: Vec::new(),
                shields: ActorShieldState::default(),
                active_buffs: HashMap::new(),
                active_move: None,
                stopped_sent: true,
                last_visible_tick: visible.then_some(tick),
                forced_move_until_tick: None,
                forced_move_dedup_until_tick: None,
                forced_move_dest: None,
                enter_aoi_tick: None,
                last_stop_tick: None,
                last_corr_tick: None,
                presync_snap_tick: None,
            },
        ) && old.slot != slot
            && self.slots.get(&old.slot) == Some(&id)
        {
            self.slots.remove(&old.slot);
        }
    }

    /// Updates mirrored client state from any outbound gameplay message sent to this seat.
    pub(crate) fn observe_sent(&mut self, message: &Message, tick: u64) {
        match message.known_opcode() {
            Some(Opcode::HeroSpawn | Opcode::EntitySpawn) => {
                self.observe_declaration(message, tick, true);
            }
            Some(Opcode::ModifyActorAttribute) => {
                let Some(attr) = AttributeChange::read(message) else {
                    return;
                };
                if attr.index != MOVE_SPEED_ATTRIBUTE_INDEX {
                    return;
                }
                let Some(id) = attr.actor.checked_sub(1499) else {
                    return;
                };
                let Some(actor) = self.actors.get_mut(&id) else {
                    return;
                };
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
                    && !actor.inventory_instances.contains(&body.instance)
                {
                    actor.inventory_instances.push(body.instance);
                }
            }
            Some(Opcode::ConsumeItem) => {
                if let Ok((body, _)) = ConsumeItemBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor
                        .inventory_instances
                        .retain(|&inst| inst != body.instance);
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
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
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
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.last_corr_tick = Some(tick);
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
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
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
                    let flight_ticks =
                        forced_move_flight_ticks(actor.last_known_pos, pos, body.speed, 0.0);
                    let until = tick + flight_ticks;
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
                    actor.forced_move_until_tick =
                        Some(actor.forced_move_until_tick.map_or(until, |u| u.max(until)));
                    actor.forced_move_dest = Some(pos);
                    actor.stopped_sent = false;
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
                    actor.advance_prediction(tick);
                    let speed = actor
                        .active_move
                        .filter(|m| m.tick == tick)
                        .map_or_else(|| actor.effective_speed(), |m| m.speed);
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
                    actor.advance_prediction(tick);
                    let (speed, target) = actor
                        .active_move
                        .filter(|m| m.tick == tick)
                        .map_or((actor.effective_speed(), None), |m| (m.speed, m.target));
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
                    actor.dead = false;
                    actor.client_dead_via_0430 = false;
                    actor.last_known_hp = -1.0;
                    actor.last_known_pos = pos;
                    actor.predicted_pos = pos;
                    actor.predicted_tick = tick;
                    actor.active_move = None;
                    actor.stopped_sent = true;
                    actor.forced_move_until_tick = Some(tick + 1);
                    actor.forced_move_dest = Some(pos);
                }
            }
            Some(Opcode::ActorDeath) => {
                if let Ok(body) = DeathBody::read_body(&message.body)
                    && let Some(id) = body.victim.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.dead = true;
                    actor.client_dead_via_0430 = true;
                    actor.pre_synced = false;
                    actor.last_known_hp = 0.0;
                    actor.active_move = None;
                    actor.stopped_sent = true;
                    actor.active_buffs.clear();
                    actor.shields = ActorShieldState::default();
                }
            }
            Some(Opcode::ActorDead) => {
                if let Ok((body, _)) = ActorDeadBody::read_with_padding(&message.body)
                    && let Some(id) = body.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    // `0x0431 ActorDead` never releases the client's MinimapIcon slot;
                    // intentionally leave `client_dead_via_0430` unchanged.
                    actor.dead = true;
                    actor.pre_synced = false;
                    actor.last_known_hp = 0.0;
                    actor.active_move = None;
                    actor.stopped_sent = true;
                }
            }
            Some(Opcode::ModifyActorResource) => {
                if let Some(change) = ResourceChange::read(message)
                    && change.index == ActorResource::Hp.raw()
                    && let Some(id) = change.actor.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    if change.set_mode != 0 {
                        actor.last_known_hp = change.value;
                    } else if actor.last_known_hp >= 0.0 {
                        actor.last_known_hp = (actor.last_known_hp + change.value).max(0.0);
                    }
                }
            }
            Some(Opcode::HealthImpact) => {
                if let Ok(impact) = ImpactBody::read_body(&message.body)
                    && let Some(id) = impact.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                    && actor.last_known_hp >= 0.0
                {
                    actor.last_known_hp = (actor.last_known_hp + impact.operand).max(0.0);
                }
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                if let Ok(Fields::BuffApplication(buff)) = message.fields()
                    && let Some(id) = buff.prefix.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.active_buffs.insert(buff.prefix.instance, 1);
                }
            }
            Some(Opcode::CancelBuff | Opcode::TimeoutBuff) => {
                if let Some(mutation) = message.buff_mutation()
                    && let Some(id) = mutation.target.checked_sub(1499)
                    && let Some(actor) = self.actors.get_mut(&id)
                {
                    actor.active_buffs.remove(&mutation.instance);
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

    /// Observes a combined single-tick flush without double-counting additive `set_mode=0`
    /// attribute deltas or re-declaring spawn frames already observed during frame assembly.
    pub(crate) fn observe_flush(&mut self, batch: &[Message], tick: u64) {
        for message in batch {
            match message.known_opcode() {
                Some(Opcode::HeroSpawn | Opcode::EntitySpawn) => continue,
                Some(Opcode::ModifyActorAttribute)
                    if AttributeChange::read(message).is_some_and(|a| a.set_mode == 0) =>
                {
                    continue;
                }
                _ => self.observe_sent(message, tick),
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
    pub(crate) fn mark_respawn_emitted(&mut self, actor_id: u32, pos: Position, tick: u64) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor.dead = false;
            actor.client_dead_via_0430 = false;
            actor.last_known_hp = -1.0;
            actor.last_known_pos = pos;
            actor.predicted_pos = pos;
            actor.predicted_tick = tick;
            actor.active_move = None;
            actor.stopped_sent = true;
            actor.forced_move_until_tick = Some(tick + 1);
            actor.forced_move_dest = Some(pos);
        }
    }

    /// Marks an actor as hidden from this seat without forgetting its declaration.
    pub(crate) fn mark_hidden(&mut self, actor_id: u32) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor.visible = false;
            actor.pre_synced = false;
            actor.presync_snap_tick = None;
            actor.active_move = None;
        }
    }

    /// Marks an actor hidden (`vis=0`) while keeping it smoothly tracked inside the `6.0u`
    /// fog pre-sync ring (preserves `active_move` and `predicted_pos`).
    pub(crate) fn mark_hidden_presync(&mut self, actor_id: u32) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor.visible = false;
            actor.pre_synced = true;
        }
    }

    /// Marks a newly declared non-Blitz actor (spawned via `0x03F2` at authoritative `pos`
    /// while hidden inside the `6.0u` fog pre-sync ring) as `visible=false, pre_synced=true`.
    pub(crate) fn mark_pre_synced_newly_declared(
        &mut self,
        actor_id: u32,
        pos: Position,
        tick: u64,
    ) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor.visible = false;
            actor.pre_synced = true;
            actor.last_known_pos = pos;
            actor.predicted_pos = pos;
            actor.predicted_tick = tick;
            actor.active_move = None;
            actor.stopped_sent = true;
        }
    }

    /// Returns `true` when `actor_id` is currently hidden (`vis=0`) inside the `6.0u`
    /// fog pre-sync halo and streaming movement smoothly toward the fog boundary.
    pub(crate) fn is_pre_synced(&self, actor_id: u32) -> bool {
        self.actors
            .get(&actor_id)
            .is_some_and(|actor| actor.pre_synced && !actor.visible)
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

    /// Returns `true` if a `0x0403` forced-move to nearly the same destination (`<= 1.0u`) is
    /// already in flight or within the minimum `4-tick (0.20s)` dedup floor, preventing
    /// adjacent duplicate `0x0403` resets (e.g. Kensei A 2-tick double dash).
    pub(crate) fn is_duplicate_forced_move(
        &self,
        actor_id: u32,
        destination: Position,
        tick: u64,
    ) -> bool {
        self.actors.get(&actor_id).is_some_and(|actor| {
            actor
                .forced_move_dedup_until_tick
                .or(actor.forced_move_until_tick)
                .is_some_and(|until| tick < until)
                && actor.forced_move_dest.is_some_and(|prev| {
                    (prev.x - destination.x).hypot(prev.y - destination.y) <= 1.0
                })
        })
    }

    /// Records a `0x0403`/`0x0409`/`0x0402` forced-move so protective `0x042E` corrections and
    /// interrupting `0x03F8` walks are suppressed for the full client flight window.
    pub(crate) fn mark_forced_move(
        &mut self,
        actor_id: u32,
        origin: Position,
        destination: Position,
        speed: f32,
        duration_seconds: f32,
        tick: u64,
    ) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            let flight_ticks =
                forced_move_flight_ticks(origin, destination, speed, duration_seconds);
            actor.last_known_pos = destination;
            actor.predicted_pos = destination;
            actor.predicted_tick = tick + flight_ticks.saturating_sub(1);
            actor.active_move = None;
            actor.forced_move_until_tick = Some(tick + flight_ticks);
            actor.forced_move_dedup_until_tick =
                Some(tick + flight_ticks.max(Self::FORCED_MOVE_DEDUP_MIN_TICKS));
            actor.forced_move_dest = Some(destination);
            actor.stopped_sent = false;
        }
    }

    /// Emits `0x041C(attr=18, set_mode=0)` incremental deltas for heroes if the client's
    /// mirrored `StatBlock[18]` layers diverge from the authoritative world `StatBlock[18]`
    /// speed. Client-local `ActionSpeedBoost` buffs (`def=254/253/278..282`, applied via
    /// `MovementComponent::MAX()` in `libGameKindred.so`) are already excluded from
    /// `target.flat_bonus` so they are never double-counted or spammed during decay.
    /// Non-hero units (minions/neutrals) retain their spawn/lane speed attributes and are
    /// never overwritten here.
    pub(crate) fn reconcile_move_speed(
        &mut self,
        world: &World,
        index: usize,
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
        let target = world_move_speed_snapshot(world, index);
        if target.effective <= 0.0 {
            return;
        }
        if mirrored.move_speed_base <= 0.0 {
            mirrored.move_speed_base = target.base;
        }
        if mirrored.move_speed_base <= 0.0 {
            return;
        }
        // Compute what `StatBlock[18]` flat_bonus the client needs on layer 1 so that
        // `(mirrored.move_speed_base + flat) * (1 + pct)` equals `stat18_effective`
        // WITHOUT injecting client-local `ActionSpeedBoost` (`254/253/278..282`).
        let desired_pct = target.pct_amp;
        let desired_flat = target.flat_bonus + (target.base - mirrored.move_speed_base);

        let flat_eps = if exact || desired_flat.abs() <= EXACT_SPEED_EPSILON {
            EXACT_SPEED_EPSILON
        } else {
            LIVE_SPEED_FLAT_EPSILON
        };
        let pct_eps = if exact || desired_pct.abs() <= EXACT_SPEED_EPSILON {
            EXACT_SPEED_EPSILON
        } else {
            LIVE_SPEED_PCT_EPSILON
        };

        if (mirrored.move_speed_flat - desired_flat).abs() > flat_eps {
            let delta_flat = desired_flat - mirrored.move_speed_flat;
            out.push(
                AttributeChange {
                    actor: u32::from(wire),
                    source: u32::MAX,
                    value: delta_flat,
                    index: MOVE_SPEED_ATTRIBUTE_INDEX,
                    layer: MOVE_SPEED_FLAT_LAYER,
                    set_mode: 0,
                }
                .message(),
            );
            mirrored.move_speed_flat = desired_flat;
        }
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

    /// Reconciles active simulation buffs (`world.active_actor_buffs`) missing from this seat.
    pub(crate) fn reconcile_active_buffs(&mut self, world: &World, actor_id: u32, out: &mut Batch) {
        let Some(mirrored) = self.actors.get_mut(&actor_id) else {
            return;
        };
        for buff in world.active_actor_buffs(actor_id) {
            if matches!(
                buff.kind,
                SimBuffKind::SpawnStageMatchStartSpeedBoost
                    | SimBuffKind::SpawnStageRechargeAndSpeed
            ) {
                // Spawn-stage buffs are already emitted with stable instances by `spawn_stage::opening`.
                continue;
            }
            if mirrored.active_buffs.get(&buff.instance) != Some(&buff.stacks.max(1)) {
                encode_active_sim_buff(&buff, out);
                mirrored
                    .active_buffs
                    .insert(buff.instance, buff.stacks.max(1));
            }
        }
    }

    /// Positions an already-declared hidden (`vis=0`) enemy actor when it enters the `6.0u`
    /// fog pre-sync halo so the client finishes any `0.50s` `0x042E` glide invisibly and walks
    /// smoothly up to the fog boundary before crossing into vision.
    ///
    /// - Unowned lane minions receive `0x042E(pos)` ONLY (zero `0x0409`, preserving Gate #38).
    /// - Enemy heroes receive `0x0409(flag=0) + 0x042E(pos)` + `0x041C[18]` speed sync while
    ///   hidden, with `stopped_sent = true` so stationary heroes never emit same-tick `0x03FB`.
    pub(crate) fn reconcile_enter_presync(&mut self, world: &World, index: usize, out: &mut Batch) {
        let actor = world.entities.view(index);
        let wire = wire_id(actor.id);
        if wire == u16::MAX {
            return;
        }
        let wire_actor = u32::from(wire);
        let pos = actor.position();
        let tick = world.tick;
        let unowned_minion = actor.kind == Kind::Minion && actor.owner.is_none();

        let Some(mirrored) = self.actors.get_mut(&actor.id) else {
            return;
        };
        if mirrored.client_dead_via_0430 {
            // Defer hidden respawn to genuine Enter-AoI so fog deaths never leak early `0x0432`.
            return;
        }
        // Pristine Standard Blitz `0x03F2` births omit base move speed on the wire (`0.0`); the
        // client loads it from CFF0 template data, so seed `move_speed_base` from the sim snapshot
        // so dead-reckoning during the hidden `6.0u` walk tracks the real walk speed accurately.
        if mirrored.move_speed_base <= 0.0 {
            mirrored.move_speed_base = world.actor_move_speed_snapshot(index).base;
        }
        mirrored.advance_prediction(tick);
        let drift = (mirrored.predicted_pos.x - pos.x).hypot(mirrored.predicted_pos.y - pos.y);
        mirrored.visible = false;
        mirrored.pre_synced = true;

        if unowned_minion {
            if drift > 0.5 {
                out.push(Message::position(wire, pos.x, pos.y));
                mirrored.last_known_pos = pos;
                mirrored.predicted_pos = pos;
                mirrored.predicted_tick = tick;
                mirrored.active_move = None;
                mirrored.stopped_sent = true;
                mirrored.last_corr_tick = Some(tick);
                mirrored.presync_snap_tick = Some(tick);
            }
        } else {
            if drift > 1.0 {
                out.push(Message::actor_relocation(
                    wire_actor,
                    [pos.x, 0.0, pos.y],
                    0,
                ));
                out.push(Message::position(wire, pos.x, pos.y));
                mirrored.last_known_pos = pos;
                mirrored.predicted_pos = pos;
                mirrored.predicted_tick = tick;
                mirrored.active_move = None;
                mirrored.stopped_sent = true;
                mirrored.last_corr_tick = Some(tick);
            }
            self.reconcile_move_speed(world, index, true, out);
        }
    }

    /// Executes Enter-AoI (`!visible -> visible`) reconciliation and returns `true` when the
    /// actor crossed smoothly from the `6.0u` hidden fog pre-sync halo (emitting ONLY `0x042B`
    /// visibility + state deltas with ZERO visible `0x0409` snap and ZERO `0x042E` slingshot,
    /// while keeping active client movement intact).
    ///
    /// When the actor skipped the pre-sync halo (blink, teleport, brush exit, or unfinished
    /// hidden minion `0x042E` glide), falls back to the `#20` zero-glide prefix strictly BEFORE
    /// `0x042B`:
    /// 1. `0x0409 ActionTeleportTo(actor, true_pos, flag=0)` (non-unowned-minions)
    /// 2. `0x042E MoveToCorrection(actor, true_pos)` (clears residual `v_corr`/`corr_timer`)
    /// 3. `0x042B ModifyVisibility` rows
    /// 4. Delta sync of inventory, move speed (`0x041C attr=18`), shields, hero counters,
    ///    Bloodrage, and active spawn-stage buffs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reconcile_enter_aoi(
        &mut self,
        world: &World,
        index: usize,
        visibility_messages: &[Message],
        include_bloodrage: bool,
        out: &mut Batch,
    ) -> bool {
        /// Maximum dead-reckoned drift (`u`) allowed for a smooth pre-synced Enter-AoI without snap.
        const SMOOTH_ENTER_AOI_MAX_DRIFT: f32 = 2.5;
        /// Duration (`0.50s` at 20 Hz) required for a hidden `0x042E` glide on an unowned minion
        /// (`libGameKindred.so` `0xc60dac`) to settle to `v_corr == 0` before becoming visible.
        const MINION_CORR_GLIDE_TICKS: u64 = 10;

        let actor = world.entities.view(index);
        let wire = wire_id(actor.id);
        if wire == u16::MAX {
            return false;
        }
        let wire_actor = u32::from(wire);
        let pos = actor.position();
        let tick = world.tick;
        let unowned_minion = actor.kind == Kind::Minion && actor.owner.is_none();

        // Step 0: If the client received `0x0430 ActorDeath` for this living hero (e.g. missed
        // fog respawn), force-emit `0x0432 ActorRespawn` before relocation/visibility so
        // `ActionPlayAbility` does not drop animations on `state == 3`. Strictly gated on
        // `client_dead_via_0430` so an unpaired `0x0432` never leaks a `MinimapIcon` pool slot.
        let mut emitted_respawn = false;
        if actor.kind == Kind::Hero
            && actor.hp() > 0.0
            && let Some(mirrored) = self.actors.get_mut(&actor.id)
            && mirrored.client_dead_via_0430
        {
            out.push(
                ActorRespawnBody {
                    actor: wire_actor,
                    position: [pos.x, 0.0, pos.y],
                }
                .encode_padded(),
            );
            mirrored.dead = false;
            mirrored.client_dead_via_0430 = false;
            mirrored.pre_synced = false;
            mirrored.last_known_hp = -1.0;
            emitted_respawn = true;
        }

        let smooth_presync = !emitted_respawn
            && self.actors.get_mut(&actor.id).is_some_and(|mirrored| {
                if !mirrored.pre_synced {
                    return false;
                }
                mirrored.advance_prediction(tick);
                let drift =
                    (mirrored.predicted_pos.x - pos.x).hypot(mirrored.predicted_pos.y - pos.y);
                let glide_settled = !unowned_minion
                    || mirrored
                        .presync_snap_tick
                        .is_none_or(|t| tick.saturating_sub(t) >= MINION_CORR_GLIDE_TICKS);
                drift <= SMOOTH_ENTER_AOI_MAX_DRIFT && glide_settled
            });

        if !smooth_presync {
            // Step 1: Zero-glide, zero-VFX instant snap + clear nav_active.
            // Official CE never emits `0x0409 TeleportTo` on unowned lane minions (Gate #38);
            // they receive `0x042E(pos)` + `0x042B(vis)` + `0x03F8(dest)` on fallback Enter-AoI.
            if !unowned_minion {
                out.push(Message::actor_relocation(
                    wire_actor,
                    [pos.x, 0.0, pos.y],
                    0,
                ));
            }
            // Step 2: MoveToCorrection at authoritative position (clears residual v_corr / corr_timer).
            out.push(Message::position(wire, pos.x, pos.y));
        }
        // Step 3: Open visibility (either smooth pre-synced walk-in or immediately after snap).
        out.extend(visibility_messages.iter().cloned());

        // Step 4: State / inventory / move speed / shields / counters / active buffs delta.
        if let Some(mirrored) = self.actors.get_mut(&actor.id) {
            mirrored.visible = true;
            mirrored.pre_synced = false;
            mirrored.presync_snap_tick = None;
            mirrored.last_visible_tick = Some(tick);
            mirrored.enter_aoi_tick = Some(tick);
            if !smooth_presync {
                mirrored.last_known_pos = pos;
                mirrored.predicted_pos = pos;
                mirrored.predicted_tick = tick;
                mirrored.active_move = None;
                mirrored.stopped_sent = false;
                mirrored.last_corr_tick = Some(tick);
            }
            if actor.hp() > 0.0 && (mirrored.last_known_hp - actor.hp()).abs() > 0.5 {
                out.push(
                    ResourceChange {
                        actor: wire_actor,
                        value: actor.hp(),
                        index: ActorResource::Hp.raw(),
                        set_mode: 1,
                        flags: [0, 0],
                    }
                    .message(),
                );
                mirrored.last_known_hp = actor.hp();
            }
        }

        if actor.kind == Kind::Hero {
            hero_progress::append_counter_snapshot(out, world, actor.id);
            let mut stage_buffs = Vec::new();
            crate::modes::scene::spawn_stage::opening_blitz_mode_buffs(
                world,
                actor.id,
                &mut stage_buffs,
            );
            crate::modes::scene::spawn_stage::opening(world, actor.id, &mut stage_buffs);
            let known_buffs = self.actors.get(&actor.id).map(|m| &m.active_buffs);
            for msg in stage_buffs {
                let already_active = matches!(msg.fields(), Ok(Fields::BuffApplication(b))
                    if known_buffs.is_some_and(|map| map.contains_key(&b.prefix.instance)));
                if !already_active {
                    out.push(msg);
                }
            }
        }
        self.reconcile_active_buffs(world, actor.id, out);
        self.reconcile_move_speed(world, index, true, out);
        if include_bloodrage && let Some((value, _)) = world.actor_secondary_resource(actor.id) {
            out.push(hero_progress::bloodrage_change(actor.id, value, true));
        }
        if let Some(mirrored) = self.actors.get_mut(&actor.id) {
            let current_shield = actor.shield_state();
            if mirrored.shields != current_shield {
                messages::append_shields(out, actor.id, mirrored.shields, current_shield);
                mirrored.shields = current_shield;
            }
        }
        smooth_presync
    }

    /// Records a visibility row message helper for Enter-AoI callers.
    pub(crate) fn enter_aoi_rows_for_hero(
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
    /// or `0x0409(flag=0) + 0x042E` for `>5.0u` abnormal desync).
    /// Returns `None` when error `< 0.6u`, or when suppressed by same-tick forced-move / Enter-AoI.
    pub(crate) fn protective_position_sync(
        &mut self,
        actor_id: u32,
        authoritative: Position,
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
            || mirrored.enter_aoi_tick == Some(tick)
        {
            mirrored.last_known_pos = authoritative;
            mirrored.predicted_pos = authoritative;
            mirrored.predicted_tick = tick;
            return false;
        }
        mirrored.advance_prediction(tick);
        let error = (mirrored.predicted_pos.x - authoritative.x)
            .hypot(mirrored.predicted_pos.y - authoritative.y);
        if error < PROTECTIVE_CORRECTION_MIN_DIST {
            return false;
        }
        // Avoid firing a reversal 0x042E within 0.20s of an explicit 0x03FB stop
        // (e.g. a jungle neutral hitting leash range and immediately walking home).
        const NON_HERO_CORRECTION_MIN_TICKS: u64 = 4;
        if error <= PROTECTIVE_CORRECTION_MAX_DIST
            && mirrored.active_move.is_none()
            && mirrored
                .last_stop_tick
                .is_some_and(|stop_tick| tick.saturating_sub(stop_tick) < 4)
        {
            return false;
        }
        // Rate-limit `<= 5u` `0x042E` micro-corrections (heroes: >= 8 ticks / 0.40s to eliminate
        // <= 0.35s glide-pull spam; non-heroes: >= 4 ticks / 0.20s to prevent <= 0.15s back-jumps).
        // Abnormal `> 5u` desyncs bypass this throttle and snap immediately via `0x0409(0) + 0x042E`.
        let min_corr_ticks = if mirrored.is_hero {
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
        if error > PROTECTIVE_CORRECTION_MAX_DIST {
            // Abnormal desync > 5u: never glide via 0x042E; instant snap + zero v_corr.
            out.push(Message::actor_relocation(
                u32::from(wire),
                [authoritative.x, 0.0, authoritative.y],
                0,
            ));
            out.push(Message::position(wire, authoritative.x, authoritative.y));
        } else {
            out.push(Message::position(wire, authoritative.x, authoritative.y));
        }
        mirrored.last_known_pos = authoritative;
        mirrored.predicted_pos = authoritative;
        mirrored.predicted_tick = tick;
        mirrored.last_corr_tick = Some(tick);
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
    /// `ActionSpeedBoost` `def=254`/`def=253` decays smoothly over time).
    pub(crate) fn update_active_move_speed(&mut self, actor_id: u32, speed: f32) {
        if let Some(mirrored) = self.actors.get_mut(&actor_id)
            && let Some(active) = mirrored.active_move.as_mut()
        {
            active.speed = speed.max(0.0);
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
            mirrored.advance_prediction(tick);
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

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Opcode;

    #[test]
    fn enter_aoi_emits_teleport_flag0_zero_corr_visibility_then_speed() {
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

        // Move hero 78u across the map while hidden in fog.
        let far = Position {
            x: hero_pos.x - 78.0,
            y: hero_pos.y + 5.0,
        };
        world.entities.set_position(1, far);
        world.tick = 100;

        let vis = vec![super::super::actor_visibility_message(hero_id, 0, true)];
        let mut out = Vec::new();
        mirror.reconcile_enter_aoi(&world, 1, &vis, false, &mut out);

        assert!(out.len() >= 3);
        assert_eq!(out[0].known_opcode(), Some(Opcode::TeleportTo));
        let (tp, _) = TeleportToBody::read_with_padding(&out[0].body).unwrap();
        assert_eq!(tp.actor, u32::from(wire_id(hero_id)));
        assert_eq!(tp.flag, 0);
        assert_eq!(tp.position, [far.x, 0.0, far.y]);

        assert_eq!(out[1].known_opcode(), Some(Opcode::MoveToCorrection));
        let corr = PositionBody::read_body(&out[1].body).unwrap();
        assert_eq!((corr.x, corr.y), (far.x, far.y));

        assert_eq!(out[2].known_opcode(), Some(Opcode::ModifyVisibility));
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
        assert!(!mirror.protective_position_sync(1, Position { x: 0.3, y: 0.0 }, 1, &mut out));
        assert!(out.is_empty());

        // 2.0u drift -> single 0x042E correction
        assert!(mirror.protective_position_sync(1, Position { x: 2.0, y: 0.0 }, 2, &mut out));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::MoveToCorrection]
        );

        // 9.0u abnormal desync -> 0x0409(flag=0) + 0x042E
        out.clear();
        assert!(mirror.protective_position_sync(1, Position { x: 11.0, y: 0.0 }, 3, &mut out));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::TeleportTo, Opcode::MoveToCorrection]
        );
        let (tp, _) = TeleportToBody::read_with_padding(&out[0].body).unwrap();
        assert_eq!(tp.flag, 0);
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
    fn enter_aoi_revives_dead_mirrored_hero_before_teleport_and_syncs_hp() {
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
        // Client witnessed death + dead state while hero was visible.
        mirror.observe_sent(&Message::actor_death(wire, 1500), 10);
        mirror.observe_sent(&ActorDeadBody { actor: wire }.encode_padded(), 46);
        assert!(mirror.get(hero_id).unwrap().dead);

        // Hero respawned in fog at full HP and walks back into vision.
        let pos = Position { x: 12.0, y: 3.0 };
        world.entities.set_position(1, pos);
        world.entities.set_hp(1, 900.0);
        world.tick = 200;
        let vis = vec![super::super::actor_visibility_message(hero_id, 0, true)];
        let mut out = Vec::new();
        mirror.reconcile_enter_aoi(&world, 1, &vis, false, &mut out);

        assert_eq!(out[0].known_opcode(), Some(Opcode::ActorRespawn));
        assert_eq!(out[1].known_opcode(), Some(Opcode::TeleportTo));
        assert_eq!(out[2].known_opcode(), Some(Opcode::MoveToCorrection));
        assert_eq!(out[3].known_opcode(), Some(Opcode::ModifyVisibility));
        assert!(out.iter().any(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == wire
                    && r.index == ActorResource::Hp.raw()
                    && r.set_mode == 1
                    && (r.value - 900.0).abs() < 1e-3
            })
        }));
        assert!(!mirror.get(hero_id).unwrap().dead);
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
        encode_recall_complete(hero.id, home, 0.0, &mut complete_out);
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
            14,
            &mut out
        ));
        assert!(!mirror.protective_position_sync(
            wolf_id,
            Position { x: 0.0, y: 0.0 },
            15,
            &mut out
        ));
        assert!(out.is_empty());

        // At tick 16 (>= 4 ticks / 0.20s later), <=5u correction is allowed again.
        assert!(mirror.protective_position_sync(
            wolf_id,
            Position { x: 0.0, y: 0.0 },
            16,
            &mut out
        ));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].known_opcode(), Some(Opcode::MoveToCorrection));

        // Abnormal >5u desync still snaps immediately via 0x0409(0) + 0x042E even 1 tick later.
        out.clear();
        assert!(mirror.protective_position_sync(
            wolf_id,
            Position { x: 8.0, y: 0.0 },
            17,
            &mut out
        ));
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::TeleportTo, Opcode::MoveToCorrection]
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
        let vis = vec![super::super::actor_visibility_message(hero_id, 0, true)];
        let mut aoi_out = Vec::new();
        mirror.reconcile_enter_aoi(&world, 1, &vis, false, &mut aoi_out);
        assert!(
            aoi_out.iter().all(|m| !m.is(Opcode::ActorRespawn)),
            "Enter-AoI must never emit orphan 0x0432 after 0x0431-only"
        );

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
        mirror.mark_respawn_emitted(hero_id, Position { x: 0.0, y: 0.0 }, 30);
        assert!(!mirror.can_emit_respawn(hero_id));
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
        mirror.mark_forced_move(1, origin, dest, 16.0, 0.0, 10);
        assert!(mirror.in_forced_move(1, 10));
        assert!(mirror.in_forced_move(1, 14));
        assert!(mirror.in_forced_move(1, 19));
        assert!(!mirror.in_forced_move(1, 20));

        // Duplicate 0x0403 within 1.0u during flight is detected and suppressed.
        assert!(mirror.is_duplicate_forced_move(1, Position { x: 8.45, y: 0.0 }, 13));
        assert!(!mirror.is_duplicate_forced_move(1, Position { x: 2.0, y: 0.0 }, 13));

        // Short 2-tick dash still enforces the 4-tick (0.20s) dedup floor against double 0x0403.
        mirror.mark_forced_move(
            1,
            Position { x: 0.0, y: 0.0 },
            Position { x: 1.0, y: 0.0 },
            16.0,
            0.0,
            30,
        );
        assert!(mirror.is_duplicate_forced_move(1, Position { x: 1.34, y: 0.0 }, 32));
        assert!(mirror.is_duplicate_forced_move(1, Position { x: 1.34, y: 0.0 }, 33));
        assert!(!mirror.is_duplicate_forced_move(1, Position { x: 1.34, y: 0.0 }, 34));

        // Restore the 10-tick flight window for the protective 0x042E check below.
        mirror.mark_forced_move(1, origin, dest, 16.0, 0.0, 10);

        // Protective 0x042E is suppressed throughout the entire flight window.
        let mut out = Vec::new();
        assert!(!mirror.protective_position_sync(1, Position { x: 4.0, y: 0.0 }, 14, &mut out));
        assert!(out.is_empty());

        // After flight completes (tick 20), protective 0x042E works normally again.
        assert!(mirror.protective_position_sync(1, Position { x: 6.0, y: 0.0 }, 20, &mut out));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].known_opcode(), Some(Opcode::MoveToCorrection));
    }
}
