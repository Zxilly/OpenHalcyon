//! c65272bb: each of the 38 damaging impacts on Idris (1522), including
//! both hits at 35.020 s and the lethal hit at 99.385 s, immediately owns
//! one 826. Checkpoints retain the first instance until the window lapses.

use super::{
    AbilityWireState, BuffDefinition, CombatEvent, EntityTemplate, Event, IdrisPathWireState, Kind,
    Message, TICK_HZ, World, packets, wire_id,
};
use crate::modes::scene::spawn_stage::periodic_instance;
use halcyon_data::IdrisBasicAttack;
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffExtras, BuffPrefix, Fields, ImpactBody, Opcode,
    PlayPointAbilityBody,
};
use halcyon_sim::NativeItemStat;

// ARAL 01 (ff8a37e1). All nine Shroudstep dashes carry these two
// independent timers. The observed 0.6 s field is 0x38cc.
const DONT_CATCH_SECONDS: f32 = 0.599_609_4;
const STAMINA_PAUSE_SECONDS: f32 = 2.2;
const EMPOWERED_SECONDS: f32 = 4.;
const SHROUDSTEP_COOLDOWN: u32 = halcyon_data::fnv1a_32_const("Ability__Idris__A");

/// The two path flags describe inventory or talent state. A temporary
/// effect or another actor's buff must never restore a path on seek.
pub(crate) fn permanent_paths(prefix: BuffPrefix) -> Option<(bool, bool)> {
    if prefix.target != prefix.source
        || prefix.duration_bits != BuffApplication::INFINITE_DURATION_BITS
    {
        return None;
    }
    match BuffDefinition::from_raw(prefix.definition)? {
        BuffDefinition::IdrisPerkWeaponPath => Some((true, false)),
        BuffDefinition::IdrisPerkCrystalPath => Some((false, true)),
        BuffDefinition::IdrisPerkHybridPath => Some((true, true)),
        _ => None,
    }
}

pub(crate) fn restore_path(batch: &mut Vec<Message>, actor: u32, weapon: bool, crystal: bool) {
    if crystal {
        batch.push(super::attack_range_change(
            actor,
            halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS,
        ));
    }
    if weapon {
        batch.push(super::packets::override_ability(actor, 0, 2, 0));
    }
}

/// A public component transaction subtracts the existing range bonus before
/// restoring it. Only a complete crystal-path receipt proves that pre-state.
pub(crate) fn replaces_crystal_path(
    actor: u32,
    instance: u32,
    before: &[Message],
    after: &[Message],
) -> bool {
    let bonus = halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS;
    matches!(before.first().and_then(|m| m.fields().ok()),
        Some(Fields::ShopRequest { actor: buyer, .. }) if buyer == actor)
        && after.first() == Some(&super::attack_range_change(actor, -bonus))
        && after.windows(2).any(|pair| {
            matches!(pair[0].fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.target == actor && b.prefix.instance == instance
                    && permanent_paths(b.prefix) == Some((false, true)))
                && pair[1] == super::attack_range_change(actor, bonus)
        })
}

/// ff8a37e1 #13815..16, the prerequisite for #29593..99.
pub(crate) fn crystal_path_snapshot(actor: u32, wire: u32) -> Option<Vec<Message>> {
    let mut out = Vec::with_capacity(2);
    out.push(packets::apply_buff(
        actor,
        actor,
        wire,
        BuffDefinition::IdrisPerkCrystalPath,
        -1.,
    )?);
    restore_path(&mut out, actor, false, true);
    Some(out)
}

impl IdrisPathWireState {
    pub(super) fn new(
        (wp_unlocked, cp_unlocked): (bool, bool),
        allocate: impl FnOnce(BuffDefinition) -> u32,
    ) -> Self {
        let definition = match (wp_unlocked, cp_unlocked) {
            (true, true) => Some(BuffDefinition::IdrisPerkHybridPath),
            (true, false) => Some(BuffDefinition::IdrisPerkWeaponPath),
            (false, true) => Some(BuffDefinition::IdrisPerkCrystalPath),
            (false, false) => None,
        };
        Self {
            wp_unlocked,
            cp_unlocked,
            path_buff: definition.map(|def| (def, allocate(def))),
        }
    }

    pub(super) fn transition(self, next: Self, actor: u32, out: &mut Vec<Message>) {
        if let Some((_, instance)) = self.path_buff {
            out.extend(packets::end_buff(actor, instance, false));
        }
        if self.cp_unlocked && !next.cp_unlocked {
            out.push(super::attack_range_change(
                actor,
                -halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS,
            ));
        }
        if let Some((def, instance)) = next.path_buff {
            out.extend(packets::apply_buff(actor, actor, instance, def, -1.));
        }
        restore_path(
            out,
            actor,
            next.wp_unlocked && !self.wp_unlocked,
            next.cp_unlocked && !self.cp_unlocked,
        );
        if self.wp_unlocked && !next.wp_unlocked {
            out.push(packets::clear_override(actor, 0));
        }
    }
}

/// ff8a37e1 #29589..29601. The tick sees the same path before and after
/// the purchase. Undo the just-emitted grant, then walk component debits
/// backwards to locate the exact debit that took Idris below threshold.
pub(crate) fn crystal_upgrade(out: &mut Vec<Message>, world: &World, id: u32, granted: f32) {
    let settled = world.idris_unlocked_paths(id);
    if !settled.1 {
        return;
    }
    let mut delta = -granted;
    let between = world.idris_paths_with_crystal_delta(id, delta);
    if between.1 {
        return;
    }
    let actor = u32::from(wire_id(id));
    let mut consumed = false;
    for (i, row) in out.iter().enumerate().rev().skip(1) {
        if row.is(Opcode::ModifyActorResource) {
            break;
        }
        consumed |= row.is(Opcode::ConsumeItem);
        if consumed
            && let Some(change) = AttributeChange::read(row)
            && change.actor == actor
            && change.index == NativeItemStat::CrystalPower.wire_index()
            && change.value < 0.
        {
            delta -= change.value;
            if world.idris_paths_with_crystal_delta(id, delta) == settled {
                // Use the same internal keys as the persistent path. The
                // wire allocator retires the old grant and assigns a new
                // handle to the reapplication for every receiving seat.
                let path = |flags| IdrisPathWireState::new(flags, |def| periodic_instance(def, id));
                let mut removal = Vec::new();
                path(settled).transition(path(between), actor, &mut removal);
                out.splice(i + 1..i + 1, removal);
                path(between).transition(path(settled), actor, out);
                return;
            }
        }
    }
}

impl AbilityWireState {
    pub(super) fn sync_idris_paths(
        &mut self,
        out: &mut Vec<Message>,
        id: u32,
        paths: (bool, bool),
        aral: bool,
    ) {
        let prev = self.idris_paths.get(&id).copied().unwrap_or_default();
        if (prev.wp_unlocked, prev.cp_unlocked) == paths {
            return;
        }
        let next = IdrisPathWireState::new(paths, |def| {
            // Only paths with a crystal bonus can be interrupted and
            // restored inside crystal_upgrade. Keep the original allocation
            // order for weapon-only paths and their blink overrides.
            if aral && paths.1 {
                periodic_instance(def, id)
            } else {
                self.alloc_buff()
            }
        });
        prev.transition(next, u32::from(wire_id(id)), out);
        if next.path_buff.is_some() {
            self.idris_paths.insert(id, next);
        } else {
            self.idris_paths.remove(&id);
        }
    }

    /// Select once before projecting the attack to observers and either team.
    /// ARAL 01 has 54 same-hand and 46 opposite-hand consecutive ranged
    /// pairs. Neither a strict toggle nor restarting after a cancel fits.
    pub(crate) fn select_idris_swing(&mut self, actor: u32, tick: u64, ranged: bool) -> bool {
        let alternate =
            crate::modes::fun_modes::splitmix64((u64::from(actor) << 32) ^ tick) & 1 != 0;
        let empowered = self
            .sim_buffs
            .range((actor, 0)..=(actor, u32::MAX))
            .any(|(_, b)| {
                b.source_wire == b.target_wire
                    && !b.timer.elapsed(tick)
                    && matches!(
                        b.definition,
                        BuffDefinition::IdrisAEmpoweredAttackAvailable
                            | BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                    )
            });
        self.idris_swings.insert(
            actor,
            IdrisBasicAttack::select(ranged, empowered, alternate),
        );
        alternate
    }

    /// A cancelled windup still refers to its original play when a buff
    /// expires or the path changes between the play and the cancellation.
    pub(crate) fn swing_selector(&self, actor: u32) -> Option<u8> {
        self.idris_swings
            .get(&actor)
            .map(|s| *s as u8)
            .or_else(|| self.active_aa_override_selector(actor))
    }

    pub(crate) fn idris_empowered_projectile(&self, actor: u32) -> bool {
        self.idris_swings.get(&actor) == Some(&IdrisBasicAttack::EmpoweredRanged)
    }
}

/// 828 alone, or both 828 and 829 on the Crystal Path.
pub(super) const fn is_attack_window(definition: BuffDefinition) -> bool {
    matches!(
        definition,
        BuffDefinition::IdrisAEmpoweredAttackAvailable
            | BuffDefinition::IdrisRangedEmpoweredAttackAvailable
    )
}

pub(super) struct Shroudstep {
    started: u64,
    dont_catch: u32,
    stamina: u32,
    melee: Option<u32>,
    launch: Option<(halcyon_sim::Position, Message)>,
}

impl Shroudstep {
    // The simulation commits the destination immediately. On the launch
    // tick a joining seat still needs the departure and the same 0403 as
    // a live seat. A replacement or interruption invalidates that route.
    pub(super) fn observe_motion(&mut self, world: &World, event: &Event) {
        if self.started != world.tick {
            return;
        }
        self.launch = None;
        if let Event::Combat(CombatEvent::ForcedMove {
            actor,
            source,
            kind: kind @ halcyon_sim::ForcedMoveKind::Dash,
            origin,
            destination,
            speed,
            height,
            duration_seconds,
            ..
        }) = *event
            && actor == source
        {
            let mut packets = Vec::new();
            crate::replication::mirror::encode_forced_move(
                world,
                actor,
                kind,
                origin,
                destination,
                speed,
                height,
                duration_seconds,
                &mut packets,
            );
            self.launch = packets.pop().map(|dash| (origin, dash));
        }
    }

    pub(super) fn resume_launch(&self, world: &World, actor: u32, out: &mut Vec<Message>) {
        if self.started == world.tick
            && let Some((origin, dash)) = &self.launch
            && world
                .entities
                .gameplay_index(actor)
                .is_some_and(|i| world.entities.hp(i) > 0.)
        {
            out.push(Message::position(wire_id(actor), origin.x, origin.y));
            out.push(dash.clone());
        }
    }

    fn markers(&self) -> [(u32, BuffDefinition, f32); 2] {
        [
            (
                self.dont_catch,
                BuffDefinition::IdrisDontCatch,
                DONT_CATCH_SECONDS,
            ),
            (
                self.stamina,
                BuffDefinition::IdrisStaminaPaused,
                STAMINA_PAUSE_SECONDS,
            ),
        ]
    }

    pub(super) fn snapshot(&self, actor: u32, tick: u64, out: &mut Vec<Message>) {
        self.snapshot_missing(actor, tick, |_| true, out);
    }

    pub(super) fn snapshot_missing(
        &self,
        actor: u32,
        tick: u64,
        missing: impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        let wire = u32::from(wire_id(actor));
        let mut restore = |instance, definition, duration| {
            let until = self.started + super::seconds_to_ticks(duration);
            if tick < until && missing(instance) {
                let rem = (until - tick) as f32 / TICK_HZ as f32;
                out.extend(super::packets::apply_buff(
                    wire, wire, instance, definition, rem,
                ));
            }
        };
        if let Some(instance) = self.melee {
            restore(
                instance,
                BuffDefinition::IdrisAEmpoweredAttackAvailable,
                EMPOWERED_SECONDS,
            );
        }
        for (id, def, duration) in self.markers() {
            restore(id, def, duration);
        }
    }

    fn window_end(&self) -> u64 {
        self.started + super::seconds_to_ticks(EMPOWERED_SECONDS)
    }

    /// An attack ends both halves of the Crystal Path pair. The cooldown
    /// goes between them (ff8a37e1 #27465..27468 and #72208..72210).
    pub(super) fn finish_attack(
        &mut self,
        world: &World,
        actor: u32,
        batch: &mut Vec<Message>,
    ) -> bool {
        let Some(instance) = self.melee.take() else {
            return false;
        };
        let consumed = world.tick < self.window_end();
        if consumed {
            let wire = u32::from(wire_id(actor));
            batch.extend(super::packets::end_buff(wire, instance, false));
        }
        consumed
    }
}

pub(super) fn cooldown(actor: u32, seconds: f32) -> Message {
    super::packets::modify_cooldown(
        wire_id(actor).into(),
        SHROUDSTEP_COOLDOWN,
        seconds,
        halcyon_protocol::CooldownMode::Set,
    )
}

pub(super) fn shroudstep(
    state: &mut AbilityWireState,
    tick: u64,
    actor: u32,
    def: BuffDefinition,
    empowered: Message,
    batch: &mut Vec<Message>,
) {
    // All six dashes during the Crystal Path marker (823) have both 828 and
    // 829. The attack's projectile determines which animation is played.
    let wire = u32::from(wire_id(actor));
    let step = Shroudstep {
        started: tick,
        launch: None,
        melee: (def == BuffDefinition::IdrisRangedEmpoweredAttackAvailable)
            .then(|| state.alloc_buff()),
        dont_catch: state.alloc_buff(),
        stamina: state.alloc_buff(),
    };
    if let Some(instance) = step.melee {
        batch.extend(super::packets::apply_buff(
            wire,
            wire,
            instance,
            BuffDefinition::IdrisAEmpoweredAttackAvailable,
            EMPOWERED_SECONDS,
        ));
    }
    batch.push(empowered);
    for (id, def, duration) in step.markers() {
        batch.extend(super::packets::apply_buff(wire, wire, id, def, duration));
    }
    state.idris_shroudsteps.insert(actor, step);
}

/// Move only Idris's own plays, self buffs and dash. Do not pair a blink or
/// an unrelated displacement with an incomplete Shroudstep.
pub(super) fn order_dash(batch: &mut Vec<Message>, actor: u32, dash: usize) {
    let Some(slots) = super::lookup_hero_ability_slots_by_raw(EntityTemplate::Idris.as_raw())
    else {
        return;
    };
    let dash_selector = slots.index_of("Ability__Idris__A_Dash");
    let is_pair = |[primary, reveal, child, child_reveal]: [&Message; 4]| {
        primary.is(Opcode::PlayPointAbility)
            && child.is(Opcode::PlayPointAbility)
            && super::self_reveal(reveal, actor)
            && super::self_reveal(child_reveal, actor)
            && matches!(
                (
                    PlayPointAbilityBody::read_body(&primary.body),
                    PlayPointAbilityBody::read_body(&child.body)
                ),
                (Ok(a), Ok(b))
                    if a.actor == actor
                        && b.actor == actor
                        && a.selector == slots.a
                        && Some(b.selector) == dash_selector
                        && a.coordinates == b.coordinates
            )
    };
    // ff8a37e1 #27552..61. The seat flush coalesces the two identical
    // origins. Restore the child's anchor only for the matching pair,
    // after moving the intervening self buffs into their retail order.
    let anchor = batch[..dash].array_windows().enumerate().rev().find_map(
        |(i, [primary, position, sight, child, child_sight])| {
            (position.is(Opcode::MoveToCorrection)
                && halcyon_protocol::PositionBody::read_body(&position.body)
                    .is_ok_and(|p| p.actor == actor)
                && is_pair([primary, sight, child, child_sight]))
            .then(|| (i + 3, position.clone()))
        },
    );
    let (mut follow, mut reveal, mut motion) = if let Some((child, _)) = anchor {
        (child, child + 1, dash)
    } else if let Some(first) = batch[dash + 1..]
        .array_windows()
        .position(|window: &[Message; 4]| is_pair(window.each_ref()))
        .map(|offset| dash + 1 + offset)
    {
        super::play_before_dash(batch, actor, dash, first);
        let follow = first + 1;
        let reveal = first + 2;
        let motion = first + 3;
        batch[follow..=motion].rotate_left(1);
        (follow, reveal, motion)
    } else if dash >= 4
        && batch[dash - 4..dash]
            .try_into()
            .is_ok_and(|window: &[Message; 4]| is_pair(window.each_ref()))
    {
        (dash - 2, dash - 1, dash)
    } else {
        return;
    };
    for index in motion + 1..batch.len() {
        if !batch[index].is(Opcode::ApplyBuffCompact) {
            continue;
        }
        let Ok(Fields::BuffApplication(app)) = batch[index].fields() else {
            continue;
        };
        if app.prefix.target == actor
            && app.prefix.source == actor
            && matches!(
                BuffDefinition::from_raw(app.prefix.definition),
                Some(
                    BuffDefinition::IdrisABarrier
                        | BuffDefinition::IdrisAEmpoweredAttackAvailable
                        | BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                        | BuffDefinition::IdrisDontCatch
                        | BuffDefinition::IdrisStaminaPaused
                )
            )
        {
            // Keep the sub-play and its reveal together after the self buffs.
            let last = app.prefix.definition == BuffDefinition::IdrisStaminaPaused.as_raw();
            batch.swap(follow, index);
            batch.swap(reveal, index);
            batch.swap(motion, index);
            follow = reveal;
            reveal = motion;
            motion = index;
            if last {
                break;
            }
        }
    }
    if let Some((_, position)) = anchor {
        batch.insert(follow + 1, position);
    }
}

#[derive(Default)]
pub(super) struct BarrierLockout {
    first: u32,
    until: u64,
    last_tick: u64,
    // Event indices are shared by the two teams and the observer projection.
    hits: Vec<(usize, u32)>,
}

impl BarrierLockout {
    pub(super) fn snapshot(&self, actor: u32, tick: u64) -> Option<Message> {
        if self.until <= tick {
            return None;
        }
        let seconds = (self.until - tick) as f32 / TICK_HZ as f32;
        BuffApplication {
            prefix: BuffPrefix::timed_self(
                u32::from(wire_id(actor)),
                self.first,
                BuffDefinition::IdrisABarrierLockout,
                seconds,
            ),
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .ok()
    }
}

fn lockout_target(world: &World, source: u32, target: u32) -> Option<usize> {
    let index = world.entities.gameplay_index(target)?;
    (source != target
        && source != 0
        && world.entities[index].kind == Kind::Hero
        && world.entities[index].type_id == EntityTemplate::Idris.as_raw()
        && world.entities.ability_ranks(index)[0] > 0)
        .then_some(index)
}

impl AbilityWireState {
    /// Allocate once per hit, even during a disconnect. Otherwise the presence
    /// of a witness shifts every later persistent buff handle in the room.
    pub(super) fn prepare_idris_lockout(
        &mut self,
        world: &World,
        event: &Event,
        event_index: usize,
    ) {
        if let Event::Combat(CombatEvent::Damage {
            source,
            target,
            amount,
            presentation,
            ..
        }) = *event
            && let Some(index) = lockout_target(world, source, target)
            && presentation.map_or(amount, |damage| world.impact_damage(damage, amount)) > 0.
        {
            self.idris_lockout_prefix(world, index, target, event_index);
        }
    }

    /// Attach the lockout to an actual negative impact in this view. A heal,
    /// a filtered hit or a self-cost cannot create an application by itself.
    pub(crate) fn append_idris_lockout(
        &mut self,
        world: &World,
        event: &Event,
        event_index: usize,
        batch: &mut Vec<Message>,
        start: usize,
    ) -> Option<crate::replication::impact::TargetFeedback> {
        let Event::Combat(CombatEvent::Damage { source, target, .. }) = *event else {
            return None;
        };
        let index = lockout_target(world, source, target)?;
        let actor = u32::from(wire_id(target));
        // Sight grants can precede the impact and spell markers can follow it.
        let impact = batch.get(start..)?.iter().position(|hit| {
            hit.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&hit.body)
                    .is_ok_and(|body| body.target == actor && body.operand < 0.)
        })?;
        let offset = start + impact + 1;
        let prefix = self.idris_lockout_prefix(world, index, target, event_index);
        batch.insert(offset, lockout_message(prefix));
        Some(crate::replication::impact::TargetFeedback {
            event: event_index,
            source,
            target,
            offset,
        })
    }

    /// 00 #35215 and #35477 still refresh the lockout through 121.
    /// The contact plan already checks who can see the affected hero.
    pub(super) fn idris_contact_lockout(
        &mut self,
        world: &World,
        target: u32,
        event_index: usize,
    ) -> Option<Message> {
        let index = world.entities.gameplay_index(target)?;
        let prefix = if world.entities.hp(index) <= 0. {
            lockout_prefix(
                target,
                self.alloc_buff(),
                world.idris_barrier_lockout_ticks(index),
            )
        } else {
            self.idris_lockout_prefix(world, index, target, event_index)
        };
        Some(lockout_message(prefix))
    }

    fn idris_lockout_prefix(
        &mut self,
        world: &World,
        index: usize,
        target: u32,
        event_index: usize,
    ) -> BuffPrefix {
        let tick = world.tick;
        self.maybe_reset_for_tick(tick);
        let duration = world.idris_barrier_lockout_ticks(index);
        let previous = self
            .idris_lockouts
            .get(&target)
            .filter(|lock| lock.last_tick == tick)
            .and_then(|lock| lock.hits.iter().find(|(idx, _)| *idx == event_index))
            .map(|(_, instance)| *instance);
        let instance = previous.unwrap_or_else(|| {
            let id = self.alloc_buff();
            let lock = self.idris_lockouts.entry(target).or_default();
            if lock.until <= tick {
                lock.first = id;
            }
            if lock.last_tick != tick {
                lock.hits.clear();
            }
            lock.last_tick = tick;
            lock.until = tick + duration;
            lock.hits.push((event_index, id));
            id
        });
        lockout_prefix(target, instance, duration)
    }
}

fn lockout_prefix(target: u32, instance: u32, duration: u64) -> BuffPrefix {
    BuffPrefix::timed_self(
        u32::from(wire_id(target)),
        instance,
        BuffDefinition::IdrisABarrierLockout,
        duration as f32 / TICK_HZ as f32,
    )
}

fn lockout_message(prefix: BuffPrefix) -> Message {
    BuffApplication {
        prefix,
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .expect("Idris lockout body")
}
