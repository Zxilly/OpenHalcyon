//! The data profile distinguishes pressable overrides from actions such
//! as an empowered bolt or alternate form sharing the same parent slot.
use super::conditional_casts::tick_peers;
use super::*;
use crate::abilities::catalog::CatalogInputKind;

fn point(selector: u8) -> Message {
    RequestPointAbilityBody {
        coordinates: [13., 0., 0.],
        selector,
    }
    .encode_padded()
}

#[tokio::test]
async fn registered_recast_buttons_never_start_the_primary_before_their_window() {
    let mut checked = 0;
    let mut unexpected = Vec::new();
    for hero in all_heroes() {
        let profile = hero_wire_profile(hero.type_id).unwrap();
        for slot in ALL_SLOTS {
            let Some(recast) = profile.slot(data_slot(slot), 0).recast else {
                continue;
            };
            let selector = recast.override_selector;
            let spec = catalog::selector_spec(hero.type_id, selector).unwrap();
            if spec.role == CatalogSlotRole::Cancel(slot) {
                continue;
            }
            assert_eq!(spec.role, CatalogSlotRole::Recast(slot));
            checked += 1;
            let (shared, _owner, _ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.type_id, 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            let actor = room.world.entities[0].id;
            assert!(room.world.actor_ability_recast_stage(actor, slot).is_none());
            let before = room.world.state_digest();
            let request = match spec.input {
                CatalogInputKind::SelfOnly => RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector,
                }
                .encode_padded(),
                CatalogInputKind::TargetActor | CatalogInputKind::PointOrTarget => {
                    RequestTargetAbilityBody {
                        target: 1505,
                        selector,
                    }
                    .encode_padded()
                }
                _ => point(selector),
            };
            let replies = room.receive(0, 1, request).unwrap();
            if !replies.is_empty()
                || room.seats[0].native_abilities.catalog_cast.is_some()
                || room.world.state_digest() != before
            {
                unexpected.push((hero.hero_id, slot, selector));
            }
        }
    }
    assert!(unexpected.is_empty(), "{unexpected:?}");
    assert_eq!(checked, 18);
}

#[tokio::test]
async fn varya_only_accepts_the_current_move_button_and_plays_both_heights() {
    for mode in [KnownQueue::CasualFive, KnownQueue::BlitzBotsSolo] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_room_with_two_peers(mode, EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 2, 1]);
        let charge = || {
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 4,
            }
            .encode_padded()
        };
        let reject = |room: &mut Room, selectors: &[u8]| {
            let before = room.world.state_digest();
            for &selector in selectors {
                let request = if selector == 4 {
                    charge()
                } else {
                    point(selector)
                };
                assert!(room.receive(0, 1, request).unwrap().is_empty());
                assert!(
                    room.seats[0].native_abilities.catalog_cast.is_none(),
                    "{mode:?} {selector}"
                );
                assert_eq!(room.world.state_digest(), before);
            }
        };
        reject(&mut room, &[5, 6, 7]);
        room.receive(0, 1, charge()).unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, 24);
        for (invalid, aim, expected) in [
            ([4, 6, 7], [12., 0.25, 0.], &[5, 7][..]),
            ([4, 5, 7], [14., -0.125, 0.], &[6][..]),
        ] {
            reject(&mut room, &invalid);
            let press = RequestPointAbilityBody {
                coordinates: aim,
                selector: expected[0],
            };
            room.receive(0, 1, press.encode_padded()).unwrap();
            for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
                let plays = batch
                    .iter()
                    .filter(|m| m.is(Opcode::PlayPointAbility))
                    .map(|m| PlayPointAbilityBody::read_body(&m.body).unwrap())
                    .filter(|p| p.actor == 1500)
                    .map(|p| {
                        assert_eq!(p.coordinates, aim, "{mode:?}");
                        p.selector
                    })
                    .collect::<Vec<_>>();
                assert_eq!(plays, expected, "{mode:?}");
                assert!(!batch.iter().any(|m| {
                    m.is(Opcode::OverrideAbility)
                        && OverrideAbilityBody::read_body(&m.body)
                            .is_ok_and(|body| body.actor == 1500 && body.key == 4)
                }));
            }
        }
        reject(&mut room, &[5, 6, 7]);
    }
}

#[tokio::test]
async fn ozo_a_each_press_requires_the_current_override_in_both_modes() {
    for mode in [KnownQueue::CasualFive, KnownQueue::BlitzBotsSolo] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_room_with_two_peers(mode, EntityTemplate::Ozo.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let caster = room.world.entities[0].id;
        let enemy = if mode == KnownQueue::BlitzBotsSolo {
            3
        } else {
            5
        };
        let target = u32::from(wire_id(room.world.entities[enemy].id));
        let press = |selector| RequestTargetAbilityBody { target, selector }.encode_padded();
        for (stage, invalid, selector) in [
            (None, [1, 2], 0),
            (Some(1), [0, 2], 1),
            (Some(2), [0, 1], 2),
        ] {
            assert_eq!(
                room.world
                    .actor_ability_recast_stage(caster, AbilitySlot::A)
                    .map(|(n, _)| n),
                stage
            );
            let before = room.world.state_digest();
            for button in invalid {
                assert!(room.receive(0, 1, press(button)).unwrap().is_empty());
                assert!(
                    room.seats[0].native_abilities.catalog_cast.is_none(),
                    "{mode:?} stage {stage:?} accepted {button}"
                );
                assert_eq!(room.world.state_digest(), before);
            }
            room.receive(0, 1, press(selector)).unwrap();
            for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
                let seen = batch
                    .iter()
                    .filter(|m| m.is(Opcode::PlayTargetAbility))
                    .map(|m| PlayTargetAbilityBody::read_body(&m.body).unwrap())
                    .filter(|m| m.actor == 1500)
                    .map(|m| m.selector)
                    .collect::<Vec<_>>();
                assert_eq!(seen, [selector], "{mode:?}");
            }
        }
        assert!(
            room.world
                .actor_ability_recast_stage(caster, AbilitySlot::A)
                .is_none()
        );
    }
}
