use super::*;
use halcyon_sim::{Command, LifecycleEvent, Position};

#[tokio::test]
async fn casual_aral_keeps_income_and_levels_for_declared_opponents_out_of_sight() {
    use crate::replication::{
        aral_tests::{connect, room_with_six_seats},
        messages,
    };
    use crate::transport::Delivery;
    use tokio::sync::mpsc;
    fn updates(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| {
                matches!(
                    m.known_opcode(),
                    Some(
                        crate::Opcode::ModifyActorResource
                            | crate::Opcode::ApplyBuffExtended
                            | crate::Opcode::LevelUp
                            | crate::Opcode::ModifyActorAttribute
                    )
                ) && m.body.starts_with(&1500u32.to_be_bytes())
            })
            .map(|mut m| {
                m.pad_transport_body();
                m
            })
            .collect()
    }
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        None,
    );
    spawn.slot = room.hero_slot(&room.world.entities[0]).unwrap();
    room.scene_views[3].declarations(&[spawn.encode()]);
    let mut enemy = connect(&mut room, 3);
    let mut late = connect(&mut room, 4);
    let reward = RewardSource::PeriodicIncome;
    let payment: [Event; 3] = [
        ProgressionEvent::GoldAward {
            id: 1,
            amount: 15,
            reward,
        }
        .into(),
        ProgressionEvent::XpGain {
            id: 1,
            amount: 1.8,
            reward,
        }
        .into(),
        ProgressionEvent::Level { id: 1, level: 5 }.into(),
    ];
    // ff8a37e1 #11582-11585. The actor died before this payment and
    // remained declared. The first receiving seat sees all four records.
    let observed = [
        (0x41d, "000005dc41700000060000000000"),
        (0x41d, "000005dc3fe66666080001000000"),
        (0x434, "000005dc00000001000000000000"),
        (0x41c, "000005dcffffffff4302000027000100000000000000"),
    ];
    assert!(!room.world.visible_index(1, 0));
    for alive in [true, false] {
        if !alive {
            room.world.entities.set_hp(0, 0.);
        }
        room.replicate(&payment);
        assert!(!room.visible[1].contains(&1));
        assert_frames(&updates(&mut enemy), &observed);
        assert!(updates(&mut late).is_empty());
    }
    room.world.entities.set_hp(0, 100.);
    // ARAL 01 #6082. The final attacker on camera 4402 receives
    // unflagged gold alone, also on an already declared enemy stream.
    room.replicate(&[ProgressionEvent::GoldAward {
        id: 1,
        amount: 5,
        reward: RewardSource::ScoutCam {
            device: 4402 - 1499,
        },
    }
    .into()]);
    assert_frames(
        &updates(&mut enemy),
        &[(0x41d, "000005dc40a00000060000000000")],
    );
    assert!(updates(&mut late).is_empty());
    // Still out of sight on both sockets. The same seat last-hits one
    // minion and assists on another before coming back into view.
    let farm: [Event; 4] = [
        ProgressionEvent::GoldAward {
            id: 1,
            amount: 70,
            reward: RewardSource::LaneLastHit,
        }
        .into(),
        ProgressionEvent::CreepScore {
            id: 1,
            ambient: false,
        }
        .into(),
        ProgressionEvent::AmbientGold {
            id: 1,
            payout: AmbientPayout {
                instance: 4869 - 1499,
                stack_instance: 4870 - 1499,
                half_coins: 105,
                expires: room.world.tick + AmbientPayout::DURATION_TICKS,
            },
        }
        .into(),
        ProgressionEvent::CreepScore {
            id: 1,
            ambient: true,
        }
        .into(),
    ];
    room.replicate(&farm);
    assert_frames(
        &updates(&mut enemy),
        &[
            (0x41d, "000005dc428c0000060000000000"),
            (0x41d, "000005dc3f8000000e0001000000"),
            (0x41d, "000005dc3f8000000f0001000000"),
            (
                0x43f,
                "000005dc000005dc340000001305002c00014252000000000000000000000000000000000000",
            ),
            (0x41d, "000005dc42520000060001000000"),
            (
                0x43f,
                "000005dc000005dcbc0000001306002d00350000000000000000000000000000000000000000",
            ),
            (0x41d, "000005dc3f8000000d0001000000"),
        ],
    );
    assert!(updates(&mut late).is_empty());
    // On first sight only the existing recipient needs deltas. The
    // other receives a post-update 03F3 with the new balance.
    let position = room.world.entities.position(3);
    room.world.entities.set_position(0, position);
    room.replicate(&payment);
    assert!(room.scene_views[4].knows(1));
    let progression = |batch: Vec<Message>| {
        batch
            .into_iter()
            .filter(|m| {
                m.is(crate::Opcode::LevelUp)
                    || ResourceChange::read(m).is_some_and(|r| matches!(r.index, 6 | 8))
            })
            .collect::<Vec<_>>()
    };
    assert_frames(&progression(updates(&mut enemy)), &observed[..3]);
    assert!(progression(updates(&mut late)).is_empty());
}

#[tokio::test]
async fn rise_dead_enemy_receives_delayed_last_hit_and_income_only_after_declaration() {
    let (_rooms, _, shared, mut rx, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let id = 10;
    assert_ne!(room.world.entities[0].team, room.world.entities[9].team);
    assert!(room.scene_views[0].knows(id));
    room.world.entities.set_hp(9, 0.);
    room.replicate(&[LifecycleEvent::Death { id, killer: 3 }.into()]);
    while rx.try_recv().is_ok() {}
    // easy23: Baron's shot killed a ranged minion 1.05 seconds after
    // his death. The earlier stream omitted both the payout and 14/15.
    let rewards: [Event; 6] = [
        ProgressionEvent::GoldAward {
            id,
            amount: 35,
            reward: RewardSource::LaneLastHit,
        }
        .into(),
        ProgressionEvent::CreepScore { id, ambient: false }.into(),
        ProgressionEvent::XpGain {
            id,
            amount: 20.,
            reward: RewardSource::Bounty,
        }
        .into(),
        ProgressionEvent::Level { id, level: 2 }.into(),
        ProgressionEvent::Assist {
            id,
            share: halcyon_sim::AssistShare::Full,
            gold: None,
        }
        .into(),
        ProgressionEvent::PassiveIncomePulse {
            id,
            gold: 0.3,
            xp: 0.06,
        }
        .into(),
    ];
    for declared in [true, false] {
        if !declared {
            assert!(room.scene_views[0].release_effect(id));
        }
        room.replicate(&rewards);
        let messages: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(|delivery| delivery.into_records())
            .collect();
        let updates: Vec<_> = messages
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|row| row.actor == 1509 && row.index >= 6)
            .map(|row| row.index)
            .collect();
        let levels = messages
            .iter()
            .filter(|m| m.is(crate::Opcode::LevelUp) && m.body.starts_with(&1509u32.to_be_bytes()))
            .count();
        assert_eq!(levels, usize::from(declared));
        if declared {
            assert_eq!(updates, [6, 14, 15, 8, 11, 12, 6, 8]);
        } else {
            assert!(updates.is_empty());
        }
    }
}

// In a Rise game, a dead assist recipient (or a dead shooter's delayed
// kill) used to jump ahead of the shared 0430 and all earlier payouts.
#[tokio::test]
async fn rise_death_precedes_credit_for_living_and_dead_heroes_in_either_role() {
    for (killer, helper) in [(9, 10), (10, 9)] {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_hp(9, 0.);
        room.replicate(&[LifecycleEvent::Death { id: 10, killer: 3 }.into()]);
        while rx.try_recv().is_ok() {}

        room.world.entities.set_hp(0, 0.);
        room.replicate(&[
            LifecycleEvent::Death { id: 1, killer }.into(),
            ProgressionEvent::GoldAward {
                id: killer,
                amount: 30,
                reward: RewardSource::HeroKill {
                    victim: 1,
                    extra_quarters: 0,
                },
            }
            .into(),
            ProgressionEvent::Assist {
                id: helper,
                share: halcyon_sim::AssistShare::Full,
                gold: Some(15.),
            }
            .into(),
        ]);
        let order: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(|delivery| delivery.into_records())
            .filter_map(|m| {
                if m.is(crate::Opcode::ActorDeath) {
                    return Some((1500, None));
                }
                let row = ResourceChange::read(&m)?;
                (row.actor >= 1508 && row.index >= 6).then_some((row.actor, Some(row.index)))
            })
            .collect();
        let (k, a) = if killer == 9 {
            (1508, 1509)
        } else {
            (1509, 1508)
        };
        assert_eq!(
            order,
            [
                (1500, None),
                (k, Some(6)),
                (k, Some(9)),
                (a, Some(6)),
                (a, Some(11)),
                (a, Some(12))
            ]
        );
    }
}

fn assert_frames(out: &[Message], fixture: &[(u16, &str)]) {
    assert_eq!(out.len(), fixture.len());
    for (m, (opcode, bytes)) in out.iter().zip(fixture) {
        let expected = (0..bytes.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&bytes[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(m.opcode, *opcode);
        assert_eq!(m.body, expected);
    }
}

#[test]
fn aral_credited_death_and_shared_assist_preserve_pair_order() {
    let mut world = World::new(15, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
    world.use_aral_lane().unwrap();
    let mut out = Vec::new();
    let death = LifecycleEvent::Death { id: 1, killer: 6 }.into();
    append_combat(&mut out, &world, &death, |_| true);
    let kill = ProgressionEvent::GoldAward {
        id: 6,
        amount: 375,
        reward: RewardSource::HeroKill {
            victim: 1,
            extra_quarters: 0,
        },
    }
    .into();
    assert!(append(&world, &mut out, &kill, |_| true));
    for id in [5, 3] {
        let assist = ProgressionEvent::Assist {
            id,
            share: halcyon_sim::AssistShare::Half,
            gold: Some(93.75),
        }
        .into();
        assert!(append(&world, &mut out, &assist, |_| true));
    }
    // ff8a37e1 #9434, retaining the observed gold and counter records.
    assert_frames(
        &out[1..],
        &[
            (0x41c, "000005dcffffffff3f8000002a000000000000000000"),
            (0x41d, "000005dc3f8000000a0001000000"),
            (0x41d, "000005e143bb8000060001000000"),
            (0x41c, "000005e1ffffffff3f80000029000000000000000000"),
            (0x41d, "000005e13f800000090001000000"),
            (0x41d, "000005e042bb8000060001000000"),
            (0x41d, "000005e03f8000000b0001000000"),
            (0x41d, "000005e03f0000000c0001000000"),
            (0x41d, "000005de42bb8000060001000000"),
            (0x41d, "000005de3f8000000b0001000000"),
            (0x41d, "000005de3f0000000c0001000000"),
        ],
    );
    out.clear();
    let assist = ProgressionEvent::Assist {
        id: 2,
        share: halcyon_sim::AssistShare::Full,
        gold: Some(230.),
    }
    .into();
    assert!(append(&world, &mut out, &assist, |_| false));
    assert!(out.is_empty());
    append(&world, &mut out, &assist, |_| true);
    // ff8a37e1 #39245, one helper.
    assert_frames(
        &out,
        &[
            (0x41d, "000005dd43660000060001000000"),
            (0x41d, "000005dd3f8000000b0001000000"),
            (0x41d, "000005dd3f8000000c0001000000"),
        ],
    );
}

#[test]
fn aral_redeclaration_preserves_assist_gold_without_a_second_payment() {
    let mut world = World::new(15, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
    world.use_aral_lane().unwrap();
    for i in 0..6 {
        world.entities.set_position(
            i,
            Position {
                x: (i % 2) as f32,
                y: 0.,
            },
        );
    }
    // Both helpers must actually damage the victim during the assist window.
    let mut hit = std::collections::BTreeSet::new();
    for helper in [3, 5] {
        world.command(helper, Command::Attack(1)).unwrap();
    }
    for _ in 0..40 {
        for event in world.step() {
            if let Event::Combat(halcyon_sim::CombatEvent::Damage {
                source, target: 1, ..
            }) = event
            {
                hit.insert(source);
            }
        }
        if hit.contains(&3) && hit.contains(&5) {
            break;
        }
    }
    assert!(hit.contains(&3) && hit.contains(&5));
    for helper in [3, 5] {
        world.command(helper, Command::Stop).unwrap();
    }
    world.entities.set_hp(0, 0.1);
    world.command(6, Command::Attack(1)).unwrap();
    let assist = (0..16)
        .flat_map(|_| world.step())
        .find(|ev| {
            matches!(
                ev,
                Event::Progression(ProgressionEvent::Assist { id: 3, .. })
            )
        })
        .expect("shared assist");
    let mut body = HeroSpawnBody::default();
    set_spawn(&world, &mut body, world.entities.view(2));
    assert_eq!((body.gold, body.cumulative_gold), (2093.75, 2093.75));
    let mut out = Vec::new();
    assert!(append(&world, &mut out, &assist, |_| false));
    assert!(out.is_empty());
    world.entities.set_gold(2, 93);
    set_spawn(&world, &mut body, world.entities.view(2));
    assert_eq!((body.gold, body.cumulative_gold), (93.75, 2093.75));
}

#[test]
fn rise_two_kill_awards_do_not_consume_passive_or_lane_credits() {
    let mut world = World::new(15, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    let mut out = Vec::new();
    for (victim, amount) in [(2, 375), (4, 250)] {
        let reward = ProgressionEvent::GoldAward {
            id: 1,
            amount,
            reward: RewardSource::HeroKill {
                victim,
                extra_quarters: 0,
            },
        }
        .into();
        assert!(append(&world, &mut out, &reward, |_| false));
        let before = out.len();
        for source in [
            RewardSource::PeriodicIncome,
            RewardSource::LaneLastHit,
            RewardSource::Bounty,
        ] {
            let other = ProgressionEvent::GoldAward {
                id: 1,
                amount,
                reward: source,
            }
            .into();
            assert!(!append(&world, &mut out, &other, |_| true));
        }
        assert_eq!(out.len(), before);
        assert!(append(&world, &mut out, &reward, |_| true));
    }
    assert_frames(
        &out,
        &[
            (0x41d, "000005dc43bb8000060001000000"),
            (0x41c, "000005dcffffffff3f80000029000000000000000000"),
            (0x41d, "000005dc3f800000090001000000"),
            (0x41d, "000005dc437a0000060001000000"),
            (0x41c, "000005dcffffffff3f80000029000000000000000000"),
            (0x41d, "000005dc3f800000090001000000"),
        ],
    );
}

#[test]
fn rise_uncredited_tower_death_only_changes_the_death_total() {
    let mut world = World::new(3, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    let mut out = Vec::new();
    let death = LifecycleEvent::Death {
        id: 1,
        killer: 2009,
    }
    .into();
    append_combat(&mut out, &world, &death, |_| true);
    // c65272bb #14430 and #29774 with the victim mapped to seat 0.
    assert_frames(
        &out[1..],
        &[(0x41c, "000005dcffffffff3f8000002a000000000000000000")],
    );
    out.clear();
    for (id, ambient) in [(1, false), (2, true)] {
        let event = ProgressionEvent::CreepScore { id, ambient }.into();
        append(&world, &mut out, &event, |_| true);
    }
    // c65272bb #11008, last hit then ambient credit.
    assert_frames(
        &out,
        &[
            (0x41d, "000005dc3f8000000e0001000000"),
            (0x41d, "000005dc3f8000000f0001000000"),
            (0x41d, "000005dd3f8000000d0001000000"),
        ],
    );
}

#[test]
fn rise_death_resets_only_a_nonempty_streak_and_never_replays_it() {
    let mut world = World::new(3, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    for (killer, victim) in [(1, 2), (4, 1)] {
        world
            .entities
            .set_position(killer - 1, Position { x: 0., y: 0. });
        world
            .entities
            .set_position(victim - 1, Position { x: 1., y: 0. });
        world.entities.set_hp(victim - 1, 0.1);
        world
            .command(killer as u32, Command::Attack(victim as u32))
            .unwrap();
        let events =
            (0..12)
                .map(|_| world.step())
                .find(|frame| {
                    frame.iter().any(|event| matches!(event,
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == victim as u32
            ))
                })
                .expect("hero death");
        let mut live = Vec::new();
        for ev in events {
            match ev {
                Event::Lifecycle(LifecycleEvent::Death { .. }) => {
                    append_combat(&mut live, &world, &ev, |_| true)
                }
                Event::Progression(ProgressionEvent::GoldAward {
                    reward: RewardSource::HeroKill { .. },
                    ..
                }) => {
                    assert!(append(&world, &mut live, &ev, |_| true));
                }
                _ => {}
            }
        }
        if victim == 1 {
            assert_frames(
                &live[1..],
                &[
                    (0x41c, "000005dcffffffff3f8000002a000000000000000000"),
                    (0x41d, "000005dc3f8000000a0001000000"),
                    (0x41d, "000005dc00000000090101000000"),
                    (0x41d, "000005df437a0000060001000000"),
                    (0x41c, "000005dfffffffff3f80000029000000000000000000"),
                    (0x41d, "000005df3f800000090001000000"),
                ],
            );
        }
        let mut baseline = Vec::new();
        use crate::replication::messages;
        let mut recording = Vec::new();
        for id in [killer, victim] {
            let actor = world.entities.view(id - 1);
            messages::append_hero_snapshot(&mut baseline, &world, actor);
            messages::append_hero_snapshot_for(
                &mut recording,
                &world,
                actor,
                messages::HeroSnapshot::Recording,
            );
        }
        let is_counter = |m: &Message| {
            m.known_opcode() == Some(crate::Opcode::ModifyActorResource)
                && ResourceChange::read_body(&m.body)
                    .is_ok_and(|r| COUNTER_RESOURCES.contains(&r.resource()))
        };
        assert!(!recording.iter().any(is_counter));
        baseline.retain(is_counter);
        if victim == 1 {
            assert_frames(
                &baseline,
                &[
                    (0x41d, "000005df3f800000090101000000"),
                    (0x41d, "000005dc3f8000000a0101000000"),
                ],
            );
        }
    }
}

#[test]
fn aral_minion_uses_separate_credit_damage_and_xp_orders() {
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::Fields;
    let mut w = World::from_data(17, 6, halcyon_data::GameData::builtin()).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.tick = halcyon_sim::ARAL_PREP_TICKS + 3 * halcyon_sim::TICK_HZ - 1;
    w.step();
    let index = w
        .entities
        .iter()
        .position(|e| e.team == 0 && e.type_id == EntityTemplate::RangedMinion.as_raw())
        .unwrap();
    let target = w.entities[index].id;
    let pos = Position::default();
    w.entities.set_position(index, pos);
    for seat in [2, 4, 5] {
        w.entities.set_position(seat, Position { x: 1., y: 0. });
    }
    let mut out = Vec::new();
    for source in [6, 3, 5] {
        w.entities
            .set_hp(index, if source == 5 { 0.1 } else { 1000. });
        w.command(source, Command::Attack(target)).unwrap();
        let events = (0..40).map(|_| w.step()).find(|ev| ev.iter().any(|e| {
            matches!(e,Event::Combat(halcyon_sim::CombatEvent::Damage {source: attacker,target: victim,..}) if *attacker == source && *victim==target)
        })).expect("minion impact");
        w.command(source, Command::Stop).unwrap();
        for event in events {
            if matches!(
                event,
                Event::Progression(
                    ProgressionEvent::GoldAward {
                        reward: RewardSource::LaneLastHit,
                        ..
                    } | ProgressionEvent::CreepScore { .. }
                        | ProgressionEvent::AmbientGold { .. }
                        | ProgressionEvent::XpGain {
                            reward: RewardSource::Bounty,
                            ..
                        }
                )
            ) {
                append_declared_award(&w, &mut out, &event);
            }
        }
    }
    let account = w.ambient_gold(6).unwrap();
    // ARAL 00 #6850-6860, after actor 4536 dies. Only the starting
    // instance varies with the number of projectiles and effects in flight.
    for message in &mut out {
        if let Fields::BuffApplication(mut buff) = message.fields().unwrap() {
            let first = u32::from(wire_id(account.first_instance)) - 1;
            buff.prefix.instance = 4869 + (buff.prefix.instance - first);
            *message = buff.to_message().unwrap();
        }
        message.pad_transport_body();
    }
    assert_frames(
        &out,
        &[
            (0x41d, "000005e0428c0000060000000000"),
            (0x41d, "000005e03f8000000e0001000000"),
            (0x41d, "000005e03f8000000f0001000000"),
            (
                0x43f,
                "000005e1000005e1340000001305002c00014252000000000000000000000000000000000000",
            ),
            (0x41d, "000005e142520000060001000000"),
            (
                0x43f,
                "000005e1000005e1bc0000001306002d00350000000000000000000000000000000000000000",
            ),
            (0x41d, "000005e13f8000000d0001000000"),
            (0x41d, "000005de3f8000000d0001000000"),
            (0x41d, "000005e04099999a080001000000"),
            (0x41d, "000005e14099999a080001000000"),
            (0x41d, "000005de4099999a080001000000"),
        ],
    );
    let mut replay = Vec::new();
    append_counter_snapshot(&mut replay, &w, 6);
    assert_eq!(replay.len(), 2);
    let mut spawn = HeroSpawnBody::default();
    set_spawn(&w, &mut spawn, w.entities.view(5));
    let (pending, _) = w.pending_passive_income(w.entities.view(5));
    assert_eq!(spawn.gold, w.entities.gold(5) as f32 + 0.5 + pending);
    let stats = crate::replication::result_frames::statistics_snapshot(&w).unwrap();
    let Fields::MatchStatistics(stats) = stats.fields().unwrap() else {
        panic!("missing 048D")
    };
    assert_eq!(stats.slot(5).unwrap().ambient_gold_input, 52.5);
    assert_eq!(stats.slot(4).unwrap().ambient_gold_input, 0.);
    let first = account.first_instance;
    w.tick += AmbientPayout::DURATION_TICKS;
    replay.clear();
    append_counter_snapshot(&mut replay, &w, 6);
    assert_eq!(replay, [ambient_stacks(6, first, 53)]);
}

/// Definition, instance and stacks of the lane payouts sent for `id`.
fn ambient_grants(batch: &[Message], id: u32) -> Vec<(BuffDefinition, u32, u16)> {
    let actor = u32::from(wire_id(id));
    batch
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(halcyon_protocol::Fields::BuffApplication(b)) if b.prefix.target == actor => [
                BuffDefinition::AmbientGoldPayout,
                BuffDefinition::AmbientGoldStacks,
            ]
            .into_iter()
            .find(|d| d.as_raw() == b.prefix.definition)
            .map(|d| (d, b.prefix.instance, b.extras.unwrap().stacks)),
            _ => None,
        })
        .collect()
}

/// Pays `earner` for two actual minion kills by `finisher`, then checks that
/// `reveal` shows the earner again without repeating either live payout.
fn check_ambient_after_reveal(earner: usize, finisher: usize, reveal: fn(&mut crate::Room, usize)) {
    use crate::replication::messages::{HeroSnapshot, append_hero_snapshot_for};
    fn drain(rx: &mut tokio::sync::mpsc::Receiver<crate::transport::Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(crate::transport::Delivery::into_records)
            .collect()
    }
    crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Ringo, |r, rx| {
        let id = r.world.entities[earner].id;
        let finisher_id = r.world.entities[finisher].id;
        r.world.entities.set_position(0, Position { x: 2., y: 4. });
        r.world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        for _ in 0..=3 * halcyon_sim::TICK_HZ {
            r.tick();
        }
        r.world
            .entities
            .set_position(finisher, Position { x: 1., y: 4. });
        r.world
            .entities
            .set_position(earner, Position { x: 1.5, y: 4. });
        r.tick();
        assert!(r.visible[0].contains(&id));
        assert!(r.scene_views[0].knows(id));
        drain(rx);
        let team = 1 - r.world.entities[earner].team;
        let mut live = Vec::new();
        for paid in 1..=2 {
            let index = (0..r.world.entities.len())
                .find(|&i| {
                    let e = &r.world.entities[i];
                    e.kind == Kind::Minion && e.team == team && r.world.entities.hp(i) > 0.
                })
                .expect("first wave");
            let target = r.world.entities[index].id;
            r.world
                .entities
                .set_position(index, Position { x: 0., y: 4. });
            r.world.entities.set_hp(index, 0.1);
            r.world
                .command(finisher_id, Command::Attack(target))
                .unwrap();
            for _ in 0..60 {
                r.tick();
                live.extend(ambient_grants(&drain(rx), id));
                if live.len() == 2 * paid {
                    break;
                }
            }
            assert_eq!(live.len(), 2 * paid, "{live:?}");
        }
        r.world.command(finisher_id, Command::Stop).unwrap();
        // 8033dd36 #6988 and #10565. Each payout has its own instance.
        let instances: std::collections::HashSet<_> = live.iter().map(|g| g.1).collect();
        assert_eq!(instances.len(), live.len());
        let stacks: u16 = live
            .iter()
            .filter(|g| g.0 == BuffDefinition::AmbientGoldStacks)
            .map(|g| g.2)
            .sum();

        reveal(r, earner);
        assert!(r.visible[0].contains(&id));
        assert_eq!(ambient_grants(&drain(rx), id), []);

        let account = r.world.ambient_gold(id).unwrap();
        assert_eq!(account.stacks, stacks);
        let active = account.active(r.world.tick).count();
        assert!(active > 0, "the last payout must still be running");
        let first = u32::from(wire_id(account.first_instance));
        for target in [HeroSnapshot::Client(None), HeroSnapshot::Recording] {
            let mut snapshot = Vec::new();
            let actor = r.world.entities.view(earner);
            append_hero_snapshot_for(&mut snapshot, &r.world, actor, target);
            let mut restored = ambient_grants(&snapshot, id);
            assert_eq!(
                restored.pop(),
                Some((BuffDefinition::AmbientGoldStacks, first, stacks))
            );
            assert_eq!(restored.len(), active);
            assert!(
                restored
                    .iter()
                    .all(|g| g.0 == BuffDefinition::AmbientGoldPayout)
            );
        }
    });
}

#[tokio::test]
async fn aral_enemy_leaving_fog_does_not_repeat_ambient_payouts() {
    check_ambient_after_reveal(3, 1, |r, earner| {
        let id = r.world.entities[earner].id;
        let seen = r.world.entities.position(earner);
        let hidden = r.world.entities.position(5);
        r.world.entities.set_position(earner, hidden);
        r.tick();
        assert!(!r.visible[0].contains(&id));
        r.world.entities.set_position(earner, seen);
        r.tick();
    });
}

#[tokio::test]
async fn aral_ally_returning_to_sight_does_not_repeat_ambient_payouts() {
    check_ambient_after_reveal(2, 0, |r, earner| {
        let id = r.world.entities[earner].id;
        let mut state = r.world.entities.view(earner).visibility_state();
        state.stealthed = false;
        state.true_sight_mask = 0;
        r.world.entities.set_visibility_state(earner, state);
        assert!(!r.world.in_brush(r.world.entities.position(earner)));
        r.visibility_rows[0].remove(&(id, 0));
        assert!(r.visible[0].remove(&id));
        r.replicate(&[]);
    });
}

#[tokio::test]
async fn aral_stealthed_ally_returning_to_sight_does_not_repeat_ambient_payouts() {
    check_ambient_after_reveal(2, 0, |r, earner| {
        let id = r.world.entities[earner].id;
        let mut state = r.world.entities.view(earner).visibility_state();
        state.stealthed = true;
        r.world.entities.set_visibility_state(earner, state);
        assert!(r.visible[0].remove(&id));
        r.replicate(&[]);
    });
}
