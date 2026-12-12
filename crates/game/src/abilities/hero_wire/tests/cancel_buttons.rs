//! Exercise cancel selectors through a connected caster and visible ally.
use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::{CancelAbilityBody, RequestCancelAbilityBody};

fn button(selector: u8) -> Message {
    RequestTargetAbilityBody {
        target: u32::MAX,
        selector,
    }
    .encode_padded()
}

fn cancel(selector: u8) -> Message {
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
            room.receive(0, 1, aim(primary)).unwrap();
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
