use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::CancelAbilityBody;

#[tokio::test]
async fn alpha_recharge_cooldown_follows_human_and_bot_upgrades_in_rise() {
    use halcyon_protocol::BuffChange;
    use halcyon_sim::{AlphaRebootTimer, ProgressionEvent};
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.tick = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    tick_peers(&mut room, &mut owner, &mut ally, 8 * TICK_HZ as usize);
    let grant = Message::ability_learned(
        1500,
        catalog::learn_operand(EntityTemplate::Alpha.as_raw(), AbilitySlot::C)
            .unwrap()
            .into(),
    );
    let check = |room: &Room, rows: &[Message]| {
        let Some(AlphaRebootTimer::Recharging {
            instance,
            remaining,
        }) = room.world.alpha_reboot_timer(1)
        else {
            panic!("Alpha should be recharging")
        };
        let at = rows.iter().position(|m| *m == grant).unwrap();
        assert!(rows[at + 1].is(Opcode::ModifyCooldown));
        let timer = ModifyCooldownBody::read_exact_or_padded(&rows[at + 1].body).unwrap();
        assert_eq!(
            (timer.owner, timer.key, timer.value, timer.cooldown_mode()),
            (1500, 0xb3dc_27c4, remaining, Some(CooldownMode::Set))
        );
        let update = rows[at + 2].buff_mutation().unwrap();
        assert_eq!(
            (update.target, update.instance, update.change),
            (
                1500,
                instance + u32::from(wire_id(0)),
                BuffChange::Duration(remaining)
            )
        );
    };
    let request = RequestUpgradeAbilityBody {
        ability_slot: AbilitySlot::C as u8,
    }
    .encode_padded();
    let reply = room.receive(0, 1, request.clone()).unwrap();
    assert_eq!(reply[0], request);
    check(&room, &reply[1..]);
    assert_eq!(drain_deliveries(&mut ally), reply[1..]);
    assert_eq!(room.world.entities.ability_ranks(0)[2], 2);

    room.world.entities[0].bot = true;
    for _ in 0..=5 {
        let events = room.tick_capturing_events();
        let seen = drain_deliveries(&mut ally);
        if events.iter().any(|event| {
            matches!(
                event,
                Event::Progression(ProgressionEvent::Learned {
                    source: 1,
                    slot: AbilitySlot::C
                })
            )
        }) {
            assert_eq!(room.world.entities.ability_ranks(0)[2], 3);
            check(&room, &seen);
            return;
        }
    }
    panic!("bot did not upgrade C");
}

#[tokio::test]
async fn alpha_detonation_matches_aral_01_without_a_passive_reboot_or_stun() {
    // ff8a37e1 i=88857..88861. 0415 and 043E are unpadded at this layer,
    // while the cancel encoder retains the alignment bytes.
    let (shared, ..) = setup_5v5_room_with_two_peers(244, EntityTemplate::Alpha.as_raw(), 243);
    let room = shared.lock().unwrap();
    let source = room.world.entities[1].id;
    let mut state = AbilityWireState {
        next_buff_instance: 0x3b05,
        ..Default::default()
    };
    let event = Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source });
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[event],
    );
    let expected: &[(Opcode, &[u8])] = &[
        (
            Opcode::PlayTargetAbility,
            &[0, 0, 5, 0xdd, 255, 255, 255, 255, 4],
        ),
        (
            Opcode::ApplyBuffCompact,
            &[
                0, 0, 5, 0xdd, 0, 0, 5, 0xdd, 0x40, 0x66, 0, 0, 0x3b, 5, 0, 61,
            ],
        ),
        (
            Opcode::CancelAbility,
            &[0, 0, 5, 0xdd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            Opcode::CancelAbility,
            &[0, 0, 5, 0xdd, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0],
        ),
        (
            Opcode::CancelAbility,
            &[0, 0, 5, 0xdd, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0],
        ),
    ];
    let [(delivery, batch)] = frames.cast_and_launch.as_slice() else {
        panic!("one visible detonation batch")
    };
    assert_eq!(
        *delivery,
        TargetedDelivery::VisibleTo {
            source,
            target: None
        }
    );
    assert_eq!(
        batch
            .iter()
            .map(|m| (m.known_opcode().unwrap(), &m.body[..]))
            .collect::<Vec<_>>(),
        expected
    );
}

#[tokio::test]
async fn alpha_activation_does_not_cancel_a_dash_and_b_until_the_explosion() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    for batch in tick_peers(&mut room, &mut owner, &mut ally, 4 * TICK_HZ as usize) {
        let mut actions = Vec::new();
        for m in batch {
            match m.known_opcode() {
                Some(op @ Opcode::PlayTargetAbility) => {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if play.actor == 1500 {
                        actions.push((op, u32::from(play.selector)));
                    }
                }
                Some(op @ Opcode::CancelAbility) => {
                    let cancel = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if cancel.actor == 1500 {
                        actions.push((op, cancel.reference));
                    }
                }
                Some(op @ Opcode::ApplyBuffCompact) => {
                    if let Ok(Fields::BuffApplication(b)) = m.fields()
                        && b.prefix.target == 1500
                        && matches!(b.prefix.definition, 61 | 686 | 687)
                    {
                        let expected = match b.prefix.definition {
                            61 => 0x4066,
                            686 => 0x4200,
                            _ => 0x3e00,
                        };
                        assert_eq!(b.prefix.duration_bits, expected, "{}", b.prefix.definition);
                        actions.push((op, u32::from(b.prefix.definition)));
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            actions,
            [
                (Opcode::PlayTargetAbility, 2),
                (Opcode::ApplyBuffCompact, 61),
                (Opcode::ApplyBuffCompact, 686),
                (Opcode::ApplyBuffCompact, 687),
                (Opcode::PlayTargetAbility, 4),
                (Opcode::ApplyBuffCompact, 61),
                (Opcode::CancelAbility, 0),
                (Opcode::CancelAbility, 3),
                (Opcode::CancelAbility, 1),
            ]
        );
    }
}

#[tokio::test]
async fn alpha_early_detonation_closes_the_visible_barrier_instance_only_once() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    let [initial, _] = tick_peers(&mut room, &mut owner, &mut ally, 8);
    let barrier = |messages: &[Message]| {
        messages.iter().find_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == 1500 && b.prefix.definition == 686 =>
            {
                Some(b.prefix)
            }
            _ => None,
        })
    };
    let started = barrier(&initial).unwrap();
    let snapshot = |room: &Room, seat: usize| {
        room.ability_wire
            .reconnect_frames(&room.world, &room.scene_views[seat], 0)
    };
    let restored = barrier(&snapshot(&room, 0)).unwrap();
    assert_eq!(started.instance, restored.instance);
    assert!(restored.duration() < started.duration());
    assert!(room.scene_views[2].release_effect(source));
    assert!(barrier(&snapshot(&room, 2)).is_none());
    // The simulator also emits AlphaSelfDestruct before the timer when damage
    // consumes the shield. Replay that event without advancing the deadline.
    assert!(room.world.alpha_detonation_deadline(source).unwrap() > room.world.tick);
    on_combat_event(
        &mut room,
        &Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source }),
    );
    for batch in [drain_deliveries(&mut owner), drain_deliveries(&mut ally)] {
        let end = batch
            .iter()
            .position(|m| {
                m.is(Opcode::ModifyBuffDuration)
                    && m.buff_mutation().is_some_and(|b| {
                        b.target == 1500
                            && b.instance == started.instance
                            && b.change == BuffChange::Duration(0.)
                    })
            })
            .unwrap();
        assert!(batch[end + 1].is(Opcode::PlayTargetAbility));
        assert_eq!(
            PlayTargetAbilityBody::read_body(&batch[end + 1].body)
                .unwrap()
                .selector,
            4
        );
    }
    assert!(barrier(&snapshot(&room, 0)).is_none());
}
