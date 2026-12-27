//! Stationary child actors with a death animation. ARAL 04 #11561..12128
//! and ARAL 08 use the same HP sentinel, reveal and corpse lifetime.
use super::{AbilityWireState, Message, Position, TICK_HZ, World, packets};
use halcyon_protocol::{
    ActorDeadBody, ActorResource, BuffDefinition, MASK_FULL, MASK_HIDDEN, MASK_NORMAL,
    ResourceChange, VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_NORMAL,
};

pub(super) const REVEAL_SECONDS: f32 = 2.2;

// Vox #17796 and Magnus #4610. The first pair includes vertical
// displacement in the length. The second is the flat gameplay heading.
pub(super) fn projectile_facing(
    state: &AbilityWireState,
    source: u32,
    start: [f32; 3],
    direction: [f32; 2],
) -> [f32; 2] {
    let Some([x, y, z]) = state.primary_aim.get(&source).copied() else {
        return direction;
    };
    let distance = (x - start[0]).hypot(y - start[1]).hypot(z - start[2]);
    if distance < 1e-5 {
        return direction;
    }
    let facing = (x - start[0]) / distance;
    [
        facing,
        (1. - facing * facing).max(0.).sqrt().copysign(direction[1]),
    ]
}
pub(super) const CORPSE_TICKS: u64 = 38 * TICK_HZ / 10;

use halcyon_data::CombatChildTemplate as Child;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Live,
    Supernova,
    Dead,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Timed {
    pub(super) definition: BuffDefinition,
    instance: u32,
    source: u32,
    until: u64,
}

impl Timed {
    pub(super) fn new(
        state: &mut AbilityWireState,
        definition: BuffDefinition,
        source: u32,
        until: u64,
    ) -> Self {
        Self {
            definition,
            instance: state.alloc_buff(),
            source,
            until,
        }
    }

    pub(super) fn active(&self, tick: u64) -> bool {
        tick < self.until
    }

    pub(super) fn message(&self, actor: u32, tick: u64) -> Option<Message> {
        self.active(tick).then(|| {
            packets::grant_effect(
                actor,
                self.source,
                self.instance,
                self.definition,
                (self.until - tick) as f32 / TICK_HZ as f32,
                None,
            )
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Visibility {
    state: u8,
    masks: [u8; 8],
    aux: [u8; 8],
    rows: u8,
}

pub(super) fn masks(
    world: &World,
    child: Child,
    team: u8,
    point: Position,
    born: bool,
    timed: &[Timed],
    wait: bool,
) -> Visibility {
    if wait {
        // ARAL 06 #17816..17820 reset only the first five rows. The
        // owner's row changes to full on the next update (#17826).
        const WAIT_VISIBILITY_ROWS: u8 = 5;
        let mut masks = visibility(world, team, point, false);
        if born {
            masks[usize::from(team + 1)] = MASK_HIDDEN;
        }
        let enemy = &mut masks[usize::from(2 - team)];
        if *enemy != MASK_HIDDEN {
            *enemy |= halcyon_protocol::VISIBILITY_BIT_STEALTH;
        }
        return Visibility {
            state: VISIBILITY_BIT_NORMAL,
            masks,
            aux: [MASK_HIDDEN; 8],
            rows: WAIT_VISIBILITY_ROWS,
        };
    }
    let state = if !born && child == Child::LyraBulwark && world.in_brush(point) {
        VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_BRUSH
    } else {
        VISIBILITY_BIT_NORMAL
    };
    let masks = match child {
        Child::VaryaStrikeA
        | Child::VaryaStrikeB
        | Child::VaryaStrikeC
        | Child::VaryaStrikeTalent
            if born =>
        {
            [MASK_HIDDEN; 8]
        }
        Child::LyraBulwark => {
            // #6576..6583 are identical for all viewers. #6627 promotes
            // only the caster's team, before #7074 changes brush state.
            let mut rows = [halcyon_protocol::MASK_BRUSH; 8];
            if !born {
                rows[usize::from(team + 1)] = MASK_FULL;
            }
            rows
        }
        Child::ArdanArena => [halcyon_protocol::MASK_BRUSH; 8],
        _ => visibility(
            world,
            team,
            point,
            child == Child::LyraSigil
                || timed
                    .iter()
                    .any(|p| p.definition == BuffDefinition::Revealed && p.until > world.tick),
        ),
    };
    Visibility {
        state,
        masks,
        aux: [MASK_HIDDEN; 8],
        rows: masks.len() as u8,
    }
}
const END_HEALTH: f32 = -10_000.;

pub(super) fn visibility(world: &World, team: u8, point: Position, revealed: bool) -> [u8; 8] {
    let enemy = 1 - team;
    let mut masks = [if revealed {
        VISIBILITY_BIT_BRUSH
    } else {
        MASK_HIDDEN
    }; 8];
    masks[usize::from(team + 1)] = MASK_FULL;
    if world.sees_position(enemy, point) {
        masks[usize::from(enemy + 1)] |= MASK_NORMAL;
    }
    masks
}

pub(super) fn show(actor: u32, masks: [u8; 8], previous: Option<[u8; 8]>, out: &mut Vec<Message>) {
    let visibility = |masks| Visibility::new(VISIBILITY_BIT_NORMAL, masks);
    visibility(masks).show(actor, previous.map(visibility), out);
}
impl Visibility {
    pub(super) fn new(state: u8, masks: [u8; 8]) -> Self {
        Self {
            state,
            masks,
            aux: [MASK_HIDDEN; 8],
            rows: masks.len() as u8,
        }
    }

    pub(super) fn with_aux(mut self, aux: [u8; 8]) -> Self {
        self.aux = aux;
        self
    }

    pub(super) fn show(self, actor: u32, previous: Option<Self>, out: &mut Vec<Message>) {
        for (i, (&mask, &aux)) in self.masks[..usize::from(self.rows)]
            .iter()
            .zip(&self.aux[..usize::from(self.rows)])
            .enumerate()
        {
            if previous
                .is_some_and(|p| p.state == self.state && p.masks[i] == mask && p.aux[i] == aux)
            {
                continue;
            }
            out.push(Message::actor_visibility(
                actor,
                i as u8,
                self.state,
                [mask, aux],
            ));
        }
    }
}

pub(super) fn depleted(actor: u32) -> Message {
    ResourceChange {
        actor,
        value: END_HEALTH,
        index: ActorResource::Hp.raw(),
        set_mode: 1,
        flags: [1, 0],
    }
    .message()
}

pub(super) fn death(actor: u32, state: &mut AbilityWireState, out: &mut Vec<Message>) {
    end(actor, state, out, Stage::Live);
}

pub(super) fn end(actor: u32, state: &mut AbilityWireState, out: &mut Vec<Message>, stage: Stage) {
    out.push(depleted(actor));
    out.push(Message::actor_death(actor, u32::MAX));
    // #5928, #5957, #5960 and #5961. A triggered supernova depletes
    // HP twice but has just one death event and one reveal.
    if stage == Stage::Supernova {
        out.push(depleted(actor));
    }
    out.push(packets::grant_effect(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::Revealed,
        REVEAL_SECONDS,
        None,
    ));
}

pub(super) fn remove(actor: u32, out: &mut Vec<Message>) {
    out.push(ActorDeadBody { actor }.encode_padded());
    out.push(packets::destroy_entity(actor));
}

use super::{
    AbilityTickFrames, PendingProjectileFire, PendingProjectilePayload, ProjectileScope, Seat,
    View, emit_projected_projectile, seconds_to_ticks,
};
use halcyon_data::ability_profiles::{DEFAULT_MUZZLE_LOCATOR_HASH, FIELD_LAUNCH_DELAY_SECONDS};
use halcyon_sim::ProjectileDefinition;

#[derive(Debug, Clone, Copy)]
pub(super) struct Launch {
    tick: u64,
    source: u32,
    definition: ProjectileDefinition,
    coordinates: [f32; 3],
}

impl Launch {
    pub(super) fn new(
        tick: u64,
        source: u32,
        definition: ProjectileDefinition,
        coordinates: [f32; 3],
    ) -> Self {
        Self {
            tick: tick + seconds_to_ticks(FIELD_LAUNCH_DELAY_SECONDS),
            source,
            definition,
            coordinates,
        }
    }
}

// These 22 point shots share the position from 0416, including the tiny
// non-zero Y values. They end on the client without an explicit 0410.
pub(super) fn launch(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    seats: &[Seat],
    scope: ProjectileScope,
    frames: &mut AbilityTickFrames,
) {
    if state.field_launches.is_empty() {
        return;
    }
    state.field_launches.retain(|shot| {
        if shot.tick > world.tick {
            return true;
        }
        let [x, height, y] = shot.coordinates;
        let fire = PendingProjectileFire {
            source: shot.source,
            proj_id: state.projectile_ids.allocate(),
            profile_word: DEFAULT_MUZZLE_LOCATOR_HASH,
            baron_tube_instance: None,
            operand: shot.definition as u16,
            payload: PendingProjectilePayload::Point {
                destination: Position { x, y },
                height,
                param: 0.,
            },
        };
        emit_projected_projectile(frames, views, seats, world, scope, fire);
        false
    });
}

// ARAL 00 #5282..5284 and 01 #3920..3922. A moving caster stops
// between the debit and play, without a second stop from replication.
pub(in crate::abilities) fn stop_for_cast(
    room: &mut crate::Room,
    index: usize,
    out: &mut Vec<Message>,
) -> Position {
    let world = &room.world;
    let origin = world.entities.position(index);
    if world
        .entities
        .movement_step(index, world.tick.saturating_sub(1))
        .is_some()
    {
        stop_walk(room, index, out);
    }
    origin
}

pub(in crate::abilities) fn stop_walk(
    room: &mut crate::Room,
    index: usize,
    out: &mut Vec<Message>,
) {
    let world = &room.world;
    let source = world.entities[index].id;
    let origin = world.entities.position(index);
    for view in &mut room.scene_views {
        if view.knows(source) {
            view.movement.remove(source);
            view.mirror
                .try_emit_tracked_stop(source, origin, world.tick);
        }
    }
    out.push(crate::replication::slots::point_move::stop(
        world, source, origin,
    ));
}

pub(in crate::abilities) fn reveal_cast(
    source: u32,
    position: Position,
    state: &mut AbilityWireState,
    out: &mut Vec<Message>,
) {
    let actor = super::wire_id(source);
    out.push(Message::position(actor, position.x, position.y));
    reveal(source, state, out);
}

/// 02/04 Achilles Shot: a pair of distinct self markers lasts 2.2 s.
pub(in crate::abilities) fn global_sight(
    source: u32,
    state: &mut AbilityWireState,
    out: &mut Vec<Message>,
) {
    reveal(source, state, out);
    let actor = u32::from(super::wire_id(source));
    out.push(packets::grant_effect(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::GloballyVisible,
        REVEAL_SECONDS,
        None,
    ));
}

pub(in crate::abilities) fn reveal(
    source: u32,
    state: &mut AbilityWireState,
    out: &mut Vec<Message>,
) {
    let actor = super::wire_id(source);
    out.push(packets::grant_effect(
        actor.into(),
        actor.into(),
        state.alloc_buff(),
        BuffDefinition::Revealed,
        REVEAL_SECONDS,
        None,
    ));
}

// KindredBuffs row Buff_SAW_SuppressingFire_SoundFx. This is a one-shot
// presentation effect, independent of channel pulses and the Strafe stance.
#[repr(u16)]
enum CastSound {
    SawSuppressingFire = 448,
}

pub(in crate::abilities) fn suppressing_fire_sound(
    source: u32,
    state: &mut AbilityWireState,
) -> Message {
    let actor = u32::from(super::wire_id(source));
    packets::apply_buff_raw(
        actor,
        actor,
        state.alloc_buff(),
        CastSound::SawSuppressingFire as u16,
        3.,
    )
    .expect("native Suppressing Fire sound")
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Contact {
    pub(super) source: u32,
    pub(super) target: u32,
    pub(super) mobile_wall: Option<(u8, u32)>,
    timed: Timed,
    stacks: u32,
    // The first extended word is a supernova angle or a Pulse slow fraction.
    extra_value: Option<f32>,
    applied_at: u64,
    duration: f32,
    movement_instance: Option<u32>,
}

impl Contact {
    /// Native field grants with f2c=1 keep their original timers on a dead hero.
    pub(super) fn survives_death(&self) -> bool {
        self.timed.definition.native_flags().survives_death()
    }

    pub(super) fn movement_key(&self, tick: u64) -> Option<(u32, u32)> {
        (self.timed.until > tick).then_some((self.target, self.movement_instance?))
    }

    pub(super) fn message(&self, tick: u64) -> Option<Message> {
        use halcyon_protocol::{BuffApplication, BuffExtras, BuffPrefix};
        let target = super::wire_id(self.target).into();
        let remaining =
            self.duration - tick.saturating_sub(self.applied_at) as f32 / TICK_HZ as f32;
        (tick < self.timed.until && remaining > 0.).then(|| {
            BuffApplication {
                prefix: BuffPrefix {
                    target,
                    source: self.timed.source,
                    instance: self.timed.instance,
                    definition: self.timed.definition.as_raw(),
                    // #33528 lasts 2.963 s. Preserve sub-frame interpolation.
                    duration_bits: BuffPrefix::truncated_duration_bits(remaining),
                },
                extras: (self.stacks > 1 || self.extra_value.is_some()).then(|| BuffExtras {
                    stacks: u16::try_from(self.stacks).expect("hero count"),
                    words: [self.extra_value.unwrap_or_default().to_bits(), 0, 0, 0],
                }),
                suffix: if matches!(
                    self.timed.definition,
                    BuffDefinition::KarasGustSlow | BuffDefinition::GwenSlow
                ) {
                    &[0; 6]
                } else {
                    &[]
                },
            }
            .to_message()
            .expect("ground contact")
        })
    }

    fn delivery(&self) -> super::TargetedDelivery {
        super::TargetedDelivery::VisibleTo {
            source: self.source,
            target: Some(self.target),
        }
    }
}

pub(super) fn remove_movement(
    state: &mut AbilityWireState,
    target: u32,
    instance: u32,
    timed_out: bool,
    frames: &mut super::AbilityTickFrames,
) {
    state.field_contacts.retain(|c| {
        if c.target != target || c.movement_instance != Some(instance) {
            return true;
        }
        if !timed_out
            && let Some(end) =
                packets::end_buff(super::wire_id(target).into(), c.timed.instance, false)
        {
            frames.impact_and_cleanup.push((c.delivery(), vec![end]));
        }
        false
    });
}

// These effects expire on the client. In particular every 100 ms contact
// with ruptured ground has its own instance even while the last is active.
pub(super) fn wall_contact(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    stun: f32,
    immunity: f32,
) -> Vec<Message> {
    let mut out = Vec::with_capacity(2);
    // #43703 and #43704 are separate timers, even though the stun
    // itself has already produced 22 and the disabled controls.
    for (definition, duration) in [
        (BuffDefinition::ArdanArenaStunned, stun),
        (BuffDefinition::ArdanArenaImmunity, immunity),
    ] {
        let timed = Timed::new(
            state,
            definition,
            super::wire_id(source).into(),
            tick + seconds_to_ticks(duration),
        );
        let contact = Contact {
            source,
            target,
            mobile_wall: None,
            timed,
            stacks: 1,
            extra_value: None,
            applied_at: tick,
            duration,
            movement_instance: None,
        };
        if let Some(message) = contact.message(tick) {
            out.push(message);
            state.field_contacts.push(contact);
        }
    }
    out
}

fn frost_contacts(event: &super::HeroAbilityEvent, tick: u64) -> impl Iterator<Item = Contact> {
    let super::HeroAbilityEvent::ReimFrost {
        source,
        target,
        instance,
        duration,
        slow,
    } = *event
    else {
        unreachable!("Frostguard contact")
    };
    let contact = move |definition, instance, duration, movement_instance| Contact {
        source,
        target,
        mobile_wall: None,
        timed: Timed {
            definition,
            instance,
            source: super::wire_id(source).into(),
            until: tick + super::seconds_to_ticks(duration),
        },
        stacks: 1,
        extra_value: None,
        applied_at: tick,
        duration,
        movement_instance,
    };
    std::iter::once(contact(
        BuffDefinition::ReimFrostDoT,
        instance,
        duration,
        None,
    ))
    .chain(slow.map(|(movement, seconds)| {
        contact(
            BuffDefinition::ReimFrostSlow,
            instance + 1,
            seconds,
            Some(movement),
        )
    }))
}

// Written inline with the basic attack to precede any pending pulse.
pub(crate) fn append_reim_frost(
    out: &mut Vec<Message>,
    event: &super::HeroAbilityEvent,
    tick: u64,
) {
    out.extend(frost_contacts(event, tick).filter_map(|contact| contact.message(tick)));
}

pub(super) enum Slow {
    Buckshot,
    Gust,
    Soundwave { fraction: f32 },
}

/// 08 #20418..21 and #20763..65 each have a new 810. Only the latest
/// instance is restored on reconnect or cancelled by Waterwall.
pub(super) fn buckshot(
    state: &mut AbilityWireState,
    tick: u64,
    buff: halcyon_sim::ActiveSimBuff,
    at: &mut super::contacts::At<'_, '_>,
) {
    let grant = Slow::Buckshot.contact(
        state,
        tick,
        buff.source,
        buff.target,
        buff.instance,
        buff.remaining_seconds,
    );
    let mut batch = Vec::new();
    state.field_contacts.retain(|c| {
        if c.target != buff.target || c.timed.definition != grant.timed.definition {
            return true;
        }
        if c.source != buff.source && c.timed.until > tick {
            batch.extend(packets::end_buff(
                super::wire_id(buff.target).into(),
                c.timed.instance,
                false,
            ));
        }
        false
    });
    state.field_contacts.push(grant);
    batch.extend(grant.message(tick));
    at.status(buff.source, buff.target, batch);
}

pub(super) fn record_slow(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    movement_instance: u32,
    duration: f32,
    effect: Slow,
) -> Contact {
    let contact = effect.contact(state, tick, source, target, movement_instance, duration);
    let key = (source, target, contact.timed.definition);
    state
        .field_contacts
        .retain(|c| (c.source, c.target, c.timed.definition) != key);
    state.field_contacts.push(contact);
    contact
}

impl Slow {
    fn contact(
        self,
        state: &mut AbilityWireState,
        tick: u64,
        source: u32,
        target: u32,
        movement_instance: u32,
        duration: f32,
    ) -> Contact {
        let (definition, extra_value) = match self {
            Self::Gust => (BuffDefinition::KarasGustSlow, None),
            Self::Buckshot => (BuffDefinition::GwenSlow, None),
            Self::Soundwave { fraction } => (BuffDefinition::VoxSoundwaveSlow, Some(fraction)),
        };
        Contact {
            source,
            target,
            mobile_wall: None,
            timed: Timed::new(
                state,
                definition,
                super::wire_id(source).into(),
                tick + super::seconds_to_ticks(duration),
            ),
            stacks: 1,
            extra_value,
            applied_at: tick,
            duration,
            movement_instance: Some(movement_instance),
        }
    }
}

/// #6536..65. A mobile anchor is declared in the damage pass, before
/// its first short wall pulse. The ordinary stationary child is still
/// declared by the later scene sync and keeps its short grants there.
pub(super) fn planned_bulwark(state: &AbilityWireState, ability: &super::HeroAbilityEvent) -> bool {
    use super::HeroAbilityEvent as Ability;
    match ability {
        Ability::BulwarkHit { .. } => true,
        Ability::BulwarkSlow { duration, .. } if *duration > super::bulwark::CONTACT_SECONDS => {
            true
        }
        Ability::BulwarkSlow { source, .. } | Ability::BulwarkPortalLock { source, .. } => {
            super::bulwark::active(state, *source).is_some()
        }
        _ => false,
    }
}

pub(super) fn contact(
    world: &World,
    state: &mut AbilityWireState,
    e: &super::HeroAbilityEvent,
) -> Option<Contact> {
    use super::{AbilitySlot, HeroAbilityEvent as Ability};
    use BuffDefinition as Def;
    let (source, target, definition, duration, stacks, movement_instance) = match *e {
        // ARAL 01 #43337..63: all five impacts precede the five
        // roots. Attach each marker to the corresponding movement
        // status so rejoin and cleanse refer to the live instance.
        Ability::ChillWindsRoot {
            source,
            target,
            duration,
            movement_instance,
            ..
        } => (
            source,
            target,
            Def::ReimImmobilize,
            duration,
            1,
            Some(movement_instance),
        ),
        Ability::ReimFrost { source, target, .. } => {
            // A refreshed mark has a new instance but just one ongoing
            // damage clock. Reconnect restores only the latest pair.
            state.field_contacts.retain(|contact| {
                !(contact.source == source
                    && contact.target == target
                    && matches!(
                        contact.timed.definition,
                        Def::ReimFrostDoT | Def::ReimFrostSlow
                    ))
            });
            state.field_contacts.extend(frost_contacts(e, world.tick));
            return None;
        }
        Ability::CelesteImpact {
            source,
            target,
            slot,
            ..
        } => {
            let def = match slot {
                AbilitySlot::A => Def::CelesteStarHit,
                AbilitySlot::B => Def::CelesteCoreHit,
                AbilitySlot::C => return None,
            };
            (source, target, def, 1., 1, None)
        }
        Ability::SkaarfPoolContact {
            source,
            target,
            movement_instance,
            burning,
            duration,
        } => (
            source,
            target,
            if burning {
                Def::SkaarfBurningGoopSlow
            } else {
                Def::SkaarfGoopPoolSlow
            },
            duration,
            1,
            movement_instance,
        ),
        Ability::LorelaiSplashdownContact {
            source,
            target,
            slow_instance,
            duration,
        } => (
            source,
            target,
            if slow_instance.is_some() {
                Def::LorelaiSplashdownSlow
            } else {
                Def::LorelaiSplashdownSpeedBoost
            },
            duration,
            1,
            slow_instance,
        ),
        Ability::RonaFortified {
            source,
            heroes,
            duration,
        } => (
            source,
            source,
            Def::RonaRupturedGroundFortifiedHealth,
            duration,
            heroes,
            None,
        ),
        Ability::BulwarkSlow {
            source,
            target,
            duration,
            movement_instance,
        } => (
            source,
            target,
            Def::LyraBulwarkSlow,
            duration,
            1,
            Some(movement_instance),
        ),
        Ability::BulwarkHit {
            source,
            target,
            immunity,
        } => (source, target, Def::LyraBulwarkImmunity, immunity, 1, None),
        Ability::BulwarkPortalLock {
            source,
            target,
            duration,
        } => (
            source,
            target,
            Def::LyraPortalRecentlyUsed,
            duration,
            1,
            None,
        ),
        Ability::RonaGroundSlow {
            source,
            target,
            duration,
            movement_instance,
        } => (
            source,
            target,
            Def::RonaStandingOnRupturedGround,
            duration,
            1,
            Some(movement_instance),
        ),
        Ability::ReimValkyrieSlow {
            source,
            target,
            duration,
            movement_instance,
        } => (
            source,
            target,
            Def::ReimCSlow,
            duration,
            1,
            Some(movement_instance),
        ),
        _ => return None,
    };
    let timed = Timed {
        definition,
        instance: match *e {
            Ability::ChillWindsRoot { instance, .. } => instance + u32::from(super::wire_id(0)),
            _ => state.alloc_buff(),
        },
        source: super::wire_id(source).into(),
        until: world.tick + super::seconds_to_ticks(duration),
    };
    Some(Contact {
        source,
        target,
        mobile_wall: match definition {
            Def::LyraBulwarkSlow | Def::LyraBulwarkImmunity | Def::LyraPortalRecentlyUsed => {
                super::bulwark::active(state, source).map(|wall| (wall.slot, wall.actor_id))
            }
            _ => None,
        },
        timed,
        stacks,
        extra_value: match *e {
            Ability::CelesteImpact { nova_angle, .. } => nova_angle,
            _ => None,
        },
        applied_at: world.tick,
        duration,
        movement_instance,
    })
}

pub(super) fn contacts(
    world: &World,
    state: &mut AbilityWireState,
    events: &[super::Event],
    scope: super::ProjectileScope,
    frames: &mut super::AbilityTickFrames,
) {
    use super::Event;
    use BuffDefinition as Def;
    state.field_contacts.retain(|c| {
        c.timed.until > world.tick
            && world.entities.gameplay_index(c.target).is_some_and(|i| {
                world.entities.hp(i) > 0.
                    || (c.survives_death() && world.entities[i].kind == halcyon_sim::Kind::Hero)
            })
    });
    for event in events {
        let Event::HeroAbility(e) = event else {
            continue;
        };
        if scope == super::ProjectileScope::Aral && planned_bulwark(state, e) {
            continue;
        }
        let Some(contact) = contact(world, state, e) else {
            continue;
        };
        if let Some(message) = contact.message(world.tick) {
            let mut batch = vec![message];
            // In all 14 ARAL 01 contacts the next record pins this
            // victim's position, including the seven lane minions.
            if contact.timed.definition == Def::ReimImmobilize
                && let Some(i) = world.entities.gameplay_index(contact.target)
            {
                let position = world.entities.position(i);
                batch.push(Message::position(
                    super::wire_id(contact.target),
                    position.x,
                    position.y,
                ));
            }
            frames.impact_and_cleanup.push((contact.delivery(), batch));
            state.field_contacts.push(contact);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_contact_survives_death_matches_native_table() {
        use BuffDefinition as Def;
        const ALL_FIELD_CONTACT_DEFS: [Def; 20] = [
            Def::ArdanArenaStunned,
            Def::ArdanArenaImmunity,
            Def::ReimFrostDoT,
            Def::ReimFrostSlow,
            Def::KarasGustSlow,
            Def::GwenSlow,
            Def::VoxSoundwaveSlow,
            Def::ReimImmobilize,
            Def::CelesteStarHit,
            Def::CelesteCoreHit,
            Def::SkaarfBurningGoopSlow,
            Def::SkaarfGoopPoolSlow,
            Def::LorelaiSplashdownSlow,
            Def::LorelaiSplashdownSpeedBoost,
            Def::RonaRupturedGroundFortifiedHealth,
            Def::LyraBulwarkSlow,
            Def::LyraBulwarkImmunity,
            Def::LyraPortalRecentlyUsed,
            Def::RonaStandingOnRupturedGround,
            Def::ReimCSlow,
        ];
        let surviving: Vec<Def> = ALL_FIELD_CONTACT_DEFS
            .into_iter()
            .filter(|&definition| {
                let contact = Contact {
                    source: 1,
                    target: 2,
                    mobile_wall: None,
                    timed: Timed {
                        definition,
                        instance: 1,
                        source: 1500,
                        until: 100,
                    },
                    stacks: 1,
                    extra_value: None,
                    applied_at: 0,
                    duration: 1.0,
                    movement_instance: None,
                };
                contact.survives_death()
            })
            .collect();
        assert_eq!(surviving, vec![Def::ReimFrostDoT, Def::LyraBulwarkImmunity]);
    }
}
