//! Alpha's casts and Core Overload in c65272bb and ARAL 00.

use super::{
    AbilitySlot, AbilityWireState, AlphaAction, CombatEvent, EntityTemplate, Event,
    HeroAbilityEvent, SimBuffKind, TICK_HZ, World,
    buff_stats::Attribute,
    catalog, contacts,
    impact_update::{Balance, Update},
    packets, wire_id,
};
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffExtras,
    BuffMutation, BuffPrefix, Fields, HealthImpactType, ImpactBody, Message, Opcode,
    ResourceChange,
};

fn reveal(state: &mut AbilityWireState, actor: u32) -> Message {
    packets::apply_buff(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::Revealed,
        2.2,
    )
    .expect("Alpha self reveal")
}

pub(super) struct Window {
    instance: Option<u32>,
    deadline: u64,
    definition: BuffDefinition,
}

impl Window {
    pub(super) fn active(&self, tick: u64) -> bool {
        tick < self.deadline
    }

    pub(super) fn snapshot(&self, source: u32, tick: u64) -> Option<Message> {
        let wire = u32::from(wire_id(source));
        if !self.active(tick) {
            return None;
        }
        packets::apply_buff(
            wire,
            wire,
            self.instance?,
            self.definition,
            (self.deadline - tick) as f32 / TICK_HZ as f32,
        )
    }
}

pub(super) fn scan(state: &mut AbilityWireState, source: u32, tick: u64, seconds: f32) -> Message {
    let actor = u32::from(wire_id(source));
    let instance = state.alloc_buff();
    let definition = BuffDefinition::AlphaAScan;
    state.alpha_scans.insert(
        source,
        Window {
            instance: Some(instance),
            deadline: tick + super::seconds_to_ticks(seconds),
            definition,
        },
    );
    packets::apply_buff(actor, actor, instance, definition, seconds).expect("Prime Directive scan")
}

pub(in crate::abilities) fn end_scan(state: &mut AbilityWireState, source: u32) -> Option<Message> {
    let scan = state.alpha_scans.remove(&source)?;
    packets::end_buff(u32::from(wire_id(source)), scan.instance?, false)
}

pub(super) fn thruster(state: &mut AbilityWireState, source: u32, seconds: f32) -> Message {
    let actor = u32::from(wire_id(source));
    packets::apply_buff(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::AlphaThrusterPfx,
        seconds,
    )
    .expect("Alpha thruster")
}

// The end-of-tick world may already have lost the barrier to a second
// contact. Keep the deadline from the cast event until the play is sent.
pub(in crate::abilities) fn reserve(state: &mut AbilityWireState, source: u32, deadline: u64) {
    state.alpha_terminations.entry(source).or_insert(Window {
        instance: None,
        deadline,
        definition: BuffDefinition::AlphaSelfDestruct,
    });
}

// ff8a37e1 i=88291..88294: 0415/2, reveal, barrier and speed. The stat
// projection separately owns 687, which lasts only half the barrier window.
pub(in crate::abilities) fn activate(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    batch: &mut Vec<Message>,
) {
    let Some(deadline) = state
        .alpha_terminations
        .get(&source)
        .map(|active| active.deadline)
        .or_else(|| world.alpha_detonation_deadline(source))
    else {
        return;
    };
    if deadline <= world.tick
        || state
            .alpha_terminations
            .get(&source)
            .is_some_and(|a| a.instance.is_some())
    {
        return;
    }
    batch.push(reveal(state, u32::from(wire_id(source))));
    let active = Window {
        instance: Some(state.alloc_buff()),
        deadline,
        definition: BuffDefinition::AlphaSelfDestruct,
    };
    batch.extend(active.snapshot(source, world.tick));
    state.alpha_terminations.insert(source, active);
}

// ARAL 01, actor 1501, i=88857..88861. The explosion cancels only Prime
// Directive, its target dash, and Core Charge. Merely rebooting does not.
pub(in crate::abilities) fn detonate(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
) -> Vec<Message> {
    let actor = u32::from(wire_id(source));
    let primary = |slot| {
        catalog::primary_selector(EntityTemplate::Alpha.as_raw(), slot)
            .expect("Alpha primary selector")
    };
    let mut batch = Vec::with_capacity(6);
    // i=88852 breaks the barrier. i=88853 zeros 686's own instance before
    // the explosion, independently of the other active shields on Alpha.
    if let Some(active) = state.alpha_terminations.remove(&source)
        && tick < active.deadline
        && let Some(instance) = active.instance
    {
        batch.push(
            BuffMutation {
                target: actor,
                instance,
                change: BuffChange::Duration(0.),
                padding: &[],
            }
            .to_message()
            .expect("Alpha barrier depletion"),
        );
    }
    batch.push(Message::ability_target_used(
        actor,
        u32::MAX,
        AlphaAction::SelfDestruct as u8,
    ));
    batch.push(reveal(state, actor));
    for selector in [
        primary(AbilitySlot::A),
        AlphaAction::Dash as u8,
        primary(AbilitySlot::B),
    ] {
        batch.push(packets::cancel_ability(actor, selector, false));
    }
    batch
}

// #88297 and #88862 suppress and restore the natural health regeneration
// multiplier. Both 041C operands have the sentinel source.
pub(super) fn regen(source: u32, charging: bool) -> Message {
    const HEALTH_REGEN: u8 = 1;
    const MULTIPLIER: u8 = 2;
    AttributeChange {
        actor: u32::from(wire_id(source)),
        source: u32::MAX,
        value: if charging { -1. } else { 1. },
        index: HEALTH_REGEN,
        layer: MULTIPLIER,
        set_mode: 0,
    }
    .message()
}

/// #88852 is a real hit before #88853 shortens 686. Allocate the reveal
/// once, then let every recipient place the batch after that hit.
pub(in crate::abilities) fn stage_blast(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
) -> bool {
    if !state.alpha_terminations.contains_key(&source) {
        return false;
    }
    let mut batch = detonate(state, source, tick);
    batch.push(regen(source, false));
    state.alpha_blasts.insert(source, batch);
    true
}

pub(super) fn update(world: &World, state: &AbilityWireState, event: &Event) -> Option<Update> {
    let hp_set = |source, value| {
        ResourceChange {
            actor: u32::from(wire_id(source)),
            value,
            index: ActorResource::Hp.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message()
    };
    match *event {
        Event::HeroAbility(HeroAbilityEvent::AlphaTerminationStarted {
            source,
            hp,
            amount,
            after,
            ..
        }) => {
            let barrier = ResourceChange {
                actor: u32::from(wire_id(source)),
                value: amount,
                index: ActorResource::Barrier.raw(),
                set_mode: 0,
                flags: [1, 0],
            };
            Some(Update {
                source,
                batch: vec![hp_set(source, hp), barrier.message(), regen(source, true)],
                after: Some(Balance::Barrier(after)),
            })
        }
        Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source }) => Some(Update {
            source,
            batch: state.alpha_blasts.get(&source)?.clone(),
            after: None,
        }),
        Event::HeroAbility(HeroAbilityEvent::AlphaExplosionResolved { source }) => {
            // #89005 targets the primary pool after the blast and its
            // lifesteal. The reboot already owns a separate health pool.
            const END_HEALTH: f32 = -10_000.;
            matches!(
                world.alpha_reboot_timer(source),
                Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
            )
            .then(|| Update {
                source,
                batch: vec![hp_set(source, END_HEALTH)],
                after: None,
            })
        }
        _ => None,
    }
}

pub(in crate::abilities) fn charge_cost(source: u32, cost: f32) -> Option<Message> {
    (cost > 0.).then(|| {
        ResourceChange {
            actor: u32::from(wire_id(source)),
            value: -cost,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message()
    })
}

pub(super) fn charge_start(state: &mut AbilityWireState, source: u32, cost: f32) -> Vec<Message> {
    let actor = u32::from(wire_id(source));
    // All five starts carry the thruster, even the three with no 0403.
    let mut batch = Vec::with_capacity(3);
    batch.push(reveal(state, actor));
    batch.extend(charge_cost(source, cost));
    batch.push(thruster(state, source, 0.1));
    batch
}

pub(crate) fn is_overload(def: BuffDefinition) -> bool {
    matches!(
        def,
        BuffDefinition::AlphaCoreOverloadStacksBuff | BuffDefinition::AlphaCoreOverloadStacksDebuff
    )
}

/// Prime Directive consumes 690 after the last contact, before the shared
/// attack timer. Death and reboot instead own the complete pair.
pub(super) fn consume_cost(
    world: &World,
    state: &mut AbilityWireState,
    actor: u32,
    instance: u32,
) -> Option<Message> {
    let key = (actor, instance);
    let active = state.sim_buffs.get(&key)?;
    if active.definition != BuffDefinition::AlphaCoreOverloadStacksDebuff
        || world.entities.hp(world.entities.gameplay_index(actor)?) <= 0.
        || matches!(
            world.alpha_reboot_timer(actor),
            Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
        )
    {
        return None;
    }
    let end = packets::end_buff(active.target_wire, active.wire_instance, false)?;
    state.sim_buffs.remove(&key);
    Some(end)
}

/// ARAL 00 #8999..9008. Write both renewals between the hero heal
/// and the weapon lifesteal. New grants follow the crystal lifesteal,
/// before any splash. Preserve each simulation boundary on every stream.
pub(super) fn overload_contact(
    world: &World,
    state: &mut AbilityWireState,
    event: &CombatEvent,
    at: &mut contacts::At<'_, '_>,
) -> bool {
    let (actor, batch) = match *event {
        CombatEvent::BuffApplied { buff, .. }
            if matches!(
                buff.kind,
                SimBuffKind::AlphaCoreOverload | SimBuffKind::AlphaCoreOverloadCost
            ) =>
        {
            let mut batch = Vec::new();
            let attack_speed =
                world
                    .active_attack_speed_grant(buff.target, buff.kind)
                    .map(|(current, amount)| {
                        Attribute::attack_speed(amount / current.stacks.max(1) as f32)
                    });
            // The same simulation mark can be granted again after an
            // expiry, death or Prime Directive. Each starts a new timer.
            let instance = state.alloc_buff();
            state.apply_self_buff(world, buff, instance, attack_speed, &mut batch);
            (buff.target, batch)
        }
        CombatEvent::BuffUpdated {
            target,
            instance,
            remaining_seconds,
            stacks,
        } if state
            .sim_buffs
            .get(&(target, instance))
            .is_some_and(|b| is_overload(b.definition)) =>
        {
            (
                target,
                refresh(
                    state,
                    (target, instance),
                    world.tick,
                    remaining_seconds,
                    stacks,
                ),
            )
        }
        _ => return false,
    };
    if batch.is_empty() {
        return false;
    }
    at.status(actor, actor, batch);
    true
}

/// 00 #11794..98, #55815..19 and #88965..69. Reboot keeps Alpha
/// alive, so the client needs both original instances explicitly ended.
pub(in crate::abilities) fn end_overload(
    state: &mut AbilityWireState,
    actor: u32,
    batch: &mut Vec<Message>,
) {
    for definition in [
        BuffDefinition::AlphaCoreOverloadStacksBuff,
        BuffDefinition::AlphaCoreOverloadStacksDebuff,
    ] {
        let key = state
            .sim_buffs
            .range((actor, 0)..=(actor, u32::MAX))
            .find_map(|(&key, active)| (active.definition == definition).then_some(key));
        if let Some(active) = key.and_then(|key| state.sim_buffs.remove(&key)) {
            batch.extend(packets::end_buff(
                active.target_wire,
                active.wire_instance,
                false,
            ));
            active.undo_attribute(batch);
        }
    }
}

/// The 50.042s keyframe declares the original instances (9188 and 9189)
/// with two stacks apiece, in one extended application per definition.
pub(crate) fn overload_snapshot(
    actor: u32,
    instance: u32,
    def: BuffDefinition,
    seconds: f32,
    stacks: u32,
) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, def, seconds),
        extras: Some(BuffExtras {
            stacks: stacks.max(1) as u16,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Core Overload snapshot")
}

/// Default attacks and the weapon hit of Core Charge refresh the first
/// instance. A new stack has its own short application, never a 0443.
pub(super) fn refresh(
    state: &mut AbilityWireState,
    key: (u32, u32),
    tick: u64,
    seconds: Option<f32>,
    stacks: Option<u32>,
) -> Vec<Message> {
    let mut batch = Vec::new();
    let active = state.sim_buffs.get_mut(&key).expect("active Core Overload");
    if let Some(secs) = seconds {
        active.timer = super::buff_clock::Timer::new(tick, secs, secs);
        batch.extend(packets::update_buff_duration(
            active.target_wire,
            active.wire_instance,
            secs,
        ));
    }
    if let Some(count) = stacks
        && count >= active.last_sent_stacks
    {
        active.last_sent_stacks = count;
        let actor = active.target_wire;
        let def = active.definition;
        let secs = active.initial_seconds;
        let change = active
            .attribute
            .as_mut()
            .and_then(|attr| attr.set_stacks(actor, count));
        batch.extend(packets::apply_buff(
            actor,
            actor,
            state.alloc_buff(),
            def,
            secs,
        ));
        batch.extend(change);
    }
    batch
}

fn application(message: &Message) -> Option<(u32, BuffDefinition)> {
    if !message.is(Opcode::ApplyBuffCompact) {
        return None;
    }
    let Fields::BuffApplication(buff) = message.fields().ok()? else {
        return None;
    };
    let def = BuffDefinition::from_raw(buff.prefix.definition)?;
    is_overload(def).then_some((buff.prefix.target, def))
}

/// The combat projector has already emitted impacts when the ability
/// projector contributes the buffs. At 47.544s and 51.951s the two duration
/// updates precede the primary crystal hit and the new stacks follow it,
/// ahead of splash hits. An ordinary attack only has the duration updates.
pub(crate) fn place_overload(
    state: &AbilityWireState,
    impacts: &mut Vec<Message>,
    msg: &Message,
) -> bool {
    let (actor, applying) = if let Some((actor, _)) = application(msg) {
        (actor, true)
    } else if msg.is(Opcode::ModifyBuffDuration)
        && let Some(action) = msg.buff_mutation()
        && let Some(target) = action.target.checked_sub(u32::from(wire_id(0)))
        && state
            .sim_buffs
            .get(&(target, action.instance))
            .is_some_and(|b| is_overload(b.definition))
    {
        (action.target, false)
    } else {
        return false;
    };
    let crystal = impacts.iter().position(|m| {
        m.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&m.body).is_ok_and(|impact| {
                impact.source == actor
                    && impact.operand < 0.
                    && impact.impact_type() == HealthImpactType::Crystal
            })
    });
    let mut index = crystal.unwrap_or(impacts.len());
    if applying && crystal.is_some() {
        index += 1;
        while impacts
            .get(index)
            .and_then(application)
            .is_some_and(|(target, _)| target == actor)
        {
            index += 1;
        }
    }
    impacts.insert(index, msg.clone());
    true
}
