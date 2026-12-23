use halcyon_sim::LifecycleEvent;

use super::*;

#[tokio::test]
async fn only_registered_seats_receive_fanout_and_rejoin_skips_past_events() {
    use crate::{Peer, host::manager::Rooms};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    let host = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    host.reserve(Reservation {
        match_id: id,
        players: (0..6).map(|_| Uuid::new_v4()).collect(),
        teams: vec![],
        talent_levels: vec![],
        mode: "casual_aral".into(),
        difficulty: None,
    })
    .unwrap();
    let shared = host.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let wire_buffs = room.wire_buff_instances.clone();
    for (i, seat) in room.seats.iter_mut().enumerate() {
        let actor = 1500 + i as u32;
        let mut enter = actor.to_be_bytes().to_vec();
        enter.extend([1, 0]);
        for msg in [
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            Message::known(crate::Opcode::ConfirmSceneOwner, enter),
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            seat.preamble.observe(&msg, actor);
        }
        seat.world_actor_written = i < 2;
        let (tx, _rx) = mpsc::channel(4);
        seat.peers[0] = Some(Peer {
            wire_buffs: wire_buffs.clone(),
            generation: i as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
    }
    let death = [Event::Lifecycle(LifecycleEvent::Death { id: 3, killer: 6 })];
    let collect = |room: &mut Room| {
        let mut frames = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
        let tick = room.aral_announcements.prepare(&room.world, &death);
        collect_into_frames(room, &tick, &mut frames);
        frames
            .into_iter()
            .map(|f| f.phase4_impacts_health)
            .collect::<Vec<_>>()
    };
    let groups = collect(&mut room);
    assert_eq!(groups[0].len(), 7);
    assert_eq!(groups[1], groups[0]);
    assert!(groups[2..].iter().all(Vec::is_empty));
    room.seats[2].world_actor_written = true;
    assert!(collect(&mut room).iter().all(Vec::is_empty));
}

#[test]
fn first_wave_and_hero_kill_follow_actual_events_once_per_room() {
    let mut world = World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let mut state = Announcements::default();
    for _ in 1..15 * halcyon_sim::TICK_HZ {
        let events = world.step();
        assert!(state.events(&world, &events).is_empty());
    }
    let spawn = world.step();
    let wave = state.events(&world, &spawn);
    assert_eq!(wave.len(), 7);
    for (row, recipient) in wave.iter().zip((1500u32..=1505).rev().chain([NONE])) {
        assert!(recordable(&row.body));
        assert_eq!(&row.body[..4], &recipient.to_be_bytes());
        assert_eq!(&row.body[..4], &row.body[4..8]);
    }
    assert!(state.events(&world, &spawn).is_empty());
    let death = Event::Lifecycle(LifecycleEvent::Death { id: 5, killer: 2 });
    let first = state.events(&world, std::slice::from_ref(&death));
    assert_eq!(first.len(), 7);
    assert!(
        first
            .iter()
            .all(|m| recordable(&m.body) && m.body[4..8] == 1501u32.to_be_bytes())
    );
    assert!(
        state
            .events(&world, std::slice::from_ref(&death))
            .is_empty()
    );
    let mut other = Announcements::default();
    assert!(
        other
            .events(
                &world,
                &[
                    Event::Lifecycle(LifecycleEvent::Death { id: 1, killer: 502 }),
                    death
                ]
            )
            .is_empty()
    );
}

#[test]
fn blitz_suppresses_early_wave_announcement_and_emits_match_start_at_unlock() {
    let mut world = World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_blitz().unwrap();
    let mut state = Announcements::default();
    // First Blitz minion wave spawns at t=5s while `def=255` prep is still active:
    // must emit ZERO `0x0435` announcements during prep (`#339`).
    for _ in 1..halcyon_sim::map_blitz::BLITZ_PREP_TICKS {
        let events = world.step();
        assert!(
            state.events(&world, &events).is_empty(),
            "Blitz must not emit 0x0435 during prep tick {}",
            world.tick
        );
    }
    // At `tick == BLITZ_PREP_TICKS` (15.0s), emit 7x `BlitzMatchStart` (`0xc109_1f9b`).
    let unlock_events = world.step();
    let announced = state.events(&world, &unlock_events);
    assert_eq!(announced.len(), 7);
    for (row, recipient) in announced.iter().zip((1500u32..=1505).rev().chain([NONE])) {
        assert!(recordable(&row.body));
        let body = halcyon_protocol::AnnouncementBody::read_exact(&row.body).unwrap();
        assert_eq!(body.recipient, recipient);
        assert_eq!(body.subject, recipient);
        assert_eq!(body.key, halcyon_protocol::AnnouncementKey::BlitzMatchStart);
    }
    assert!(state.events(&world, &unlock_events).is_empty());
}

#[test]
fn all_thirty_aral_groups_match_210_independent_recipient_records() {
    let mut count = 0;
    for line in include_str!("../fixtures/aral_announcements.tsv")
        .lines()
        .skip(1)
    {
        let columns = line.split_whitespace().collect::<Vec<_>>();
        let [
            capture,
            frame,
            teams,
            trigger,
            source,
            victim,
            streak,
            bodies,
        ] = columns[..]
        else {
            panic!("{line}")
        };
        let teams = teams.bytes().map(|b| b - b'1').collect::<Vec<_>>();
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&teams).unwrap();
        world.use_aral_lane().unwrap();
        let source = source.parse::<u32>().unwrap();
        let streak = streak.parse().unwrap();
        let mut announcements = Announcements::default();
        let mut rows = Vec::new();
        match trigger {
            "wave" => {
                world.tick = halcyon_sim::ARAL_PREP_TICKS - 1;
                let spawn = world.step();
                rows = announcements.events(&world, &spawn);
            }
            "first" | "streak" | "shutdown" => {
                let mut tick = TickAnnouncements::default();
                let victim = victim.parse::<u32>().unwrap() - u32::from(wire_id(0));
                let credit = HeroDefeat {
                    killer: source - u32::from(wire_id(0)),
                    kill_streak: if trigger == "shutdown" { 1 } else { streak },
                    victim_streak: if trigger == "shutdown" { streak } else { 0 },
                };
                tick.defeat(&world, victim, credit, trigger == "first");
                tick.append_to(&mut rows);
            }
            "ace" => {
                rows = announcements.events(
                    &world,
                    &[ObjectiveEvent::Ace {
                        team: source as u8 - 1,
                    }
                    .into()],
                );
            }
            "crystal" => {
                world.winner = Some(source as u8 - 1);
                append_game_over(&world, &mut rows);
            }
            _ => panic!("{trigger}"),
        }
        let expected = bodies.split(',').collect::<Vec<_>>();
        assert_eq!(rows.len(), expected.len(), "capture {capture} #{frame}");
        assert_eq!(rows.len(), 7);
        for (mut row, bytes) in rows.into_iter().zip(expected) {
            let expected = crate::modes::aral::fixtures::bytes(bytes);
            assert!(row.is(crate::Opcode::MakeAnnouncement));
            assert_eq!(row.body, expected, "capture {capture} #{frame}");
            assert_eq!(recordable(&row.body), trigger != "crystal");
            row.pad_transport_body();
            assert_eq!(row.body.len(), 30);
            assert_eq!(recordable(&row.body), trigger != "crystal");
            *row.body.last_mut().unwrap() = 1;
            assert!(!recordable(&row.body));
            count += 1;
        }
    }
    assert_eq!(count, 210);
}

#[test]
fn blitz_clock_crosses_each_warning_once_and_does_not_pay_first_blood() {
    use halcyon_sim::map_blitz::BlitzVariant;
    let mut world = World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_blitz_variant(BlitzVariant::Revamp).unwrap();
    let mut state = Announcements::default();
    let mut keys = vec![];
    for _ in 0..=BlitzVariant::Revamp.prep_ticks() + BlitzVariant::Revamp.duration_ticks() {
        let events = world.step();
        let group = state.events(&world, &events);
        if !group.is_empty() {
            assert_eq!(group.len(), 7);
            assert!(group.iter().all(|m| recordable(&m.body)));
            let key = AnnouncementBody::read_exact(&group[0].body).unwrap().key;
            keys.push((world.blitz_state().unwrap().remaining_ticks / TICK_HZ, key));
            assert!(state.events(&world, &events).is_empty());
        }
    }
    assert_eq!(
        keys,
        [
            (150, Key::BlitzMatchStart),
            (60, Key::BlitzOneMinuteRemaining),
            (30, Key::BlitzThirtySecondsRemaining),
            (10, Key::BlitzTenSecondsRemaining),
            (0, Key::BlitzOvertime),
        ]
    );
    let death = LifecycleEvent::Death { id: 2, killer: 1 }.into();
    assert!(
        state
            .events(&world, &[death, LifecycleEvent::End { winner: 0 }.into()])
            .is_empty()
    );
}

#[test]
fn record_filter_keeps_unknowns_and_arbitrary_payloads_out_of_the_replay() {
    let packet = AnnouncementBody {
        recipient: 1504,
        subject: 1501,
        key: Key::HeroKillsShutdown,
        arg: NONE,
        param1: NONE,
        param2: NONE,
    };
    assert!(recordable(&packet.encode().body));
    for invalid in [
        AnnouncementBody {
            key: Key::Unknown(0x1234_5678),
            ..packet
        },
        AnnouncementBody {
            param2: 1,
            ..packet
        },
        AnnouncementBody {
            subject: NONE,
            ..packet
        },
        AnnouncementBody {
            recipient: 1522,
            ..packet
        },
        AnnouncementBody {
            arg: FIRST_BLOOD_GOLD,
            ..packet
        },
    ] {
        assert!(!recordable(&invalid.encode().body));
    }
}

#[test]
fn double_kill_places_the_third_streak_after_the_second_increment_on_this_tick() {
    let mut world = World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_aral_lane().unwrap();
    let mut groups = TickAnnouncements::default();
    for (victim, kill_streak) in [(2, 2), (4, 3)] {
        groups.defeat(
            &world,
            victim,
            HeroDefeat {
                killer: 1,
                kill_streak,
                victim_streak: 0,
            },
            false,
        );
    }
    let streak = |set_mode| {
        ResourceChange {
            actor: 1500,
            value: 1.,
            index: ActorResource::KillStreak.raw(),
            set_mode,
            flags: [1, 0],
        }
        .message()
    };
    let mut visible = vec![streak(1), streak(0), streak(0), streak(1)];
    groups.append_to(&mut visible);
    assert_eq!(visible.len(), 11);
    assert!(
        visible[..3]
            .iter()
            .all(|m| ResourceChange::read(m).is_some())
    );
    let mut hidden = Vec::new();
    groups.append_to(&mut hidden);
    assert_eq!(hidden.len(), 7);
    for (expected, actual) in hidden.iter().zip(&visible[3..10]) {
        assert_eq!(expected.body, actual.body);
        let row = AnnouncementBody::read_exact(&actual.body).unwrap();
        assert_eq!((row.key, row.subject), (Key::HeroKillsImpressive, 1500));
    }
}

#[test]
fn blitz_next_point_wins_starts_at_fourteen_and_never_repeats_or_survives_surrender() {
    let mut world = World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_blitz().unwrap();
    let point = |total| {
        ObjectiveEvent::BlitzPoints {
            team: 1,
            points: 1,
            source: 2,
            target: 1,
            total,
        }
        .into()
    };
    let mut state = Announcements::default();
    assert!(state.events(&world, &[point(13)]).is_empty());
    let rows = state.events(&world, &[point(14)]);
    assert_eq!(rows.len(), 7);
    for row in &rows {
        let packet = AnnouncementBody::read_exact(&row.body).unwrap();
        assert_eq!(packet.key, Key::BlitzFinalPoint);
        assert!(recordable(&row.body));
    }
    assert!(state.events(&world, &[point(14), point(15)]).is_empty());
    assert!(world.begin_blitz_surrender(1));
    assert!(
        Announcements::default()
            .events(&world, &[point(14)])
            .is_empty()
    );
}
