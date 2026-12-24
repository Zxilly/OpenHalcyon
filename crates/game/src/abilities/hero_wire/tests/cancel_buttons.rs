//! Exercise cancel selectors through a connected caster and visible ally.
use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::{CancelAbilityBody, RequestCancelAbilityBody};

pub(super) fn button(selector: u8) -> Message {
    RequestTargetAbilityBody {
        target: u32::MAX,
        selector,
    }
    .encode_padded()
}

pub(super) fn cancel(selector: u8) -> Message {
    RequestCancelAbilityBody {
        ability_slot: selector,
        cancel_flag: 0,
    }
    .encode_padded()
}

fn aim(selector: u8) -> Message {
    RequestPointAbilityBody {
        coordinates: [13., 0., 0.],
        selector,
    }
    .encode_padded()
}

fn assert_one_confirmation(messages: &[Message], selector: u8, explicit: bool, rona: bool) {
    let mut confirmations = Vec::new();
    for m in messages {
        if m.is(Opcode::CancelAbility) {
            let body = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if body.actor == 1500 {
                assert_eq!(body.is_item, 0);
                assert_eq!(body.cancel_shared, u8::from(!explicit));
                confirmations.push((Opcode::CancelAbility, body.reference));
            }
        } else if m.is(Opcode::PlayTargetAbility) {
            let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if play.actor == 1500 {
                assert_eq!(play.target, u32::MAX);
                confirmations.push((Opcode::PlayTargetAbility, u32::from(play.selector)));
            }
        }
    }
    let opcode = if rona && !explicit {
        Opcode::PlayTargetAbility
    } else {
        Opcode::CancelAbility
    };
    assert_eq!(confirmations, [(opcode, u32::from(selector))]);
}

#[tokio::test]
async fn ordinary_cancel_is_scoped_to_the_pending_windup_before_and_after_first_play() {
    for (mode, victim) in [(KnownQueue::CasualFive, 5), (KnownQueue::BlitzBotsSolo, 3)] {
        for delay in [0, 4] {
            let (shared, mut owner, mut ally, _enemy) =
                setup_room_with_two_peers(mode, EntityTemplate::Ringo.as_raw(), 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            let actor = room.world.entities[0].id;
            let target = u32::from(wire_id(room.world.entities[victim].id));
            let cast = RequestTargetAbilityBody {
                target,
                selector: 2,
            }
            .encode_padded();
            assert!(
                room.receive(0, 1, cancel(2)).unwrap().is_empty(),
                "idle {mode:?}"
            );
            let initial_cd = room.world.actor_cooldowns(actor);
            room.receive(0, 1, cast.clone()).unwrap();
            let before = tick_peers(&mut room, &mut owner, &mut ally, delay);
            let is_play = |m: &&Message| {
                m.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_body(&m.body)
                        .is_ok_and(|body| body.actor == 1500 && body.selector == 2)
            };
            for batch in before {
                assert_eq!(batch.iter().filter(is_play).count(), usize::from(delay > 0));
            }
            let digest = room.world.state_digest();
            let mut padded = cancel(2);
            *padded.body.last_mut().unwrap() = 1;
            for invalid in [
                cancel(0),
                cancel(255),
                padded,
                RequestCancelAbilityBody {
                    ability_slot: 2,
                    cancel_flag: 1,
                }
                .encode_padded(),
                RequestCancelAbilityBody {
                    ability_slot: 2,
                    cancel_flag: 255,
                }
                .encode_padded(),
            ] {
                assert!(room.receive(0, 1, invalid).unwrap().is_empty());
                assert_eq!(room.world.state_digest(), digest);
            }
            let replies = room.receive(0, 1, cancel(2)).unwrap();
            // Rise pays when the windup starts, so without a play the
            // cancellation has to follow the debit.
            let unsent_debit = usize::from(matches!(mode, KnownQueue::CasualFive) && delay == 0);
            assert_eq!(replies.len(), 2 + unsent_debit);
            assert_eq!(
                replies
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyActorResource))
                    .count(),
                unsent_debit
            );
            assert_eq!(replies[unsent_debit], cancel(2));
            assert!(room.receive(0, 1, cancel(2)).unwrap().is_empty());
            let [mut caster, witness] = tick_peers(&mut room, &mut owner, &mut ally, 48);
            caster.extend(replies);
            for batch in [caster, witness] {
                assert_eq!(batch.iter().filter(is_play).count(), 0);
                assert_one_confirmation(&batch, 2, true, false);
            }
            assert_eq!(room.world.entities.hp(victim), 3000.);
            assert_eq!(room.world.actor_cooldowns(actor), initial_cd);

            // A late cancellation cannot retract the release or its timer.
            room.receive(0, 1, cast).unwrap();
            tick_peers(&mut room, &mut owner, &mut ally, 40);
            assert!(room.world.actor_cooldowns(actor).unwrap()[2] > room.world.tick);
            let committed = room.world.state_digest();
            assert!(room.receive(0, 1, cancel(2)).unwrap().is_empty());
            assert_eq!(room.world.state_digest(), committed);
        }
    }
}

#[tokio::test]
async fn cancel_prepaid_storm_keeps_one_debit_and_retracts_only_live_warnings() {
    use halcyon_protocol::{BuffChange, ResourceChange};
    for delay in [0, 4] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let source = room.world.entities[0].id;
        let selector =
            catalog::primary_selector(EntityTemplate::Varya.as_raw(), AbilitySlot::C).unwrap();
        let cost = room
            .world
            .preview_cast(source, AbilitySlot::C, CastTarget::SelfCast)
            .unwrap()
            .cost;
        let before = room.world.entities.energy(0);
        room.receive(0, 1, button(selector)).unwrap();
        assert_eq!(room.world.entities.energy(0), before - cost);
        let mut streams = tick_peers(&mut room, &mut owner, &mut ally, delay);
        let energy_after_regen = room.world.entities.energy(0);
        let response = room.receive(0, 1, cancel(selector)).unwrap();
        assert!(response.contains(&cancel(selector)));
        streams[0].extend(response);
        assert_eq!(room.world.entities.energy(0), energy_after_regen);
        assert!(room.ability_wire.varya_pulses.is_empty());
        for (mut messages, tail) in streams
            .into_iter()
            .zip(tick_peers(&mut room, &mut owner, &mut ally, 80))
        {
            messages.extend(tail);
            let debits = messages
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|row| row.actor == 1500 && row.value < 0.)
                .map(|row| row.value)
                .collect::<Vec<_>>();
            assert_eq!(debits, [-cost]);
            let plays = messages
                .iter()
                .filter(|m| **m == Message::ability_target_used(1500, u32::MAX, selector))
                .count();
            assert_eq!(plays, usize::from(delay > 0));
            let warnings = messages
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == BuffDefinition::VaryaStormWarning.as_raw()
                            && b.prefix.source == 1500 =>
                    {
                        Some(b.prefix)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(warnings.is_empty(), delay == 0);
            for warning in warnings {
                assert_eq!(
                    messages
                        .iter()
                        .filter_map(Message::buff_mutation)
                        .filter(|change| change.target == warning.target
                            && change.instance == warning.instance
                            && change.change == BuffChange::Cancel)
                        .count(),
                    1
                );
            }
        }
        assert_eq!(room.world.entities.hp(5), 3000.);
    }
}

#[tokio::test]
async fn cancelling_a_second_press_retains_the_live_window_and_accepts_a_same_tick_retry() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Ozo.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let actor = room.world.entities[0].id;
    let press = |selector| {
        RequestTargetAbilityBody {
            target: 1505,
            selector,
        }
        .encode_padded()
    };
    room.receive(0, 1, press(0)).unwrap();
    tick_peers(&mut room, &mut owner, &mut ally, 8);
    let stage = |room: &Room| {
        room.world
            .actor_ability_recast_stage(actor, AbilitySlot::A)
            .map(|(stage, _)| stage)
    };
    assert_eq!(stage(&room), Some(1));
    room.receive(0, 1, press(1)).unwrap();
    assert_eq!(room.receive(0, 1, cancel(1)).unwrap().len(), 2);
    assert_eq!(stage(&room), Some(1));
    assert!(
        room.ability_wire
            .recasts
            .iter()
            .any(|r| r.caster_id == actor && r.slot == AbilitySlot::A && r.override_selector == 1)
    );
    room.receive(0, 1, press(1)).unwrap();
    for messages in tick_peers(&mut room, &mut owner, &mut ally, 8) {
        assert!(!messages.iter().any(|m| m.is(Opcode::ClearAbilityOverride)));
        let play = Message::ability_target_used(1500, 1505, 1);
        assert_eq!(messages.iter().filter(|m| **m == play).count(), 1);
    }
    assert_eq!(stage(&room), Some(2));
}

#[tokio::test]
async fn a_shared_group_does_not_cancel_a_dedicated_windup() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Karas.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(0, 1, aim(0)).unwrap();
    let digest = room.world.state_digest();
    let group = RequestCancelAbilityBody {
        ability_slot: 0,
        cancel_flag: 1,
    }
    .encode_padded();
    assert!(room.receive(0, 1, group).unwrap().is_empty());
    assert_eq!(room.world.state_digest(), digest);
    assert!(room.seats[0].native_abilities.catalog_cast.is_some());
    let replies = room.receive(0, 1, cancel(0)).unwrap();
    assert_eq!(replies.len(), 3);
    assert!(replies[0].is(Opcode::ModifyActorResource));
    assert_eq!(replies[1], cancel(0));
    assert!(replies[2].is(Opcode::CancelAbility));
}

#[tokio::test]
async fn cancel_before_release_suppresses_pending_play_and_damage() {
    for (hero, primary, stop) in [
        (EntityTemplate::Karas, 0, 3),
        (EntityTemplate::Miho, 1, 4),
        (EntityTemplate::Shin, 2, 5),
    ] {
        for explicit in [false, true] {
            let (shared, mut owner, mut ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            assert!(
                room.receive(0, 1, button(stop)).unwrap().is_empty(),
                "{hero:?}"
            );
            let before = room.world.entities.energy(0);
            room.receive(0, 1, aim(primary)).unwrap();
            let spent = before - room.world.entities.energy(0);
            let unrelated = cancel((primary + 1) % 3);
            assert!(room.receive(0, 1, unrelated).unwrap().is_empty());
            let request = if explicit {
                cancel(primary)
            } else {
                button(stop)
            };
            let replies = room.receive(0, 1, request.clone()).unwrap();
            assert!(room.receive(0, 1, request).unwrap().is_empty());
            assert!(room.seats[0].native_abilities.catalog_cast.is_none());
            let [mut caster, witness] = tick_peers(&mut room, &mut owner, &mut ally, 18);
            caster.extend(replies);
            for messages in [caster, witness] {
                if hero == EntityTemplate::Karas {
                    assert!(spent > 0.);
                    let debits: Vec<_> = super::rise_energy::energy_changes(&messages)
                        .into_iter()
                        .filter(|&(_, _, value)| value < 0.)
                        .map(|(_, mode, value)| (mode, value))
                        .collect();
                    assert_eq!(debits, [(0, -spent)]);
                }
                assert_one_confirmation(
                    &messages,
                    if explicit { primary } else { stop },
                    explicit,
                    false,
                );
                assert!(!messages.iter().any(|m| {
                    m.is(Opcode::PlayPointAbility)
                        && PlayPointAbilityBody::read_body(&m.body)
                            .is_ok_and(|play| play.actor == 1500)
                }));
            }
            assert_eq!(room.world.entities.hp(5), 3000.);
        }
    }
}

#[tokio::test]
async fn karas_cancel_cannot_retract_a_released_blade() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Karas.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(0, 1, aim(0)).unwrap();
    tick_peers(&mut room, &mut owner, &mut ally, 2);
    assert!(room.receive(0, 1, button(3)).unwrap().is_empty());
    assert!(room.receive(0, 1, cancel(0)).unwrap().is_empty());
    tick_peers(&mut room, &mut owner, &mut ally, 16);
    assert!(room.world.entities.hp(5) < 3000.);
}

#[tokio::test]
async fn miho_and_shin_cancel_expire_only_a_live_recast_without_refunding_cooldown() {
    for (hero, slot, primary, stop, recast) in [
        (EntityTemplate::Miho, AbilitySlot::B, 1, 4, 3),
        (EntityTemplate::Shin, AbilitySlot::C, 2, 5, 6),
    ] {
        for explicit in [false, true] {
            let (shared, mut owner, mut ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
            let mut room = shared.lock().unwrap();
            let source = room.world.entities[0].id;
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            if hero == EntityTemplate::Shin {
                // Two unempowered ultimates each grant two Heat. Only the third opens C2.
                for _ in 0..2 {
                    room.receive(0, 1, aim(primary)).unwrap();
                    for messages in tick_peers(&mut room, &mut owner, &mut ally, 8) {
                        assert!(!messages.iter().any(|m| {
                            m.is(Opcode::OverrideAbility)
                                && OverrideAbilityBody::read_body(&m.body)
                                    .is_ok_and(|b| b.actor == 1500 && b.key == u32::from(primary))
                        }));
                    }
                    assert!(
                        room.world
                            .actor_ability_recast_stage(source, slot)
                            .is_none()
                    );
                    assert!(room.receive(0, 1, button(stop)).unwrap().is_empty());
                    room.world.practice_reset_cooldowns(source).unwrap();
                }
            }
            room.receive(0, 1, aim(primary)).unwrap();
            for messages in tick_peers(&mut room, &mut owner, &mut ally, 8) {
                assert!(
                    messages.iter().any(|m| m.is(Opcode::OverrideAbility)
                        && OverrideAbilityBody::read_body(&m.body).is_ok_and(|b| b.actor == 1500
                            && b.key == u32::from(primary)
                            && b.replacement == u32::from(recast))),
                    "{hero:?}"
                );
            }
            assert!(
                room.world
                    .actor_ability_recast_stage(source, slot)
                    .is_some()
            );
            let cooldowns = room.world.actor_cooldowns(source).unwrap();
            assert!(cooldowns[usize::from(primary)] > room.world.tick);
            let request = if explicit {
                cancel(primary)
            } else {
                button(stop)
            };
            let replies = room.receive(0, 1, request.clone()).unwrap();
            assert!(
                room.world
                    .actor_ability_recast_stage(source, slot)
                    .is_none(),
                "{hero:?}"
            );
            assert_eq!(room.world.actor_cooldowns(source).unwrap(), cooldowns);
            assert!(room.receive(0, 1, request).unwrap().is_empty());
            let followup = if hero == EntityTemplate::Shin {
                button(recast)
            } else {
                aim(recast)
            };
            assert!(room.receive(0, 1, followup).unwrap().is_empty());
            let [mut caster, witness] = tick_peers(&mut room, &mut owner, &mut ally, 12);
            caster.extend(replies);
            for messages in [caster, witness] {
                assert_one_confirmation(
                    &messages,
                    if explicit { primary } else { stop },
                    explicit,
                    false,
                );
                let clears = messages
                    .iter()
                    .filter(|m| {
                        m.is(Opcode::ClearAbilityOverride)
                            && ClearAbilityOverrideBody::read_body(&m.body)
                                .is_ok_and(|b| b.actor == 1500 && b.key == u32::from(primary))
                    })
                    .count();
                assert_eq!(clears, 1, "{hero:?}");
            }
        }
    }
}

#[tokio::test]
async fn miho_expired_stance_ignores_both_cancel_forms() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Miho.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(0, 1, aim(1)).unwrap();
    tick_peers(&mut room, &mut owner, &mut ally, 8);
    assert!(
        room.world
            .actor_ability_recast_stage(source, AbilitySlot::B)
            .is_some()
    );
    tick_peers(&mut room, &mut owner, &mut ally, 40);
    assert!(
        room.world
            .actor_ability_recast_stage(source, AbilitySlot::B)
            .is_none()
    );
    assert!(room.receive(0, 1, button(4)).unwrap().is_empty());
    assert!(room.receive(0, 1, cancel(1)).unwrap().is_empty());
    assert!(drain_deliveries(&mut ally).is_empty());
}

#[tokio::test]
async fn shin_cancel_during_c_windup_keeps_the_empowered_a_followup() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Shin.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    for _ in 0..2 {
        room.receive(0, 1, aim(2)).unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, 8);
        room.world.practice_reset_cooldowns(source).unwrap();
    }
    room.receive(0, 1, aim(0)).unwrap();
    tick_peers(&mut room, &mut owner, &mut ally, 8);
    let live = |room: &Room| {
        room.world
            .actor_ability_recast_stage(source, AbilitySlot::A)
            .is_some()
            && room
                .ability_wire
                .recasts
                .iter()
                .any(|rec| rec.caster_id == source && rec.slot == AbilitySlot::A)
    };
    assert!(live(&room));
    room.receive(0, 1, aim(2)).unwrap();
    assert!(!room.receive(0, 1, button(5)).unwrap().is_empty());
    assert!(live(&room));
    for messages in tick_peers(&mut room, &mut owner, &mut ally, 4) {
        assert!(!messages.iter().any(|m| {
            m.is(Opcode::ClearAbilityOverride)
                && ClearAbilityOverrideBody::read_body(&m.body)
                    .is_ok_and(|b| b.actor == 1500 && b.key == 0)
        }));
    }
}

#[tokio::test]
async fn rona_cancel_only_stops_red_mist_once_with_the_requested_form() {
    for explicit in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Rona.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world
            .entities
            .set_position(5, Position { x: 11., y: 0. });
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        for _ in 0..240 {
            room.world.entities.set_hp(5, 3000.);
            room.tick();
            if room.world.kit_resource(source) >= 60. {
                break;
            }
        }
        room.world
            .command(source, halcyon_sim::Command::Stop)
            .unwrap();
        room.receive(0, 1, button(2)).unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, 5);
        assert!(room.world.rona_whirlwind_active(source));
        assert!(room.receive(0, 1, cancel(0)).unwrap().is_empty());
        assert!(room.world.rona_whirlwind_active(source));
        let request = if explicit { cancel(2) } else { button(5) };
        let replies = room.receive(0, 1, request.clone()).unwrap();
        assert!(!room.world.rona_whirlwind_active(source));
        assert!(room.receive(0, 1, request).unwrap().is_empty());
        let hp = room.world.entities.hp(5);
        let [mut caster, witness] = tick_peers(&mut room, &mut owner, &mut ally, 12);
        assert_eq!(room.world.entities.hp(5), hp);
        caster.extend(replies);
        for messages in [caster, witness] {
            assert_one_confirmation(&messages, if explicit { 2 } else { 5 }, explicit, true);
        }
    }
}
