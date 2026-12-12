use super::conditional_casts::tick_peers;
use super::*;
use crate::transport::recording::is_recordable_message;

fn assert_no_attack_override(messages: &[Message]) {
    for m in messages {
        if m.is(Opcode::OverrideAbility) {
            let b = OverrideAbilityBody::read_body(&m.body).unwrap();
            assert_ne!(b.actor, 1500);
        } else if m.is(Opcode::ClearAbilityOverride) {
            let b = ClearAbilityOverrideBody::read_body(&m.body).unwrap();
            assert_ne!(b.actor, 1500);
        }
    }
}

fn attacks(messages: &[Message]) -> Vec<(u8, Option<u16>)> {
    let mut attacks = Vec::new();
    for m in messages {
        if m.is(Opcode::PlayTargetAbility) {
            let b = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if b.actor == 1500 {
                assert_eq!(b.target, 1505);
                assert!(is_recordable_message(m.clone()));
                attacks.push((b.selector, None));
            }
        } else if let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
            && f.slots[0] == 16
        {
            assert_eq!(f.slots, [16, 16, 21]);
            assert_eq!(f.profile_word, 0x3e32_70a0);
            assert_eq!(f.values, [0.]);
            assert!(is_recordable_message(m.clone()));
            assert!(attacks.last_mut().unwrap().1.replace(f.operand).is_none());
        }
    }
    attacks
}

#[tokio::test]
async fn idris_crystal_attack_cancellation_uses_the_actual_swing_not_the_next_hand() {
    use crate::replication::npc_attack;
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities[0].item_stats.crystal = 100.;
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let mut hands = Vec::new();
    for tick in 1..=16 {
        room.world.tick = tick;
        let event = CombatEvent::Attack {
            source,
            target,
            projectile: Some(ProjectileId::Hero(7)),
        }
        .into();
        let alt = room.next_attack_parities(std::slice::from_ref(&event))[0];
        let selection = room.ability_wire.swing_selector(source);
        let play =
            npc_attack::release_with_override(&room.world, &event, alt, selection, &[], |_| true)
                .unwrap();
        let selector = PlayTargetAbilityBody::read_body(&play.body)
            .unwrap()
            .selector;
        assert!(matches!(selector, 11 | 12));
        hands.push(selector);
        let cancel = npc_attack::cancel_swing(&room.world, source, !alt, selection).unwrap();
        let body = halcyon_protocol::CancelAbilityBody::read_body(&cancel.body).unwrap();
        assert_eq!(body.reference, u32::from(selector));
    }
    assert!(hands.windows(2).any(|w| w[0] == w[1]));
    assert!(hands.windows(2).any(|w| w[0] != w[1]));
}

#[tokio::test]
async fn idris_shroudstep_plays_one_empowered_basic_and_restores_ordinary_attacks() {
    // ARAL 01, actor 1500. Records 72202 and 72211, 76607 and 76640
    // pair selector 10 with tracked fire 123. Records 27431 and 37253
    // are close hits with selector 13 and no tracked fire.
    for ranged in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Idris", halcyon_data::GameData::builtin())
            .unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        if ranged {
            room.world.entities[0].item_stats.crystal = 100.;
            room.world
                .entities
                .set_position(5, Position { x: 10., y: 0. });
        }
        for stream in tick_peers(&mut room, &mut owner, &mut ally, 1) {
            assert_no_attack_override(&stream);
        }
        room.receive(
            0,
            1,
            RequestPointAbilityBody {
                coordinates: [12., 0., 0.],
                selector: 0,
            }
            .encode_padded(),
        )
        .unwrap();
        for stream in tick_peers(&mut room, &mut owner, &mut ally, 1) {
            assert_no_attack_override(&stream);
            assert!(stream.iter().any(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.target == 1500 && b.prefix.definition == if ranged {829} else {828})
            }));
        }
        let snapshot = room
            .ability_wire
            .reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert_no_attack_override(&snapshot);
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [owner, ally] = tick_peers(&mut room, &mut owner, &mut ally, 65);
        assert_no_attack_override(&owner);
        assert_no_attack_override(&ally);
        let observed = attacks(&owner);
        assert_eq!(observed, attacks(&ally));
        assert!(observed.len() >= 2, "{observed:?}");
        if ranged {
            assert_eq!(observed[0], (10, Some(123)));
            assert!(
                observed[1..]
                    .iter()
                    .all(|v| matches!(v, (11 | 12, Some(122)))),
                "{observed:?}"
            );
        } else {
            assert_eq!(observed[0], (13, None));
            assert!(
                observed[1..].iter().all(|v| matches!(v, (14 | 15, None))),
                "{observed:?}"
            );
        }
    }
}
