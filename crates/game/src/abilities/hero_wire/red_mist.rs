//! Casual ARAL 04. The opening play precedes two distinct fortified grants.
//! Later layers and the release can share a tick with each other and damage.
use super::impact_update::{Balance, Update};
use super::{
    AbilitySlot, AbilityWireState, BuffDefinition, CombatEvent, CooldownMode, EntityTemplate,
    Event, HeroAbilityEvent, Message, RonaWhirlwindWire, Room, World, catalog, field, fnv1a_32,
    packets, wire_id,
};
use halcyon_protocol::{ActorResource, ResourceChange};

pub(in crate::abilities) fn open(room: &mut Room, event: &Event) {
    let Event::Combat(CombatEvent::Cast {
        source,
        slot: AbilitySlot::C,
        ..
    }) = *event
    else {
        return;
    };
    if !room.world.rona_whirlwind_active(source) {
        return;
    }
    let Some(index) = room.world.entities.gameplay_index(source) else {
        return;
    };
    let actor = u32::from(wire_id(source));
    let play = room
        .seats
        .get_mut(index)
        .and_then(|seat| {
            seat.native_abilities
                .catalog_cast
                .take_if(|p| p.source == source && p.slot == AbilitySlot::C)
        })
        .map(|pending| pending.reply)
        .unwrap_or_else(|| {
            let selector = catalog::primary_selector(EntityTemplate::Rona.as_raw(), AbilitySlot::C)
                .expect("Red Mist selector");
            Message::ability_target_used(actor, u32::MAX, selector)
        });
    let mut batch = vec![play];
    let state = &mut room.ability_wire;
    state.maybe_reset_for_tick(room.world.tick);
    field::reveal(source, state, &mut batch);
    let whirlwind = state.alloc_buff();
    let fortification = state.alloc_buff();
    // #25358..62 uses the unprefixed name for the cancel action.
    batch.extend(packets::apply_buff(
        actor,
        actor,
        whirlwind,
        BuffDefinition::RonaWhirlwind,
        -1.,
    ));
    batch.push(packets::modify_cooldown(
        actor,
        fnv1a_32("CancelWhirlwind"),
        1.,
        CooldownMode::Set,
    ));
    batch.extend(packets::apply_buff(
        actor,
        actor,
        fortification,
        BuffDefinition::RonaWhirlwindFortification,
        -1.,
    ));
    state.rona_whirlwinds.insert(
        source,
        RonaWhirlwindWire {
            whirlwind,
            fortification,
            channeling: true,
            stacks: 1,
        },
    );
    crate::abilities::publish_visible(room, &[source], &batch);
}

fn close(world: &World, state: &AbilityWireState, source: u32) -> Option<Update> {
    let active = state.rona_whirlwinds.get(&source)?;
    if !active.channeling {
        return None;
    }
    let (_, Some(tail)) = world.rona_whirlwind_buffs(source)? else {
        return None;
    };
    let cooldown = world.rona_red_mist_cooldown(source)?;
    let actor = u32::from(wire_id(source));
    let mut batch = Vec::with_capacity(3);
    batch.extend(packets::end_buff(actor, active.whirlwind, false));
    batch.push(packets::modify_cooldown(
        actor,
        fnv1a_32("Ability__Rona__C"),
        cooldown,
        CooldownMode::Set,
    ));
    batch.extend(packets::update_buff_duration(
        actor,
        active.fortification,
        tail,
    ));
    Some(Update {
        source,
        batch,
        after: None,
    })
}

/// Explicit cancellation is synchronous. The following simulation step
/// still carries its partial damage and must not repeat this confirmation.
pub(super) fn cancel(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    batch: &mut Vec<Message>,
) {
    if let Some(update) = close(world, state, source) {
        field::reveal(source, state, batch);
        batch.extend(update.batch);
        state.rona_whirlwinds.get_mut(&source).unwrap().channeling = false;
    }
}

pub(super) fn update(world: &World, state: &AbilityWireState, event: &Event) -> Option<Update> {
    match *event {
        Event::HeroAbility(HeroAbilityEvent::RonaRedMistLayer {
            source,
            stacks,
            amount,
            after,
        }) => {
            let active = state.rona_whirlwinds.get(&source)?;
            let actor = u32::from(wire_id(source));
            let mut batch = Vec::with_capacity(2);
            if stacks > 1 {
                batch.extend(packets::update_buff_stack(
                    actor,
                    active.fortification,
                    stacks,
                ));
            }
            batch.push(
                ResourceChange {
                    actor,
                    value: amount,
                    index: ActorResource::FortifiedHealth.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
            Some(Update {
                source,
                batch,
                after: Some(Balance::Fortified(after)),
            })
        }
        Event::Combat(CombatEvent::AbilityOverrideChanged {
            source,
            slot: AbilitySlot::C,
            stage: 0,
            ..
        }) => close(world, state, source),
        _ => None,
    }
}

/// Leave both IDs available to every recipient until the tick is flushed.
/// The timed 580 expires on the client without a second 0445.
pub(super) fn finish_tick(world: &World, state: &mut AbilityWireState) {
    state.rona_whirlwinds.retain(|&source, entry| {
        if let Some((stacks, tail)) = world.rona_whirlwind_buffs(source) {
            entry.stacks = stacks;
            entry.channeling = tail.is_none();
            true
        } else {
            false
        }
    });
}
