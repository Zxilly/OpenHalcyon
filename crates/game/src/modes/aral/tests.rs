use super::*;
use crate::host::manager::Rooms;
use crate::replication::structure_effects;
use crate::transport;
use halcyon_protocol::{ACK_FRAME, Fields, MatchCipher, hello};
use halcyon_sim::Kind;
use halcyon_types::{MatchHost, Reservation};
use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use uuid::Uuid;

pub(super) async fn next(socket: &mut TcpStream, cipher: &MatchCipher) -> Message {
    let bytes = timeout(Duration::from_secs(3), transport::frame(socket))
        .await
        .unwrap()
        .unwrap();
    cipher.decode_owned(bytes).unwrap()
}

pub(super) async fn until(socket: &mut TcpStream, cipher: &MatchCipher, opcode: u16) -> Message {
    until_with_timeout(socket, cipher, opcode, Duration::from_secs(3)).await
}

async fn until_with_timeout(
    socket: &mut TcpStream,
    cipher: &MatchCipher,
    opcode: u16,
    wait: Duration,
) -> Message {
    timeout(wait, async {
        loop {
            let bytes = transport::frame(socket).await.unwrap();
            let message = cipher.decode_owned(bytes).unwrap();
            if message.opcode == opcode {
                return message;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("ARAL opcode {opcode:#06x} did not arrive within {wait:?}"))
}

fn check_permanent_effects(structures: &[u8], effects: &[(u32, u16, u32)]) {
    let expected: Vec<_> = structures
        .iter()
        .flat_map(|&slot| {
            let definitions: &[u16] = match slot % 8 {
                0 => &[176, 27, 66],
                1 => &[178, 179],
                2 => &[],
                _ => &[194, 198, 204],
            };
            definitions
                .iter()
                .map(move |&def| (2000 + u32::from(slot), def))
        })
        .collect();
    let permanent: Vec<_> = effects
        .iter()
        .filter(|e| e.1 != halcyon_protocol::BuffDefinition::TurretInvulnerable.as_raw())
        .map(|e| (e.0, e.1))
        .collect();
    assert_eq!(permanent, expected);
}

#[tokio::test]
async fn running_aral_scene_restores_permanent_effects_for_each_declared_structure() {
    crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Baptiste, |room, _| {
        assert!(room.world.tick > 0);
        let batch = opening(room, 0, Some(0));
        let mut structures = Vec::new();
        let mut effects = Vec::new();
        for m in batch {
            if m.is(crate::Opcode::EntitySpawn) {
                let spawn = halcyon_protocol::EntitySpawnBody::read_body(&m.body).unwrap();
                if spawn.slot < 16 {
                    structures.push(spawn.slot);
                }
            } else if m.is(crate::Opcode::ApplyBuffExtended)
                && let Ok(Fields::BuffApplication(b)) = m.fields()
                && (2000..2016).contains(&b.prefix.target)
            {
                assert!(structure_effects::recordable(&m) || guard::recordable(&m));
                effects.push((b.prefix.target, b.prefix.definition, b.prefix.instance));
            }
        }
        for slot in [0, 1, 8, 9] {
            assert!(structures.contains(&slot));
        }
        check_permanent_effects(&structures, &effects);
    });
}

async fn request_scene(socket: &mut TcpStream, cipher: &MatchCipher, actor: u32, initial: bool) {
    let probe = Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]);
    socket
        .write_all(&cipher.encode(&probe).unwrap())
        .await
        .unwrap();
    let mut words = [0u8; 6];
    words[..4].copy_from_slice(&actor.to_be_bytes());
    words[4] = 1;
    let request = Message::known(crate::Opcode::ConfirmSceneOwner, words);
    socket
        .write_all(&cipher.encode(&request).unwrap())
        .await
        .unwrap();
    let name = next(socket, cipher).await;
    assert_eq!(name.opcode, crate::wire_opcode::SceneSettings);
    assert_eq!(name.body[68], 0);
    for _ in 0..SEATS {
        assert_eq!(
            next(socket, cipher).await.opcode,
            crate::wire_opcode::PlayerInfo
        );
    }
    let clock = next(socket, cipher).await;
    assert_eq!(clock.opcode, crate::wire_opcode::SyncWorldClock);
    if initial {
        assert_eq!(clock.body, [0; 6]);
    }
    let mut declared = false;
    let mut structures = Vec::new();
    let mut talents = Vec::new();
    let mut talent_buffs = Vec::new();
    let mut variables = Vec::new();
    let mut tower_effects = Vec::new();
    let mut shop_effects = Vec::new();
    let mut amael_actors = Vec::new();
    let pads = [
        (-78.18_f32, 0.88_f32),
        (79.66, -0.91),
        (-81.81, 1.97),
        (78.6, -5.06),
        (-77.03, -1.94),
        (83.22, 0.72),
    ];
    loop {
        let frame = next(socket, cipher).await;
        if frame.opcode == probe.opcode {
            break;
        }
        if !initial {
            assert!(
                !frame.is(crate::Opcode::InitCooldown),
                "rejoin reset an active cooldown"
            );
        }
        if frame.is(crate::Opcode::EquipTalent) {
            talents.push(frame.body.clone());
        }
        if frame.is(crate::Opcode::ModifyGameModeVar) {
            variables.push(frame.clone());
        }
        if frame.is(crate::Opcode::ApplyBuffExtended) {
            let Ok(Fields::BuffApplication(effect)) = frame.fields() else {
                panic!("missing typed ARAL scene buff");
            };
            if matches!(effect.prefix.definition, 173 | 174) {
                let p = effect.prefix;
                assert!((1500..1506).contains(&p.target));
                assert!(p.instance > 1505);
                assert_eq!(effect.suffix, [0; 4]);
                let extras = effect.extras.unwrap();
                assert_eq!(extras.stacks, 1);
                if p.definition == 174 {
                    assert!((1.0..=1.5).contains(&p.duration()));
                    assert_eq!(extras.words, [0, 0, 452, 0]);
                } else {
                    assert_eq!(p.duration_bits, 0xbc00);
                    assert_eq!(extras.words, [0; 4]);
                }
                shop_effects.push(p);
            } else if effect.prefix.definition == 1371 {
                assert!(amael_actors.contains(&effect.prefix.target));
                assert_eq!(effect.prefix.source, effect.prefix.target);
                assert_eq!(effect.prefix.duration_bits, 0xbc00);
                let extras = effect.extras.unwrap();
                assert_eq!(extras.words, [0; 4]);
                if initial {
                    assert_eq!(extras.stacks, 1);
                }
            } else if (1500..1506).contains(&effect.prefix.target)
                && (super::super::scene::hero_passives::persists_through_death(effect.prefix)
                    || matches!(effect.prefix.definition, 121 | 254 | 255 | 809 | 1215))
            {
                let p = effect.prefix;
                assert_eq!(p.target, p.source);
                assert!(p.instance > 1505);
                assert_eq!(effect.suffix, [0; 4]);
                assert!(halcyon_protocol::BuffDefinition::from_raw(p.definition).is_some());
                match p.definition {
                    121 => assert!((0.0..=1.5).contains(&p.duration())),
                    254 => assert!((0.0..=20.0).contains(&p.duration())),
                    255 => assert!(super::super::scene::spawn_stage::recordable_shopping_delay(
                        effect
                    )),
                    _ => assert_eq!(p.duration_bits, 0xbc00),
                }
            } else if !initial && (1500..1506).contains(&effect.prefix.target) {
                assert_eq!(effect.prefix.source, effect.prefix.target);
                assert_eq!(effect.prefix.duration_bits, 0xbc00);
                assert!(effect.prefix.definition <= halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID);
                assert!(effect.extras.as_ref().is_some_and(|e| e.words[2] >= 1));
                talent_buffs.push((
                    effect.prefix.target,
                    effect.prefix.definition,
                    effect.extras.as_ref().unwrap().words[2],
                ));
            } else {
                assert!(structure_effects::recordable(&frame) || guard::recordable(&frame));
                assert!(variables.is_empty(), "tower effects precede mode variables");
                assert!(structures.contains(&((effect.prefix.target - 2000) as u8)));
                tower_effects.push((
                    effect.prefix.target,
                    effect.prefix.definition,
                    effect.prefix.instance,
                ));
            }
        }
        if frame.is(crate::Opcode::HeroSpawn) {
            let id = u32::from_be_bytes(frame.body[8..12].try_into().unwrap());
            assert!((1500..1506).contains(&id));
            assert_eq!(frame.body[745], 16 + (id - 1500) as u8);
            declared |= id == actor;
            if frame.body[..4] == 925_u32.to_be_bytes() {
                amael_actors.push(id);
            }
            if initial
                && frame.body[..4]
                    == u32::from(halcyon_data::EntityTemplate::Ringo.as_raw()).to_be_bytes()
            {
                // The two recorded Ringo declarations had this exact adjacent key order.
                for expected in [
                    0xb855d752, 0x1e275dc1, 0x022982b5, 0xcad52059, 0xc9d51ec6, 0xc8d51d33,
                    0xd60c580b,
                ] {
                    let next_frame = next(socket, cipher).await;
                    let Fields::CooldownSync { owner, key, .. } = next_frame.fields().unwrap()
                    else {
                        panic!("Ringo declaration lacked its opening cooldown block")
                    };
                    assert_eq!((owner, key), (id, expected));
                }
            }
            if initial {
                assert_eq!(frame.spawn_gold(), Some((2000., 2000.)));
                let (x, z) = pads[(id - 1500) as usize];
                assert_eq!(frame.body[18..22], x.to_be_bytes());
                assert_eq!(frame.body[26..30], z.to_be_bytes());
                let height = if id % 2 == 0 {
                    1.297_397_4_f32
                } else {
                    1.777_397_4
                };
                assert_eq!(frame.body[22..26], height.to_be_bytes());
                let measured = include_str!("fixtures/aral_pad_facing.tsv")
                    .lines()
                    .skip(1)
                    .filter_map(|row| {
                        let mut fields = row.split_whitespace();
                        let position = super::fixtures::bytes(fields.next()?);
                        let facing = super::fixtures::bytes(fields.next()?);
                        let count = fields.next()?.parse::<u32>().ok()?;
                        (position == frame.body[18..30]).then_some((count, facing))
                    })
                    .max_by_key(|(count, _)| *count)
                    .unwrap();
                assert_eq!(frame.body[30..42], measured.1);
            }
        }
        if frame.is(crate::Opcode::EntitySpawn) {
            let slot = frame.body[116];
            structures.push(slot);
            assert_eq!(
                u32::from_be_bytes(frame.body[8..12].try_into().unwrap()),
                2000 + u32::from(slot)
            );
            assert!(spawn::recordable(&frame.body[..122]));
        }
    }
    let (pairs, remainder) = shop_effects.as_chunks::<2>();
    assert!(remainder.is_empty());
    for [access, icon] in pairs {
        assert_eq!((access.definition, icon.definition), (174, 173));
        assert_ne!(access.instance, icon.instance);
        assert_eq!((access.source, access.target), (icon.source, icon.target));
    }
    check_permanent_effects(&structures, &tower_effects);
    if initial {
        // b98d3255 #639..689 with these six starting pads.
        assert_eq!(
            pairs
                .iter()
                .map(|[a, _]| (a.target, a.source))
                .collect::<Vec<_>>(),
            [
                (1505, 2008),
                (1504, 1504),
                (1503, 1503),
                (1502, 2000),
                (1501, 1501),
                (1500, 1500)
            ]
        );
        assert_eq!(tower_effects.iter().filter(|e| e.1 == 205).count(), 10);
        tower_effects.retain(|e| e.1 != 205);
        assert_eq!(tower_effects.len(), 40);
        assert_eq!(
            tower_effects
                .iter()
                .map(|effect| effect.2)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            40
        );
        assert_eq!(
            variables,
            scene::mode_variables::Opening::Aral
                .messages()
                .collect::<Vec<_>>()
        );
        assert!(talents.is_empty());
        assert!(talent_buffs.is_empty());
    } else {
        assert!(variables.is_empty());
        assert_eq!(
            talents,
            [vec![0, 0, 5, 220, 0, 1], vec![0, 0, 5, 223, 255, 0]]
        );
        assert!(!talent_buffs.is_empty());
    }
    assert!(declared, "own actor declaration precedes readiness");
    if initial {
        assert_eq!(structures, (0..16).rev().collect::<Vec<_>>());
    } else {
        assert!(structures.is_sorted_by(|left, right| left > right));
        assert_eq!(
            structures
                .into_iter()
                .filter(|slot| matches!(slot, 0 | 2 | 8 | 10))
                .collect::<Vec<_>>(),
            [10, 8, 2, 0]
        );
    }
    assert_eq!(next(socket, cipher).await.opcode, request.opcode);
}

async fn ready(socket: &mut TcpStream, cipher: &MatchCipher) {
    let done = Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]);
    socket
        .write_all(&cipher.encode(&done).unwrap())
        .await
        .unwrap();
    until(socket, cipher, done.opcode).await;
}

#[tokio::test]
async fn lyra_native_mobile_bulwark_requires_the_seats_named_level_evidence() {
    use halcyon_protocol::TalentSelection::*;
    let data = std::sync::Arc::clone(halcyon_data::GameData::builtin());
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(data.clone()),
    );
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            mode: "casual_aral".into(),
            teams: vec![0, 1, 0, 1, 0, 1],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    r.world.select_hero(0, "Lyra", &data).unwrap();
    r.phase = crate::RoomPhase::Running;
    r.seats[0].world_actor_written = true;
    let (tx, _rx) = tokio::sync::mpsc::channel(2);
    r.seats[0].peers[0] = Some(crate::Peer {
        wire_buffs: r.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: tokio::sync::watch::channel(false).0,
    });
    for m in [
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    ] {
        r.seats[0].preamble.observe(&m, 1500);
    }
    r.talent_levels = vec![Default::default(); 6];
    let original = r.world.state_digest();
    assert!(talent_response(&mut r, 0, 0, Slot1).is_empty());
    let template = halcyon_data::EntityTemplate::Lyra.as_raw();
    r.talent_levels[1].insert(template, std::num::NonZeroU8::new(10).unwrap());
    assert!(talent_response(&mut r, 0, 0, Slot1).is_empty());
    r.talent_levels[0].insert(template, std::num::NonZeroU8::new(9).unwrap());
    let lv9 = talent_response(&mut r, 0, 0, Slot1);
    assert!(lv9.len() >= 3);
    assert!(lv9.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(halcyon_protocol::Fields::BuffApplication(b))
                if b.prefix.definition == 717
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == 9)
        )
    }));
    let equipped9 = r.world.state_digest();
    assert_ne!(equipped9, original);
    r.talent_levels[0].insert(template, std::num::NonZeroU8::new(10).unwrap());
    let lv10 = talent_response(&mut r, 0, 0, Slot1);
    assert!(lv10.len() >= 4);
    assert!(lv10.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
    assert!(lv10.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(halcyon_protocol::Fields::BuffApplication(b))
                if b.prefix.definition == 717
                    && b.extras.as_ref().is_some_and(|e| e.words[2] == 10)
        )
    }));
    let equipped = r.world.state_digest();
    assert_ne!(equipped, original);
    assert_ne!(equipped, equipped9);
    assert_eq!(talent_response(&mut r, 0, 0, Slot1).len(), 2);
    assert_eq!(r.world.state_digest(), equipped);
    let cleared = talent_response(&mut r, 0, 0, NoTalent);
    assert!(cleared.len() >= 3);
    assert!(cleared.iter().any(|m| m.is(crate::Opcode::CancelBuff)));
    assert_eq!(r.world.state_digest(), original);
}

#[test]
fn readiness_requires_order_and_authenticated_actor_id() {
    let mut preamble = scene::Preamble::default();
    preamble.observe(
        &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        1505,
    );
    preamble.observe(
        &Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        1505,
    );
    preamble.observe(
        &Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 224, 1, 0]),
        1505,
    );
    assert!(!preamble.scene_requested());
    preamble.observe(
        &Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 225, 1, 0]),
        1505,
    );
    assert!(preamble.scene_requested());
    assert!(!preamble.confirmed());
    preamble.observe(
        &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        1505,
    );
    assert!(preamble.confirmed());
}

#[tokio::test]
async fn aral_loading_emits_periodic_readiness_tables_until_all_confirmed() {
    use crate::Opcode;
    use halcyon_protocol::{ConfirmSceneOwnerBody, SceneReadinessRow, SceneReadinessRowsBody};
    use tokio::sync::{mpsc, watch};

    const FIRST_ACTOR: u32 = 1500;
    let rooms = Rooms::new(Ipv4Addr::LOCALHOST.into(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<_> = (0..SEATS).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: players.clone(),
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.admitted = true;
    let mut streams = Vec::new();
    for player in players {
        let (tx, rx) = mpsc::channel(128);
        room.attach(player, tx, watch::channel(false).0).unwrap();
        streams.push(rx);
    }
    let mut check = |ready: Option<&[usize]>, started: bool, disconnected: Option<usize>| {
        for (viewer, stream) in streams.iter_mut().enumerate() {
            let mut tables = Vec::new();
            let mut starts = 0;
            while let Ok(batch) = stream.try_recv() {
                for m in batch.into_records() {
                    if m.is(Opcode::SceneReadinessRows) {
                        tables.push(SceneReadinessRowsBody::read_body(&m.body).unwrap());
                    }
                    starts += usize::from(m.is(Opcode::StartMatch));
                }
            }
            if disconnected == Some(viewer) {
                assert_eq!(starts, 0, "disconnected seat {viewer}");
                assert!(tables.is_empty(), "disconnected seat {viewer}");
                continue;
            }
            assert_eq!(starts, usize::from(started), "seat {viewer}");
            assert_eq!(tables.len(), usize::from(ready.is_some()), "seat {viewer}");
            if let Some(ready) = ready {
                for (i, row) in tables[0].rows.iter().enumerate() {
                    if i < SEATS {
                        assert_eq!(
                            *row,
                            SceneReadinessRow::occupied(FIRST_ACTOR + i as u32, ready.contains(&i))
                        );
                    } else {
                        assert_eq!(*row, SceneReadinessRow::default());
                    }
                }
            }
        }
    };

    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.phase, RoomPhase::HeroSelect);
    check(None, false, None);
    room.phase_start -= Duration::from_secs_f32(DRAFT_SECONDS);
    room.tick();
    assert_eq!(room.phase, RoomPhase::Loading);
    assert_eq!(room.last_readiness, room.phase_start);
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    check(None, false, None);

    for seat in 0..SEATS {
        let actor = FIRST_ACTOR + seat as u32;
        for request in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
        ] {
            let response = room.receive(seat, 0, request).unwrap();
            assert!(!response.iter().any(|m| m.is(Opcode::SceneReadinessRows)));
        }
        room.seats[seat].world_actor_written = true;
    }
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.world.tick, 0);
    check(Some(&[]), false, None);
    let confirm = |room: &mut Room, seat| {
        let response = room
            .receive(seat, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .unwrap();
        assert!(!response.iter().any(|m| m.is(Opcode::SceneReadinessRows)));
    };
    for seat in [0, 2, 5] {
        confirm(&mut room, seat);
    }
    room.tick();
    check(None, false, None);
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.world.tick, 0);
    check(Some(&[0, 2, 5]), false, None);

    // If a confirmed seat disconnects during loading, remaining seats still receive
    // periodic readiness tables and the disconnected seat reports as not ready.
    let saved_peer = room.seats[2].peers[0].take();
    confirm(&mut room, 1);
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.phase, RoomPhase::Loading);
    assert_eq!(room.world.tick, 0);
    check(Some(&[0, 1, 5]), false, Some(2));
    room.seats[2].peers[0] = saved_peer;

    for seat in [3, 4] {
        confirm(&mut room, seat);
    }
    // A due broadcast on the final confirmation must yield to 03EF.
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.phase, RoomPhase::Running);
    assert_eq!(room.world.tick, 0);
    check(None, true, None);
    room.last_readiness -= Duration::from_secs(1);
    room.tick();
    assert_eq!(room.world.tick, 1);
    check(None, false, None);
}

#[tokio::test]
async fn six_authenticated_aral_streams_cross_into_game_without_reconnect() {
    play_six_seats(Scenario::Crystal).await;
}

#[tokio::test]
async fn six_authenticated_seats_receive_one_result_after_a_team_surrenders() {
    play_six_seats(Scenario::Surrender).await;
}

#[tokio::test]
async fn encrypted_aral_shop_replays_measured_components_and_reconnects() {
    play_six_seats(Scenario::Shop).await;
}

#[tokio::test]
async fn encrypted_player_and_observer_receive_declared_wave_destinations() {
    play_six_seats(Scenario::LanePaths).await;
}

#[tokio::test]
async fn tower_release_reaches_the_registered_players_and_observer_before_impact() {
    play_six_seats(Scenario::NpcAttack).await;
}

#[tokio::test]
async fn encrypted_aral_witnesses_receive_successful_flask_and_sale_once() {
    play_six_seats(Scenario::ItemActions).await;
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    ItemActions,
    NpcAttack,
    Crystal,
    Surrender,
    Shop,
    LanePaths,
}

async fn play_six_seats(scenario: Scenario) {
    let surrender = scenario == Scenario::Surrender;
    let room_id = Uuid::new_v4();
    let rooms = Rooms::new(Ipv4Addr::LOCALHOST.into(), "127.0.0.1".into(), 1, None);
    let players: Vec<_> = (0..SEATS).map(|_| Uuid::new_v4()).collect();
    let mut levels = vec![halcyon_data::TalentLevels::new(); SEATS];
    levels[0].insert(273, std::num::NonZeroU8::new(1).unwrap());
    let reservation = Reservation {
        talent_levels: levels,
        match_id: room_id,
        players: players.clone(),
        teams: vec![],
        mode: "casual_aral".into(),
        difficulty: None,
    };
    assert!(
        rooms
            .reserve(Reservation {
                players: players[..5].to_vec(),
                ..reservation.clone()
            })
            .is_err()
    );
    let address = rooms.reserve(reservation.clone()).unwrap().address;
    assert!(rooms.reserve(reservation.clone()).is_ok());
    let mut changed = reservation;
    changed.talent_levels[0].clear();
    assert!(rooms.reserve(changed).is_err());
    // Test roster uses Idris, one of the three evidenced numeric grants.
    rooms.room(room_id).unwrap().lock().unwrap().world.entities[0].type_id = 273;
    let cipher = MatchCipher::new(&room_id.to_string());
    let mut clients = Vec::new();
    for (index, player) in players.iter().enumerate() {
        let mut socket = TcpStream::connect(&address).await.unwrap();
        socket
            .write_all(&hello("localhost").unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        socket.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, ACK_FRAME);
        let mut auth = [0; 70];
        auth[..36].copy_from_slice(player.to_string().as_bytes());
        socket
            .write_all(
                &cipher
                    .encode(&Message::known(crate::Opcode::RegisterPlayerUuid, auth))
                    .unwrap(),
            )
            .await
            .unwrap();
        let setting = next(&mut socket, &cipher).await;
        assert_eq!(setting.opcode, crate::wire_opcode::MatchSettings);
        assert_eq!(setting.body[16..18], [3, 3]);
        assert_eq!(setting.body[100], (index % 2 + 1) as u8);
        let mode = next(&mut socket, &cipher).await;
        assert_eq!(mode.opcode, crate::wire_opcode::DraftModeAnnouncement);
        assert_eq!(mode.body[..4], 3u32.to_be_bytes());
        let snapshot = until(&mut socket, &cipher, crate::wire_opcode::DraftRosterAral).await;
        let Fields::AralRoster(view) = snapshot.fields().unwrap() else {
            panic!("expected ARAL roster")
        };
        assert_eq!(view.allotted_seconds(), 20.);
        assert_eq!(view.identity(index).unwrap(), player.to_string().as_bytes());
        assert!(!view.slot(6).unwrap().occupied);
        clients.push(socket);
    }

    for player in &players[1..] {
        let notice = until(
            &mut clients[0],
            &cipher,
            crate::wire_opcode::RegisterPlayerUuid,
        )
        .await;
        assert_eq!(
            notice.fields().unwrap(),
            Fields::PlayerUuid(&player.to_string())
        );
    }
    for refresh in 0..3 {
        let request = Message::known(crate::Opcode::DraftRefreshRequest, [0; 6]);
        clients[0]
            .write_all(&cipher.encode(&request).unwrap())
            .await
            .unwrap();
        assert_eq!(
            next(&mut clients[0], &cipher).await.opcode,
            crate::wire_opcode::DraftModeAnnouncement
        );
        let catalog_len = rooms.room(room_id).unwrap().lock().unwrap().catalog.len();
        for _ in 0..catalog_len {
            assert_eq!(
                next(&mut clients[0], &cipher).await.opcode,
                crate::wire_opcode::DraftCatalogEntry
            );
        }
        let first = next(&mut clients[0], &cipher).await;
        assert_eq!(first.opcode, crate::wire_opcode::DraftRosterAral);
        if refresh == 0 {
            let sync = next(&mut clients[0], &cipher).await;
            let mut expected = [0; 86];
            for (i, value) in [(3, 1), (7, 5), (76, 1), (80, 3)] {
                expected[i] = value;
            }
            assert_eq!(
                sync,
                Message::known(crate::Opcode::AralRerollState, expected)
            );
            let second = next(&mut clients[0], &cipher).await;
            assert_eq!(second.opcode, crate::wire_opcode::DraftRosterAral);
            assert_eq!(first.body[8..], second.body[8..]);
        }
        assert_eq!(next(&mut clients[0], &cipher).await, request);
    }
    let room = rooms.room(room_id).unwrap();
    {
        let mut room = room.lock().unwrap();
        room.phase_start = Instant::now() - Duration::from_secs(21);
        room.tick();
        assert_eq!(room.phase, crate::RoomPhase::Loading);
        assert_eq!(
            room.world
                .entities
                .iter_views()
                .filter(|actor| actor.kind == Kind::Hero)
                .count(),
            6
        );
        assert!(
            !room
                .world
                .entities
                .iter_views()
                .any(|actor| (7..=10).contains(&actor.id))
        );
    }
    for socket in &mut clients {
        let mut roster_count = 0;
        loop {
            let frame = next(socket, &cipher).await;
            match frame.known_opcode() {
                Some(crate::Opcode::RegisterPlayerUuid | crate::Opcode::DraftRosterAral) => {}
                Some(crate::Opcode::PlayerInfo) => roster_count += 1,
                Some(crate::Opcode::DraftTransitionToLoading) => break,
                _ => panic!("unexpected frame {:#x} before world request", frame.opcode),
            }
        }
        assert_eq!(roster_count, SEATS);
    }
    for (index, socket) in clients.iter_mut().enumerate() {
        request_scene(socket, &cipher, 1500 + index as u32, true).await;
    }
    // The first socket had entered before the other five made their requests.
    for seat in 1..SEATS {
        let actor = 1500 + seat as u32;
        let handle = until(
            &mut clients[0],
            &cipher,
            crate::wire_opcode::PlayerLoadedScene,
        )
        .await;
        assert!(
            matches!(handle.fields().unwrap(), Fields::HandleRecord {text:b"Guest", field64,lookup, ..}
            if field64 == seat as u32 && lookup == actor)
        );
        assert_eq!(
            next(&mut clients[0], &cipher).await,
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6])
        );
        let confirmation = next(&mut clients[0], &cipher).await;
        assert_eq!(confirmation.opcode, crate::wire_opcode::ConfirmSceneOwner);
        assert_eq!(confirmation.body[..4], actor.to_be_bytes());
        assert_eq!(confirmation.body[4..], [1, 0]);
    }
    assert_eq!(rooms.detail(room_id).unwrap()["phase"], "loading");
    for socket in clients.iter_mut().take(5) {
        ready(socket, &cipher).await;
    }
    assert_eq!(rooms.detail(room_id).unwrap()["phase"], "loading");
    let done = Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]);
    clients[5]
        .write_all(&cipher.encode(&done).unwrap())
        .await
        .unwrap();
    for socket in &mut clients {
        until(socket, &cipher, crate::wire_opcode::SceneLoadedDismiss).await;
        assert_eq!(next(socket, &cipher).await, done);
        assert_eq!(
            next(socket, &cipher).await.opcode,
            crate::wire_opcode::SceneLoadedDismiss
        );
        assert_eq!(
            until(socket, &cipher, crate::wire_opcode::StartMatch)
                .await
                .body,
            [0; 6]
        );
        for actor in (1500..=1505).rev() {
            loop {
                let message = next(socket, &cipher).await;
                if let Some(attr) = halcyon_protocol::AttributeChange::read(&message)
                    && attr.index == 21
                {
                    assert_eq!(
                        (
                            attr.actor,
                            attr.source,
                            attr.layer,
                            attr.set_mode,
                            attr.value
                        ),
                        (actor, u32::MAX, 0, 1, 400.)
                    );
                    break;
                }
                assert!(matches!(
                    message.known_opcode(),
                    Some(
                        crate::Opcode::ApplyBuffCompact
                            | crate::Opcode::ModifyBuffStack
                            | crate::Opcode::ModifyActorAttribute
                            | crate::Opcode::OverrideAbility
                    )
                ));
            }
        }
    }
    assert!(
        room.lock()
            .unwrap()
            .seats
            .iter()
            .all(|seat| seat.world_actor_written)
    );
    let original_home = room.lock().unwrap().world.entities.position(0);
    if scenario == Scenario::Shop {
        super::shop_tests::shop_sequence(
            &mut clients,
            &cipher,
            &rooms,
            room_id,
            &address,
            players[0],
        )
        .await;
        return;
    }
    if !surrender {
        let socket = &mut clients[0];
        let learn = Message::known(crate::Opcode::RequestUpgradeAbility, [1, 0, 0, 0, 0, 0]);
        socket
            .write_all(&cipher.encode(&learn).unwrap())
            .await
            .unwrap();
        until(socket, &cipher, crate::wire_opcode::GrantAbility).await;
        let mut body = [0; 14];
        body[4..8].copy_from_slice(&(-0.0_f32).to_be_bytes());
        body[8..12].copy_from_slice(&0.88_f32.to_be_bytes());
        body[12] = 3;
        body[..4].copy_from_slice(&1000_f32.to_be_bytes());
        let invalid = Message::known(crate::Opcode::RequestPointAbility, body);
        socket
            .write_all(&cipher.encode(&invalid).unwrap())
            .await
            .unwrap();
        let barrier = Message::known(crate::Opcode::ClockSync, [0; 6]);
        socket
            .write_all(&cipher.encode(&barrier).unwrap())
            .await
            .unwrap();
        loop {
            let frame = next(socket, &cipher).await;
            assert!(!matches!(
                frame.opcode,
                crate::wire_opcode::RequestPointAbility | crate::wire_opcode::PlayPointAbility
            ));
            if frame == barrier {
                break;
            }
        }
        body[..4].copy_from_slice(&(-74.0_f32).to_be_bytes());
        let cast = Message::known(crate::Opcode::RequestPointAbility, body);
        let cancel = Message::known(crate::Opcode::RequestCancelAbility, [3, 0, 0, 0, 0, 0]);
        let packet = [
            cipher.encode(&cast).unwrap(),
            cipher.encode(&cancel).unwrap(),
        ]
        .concat();
        socket.write_all(&packet).await.unwrap();
        assert_eq!(
            until(socket, &cipher, crate::wire_opcode::RequestCancelAbility).await,
            cancel
        );
        let confirmed = next(socket, &cipher).await;
        assert!(confirmed.is(crate::Opcode::CancelAbility));
        assert_eq!(&confirmed.body[..10], &[0, 0, 5, 220, 0, 0, 0, 3, 0, 0]);
        socket
            .write_all(&cipher.encode(&cast).unwrap())
            .await
            .unwrap();
        loop {
            let frame = next(socket, &cipher).await;
            assert_ne!(frame.opcode, crate::wire_opcode::PlayPointAbility);
            if frame.is(crate::Opcode::RequestPointAbility) {
                assert_eq!(frame, cast);
                break;
            }
        }
        let release = until(socket, &cipher, crate::wire_opcode::PlayPointAbility).await;
        assert_eq!(release.body[..4], 1500_u32.to_be_bytes());
        assert_eq!(release.body[4..17], cast.body[..13]);
    }
    let point = |x: f32, z: f32| {
        Message::known(
            crate::Opcode::RequestMovePoint,
            [x.to_be_bytes(), z.to_be_bytes()].concat(),
        )
    };
    // The ability checks run during the countdown. Exercise accepted
    // movement only once the opening shopping delay has elapsed.
    room.lock().unwrap().world.tick = halcyon_sim::ARAL_PREP_TICKS;
    for (seat, opcode, x, z) in [
        (0, crate::wire_opcode::RequestMovePoint, -74.0, 0.88),
        (3, crate::wire_opcode::RequestMoveJoystick, 75.0, -5.06),
        (0, crate::wire_opcode::RequestMoveJoystick, -74.0, 0.88),
    ] {
        let mut request = point(x, z);
        request.opcode = opcode;
        clients[seat]
            .write_all(&cipher.encode(&request).unwrap())
            .await
            .unwrap();
        let reply = until(&mut clients[seat], &cipher, crate::wire_opcode::MoveTo).await;
        assert_eq!(
            reply.fields().unwrap(),
            Fields::MoveAction {
                selector: 16 + seat as u8,
                x,
                y: z,
                remaining: &[0; 5]
            }
        );
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m = next(&mut clients[0], &cipher).await;
            if let Fields::Position { entity: 1500, x, y } = m.fields().unwrap() {
                assert!((-78.18..=-74.0).contains(&x) && x > -78.18);
                assert!((y - 0.88).abs() < 0.01);
                break;
            }
        }
    })
    .await
    .unwrap();
    let barrier = Message::known(crate::Opcode::ClockSync, [0; 6]);
    // At the two starting pads, each side sees only its own routes.
    for (viewer, expected) in [(1, vec![19]), (2, vec![16, 16])] {
        clients[viewer]
            .write_all(&cipher.encode(&barrier).unwrap())
            .await
            .unwrap();
        let mut slots = Vec::new();
        loop {
            let response = next(&mut clients[viewer], &cipher).await;
            if response == barrier {
                break;
            }
            if response.is(crate::Opcode::MoveTo) {
                slots.push(response.body[0]);
            }
        }
        assert_eq!(slots, expected);
    }
    // The server acknowledges the requested target only after validating the attack.
    {
        let mut state = room.lock().unwrap();
        state
            .world
            .entities
            .set_position(0, halcyon_sim::Position { x: 1., y: 0. });
        state
            .world
            .entities
            .set_position(1, halcyon_sim::Position { x: 4., y: 0. });
    }
    clients[0]
        .write_all(&cipher.encode(&point(2., 0.)).unwrap())
        .await
        .unwrap();
    assert_eq!(
        until(&mut clients[0], &cipher, crate::wire_opcode::MoveTo)
            .await
            .body[0],
        16
    );
    assert_eq!(
        until(&mut clients[1], &cipher, crate::wire_opcode::MoveTo)
            .await
            .body[0],
        16
    );
    for target in [1500_u32, 19999, 1501] {
        let mut body = target.to_be_bytes().to_vec();
        body.push(0);
        clients[0]
            .write_all(
                &cipher
                    .encode(&Message::known(
                        crate::Opcode::RequestModifyBasicAttackTarget,
                        body,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
    }
    let ack = until(
        &mut clients[0],
        &cipher,
        crate::wire_opcode::RequestModifyBasicAttackTarget,
    )
    .await;
    assert_eq!(ack.body, [0, 0, 5, 221, 0, 0]);
    let chosen = halcyon_protocol::TalentSelection::Slot0;
    let expected = halcyon_protocol::EquippedTalent {
        actor: 1500,
        selection: chosen,
        level: 1,
    };
    clients[0]
        .write_all(&cipher.encode(&chosen.request()).unwrap())
        .await
        .unwrap();
    for socket in &mut clients {
        let announced = until(socket, &cipher, crate::wire_opcode::RequestEquipTalent).await;
        assert_eq!(announced.body, [0; 6]);
        let equipped = next(socket, &cipher).await;
        assert_eq!(
            equipped.fields().unwrap(),
            Fields::Live(halcyon_protocol::LiveFields::TalentEquipped(expected))
        );
    }
    clients[0]
        .write_all(&cipher.encode(&chosen.request()).unwrap())
        .await
        .unwrap();
    until(&mut clients[0], &cipher, crate::wire_opcode::EquipTalent).await;
    clients[1]
        .write_all(&cipher.encode(&barrier).unwrap())
        .await
        .unwrap();
    loop {
        let frame = next(&mut clients[1], &cipher).await;
        if frame == barrier {
            break;
        }
        assert!(!matches!(
            frame.opcode,
            crate::wire_opcode::RequestEquipTalent | crate::wire_opcode::EquipTalent
        ));
    }
    let selection = Message::known(crate::Opcode::RequestRecommendedBuildPath, [2]);
    clients[0]
        .write_all(&cipher.encode(&selection).unwrap())
        .await
        .unwrap();
    until(
        &mut clients[0],
        &cipher,
        crate::wire_opcode::SetRecommendedBuildPath,
    )
    .await;
    let (observer_address, grant) = rooms.observe(room_id, Uuid::new_v4()).unwrap();
    let mut observer = TcpStream::connect(observer_address).await.unwrap();
    observer
        .write_all(&hello("localhost").unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    observer.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    observer
        .write_all(
            &cipher
                .encode(&Message::known(
                    crate::Opcode::RegisterPlayerUuid,
                    grant.to_string().as_bytes(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let scoreboard = next(&mut observer, &cipher).await;
    assert!(scoreboard.is(crate::Opcode::DraftRosterAral));
    for actor in 1500_u32..1506 {
        let frame = next(&mut observer, &cipher).await;
        assert!(frame.is(crate::Opcode::PlayerInfo));
        assert_eq!(&frame.body[..128], &[0; 128]);
        assert_eq!(&frame.body[160..164], &actor.to_be_bytes());
    }
    let path = until(
        &mut observer,
        &cipher,
        crate::wire_opcode::SetRecommendedBuildPath,
    )
    .await;
    assert_eq!(&path.body[..5], &[0, 0, 5, 220, 2]);
    let restored = until(&mut observer, &cipher, crate::wire_opcode::EquipTalent).await;
    assert_eq!(
        restored.fields().unwrap(),
        Fields::Live(halcyon_protocol::LiveFields::TalentEquipped(expected))
    );
    let clear = halcyon_protocol::TalentSelection::NoTalent;
    clients[0]
        .write_all(&cipher.encode(&clear.request()).unwrap())
        .await
        .unwrap();
    for socket in clients.iter_mut().chain(std::iter::once(&mut observer)) {
        let cleared = until(socket, &cipher, crate::wire_opcode::EquipTalent).await;
        assert_eq!(cleared.body, [0, 0, 5, 220, 255, 0]);
    }
    if scenario == Scenario::ItemActions {
        use halcyon_protocol::Opcode;
        {
            let mut room = room.lock().unwrap();
            let far = room.world.entities.position(1);
            for idx in 0..room.world.entities.len().min(SEATS) {
                let position = if room.world.entities[idx].team == 0 {
                    original_home
                } else {
                    halcyon_sim::Position {
                        x: far.x.max(20.),
                        y: far.y,
                    }
                };
                room.world.entities.set_position(idx, position);
            }
            let id = room.world.entities[0].id;
            room.world.command(id, halcyon_sim::Command::Stop).unwrap();
            room.tick();
            // Official ARAL rule: leaving spawn while alive locks the shop until death/respawn.
            // Respawn hero 0 cleanly at the fountain so item-action witness assertions below
            // are deterministic regardless of whether the live tick task stepped at x=1..2.
            let _ = room.world.apply_true_damage(id, f32::MAX);
            if let Some(secs) = room.world.respawn_seconds(id) {
                room.world.tick += (secs * halcyon_sim::TICK_HZ as f32).ceil() as u64;
            }
            room.tick();
            assert!(
                room.world.entities.hp(0) > 0.0,
                "hero 0 must respawn cleanly at fountain to unlock ARAL shop"
            );
        }
        {
            let mut state = room.lock().unwrap();
            let gold = state.world.entities.gold(0);
            state.world.entities.set_gold(0, gold + 500);
        }
        let buy_infusion = Message::known(
            Opcode::BuyItem,
            [1500u32.to_be_bytes(), 493u32.to_be_bytes()].concat(),
        );
        clients[0]
            .write_all(&cipher.encode(&buy_infusion).unwrap())
            .await
            .unwrap();
        let held = loop {
            let grant = until_with_timeout(
                &mut clients[0],
                &cipher,
                crate::wire_opcode::ItemGrant,
                Duration::from_secs(10),
            )
            .await;
            if grant.body[4..8] == 493u32.to_be_bytes() {
                break u32::from_be_bytes(grant.body[8..12].try_into().unwrap());
            }
        };
        let press = cipher
            .encode(&Message::known(
                Opcode::RequestActivateItemSelf,
                held.to_be_bytes(),
            ))
            .unwrap();
        clients[0]
            .write_all(&[press.as_slice(), press.as_slice()].concat())
            .await
            .unwrap();
        let [owner, ally] = clients.get_disjoint_mut([0, 2]).unwrap();
        let mut shared = None;
        for socket in [owner, ally, &mut observer] {
            let effect = loop {
                let m = until(socket, &cipher, crate::wire_opcode::ApplyBuffCompact).await;
                if let Fields::BuffApplication(b) = m.fields().unwrap()
                    && b.prefix.definition
                        == halcyon_protocol::BuffDefinition::WeaponInfusion as u16
                {
                    assert_eq!(
                        (b.prefix.source, b.prefix.target, b.prefix.duration_bits),
                        (1500, 1500, 0x58b0)
                    );
                    break b.prefix.instance;
                }
            };
            assert!(shared.replace(effect).is_none_or(|old| old == effect));
            let m = next(socket, &cipher).await;
            let stack = m.buff_stack().unwrap();
            assert_eq!(
                (stack.target, stack.instance, stack.count),
                (
                    1500,
                    effect,
                    u32::from(room.lock().unwrap().world.entities.level(0))
                )
            );
        }
        let buy_block = Message::known(
            Opcode::BuyItem,
            [1500u32.to_be_bytes(), 485u32.to_be_bytes()].concat(),
        );
        clients[0]
            .write_all(&cipher.encode(&buy_block).unwrap())
            .await
            .unwrap();
        let instance = loop {
            let m = until_with_timeout(
                &mut clients[0],
                &cipher,
                crate::wire_opcode::ItemGrant,
                Duration::from_secs(10),
            )
            .await;
            if m.body[4..8] == 485u32.to_be_bytes() {
                break u32::from_be_bytes(m.body[8..12].try_into().unwrap());
            }
        };
        let press = Message::known(Opcode::RequestActivateItemSelf, instance.to_be_bytes());
        let packet = cipher.encode(&press).unwrap();
        clients[0]
            .write_all(&[packet.as_slice(), packet.as_slice()].concat())
            .await
            .unwrap();
        let [owner, ally] = clients.get_disjoint_mut([0, 2]).unwrap();
        for socket in [owner, ally, &mut observer] {
            until(socket, &cipher, crate::wire_opcode::ItemActivated).await;
            let mut key = 0;
            for opcode in [
                Opcode::ApplyBuffCompact,
                Opcode::ApplyBuffCompact,
                Opcode::ModifyActorResource,
                Opcode::ApplyBuffCompact,
            ] {
                let m = next(socket, &cipher).await;
                assert!(m.is(opcode));
                if let Fields::BuffApplication(effect) = m.fields().unwrap()
                    && effect.prefix.definition == 268
                {
                    key = effect.prefix.instance;
                }
            }
            assert!(key > 1505);
            let end = until(socket, &cipher, crate::wire_opcode::TimeoutBuff).await;
            assert_eq!(end.buff_mutation().unwrap().instance, key);
        }
        let buy = Message::known(
            Opcode::BuyItem,
            [1500u32.to_be_bytes(), 473u32.to_be_bytes()].concat(),
        );
        clients[0]
            .write_all(&cipher.encode(&buy).unwrap())
            .await
            .unwrap();
        // All six participants have the scoreboard hero. The enemy team
        // cannot see the fountain, even when a purchase is delivered there.
        let hidden = {
            let state = room.lock().unwrap();
            let buyer = state.world.entities[0].id;
            std::array::from_fn::<_, SEATS, _>(|seat| {
                assert!(state.scene_views[seat].knows(buyer));
                !state
                    .world
                    .visible_index(state.world.entities[seat].team, 0)
            })
        };
        assert_eq!(hidden.iter().filter(|h| **h).count(), SEATS / 2);
        let mut instance = None;
        for socket in clients.iter_mut().chain(std::iter::once(&mut observer)) {
            loop {
                let grant = until_with_timeout(
                    socket,
                    &cipher,
                    crate::wire_opcode::ItemGrant,
                    Duration::from_secs(10),
                )
                .await;
                let item =
                    halcyon_protocol::ItemGrantBody::read_exact_or_padded(&grant.body).unwrap();
                if item.actor == 1500 && item.item == 473 {
                    assert!(
                        instance
                            .replace(item.instance)
                            .is_none_or(|was| was == item.instance)
                    );
                    break;
                }
            }
        }
        let instance = instance.unwrap();
        let balance = {
            let mut state = room.lock().unwrap();
            let id = state.world.entities[0].id;
            let sale = state.world.sell_item(id, instance).unwrap();
            assert!(state.world.sell_item(id, instance).is_err());
            state
                .world
                .command(
                    id,
                    halcyon_sim::Command::ActivateHealingFlask { instance: 2000 },
                )
                .unwrap();
            assert!(
                state
                    .world
                    .command(
                        id,
                        halcyon_sim::Command::ActivateHealingFlask { instance: 2000 }
                    )
                    .is_err()
            );
            let point = state.world.entities.position(0);
            state
                .world
                .command(
                    id,
                    halcyon_sim::Command::DeployVisionTotem {
                        instance: 2001,
                        point,
                    },
                )
                .unwrap();
            state.tick();
            sale.balance
        };
        for (seat, socket) in clients
            .iter_mut()
            .chain(std::iter::once(&mut observer))
            .enumerate()
            .skip(1)
        {
            let sale = until(socket, &cipher, crate::wire_opcode::SellItem).await;
            assert_eq!(
                &sale.body[..8],
                &[1500u32.to_be_bytes(), instance.to_be_bytes()].concat()
            );
            for _ in 0..2 {
                assert!(next(socket, &cipher).await.is(Opcode::ModifyActorAttribute));
            }
            let remove = next(socket, &cipher).await;
            assert!(remove.is(Opcode::ConsumeItem));
            assert_eq!(
                &remove.body[..10],
                &[sale.body[..8].to_vec(), vec![0, 1]].concat()
            );
            let money =
                halcyon_protocol::ResourceChange::read(&next(socket, &cipher).await).unwrap();
            assert_eq!(
                (money.actor, money.index, money.set_mode, money.value),
                (1500, 6, 1, balance as f32)
            );
            if hidden.get(seat) == Some(&true) {
                continue;
            }
            let request = next(socket, &cipher).await;
            assert!(request.is(Opcode::RequestActivateItemSelf));
            assert_eq!(&request.body[..4], &2000u32.to_be_bytes());
            let active = next(socket, &cipher).await;
            assert!(active.is(Opcode::ItemActivated));
            assert_eq!(
                &active.body[..12],
                &[
                    1500u32.to_be_bytes(),
                    2000u32.to_be_bytes(),
                    u32::MAX.to_be_bytes()
                ]
                .concat()
            );
            assert_eq!(&active.body[12..21], &[0, 0, 0, 0, 0, 0, 0, 0, 2]);
            // All 62 original uses put 259 immediately after 044C.
            // Placing a camera on this same tick is our ordering test.
            let effect = next(socket, &cipher).await;
            let Fields::BuffApplication(flask) = effect.fields().unwrap() else {
                panic!("expected Flask effect before the next item, got {effect:?}");
            };
            assert_eq!(flask.prefix.target, 1500);
            assert_eq!(flask.prefix.source, 1500);
            assert_eq!(
                flask.prefix.definition,
                halcyon_protocol::BuffDefinition::ItemHealingFlask.as_raw()
            );
            assert_eq!(flask.prefix.duration_bits, 0x4500);
            let point = next(socket, &cipher).await;
            assert!(point.is(Opcode::RequestActivateItemPoint));
            assert_eq!(&point.body[12..16], &2001_u32.to_be_bytes());
            let cam = next(socket, &cipher).await;
            assert!(cam.is(Opcode::ItemActivated));
            assert_eq!(&cam.body[..4], &1500_u32.to_be_bytes());
            assert_eq!(&cam.body[12..16], &point.body[..4]);
            assert_eq!(&cam.body[16..20], &point.body[8..12]);
            assert_eq!(cam.body[20], 1);
            timeout(Duration::from_secs(3), async {
                loop {
                    let message = next(socket, &cipher).await;
                    assert!(
                        !matches!(message.fields(), Ok(Fields::BuffApplication(extra))
                        if extra.prefix == flask.prefix)
                    );
                    if let Some(change) = halcyon_protocol::ResourceChange::read(&message)
                        && change.actor == 1500
                        && change.resource() == halcyon_protocol::ActorResource::Barrier
                    {
                        assert_eq!((change.set_mode, change.flags), (0, [1, 0]));
                        assert!(change.value > 0.);
                        break;
                    }
                }
            })
            .await
            .expect("Flask barrier missing after use");
        }
        for seat in (0..SEATS).filter(|&seat| seat == 0 || hidden[seat]) {
            let mut activations = Vec::new();
            clients[seat]
                .write_all(&cipher.encode(&barrier).unwrap())
                .await
                .unwrap();
            loop {
                let m = next(&mut clients[seat], &cipher).await;
                if m == barrier {
                    break;
                }
                assert!(!matches!(
                    m.known_opcode(),
                    Some(
                        Opcode::SellItem
                            | Opcode::ItemGrant
                            | Opcode::RequestActivateItemSelf
                            | Opcode::RequestActivateItemPoint
                    )
                ));
                if m.is(Opcode::ItemActivated) {
                    assert_eq!(&m.body[..4], &1500_u32.to_be_bytes());
                    activations.push(u32::from_be_bytes(m.body[4..8].try_into().unwrap()));
                }
            }
            // The placer receives the deployment result, without a duplicate
            // point request. The opponent has no sight of this pad.
            let expected: &[u32] = if seat == 0 { &[2001] } else { &[] };
            assert_eq!(activations, expected);
        }
        rooms.revoke_observer(room_id, grant).unwrap();
        return;
    }
    if scenario == Scenario::NpcAttack {
        let wire_tower = {
            let mut state = room.lock().unwrap();
            let tower = state
                .world
                .entities
                .iter_views()
                .find(|e| state.world.aral_structure_slot(e.id) == Some(7))
                .unwrap();
            let (tower_id, pos) = (tower.id, tower.position());
            state.world.entities.set_position(
                1,
                halcyon_sim::Position {
                    x: pos.x + 1.,
                    y: pos.y,
                },
            );
            u32::from(crate::replication::messages::wire_id(tower_id))
        };
        let mut shared_id = None;
        for socket in clients
            .iter_mut()
            .take(2)
            .chain(std::iter::once(&mut observer))
        {
            tokio::time::timeout(Duration::from_secs(2), async {
                let mut releases = 0;
                let mut fires = 0;
                loop {
                    let msg = next(socket, &cipher).await;
                    if msg.is(crate::Opcode::PlayTargetAbility)
                        && msg.body[..4] == wire_tower.to_be_bytes()
                        && msg.body[4..8] == 1501u32.to_be_bytes()
                    {
                        let sel = msg.body[8];
                        assert!(
                            sel == 0 || sel == 1,
                            "expected turret DefaultAttack(0) or RotateTowardsTarget(1), got {sel}"
                        );
                        if sel == 0 {
                            releases += 1;
                        }
                    }
                    if let Fields::Projectile(halcyon_protocol::ProjectileAction::FireTracked(f)) =
                        msg.fields().unwrap()
                        && f.slots == [7, 7, 17]
                    {
                        assert_eq!(releases, 1);
                        assert_eq!(
                            (f.profile_word, f.values, f.operand),
                            (403962522, [0.], 112)
                        );
                        assert_eq!(*shared_id.get_or_insert(f.projectile), f.projectile);
                        fires += 1;
                    }
                    if msg.is(crate::Opcode::HealthImpact)
                        && msg.body[..4] == 1501u32.to_be_bytes()
                        && msg.body[4..8] == wire_tower.to_be_bytes()
                    {
                        assert_eq!((releases, fires), (1, 1));
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        rooms.revoke_observer(room_id, grant).unwrap();
        return;
    }
    if scenario == Scenario::LanePaths {
        let (wire_actor, destination) = {
            let mut state = room.lock().unwrap();
            state.world.tick = 15 * halcyon_sim::TICK_HZ - 1;
            for _ in 0..10 {
                state.tick();
            }
            let wave = state
                .world
                .entities
                .iter_views()
                .find(|e| e.kind == Kind::Minion && e.team == 0)
                .unwrap();
            (
                u32::from(crate::replication::messages::wire_id(wave.id)),
                wave.lane_step().unwrap().0,
            )
        };
        for viewer in [&mut clients[2], &mut observer] {
            let mut registered = None;
            let mut rows = Vec::new();
            let mut saw_path = false;
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let m = next(viewer, &cipher).await;
                    if matches!(
                        m.opcode,
                        crate::wire_opcode::EntitySpawn | crate::wire_opcode::HeroSpawn
                    ) && m.body[8..12] == wire_actor.to_be_bytes()
                    {
                        registered = Some(
                            m.body[if m.is(crate::Opcode::EntitySpawn) {
                                116
                            } else {
                                745
                            }],
                        );
                    }
                    if m.is(crate::Opcode::MoveTo) && Some(m.body[0]) == registered {
                        let expected = crate::replication::slots::point_move::destination(
                            registered.unwrap(),
                            destination,
                        );
                        assert_eq!(m.body[..9], expected.body);
                        saw_path = true;
                    }
                    if m.is(crate::Opcode::ModifyVisibility)
                        && m.body[..4] == wire_actor.to_be_bytes()
                    {
                        assert!(saw_path && registered.is_some());
                        rows.push(<[u8; 4]>::try_from(&m.body[4..8]).unwrap());
                        if rows.len() == 7 {
                            assert_eq!(
                                rows,
                                [
                                    [0, 1, 0, 0],
                                    [1, 1, 15, 0],
                                    [3, 1, 0, 0],
                                    [4, 1, 0, 0],
                                    [5, 1, 0, 0],
                                    [6, 1, 0, 0],
                                    [7, 1, 0, 0]
                                ]
                            );
                            break;
                        }
                    }
                }
            })
            .await
            .unwrap();
        }
        let hidden = wire_actor.to_be_bytes();
        clients[3]
            .write_all(&cipher.encode(&barrier).unwrap())
            .await
            .unwrap();
        loop {
            let m = next(&mut clients[3], &cipher).await;
            if m == barrier {
                break;
            }
            if m.is(crate::Opcode::ModifyVisibility) {
                assert_ne!(m.body[..4], hidden);
            }
            if matches!(
                m.opcode,
                crate::wire_opcode::EntitySpawn | crate::wire_opcode::HeroSpawn
            ) {
                assert_ne!(m.body[8..12], hidden);
            }
        }
    }
    rooms.revoke_observer(room_id, grant).unwrap();
    if scenario == Scenario::LanePaths {
        return;
    }
    // Re-equip so the reconnect below restores both a positive selection and an explicit clear.
    clients[0]
        .write_all(&cipher.encode(&chosen.request()).unwrap())
        .await
        .unwrap();
    for socket in &mut clients {
        until(socket, &cipher, crate::wire_opcode::EquipTalent).await;
    }

    // A paid/earned slot request has no trusted level in this room.
    // The next authoritative response must be for the explicit NoTalent request.
    for selection in [
        halcyon_protocol::TalentSelection::Slot2,
        halcyon_protocol::TalentSelection::NoTalent,
    ] {
        clients[3]
            .write_all(&cipher.encode(&selection.request()).unwrap())
            .await
            .unwrap();
    }
    let talent = until(&mut clients[3], &cipher, crate::wire_opcode::EquipTalent).await;
    assert_eq!(
        talent.fields().unwrap(),
        Fields::Live(halcyon_protocol::LiveFields::TalentEquipped(
            halcyon_protocol::EquippedTalent {
                actor: 1503,
                selection: halcyon_protocol::TalentSelection::NoTalent,
                level: 0
            }
        ))
    );
    assert_eq!(rooms.detail(room_id).unwrap()["botPlayers"], 0);
    clients[0]
        .write_all(&cipher.encode(&Message::movement(4., 0.)).unwrap())
        .await
        .unwrap();
    let move_reply = until(&mut clients[0], &cipher, crate::wire_opcode::MoveTo).await;
    let move_body = halcyon_protocol::MoveToBody::read_exact_or_padded(&move_reply.body).unwrap();
    assert_eq!((move_body.x, move_body.y), (4., 0.));
    assert_eq!(rooms.detail(room_id).unwrap()["phase"], "running");

    clients[3].shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while room.lock().unwrap().seats[3].peers[0].is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut returned = TcpStream::connect(&address).await.unwrap();
    returned
        .write_all(&hello("localhost").unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    returned.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    returned
        .write_all(
            &cipher
                .encode(&Message::known(
                    crate::Opcode::RegisterPlayerUuid,
                    players[3].to_string().as_bytes(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    until(
        &mut returned,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    request_scene(&mut returned, &cipher, 1503, false).await;
    ready(&mut returned, &cipher).await;
    let destination = (75.0, -5.06);
    returned
        .write_all(&cipher.encode(&point(destination.0, destination.1)).unwrap())
        .await
        .unwrap();
    let ack = timeout(Duration::from_secs(3), async {
        loop {
            let message = next(&mut returned, &cipher).await;
            if message.is(crate::Opcode::MoveTo) {
                let movement =
                    halcyon_protocol::MoveToBody::read_exact_or_padded(&message.body).unwrap();
                if movement.selector == 19 {
                    break movement;
                }
            }
        }
    })
    .await
    .expect("reconnected seat 3 did not receive its movement acknowledgement");
    assert_eq!((ack.x, ack.y), destination);
    clients[3] = returned;

    if surrender {
        use halcyon_protocol::{AralSurrenderBoard, LiveFields, SurrenderPhase, SurrenderVote};
        async fn board(socket: &mut TcpStream, cipher: &MatchCipher) -> AralSurrenderBoard {
            let message = until(
                socket,
                cipher,
                crate::wire_opcode::TeamSurrenderStateChanged,
            )
            .await;
            let Fields::Live(LiveFields::AralSurrenderBoard(row)) = message.fields().unwrap()
            else {
                panic!("expected an ARAL surrender board")
            };
            assert_eq!(row.wire_team, 2);
            row
        }
        // Seat 3 was the first participant. Its row is retained after returning,
        // even though the other two players haven't appeared on the board yet.
        for teammate in [1, 5] {
            for state in [SurrenderVote::Abstain, SurrenderVote::None] {
                let row = board(&mut clients[teammate], &cipher).await;
                assert_eq!(row.phase, SurrenderPhase::Idle.raw());
                assert_eq!(row.actors, [1503, u32::MAX, u32::MAX]);
                assert_eq!(
                    row.votes.map(SurrenderVote::from_wire),
                    [state, SurrenderVote::None, SurrenderVote::None]
                );
                assert_eq!(row.cooldowns, [0.; 3]);
            }
        }
        room.lock().unwrap().world.tick = 300 * halcyon_sim::TICK_HZ;
        let yes = cipher.encode(&Message::aral_surrender_request()).unwrap();
        for (votes, seat) in [1, 3, 5].into_iter().enumerate() {
            clients[seat].write_all(&yes).await.unwrap();
            for teammate in [1, 3, 5] {
                let row = board(&mut clients[teammate], &cipher).await;
                let phase = if votes == 2 {
                    SurrenderPhase::Passed
                } else {
                    SurrenderPhase::Open
                };
                assert_eq!(row.phase, phase.raw());
                assert_eq!(
                    row.actors,
                    [1503, 1501, if votes == 2 { 1505 } else { u32::MAX }]
                );
                assert!(row.cooldowns[0] >= 420.);
                assert_eq!(row.cooldowns[0], row.cooldowns[1]);
                assert_eq!(row.cooldowns[2], 0.);
                assert_eq!(
                    row.votes
                        .iter()
                        .filter(|&&v| v == SurrenderVote::Yes.raw())
                        .count(),
                    votes + 1
                );
            }
        }
        let postgame_clock = Message::clock(123.5);
        clients[1]
            .write_all(&cipher.encode(&point(75.0, -5.06)).unwrap())
            .await
            .unwrap();
        clients[1]
            .write_all(&cipher.encode(&postgame_clock).unwrap())
            .await
            .unwrap();
        loop {
            let response = next(&mut clients[1], &cipher).await;
            assert_ne!(response.opcode, crate::wire_opcode::MoveTo);
            if response.is(crate::Opcode::ClockSync) {
                assert_eq!(response.body[..4], 123.5_f32.to_be_bytes());
                break;
            }
        }
        let mut room = room.lock().unwrap();
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert!(
            room.world
                .entities
                .iter_views()
                .filter(|e| e.kind == Kind::Crystal)
                .all(|e| e.hp() > 0.)
        );
        room.phase_start = Instant::now() - Duration::from_secs(14);
        room.tick();
        assert!(!*room.stop.borrow());
        room.phase_start = Instant::now() - Duration::from_secs(15);
        room.tick();
        assert!(*room.stop.borrow());
    } else {
        let mut room = room.lock().unwrap();
        let crystal_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        let crystal = room.world.entities.view(crystal_idx);
        let (target, position) = (crystal.id, crystal.position());
        // The last attack is legal only after both enemy base towers fell.
        for i in 0..room.world.entities.len() {
            let actor = &room.world.entities[i];
            if actor.kind == Kind::Tower && actor.team == 1 {
                room.world.entities.set_hp(i, 0.);
            }
        }
        room.world.entities.set_hp(crystal_idx, 0.1);
        room.world.entities.set_position(0, position);
        room.world.tick = 15;
        room.world
            .command(1, halcyon_sim::Command::Attack(target))
            .unwrap();
        let mut release = None;
        let mut launch = None;
        for _ in 0..halcyon_sim::TICK_HZ {
            for event in room.tick_capturing_events() {
                use halcyon_sim::{CombatEvent, Event};
                match event {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: id,
                        projectile: Some(shot),
                    }) if id == target => {
                        release = Some((room.world.tick, shot));
                    }
                    Event::Combat(CombatEvent::BasicProjectile {
                        source: 1,
                        target: id,
                        projectile,
                        release_tick,
                        ..
                    }) if id == target => {
                        assert_eq!(release, Some((release_tick, projectile)));
                        assert!(room.world.tick > release_tick);
                        launch = Some(room.world.tick);
                    }
                    _ => {}
                }
            }
            if room.phase == crate::RoomPhase::Ending {
                break;
            }
        }
        assert!(
            launch.is_some_and(|t| t + 1 == room.world.tick),
            "point-blank crystal hit, release {release:?}, launch {launch:?}, tick {}, hero {}, hp {}",
            room.world.tick,
            room.world.entities[0].type_id,
            room.world.entities.hp(crystal_idx)
        );
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert!(!*room.stop.borrow());
        room.phase_start = Instant::now() - Duration::from_secs(6);
        room.tick();
        assert!(*room.stop.borrow());
    }
    for socket in &mut clients {
        let message = if surrender {
            loop {
                let message = next(socket, &cipher).await;
                assert!(!matches!(
                    message.opcode,
                    crate::wire_opcode::CrystalShattered
                        | crate::wire_opcode::TeamSurrenderStateChanged
                ));
                if message.is(crate::Opcode::PostMatchStats) {
                    break message;
                }
            }
        } else {
            let postgame = until(socket, &cipher, crate::wire_opcode::CrystalShattered).await;
            assert_eq!(postgame.body, [0; 6]);
            let death = until(socket, &cipher, crate::wire_opcode::ActorDeath).await;
            assert_eq!(
                u32::from_be_bytes(death.body[..4].try_into().unwrap()),
                2009
            );
            until(socket, &cipher, crate::wire_opcode::PostMatchStats).await
        };
        let Fields::MatchStatistics(report) = message.fields().unwrap() else {
            panic!("expected a native statistics report");
        };
        for seat in 0..SEATS {
            let stats = report.slot(seat).unwrap();
            assert_eq!(stats.player, 1500 + seat as u32);
            assert_eq!(stats.team, 1 + (seat % 2) as u8);
        }
        assert_eq!(report.slot(SEATS).unwrap().player, u32::MAX);
        let victory = next(socket, &cipher).await;
        assert_eq!(
            (victory.opcode, victory.body.as_slice()),
            (
                crate::wire_opcode::EndMatch,
                &[0, 0, 0, 1, if surrender { 2 } else { 0 }, 0][..]
            )
        );
        if !surrender {
            for recipient in (1500..=1505).rev().chain([u32::MAX]) {
                let message = next(socket, &cipher).await;
                assert!(message.is(crate::Opcode::MakeAnnouncement));
                let body =
                    halcyon_protocol::AnnouncementBody::read_padded_zero(&message.body).unwrap();
                assert_eq!(body.key, halcyon_protocol::AnnouncementKey::GameOver);
                assert_eq!(
                    (body.recipient, body.subject, body.arg),
                    (recipient, 1504, 1)
                );
            }
        }
    }
}

#[tokio::test]
async fn aral_red_mist_is_published_and_restored_on_a_fresh_control_stream() {
    use crate::Opcode;
    use halcyon_protocol::{BuffChange, BuffDefinition, RequestTargetAbilityBody};
    use halcyon_sim::{ActorVitals, Command, Position};
    use tokio::sync::{mpsc, watch};

    let data = halcyon_data::GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        2,
        Some(data.clone()),
    );
    let draw = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|message| match message.fields() {
                Ok(Fields::BuffApplication(buff))
                    if buff.prefix.target == 1500
                        && [
                            BuffDefinition::RonaWhirlwind.as_raw(),
                            BuffDefinition::RonaWhirlwindFortification.as_raw(),
                        ]
                        .contains(&buff.prefix.definition) =>
                {
                    Some((
                        buff.prefix.instance,
                        buff.prefix.definition,
                        buff.prefix.duration(),
                    ))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for (mode, player_count) in [("casual_aral", SEATS), ("battle_royale_bots_solo", 1)] {
        let players: Vec<_> = (0..player_count).map(|_| Uuid::new_v4()).collect();
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: players.clone(),
                teams: (0..player_count).map(|index| (index % 2) as u8).collect(),
                mode: mode.into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let enter = |room: &mut Room| {
            room.seats[0].loading_roster_sent = true;
            let mut out = Vec::new();
            for msg in [
                Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
                Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
                Message::known(Opcode::SceneReadyConfirm, [0; 6]),
            ] {
                out.extend(room.receive(0, 0, msg).unwrap());
            }
            room.seats[0].world_actor_written = true;
            out
        };
        let cast = |selector| {
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector,
            }
            .encode_padded()
        };
        let (tx, mut rx) = mpsc::channel(128);
        let (_, _, generation, _) = room
            .attach(players[0], tx, watch::channel(false).0)
            .unwrap();
        room.world.select_hero(0, "Hero016", data).unwrap();
        room.picks[0].name = "Hero016".into();
        room.phase(crate::RoomPhase::Loading);
        enter(&mut room);
        room.phase(crate::RoomPhase::Running);
        for seat in 0..SEATS {
            room.world.entities[seat].bot = false;
        }
        room.world.entities.set_ability_ranks(0, [0, 0, 1]);
        let source = room.world.entities[0].id;
        let target = room.world.entities[1].id;
        let start = room.world.entities.position(0);
        room.world.entities.set_position(
            1,
            Position {
                x: start.x + 1.0,
                y: start.y,
            },
        );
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
        assert!(
            (0..400).any(|_| {
                room.tick();
                while rx.try_recv().is_ok() {}
                room.world.kit_resource(source) >= 60.0
            }),
            "{mode}"
        );
        room.world.command(source, Command::Stop).unwrap();

        room.receive(0, 0, cast(2)).unwrap();
        for _ in 0..6 {
            room.tick();
        }
        assert!(room.world.rona_whirlwind_active(source), "{mode}");
        let live: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .collect();
        let initial = draw(&live);
        assert_eq!(
            initial
                .iter()
                .map(|&(_, definition, seconds)| (definition, seconds))
                .collect::<Vec<_>>(),
            [
                (BuffDefinition::RonaWhirlwind.as_raw(), -1.0),
                (BuffDefinition::RonaWhirlwindFortification.as_raw(), -1.0),
            ],
            "{mode}"
        );
        assert!(
            live.iter()
                .filter_map(Message::buff_stack)
                .any(|stack| stack.instance == initial[1].0 && stack.count == 2),
            "{mode}"
        );

        room.detach(0, 0, generation);
        let (tx, mut rx) = mpsc::channel(128);
        let (_, _, _, _) = room
            .attach(players[0], tx, watch::channel(false).0)
            .unwrap();
        let fresh = enter(&mut room);
        assert_eq!(draw(&fresh), initial, "{mode}");

        if room.known_queue == Some(halcyon_protocol::ce::KnownQueue::BattleRoyaleBotsSolo) {
            // The solo roster still declares hidden heroes for the scoreboard.
            // Rebuild the same reconnect from the opponent's perspective.
            room.world.clear_attack_reveal(source);
            let ordinary = room.world.entities.visibility_state(0);
            room.world.entities.set_visibility_state(
                0,
                halcyon_sim::ActorVisibilityState {
                    stealthed: true,
                    ..ordinary
                },
            );
            assert!(!room.world.visible_index(room.world.entities[1].team, 0));
            let hidden = crate::modes::scene::solo_opening(&mut room, 1).unwrap();
            assert!(draw(&hidden).is_empty());
            assert!(
                !hidden
                    .iter()
                    .filter_map(Message::buff_stack)
                    .any(|stack| stack.target == 1500 && stack.instance == initial[1].0)
            );
            room.world.entities.set_visibility_state(0, ordinary);
            assert_eq!(
                draw(&crate::modes::scene::solo_opening(&mut room, 1).unwrap()),
                initial
            );
        }

        room.receive(0, 0, cast(5)).unwrap();
        assert!(!room.world.rona_whirlwind_active(source), "{mode}");
        let updates: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .filter_map(|message| {
                message
                    .buff_mutation()
                    .map(|mutation| (mutation.instance, mutation.change))
            })
            .filter(|(instance, _)| initial.iter().any(|&(id, _, _)| id == *instance))
            .collect();
        assert_eq!(
            updates,
            [
                (initial[0].0, BuffChange::Cancel),
                (initial[1].0, BuffChange::Duration(1.0))
            ],
            "{mode}"
        );
    }
}

#[tokio::test]
async fn dead_hero_aral_reconnect_clears_afk_and_sets_world_actor_written() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<_> = (0..SEATS).map(|_| Uuid::new_v4()).collect();
    let address = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap()
        .address;
    let room = rooms.room(id).unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let mut clients = Vec::with_capacity(SEATS);
    for player in &players {
        let mut socket = TcpStream::connect(&address).await.unwrap();
        socket
            .write_all(&hello("localhost").unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        socket.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, ACK_FRAME);
        socket
            .write_all(
                &cipher
                    .encode(&Message::known(
                        crate::Opcode::RegisterPlayerUuid,
                        player.to_string().as_bytes(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        until(&mut socket, &cipher, crate::wire_opcode::DraftRosterAral).await;
        clients.push(socket);
    }
    room.lock().unwrap().phase_start = Instant::now() - Duration::from_secs(DRAFT_SECONDS as u64);
    for (seat, socket) in clients.iter_mut().enumerate() {
        until(
            socket,
            &cipher,
            crate::wire_opcode::DraftTransitionToLoading,
        )
        .await;
        request_scene(socket, &cipher, 1500 + seat as u32, true).await;
        ready(socket, &cipher).await;
    }
    for socket in &mut clients {
        until(socket, &cipher, crate::wire_opcode::StartMatch).await;
    }

    // Disconnect seat 0 and verify witness seat 1 observes AFK.
    clients[0].shutdown().await.unwrap();
    timeout(Duration::from_secs(2), async {
        while room.lock().unwrap().seats[0].peers[0].is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let afk = until(&mut clients[1], &cipher, crate::wire_opcode::PlayerAfk).await;
    assert_eq!(afk.actor_flags().unwrap().actor, 1500);

    // Fight in the lane. On the pad, the 0.30 s fountain pulse can
    // heal the victim before Ringo's first projectile arrives.
    {
        use halcyon_sim::{Event, LifecycleEvent, Position, TICK_HZ};
        let mut r = room.lock().unwrap();
        r.world.entities.set_position(0, Position { x: 1., y: 0. });
        r.world.entities.set_position(1, Position { x: 2., y: 0. });
        r.world.entities.set_hp(0, 0.1);
        r.world.command(2, halcyon_sim::Command::Attack(1)).unwrap();
        let killed = (0..TICK_HZ).any(|_| {
            r.tick_capturing_events()
                .contains(&Event::Lifecycle(LifecycleEvent::Death {
                    id: 1,
                    killer: 2,
                }))
        });
        assert!(
            killed,
            "no kill within one second, hp {}",
            r.world.entities.hp(0)
        );
        assert!(r.world.entities.hp(0) <= 0.);
    }

    // Reconnect while dead. One enemy is away from their public pad
    // under fog, and one previously destroyed tower is still on the board.
    let (hidden_pad, tower_wire) = {
        let mut r = room.lock().unwrap();
        let hidden_pad = r.world.aral_hero_pad(6).unwrap();
        let mut moved = hidden_pad;
        moved.x -= 5.0;
        r.world.entities.set_position(5, moved);
        assert!(!r.world.visible_index(0, 5));
        let tower = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && r.world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let wire = u32::from(messages::wire_id(r.world.entities[tower].id));
        r.world.entities.set_hp(tower, 0.0);
        (hidden_pad, wire)
    };
    let mut returned = TcpStream::connect(&address).await.unwrap();
    returned
        .write_all(&hello("localhost").unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    returned.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    returned
        .write_all(
            &cipher
                .encode(&Message::known(
                    crate::Opcode::RegisterPlayerUuid,
                    players[0].to_string().as_bytes(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    until(
        &mut returned,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    returned
        .write_all(
            &cipher
                .encode(&Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]))
                .unwrap(),
        )
        .await
        .unwrap();
    returned
        .write_all(
            &cipher
                .encode(&Message::known(
                    crate::Opcode::ConfirmSceneOwner,
                    [0, 0, 5, 220, 1, 0],
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let mut roster = Vec::new();
    let mut dead_owner = Vec::new();
    let mut dead_tower = false;
    loop {
        let msg = next(&mut returned, &cipher).await;
        if msg.is(crate::Opcode::HeroSpawn) {
            let hero = halcyon_protocol::HeroSpawnBody::read_body(&msg.body).unwrap();
            roster.push(hero.actor);
            if hero.actor == 1500 {
                assert_eq!(hero.death_state, halcyon_protocol::HeroDeathState::Dead);
                assert!(hero.respawn_seconds > 0.0);
                dead_owner.push(crate::Opcode::HeroSpawn);
            } else if hero.actor == 1505 {
                assert_eq!(
                    [hero.position[0], hero.position[2]],
                    [hidden_pad.x, hidden_pad.y]
                );
                assert_eq!(hero.visibility_mask[1], 0);
                assert_eq!(
                    hero.visibility_mask[2],
                    halcyon_protocol::EntitySpawnBody::VISIBILITY_ACTIVE_MASK
                );
            }
        } else if msg.is(crate::Opcode::EntitySpawn) {
            let (unit, padding) =
                halcyon_protocol::EntitySpawnBody::read_padded(&msg.body).unwrap();
            assert_eq!(padding, [0; 4]);
            if unit.actor == tower_wire {
                assert_eq!(unit.hp, 0.0);
                assert_eq!(unit.life_state(), halcyon_protocol::EntityLifeState::Dead);
                assert!(!dead_tower);
                dead_tower = true;
            }
        } else if let Some(
            op @ (crate::Opcode::ActorDeath
            | crate::Opcode::ActorDead
            | crate::Opcode::ActorRespawnTimer),
        ) = msg.known_opcode()
            && msg.body.starts_with(&1500u32.to_be_bytes())
        {
            dead_owner.push(op);
        }
        if msg.is(crate::Opcode::ConfirmSceneOwner) {
            break;
        }
    }
    assert!(dead_tower);
    assert_eq!(roster, [1505, 1504, 1503, 1502, 1501, 1500]);
    assert_eq!(
        dead_owner,
        [
            crate::Opcode::HeroSpawn,
            crate::Opcode::ActorDeath,
            crate::Opcode::ActorDead,
            crate::Opcode::ActorRespawnTimer
        ]
    );
    timeout(Duration::from_secs(2), async {
        while !room.lock().unwrap().seats[0].world_actor_written {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let reconnected = until(
        &mut clients[1],
        &cipher,
        crate::wire_opcode::PlayerReconnected,
    )
    .await;
    assert_eq!(reconnected.actor_flags().unwrap().actor, 1500);
    // Force the respawn between 0471 and 046D, exactly when an Android
    // client is still loading. Deltas must follow the snapshot in order.
    {
        let mut r = room.lock().unwrap();
        assert!(!r.seats[0].preamble.confirmed());
        assert!(r.seats[0].control_events_ready());
        let return_tick = r.world.entities.respawn_tick(0);
        assert!(return_tick > r.world.tick);
        for _ in r.world.tick..return_tick {
            r.tick();
        }
        assert_eq!(r.world.tick, return_tick);
        assert!(r.world.entities.hp(0) > 0.);
    }
    timeout(Duration::from_secs(4), async {
        loop {
            let msg = next(&mut returned, &cipher).await;
            assert!(!msg.is(crate::Opcode::HeroSpawn), "duplicate registration");
            if msg.is(crate::Opcode::ActorRespawn) && msg.body.starts_with(&1500u32.to_be_bytes()) {
                break;
            }
        }
    })
    .await
    .unwrap();
    ready(&mut returned, &cipher).await;
    until(&mut returned, &cipher, crate::wire_opcode::SyncWorldClock).await;
    // The hero registered at a masked pad becomes visible without a walk
    // command. The private pad substitute must never become the path origin.
    let (position, hp) = {
        let mut r = room.lock().unwrap();
        let enemy = r.scene_views[0].mirror.get(6).unwrap();
        assert!(!enemy.visible);
        assert!(enemy.last_visible_tick.is_none());
        let position = r.world.entities.position(2);
        r.world.entities.set_position(5, position);
        let injured = r.world.entities.max_hp(5) - 100.0;
        r.world.entities.set_hp(5, injured);
        r.tick();
        assert!(r.world.visible_index(0, 5));
        let revealed = r.scene_views[0].mirror.get(6).unwrap();
        assert!(revealed.visible);
        assert_eq!(revealed.last_known_hp, r.world.entities.hp(5));
        (r.world.entities.position(5), r.world.entities.hp(5))
    };
    let correction = Message::position(1505, position.x, position.y);
    let mut positioned = false;
    let mut revealed = false;
    let mut restored = false;
    // Bound the check by an explicit echo. Periodic world clocks are ten seconds apart.
    let probe = halcyon_protocol::ClockSyncBody { seconds: 7.5 }.encode();
    returned
        .write_all(&cipher.encode(&probe).unwrap())
        .await
        .unwrap();
    timeout(Duration::from_secs(4), async {
        loop {
            let msg = next(&mut returned, &cipher).await;
            assert!(
                !msg.is(crate::Opcode::StartMatch),
                "restarted preparation countdown"
            );
            assert!(
                !msg.is(crate::Opcode::ActorRespawn)
                    || !msg.body.starts_with(&1500u32.to_be_bytes())
            );
            assert!(
                !msg.is(crate::Opcode::HeroSpawn),
                "redeclared a masked hero"
            );
            if msg.opcode == correction.opcode && msg.body.starts_with(&correction.body) {
                positioned = true;
            }
            if msg.is(crate::Opcode::ModifyVisibility)
                && let Ok(row) = halcyon_protocol::VisibilityBody::read_body(&msg.body)
                && row.actor == 1505
                && row.index == 1
                && row.masks[0] != 0
            {
                assert!(positioned);
                revealed = true;
            }
            if let Some(bar) = halcyon_protocol::ResourceChange::read(&msg)
                && bar.actor == 1505
                && bar.resource() == halcyon_protocol::ActorResource::Hp
                && bar.set_mode == 1
            {
                assert!(revealed);
                assert!(!restored);
                assert_eq!(bar.value, hp);
                restored = true;
            }
            if msg.is(crate::Opcode::ClockSync) {
                assert!(msg.body.starts_with(&probe.body));
                assert!(
                    positioned && revealed && restored,
                    "reveal state: {positioned}/{revealed}/{restored}"
                );
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn delivered_lane_births_keep_the_recorded_six_message_sequence() {
    use crate::protocol_invariants_tests::{confirm_solo_roster, run_match};
    use halcyon_protocol::{BuffDefinition, EntitySpawnBody, EntityStatMask};
    let controllers = |messages: &[Message]| {
        messages
            .iter()
            .filter(|message| {
                matches!(message.fields(), Ok(Fields::BuffApplication(buff))
                    if buff.prefix.definition == BuffDefinition::AralMinionStats.as_raw())
            })
            .count()
    };
    let ticks = 45 * halcyon_sim::TICK_HZ;
    let mut aral = Vec::new();
    crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Baptiste, |room, rx| {
        assert!(room.world.is_aral_lane());
        aral = run_match(room, rx, ticks);
    });
    let births: Vec<_> = aral
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.is(crate::Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&message.body).is_ok_and(|spawn| {
                    (287..=289).contains(&spawn.template)
                        && spawn.stat_mask() == EntityStatMask::Pristine
                })
        })
        .map(|(index, _)| index)
        .collect();
    let templates: std::collections::BTreeSet<_> = births
        .iter()
        .map(|&index| {
            EntitySpawnBody::read_body(&aral[index].body)
                .unwrap()
                .template
        })
        .collect();
    assert!(templates.into_iter().eq(287..=289), "one full wave");
    for &index in &births {
        super::spawn::tests::assert_minion_birth(&aral[index..index + 6], 2);
    }
    assert_eq!(controllers(&aral), births.len());

    for mode in ["5v5_bots_solo", "blitz_bots_solo"] {
        let (_rooms, _id, shared, mut rx, _) = confirm_solo_roster(mode, None, None, None);
        let messages = run_match(&mut shared.lock().unwrap(), &mut rx, ticks);
        assert!(messages.iter().any(|m| m.is(crate::Opcode::EntitySpawn)));
        assert_eq!(controllers(&messages), 0, "{mode}");
    }
}
