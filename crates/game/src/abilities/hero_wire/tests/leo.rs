use super::conditional_casts::tick_peers;
use super::*;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{ReplayReader, ReplayWriter};
use halcyon_sim::TICK_HZ;

const AIM: [f32; 3] = [15.5, 0.125, 0.];

fn reject_cyclone(room: &mut Room) {
    for request in [
        RequestPointAbilityBody {
            coordinates: AIM,
            selector: 3,
        }
        .encode_padded(),
        RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 3,
        }
        .encode_padded(),
    ] {
        assert!(room.receive(0, 1, request).unwrap().is_empty());
        assert!(room.seats[0].native_abilities.catalog_cast.is_none());
    }
}

fn assert_empowered_without_second_button(messages: &[Message]) {
    let mut empowered = 0;
    for m in messages {
        if m.is(Opcode::OverrideAbility) {
            let b = OverrideAbilityBody::read_body(&m.body).unwrap();
            assert_ne!((b.actor, b.key), (1500, 2));
        } else if m.is(Opcode::ClearAbilityOverride) {
            let b = ClearAbilityOverrideBody::read_body(&m.body).unwrap();
            assert_ne!((b.actor, b.key), (1500, 2));
        } else if let Ok(Fields::BuffApplication(b)) = m.fields()
            && b.prefix.target == 1500
            && b.prefix.definition == BuffDefinition::LeoCDashAndEmpower.as_raw()
        {
            empowered += 1;
        }
    }
    assert_eq!(empowered, 1);
}

fn assert_single_ultimate(messages: &[Message], fury: bool) {
    const LIONS_MIGHT: u32 = 0x568d_44b4;
    assert_empowered_without_second_button(messages);
    assert_eq!(
        messages
            .iter()
            .any(|m| m.forced_move().is_some_and(|b| b.actor == 1505)),
        fury
    );
    let mut casts = Vec::new();
    let mut cooldowns = Vec::new();
    for m in messages {
        if m.is(Opcode::PlayPointAbility) {
            let b = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if b.actor == 1500 {
                casts.push((b.selector, b.coordinates));
            }
        } else if m.is(Opcode::PlayTargetAbility) {
            let b = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            assert_ne!(b.actor, 1500);
        } else if m.is(Opcode::ModifyCooldown) {
            let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
            if cd.owner == 1500 && cd.key == LIONS_MIGHT {
                cooldowns.push((cd.value, cd.cooldown_mode()));
            }
        }
    }
    assert_eq!(casts, [(2, AIM)]);
    assert_eq!(cooldowns, [(80., Some(CooldownMode::Set))]);
}

#[tokio::test]
async fn leo_ultimate_auto_selects_fury_without_a_second_button_or_cost() {
    // Local dffaeffd opened an unusable 2.5 s override for both the jump
    // and the nearby-hero branch. Only the initial point is player input.
    let hero = EntityTemplate::Leo.as_raw();
    assert!(catalog::selector_spec(hero, 3).is_none());
    for (enemy_x, fury) in [(12., true), (15.5, false)] {
        let (shared, mut owner, mut ally, _enemy) = setup_5v5_room_with_two_peers(hero, 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world
            .entities
            .set_position(5, Position { x: enemy_x, y: 0. });
        reject_cyclone(&mut room);
        room.receive(
            0,
            1,
            RequestPointAbilityBody {
                coordinates: AIM,
                selector: 2,
            }
            .encode_padded(),
        )
        .unwrap();

        let mut live = [Vec::new(), Vec::new()];
        let mut writer = ReplayWriter::new(Vec::new());
        let mut ready = None;
        for _ in 0..3 * TICK_HZ {
            let tick = tick_peers(&mut room, &mut owner, &mut ally, 1);
            let time = room.world.tick as f32 / TICK_HZ as f32;
            for m in &tick[0] {
                if is_recordable_message(m.clone()) {
                    writer.write_record(time, m).unwrap();
                }
            }
            for (stream, batch) in live.iter_mut().zip(tick) {
                stream.extend(batch);
            }
            let cd = room.world.actor_cooldowns(source).unwrap()[2];
            if ready.is_none() && cd > room.world.tick {
                ready = Some(cd);
                // Paid at the start of the windup, which regenerates a little.
                assert!((1900. ..1902.).contains(&room.world.entities.energy(0)));
                assert!(
                    room.world
                        .actor_ability_recast_stage(source, AbilitySlot::C)
                        .is_none()
                );
                for seat in [0, 1] {
                    let snapshot =
                        room.ability_wire
                            .reconnect_frames(&room.world, &room.scene_views[seat], 0);
                    assert_empowered_without_second_button(&snapshot);
                }
                reject_cyclone(&mut room);
            }
        }
        assert_eq!(ready, Some(room.world.actor_cooldowns(source).unwrap()[2]));
        assert!(room.world.entities.energy(0) >= 1900.);
        assert!(room.world.entities.hp(5) < 3000.);
        if fury {
            assert!(room.world.entities.position(5).x > enemy_x + 1.);
        } else {
            assert!(room.world.entities.position(0).x > 14.);
            assert_eq!(room.world.entities.position(5).x, enemy_x);
        }
        for stream in live {
            assert_single_ultimate(&stream, fury);
        }
        let bytes = writer.into_inner();
        let mut reader = ReplayReader::new(bytes.as_slice());
        let mut replay = Vec::new();
        while let Some(record) = reader.next_record().unwrap() {
            replay.push(record.message);
        }
        assert_single_ultimate(&replay, fury);
    }
}

#[tokio::test]
async fn leo_jet_cyclone_without_talent_slows_without_a_taunt_or_flyout() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Leo.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(
        0,
        1,
        RequestPointAbilityBody {
            coordinates: [13., 0.125, 0.],
            selector: 1,
        }
        .encode_padded(),
    )
    .unwrap();
    for stream in tick_peers(&mut room, &mut owner, &mut ally, 18) {
        let mut slowed = false;
        for m in stream {
            if let Ok(Fields::BuffApplication(b)) = m.fields()
                && b.prefix.target == 1505
            {
                slowed |= b.prefix.definition == BuffDefinition::LeoBSlow.as_raw();
                assert_ne!(b.prefix.definition, BuffDefinition::Taunt.as_raw());
            }
            assert!(
                !m.flyout()
                    .is_some_and(|f| f.text() == Some(FlyoutText::Taunted))
            );
        }
        assert!(slowed);
    }
    let target = room.world.entities[5].id;
    assert!(
        !room
            .world
            .active_actor_buffs(target)
            .iter()
            .any(|b| b.kind == SimBuffKind::Taunt)
    );
}
