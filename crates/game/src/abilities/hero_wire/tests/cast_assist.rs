//! A coordinate supplied by the player may land in fog. Coordinates
//! inferred from a unit must obey the same live selection rules as a lock.
use super::conditional_casts::tick_peers;
use super::*;

fn alternate(target: u32, aim: RequestPointAbilityBody) -> Message {
    let mut body = target.to_be_bytes().to_vec();
    body.extend_from_slice(&aim.encode().body);
    Message::known(Opcode::RequestActivateAbilityUnseen, body)
}

#[tokio::test]
async fn quick_cast_cannot_read_a_hidden_untargetable_or_dead_actor() {
    for (mode, victim) in [(KnownQueue::CasualFive, 5), (KnownQueue::BlitzBotsSolo, 3)] {
        let (shared, _owner, _ally, _enemy) =
            setup_room_with_two_peers(mode, EntityTemplate::Baron.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let target = u32::from(wire_id(room.world.entities[victim].id));
        let selector =
            catalog::primary_selector(EntityTemplate::Baron.as_raw(), AbilitySlot::A).unwrap();
        let visibility = room.world.entities.visibility_state(victim);
        let hp = room.world.entities.hp(victim);
        for (stealthed, untargetable, alive) in [
            (true, false, true),
            (false, true, true),
            (false, false, false),
        ] {
            room.world.entities.set_visibility_state(
                victim,
                halcyon_sim::ActorVisibilityState {
                    stealthed,
                    untargetable,
                    ..visibility
                },
            );
            room.world
                .entities
                .set_hp(victim, if alive { hp } else { 0. });
            for request in [
                RequestTargetAbilityBody { target, selector }.encode_padded(),
                alternate(
                    target,
                    RequestPointAbilityBody {
                        coordinates: [0.; 3],
                        selector,
                    },
                ),
            ] {
                let before = room.world.state_digest();
                let opcode = request.known_opcode();
                assert!(room.receive(0, 1, request).unwrap().is_empty());
                assert!(
                    room.seats[0].native_abilities.catalog_cast.is_none(),
                    "{mode:?} {opcode:?}: stealth={stealthed} untargetable={untargetable} alive={alive}"
                );
                assert_eq!(room.world.state_digest(), before);
            }
        }
        room.world.entities.set_hp(victim, hp);
        room.world.entities.set_visibility_state(victim, visibility);
        room.receive(
            0,
            1,
            RequestTargetAbilityBody { target, selector }.encode_padded(),
        )
        .unwrap();
        assert_eq!(
            room.seats[0]
                .native_abilities
                .catalog_cast
                .as_ref()
                .unwrap()
                .target,
            CastTarget::Point(room.world.entities.position(victim))
        );
    }
}

#[tokio::test]
async fn supplied_ground_aim_survives_fog_and_a_stale_alternate_target() {
    let aim = RequestPointAbilityBody {
        coordinates: [13., 0.25, 1.],
        selector: 1,
    };
    for request in [aim.encode_padded(), alternate(1505, aim)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Baron.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let mut vis = room.world.entities.visibility_state(5);
        vis.stealthed = true;
        room.world.entities.set_visibility_state(5, vis);
        assert!(!room.world.visible_index(0, 5));
        room.receive(0, 1, request).unwrap();
        let expected = Message::ability_point_used(1500, aim.coordinates, aim.selector);
        for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
            assert_eq!(batch.iter().filter(|m| **m == expected).count(), 1);
        }
    }
}

#[tokio::test]
async fn ozo_assisted_target_skips_the_closer_minion_for_a_hero() {
    let hero = EntityTemplate::Ozo.as_raw();
    let (shared, _owner, _ally, _enemy) = setup_5v5_room_with_two_peers(hero, 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let tap = room.world.entities.position(5);
    room.world.entities[5].kind = halcyon_sim::Kind::Minion;
    room.world.entities.set_position(
        6,
        Position {
            x: tap.x + 0.5,
            ..tap
        },
    );
    let target = room.world.entities[6].id;
    room.visible[0].insert(target);
    let selector = catalog::primary_selector(hero, AbilitySlot::C).unwrap();
    let request = RequestPointAbilityBody {
        coordinates: [tap.x, 0., tap.y],
        selector,
    };
    room.receive(0, 1, request.encode_padded()).unwrap();
    let pending = room.seats[0]
        .native_abilities
        .catalog_cast
        .as_ref()
        .unwrap();
    assert_eq!(pending.target, CastTarget::Entity(target));
    assert_eq!(
        catalog::default_cast_message(&room.world, 1, hero, AbilitySlot::C, CastTarget::Point(tap)),
        Some(pending.reply.clone())
    );
}

#[tokio::test]
async fn nearest_assist_and_automated_replies_skip_unselectable_candidates() {
    for hero in [EntityTemplate::Baron, EntityTemplate::Ringo] {
        let (shared, _owner, _ally, _enemy) =
            setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let hidden = room.world.entities.position(5);
        let mut vis = room.world.entities.visibility_state(5);
        vis.stealthed = true;
        room.world.entities.set_visibility_state(5, vis);
        let next = Position {
            x: hidden.x + 1.,
            ..hidden
        };
        room.world.entities.set_position(6, next);
        let selected = room.world.entities[6].id;
        room.visible[0].insert(selected);
        let selector = catalog::primary_selector(hero.as_raw(), AbilitySlot::A).unwrap();
        let (request, target, reply) = if hero == EntityTemplate::Baron {
            (
                RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector,
                }
                .encode_padded(),
                CastTarget::Point(next),
                Message::ability_point_used(1500, [next.x, 0., next.y], selector),
            )
        } else {
            (
                RequestPointAbilityBody {
                    coordinates: [hidden.x, 0., hidden.y],
                    selector,
                }
                .encode_padded(),
                CastTarget::Entity(selected),
                Message::ability_target_used(1500, u32::from(wire_id(selected)), selector),
            )
        };
        room.receive(0, 1, request).unwrap();
        let pending = room.seats[0]
            .native_abilities
            .catalog_cast
            .as_ref()
            .unwrap();
        assert_eq!(pending.target, target);
        assert_eq!(pending.reply, reply);
        if hero == EntityTemplate::Ringo {
            assert_eq!(
                catalog::cast_message_with_selector(
                    &room.world,
                    room.world.entities[0].id,
                    hero.as_raw(),
                    AbilitySlot::A,
                    None,
                    CastTarget::Point(hidden)
                ),
                Some(reply)
            );
        }
    }
}
