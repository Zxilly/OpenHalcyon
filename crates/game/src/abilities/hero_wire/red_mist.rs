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
    // Only exhaustion writes an absolute zero while the channel is ending.
    // An explicit cancel or a direct switch to B retains the unused rage.
    if let Event::Progression(halcyon_sim::ProgressionEvent::SecondaryResource {
        id,
        current: 0.,
        origin: halcyon_sim::SecondaryOrigin::Effect,
        ..
    }) = *event
        && let Some(active) = room.ability_wire.rona_whirlwinds.get_mut(&id)
        && active.channeling
        && matches!(room.world.rona_whirlwind_buffs(id), Some((_, Some(_))))
    {
        active.exhausted = true;
    }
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
            exhausted: false,
            stacks: 1,
        },
    );
    crate::abilities::publish_visible(room, &[source], &batch);
}

/// 8454884c #85407..12 drains Red Mist. The first Foesplitter during
/// the fortification tail repeats only the 579 cancel after sight and
/// before the dash (#85424..29), without restarting either timer.
pub(in crate::abilities) fn foesplitter(room: &mut Room, source: u32, batch: &mut Vec<Message>) {
    if let Some(active) = room.ability_wire.rona_whirlwinds.get_mut(&source)
        && active.exhausted
        && !active.channeling
        && matches!(room.world.rona_whirlwind_buffs(source), Some((_, Some(_))))
    {
        batch.extend(packets::end_buff(
            wire_id(source).into(),
            active.whirlwind,
            false,
        ));
        active.exhausted = false;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opcode;
    use halcyon_protocol::{BuffChange, Fields, RequestTargetAbilityBody};
    use halcyon_sim::{Command, Position, TICK_HZ};

    #[tokio::test]
    async fn foesplitter_after_exhaustion_repeats_only_the_channel_cancel_before_dash() {
        crate::abilities::aral_input_tests::aral(EntityTemplate::Rona, |room, rx| {
            room.world.entities.set_ability_ranks(0, [1, 1, 3]);
            room.world.entities.set_max_hp(1, 10000.);
            room.world.entities.set_hp(1, 10000.);
            room.world.command(1, Command::Attack(2)).unwrap();
            let mut advance = |room: &mut Room| {
                room.tick();
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(crate::transport::Delivery::into_records)
                    .collect::<Vec<_>>()
            };
            for _ in 0..400 {
                advance(room);
                if room.world.kit_resource(1) >= 60. {
                    break;
                }
            }
            room.world.command(1, Command::Stop).unwrap();
            room.world
                .entities
                .set_position(0, Position { x: 0., y: 4. });
            room.world
                .entities
                .set_position(1, Position { x: 1.5, y: 4. });
            let request =
                |target, selector| RequestTargetAbilityBody { target, selector }.encode_padded();
            room.receive(0, 0, request(u32::MAX, 2)).unwrap();
            let mut sent = Vec::new();
            for _ in 0..6 * TICK_HZ {
                sent.extend(advance(room));
                if room
                    .ability_wire
                    .rona_whirlwinds
                    .get(&1)
                    .is_some_and(|w| !w.channeling)
                {
                    break;
                }
            }
            let channel = sent
                .iter()
                .find_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b)
                        if b.prefix.definition == BuffDefinition::RonaWhirlwind.as_raw() =>
                    {
                        Some(b.prefix.instance)
                    }
                    _ => None,
                })
                .unwrap();
            let cancel = |m: &&Message| {
                m.buff_mutation().is_some_and(|b| {
                    b.target == 1500 && b.instance == channel && b.change == BuffChange::Cancel
                })
            };
            assert_eq!(sent.iter().filter(cancel).count(), 1);
            assert_eq!(room.world.kit_resource(1), 0.);
            // Foesplitter only dashes to targets outside melee reach.
            room.world
                .entities
                .set_position(1, Position { x: 3., y: 4. });
            let mut follow = room.receive(0, 0, request(1501, 1)).unwrap();
            for _ in 0..5 {
                follow.extend(advance(room));
            }
            assert_eq!(follow.iter().filter(cancel).count(), 1);
            let at = follow.iter().position(|m| cancel(&m)).unwrap();
            assert_eq!(follow[at - 4], Message::ability_target_used(1500, 1501, 1));
            assert!(follow[at - 3].is(Opcode::MoveToCorrection));
            for (message, def) in follow[at - 2..at]
                .iter()
                .zip([BuffDefinition::Revealed, BuffDefinition::GloballyVisible])
            {
                assert!(
                    matches!(message.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == def.as_raw())
                );
            }
            assert!(follow[at + 1..].iter().any(|m| m.is(Opcode::AutoMoveTo)));
            assert!(!follow.iter().any(|m| m.is(Opcode::ModifyCooldown)));
        });
    }
}
