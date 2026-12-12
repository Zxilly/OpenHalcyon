use super::*;

#[test]
fn unrelated_speed_and_barriers_on_ardan_do_not_fabricate_vanguard() {
    let ardan = EntityTemplate::Ardan.as_raw();
    assert_eq!(
        buff_kind_definition(ardan, BuffKind::Speed),
        BuffDefinition::FlatSpeedBoost
    );
    assert_eq!(
        buff_kind_definition(ardan, BuffKind::Barrier),
        BuffDefinition::ItemProtectorContractBarrier
    );
    assert_eq!(
        sim_buff_to_wire(SimBuffKind::ArdanVanguardSpeed),
        Some(BuffDefinition::ArdanSpeedBoost)
    );
    assert_eq!(
        sim_buff_to_wire(SimBuffKind::ArdanVanguard),
        Some(BuffDefinition::ArdanBarrier)
    );
}

#[tokio::test]
async fn ardan_vanguard_plays_before_only_its_own_ally_dash() {
    use halcyon_protocol::{ForcedMove, ForcedMoveMode};

    let (shared, _owner, _ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Varya.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let room = shared.lock().unwrap();
    let dash = ForcedMove {
        actor: 1500,
        speed: 16.,
        destination: [12., 0., 0.],
        mode: ForcedMoveMode::Dash,
    }
    .encode();
    let reveal = packets::apply_buff_raw(1500, 1500, 15878, 61, 2.2).unwrap();
    let shield = Message::ability_target_used(1500, 1501, 0);
    let mut batch = [dash.clone(), reveal.clone(), shield.clone()];
    order_dash_plays(&room.world, &mut batch);
    assert_eq!(batch, [shield, reveal, dash.clone()]);
    for play in [
        Message::ability_target_used(1500, 1500, 0),
        Message::ability_target_used(1500, 1505, 0),
        Message::ability_target_used(1500, 1505, 1),
        Message::ability_target_used(1501, 1500, 0),
    ] {
        let mut batch = [dash.clone(), play.clone()];
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(batch, [dash.clone(), play]);
    }
}

fn collect(room: &mut Room, events: &[Event]) -> AbilityTickFrames {
    collect_tick_frames(
        &room.world,
        &mut room.ability_wire,
        &room.seats,
        &room.scene_views,
        events,
    )
}

#[tokio::test]
async fn ardan_vanguard_identifies_the_ally_and_only_cancels_an_interrupted_barrier() {
    let (shared, _owner, _ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Varya.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[1].id;
    let pair = [
        (SimBuffKind::ArdanVanguardSpeed, 15917),
        (SimBuffKind::ArdanVanguard, 15918),
    ];
    for timed_out in [true, false] {
        room.world.tick += 100;
        let applied = pair.map(|(kind, instance)| {
            CombatEvent::BuffApplied {
                buff: ActiveSimBuff {
                    kind,
                    instance,
                    source,
                    target,
                    stacks: 1,
                    remaining_seconds: 2.,
                },
            }
            .into()
        });
        let frames = collect(&mut room, &applied);
        let mut buffs = Vec::new();
        for (route, batch) in frames.cast_and_launch {
            for mut message in batch {
                if message.is(Opcode::ApplyBuffCompact) {
                    assert_eq!(
                        route,
                        TargetedDelivery::VisibleTo {
                            source: target,
                            target: Some(source)
                        }
                    );
                    message.pad_transport_body();
                    buffs.push(message.body);
                }
            }
        }
        // c65272bb 121.616s, with local roster IDs 1501 <- 1500.
        assert_eq!(
            buffs,
            [
                vec![
                    0, 0, 5, 0xdd, 0, 0, 5, 0xdc, 0x40, 0, 0, 0, 0x3e, 0x2d, 2, 7, 0, 0, 0, 0, 0, 0
                ],
                vec![
                    0, 0, 5, 0xdd, 0, 0, 5, 0xdc, 0x40, 0, 0, 0, 0x3e, 0x2e, 2, 6, 0, 0, 0, 0, 0, 0
                ],
            ]
        );
        room.world.tick += if timed_out {
            2 * halcyon_sim::TICK_HZ
        } else {
            1
        };
        let removed = pair.map(|(_, instance)| {
            CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out,
            }
            .into()
        });
        let frames = collect(&mut room, &removed);
        let ended = frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .filter_map(|m| m.buff_mutation())
            .collect::<Vec<_>>();
        if timed_out {
            assert!(ended.is_empty());
        } else {
            assert_eq!(
                ended.iter().map(|b| b.instance).collect::<Vec<_>>(),
                [15917, 15918]
            );
            assert!(
                ended
                    .iter()
                    .all(|b| b.change == halcyon_protocol::BuffChange::Cancel)
            );
        }
    }
}
