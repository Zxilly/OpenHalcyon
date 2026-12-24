use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::{BuffExtras, BuffPrefix, CancelAbilityBody};

fn applications(batch: &[Message]) -> Vec<(BuffPrefix, Option<BuffExtras>)> {
    batch
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == 1500 && matches!(b.prefix.definition, 968..=971 | 973) =>
            {
                assert_eq!(b.prefix.source, 1500);
                Some((b.prefix, b.extras))
            }
            _ => None,
        })
        .collect()
}

fn snapshot(room: &Room, seat: usize) -> Vec<BuffPrefix> {
    applications(
        &room
            .ability_wire
            .reconnect_frames(&room.world, &room.scene_views[seat], 0),
    )
    .into_iter()
    .map(|(p, _)| p)
    .collect()
}

fn cancelled(batch: &[Message]) -> Vec<u32> {
    batch
        .iter()
        .filter(|m| m.is(Opcode::CancelBuff))
        .filter_map(|m| {
            m.buff_mutation()
                .filter(|b| b.target == 1500)
                .map(|b| b.instance)
        })
        .collect()
}

#[tokio::test]
async fn varya_arc_recursion_renews_instances_and_closes_originals_on_both_seats() {
    // ARAL 01 ff8a37e1, actor 1504, i=36036..36102 and 36337..36582.
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    room.world.entities.set_ability_ranks(0, [1, 2, 1]);
    mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
    let [initial, other] = tick_peers(&mut room, &mut owner, &mut ally, 1);
    let start = applications(&initial);
    assert_eq!(start, applications(&other));
    let [(control, clock), (icon, None), (charging, fx_clock)] = start.as_slice() else {
        panic!("Varya charge {start:?}");
    };
    for (p, def, duration) in [
        (control, 969, 0x4200),
        (icon, 970, 0xbc00),
        (charging, 973, 0x3c66),
    ] {
        assert_eq!((p.definition, p.duration_bits), (def, duration));
    }
    let seconds = room.world.tick as f32 / TICK_HZ as f32;
    assert_eq!(
        *clock,
        Some(BuffExtras {
            stacks: 1,
            words: [seconds.to_bits(), 0, 0, 0]
        })
    );
    assert_eq!(clock, fx_clock);
    let [ready, other] = tick_peers(&mut room, &mut owner, &mut ally, 2);
    let press = applications(&ready);
    assert_eq!(press, applications(&other));
    let [(pressable, None)] = press.as_slice() else {
        panic!("Varya 971 {press:?}");
    };
    assert_eq!(
        (pressable.definition, pressable.duration_bits),
        (971, 0xbc00)
    );
    let restored = snapshot(&room, 0);
    assert_eq!(
        restored.iter().map(|p| p.instance).collect::<Vec<_>>(),
        [
            control.instance,
            icon.instance,
            charging.instance,
            pressable.instance
        ]
    );
    assert!(restored[0].duration() < control.duration());
    assert!(room.scene_views[2].release_effect(source));
    assert!(snapshot(&room, 2).is_empty());

    tick_peers(&mut room, &mut owner, &mut ally, 16);
    let mut first_quick = 0;
    for (index, x) in [12., 14.].into_iter().enumerate() {
        room.world
            .command(source, halcyon_sim::Command::MoveTo(Position { x, y: 0. }))
            .unwrap();
        let [dash, other] = tick_peers(&mut room, &mut owner, &mut ally, 5);
        let applied = applications(&dash);
        assert_eq!(applied, applications(&other));
        let [(quick, None), (refresh, None)] = applied.as_slice() else {
            panic!("Varya dash {applied:?}");
        };
        assert_eq!((quick.definition, quick.duration_bits), (968, 0x4100));
        assert_eq!((refresh.definition, refresh.duration_bits), (969, 0x3f33));
        assert_ne!(refresh.instance, control.instance);
        if index == 0 {
            first_quick = quick.instance;
            for batch in [&dash, &other] {
                assert!(cancelled(batch).contains(&charging.instance));
            }
            let restored = snapshot(&room, 0);
            assert!(
                restored
                    .iter()
                    .any(|p| p.instance == control.instance && p.duration() <= 1.8)
            );
            assert!(!restored.iter().any(|p| p.instance == charging.instance));
        } else {
            assert_ne!(first_quick, quick.instance);
            for batch in [&dash, &other] {
                let mut order = Vec::new();
                for m in batch {
                    if m.is(Opcode::CancelBuff)
                        && let Some(b) = m.buff_mutation()
                    {
                        if [
                            control.instance,
                            icon.instance,
                            pressable.instance,
                            refresh.instance,
                            quick.instance,
                        ]
                        .contains(&b.instance)
                        {
                            order.push((Opcode::CancelBuff, b.instance));
                        }
                    } else if m.is(Opcode::ModifyCooldown)
                        && ModifyCooldownBody::read_body(&m.body)
                            .is_ok_and(|b| b.owner == 1500 && b.key == 0x1319_279e)
                    {
                        order.push((Opcode::ModifyCooldown, 0));
                    } else if m.is(Opcode::CancelAbility) {
                        let body = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
                        if body.actor == 1500 {
                            order.push((Opcode::CancelAbility, body.reference));
                        }
                    }
                }
                assert_eq!(
                    order,
                    [
                        (Opcode::CancelBuff, control.instance),
                        (Opcode::ModifyCooldown, 0),
                        (Opcode::CancelBuff, icon.instance),
                        (Opcode::CancelBuff, pressable.instance),
                        (Opcode::CancelAbility, 3)
                    ]
                );
            }
        }
    }
    let restored = snapshot(&room, 0);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].instance, first_quick);
    mage_cast(
        &mut room,
        AbilitySlot::A,
        CastTarget::Point(Position { x: 13., y: 0. }),
    );
    for batch in tick_peers(&mut room, &mut owner, &mut ally, 3) {
        assert_eq!(
            cancelled(&batch)
                .iter()
                .filter(|&&i| i == first_quick)
                .count(),
            1
        );
    }
    assert!(snapshot(&room, 0).is_empty());
}

#[tokio::test]
async fn varya_charge_expires_or_interrupts_without_leaking_buttons_or_replaying_a_redash() {
    for interrupted in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        room.world.entities.set_ability_ranks(0, [0, 1, 1]);
        mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
        tick_peers(&mut room, &mut owner, &mut ally, 5);
        let restored = snapshot(&room, 0);
        assert_eq!(
            restored.iter().map(|p| p.definition).collect::<Vec<_>>(),
            [969, 970, 973]
        );
        if interrupted {
            room.world.entities.set_hp(0, 0.);
            on_combat_event(
                &mut room,
                &Event::Lifecycle(LifecycleEvent::Death {
                    id: source,
                    killer: 6,
                }),
            );
        }
        for messages in tick_peers(&mut room, &mut owner, &mut ally, 70) {
            let closed = cancelled(&messages);
            for p in &restored {
                let expected = usize::from(
                    !interrupted && p.definition != BuffDefinition::VaryaBChargingFx.as_raw(),
                );
                assert_eq!(
                    closed.iter().filter(|&&id| id == p.instance).count(),
                    expected,
                    "{interrupted} {p:?}"
                );
            }
            assert!(!messages.iter().any(|m| {
                m.is(Opcode::CancelAbility)
                    && CancelAbilityBody::read_body(&m.body)
                        .is_ok_and(|b| b.actor == 1500 && b.reference == 3)
            }));
        }
        assert!(snapshot(&room, 0).is_empty());
    }
}
