use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::{ForcedMove, ForcedMoveMode};

#[tokio::test]
async fn varya_redash_cancels_the_queued_spear_after_moving_and_setting_b_cooldown() {
    // ARAL 01, Varya 1504. All seven charged pairs ended this way, including
    // 36330/36333, 36341, 36518, 36524, 36579 and 36582 in ff8a37e1.
    const B_KEY: u32 = 0x1319_279e;
    const CANCEL_QUEUE: [u8; 14] = [0, 0, 5, 224, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
    for (charged, move_order) in [(true, true), (true, false), (false, true), (false, false)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        room.world.entities.set_ability_ranks(0, [1, 2, 1]);
        mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
        let mut streams = tick_peers(
            &mut room,
            &mut owner,
            &mut ally,
            if charged { 24 } else { 4 },
        );
        for x in if charged { &[12., 14.][..] } else { &[12.][..] } {
            let goal = Position { x: *x, y: 0. };
            if move_order {
                room.world
                    .command(source, halcyon_sim::Command::MoveTo(goal))
                    .unwrap();
            } else {
                mage_cast(&mut room, AbilitySlot::B, CastTarget::Point(goal));
            }
            for (stream, batch) in streams
                .iter_mut()
                .zip(tick_peers(&mut room, &mut owner, &mut ally, 8))
            {
                stream.extend(batch);
            }
        }
        for messages in streams {
            let mut actions = Vec::new();
            for m in &messages {
                match m.known_opcode() {
                    Some(op @ Opcode::PlayPointAbility) => {
                        let play = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
                        if play.actor == 1500 {
                            actions.push((op, play.selector));
                        }
                    }
                    Some(op @ Opcode::ModifyCooldown) => {
                        let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                        if cd.owner == 1500 && cd.key == B_KEY {
                            assert_eq!(cd.cooldown_mode(), Some(CooldownMode::Set));
                            assert!(cd.value > 0.);
                            actions.push((op, 0));
                        }
                    }
                    Some(op @ Opcode::CancelAbility) => {
                        let body =
                            halcyon_protocol::CancelAbilityBody::read_exact_or_padded(&m.body)
                                .unwrap();
                        if body.actor == 1500 {
                            let mut expected = CANCEL_QUEUE;
                            expected[..4].copy_from_slice(&1500u32.to_be_bytes());
                            assert_eq!(&m.body[..], &expected);
                            actions.push((op, 3));
                        }
                    }
                    Some(op)
                        if m.forced_move()
                            .is_some_and(|d| d.actor == 1500 && d.mode == ForcedMoveMode::Dash) =>
                    {
                        actions.push((op, 0));
                    }
                    _ => {}
                }
            }
            if charged {
                assert_eq!(
                    actions,
                    [
                        (Opcode::PlayPointAbility, 5),
                        (Opcode::PlayPointAbility, 7),
                        (Opcode::AutoMoveTo, 0),
                        (Opcode::PlayPointAbility, 6),
                        (Opcode::AutoMoveTo, 0),
                        (Opcode::ModifyCooldown, 0),
                        (Opcode::CancelAbility, 3),
                    ],
                    "move order {move_order}"
                );
            } else {
                assert!(!actions.iter().any(|(op, _)| *op == Opcode::CancelAbility));
            }
            assert!(!messages.iter().any(|m| {
                m.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_body(&m.body)
                        .is_ok_and(|p| p.actor == 1500 && p.selector == 3)
            }));
        }
    }
}

#[tokio::test]
async fn recast_precedes_its_own_dash_without_moving_other_play_messages() {
    // ARAL 02 and 03 both carry 0416/3 followed by 0403 mode 0.
    for hero in [EntityTemplate::Amael, EntityTemplate::Inara] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let room = shared.lock().unwrap();
        let motion = |mode| {
            ForcedMove {
                actor: 1500,
                speed: 10.,
                destination: [4., 0., 0.],
                mode,
            }
            .encode()
        };
        let dash = motion(ForcedMoveMode::Dash);
        let play = Message::ability_point_used(1500, [10., 0., 0.], 3);
        let ally = Message::ability_point_used(1501, [4., 0., 0.], 3);
        let mut batch = vec![dash.clone(), ally.clone(), play.clone()];
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(batch, [play.clone(), ally.clone(), dash.clone()]);
        let b = Message::ability_point_used(1500, [4., 0., 0.], 1);
        let mut batch = vec![dash.clone(), b.clone()];
        order_dash_plays(&room.world, &mut batch);
        if hero == EntityTemplate::Amael {
            assert_eq!(batch, [b, dash.clone()]);
        } else {
            assert_eq!(batch, [dash.clone(), b]);
        }
        for original in [
            [motion(ForcedMoveMode::Knockback), play.clone()],
            [dash.clone(), ally],
            [
                dash.clone(),
                Message::ability_point_used(1500, [4., 0., 0.], 0),
            ],
            [play, dash],
        ] {
            let mut batch = original.to_vec();
            order_dash_plays(&room.world, &mut batch);
            assert_eq!(batch, original);
        }
    }
}

#[tokio::test]
async fn tony_first_punch_and_alpha_core_charge_precede_their_dash() {
    // c65272bb: Tony Jawbreaker first punch (sel=1, #11389..11391) and
    // Alpha Core Charge (sel=1) send 0415, self-reveal, then 0403 Dash.
    for hero in [EntityTemplate::Tony, EntityTemplate::Alpha] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let room = shared.lock().unwrap();
        let motion = |mode| {
            ForcedMove {
                actor: 1500,
                speed: 20.,
                destination: [4., 0., 0.],
                mode,
            }
            .encode()
        };
        let dash = motion(ForcedMoveMode::Dash);
        let play = Message::ability_target_used(1500, 1505, 1);
        let reveal = packets::apply_buff(1500, 1500, 9001, BuffDefinition::Revealed, 2.2).unwrap();
        let other = Message::ability_target_used(1501, 1505, 1);
        let mut batch = vec![dash.clone(), other.clone(), play.clone(), reveal.clone()];
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(
            batch,
            [play.clone(), reveal.clone(), other.clone(), dash.clone()]
        );
        for original in [
            [motion(ForcedMoveMode::Knockback), play.clone()],
            [dash.clone(), other],
            [dash.clone(), Message::ability_target_used(1500, 1500, 1)],
            [dash.clone(), Message::ability_target_used(1500, 1505, 2)],
            [play, dash],
        ] {
            let mut batch = original.to_vec();
            order_dash_plays(&room.world, &mut batch);
            assert_eq!(batch, original);
        }
    }
}

#[tokio::test]
async fn deferred_amael_b_after_level_up_keeps_debit_adjacent_to_play_and_moves_dash_after_reveal()
{
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Amael.as_raw(), 244, 243);
    let room = shared.lock().unwrap();
    let dash = ForcedMove {
        actor: 1500,
        speed: 20.,
        destination: [4., 0., 0.],
        mode: ForcedMoveMode::Dash,
    }
    .encode();
    let other_stop = halcyon_protocol::StopActorBody {
        actor: 1505,
        values: [1., 0., 2.],
        flag: 0,
    }
    .encode();
    let level_up = halcyon_protocol::LevelUpBody {
        actor: 1500,
        operand: 1,
    }
    .encode();
    let debit = halcyon_protocol::ResourceChange {
        actor: 1500,
        value: -50.0,
        index: halcyon_protocol::ActorResource::Energy.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message();
    let play = Message::ability_point_used(1500, [4., 0., 0.], 1);
    let reveal = packets::apply_buff(1500, 1500, 9001, BuffDefinition::Revealed, 3.6).unwrap();

    let mut batch = vec![
        dash.clone(),
        other_stop.clone(),
        level_up.clone(),
        debit.clone(),
        play.clone(),
        reveal.clone(),
    ];
    order_dash_plays(&room.world, &mut batch);
    assert_eq!(
        batch,
        [other_stop, level_up, debit, play, reveal, dash],
        "0x0403 dash must move after play+reveal rather than splitting 0x041D from 0x0416"
    );
}
