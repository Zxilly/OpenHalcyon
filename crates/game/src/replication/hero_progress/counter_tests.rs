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
    // On first sight only the existing recipient needs deltas. The
    // other receives a post-update 03F3 with the new balance.
    let position = room.world.entities.position(3);
    room.world.entities.set_hp(0, 100.);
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
            shared: false,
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
        reward: RewardSource::HeroKill { victim: 1 },
    }
    .into();
    assert!(append(&world, &mut out, &kill, |_| true));
    for id in [5, 3] {
        let assist = ProgressionEvent::Assist {
            id,
            shared: true,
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
        shared: false,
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
            reward: RewardSource::HeroKill { victim },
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
        append_counter_snapshot(&mut baseline, &world, killer as u32);
        assert!(baseline.is_empty());
    }
}
