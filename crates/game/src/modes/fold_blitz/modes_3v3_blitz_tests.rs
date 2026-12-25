use super::*;
use crate::host::manager::Rooms;
use crate::modes::scene::mode_variables::{
    COUNTDOWN_DURATION_KEY, COUNTDOWN_PAUSED_KEY, COUNTDOWN_START_KEY, TEAM_1_SCORE_KEY,
    TEAM_2_SCORE_KEY,
};
use crate::replication::messages;
use crate::transport;
use crate::{Message, wire_opcode};
use halcyon_data::{EntityTemplate, TalentLevels};
use halcyon_protocol::{
    BuffChange, EntitySpawnBody, Fields, LiveFields, SoloStructure, TalentSelection,
    ce::{KnownQueue, NativeMode},
};
use halcyon_sim::ObjectiveEvent;
use halcyon_sim::{Command, Event, Kind, TICK_HZ};
use halcyon_types::{MatchHost, Reservation};
use std::num::NonZeroU8;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn six_players() -> Vec<Uuid> {
    (0..6).map(|_| Uuid::new_v4()).collect()
}

fn check_blitz_starters(messages: &[Message]) {
    let start = messages
        .iter()
        .position(|m| m.is(crate::Opcode::ItemGrant))
        .unwrap();
    let order = [1505, 1503, 1501, 1504, 1502, 1500];
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.is(crate::Opcode::ItemGrant))
            .count(),
        12
    );
    for (chunk, actor) in messages[start..].as_chunks::<3>().0.iter().zip(order) {
        for (message, item, instance) in [(&chunk[0], 457, 2000), (&chunk[1], 526, 2001)] {
            assert!(message.is(crate::Opcode::ItemGrant));
            let grant =
                halcyon_protocol::ItemGrantBody::read_exact_or_padded(&message.body).unwrap();
            assert_eq!(
                (grant.actor, grant.item, grant.instance),
                (actor, item, instance)
            );
        }
        let Fields::BuffApplication(buff) = chunk[2].fields().unwrap() else {
            panic!("missing camera adjustment")
        };
        assert_eq!(
            (
                buff.prefix.target,
                buff.prefix.source,
                buff.prefix.definition,
                buff.prefix.duration_bits
            ),
            (actor, actor, 1062, 0xbc00)
        );
        assert!(buff.extras.is_none());
    }
}

#[tokio::test]
async fn pure_blitz_initial_declarations_match_six_seat_capture() {
    use crate::{Opcode, RoomPhase};

    let data = halcyon_data::GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(std::sync::Arc::clone(data)),
    );
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: six_players(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "blitz_pvp_pure".into(),
            talent_levels: Vec::new(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    for (index, name) in ["Ringo", "Gwen", "Alpha", "Kestrel", "Catherine", "Baron"]
        .into_iter()
        .enumerate()
    {
        room.world.select_hero(index, name, data).unwrap();
        room.picks[index].name = name.into();
    }
    prepare_world(&mut room).unwrap();
    room.phase(RoomPhase::Loading);
    // 20bfc7d1, client 0, messages 396..491. Other seats have different
    // numbers of draft refreshes, so anchor at the first hero.
    let declarations: [(u32, usize, &[u32]); 6] = [
        (1505, 8, &[585, 586, 596, 273, 132]),
        (1503, 7, &[663, 664, 669, 152, 273, 132]),
        (1501, 7, &[807, 809, 812, 273, 132]),
        (1504, 7, &[369, 273, 132]),
        (1502, 9, &[682, 685, 273, 132]),
        (1500, 7, &[273, 132]),
    ];
    for seat in 0..6 {
        let opening = control_opening(&mut room, seat);
        let mut frames = opening.iter().skip_while(|m| !m.is(Opcode::HeroSpawn));
        for (actor, cooldowns, _) in declarations {
            let frame = frames.next().unwrap();
            assert!(frame.is(Opcode::HeroSpawn));
            let hero = halcyon_protocol::HeroSpawnBody::read_body(&frame.body).unwrap();
            assert_eq!(hero.actor, actor);
            for _ in 0..cooldowns {
                let init = frames.next().unwrap();
                assert!(init.is(Opcode::InitCooldown));
                let body =
                    halcyon_protocol::InitCooldownBody::read_exact_or_padded(&init.body).unwrap();
                assert_eq!(body.owner, actor);
            }
        }
        for slot in (0..16u8).rev() {
            let frame = frames.next().unwrap();
            assert!(frame.is(Opcode::EntitySpawn));
            let object = EntitySpawnBody::read_body(&frame.body).unwrap();
            assert_eq!((object.actor, object.slot), (2000 + u32::from(slot), slot));
        }
        for (actor, _, definitions) in declarations {
            for &definition in definitions {
                let frame = frames.next().unwrap();
                assert!(frame.is(Opcode::ApplyBuffExtended));
                let Fields::BuffApplication(buff) = frame.fields().unwrap() else {
                    panic!("missing hero passive")
                };
                assert_eq!(
                    (buff.prefix.target, u32::from(buff.prefix.definition)),
                    (actor, definition)
                );
            }
        }
        // Repeated in both six-seat traces. 255 begins on the first
        // post-start update. 174 alone has the extended store operands.
        let pad: Vec<_> = frames
            .filter_map(|frame| {
                let Fields::BuffApplication(buff) = frame.fields().ok()? else {
                    return None;
                };
                let prefix = buff.prefix;
                (matches!(prefix.definition, 173 | 174 | 254..=256)
                    && (1500..1506).contains(&prefix.target))
                .then_some((
                    prefix.target,
                    prefix.source,
                    prefix.definition,
                    prefix.duration_bits,
                    frame.opcode,
                ))
            })
            .collect();
        let expected: Vec<_> = declarations
            .into_iter()
            .flat_map(|(actor, _, _)| {
                [
                    (actor, actor, 256, 0x3e00, 0x043e),
                    (actor, actor, 254, 0x4d00, 0x043e),
                    (actor, actor, 174, 0x3e00, 0x043f),
                    (actor, actor, 173, 0xbc00, 0x043e),
                ]
            })
            .collect();
        assert_eq!(pad, expected);
    }
}

#[tokio::test]
async fn blitz_accepts_native_control_loading_and_existing_data_peers() {
    use crate::{Opcode, RoomPhase};

    for (queue, mixed_streams) in [
        ("blitz_pvp_pure", false),
        ("blitz_pvp_pure", true),
        ("blitz_pvp_ranked", false),
        ("blitz_pvp_revamp", false),
    ] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        let players = six_players();
        let handle = |seat| if seat == 4 { "小鱼" } else { "Guest" };
        rooms
            .reserve_with_handles(
                Reservation {
                    match_id: id,
                    players: players.clone(),
                    teams: vec![0, 1, 0, 1, 0, 1],
                    mode: queue.into(),
                    talent_levels: Vec::new(),
                    difficulty: None,
                },
                [(players[4], handle(4).to_owned())].into(),
            )
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let mut receivers = Vec::new();
        for &player in &players {
            let (tx, rx) = mpsc::channel(64);
            assert_eq!(
                room.attach(player, tx, watch::channel(false).0).unwrap().1,
                0
            );
            receivers.push(rx);
        }
        // Six original streams saw the catalog once, 1..6 refreshes in
        // descending arrival order and every ready, pick and lock.
        let mut draft = vec![Vec::new(); players.len()];
        for request in [
            Message::known(Opcode::DraftRefreshRequest, [0; 6]),
            halcyon_protocol::DraftAction::ReadyControl { control: 0 }.encode(),
            halcyon_protocol::DraftAction::SelectHeroWithSkin {
                hero_id: u32::from(EntityTemplate::Ringo.as_raw()),
                skin_id: halcyon_data::skins::default_skin_hash("Ringo"),
                padding: Some([0; 6]),
            }
            .encode(),
        ] {
            for (seat, records) in draft.iter_mut().enumerate() {
                records.extend(room.receive(seat, 0, request.clone()).unwrap());
            }
        }
        for (seat, records) in draft.iter_mut().enumerate() {
            let out = room
                .receive(
                    seat,
                    0,
                    halcyon_protocol::DraftAction::LockHero { confirm: 0 }.encode(),
                )
                .unwrap();
            assert!(!out.iter().any(|m| m.is(Opcode::DraftTransitionToLoading)));
            if seat == 5 {
                let roster = halcyon_protocol::DraftRosterBody::read_body(&out[0].body).unwrap();
                assert!((6.9..=7.0).contains(&roster.remaining_seconds));
                assert_eq!(roster.slots[4].display_name.trimmed_str(), Some(handle(4)));
            }
            records.extend(out);
        }
        assert_eq!(room.phase, RoomPhase::Loading);
        room.last_roster -= std::time::Duration::from_millis(100);
        room.tick();
        assert!(room.seats.iter().all(|s| !s.loading_roster_sent));
        room.phase_start -= std::time::Duration::from_secs(7);
        room.tick();
        room.tick();
        assert!(room.seats.iter().all(|s| s.loading_roster_sent));
        for (seat, (rx, records)) in receivers.iter_mut().zip(draft.iter_mut()).enumerate() {
            records.extend(
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(transport::Delivery::into_records),
            );
            for (opcode, expected) in [
                (Opcode::DraftRefreshRequest, 6 - seat),
                (Opcode::DraftReadyControl, 6),
                (Opcode::DraftSelectHero, 6),
                (Opcode::DraftLockHero, 6),
                (Opcode::DraftTransitionToLoading, 1),
                (Opcode::DraftCatalogEntry, 0),
                (Opcode::EndMatch, 0),
            ] {
                assert_eq!(
                    records.iter().filter(|m| m.is(opcode)).count(),
                    expected,
                    "seat {seat} {opcode:?}"
                );
            }
        }
        let control_count = if mixed_streams { 5 } else { 6 };
        let mut owner_notices = vec![Vec::new(); control_count];
        let owner_id = |m: &Message| {
            m.is(Opcode::ConfirmSceneOwner).then(|| {
                halcyon_protocol::ConfirmSceneOwnerBody::read_padded(&m.body)
                    .unwrap()
                    .0
                    .actor
            })
        };
        for (seat, notices) in owner_notices.iter_mut().enumerate() {
            room.receive(
                seat,
                0,
                Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            )
            .unwrap();
            let mut owner = [0u8; 6];
            owner[..4].copy_from_slice(&(1500 + seat as u32).to_be_bytes());
            owner[4] = 1;
            let opening = room
                .receive(seat, 0, Message::known(Opcode::ConfirmSceneOwner, owner))
                .unwrap();
            assert!(opening.iter().any(|m| m.is(Opcode::SceneSettings)));
            assert!(!opening.iter().any(|m| m.is(Opcode::SceneLoadedDismiss)));
            let heroes: Vec<_> = opening
                .iter()
                .filter(|m| m.is(Opcode::HeroSpawn))
                .map(|m| halcyon_protocol::HeroSpawnBody::read_body(&m.body).unwrap())
                .collect();
            assert_eq!(heroes.len(), 6);
            for hero in heroes {
                assert_eq!(hero.item_count, 0);
                let mut expected_mask = [0; 8];
                expected_mask[hero.team as usize] = EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
                assert_eq!(
                    hero.visibility_required,
                    EntitySpawnBody::VISIBILITY_ALL_REQUIRED
                );
                assert_eq!(hero.visibility_mask, expected_mask);
            }
            notices.extend(opening.iter().filter_map(owner_id));
            assert_eq!(
                opening
                    .iter()
                    .filter(|m| m.is(Opcode::SceneReadyConfirm))
                    .count(),
                seat
            );
            assert_eq!(room.phase, RoomPhase::Loading);
            let confirmed = room
                .receive(seat, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
                .unwrap();
            if mixed_streams || seat != 5 {
                assert_eq!(
                    confirmed.as_slice(),
                    [Message::known(Opcode::SceneReadyConfirm, [0; 6])]
                );
            } else {
                assert!(confirmed[0].is(Opcode::SceneLoadedDismiss));
                assert!(confirmed[1].is(Opcode::SceneReadyConfirm));
                assert!(confirmed[2].is(Opcode::SceneLoadedDismiss));
                assert!(confirmed.last().unwrap().is(Opcode::StartMatch));
                if room.is_standard_blitz() {
                    assert_eq!(confirmed.len(), 22);
                    check_blitz_starters(&confirmed);
                } else {
                    assert_eq!(confirmed.len(), 4);
                }
            }
        }
        if mixed_streams {
            assert_eq!(room.phase, RoomPhase::Loading);
            let (tx, _rx) = mpsc::channel(64);
            let (_, channel, _, opening) = room
                .attach(players[5], tx, watch::channel(false).0)
                .unwrap();
            assert_eq!(channel, 1);
            assert!(opening.iter().any(|m| m.is(Opcode::SceneSettings)));
            check_blitz_starters(&opening);
        }
        assert_eq!(room.phase, RoomPhase::Running);
        assert!(room.seats.iter().all(|seat| seat.gameplay_peer().is_some()));
        for (seat, (rx, mut notices)) in receivers.iter_mut().zip(owner_notices).enumerate() {
            let messages: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(transport::Delivery::into_records)
                .collect();
            let other_ready = mixed_streams || seat != 5;
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.is(Opcode::SceneLoadedDismiss))
                    .count(),
                2 * usize::from(other_ready)
            );
            if room.is_standard_blitz() && other_ready {
                check_blitz_starters(&messages);
            }
            let late: Vec<_> = messages
                .iter()
                .filter(|m| m.is(Opcode::PlayerLoadedScene))
                .map(|m| {
                    let loaded = halcyon_protocol::PlayerLoadedSceneBody::read_padded(&m.body)
                        .unwrap()
                        .0;
                    assert_eq!(
                        loaded.player_name.trimmed_str(),
                        Some(handle(loaded.seat as usize))
                    );
                    loaded.seat as usize
                })
                .collect();
            assert_eq!(late, (seat + 1..control_count).collect::<Vec<_>>());
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.is(Opcode::RequestSceneSnapshot))
                    .count(),
                late.len()
            );
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.is(Opcode::SceneReadyConfirm))
                    .count(),
                control_count - 1 - seat
            );
            notices.extend(messages.iter().filter_map(owner_id));
            notices.sort_unstable();
            assert_eq!(
                notices,
                (1500..1500 + control_count as u32).collect::<Vec<_>>()
            );
            assert_eq!(
                messages.iter().filter(|m| m.is(Opcode::StartMatch)).count(),
                usize::from(mixed_streams || seat != 5)
            );
        }
        if !room.is_standard_blitz() {
            continue;
        }
        for (tick, count) in [(1, 0), (2, 6), (3, 0), (10, 0)] {
            room.world.tick = tick;
            let mut frames = vec![crate::replication::SeatTickFrame::default(); 6];
            crate::modes::scene::spawn_stage::collect_into_frames(&mut room, &mut frames);
            for frame in frames {
                let definitions: Vec<_> = frame
                    .phase1_declare_aoi
                    .iter()
                    .filter_map(|message| {
                        let Fields::BuffApplication(buff) = message.fields().ok()? else {
                            return None;
                        };
                        Some(buff.prefix.definition)
                    })
                    .collect();
                assert_eq!(definitions.iter().filter(|&&def| def == 255).count(), count);
                if tick == 10 {
                    assert_eq!(definitions, [256, 254, 174].repeat(6));
                }
            }
        }
        if !mixed_streams {
            room.world.tick = 16 * TICK_HZ;
            let position = room.world.entities.position(0);
            room.world.entities.set_position(1, position);
            room.replicate(&[]);
            for seat in &mut room.seats {
                seat.world_actor_written = true;
            }
            // The six public streams carry the same padded 0424 for the
            // visible target, including the stream that submitted it.
            let echo = Message::known(Opcode::RequestModifyBasicAttackTarget, [0, 0, 5, 221, 0, 0]);
            assert_eq!(
                room.receive(0, 0, echo.clone()).unwrap(),
                std::slice::from_ref(&echo)
            );
            for (index, rx) in receivers.iter_mut().enumerate() {
                let witnessed = std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(transport::Delivery::into_records)
                    .filter(|m| m == &echo)
                    .count();
                assert_eq!(witnessed, usize::from(index != 0));
            }
        }
    }
}

#[tokio::test]
async fn a_dead_hero_receives_only_its_observed_projectile_impact_on_a_visible_target() {
    use halcyon_sim::{CombatEvent, Position};

    for (target_visible, same_socket, expected) in [
        (true, true, true),
        (false, true, false),
        (true, false, false),
    ] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        let player = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: vec![],
                mode: "blitz_bots_solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        room.world
            .select_hero(0, "Viola", halcyon_data::GameData::builtin())
            .unwrap();
        room.picks[0].name = "Viola".into();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        let enter_world = |room: &mut crate::Room| {
            room.seats[0].loading_roster_sent = true;
            room.receive(
                0,
                0,
                Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            )
            .unwrap();
            room.receive(
                0,
                0,
                Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            )
            .unwrap();
            room.receive(
                0,
                0,
                Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            )
            .unwrap();
            assert!(room.seats[0].preamble.confirmed());
            room.seats[0].world_actor_written = true;
        };
        enter_world(&mut room);
        room.world.tick = 16 * TICK_HZ;
        for index in 0..6 {
            room.world.entities[index].bot = false;
        }
        let enemy = 1;
        let friend = 2;
        assert_eq!(room.world.entities[enemy].team, 1);
        assert_eq!(room.world.entities[friend].team, 0);
        let enemy_home = room.world.entities.position(enemy);
        let target_pos = Position { x: 3., y: 0. };
        room.world
            .entities
            .set_position(0, Position { x: -1., y: 0. });
        room.world.entities.set_position(enemy, target_pos);
        room.world.entities.set_position(friend, target_pos);
        room.replicate(&[]);
        while rx.try_recv().is_ok() {}
        let source = room.world.entities[0].id;
        let target = room.world.entities[enemy].id;
        assert!(room.scene_views[0].knows(source));
        assert!(room.scene_views[0].knows(target));
        room.world.command(source, Command::Attack(target)).unwrap();
        let launch_tick = (0..20)
            .find_map(|_| {
                let events = room.world.step();
                room.replicate(&events);
                events
                    .iter()
                    .any(|event| {
                        matches!(event,
                            Event::Combat(CombatEvent::Attack { source: a, target: b, .. })
                                if *a == source && *b == target
                        )
                    })
                    .then_some(room.world.tick)
            })
            .expect("Viola must release the normal ranged basic");
        let mut observed_release = false;
        while let Ok(delivery) = rx.try_recv() {
            observed_release |= delivery.into_records().iter().any(|message| {
                crate::replication::npc_attack::actors(message) == Some((source, target))
            });
        }
        assert!(observed_release);

        let death = room.world.apply_true_damage(source, f32::MAX);
        assert_eq!(room.world.entities.hp(0), 0.);
        room.replicate(&death);
        if !target_visible {
            room.world.entities.set_position(enemy, enemy_home);
        }
        if !same_socket {
            room.detach(0, 0, generation);
            let (tx, new_rx) = mpsc::channel(128);
            room.attach(player, tx, watch::channel(false).0).unwrap();
            enter_world(&mut room);
            rx = new_rx;
        }
        while rx.try_recv().is_ok() {}

        let mut observed_impact = 0;
        let mut authoritative_impact = false;
        for _ in 0..20 {
            let events = room.world.step();
            authoritative_impact |= events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::Damage { source: a, target: b, presentation: Some(p), .. })
                  if *a == source && *b == target && p.basic_projectile_release_tick == Some(launch_tick)
            ));
            room.replicate(&events);
            while let Ok(delivery) = rx.try_recv() {
                for message in delivery.into_records() {
                    if matches!(message.fields(),
                        Ok(Fields::HealthImpact { source: a, target: b, .. })
                          if a == u32::from(messages::wire_id(source))
                            && b == u32::from(messages::wire_id(target))
                    ) {
                        assert!(crate::transport::recording::is_recordable_message(
                            message.clone()
                        ));
                        observed_impact += 1;
                    }
                }
            }
            if authoritative_impact {
                assert_eq!(room.visible[0].contains(&target), target_visible);
                break;
            }
        }
        assert!(
            authoritative_impact,
            "the delayed shot must resolve after its caster dies"
        );
        assert_eq!(
            observed_impact,
            usize::from(expected),
            "{target_visible} {same_socket}"
        );
    }
}

#[tokio::test]
async fn gwen_impact_after_death_reaches_only_connections_that_saw_the_launch() {
    use crate::replication::npc_projectile;
    use crate::room::Peer;
    use crate::{Opcode, RoomPhase};
    use halcyon_sim::{CombatEvent, Position};

    let data = halcyon_data::GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(std::sync::Arc::clone(data)),
    );
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: six_players(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "blitz_pvp_pure".into(),
            talent_levels: Vec::new(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    prepare_world(&mut room).unwrap();
    room.world.enable_builtin_hero_kits();
    room.world.select_hero(0, "Gwen", data).unwrap();
    room.picks[0].name = "Gwen".into();
    room.phase(RoomPhase::Running);
    room.world.tick = 16 * TICK_HZ;
    let mut receivers = Vec::new();
    for i in 0..6 {
        let (tx, rx) = mpsc::channel(128);
        room.seats[i].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let x = if i == 0 { -1. } else { 3. };
        room.world.entities.set_position(i, Position { x, y: 0. });
        receivers.push(rx);
    }
    let source = room.world.entities[0].id;
    let target = room.world.entities[1].id;
    room.replicate(&[]);
    assert!(
        room.scene_views
            .iter()
            .all(|view| view.knows(source) && view.knows(target))
    );
    for rx in &mut receivers {
        while rx.try_recv().is_ok() {}
    }
    room.world.command(source, Command::Attack(target)).unwrap();
    let mut attack_tick = None;
    let launch_tick = (0..20)
        .find_map(|_| {
            let events = room.world.step();
            let parities = room.next_attack_parities(&events);
            room.replicate(&events);
            for event in &events {
                if matches!(event, Event::Combat(CombatEvent::Attack { source: a, target: b, .. })
                    if (*a, *b) == (source, target))
                {
                    attack_tick = Some(room.world.tick);
                }
            }
            let launch = events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::GwenProjectile { source: a, target: b, .. })
                    if (*a, *b) == (source, target))
            });
            if launch {
                // Seat 2 had a compatible target registration but did not see the shot.
                room.scene_views[2].release_effect(source);
            }
            npc_projectile::publish(&mut room, &events, &parities);
            launch.then_some(room.world.tick)
        })
        .expect("Gwen must launch before taking lethal damage");
    assert!(attack_tick.is_some_and(|tick| tick < launch_tick));
    let mut timer_instance = None;
    for (i, rx) in receivers.iter_mut().enumerate() {
        let records: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .collect();
        let fire = records
            .iter()
            .position(|message| message.is(Opcode::FireProjectile));
        assert_eq!(fire.is_some(), i != 2, "seat {i}");
        let timers: Vec<_> = records
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                let Fields::BuffApplication(buff) = message.fields().ok()? else {
                    return None;
                };
                (buff.prefix.definition == 808).then_some((index, buff))
            })
            .collect();
        assert_eq!(timers.len(), usize::from(i != 2), "seat {i}");
        if let Some((index, buff)) = timers.first() {
            assert_eq!(Some(*index), fire.map(|index| index + 1));
            assert_eq!(buff.prefix.source, u32::from(messages::wire_id(source)));
            assert_eq!(buff.prefix.target, buff.prefix.source);
            assert_eq!(buff.prefix.duration_bits, 0x3c6e);
            assert_eq!(buff.suffix, [0; 6]);
            assert_eq!(
                *timer_instance.get_or_insert(buff.prefix.instance),
                buff.prefix.instance
            );
            assert!(transport::recording::is_recordable_message(
                records[*index].clone()
            ));
        }
    }

    let death = room.world.apply_true_damage(source, f32::MAX);
    room.replicate(&death);
    // Seat 3 has a new socket generation even though the scene still knows both roles.
    room.seats[3].peers[1].as_mut().unwrap().generation += 1;
    let mut authoritative = false;
    for _ in 0..20 {
        let events = room.world.step();
        room.replicate(&events);
        if events.iter().any(|event| {
            matches!(event, Event::Combat(CombatEvent::Damage {
                source: a, target: b, presentation: Some(p), ..
            }) if (*a, *b) == (source, target) && p.basic_projectile_release_tick == attack_tick)
        }) {
            authoritative = true;
            break;
        }
    }
    assert!(
        authoritative,
        "the launched shot must hit after the caster dies"
    );
    for (i, rx) in receivers.iter_mut().enumerate() {
        let impacts = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .filter(|message| {
                matches!(message.fields(), Ok(Fields::HealthImpact {
                    source: a, target: b, ..
                }) if (a, b) == (u32::from(messages::wire_id(source)), u32::from(messages::wire_id(target))))
            })
            .count();
        assert_eq!(impacts, usize::from(!matches!(i, 2 | 3)), "seat {i}");
    }
}

#[tokio::test]
async fn blitz_reconnect_restores_learned_skills_and_the_fogged_scoreboard_roster() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve_with_handles(
            Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: vec![],
                mode: "blitz_bots_solo".into(),
                difficulty: None,
            },
            [(player, "Alpha".to_owned())].into(),
        )
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, _rx) = mpsc::channel(32);
    let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world.tick = 200;
    room.world.entities[0].type_id = EntityTemplate::Lyra.as_raw();
    room.world.entities.set_ability_ranks(0, [4, 3, 2]);
    room.seats[0].control_world = true;
    room.detach(0, 0, generation);

    let (tx, mut rx) = mpsc::channel(32);
    let (_, channel, _, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    assert_eq!(channel, 0);
    room.seats[0].world_actor_written = true;
    let snap = Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]);
    let owner = Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]);
    let ready = Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]);
    room.receive(0, 0, snap).unwrap();
    let opening = room.receive(0, 0, owner).unwrap();
    room.receive(0, 0, ready).unwrap();
    assert!(room.seats[0].preamble.confirmed());
    let player_info = opening
        .iter()
        .filter(|m| m.is(crate::Opcode::PlayerInfo))
        .map(|m| halcyon_protocol::PlayerInfoBody::read_summary_prefix(&m.body).unwrap())
        .find(|info| info.actor_id == 1500)
        .unwrap();
    assert_eq!(player_info.player_name.trimmed_str(), Some("Alpha"));
    let hero_declarations = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| m.is(crate::Opcode::HeroSpawn))
            .map(|m| {
                let body =
                    halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                (body.actor, body.slot)
            })
            .collect::<Vec<_>>()
    };
    let known = hero_declarations(&opening);
    let owner_spawn = opening
        .iter()
        .filter(|m| m.is(crate::Opcode::HeroSpawn))
        .map(|m| halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .find(|s| s.actor == 1500)
        .unwrap();
    assert_eq!(owner_spawn.ability_levels, [4, 3, 2]);
    assert_eq!(owner_spawn.ability_cooldown_flags, [1; 3]);
    assert!(
        !opening.iter().any(|m| m.is(crate::Opcode::InitCooldown)),
        "unlearned opening presets disable the three restored buttons"
    );
    assert_eq!(
        known.len(),
        6,
        "mid-match reconnect must declare all 6 roster heroes for complete scoreboard/KDA/items"
    );
    // Fogged enemy heroes must remain hidden on the map (no ModifyVisibility(true) emitted).
    let enemy_actor = u32::from(messages::wire_id(room.world.entities[1].id));
    let enemy_spawn = opening
        .iter()
        .find_map(|m| {
            m.is(crate::Opcode::HeroSpawn)
                .then(|| halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
                .flatten()
                .filter(|b| b.actor == enemy_actor)
        })
        .expect("fogged enemy HeroSpawn on reconnect");
    assert_eq!(
        enemy_spawn.visibility_mask[usize::from(room.world.entities[0].team) + 1],
        0,
        "fogged enemy HeroSpawn must keep viewer team visibility bit masked off"
    );
    assert!(solo_settlement_roster(&room, 0).is_empty());
    while rx.try_recv().is_ok() {}

    let buyer = room.world.entities[1].id;
    let known_buyer = room.world.entities[0].id;
    let item = halcyon_sim::BasicItem::WeaponBlade;
    room.world.purchase(buyer, item).unwrap();
    room.world.purchase(known_buyer, item).unwrap();
    let scores = [2, 7, 0, 0, 4, 0];
    for (index, value) in scores.into_iter().enumerate() {
        room.world.entities.set_mode_score(index, value);
    }
    room.world.winner = Some(0);
    room.phase(crate::RoomPhase::Ending);
    room.finish_world();
    let settlement = rx.try_recv().unwrap().into_records();
    assert!(
        hero_declarations(&settlement).is_empty(),
        "settlement must not redeclare already-known roster heroes"
    );
    let result_start = scores.len();
    for (index, frame) in settlement[..result_start].iter().enumerate() {
        let score = halcyon_protocol::AttributeChange::read(frame).unwrap();
        assert_eq!(score.actor, 1500 + index as u32);
        assert_eq!(score.value, scores[index] as f32);
        assert_eq!(
            score.index,
            halcyon_protocol::AttributeChange::BLITZ_POINTS_INDEX
        );
        assert_eq!(score.set_mode, 1);
        assert!(crate::transport::recording::is_recordable_message(
            frame.clone()
        ));
    }
    assert!(settlement[result_start].is(crate::Opcode::PostMatchStats));
    assert!(settlement[result_start + 1].is(crate::Opcode::EndMatch));
    let Fields::MatchStatistics(stats) = settlement[result_start].fields().unwrap() else {
        panic!("expected terminal statistics");
    };
    for index in 0..6 {
        assert_eq!(stats.slot(index).unwrap().player, 1500 + index as u32);
    }
    assert_eq!(
        stats.slot((buyer - 1) as usize).unwrap().items[0],
        item.template(),
    );
    assert_eq!(
        stats.slot((known_buyer - 1) as usize).unwrap().items[0],
        item.template(),
    );
}

#[tokio::test]
async fn casual_3v3_full_room_lifecycle_draft_opening_jungle_shop_and_victory() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players = six_players();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "3v3_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut rxs = Vec::new();
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(32);
        let (_, _, _, initial) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(initial[0].opcode, wire_opcode::MatchSettings);
        assert_eq!(&initial[0].body[16..18], &[3, 3]);
        assert!(
            String::from_utf8_lossy(&initial[0].body[32..96])
                .starts_with(NativeMode::CasualFold.asset())
        );
        assert_eq!(initial.last().unwrap().opcode, wire_opcode::DraftRosterFull);
        rxs.push(rx);
        // Lock hero in draft on channel 0.
        let lock = Message::known(crate::Opcode::DraftLockHero, []);
        room.receive(seat, 0, lock).unwrap();
    }
    {
        let room = shared.lock().unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Loading);
        assert!(room.world.halcyon_fold_state().is_some());
        assert!(
            room.world
                .entities
                .iter_views()
                .take(6)
                .all(|e| e.gold() == 600)
        );
    }
    // Attach game connections (channel 1) for all 6 seats.
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(32);
        let (_, ch, _, spawn_batch) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        if seat == 0 {
            assert!(
                spawn_batch
                    .iter()
                    .any(|m| m.opcode == wire_opcode::SceneSettings)
            );
            assert!(
                spawn_batch
                    .iter()
                    .any(|m| m.opcode == wire_opcode::ModifyGameModeVar)
            );
            assert!(
                spawn_batch
                    .iter()
                    .filter(|m| m.opcode == wire_opcode::EntitySpawn)
                    .count()
                    >= 11
            );
            assert!(
                spawn_batch
                    .iter()
                    .any(|m| m.opcode == wire_opcode::HeroSpawn)
            );
        }
    }
    // Damage enemy crystal to shatter and verify reason 0 EndMatch.
    {
        let mut room = shared.lock().unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Running);
        let crystal_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        let cid = room.world.entities[crystal_idx].id;
        room.world.entities.set_hp(crystal_idx, 1.0);
        let position = room.world.entities.position(crystal_idx);
        room.world.entities.set_position(0, position);
        room.world.command(1, Command::Attack(cid)).unwrap();
        for _ in 0..20 {
            room.tick();
            if room.world.winner.is_some() {
                break;
            }
        }
        assert_eq!(room.world.winner, Some(0));
        let end =
            crate::replication::result_frames::crystal_end("3v3_pvp_casual", &room.world).unwrap();
        assert!(matches!(
            end.fields().unwrap(),
            Fields::MatchRequest {
                team_word: 1,
                reason: 0,
                ..
            }
        ));
    }
}

#[tokio::test]
async fn blitz_room_roster_0459_talents_0440_flyouts_and_score_endmatch() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players = six_players();
    let mut grants: Vec<TalentLevels> = vec![Default::default(); 6];
    grants[0].insert(EntityTemplate::Ringo.as_raw(), NonZeroU8::new(10).unwrap());
    rooms
        .reserve(Reservation {
            talent_levels: grants,
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "blitz_3v3".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(32);
        let (_, _, _, initial) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(initial[0].opcode, wire_opcode::MatchSettings);
        assert!(
            String::from_utf8_lossy(&initial[0].body[32..96])
                .starts_with(NativeMode::Blitz.asset())
        );
        let roster = initial.last().unwrap();
        assert_eq!(roster.opcode, wire_opcode::DraftRosterFull);
        let total = f32::from_be_bytes(roster.body[4..8].try_into().unwrap());
        assert!((total - 300.0).abs() < 0.01);
        room.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
    }
    let mut game_rxs = Vec::new();
    for &p in &players {
        let mut room = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(32);
        let (_, ch, _, _) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        game_rxs.push(rx);
    }
    while game_rxs[1].try_recv().is_ok() {}
    // Equip Blitz Talent Slot0 (Lv 10) for seat 0 and verify 0x0484 broadcast + weapon increase.
    {
        let mut room = shared.lock().unwrap();
        let before_wp = room.world.entities[0].weapon_power();
        let ack = room
            .receive(0, 1, TalentSelection::Slot0.request())
            .unwrap();
        assert!(ack.len() >= 3);
        assert!(matches!(
            ack[1].fields().unwrap(),
            Fields::Live(LiveFields::TalentEquipped(eq))
                if eq.actor == 1500 && eq.selection == TalentSelection::Slot0 && eq.level == 10
        ));
        assert!(ack.iter().any(|m| m.is(crate::Opcode::ApplyBuffExtended)));
        assert!(room.world.entities[0].weapon_power() > before_wp);
    }
    let _talent_broadcast = game_rxs[1].try_recv().unwrap();

    // Revamp scores two per hero and three per turret or sentry.
    {
        let mut room = shared.lock().unwrap();
        room.world.tick = 25 * halcyon_sim::TICK_HZ;
        for obj_idx in 0..5 {
            if obj_idx < 2 {
                let tid = room
                    .world
                    .entities
                    .iter_views()
                    .find(|e| room.world.blitz_structure_slot(e.id) == Some(15 - obj_idx as u8))
                    .unwrap()
                    .id;
                let i = room
                    .world
                    .entities
                    .iter()
                    .position(|e| e.id == tid)
                    .unwrap();
                room.world.entities.set_hp(i, 1.0);
                let position = room.world.entities.position(i);
                room.world.entities.set_position(0, position);
                room.world.command(1, Command::Attack(tid)).unwrap();
            } else {
                let hero_idx = [1, 3, 5][obj_idx - 2];
                room.world.entities.set_hp(hero_idx, 1.0);
                let position = room.world.entities.position(0);
                room.world.entities.set_position(hero_idx, position);
                let hid = room.world.entities[hero_idx].id;
                room.world.command(1, Command::Attack(hid)).unwrap();
            }
            for _ in 0..20 {
                room.tick();
                if room.world.entities.attack_target(0).is_none() {
                    break;
                }
            }
        }
        while room.world.winner.is_none() {
            let target_id = room
                .world
                .blitz_state()
                .unwrap()
                .objectives
                .iter()
                .find_map(|o| (o.team != 0).then_some(o.members[0]).flatten())
                .expect("living blitz objective");
            let idx = room
                .world
                .entities
                .iter()
                .position(|e| e.id == target_id)
                .unwrap();
            room.world.entities.set_hp(idx, 1.0);
            let position = room.world.entities.position(idx);
            room.world.entities.set_position(0, position);
            room.world.command(1, Command::Attack(target_id)).unwrap();
            for _ in 0..20 {
                room.tick();
                if room.world.winner.is_some() {
                    break;
                }
            }
        }
        assert_eq!(room.world.winner, Some(0));
        assert!(room.world.blitz_state().unwrap().team_points[0] >= 15);
        let end =
            crate::replication::result_frames::score_or_time_end("blitz_3v3", &room.world).unwrap();
        assert!(matches!(
            end.fields().unwrap(),
            Fields::MatchRequest {
                team_word: 1,
                reason: 3,
                ..
            }
        ));
    }
    let mut saw_flyout = false;
    let mut saw_mode_var = false;
    while let Ok(delivery) = game_rxs[1].try_recv() {
        for msg in delivery.into_records() {
            if msg.opcode == wire_opcode::ShowFlyoutText {
                saw_flyout = true;
            }
            if msg.opcode == wire_opcode::ModifyGameModeVar {
                saw_mode_var = true;
            }
        }
    }
    assert!(saw_flyout);
    assert!(saw_mode_var);
}

#[tokio::test]
async fn five_v_five_pvp_surrender_broadcasts_five_slot_board_and_settles() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1, 0, 1, 0, 1],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(32);
        room.attach(p, tx, watch::channel(false).0).unwrap();
        let lock = halcyon_protocol::draft::DraftAction::LockHero { confirm: 1 }.encode();
        room.receive(seat, 0, lock).unwrap();
    }
    let mut rxs = Vec::with_capacity(10);
    for &p in &players {
        let mut room = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(32);
        let (_, ch, _, _) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        rxs.push(rx);
    }
    for rx in &mut rxs {
        while rx.try_recv().is_ok() {}
    }

    // Red team (seats 1, 3, 5, 7, 9) passes 4/5 majority across ch=1 once past 12:00 (720s).
    shared.lock().unwrap().world.tick = 720 * halcyon_sim::TICK_HZ;
    let yes_padded = Message::known(crate::Opcode::SetSurrenderStateRequest, [1, 0, 0, 0, 0, 0]);
    let yes_compact = Message::aral_surrender_request();
    let red_seats = [1usize, 3, 5, 7];
    for (idx, &seat) in red_seats.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let vote = if idx % 2 == 0 {
            yes_padded.clone()
        } else {
            yes_compact.clone()
        };
        room.receive(seat, 1, vote).unwrap();
    }

    let boards: Vec<_> = rxs[1]
        .try_recv()
        .unwrap()
        .into_records()
        .into_iter()
        .chain(
            std::iter::from_fn(|| rxs[1].try_recv().ok())
                .flat_map(transport::Delivery::into_records),
        )
        .filter(|m| m.opcode == wire_opcode::TeamSurrenderStateChanged)
        .collect();
    assert_eq!(boards.len(), 4);
    let Fields::Live(LiveFields::TeamSurrenderBoard(final_board)) =
        boards.last().unwrap().fields().unwrap()
    else {
        panic!("expected TeamSurrenderBoard for 5v5");
    };
    assert_eq!(final_board.wire_team, 2);
    assert_eq!(final_board.count, 5);
    assert_eq!(final_board.phase, 2);
    assert_eq!(&final_board.actors[..5], &[1501, 1503, 1505, 1507, 1509]);
    assert_eq!(&final_board.votes[..5], &[1, 1, 1, 1, 0]);

    {
        let mut room = shared.lock().unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert_eq!(room.world.winner, Some(0));
        room.finish_world();
    }
    let mut saw_surrender_end = false;
    while let Ok(delivery) = rxs[0].try_recv() {
        for msg in delivery.into_records() {
            if msg.opcode == wire_opcode::EndMatch {
                assert_eq!(msg.body, [0, 0, 0, 1, 2, 0]);
                saw_surrender_end = true;
            }
        }
    }
    assert!(saw_surrender_end);
}

#[tokio::test]
async fn solo_and_three_per_side_surrender_pass_without_bot_stalls() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 4, None);
    // 1) 5v5 Solo Bots (`ch == 0`, 1 human + 9 bots) passes immediately on single human YES.
    let solo_id = Uuid::new_v4();
    let solo_player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: solo_id,
            players: vec![solo_player],
            teams: Vec::new(),
            mode: "5v5_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Easy),
        })
        .unwrap();
    let solo_room = rooms.room(solo_id).unwrap();
    let (tx, mut rx) = mpsc::channel(32);
    {
        let mut room = solo_room.lock().unwrap();
        room.attach(solo_player, tx, watch::channel(false).0)
            .unwrap();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        room.phase(crate::RoomPhase::Running);
        room.seats[0].loading_roster_sent = true;
        room.seats[0].world_actor_written = true;
        // Drive ch=0 scene preamble confirmation to confirm gameplay stream.
        let snap = Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]);
        let owner = Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]);
        let ready = Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]);
        room.receive(0, 0, snap).unwrap();
        room.receive(0, 0, owner).unwrap();
        room.receive(0, 0, ready).unwrap();
        assert!(room.seats[0].preamble.confirmed());
        room.receive(0, 0, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert_eq!(room.world.winner, Some(1));
    }
    let mut boards = Vec::new();
    while let Ok(delivery) = rx.try_recv() {
        for m in delivery.into_records() {
            if m.opcode == wire_opcode::TeamSurrenderStateChanged {
                boards.push(m);
            }
        }
    }
    assert_eq!(boards.len(), 1);
    let Fields::Live(LiveFields::TeamSurrenderBoard(solo_board)) = boards[0].fields().unwrap()
    else {
        panic!("expected 5-slot board for 5v5 solo surrender");
    };
    assert_eq!(solo_board.count, 5);
    assert_eq!(solo_board.phase, 2);
    assert_eq!(&solo_board.votes[..5], &[1; 5]);

    // 2) 3v3 PvP Casual (`ch == 1`, 3 per side) uses 3-slot AralSurrenderBoard and passes on 3rd YES.
    let pvp3_id = Uuid::new_v4();
    let pvp3_players = six_players();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: pvp3_id,
            players: pvp3_players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "3v3_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let pvp3_room = rooms.room(pvp3_id).unwrap();
    for (seat, &p) in pvp3_players.iter().enumerate() {
        let mut room = pvp3_room.lock().unwrap();
        let (tx, _) = mpsc::channel(16);
        room.attach(p, tx, watch::channel(false).0).unwrap();
        room.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
    }
    let mut rxs3 = Vec::new();
    for &p in &pvp3_players {
        let mut room = pvp3_room.lock().unwrap();
        let (tx, rx) = mpsc::channel(16);
        let (_, ch, _, _) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        rxs3.push(rx);
    }
    while rxs3[0].try_recv().is_ok() {}
    pvp3_room.lock().unwrap().world.tick = 720 * halcyon_sim::TICK_HZ;
    for seat in [0usize, 2] {
        pvp3_room
            .lock()
            .unwrap()
            .receive(seat, 1, Message::aral_surrender_request())
            .unwrap();
    }
    let msg3 = std::iter::from_fn(|| rxs3[0].try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .filter(|m| m.opcode == wire_opcode::TeamSurrenderStateChanged)
        .last()
        .unwrap();
    assert!(matches!(
        msg3.fields().unwrap(),
        Fields::Live(LiveFields::AralSurrenderBoard(b)) if b.wire_team == 1 && b.phase == 2 && b.votes == [1, 1, 0]
    ));

    // 3) 3v3 Solo Bots (`solo_bots`, 1 human + 5 bots) passes immediately on single human YES with 3-slot board.
    let solo3_id = Uuid::new_v4();
    let solo3_player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: solo3_id,
            players: vec![solo3_player],
            teams: Vec::new(),
            mode: "solo_bots".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Hard),
        })
        .unwrap();
    let solo3_room = rooms.room(solo3_id).unwrap();
    let (tx0, _) = mpsc::channel(16);
    let (tx1, mut rx1) = mpsc::channel(16);
    {
        let mut room = solo3_room.lock().unwrap();
        room.attach(solo3_player, tx0, watch::channel(false).0)
            .unwrap();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        room.attach(solo3_player, tx1, watch::channel(false).0)
            .unwrap();
        while rx1.try_recv().is_ok() {}
        room.receive(0, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert_eq!(room.world.winner, Some(1));
    }
    let msg_solo3 = std::iter::from_fn(|| rx1.try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .filter(|m| m.opcode == wire_opcode::TeamSurrenderStateChanged)
        .last()
        .unwrap();
    assert!(matches!(
        msg_solo3.fields().unwrap(),
        Fields::Live(LiveFields::AralSurrenderBoard(b)) if b.wire_team == 1 && b.phase == 2 && b.votes == [1, 1, 1]
    ));
}

#[tokio::test]
async fn solo_queues_backfill_only_bot_modes_and_enter_running() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 8, None);
    for (mode, total_heroes, asset, is_blitz_mode) in [
        ("blitz_bots_solo", 6usize, "*GameMode_Blitz_SoloBots*", true),
        ("solo_bots", 6, "*GameMode_HF_SoloBots*", false),
        ("standard_bots_solo", 6, "*GameMode_HF_SoloBots*", false),
        (
            "battle_royale_bots_solo",
            6,
            "*GameMode_Aral_SoloBots*",
            false,
        ),
        ("5v5_practice", 1, "*GameMode_5v5_Practice*", false),
    ] {
        let id = Uuid::new_v4();
        let player = Uuid::new_v4();
        let grants = if is_blitz_mode {
            let mut map = TalentLevels::default();
            map.insert(EntityTemplate::Ringo.as_raw(), NonZeroU8::new(10).unwrap());
            vec![map]
        } else {
            Vec::new()
        };
        rooms
            .reserve(Reservation {
                talent_levels: grants,
                match_id: id,
                players: vec![player],
                teams: Vec::new(),
                mode: mode.into(),
                difficulty: (mode != "5v5_practice").then_some(halcyon_data::BotDifficulty::Medium),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        assert_eq!(room.picks.len(), total_heroes);
        assert_eq!(
            room.world
                .entities
                .iter_views()
                .filter(|e| e.kind == Kind::Hero)
                .count(),
            total_heroes
        );
        assert_eq!(
            room.world
                .entities
                .iter_views()
                .filter(|e| e.kind == Kind::Hero && e.bot)
                .count(),
            total_heroes - 1
        );
        assert!(room.solo_scene());
        let (tx0, _rx0) = mpsc::channel(32);
        let (_, ch0, _, _) = room.attach(player, tx0, watch::channel(false).0).unwrap();
        assert_eq!(ch0, 0);
        if mode == "5v5_practice" {
            assert!(room.world.is_5v5_enabled());
            assert_eq!(crate::modes::scene::players(&room).count(), 1);
            let roster = room.roster_update(Some(0));
            let draft = halcyon_protocol::DraftRosterBody::read_body(&roster.body).unwrap();
            assert_eq!(draft.slots[0].occupied, 1);
            assert!(draft.slots[1..].iter().all(|slot| slot.occupied == 0));
            let lock = halcyon_protocol::draft::DraftAction::LockHero { confirm: 1 }.encode();
            room.receive(0, 0, lock).unwrap();
        } else {
            room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
                .unwrap();
        }
        assert_eq!(room.phase, crate::RoomPhase::Loading);

        // Solo-scene opening builds native map frames for Fold/Blitz/ARAL before ch=0 RequestSceneSnapshot.
        if total_heroes == 6 {
            let opening = solo_opening(&mut room, 0)
                .unwrap()
                .expect("expected solo_opening batch for 6-hero bot queue");
            assert!(
                opening
                    .iter()
                    .any(|m| m.opcode == wire_opcode::SceneSettings)
            );
        } else if mode == "5v5_practice" {
            let opening = crate::modes::scene::solo_opening(&mut room, 0).unwrap();
            for opcode in [crate::Opcode::PlayerInfo, crate::Opcode::HeroSpawn] {
                assert_eq!(opening.iter().filter(|m| m.is(opcode)).count(), 1);
            }
        }

        // Dual-channel attach works seamlessly as well.
        let (tx1, _rx1) = mpsc::channel(32);
        let (_, ch1, _, _) = room.attach(player, tx1, watch::channel(false).0).unwrap();
        assert_eq!(ch1, 1);
        assert_eq!(room.phase, crate::RoomPhase::Running);
        if is_blitz_mode {
            let ack = room
                .receive(0, 1, TalentSelection::Slot0.request())
                .unwrap();
            assert!(ack.len() >= 3);
            assert!(ack.iter().any(|m| m.is(crate::Opcode::ApplyBuffExtended)));
            assert_eq!(room.world.entities.gold(0), 6000);
        }
        assert_eq!(KnownQueue::parse(mode).unwrap().asset(), asset);
    }

    for pvp_blitz in ["blitz_pvp_revamp", "blitz_pvp_pure"] {
        let id = Uuid::new_v4();
        let players = six_players();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: players.clone(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: pvp_blitz.into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        for (seat, &p) in players.iter().enumerate() {
            let mut room = shared.lock().unwrap();
            let (tx, _) = mpsc::channel(16);
            room.attach(p, tx, watch::channel(false).0).unwrap();
            room.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
                .unwrap();
        }
        for &p in &players {
            let mut room = shared.lock().unwrap();
            let (tx, _) = mpsc::channel(16);
            let (_, ch, _, _) = room.attach(p, tx, watch::channel(false).0).unwrap();
            assert_eq!(ch, 1);
        }
        assert_eq!(shared.lock().unwrap().phase, crate::RoomPhase::Running);
    }
}

fn assert_no_non_hero_03f3_and_valid_cff0_skins(batch: &[Message]) {
    for msg in batch {
        if msg.opcode == wire_opcode::HeroSpawn {
            let raw = u16::from_be_bytes(msg.body[2..4].try_into().unwrap());
            assert!(
                raw != 329 && non_hero_skin(EntityTemplate::from_raw(raw).unwrap()).is_none(),
                "non-hero template {raw} leaked onto 0x03F3 HeroSpawn"
            );
            assert_ne!(
                msg.body[745], 0,
                "HeroSpawn for template {raw} missing slot index"
            );
        } else if msg.opcode == wire_opcode::ModifyGameModeVar {
            assert_eq!(msg.body.len(), 14);
            let key = u32::from_be_bytes(msg.body[..4].try_into().unwrap());
            assert!(
                crate::modes::scene::mode_variables::CLIENT_REGISTERED_KEYS.contains(&key),
                "unregistered 0x041F GameModeVar key {key:#010x}"
            );
        } else if msg.opcode == wire_opcode::EntitySpawn {
            assert_eq!(msg.body.len(), 122);
            let raw = u16::try_from(u32::from_be_bytes(msg.body[..4].try_into().unwrap()))
                .expect("valid template raw");
            assert_ne!(raw, 329, "5v5_BaseShop leaked into 3v3/Blitz/ARAL scene");
            let skin = u32::from_be_bytes(msg.body[4..8].try_into().unwrap());
            let template = EntityTemplate::from_raw(raw).expect("known non-hero template");
            let expected = non_hero_skin(template)
                .unwrap_or_else(|| panic!("missing CFF0 skin mapping for {template:?}"));
            assert_eq!(
                skin, expected,
                "wrong CFF0 skin for {template:?} ({raw}): got {skin:#010x}, expected {expected:#010x}"
            );
        }
    }
}

#[tokio::test]
async fn blitz_draft_0459_and_refresh_include_300s_timer_and_all_six_seats() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Medium),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, _rx) = mpsc::channel(32);
    let (_, _, _, initial) = room.attach(player, tx, watch::channel(false).0).unwrap();
    let roster = initial.last().unwrap();
    assert_eq!(roster.opcode, wire_opcode::DraftRosterFull);
    let rem = f32::from_be_bytes(roster.body[..4].try_into().unwrap());
    let total = f32::from_be_bytes(roster.body[4..8].try_into().unwrap());
    assert!(rem > 290.0 && (total - 300.0).abs() < 0.01);
    for seat in 0..6 {
        let row = &roster.body[seat * 161..][..161];
        assert_eq!(row[8], 1, "seat {seat} missing in Blitz 0x0459 roster");
        if seat > 0 {
            assert_eq!(row[10], 1, "bot seat {seat} unselected");
            assert_eq!(row[11], 1, "bot seat {seat} unlocked");
        }
    }
    let refresh = room
        .receive(
            0,
            0,
            Message::known(crate::Opcode::DraftRefreshRequest, [0; 6]),
        )
        .unwrap();
    let refreshed_roster = refresh
        .iter()
        .find(|m| m.opcode == wire_opcode::DraftRosterFull)
        .expect("DraftRefreshRequest must emit 0x0459 in Blitz");
    assert!(f32::from_be_bytes(refreshed_roster.body[..4].try_into().unwrap()) > 290.0);
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    assert_eq!(room.phase, crate::RoomPhase::Loading);
}

#[tokio::test]
async fn blitz_solo_ready_cannot_lock_a_hero_already_held_by_an_ally_bot() {
    let data = halcyon_data::GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(data.clone()),
    );
    let match_id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::VeryEasy),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let mut room = shared.lock().unwrap();
    let ally = (1..room.picks.len())
        .find(|&index| room.world.entities[index].team == room.world.entities[0].team)
        .unwrap();
    room.world.select_hero(ally, "Baron", data).unwrap();
    room.picks[ally].name = "Baron".into();
    let (tx, _rx) = mpsc::channel(32);
    room.attach(player, tx, watch::channel(false).0).unwrap();

    let original = room.picks[0].name.clone();
    let mut select = Vec::from(u32::from(EntityTemplate::Baron.as_raw()).to_be_bytes());
    select.extend_from_slice(&0u16.to_be_bytes());
    let rejected = room
        .receive(0, 0, Message::known(crate::Opcode::DraftSelectHero, select))
        .unwrap();
    assert_eq!(room.phase, crate::RoomPhase::HeroSelect);
    assert!(
        rejected
            .iter()
            .any(|message| message.is(crate::Opcode::DraftRosterFull))
    );
    assert!(
        !rejected
            .iter()
            .any(|message| message.is(crate::Opcode::DraftSelectHero))
    );
    assert_eq!(room.picks[0].name, original);

    // A conflict can already exist when the initial default hero was assigned to a bot.
    room.world.select_hero(0, "Baron", data).unwrap();
    room.picks[0].name = "Baron".into();
    let manual = room
        .receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    assert_eq!(room.phase, crate::RoomPhase::HeroSelect);
    assert!(
        !manual
            .iter()
            .any(|message| message.is(crate::Opcode::DraftLockHero))
    );

    let locked = room
        .receive(0, 0, Message::known(crate::Opcode::DraftReadyAccept, [0]))
        .unwrap();
    assert_eq!(room.phase, crate::RoomPhase::Loading);
    assert_eq!(room.picks[ally].name, "Baron");
    assert_ne!(room.picks[0].name, "Baron");
    assert!(room.picks[0].locked);
    assert_ne!(
        room.world.entities[0].type_id,
        EntityTemplate::Baron.as_raw()
    );
    assert!(
        locked
            .iter()
            .any(|message| message.is(crate::Opcode::DraftRosterFull))
    );
}

#[tokio::test]
async fn round3_cff0_skins_zero_non_hero_03f3_and_shopkeeper_buffs_across_ticks() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 8, None);
    for (queue, expected_jungle_shop, center_at_wave_start, expected_store_operand) in [
        (
            "solo_bots",
            315u16,
            false,
            Some(SoloStructure::STORE_3V3_OPERAND),
        ),
        (
            "blitz_bots_solo",
            315u16,
            true,
            Some(SoloStructure::STORE_BLITZ_OPERAND),
        ),
        ("battle_royale_bots_solo", 0u16, false, None),
    ] {
        let id = Uuid::new_v4();
        let player = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: Vec::new(),
                mode: queue.into(),
                difficulty: Some(halcyon_data::BotDifficulty::Medium),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(256);
        room.attach(player, tx, watch::channel(false).0).unwrap();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        room.seats[0].loading_roster_sent = true;
        room.receive(
            0,
            0,
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        )
        .unwrap();
        let wire_hero = u32::from(messages::wire_id(room.world.entities[0].id));
        let mut confirm = [0u8; 6];
        confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
        confirm[4..].copy_from_slice(&[1, 0]);
        let opening = room
            .receive(
                0,
                0,
                Message::known(crate::Opcode::ConfirmSceneOwner, confirm),
            )
            .unwrap();
        assert_no_non_hero_03f3_and_valid_cff0_skins(&opening);
        if expected_jungle_shop != 0 {
            let mut buff_pairs = Vec::new();
            for msg in &opening {
                if let Ok(Fields::BuffApplication(b)) = msg.fields() {
                    buff_pairs.push((b.prefix.target, b.prefix.definition));
                }
            }
            for keeper in [2000, 2008] {
                for def in [176, 27, 66] {
                    assert!(buff_pairs.contains(&(keeper, def)));
                }
            }
            if !center_at_wave_start {
                let shop = opening
                    .iter()
                    .find(|m| {
                        m.opcode == wire_opcode::EntitySpawn
                            && u32::from_be_bytes(m.body[8..12].try_into().unwrap()) == 2016
                    })
                    .expect("Jungle Shop 2016 declared at opening");
                assert_eq!(
                    u32::from_be_bytes(shop.body[..4].try_into().unwrap()),
                    u32::from(expected_jungle_shop)
                );
                assert_eq!(
                    u32::from_be_bytes(shop.body[4..8].try_into().unwrap()),
                    EntitySpawnBody::JUNGLE_MINION_SKIN
                );
                for def in [175, 27, 66] {
                    assert!(buff_pairs.contains(&(2016, def)));
                }
            }
        }
        let expected_slot = room.hero_slot(&room.world.entities.view(0)).unwrap();
        assert!(room.scene_views[0].registered(room.world.entities[0].id, expected_slot));
        room.receive(
            0,
            0,
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        )
        .unwrap();
        room.seats[0].world_actor_written = true;
        assert_eq!(room.phase, crate::RoomPhase::Running);
        while rx.try_recv().is_ok() {}
        let mut live = Vec::new();
        let mut drain = |rx: &mut mpsc::Receiver<transport::Delivery>| {
            while let Ok(d) = rx.try_recv() {
                live.extend(d.into_records());
            }
        };
        // Step forward across wave spawns, camp spawns, Kraken transition (in 3v3), and deaths.
        for _ in 0..800 {
            room.tick();
            drain(&mut rx);
        }
        if queue == "solo_bots" {
            room.world.tick = 15 * 60 * TICK_HZ - 1;
            room.tick();
            drain(&mut rx);
            // Verify captured Kraken declaration also uses 0x03F2 + JUNGLE_MINION_SKIN.
            let k_id = room
                .world
                .entities
                .iter_views()
                .find(|e| e.type_id == EntityTemplate::HfKrakenJungle.as_raw())
                .map(|e| e.id)
                .expect("15:00 Kraken spawned");
            let ki = room
                .world
                .entities
                .iter()
                .position(|e| e.id == k_id)
                .unwrap();
            room.world.entities.set_hp(ki, 1.0);
            let h_pos = room.world.entities.position(ki);
            room.world.entities.set_position(0, h_pos);
            room.world.command(1, Command::Attack(k_id)).unwrap();
            for _ in 0..10 {
                room.tick();
                drain(&mut rx);
            }
            assert!(
                live.iter().any(|m| {
                    m.opcode == wire_opcode::EntitySpawn
                        && u32::from_be_bytes(m.body[..4].try_into().unwrap())
                            == u32::from(EntityTemplate::HfKrakenCaptured.as_raw())
                        && u32::from_be_bytes(m.body[4..8].try_into().unwrap())
                            == EntitySpawnBody::JUNGLE_MINION_SKIN
                }),
                "expected captured Kraken 364 on 0x03F2 with JUNGLE_MINION_SKIN"
            );
        }
        if expected_jungle_shop != 0 && center_at_wave_start {
            let shop = live
                .iter()
                .find(|m| {
                    m.opcode == wire_opcode::EntitySpawn
                        && u32::from_be_bytes(m.body[8..12].try_into().unwrap()) == 2016
                })
                .expect("Standard Blitz Jungle Shop 2016 born at first wave");
            assert_eq!(
                u32::from_be_bytes(shop.body[..4].try_into().unwrap()),
                u32::from(expected_jungle_shop)
            );
            let live_buffs: Vec<_> = live
                .iter()
                .filter_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b) => Some((b.prefix.target, b.prefix.definition)),
                    _ => None,
                })
                .collect();
            for def in [175, 27, 66] {
                assert!(live_buffs.contains(&(2016, def)));
            }
        }
        assert_no_non_hero_03f3_and_valid_cff0_skins(&live);
        if expected_store_operand.is_some() {
            assert!(
                live.iter().any(|m| m.opcode == wire_opcode::EntitySpawn),
                "expected live 0x03F2 EntitySpawn declarations for waves/camps in {queue}"
            );
        }
    }
}

#[tokio::test]
async fn round3_shop_3v3_and_blitz_emit_173_174_with_mode_store_and_cancel_on_leave() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 4, None);
    for (mode, operand, jungle_ready_tick) in [
        (
            "solo_bots",
            SoloStructure::STORE_3V3_OPERAND,
            halcyon_sim::map_3v3::JUNGLE_SHOP_UNLOCK_TICK,
        ),
        ("blitz_bots_solo", SoloStructure::STORE_BLITZ_OPERAND, 0),
    ] {
        let id = Uuid::new_v4();
        let player = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: Vec::new(),
                mode: mode.into(),
                difficulty: Some(halcyon_data::BotDifficulty::Easy),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        room.attach(player, tx, watch::channel(false).0).unwrap();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        room.seats[0].loading_roster_sent = true;
        room.receive(
            0,
            0,
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        )
        .unwrap();
        let wire_hero = u32::from(messages::wire_id(room.world.entities[0].id));
        let mut confirm = [0u8; 6];
        confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
        confirm[4..].copy_from_slice(&[1, 0]);
        room.receive(
            0,
            0,
            Message::known(crate::Opcode::ConfirmSceneOwner, confirm),
        )
        .unwrap();
        room.receive(
            0,
            0,
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        )
        .unwrap();
        room.seats[0].world_actor_written = true;
        while rx.try_recv().is_ok() {}

        // 1) At base shop at opening -> Buff 173 + Buff 174 (source = 2000, operand = 452/453).
        room.tick();
        let at_base: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .collect();
        let mut got_173 = false;
        let mut base_174_instance = None;
        for msg in &at_base {
            if let Ok(Fields::BuffApplication(b)) = msg.fields() {
                if b.prefix.definition == 173 && b.prefix.target == wire_hero {
                    got_173 = true;
                }
                if b.prefix.definition == 174
                    && b.prefix.target == wire_hero
                    && b.prefix.source == 2000
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == operand)
                {
                    base_174_instance = Some(b.prefix.instance);
                }
            }
        }
        assert!(got_173, "missing Buff 173 for {mode}");
        let base_instance = base_174_instance.expect("missing Base Buff 174");

        // 2) Move outside shop range -> BuffMutation Cancel (0x0445) on active instance.
        room.world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0.0, y: 0.0 });
        room.tick();
        let left_shop: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .collect();
        assert!(
            left_shop.iter().any(|m| {
                matches!(
                    m.buff_mutation(),
                    Some(bm)
                        if bm.target == wire_hero
                            && bm.instance == base_instance
                            && bm.change == BuffChange::Cancel
                )
            }),
            "missing 0x0445 CancelBuff when leaving shop in {mode}"
        );

        // 3) Move to Jungle Shop (0.2, 42.0): 3v3 denies before 4:00, both grant after unlock.
        room.world
            .entities
            .set_position(0, halcyon_sim::map_3v3::JUNGLE_SHOP_POS);
        if jungle_ready_tick > 0 {
            room.tick();
            let before_unlock: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(transport::Delivery::into_records)
                .collect();
            assert!(!before_unlock.iter().any(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == 174
                )
            }));
            room.world.tick = jungle_ready_tick;
        }
        room.tick();
        let at_jungle: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .collect();
        assert!(
            at_jungle.iter().any(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == 174
                            && b.prefix.target == wire_hero
                            && b.prefix.source == 2016
                            && b.extras.as_ref().is_some_and(|e| e.words[2] == operand)
                )
            }),
            "missing Jungle Shop Buff 174 (source 2016, operand {operand}) in {mode}"
        );
    }
}

#[tokio::test]
async fn round3_pvp_3v3_and_blitz_ch1_zero_non_hero_03f3_and_040b_destroy() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 4, None);
    for mode in ["3v3_pvp_casual", "blitz_3v3"] {
        let id = Uuid::new_v4();
        let players = six_players();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: players.clone(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: mode.into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        for (seat, &p) in players.iter().enumerate() {
            let mut room = shared.lock().unwrap();
            let (tx, _) = mpsc::channel(16);
            room.attach(p, tx, watch::channel(false).0).unwrap();
            room.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
                .unwrap();
        }
        let mut rxs = Vec::new();
        let mut openings = Vec::new();
        for &p in &players {
            let mut room = shared.lock().unwrap();
            let (tx, rx) = mpsc::channel(512);
            let (_, ch, _, open) = room.attach(p, tx, watch::channel(false).0).unwrap();
            assert_eq!(ch, 1);
            assert_no_non_hero_03f3_and_valid_cff0_skins(&open);
            openings.push(open);
            rxs.push(rx);
        }
        assert!(openings[0].iter().any(|m| {
            m.opcode == wire_opcode::EntitySpawn
                && u32::from_be_bytes(m.body[8..12].try_into().unwrap()) == 2016
        }));
        let mut live = Vec::new();
        for _ in 0..1600 {
            let mut room = shared.lock().unwrap();
            room.tick();
            while let Ok(d) = rxs[0].try_recv() {
                live.extend(d.into_records());
            }
        }
        assert_no_non_hero_03f3_and_valid_cff0_skins(&live);
        assert!(
            live.iter().any(|m| m.opcode == wire_opcode::EntitySpawn),
            "expected PvP ch=1 live 0x03F2 spawns in {mode}"
        );
        assert!(
            live.iter().any(|m| m.opcode == wire_opcode::DestroyEntity),
            "expected PvP ch=1 0x040B DestroyEntity on wave/sentry deaths in {mode}"
        );
    }
}

#[tokio::test]
async fn round4_all_041f_mode_vars_are_client_registered_across_blitz_3v3_and_ticks() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 4, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Medium),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut rx) = mpsc::channel(256);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    room.seats[0].loading_roster_sent = true;
    room.receive(
        0,
        0,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .unwrap();
    let wire_hero = u32::from(messages::wire_id(room.world.entities[0].id));
    let mut confirm = [0u8; 6];
    confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
    confirm[4..].copy_from_slice(&[1, 0]);
    let opening = room
        .receive(
            0,
            0,
            Message::known(crate::Opcode::ConfirmSceneOwner, confirm),
        )
        .unwrap();
    assert_no_non_hero_03f3_and_valid_cff0_skins(&opening);
    let open_vars: std::collections::HashMap<u32, u32> = opening
        .iter()
        .filter(|m| m.opcode == wire_opcode::ModifyGameModeVar)
        .map(|m| {
            (
                u32::from_be_bytes(m.body[..4].try_into().unwrap()),
                u32::from_be_bytes(m.body[4..8].try_into().unwrap()),
            )
        })
        .collect();
    assert_eq!(open_vars.get(&COUNTDOWN_START_KEY), Some(&15));
    assert_eq!(open_vars.get(&COUNTDOWN_DURATION_KEY), Some(&300));
    assert_eq!(open_vars.get(&COUNTDOWN_PAUSED_KEY), Some(&1));
    assert_eq!(open_vars.get(&TEAM_1_SCORE_KEY), Some(&0));
    assert_eq!(open_vars.get(&TEAM_2_SCORE_KEY), Some(&0));

    room.receive(
        0,
        0,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .unwrap();
    room.seats[0].world_actor_written = true;
    while rx.try_recv().is_ok() {}

    publish_tick(
        &mut room,
        &[Event::Objective(ObjectiveEvent::BlitzPrepEnded)],
    );
    let mut unpaused_frames = Vec::new();
    while let Ok(d) = rx.try_recv() {
        unpaused_frames.extend(d.into_records());
    }
    assert!(unpaused_frames.iter().any(|m| {
        m.opcode == wire_opcode::ModifyGameModeVar
            && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == COUNTDOWN_PAUSED_KEY
            && u32::from_be_bytes(m.body[4..8].try_into().unwrap()) == 0
    }));

    // Trigger a hero kill point (+1 on Team1Score = 0x7c9ddf52) and Sudden Death (PAUSED = 1).
    room.world.tick = halcyon_sim::map_blitz::BLITZ_PREP_TICKS;
    // Keep the target idle so the new starter flask cannot absorb the test shot.
    room.world.entities[1].bot = false;
    room.world.entities.set_hp(1, 1.0);
    let position = room.world.entities.position(0);
    room.world.entities.set_position(1, position);
    let target_id = room.world.entities[1].id;
    room.world.command(1, Command::Attack(target_id)).unwrap();
    let mut live = Vec::new();
    for _ in 0..20 {
        room.tick();
        while let Ok(d) = rx.try_recv() {
            live.extend(d.into_records());
        }
    }
    publish_tick(
        &mut room,
        &[Event::Objective(ObjectiveEvent::BlitzSuddenDeath)],
    );
    while let Ok(d) = rx.try_recv() {
        live.extend(d.into_records());
    }
    assert_no_non_hero_03f3_and_valid_cff0_skins(&live);
    let score = live
        .iter()
        .filter_map(halcyon_protocol::AttributeChange::read)
        .find(|change| change.index == halcyon_protocol::AttributeChange::BLITZ_POINTS_INDEX)
        .expect("per-player Blitz score");
    assert_eq!(score.actor, u32::from(messages::wire_id(1)));
    assert_eq!(score.source, u32::MAX);
    assert_eq!(score.value, 1.0);
    assert_eq!(score.layer, 0);
    assert_eq!(score.set_mode, 0);
    let snapshot = room.spawn_view(None);
    assert!(
        snapshot
            .iter()
            .filter_map(halcyon_protocol::AttributeChange::read)
            .any(|change| {
                change.actor == score.actor
                    && change.index == score.index
                    && change.value == 1.0
                    && change.set_mode == 1
            })
    );
    assert!(live.iter().any(|m| {
        m.opcode == wire_opcode::ModifyGameModeVar
            && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == TEAM_1_SCORE_KEY
            && u32::from_be_bytes(m.body[4..8].try_into().unwrap()) >= 1
    }));
    assert!(live.iter().any(|m| {
        m.opcode == wire_opcode::ModifyGameModeVar
            && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == COUNTDOWN_PAUSED_KEY
            && u32::from_be_bytes(m.body[4..8].try_into().unwrap()) == 1
    }));
}

#[tokio::test]
async fn unlock_all_talents_authorizes_baron_talents_at_ce_levels_in_blitz() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    rooms.set_unlock_all_talents(true);
    let id = Uuid::new_v4();
    let players = six_players();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "blitz_pvp_revamp".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _) = mpsc::channel(16);
        room.attach(p, tx, watch::channel(false).0).unwrap();
        room.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
    }
    for &p in &players {
        let mut room = shared.lock().unwrap();
        let (tx, _) = mpsc::channel(16);
        room.attach(p, tx, watch::channel(false).0).unwrap();
    }
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = EntityTemplate::Baron.as_raw();
    for (sel, expected_level, expected_buff) in [
        (TalentSelection::Slot0, 10u8, Some(599u16)),
        (TalentSelection::Slot1, 10u8, Some(597u16)),
        (TalentSelection::Slot2, 5u8, Some(598u16)),
        (TalentSelection::NoTalent, 0u8, None),
    ] {
        let ack = room.receive(0, 1, sel.request()).unwrap();
        assert!(ack.len() >= 3);
        assert!(matches!(
            ack[1].fields().unwrap(),
            Fields::Live(LiveFields::TalentEquipped(eq))
                if eq.actor == 1500 && eq.selection == sel && eq.level == expected_level
        ));
        if sel != TalentSelection::Slot0 {
            assert!(ack.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
        }
        if let Some(def_id) = expected_buff {
            assert!(ack.iter().any(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == def_id
                            && b.extras
                                .as_ref()
                                .is_some_and(|e| e.words[2] == u32::from(expected_level))
                )
            }));
        }
    }
}

#[tokio::test]
async fn blitz_visibility_transitions_emit_042b_for_enemies_minions_and_neutrals() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Medium),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut rx) = mpsc::channel(256);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    room.seats[0].loading_roster_sent = true;
    room.receive(
        0,
        0,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .unwrap();
    let wire_hero = u32::from(messages::wire_id(room.world.entities[0].id));
    let mut confirm = [0u8; 6];
    confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
    confirm[4..].copy_from_slice(&[1, 0]);
    room.receive(
        0,
        0,
        Message::known(crate::Opcode::ConfirmSceneOwner, confirm),
    )
    .unwrap();
    room.receive(
        0,
        0,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .unwrap();
    room.seats[0].world_actor_written = true;
    while rx.try_recv().is_ok() {}

    room.world.tick = 30 * halcyon_sim::TICK_HZ - 1;
    room.tick();
    let birth_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .collect();

    let sentry = room
        .world
        .entities
        .iter_views()
        .find(|e| e.type_id == EntityTemplate::JungleMinionBlitzMiddleSentry.as_raw())
        .expect("Standard middle sentry present");
    let (sentry_id, sentry_pos) = (sentry.id, sentry.position());
    let ally_sentry_id = room
        .world
        .entities
        .iter_views()
        .find(|e| e.type_id == EntityTemplate::BlitzAllySentry.as_raw() && e.team == 0)
        .expect("team 0 AllySentry present")
        .id;
    let enemy_hero_id = room.world.entities[1].id;
    assert_eq!(room.world.entities[1].team, 1);

    // Step 2: Enemy hero 2 and MiddleSentry start in fog; own AllySentry is visible.
    assert!(!room.visible[0].contains(&enemy_hero_id));
    assert!(!room.visible[0].contains(&sentry_id));
    assert!(room.visible[0].contains(&ally_sentry_id));

    // Step 3: Move stationary enemy hero 2 and human hero 0 next to MiddleSentry, replicate(&[]).
    let home_pos = room.world.entities.position(0);
    let sentry_wire = u32::from(messages::wire_id(sentry_id));
    let enemy_hero_wire = u32::from(messages::wire_id(enemy_hero_id));
    room.world.entities.set_position(0, sentry_pos);
    room.world.entities.set_position(1, sentry_pos);
    room.replicate(&[]);

    let enter = rx.try_recv().unwrap().into_records();
    let has_vis = |batch: &[Message], actor_wire: u32, mask: u8| {
        batch.iter().any(|m| {
            m.is(crate::Opcode::ModifyVisibility)
                && m.body[..8]
                    == [
                        actor_wire.to_be_bytes()[0],
                        actor_wire.to_be_bytes()[1],
                        actor_wire.to_be_bytes()[2],
                        actor_wire.to_be_bytes()[3],
                        1,
                        1,
                        mask,
                        0,
                    ]
        })
    };
    assert!(has_vis(
        &enter,
        enemy_hero_wire,
        halcyon_protocol::MASK_NORMAL
    ));
    assert!(
        has_vis(&enter, sentry_wire, halcyon_protocol::MASK_NORMAL)
            || has_vis(&enter, sentry_wire, halcyon_protocol::MASK_BRUSH)
    );
    assert!(enter.iter().all(|m| {
        !(m.is(crate::Opcode::HeroSpawn)
            && m.body[10..12] == (enemy_hero_wire as u16).to_be_bytes())
    }));
    // Standard Blitz declares MiddleSentry at birth through fog with 8-row visibility,
    // and official full-map broadcast flips ONLY 0x042B on sight without Enter-AoI 0x0409.
    assert!(
        birth_batch.iter().any(|m| {
            m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == sentry_wire.to_be_bytes()
        }),
        "Standard Blitz sentry must be declared at birth"
    );
    assert!(
        enter.iter().all(|m| {
            !(m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == sentry_wire.to_be_bytes())
        }),
        "first sight must not re-declare already-born sentry"
    );
    assert!(
        enter.iter().all(|m| !m.is(crate::Opcode::TeleportTo)),
        "official full-map broadcast must emit zero Enter-AoI 0x0409 teleports"
    );
    assert!(
        enter.iter().any(|m| {
            m.is(crate::Opcode::ModifyVisibility) && m.body[..4] == sentry_wire.to_be_bytes()
        }),
        "first sight sends sentry visibility"
    );
    for m in &enter {
        if m.is(crate::Opcode::ModifyVisibility) {
            assert!(matches!(
                m.body.as_slice(),
                [
                    0,
                    0,
                    _,
                    _,
                    0..=7,
                    1..=7,
                    0 | 1 | 2 | 3 | 7 | 15,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0
                ]
            ));
        }
    }

    // Step 4: Return hero 0 to home fountain (enemy hero & MiddleSentry leave vision).
    room.world.entities.set_position(0, home_pos);
    room.replicate(&[]);
    let leave = rx.try_recv().unwrap().into_records();
    assert!(has_vis(&leave, enemy_hero_wire, 0));
    assert!(
        has_vis(&leave, sentry_wire, 0)
            || has_vis(&leave, sentry_wire, halcyon_protocol::VISIBILITY_BIT_BRUSH)
    );
    assert!(leave.iter().all(|m| {
        !m.is(crate::Opcode::ModifyVisibility)
            || room
                .world
                .entities
                .iter_views()
                .find(|e| u32::from(messages::wire_id(e.id)).to_be_bytes() == m.body[..4])
                .is_some_and(|e| !matches!(e.kind, Kind::Tower | Kind::Crystal))
    }));

    // Step 5: Step to Blitz wave start, bring a fresh enemy minion into vision, verify 0x03F2 precedes 0x042B.
    while !room
        .world
        .entities
        .iter_views()
        .any(|e| e.kind == Kind::Minion && e.team == 1)
    {
        room.world.step();
    }
    room.world.entities.set_position(0, home_pos);
    room.replicate(&[]);
    let minion_birth: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .collect();

    let enemy_minion_id = room
        .world
        .entities
        .iter_views()
        .find(|e| e.kind == Kind::Minion && e.team == 1 && !room.visible[0].contains(&e.id))
        .expect("unseen enemy minion present")
        .id;
    let minion_wire = u32::from(messages::wire_id(enemy_minion_id));
    let spawn_pos = minion_birth
        .iter()
        .position(|m| {
            m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == minion_wire.to_be_bytes()
        })
        .expect("enemy minion 0x03F2 EntitySpawn emitted immediately on birth through fog");
    let hidden_vis_pos = minion_birth
        .iter()
        .position(|m| {
            m.is(crate::Opcode::ModifyVisibility)
                && m.body[..8]
                    == [
                        minion_wire.to_be_bytes()[0],
                        minion_wire.to_be_bytes()[1],
                        minion_wire.to_be_bytes()[2],
                        minion_wire.to_be_bytes()[3],
                        1,
                        1,
                        halcyon_protocol::MASK_HIDDEN,
                        0,
                    ]
        })
        .expect("enemy minion birth emits hidden 0x042B row");
    assert!(
        spawn_pos < hidden_vis_pos,
        "0x03F2 must precede initial hidden 0x042B"
    );

    let index = room.world.entities.gameplay_index(enemy_minion_id).unwrap();
    room.world.entities.set_position(index, home_pos);
    room.replicate(&[]);
    let minion_enter = rx.try_recv().unwrap().into_records();
    assert!(
        minion_enter.iter().all(|m| {
            !(m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == minion_wire.to_be_bytes())
                && !m.is(crate::Opcode::TeleportTo)
        }),
        "enemy minion entering vision must not re-declare 0x03F2 or emit 0x0409"
    );
    assert!(
        minion_enter.iter().any(|m| {
            m.is(crate::Opcode::ModifyVisibility)
                && m.body[..8]
                    == [
                        minion_wire.to_be_bytes()[0],
                        minion_wire.to_be_bytes()[1],
                        minion_wire.to_be_bytes()[2],
                        minion_wire.to_be_bytes()[3],
                        1,
                        1,
                        halcyon_protocol::MASK_NORMAL,
                        0,
                    ]
        }),
        "enemy minion 0x042B ModifyVisibility emitted on entering vision"
    );

    // Step 6: Mid-match solo_opening reconnect snapshot reveals visible enemy & neutral actors.
    room.world.entities.set_position(0, sentry_pos);
    room.world.entities.set_position(1, sentry_pos);
    let reconnect = solo_opening(&mut room, 0).unwrap().unwrap();
    assert!(has_vis(
        &reconnect,
        enemy_hero_wire,
        halcyon_protocol::MASK_NORMAL
    ));
    assert!(has_vis(
        &reconnect,
        sentry_wire,
        halcyon_protocol::MASK_NORMAL
    ));
}

#[tokio::test]
async fn blitz_pvp_pure_disables_all_talents_and_unequip_talent_0482_works_in_normal_blitz() {
    // 1. BlitzPvpPure rejects talent selection (`0x0481`) and `UnequipTalent` (`0x0482`) and clears talent state.
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 8, None);
    let pure_id = Uuid::new_v4();
    let pure_players = six_players();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: pure_id,
            players: pure_players.clone(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: "blitz_pvp_pure".into(),
            difficulty: None,
        })
        .unwrap();
    let pure_room = rooms.room(pure_id).unwrap();
    for (seat, &pid) in pure_players.iter().enumerate() {
        let mut r = pure_room.lock().unwrap();
        let (tx, _) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        r.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
    }
    for &pid in &pure_players {
        let mut r = pure_room.lock().unwrap();
        let (tx, _) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
    }
    {
        let mut r = pure_room.lock().unwrap();
        assert!(!r.allows_talents());
        assert!(r.talent_levels.is_empty());
        assert_eq!(r.phase, crate::RoomPhase::Running);
        assert!(
            r.receive(0, 1, TalentSelection::Slot0.request())
                .unwrap()
                .is_empty()
        );
        assert!(r.seats[0].equipped_talent.is_none());
        let wire_actor = u32::from(messages::wire_id(r.world.entities[0].id));
        let unequip = Message::known(crate::Opcode::UnequipTalent, wire_actor.to_be_bytes());
        assert!(r.receive(0, 1, unequip).unwrap().is_empty());
    }

    // 2. Normal Blitz equips `Slot0` and `UnequipTalent` (`0x0482`) clears equipped talent & broadcasts `NoTalent`.
    let blitz_id = Uuid::new_v4();
    let blitz_players = six_players();
    let mut levels = vec![TalentLevels::default(); 6];
    let ringo = EntityTemplate::Ringo.as_raw();
    levels[0].insert(ringo, NonZeroU8::new(5).unwrap());
    rooms
        .reserve(Reservation {
            talent_levels: levels,
            match_id: blitz_id,
            players: blitz_players.clone(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: "blitz_3v3".into(),
            difficulty: None,
        })
        .unwrap();
    let blitz_room = rooms.room(blitz_id).unwrap();
    for (seat, &pid) in blitz_players.iter().enumerate() {
        let mut r = blitz_room.lock().unwrap();
        let (tx, _) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        r.receive(seat, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
    }
    let mut peer_rxs = Vec::new();
    for &pid in &blitz_players {
        let mut r = blitz_room.lock().unwrap();
        let (tx, rx) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        peer_rxs.push(rx);
    }
    while peer_rxs[1].try_recv().is_ok() {}
    {
        let mut r = blitz_room.lock().unwrap();
        assert!(r.allows_talents());
        let equip = r.receive(0, 1, TalentSelection::Slot0.request()).unwrap();
        assert!(equip.iter().any(|m| m.is(crate::Opcode::EquipTalent)));
        assert!(r.seats[0].equipped_talent.is_some());

        let wire_actor = u32::from(messages::wire_id(r.world.entities[0].id));
        let unequip = Message::known(crate::Opcode::UnequipTalent, wire_actor.to_be_bytes());
        let out = r.receive(0, 1, unequip).unwrap();
        assert!(out.iter().any(|m| m.is(crate::Opcode::UnequipTalent)));
        assert!(out.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::Live(LiveFields::TalentEquipped(t)))
                if t.actor == wire_actor && t.selection == TalentSelection::NoTalent && t.level == 0
        )));
        assert!(r.seats[0].equipped_talent.is_none());
    }
    let peer1 = peer_rxs[1].try_recv().unwrap().into_records();
    assert!(peer1.iter().any(|m| m.is(crate::Opcode::EquipTalent)));
    let peer1_unequip = peer_rxs[1].try_recv().unwrap().into_records();
    assert!(
        peer1_unequip
            .iter()
            .any(|m| m.is(crate::Opcode::UnequipTalent))
    );

    // 3. Blitz AFK -> Deserter promotion appears in `result_report`.
    {
        use crate::host::admin_views::{RoomEndReason, value as report_value};
        let mut r = blitz_room.lock().unwrap();
        r.world_connected(2, 1);
        r.world_disconnected(2, 1);
        r.world.tick = 5 * 60 * TICK_HZ - 1;
        r.tick();
        assert!(r.seats[2].presence.is_deserter());
        let report = report_value(r.result_report(RoomEndReason::Completed));
        assert_eq!(report["deserters"][0], blitz_players[2].to_string());
        assert_eq!(report["players"][blitz_players[2].to_string()]["afk"], true);
    }
}

#[tokio::test]
async fn blitz_03f3_talents_idris_reversed_slots_and_passive_attributes() {
    use halcyon_protocol::{AttributeChange, HeroSpawnBody};

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    rooms.set_unlock_all_talents(true);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: Some(halcyon_data::BotDifficulty::Medium),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, _rx) = mpsc::channel(64);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
        .unwrap();
    room.seats[0].loading_roster_sent = true;
    room.world.entities[0].type_id = EntityTemplate::Amael.as_raw();
    room.world.entities[1].type_id = EntityTemplate::Idris.as_raw();

    room.receive(
        0,
        0,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .unwrap();
    let wire_amael = u32::from(messages::wire_id(room.world.entities[0].id));
    let mut confirm = [0u8; 6];
    confirm[..4].copy_from_slice(&wire_amael.to_be_bytes());
    confirm[4..].copy_from_slice(&[1, 0]);
    let opening = room
        .receive(
            0,
            0,
            Message::known(crate::Opcode::ConfirmSceneOwner, confirm),
        )
        .unwrap();
    let hero_spawns: Vec<HeroSpawnBody> = opening
        .iter()
        .filter(|m| m.is(crate::Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
        .collect();
    let amael = hero_spawns
        .iter()
        .find(|b| b.template as u16 == EntityTemplate::Amael.as_raw())
        .unwrap();
    assert_eq!(amael.talent_count, 3);
    assert_eq!(
        amael.talent_hashes[..3],
        [0x1e33_04fc, 0x9486_85f5, 0x6c37_1076]
    );
    assert_eq!(amael.talent_levels[..3], [10, 10, 5]);
    assert_eq!(amael.talent_unlocked[..3], [1, 1, 1]);

    let idris = hero_spawns
        .iter()
        .find(|b| b.template as u16 == EntityTemplate::Idris.as_raw())
        .unwrap();
    assert_eq!(idris.talent_count, 3);
    assert_eq!(
        idris.talent_hashes[..3],
        [0xd652_0ef8, 0xed98_45f9, 0x2c76_5a5e]
    );
    assert_eq!(idris.talent_levels[..3], [5, 10, 10]);
    assert_eq!(idris.talent_unlocked[..3], [1, 1, 1]);

    room.receive(
        0,
        0,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .unwrap();

    let amael_eq = room
        .receive(0, 0, TalentSelection::Slot1.request())
        .unwrap();
    assert!(amael_eq.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.definition == 1369
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == 10)
        )
    }));
    let armor_attr = amael_eq
        .iter()
        .filter_map(AttributeChange::read)
        .find(|a| a.index == halcyon_sim::NativeItemStat::Armor as u8 && a.layer == 2)
        .expect("Amael TalentB should emit passive armor percentage AttributeChange");
    assert_eq!(armor_attr.source, u32::MAX);
    assert!(armor_attr.value > 0.35);

    // An actor-0 request is answered with the hero's own id, never relayed as received.
    let unequip = Message::known(crate::Opcode::UnequipTalent, [0; 6]);
    let cleared = room.receive(0, 0, unequip).unwrap();
    let echoes: Vec<_> = cleared
        .iter()
        .filter(|m| m.is(crate::Opcode::UnequipTalent))
        .cloned()
        .collect();
    assert_eq!(
        echoes,
        [halcyon_protocol::UnequipTalentBody { actor: wire_amael }.encode()]
    );
    assert!(cleared.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
    let reverted = cleared
        .iter()
        .filter_map(AttributeChange::read)
        .find(|a| a.index == halcyon_sim::NativeItemStat::Armor as u8 && a.layer == 2)
        .expect("UnequipTalent should revert passive armor percentage AttributeChange");
    assert!((reverted.value + armor_attr.value).abs() < 1e-5);

    // `0x0483` needs an equipped talent and the sender's own actor.
    let invalidate = |actor: u32| halcyon_protocol::InvalidateTalentBody { actor }.encode();
    assert!(room.receive(0, 0, invalidate(0)).unwrap().is_empty());
    room.receive(0, 0, TalentSelection::Slot1.request())
        .unwrap();
    let equipped = room.seats[0].equipped_talent;
    assert!(equipped.is_some());
    let foreign = invalidate(wire_amael + 1);
    assert!(room.receive(0, 0, foreign).unwrap().is_empty());
    assert!(!room.seats[0].talent_invalidated);

    // The effect ends for everyone while the talent stays equipped, including for a rejoin.
    let disabled = room.receive(0, 0, invalidate(0)).unwrap();
    assert_eq!(disabled[0], invalidate(wire_amael));
    assert!(disabled.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
    assert!(!disabled.iter().any(|m| m.is(crate::Opcode::EquipTalent)));
    assert!(!disabled.iter().any(|m| m.is(crate::Opcode::UnequipTalent)));
    assert_eq!(room.seats[0].equipped_talent, equipped);
    let snapshot = crate::modes::aral::talent_snapshot(&room);
    assert!(snapshot.contains(&invalidate(wire_amael)));
    assert!(!snapshot.iter().any(|m| AttributeChange::read(m).is_some()));
    assert!(
        room.receive(0, 0, invalidate(wire_amael))
            .unwrap()
            .is_empty()
    );

    // Selecting the same talent again restores the effect.
    let restored = room
        .receive(0, 0, TalentSelection::Slot1.request())
        .unwrap();
    assert!(restored.iter().any(|m| AttributeChange::read(m).is_some()));
    assert!(!room.seats[0].talent_invalidated);
    let snapshot = crate::modes::aral::talent_snapshot(&room);
    assert!(!snapshot.contains(&invalidate(wire_amael)));

    // Switch seat 0 to Idris and verify Slot0 = ShimmerHeal (0x0348, Lv 5) -> Slot2 = PathOfTheSeeker (839, Lv 10).
    room.world.entities[0].type_id = EntityTemplate::Idris.as_raw();
    let idris_s0 = room
        .receive(0, 0, TalentSelection::Slot0.request())
        .unwrap();
    assert!(idris_s0.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.definition == 0x0348
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == 5)
        )
    }));
    let idris_s2 = room
        .receive(0, 0, TalentSelection::Slot2.request())
        .unwrap();
    assert!(idris_s2.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
    assert!(idris_s2.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.definition == 839
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == 10)
        )
    }));
}

#[tokio::test]
async fn rona_bloodrage_is_replicated_once_and_restored_by_reconnect() {
    use halcyon_protocol::{
        ActorResource, BuffApplication, BuffDefinition, HeroSpawnBody, RequestTargetAbilityBody,
        ResourceChange,
    };
    use halcyon_sim::{AbilitySlot, ActorVitals, CombatEvent, Position};

    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(std::sync::Arc::clone(halcyon_data::GameData::builtin())),
    );
    let id = Uuid::from_u128(0x2c4f6cfe_1f35_4597_bc1f_e787d06c295b);
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![],
            mode: "blitz_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx, mut rx) = mpsc::channel(128);
    let enter_world = |room: &mut crate::Room| {
        room.seats[0].loading_roster_sent = true;
        let mut opening = Vec::new();
        for (opcode, body) in [
            (crate::Opcode::RequestSceneSnapshot, [0; 6]),
            (crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            (crate::Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            opening.extend(room.receive(0, 0, Message::known(opcode, body)).unwrap());
        }
        room.seats[0].world_actor_written = true;
        opening
    };
    let generation = {
        let mut room = shared.lock().unwrap();
        let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        room.world
            .select_hero(0, "Hero016", halcyon_data::GameData::builtin())
            .unwrap();
        room.picks[0].name = "Hero016".into();
        // This fixture needs an ordinary opponent. Ylva's perk legitimately reveals nearby
        // enemies even when the test disables bot decisions.
        room.world
            .select_hero(1, "Ringo", halcyon_data::GameData::builtin())
            .unwrap();
        room.picks[1].name = "Ringo".into();
        room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, []))
            .unwrap();
        enter_world(&mut room);
        generation
    };
    let (_, observer) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let (spectator_tx, mut spectator_rx) = mpsc::channel(128);

    let mut room = shared.lock().unwrap();
    room.observers.get_mut(&observer).unwrap().live = Some(spectator_tx);
    room.world.tick = 16 * TICK_HZ;
    for index in 0..6 {
        room.world.entities[index].bot = false;
    }
    room.world
        .entities
        .set_position(0, Position { x: -1., y: 0. });
    room.world
        .entities
        .set_position(1, Position { x: 0., y: 0. });
    room.replicate(&[]);
    while rx.try_recv().is_ok() {}

    let source = room.world.entities[0].id;
    let target = room.world.entities[1].id;
    let wire_source = u32::from(messages::wire_id(source));
    assert_eq!(room.world.actor_bloodrage(source), Some((0., 100.)));
    room.world.command(source, Command::Attack(target)).unwrap();
    assert!((0..12).any(|_| {
        let events = room.world.step();
        room.replicate(&events);
        room.tick_observers(&events);
        events.iter().any(|event| {
            matches!(
                event, Event::Combat(CombatEvent::Damage { source: a, target: b, .. })
                    if *a == source && *b == target
            )
        })
    }));
    let resource = |message: &Message| {
        ResourceChange::read(message).filter(|row| {
            row.actor == wire_source && row.index == ActorResource::SecondaryResource.raw()
        })
    };
    let owner_updates: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(|batch| batch.into_records())
        .filter_map(|message| resource(&message))
        .collect();
    let spectator_updates: Vec<_> = std::iter::from_fn(|| spectator_rx.try_recv().ok())
        .flatten()
        .filter_map(|message| resource(&message))
        .collect();
    let (current, cap) = room.world.actor_bloodrage(source).unwrap();
    assert!(current > 0.);
    assert_eq!(owner_updates.len(), 1);
    assert_eq!(owner_updates[0].set_mode, 0);
    assert_eq!(owner_updates[0].flags, [1, 0]);
    assert_eq!(owner_updates[0].value, current);
    assert_eq!(spectator_updates, owner_updates);

    room.detach(0, 0, generation);
    let (tx, mut rx) = mpsc::channel(128);
    let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    let mut reconnect = enter_world(&mut room);
    room.replicate(&[]);
    reconnect
        .extend(std::iter::from_fn(|| rx.try_recv().ok()).flat_map(|batch| batch.into_records()));
    let body = reconnect
        .iter()
        .find_map(|message| {
            if !message.is(crate::Opcode::HeroSpawn) {
                return None;
            }
            HeroSpawnBody::read_unpadded_or_padded(&message.body)
                .ok()
                .filter(|body| body.actor == wire_source)
        })
        .expect("Rona is declared with the reconnect snapshot");
    assert_eq!((body.alt_energy, body.max_alt_energy), (current, cap));
    assert!(reconnect.iter().all(|message| resource(message).is_none()));

    room.world.entities.set_vitals(
        1,
        ActorVitals {
            hp: 10_000.,
            max_hp: 10_000.,
            energy: 0.,
            max_energy: 0.,
        },
    );
    room.world.command(source, Command::Attack(target)).unwrap();
    assert!((0..480).any(|_| {
        let events = room.world.step();
        room.replicate(&events);
        while rx.try_recv().is_ok() {}
        room.world.kit_resource(source) > 92.0
    }));
    room.world.command(source, Command::Stop).unwrap();
    if room.world.entities.view(0).ability_ranks()[2] == 0 {
        room.world
            .command(source, Command::Learn(AbilitySlot::C))
            .unwrap();
        room.world.step();
    }
    room.receive(
        0,
        0,
        RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 2,
        }
        .encode_padded(),
    )
    .unwrap();
    for _ in 0..10 {
        room.tick();
    }
    let cast_frames: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(|batch| batch.into_records())
        .collect();
    let find_buff = |definition: BuffDefinition| {
        cast_frames
            .iter()
            .find_map(|message| {
                if let Ok(Fields::BuffApplication(buff)) = message.fields()
                    && buff.prefix.target == wire_source
                    && buff.prefix.source == wire_source
                    && buff.prefix.definition == definition.as_raw()
                {
                    assert_eq!(
                        buff.prefix.duration_bits,
                        BuffApplication::INFINITE_DURATION_BITS
                    );
                    return Some(buff.prefix.instance);
                }
                None
            })
            .expect("native Red Mist buff")
    };
    let whirlwind = find_buff(BuffDefinition::RonaWhirlwind);
    let fortified = find_buff(BuffDefinition::RonaWhirlwindFortification);
    assert_ne!(whirlwind, fortified);
    assert!(
        cast_frames.iter().any(|message| message
            .buff_stack()
            .is_some_and(|stack| stack.target == wire_source
                && stack.instance == fortified
                && stack.count == 2))
    );
    assert!(
        cast_frames
            .iter()
            .all(|message| !message.is(crate::Opcode::CreateZoneOfControl))
    );
    assert_eq!(room.world.entities.shield_state(0).fortified_health, 100.0);
    let cast_updates: Vec<_> = cast_frames.iter().filter_map(resource).collect();
    assert_eq!(
        cast_updates.iter().filter(|row| row.value == -12.5).count(),
        1
    );
    assert!(cast_updates.iter().all(|row| row.set_mode == 0));
    assert!(room.world.kit_resource(source) > 0.0);
    assert!(room.world.rona_whirlwind_active(source));
    while spectator_rx.try_recv().is_ok() {}

    room.detach(0, 0, generation);
    let (tx, mut rx) = mpsc::channel(128);
    let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    let reconnect = enter_world(&mut room);
    let restored = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|message| match message.fields() {
                Ok(Fields::BuffApplication(buff))
                    if buff.prefix.target == wire_source
                        && [whirlwind, fortified].contains(&buff.prefix.instance) =>
                {
                    Some((buff.prefix.instance, buff.prefix.duration()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let assert_active = |batch: &[Message]| {
        let spawn = batch
            .iter()
            .position(|message| {
                message.is(crate::Opcode::HeroSpawn)
                    && HeroSpawnBody::read_unpadded_or_padded(&message.body)
                        .is_ok_and(|body| body.actor == wire_source)
            })
            .expect("Rona must be declared before her buffs");
        assert!(restored(&batch[..spawn]).is_empty());
        assert_eq!(restored(batch), [(whirlwind, -1.0), (fortified, -1.0)]);
        assert_eq!(
            batch
                .iter()
                .filter_map(Message::buff_stack)
                .filter(|stack| {
                    stack.target == wire_source && stack.instance == fortified && stack.count == 2
                })
                .count(),
            1
        );
    };
    assert_active(&reconnect);
    assert_active(&room.spawn_view(None));
    let team = room.world.entities[0].team;
    let opponent = 1 - team;
    let visibility = room.world.entities.visibility_state(0);
    // The attacks that charged Bloodrage still reveal Rona. A stale view
    // mask must not hide her or omit her active buffs while that timer runs.
    assert_ne!(visibility.attack_revealed_mask & (1 << opponent), 0);
    assert_eq!(visibility.true_sight_mask & (1 << opponent), 0);
    let hidden = halcyon_sim::ActorVisibilityState {
        stealthed: true,
        attack_revealed_mask: 0,
        ..visibility
    };
    room.world.entities.set_visibility_state(0, hidden);
    assert!(room.world.visible_index(opponent, 0));
    assert_active(&room.spawn_view(Some(opponent)));

    // Real stealth entry clears the authoritative attack reveal and
    // synchronizes the view flags. Check both teams with the timer gone.
    room.world.clear_attack_reveal(source);
    let ordinary = room.world.entities.visibility_state(0);
    assert_eq!(ordinary.attack_revealed_mask, 0);
    room.world.entities.set_visibility_state(0, hidden);
    assert!(!room.world.visible_index(opponent, 0));
    assert!(restored(&room.spawn_view(Some(opponent))).is_empty());
    assert_active(&room.spawn_view(Some(team)));
    room.world.entities.set_visibility_state(0, ordinary);
    let repeated = room
        .receive(
            0,
            0,
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        )
        .unwrap();
    assert!(restored(&repeated).is_empty());
    assert!(
        std::iter::from_fn(|| spectator_rx.try_recv().ok())
            .all(|batch| restored(&batch).is_empty())
    );

    let mut cancelled = room
        .receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 5,
            }
            .encode_padded(),
        )
        .unwrap();
    cancelled
        .extend(std::iter::from_fn(|| rx.try_recv().ok()).flat_map(|batch| batch.into_records()));
    assert!(!room.world.rona_whirlwind_active(source));
    let changed: Vec<_> = cancelled
        .iter()
        .filter_map(Message::buff_mutation)
        .filter(|mutation| {
            mutation.target == wire_source && [whirlwind, fortified].contains(&mutation.instance)
        })
        .map(|mutation| (mutation.instance, mutation.change))
        .collect();
    assert_eq!(
        changed,
        [
            (whirlwind, BuffChange::Cancel),
            (fortified, BuffChange::Duration(1.0)),
        ]
    );
    for _ in 0..4 {
        room.tick();
    }
    room.detach(0, 0, generation);
    let (tx, mut rx) = mpsc::channel(128);
    let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    let reconnect = enter_world(&mut room);
    let remaining = restored(&reconnect);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, fortified);
    assert!((remaining[0].1 - 0.8).abs() < 0.001);

    for _ in 0..20 {
        room.tick();
        while rx.try_recv().is_ok() {}
    }
    assert_eq!(room.world.entities.shield_state(0).fortified_health, 0.0);
    room.detach(0, 0, generation);
    let (tx, _rx) = mpsc::channel(128);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    assert!(restored(&enter_world(&mut room)).is_empty());
    assert!(
        cancelled
            .iter()
            .filter_map(resource)
            .all(|row| row.value != -12.5)
    );
}

#[tokio::test]
async fn blitz_bots_solo_enter_aoi_snaps_without_glide_and_fog_purchase_penetrates() {
    use halcyon_protocol::{ItemGrantBody, Opcode, StopActorBody, TeleportToBody};
    use halcyon_sim::Position;

    let (_rooms, _id, shared, mut rx, opening) =
        crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
    let declared_heroes: Vec<u32> = opening
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| {
            halcyon_protocol::HeroSpawnBody::read_body(&m.body)
                .unwrap()
                .actor
        })
        .collect();
    assert_eq!(declared_heroes.len(), 6);

    let mut room = shared.lock().unwrap();
    for i in 0..6 {
        room.world.entities[i].bot = false;
    }
    let enemy_idx = room
        .world
        .entities
        .iter()
        .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
        .unwrap();
    let enemy_id = room.world.entities[enemy_idx].id;
    let enemy_wire = u32::from(messages::wire_id(enemy_id));
    assert!(room.scene_views[0].knows(enemy_id));
    assert!(!room.visible[0].contains(&enemy_id));

    // 1. Fog-penetrating purchase while enemy hero is hidden in fog.
    let receipt = room
        .world
        .purchase(enemy_id, halcyon_sim::BasicItem::TravelBoots)
        .unwrap();
    let granted_instance = receipt.granted.instance;
    room.replicate(&[Event::Item(halcyon_sim::ItemEvent::Purchase(receipt))]);
    let fog_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .collect();
    assert!(
        fog_batch.iter().any(|m| {
            m.is(Opcode::ItemGrant)
                && ItemGrantBody::read_with_padding(&m.body)
                    .is_ok_and(|(b, _)| b.actor == enemy_wire && b.instance == granted_instance)
        }),
        "declared enemy purchase must penetrate fog"
    );

    // 2. Enemy hero enters vision: official full-map broadcast flips ONLY 0x042B (zero Enter-AoI 0x0409).
    let ally_pos = room.world.entities.position(0);
    let reveal_pos = Position {
        x: ally_pos.x + 2.0,
        y: ally_pos.y,
    };
    room.world.entities.set_position(enemy_idx, reveal_pos);
    room.replicate(&[]);
    let enter_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(transport::Delivery::into_records)
        .collect();
    assert!(
        enter_batch.iter().all(|m| {
            !(m.is(Opcode::TeleportTo)
                && TeleportToBody::read_with_padding(&m.body)
                    .is_ok_and(|(b, _)| b.actor == enemy_wire))
        }),
        "official full-map broadcast must emit zero Enter-AoI 0x0409 on visibility gain"
    );
    assert!(
        enter_batch.iter().any(|m| {
            m.is(Opcode::ModifyVisibility) && m.body.starts_with(&enemy_wire.to_be_bytes())
        }),
        "entering vision must emit authoritative 0x042B ModifyVisibility"
    );

    // 3. Verify StopActor always uses flag == 0.
    let stop = crate::replication::slots::point_move::stop(&room.world, enemy_id, reveal_pos);
    let (body, _) = StopActorBody::read_with_padding(&stop.body).unwrap();
    assert_eq!(body.flag, 0);
}
