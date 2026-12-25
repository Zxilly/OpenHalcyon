use super::*;
use crate::host::manager::Rooms;
use crate::replication::{compact, structure_effects};
use crate::transport::Delivery;
use halcyon_sim::LifecycleEvent;
use halcyon_types::{MatchHost, Reservation};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use halcyon_protocol::{ACK_FRAME, Fields, MatchCipher, hello};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn login(address: &str, player: Uuid, cipher: &MatchCipher) -> TcpStream {
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket
        .write_all(&hello("127.0.0.1").unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    socket.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    let identity = Message::known(
        crate::Opcode::RegisterPlayerUuid,
        player.to_string().as_bytes(),
    );
    socket
        .write_all(&cipher.encode(&identity).unwrap())
        .await
        .unwrap();
    socket
}
async fn read_until(socket: &mut TcpStream, cipher: &MatchCipher, end: u16) -> Batch {
    timeout(Duration::from_secs(3), async {
        let mut messages = Vec::new();
        loop {
            let body = crate::transport::frame(socket).await.unwrap();
            let message = cipher.decode_owned(body).unwrap();
            let done = message.opcode == end;
            messages.push(message);
            if done {
                return messages;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn quiet_control_disconnect_gets_the_whole_room_rejoin_window() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let room_id = Uuid::new_v4();
    let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
    let seat = 2;
    let address = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: room_id,
            players: players.clone(),
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap()
        .address;
    let cipher = MatchCipher::new(&room_id.to_string());
    let mut socket = login(&address, players[seat], &cipher).await;
    read_until(&mut socket, &cipher, crate::wire_opcode::DraftRosterAral).await;
    let shared = rooms.room(room_id).unwrap();
    let previous = {
        let mut room = shared.lock().unwrap();
        // An authenticated, receive-only control connection may be quiet for
        // up to 600 seconds. Advance its last input without a wall-clock sleep.
        room.last_active = Instant::now() - Duration::from_secs(301);
        room.tick();
        assert!(!*room.stop.borrow());
        room.seats[seat].peers[0].as_ref().unwrap().generation
    };
    async fn disconnect(mut socket: TcpStream, shared: &crate::Shared, seat: usize) {
        socket.shutdown().await.unwrap();
        timeout(Duration::from_secs(2), socket.read_to_end(&mut Vec::new()))
            .await
            .unwrap()
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while shared.lock().unwrap().seats[seat].peers[0].is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    disconnect(socket, &shared, seat).await;
    {
        let mut room = shared.lock().unwrap();
        room.tick();
        assert!(
            !*room.stop.borrow(),
            "room expired immediately after a quiet player disconnected"
        );
    }
    let mut fresh = login(&address, players[seat], &cipher).await;
    read_until(&mut fresh, &cipher, crate::wire_opcode::DraftRosterAral).await;
    {
        let mut room = shared.lock().unwrap();
        let generation = room.seats[seat].peers[0].as_ref().unwrap().generation;
        assert!(generation > previous);
        room.detach(seat, 0, previous);
        assert_eq!(
            room.seats[seat].peers[0].as_ref().unwrap().generation,
            generation
        );
    }
    disconnect(fresh, &shared, seat).await;
    let mut room = shared.lock().unwrap();
    room.last_active = Instant::now() - Duration::from_secs(301);
    room.detach(seat, 0, previous);
    room.tick();
    assert!(*room.stop.borrow(), "an empty room still expires");
}
#[tokio::test]
async fn aral_draft_registers_new_seats_once_to_connected_players() {
    async fn registrations(socket: &mut TcpStream, cipher: &MatchCipher) -> Batch {
        let barrier = Message::known(crate::Opcode::ClockSync, [0; 6]);
        socket
            .write_all(&cipher.encode(&barrier).unwrap())
            .await
            .unwrap();
        read_until(socket, cipher, 0)
            .await
            .into_iter()
            .filter(|m| m.is(crate::Opcode::RegisterPlayerUuid))
            .collect()
    }
    fn assert_notice(messages: Batch, expected: Uuid) {
        assert_eq!(messages.len(), 1);
        let notice = &messages[0];
        assert_eq!(
            notice.fields().unwrap(),
            Fields::PlayerUuid(&expected.to_string())
        );
        assert_eq!(notice.body.len(), 70);
        assert_eq!(notice.body[36..], [0; 34]);
    }

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let room_id = Uuid::new_v4();
    let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
    let address = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: room_id,
            players: players.clone(),
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap()
        .address;
    let cipher = MatchCipher::new(&room_id.to_string());
    let mut a = login(&address, players[0], &cipher).await;
    read_until(&mut a, &cipher, crate::wire_opcode::DraftRosterAral).await;
    let mut b = login(&address, players[1], &cipher).await;
    assert!(
        read_until(&mut b, &cipher, crate::wire_opcode::DraftRosterAral)
            .await
            .iter()
            .all(|m| !m.is(crate::Opcode::RegisterPlayerUuid))
    );
    assert_notice(registrations(&mut a, &cipher).await, players[1]);
    assert!(registrations(&mut b, &cipher).await.is_empty());

    for denied in [players[1], Uuid::new_v4()] {
        let mut socket = login(&address, denied, &cipher).await;
        assert_eq!(
            timeout(Duration::from_secs(3), socket.read(&mut [0; 1]))
                .await
                .unwrap()
                .unwrap(),
            0,
        );
    }
    assert!(registrations(&mut a, &cipher).await.is_empty());

    assert!(rooms.observe(room_id, Uuid::new_v4()).is_err());
    b.shutdown().await.unwrap();
    timeout(Duration::from_secs(3), b.read_to_end(&mut Vec::new()))
        .await
        .unwrap()
        .unwrap();
    let mut b = login(&address, players[1], &cipher).await;
    read_until(&mut b, &cipher, crate::wire_opcode::DraftRosterAral).await;
    assert!(registrations(&mut a, &cipher).await.is_empty());

    let mut c = login(&address, players[2], &cipher).await;
    read_until(&mut c, &cipher, crate::wire_opcode::DraftRosterAral).await;
    assert_notice(registrations(&mut a, &cipher).await, players[2]);
    assert_notice(registrations(&mut b, &cipher).await, players[2]);
    assert!(registrations(&mut c, &cipher).await.is_empty());
}

#[tokio::test]
async fn solo_promotes_only_the_requesting_socket_and_reconnects_with_fog() {
    use halcyon_protocol::{ACK_FRAME, Fields, MatchCipher, hello};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    async fn send(socket: &mut TcpStream, cipher: &MatchCipher, m: Message) {
        socket.write_all(&cipher.encode(&m).unwrap()).await.unwrap();
    }
    async fn next(socket: &mut TcpStream, cipher: &MatchCipher) -> Message {
        let b = tokio::time::timeout(Duration::from_secs(2), crate::transport::frame(socket))
            .await
            .unwrap()
            .unwrap();
        cipher.decode_owned(b).unwrap()
    }
    async fn login(address: &str, player: Uuid, cipher: &MatchCipher) -> TcpStream {
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket
            .write_all(&hello("127.0.0.1").unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        socket.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, ACK_FRAME);
        send(
            &mut socket,
            cipher,
            Message::known(
                crate::Opcode::RegisterPlayerUuid,
                player.to_string().as_bytes(),
            ),
        )
        .await;
        socket
    }
    async fn until(socket: &mut TcpStream, cipher: &MatchCipher, op: u16) -> Message {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let m = next(socket, cipher).await;
                if m.opcode == op {
                    return m;
                }
            }
        })
        .await
        .unwrap()
    }
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("replay");
    rooms.set_replay_directory(&root).unwrap();
    let player = Uuid::new_v4();
    let id = Uuid::new_v4();
    let cipher = MatchCipher::new(&id.to_string());
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut socket = login(&hosted.address, player, &cipher).await;
    until(&mut socket, &cipher, crate::wire_opcode::DraftRosterFull).await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::DraftLockHero, [0; 6]),
    )
    .await;
    until(&mut socket, &cipher, crate::wire_opcode::DraftLockHero).await;
    shared.lock().unwrap().phase_start = Instant::now() - Duration::from_secs(8);
    until(
        &mut socket,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    for reconnect in [false, true] {
        send(
            &mut socket,
            &cipher,
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        )
        .await;
        // A different player's request and an early confirmation cannot enter the world.
        send(
            &mut socket,
            &cipher,
            Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 221, 1, 0]),
        )
        .await;
        send(
            &mut socket,
            &cipher,
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        )
        .await;
        send(
            &mut socket,
            &cipher,
            Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
        )
        .await;
        let mode = next(&mut socket, &cipher).await;
        assert_eq!(
            (mode.opcode, mode.body[68]),
            (crate::wire_opcode::SceneSettings, 1)
        );
        assert_eq!(
            next(&mut socket, &cipher).await.opcode,
            crate::wire_opcode::SceneLoadedDismiss
        );
        for _ in 0..10 {
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::PlayerInfo
            );
        }
        let clock = next(&mut socket, &cipher).await;
        assert!(clock.is(crate::Opcode::SyncWorldClock));
        let seconds = halcyon_protocol::WorldClockBody::read_exact_or_padded(&clock.body)
            .unwrap()
            .seconds;
        let mut speeds = std::collections::BTreeSet::new();
        let mut hero_ids = Vec::new();
        let mut tuned = std::collections::BTreeSet::new();
        let mut fountain = std::collections::BTreeMap::<u16, Vec<_>>::new();
        let mut restored = Vec::new();
        let mut restored_shops = Vec::new();
        let mut variables = Vec::new();
        let mut full_structures = Vec::new();
        let mut compact_structures = Vec::new();
        let mut compact_slots = Vec::new();
        let mut map_effects = std::collections::BTreeSet::new();
        loop {
            let m = next(&mut socket, &cipher).await;
            if m.is(crate::Opcode::ApplyBuffCompact) {
                let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                    panic!("expected native reconnect buff");
                };
                if effect.prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartSpeedBoost.as_raw()
                {
                    assert!(effect.prefix.duration() > 0.0 && effect.prefix.duration() <= 20.0);
                    assert_eq!(effect.prefix.target, effect.prefix.source);
                } else if effect.prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMidMatchSpeedBoost.as_raw()
                {
                    assert!(reconnect && seconds > 0.);
                    assert!(effect.prefix.duration() > 0. && effect.prefix.duration() <= 5.);
                    assert_eq!(effect.prefix.target, effect.prefix.source);
                    let actor = u16::try_from(effect.prefix.target).unwrap();
                    assert!(hero_ids.contains(&actor) && speeds.insert(actor));
                } else if effect.prefix.definition
                    == halcyon_protocol::BuffDefinition::ShopCanShopIcon.as_raw()
                {
                    assert!(reconnect);
                    assert_eq!(
                        effect.prefix.duration_bits,
                        halcyon_protocol::BuffApplication::INFINITE_DURATION_BITS
                    );
                    let actor = u16::try_from(effect.prefix.target).unwrap();
                    assert!(hero_ids.contains(&actor));
                } else if matches!(effect.prefix.definition, 186 | 202) {
                    assert!(crate::replication::rise_map::recordable(effect));
                    assert!(map_effects.insert((effect.prefix.definition, effect.prefix.target)));
                } else {
                    assert_eq!(
                        effect.prefix.definition,
                        halcyon_protocol::BuffDefinition::TurretDamageReduction5v5.as_raw()
                    );
                    assert!(structure_effects::recordable(&m));
                }
            }
            if m.is(crate::Opcode::RequestSceneSnapshot) {
                break;
            }
            if m.is(crate::Opcode::EntitySpawn) {
                let (body, _) = halcyon_protocol::EntitySpawnBody::read_padded(&m.body).unwrap();
                compact_structures.push(body.template);
                compact_slots.push(body.slot);
                if reconnect && matches!(body.template, 339..=341) {
                    let actor = body.actor;
                    let expected = match actor {
                        2008 => (8, 3000f32),
                        2009 => (9, 3000.),
                        2010 => (10, 3000.),
                        2046 => (24, 4000.),
                        2051 => (25, 5000.),
                        2060 => (26, 3800.),
                        2065 => (27, 5000.),
                        2074 => (28, 4000.),
                        2079 => (29, 5000.),
                        _ => panic!("unexpected friendly tower {actor}"),
                    };
                    assert_eq!(body.slot, expected.0);
                    assert_eq!(body.hp, expected.1);
                }
            }
            if m.is(crate::Opcode::ApplyBuffExtended) {
                let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                    panic!("expected native opening buff");
                };
                if effect.prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
                {
                    assert!(spawn_stage::recordable_shopping_delay(effect));
                    continue;
                }
                if hero_passives::persists_through_death(effect.prefix) {
                    let actor = u16::try_from(effect.prefix.target).unwrap();
                    assert!(hero_ids.contains(&actor));
                    if effect.prefix.definition == 1061 {
                        assert!(tuned.insert(actor));
                        let extras = effect.extras.unwrap();
                        assert_eq!((extras.stacks, extras.words), (1, [0; 4]));
                    }
                    continue;
                }
                if matches!(effect.prefix.definition, 251 | 174 | 173 | 253) {
                    let actor = u16::try_from(effect.prefix.target).unwrap();
                    assert!(hero_ids.contains(&actor));
                    assert_eq!(effect.prefix.source, effect.prefix.target);
                    let extras = effect.extras.unwrap();
                    fountain.entry(actor).or_default().push((
                        effect.prefix.definition,
                        effect.prefix.duration_bits,
                        extras.stacks,
                        extras.words[2],
                    ));
                    continue;
                }
                if matches!(effect.prefix.target, 6530 | 6531) {
                    assert_eq!(effect.prefix.target, effect.prefix.source);
                    assert_eq!(effect.extras.unwrap().stacks, 1);
                    restored_shops.push((effect.prefix.target, effect.prefix.definition));
                    continue;
                }
                assert!(structure_effects::recordable(&m), "{effect:?}");
                restored.push((
                    effect.prefix.target,
                    effect.prefix.definition,
                    effect.extras.unwrap().stacks,
                ));
            }
            if m.is(crate::Opcode::ModifyGameModeVar) {
                variables.push(m.clone());
            }
            if m.is(crate::Opcode::HeroSpawn) {
                let template = u16::from_be_bytes(m.body[2..4].try_into().unwrap());
                if matches!(template, 295 | 296 | 339..=341) {
                    full_structures.push(template);
                }
                let id = u16::from_be_bytes(m.body[10..12].try_into().unwrap());
                if (1500..1510).contains(&id) {
                    if !reconnect && id == 1500 {
                        assert_eq!(m.body[18..22], (-90.0_f32).to_be_bytes());
                        assert_eq!(m.body[22..26], 0x3d75_be29_u32.to_be_bytes());
                        assert_eq!(f32::from_be_bytes(m.body[26..30].try_into().unwrap()), 0.);
                        assert_eq!(m.body[745], 14);
                    }
                    hero_ids.push(id);
                }
            }
        }
        assert_eq!(tuned, hero_ids.iter().copied().collect());
        if reconnect {
            let prep = spawn_stage::FIVE_LANE_PREP_TICKS as f32 / halcyon_sim::TICK_HZ as f32;
            if seconds > 0. && seconds <= prep {
                assert_eq!(speeds, tuned);
            }
            assert!(fountain.is_empty());
            assert!(variables.is_empty());
            // Only the friendly half of the checkpoint's structure sequence
            // survives this seat's fog filter.
            assert_eq!(
                compact_slots,
                [
                    51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 39, 38, 37, 36, 0, 1, 2, 6, 8,
                    24, 25, 9, 26, 27, 10, 28, 29,
                ]
            );
            assert_eq!(
                restored_shops,
                [(6531, 177), (6531, 27), (6530, 177), (6530, 27)]
            );
            assert_eq!(
                map_effects,
                (1500..1510)
                    .map(|hero| (186, hero))
                    .chain((2008..2011).map(|tower| (202, tower)))
                    .collect()
            );
            assert_eq!(restored.len(), 49);
            assert_eq!(
                restored
                    .iter()
                    .copied()
                    .filter(|row| row.2 == 3)
                    .collect::<Vec<_>>(),
                [(2006, 205, 3), (2006, 180, 3)]
            );
            assert!(!restored.iter().any(|row| row.0 == 2007));
            assert_eq!(hero_ids.len(), 10);
            assert!(hero_ids.contains(&1500));
            assert!(full_structures.is_empty());
            compact_structures.sort_unstable();
            assert_eq!(
                compact_structures,
                [
                    295, 297, 297, 297, 329, 329, 339, 339, 339, 340, 340, 340, 341, 341, 341, 349,
                    349, 349, 349, 349, 349, 349, 349, 350, 350, 350, 350, 351, 352,
                ]
            );
        } else {
            assert_eq!(fountain.len(), 10);
            for row in fountain.values() {
                assert_eq!(
                    row.as_slice(),
                    [
                        (251, 0x3c66, 7, 0),
                        (174, 0x3c66, 1, 451),
                        (173, 0xbc00, 1, 0),
                        (253, 0x44cc, 1, 0),
                    ]
                );
            }
            assert_eq!(
                variables,
                mode_variables::Opening::Solo.messages().collect::<Vec<_>>()
            );
            assert_eq!(hero_ids.len(), 10);
            assert!(full_structures.is_empty());
            assert!(compact_structures.is_empty());
            assert_eq!(shared.lock().unwrap().world.tick, 0);
            let (tx, _) = mpsc::channel(8);
            assert!(
                shared
                    .lock()
                    .unwrap()
                    .attach(player, tx, watch::channel(false).0)
                    .is_none()
            );
        }
        assert_eq!(
            next(&mut socket, &cipher).await.opcode,
            crate::wire_opcode::ConfirmSceneOwner
        );
        let table = next(&mut socket, &cipher).await;
        assert_eq!(table.opcode, crate::wire_opcode::SceneReadinessRows);
        let Fields::ControlTable { entries, .. } = table.fields().unwrap() else {
            panic!()
        };
        assert_eq!(
            (entries[0].reference, entries[0].gate, entries[0].flag),
            (1500, 1, 0)
        );
        assert!(entries[1..10].iter().all(|r| r.gate == 1 && r.flag == 1));
        if !reconnect {
            let clock = Message::known(crate::Opcode::ClockSync, [0, 0, 0, 0, 0, 0]);
            send(&mut socket, &cipher, clock.clone()).await;
            assert_eq!(next(&mut socket, &cipher).await, clock);
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::SyncWorldClock
            );
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::StartMatch
            );
            let expected: Vec<_> = {
                let room = shared.lock().unwrap();
                room.world
                    .entities
                    .iter_views()
                    .filter(|e| e.team == 0 && compact::structure_slot(e).is_some())
                    .map(|e| {
                        (
                            compact::structure_slot(&e).unwrap(),
                            u32::from(e.type_id),
                            u32::from(messages::wire_id(e.id)),
                            e.hp(),
                            e.max_hp(),
                        )
                    })
                    .collect()
            };
            assert_eq!(expected.len(), 13);
            let declared: std::collections::BTreeSet<_> = expected.iter().map(|e| e.2).collect();
            for (slot, template, actor, hp, max_hp) in expected {
                let m = next(&mut socket, &cipher).await;
                assert_eq!(m.opcode, crate::wire_opcode::EntitySpawn);
                assert_eq!(m.body.len(), 126);
                assert_eq!(m.body[121], 1);
                assert_eq!(m.body[116], slot);
                assert_eq!(
                    u32::from_be_bytes(m.body[0..4].try_into().unwrap()),
                    template
                );
                assert_eq!(u32::from_be_bytes(m.body[8..12].try_into().unwrap()), actor);
                assert_eq!(f32::from_be_bytes(m.body[36..40].try_into().unwrap()), hp);
                assert_eq!(
                    f32::from_be_bytes(m.body[40..44].try_into().unwrap()),
                    max_hp
                );
            }
            let mut applications = std::collections::BTreeMap::new();
            for _ in 0..47 {
                let m = next(&mut socket, &cipher).await;
                assert!(structure_effects::recordable(&m));
                let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                    panic!("expected a native opening effect");
                };
                let target = effect.prefix.target;
                assert!(declared.contains(&target));
                assert!(
                    applications
                        .insert(effect.prefix.instance, target)
                        .is_none()
                );
            }
            assert_eq!(
                applications
                    .into_values()
                    .collect::<std::collections::BTreeSet<_>>(),
                declared
            );
            for (i, instance) in (2176..2182).enumerate() {
                let message = next(&mut socket, &cipher).await;
                assert!(structure_effects::recordable(&message));
                let Fields::BuffApplication(effect) = message.fields().unwrap() else {
                    panic!("expected crystal startup");
                };
                assert_eq!(effect.prefix.target, 2006);
                assert_eq!(effect.prefix.instance, instance);
                assert_eq!(effect.prefix.definition, [205, 180][i % 2]);
            }
            for (actor, instance) in (1500..1510).rev().zip(6532..6542) {
                let m = next(&mut socket, &cipher).await;
                let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                    panic!("expected river checker");
                };
                assert!(crate::replication::rise_map::recordable(effect));
                assert_eq!(
                    (
                        effect.prefix.target,
                        effect.prefix.definition,
                        effect.prefix.instance
                    ),
                    (actor, 186, instance)
                );
            }
            let mut reduction_targets = std::collections::BTreeSet::new();
            for _ in 0..9 {
                let m = next(&mut socket, &cipher).await;
                assert!(structure_effects::recordable(&m));
                let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                    panic!("expected turret damage reduction");
                };
                assert_eq!(
                    effect.prefix.definition,
                    halcyon_protocol::BuffDefinition::TurretDamageReduction5v5.as_raw()
                );
                assert!(declared.contains(&effect.prefix.target));
                assert!(reduction_targets.insert(effect.prefix.target));
                if (2008..2011).contains(&effect.prefix.target) {
                    let m = next(&mut socket, &cipher).await;
                    let Fields::BuffApplication(power) = m.fields().unwrap() else {
                        panic!("expected outer tower power clock");
                    };
                    assert!(crate::replication::rise_map::recordable(power));
                    assert_eq!(
                        (
                            power.prefix.target,
                            power.prefix.definition,
                            power.prefix.duration()
                        ),
                        (effect.prefix.target, 202, 480.)
                    );
                }
            }
            // c65272bb at 5.116 s. Map the captured recipients to their
            // corresponding local team slots, preserving the grant order.
            for (actor, slot, team, first) in [(6530, 36, 1, 6592), (6531, 37, 2, 6599)] {
                let shop = next(&mut socket, &cipher).await;
                assert!(shop.is(crate::Opcode::EntitySpawn));
                let (body, _) = halcyon_protocol::EntitySpawnBody::read_padded(&shop.body).unwrap();
                assert_eq!(
                    (body.template, body.actor, body.slot, body.team_index),
                    (329, actor, slot, team)
                );
                assert_eq!(
                    (body.flag117, body.hp, body.max_hp, body.radius),
                    (1, 0., 0., 0.)
                );
                assert_eq!(
                    body.forward.map(f32::to_bits),
                    [0, 0xbc8e_f859, 0x3f7f_f604]
                );
                let mut visibility = [0; 8];
                visibility[usize::from(team)] = 1;
                assert_eq!(body.visibility_mask, visibility);
                let recipients: Vec<_> = {
                    let room = shared.lock().unwrap();
                    (0..room.picks.len())
                        .rev()
                        .map(|i| &room.world.entities[i])
                        .filter(|e| e.team + 1 == team)
                        .map(|e| u32::from(messages::wire_id(e.id)))
                        .collect()
                };
                assert_eq!(recipients.len(), 5);
                for (offset, def) in [177, 174, 174, 174, 174, 174, 27].into_iter().enumerate() {
                    let buff = next(&mut socket, &cipher).await;
                    let Fields::BuffApplication(effect) = buff.fields().unwrap() else {
                        panic!("expected shopkeeper buff");
                    };
                    let p = effect.prefix;
                    assert_eq!((p.source, p.definition), (actor, def));
                    if def == 174 {
                        assert!(buff.is(crate::Opcode::ApplyBuffExtended));
                        assert_eq!(
                            (p.target, p.instance, p.duration_bits),
                            (recipients[offset - 1], first + 1 + offset as u32, 0x3e00)
                        );
                        assert_eq!(effect.extras.unwrap().words, [0, 0, 451, 0]);
                    } else {
                        assert!(buff.is(crate::Opcode::ApplyBuffCompact));
                        assert_eq!(
                            (p.target, p.instance),
                            (actor, first + u32::from(def == 27))
                        );
                    }
                }
            }
        }
        send(
            &mut socket,
            &cipher,
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        )
        .await;
        until(&mut socket, &cipher, crate::wire_opcode::SceneLoadedDismiss).await;
        assert_eq!(
            next(&mut socket, &cipher).await.opcode,
            crate::wire_opcode::SceneReadyConfirm
        );
        assert_eq!(
            next(&mut socket, &cipher).await.opcode,
            crate::wire_opcode::SceneLoadedDismiss
        );
        if reconnect {
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::SyncWorldClock
            );
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::StartMatch
            );
        } else {
            send(
                &mut socket,
                &cipher,
                Message::known(crate::Opcode::ClockSync, 1.25f32.to_be_bytes()),
            )
            .await;
            loop {
                let m = next(&mut socket, &cipher).await;
                assert_ne!(m.opcode, crate::wire_opcode::StartMatch);
                assert_ne!(m.opcode, crate::wire_opcode::EntitySpawn);
                if m.is(crate::Opcode::HeroSpawn) {
                    let template = u16::from_be_bytes(m.body[2..4].try_into().unwrap());
                    assert!(!matches!(template, 295 | 296 | 339..=341));
                }
                if m.is(crate::Opcode::ClockSync) {
                    break;
                }
            }
        }
        assert_eq!(shared.lock().unwrap().phase, crate::RoomPhase::Running);
        if !reconnect {
            drop(socket);
            tokio::time::timeout(Duration::from_secs(2), async {
                while shared.lock().unwrap().seats[0].peers[0].is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            {
                let mut room = shared.lock().unwrap();
                let index = room.world.entities.gameplay_index(2060 - 1499).unwrap();
                room.world.entities.set_hp(index, 3800.);
            }
            socket = login(&hosted.address, player, &cipher).await;
            for _ in 0..10 {
                assert_eq!(
                    next(&mut socket, &cipher).await.opcode,
                    crate::wire_opcode::PlayerInfo
                );
            }
            let settings = next(&mut socket, &cipher).await;
            assert_eq!(&settings.body[32..56], b"*GameMode_5v5_SoloBots*\0");
            assert_eq!(settings.opcode, crate::wire_opcode::MatchSettings);
            assert_eq!(&settings.body[..8], &[0, 0, 5, 220, 0, 0, 0, 0]);
            assert_eq!(
                next(&mut socket, &cipher).await.opcode,
                crate::wire_opcode::DraftTransitionToLoading
            );
        }
    }
    // Bring the previously hidden away crystal into live vision and run two
    // replication passes before the clock barrier on the same TCP stream.
    {
        let mut room = shared.lock().unwrap();
        let away = room
            .world
            .entities
            .iter_views()
            .find(|e| e.id == 2007 - 1499)
            .unwrap()
            .position();
        room.world.entities.set_position(0, away);
        room.replicate(&[]);
        room.replicate(&[]);
    }
    send(&mut socket, &cipher, Message::clock(88.0)).await;
    let mut declared = false;
    let mut crystal = Vec::new();
    for m in read_until(&mut socket, &cipher, crate::wire_opcode::ClockSync).await {
        if m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == 2007_u32.to_be_bytes() {
            declared = true;
        }
        if let Ok(Fields::BuffApplication(effect)) = m.fields()
            && effect.prefix.target == 2007
        {
            assert!(declared);
            assert!(m.is(crate::Opcode::ApplyBuffExtended));
            crystal.push((
                effect.prefix.instance,
                effect.prefix.definition,
                effect.extras.unwrap().stacks,
            ));
        }
    }
    assert_eq!(
        crystal,
        [
            (2040, 178, 1),
            (2041, 179, 1),
            (2170, 205, 3),
            (2171, 180, 3)
        ]
    );
    drop(socket);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let mut complete = 0;
            if let Ok(dirs) = std::fs::read_dir(root.join(id.to_string())) {
                for dir in dirs.flatten() {
                    let path = dir.path().join("00000000.vgr.partial");
                    let Ok(bytes) = std::fs::read(path) else {
                        continue;
                    };
                    let identity = player.to_string();
                    assert!(!bytes.windows(36).any(|w| w == identity.as_bytes()));
                    let mut reader = halcyon_protocol::ReplayReader::new(bytes.as_slice());
                    let mut ops = Vec::new();
                    while let Ok(Some(record)) = reader.next_record() {
                        ops.push(record.message.opcode);
                    }
                    if ops.contains(&crate::wire_opcode::StartMatch) {
                        let settings = ops
                            .iter()
                            .position(|&opcode| opcode == crate::wire_opcode::MatchSettings)
                            .expect("every recorded opening contains match settings");
                        assert!(
                            ops[..settings]
                                .iter()
                                .all(|&opcode| opcode == crate::wire_opcode::PlayerInfo)
                        );
                        assert_eq!(
                            ops.get(settings + 1),
                            Some(&crate::wire_opcode::SceneSettings)
                        );
                        assert!(
                            ops.contains(&crate::wire_opcode::SceneReadinessRows)
                                && !ops.contains(&crate::wire_opcode::DraftRosterFull)
                        );
                        complete += 1;
                    }
                }
            }
            if complete == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn first_valid_solo_move_only_starts_after_the_scene_write_and_changes_position() {
    for op in [
        crate::wire_opcode::RequestMoveJoystick,
        crate::wire_opcode::RequestMovePoint,
        crate::wire_opcode::Unseen03F6,
    ] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let player = Uuid::new_v4();
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: vec![0],
                mode: "solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        room.attach(player, tx, watch::channel(false).0).unwrap();
        let locked = room
            .receive(0, 0, Message::known(crate::Opcode::DraftLockHero, [0; 6]))
            .unwrap();
        assert_eq!(
            locked.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::DraftRosterFull,
                crate::wire_opcode::DraftLockHero
            ]
        );
        room.phase_start = Instant::now() - Duration::from_secs(8);
        room.tick();
        rx.try_recv().unwrap();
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
        let target = |x: f32| {
            let mut body = [0u8; 14];
            body[..4].copy_from_slice(&x.to_be_bytes());
            Message::new(op, body)
        };
        assert!(room.receive(0, 0, target(6.)).unwrap().is_empty());
        assert_eq!(room.phase, crate::RoomPhase::Loading);
        room.seats[0].scene_written = true;
        if op == crate::wire_opcode::RequestMovePoint {
            assert!(room.receive(0, 0, target(6.)).unwrap().is_empty());
            assert_eq!(room.phase, crate::RoomPhase::Loading);
        }
        room.seats[0].world_actor_written = true;
        if op == crate::wire_opcode::RequestMovePoint {
            let mut invalid = target(6.);
            invalid.body[13] = 1;
            assert!(room.receive(0, 0, invalid).unwrap().is_empty());
            assert_eq!(room.phase, crate::RoomPhase::Loading);
        }
        assert!(room.receive(0, 0, target(f32::NAN)).unwrap().is_empty());
        assert!(room.receive(0, 0, target(10000.)).unwrap().is_empty());
        assert_eq!(room.phase, crate::RoomPhase::Loading);
        let before = room.world.entities.position(0);
        let out = room.receive(0, 0, target(6.)).unwrap();
        assert_eq!(
            out.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::SyncWorldClock,
                crate::wire_opcode::StartMatch,
                crate::wire_opcode::MoveTo
            ]
        );
        assert_eq!(out[2].body, [14, 0x40, 0xc0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(room.phase, crate::RoomPhase::Running);
        room.tick();
        assert_ne!(room.world.entities.position(0), before);
        let repeated = room.receive(0, 0, target(6.)).unwrap();
        if op == crate::wire_opcode::RequestMoveJoystick {
            assert!(repeated.is_empty());
        } else {
            assert_eq!(repeated, out[2..]);
        }
    }
}
#[tokio::test]
async fn solo_build_request_after_scene_write_can_confirm_and_rehydrate() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, _rx) = mpsc::channel(16);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    room.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, [0; 6]))
        .unwrap();
    room.phase_start = Instant::now() - Duration::from_secs(8);
    room.tick();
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
    let request = || {
        Message::known(
            crate::Opcode::RequestRecommendedBuildPath,
            [2, 0, 0, 0, 0, 0],
        )
    };
    assert!(room.receive(0, 0, request()).unwrap().is_empty());
    room.seats[0].scene_written = true;
    for body in [vec![3], vec![0xff], vec![1, 1, 0, 0, 0, 0], vec![2, 0]] {
        assert!(
            room.receive(
                0,
                0,
                Message::known(crate::Opcode::RequestRecommendedBuildPath, body)
            )
            .unwrap()
            .is_empty()
        );
    }
    assert_eq!(room.phase, crate::RoomPhase::Loading);
    let out = room.receive(0, 0, request()).unwrap();
    assert_eq!(
        out.iter().map(|m| m.opcode).collect::<Vec<_>>(),
        [
            crate::wire_opcode::RequestRecommendedBuildPath,
            crate::wire_opcode::SetRecommendedBuildPath,
            crate::wire_opcode::SyncWorldClock,
            crate::wire_opcode::StartMatch
        ]
    );
    assert_eq!(out[1].body, [0, 0, 5, 220, 2]);
    assert_eq!(room.phase, crate::RoomPhase::Running);
    assert_eq!(room.receive(0, 0, request()).unwrap().len(), 2);
    let hydrated = solo_opening(&mut room, 0).unwrap();
    assert_eq!(
        hydrated
            .iter()
            .filter(|m| m.is(crate::Opcode::SetRecommendedBuildPath))
            .count(),
        1
    );
    assert_eq!(hydrated.last().unwrap(), &out[1]);
}

#[tokio::test]
async fn solo_loads_selected_roster_once_and_allows_separate_data_until_scene_request() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let (_, ch, _, _) = r.attach(player, tx, watch::channel(false).0).unwrap();
    assert_eq!(ch, 0);
    r.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, [0; 6]))
        .unwrap();
    assert_eq!(r.phase, crate::RoomPhase::Loading);
    r.tick();
    assert!(rx.try_recv().is_err());
    r.phase_start = Instant::now() - Duration::from_secs(8);
    r.tick();
    let Delivery::Private(batch) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(batch.len(), 11);
    assert_eq!(
        batch.last().unwrap().opcode,
        crate::wire_opcode::DraftTransitionToLoading
    );
    for (i, m) in batch[..10].iter().enumerate() {
        assert_eq!(m.opcode, crate::wire_opcode::PlayerInfo);
        assert_eq!(m.body.len(), 222);
        assert_eq!(
            u32::from_be_bytes(m.body[160..164].try_into().unwrap()),
            1500 + i as u32
        );
    }
    r.last_roster = Instant::now() - Duration::from_secs(2);
    r.tick();
    assert!(rx.try_recv().is_err());
    let (tx, _) = mpsc::channel(16);
    assert_eq!(r.attach(player, tx, watch::channel(false).0).unwrap().1, 1);
    assert_eq!(r.phase, crate::RoomPhase::Running);
    assert!(!r.seats[0].control_world);
}

#[tokio::test]
async fn dead_hero_solo_reconnect_sets_world_actor_written_and_respawns() {
    use halcyon_protocol::{ACK_FRAME, MatchCipher, hello};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn send(socket: &mut TcpStream, cipher: &MatchCipher, m: Message) {
        socket.write_all(&cipher.encode(&m).unwrap()).await.unwrap();
    }
    async fn login_sock(address: &str, player: Uuid, cipher: &MatchCipher) -> TcpStream {
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket
            .write_all(&hello("127.0.0.1").unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        socket.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, ACK_FRAME);
        send(
            &mut socket,
            cipher,
            Message::known(
                crate::Opcode::RegisterPlayerUuid,
                player.to_string().as_bytes(),
            ),
        )
        .await;
        socket
    }

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let player = Uuid::new_v4();
    let id = Uuid::new_v4();
    let cipher = MatchCipher::new(&id.to_string());
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut socket = login_sock(&hosted.address, player, &cipher).await;
    read_until(&mut socket, &cipher, crate::wire_opcode::DraftRosterFull).await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::DraftLockHero, [0; 6]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::DraftLockHero).await;
    shared.lock().unwrap().phase_start = Instant::now() - Duration::from_secs(8);
    read_until(
        &mut socket,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::SceneReadinessRows).await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::StartMatch).await;

    drop(socket);
    timeout(Duration::from_secs(2), async {
        while shared.lock().unwrap().seats[0].peers[0].is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    {
        let mut room = shared.lock().unwrap();
        let tower_pos = room
            .world
            .entities
            .iter_views()
            .find(|e| e.kind == halcyon_sim::Kind::Tower && e.team == 1)
            .unwrap()
            .position();
        room.world.entities.set_position(0, tower_pos);
        room.world.entities.set_hp(0, 0.1);
        while room.world.entities.hp(0) > 0.0 {
            room.tick();
        }
    }

    let mut socket = login_sock(&hosted.address, player, &cipher).await;
    read_until(
        &mut socket,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
    )
    .await;
    let opening = read_until(&mut socket, &cipher, crate::wire_opcode::SceneReadinessRows).await;
    use halcyon_protocol::{
        ActorDeadBody, ActorRespawnBody, DeathBody, HeroSpawnBody, Opcode, RespawnTimerBody,
    };

    const OWNER: u32 = 1500;
    let declares_owner = |m: &Message| {
        m.is(Opcode::HeroSpawn)
            && HeroSpawnBody::read_unpadded_or_padded(&m.body)
                .unwrap()
                .actor
                == OWNER
    };
    // A rejoining client needs the roster entry for the scoreboard. It must also
    // retire the owner's minimap icon before the eventual 0432 respawn.
    let mut owner_events = Vec::new();
    for m in &opening {
        match m.known_opcode() {
            Some(Opcode::HeroSpawn) if declares_owner(m) => owner_events.push(Opcode::HeroSpawn),
            Some(Opcode::ActorDeath) => {
                let death = DeathBody::read_body(&m.body).unwrap();
                if death.victim == OWNER {
                    assert_eq!(death.source, u32::MAX);
                    owner_events.push(Opcode::ActorDeath);
                }
            }
            Some(Opcode::ActorDead) => {
                if ActorDeadBody::read_padded_zero(&m.body).unwrap().actor == OWNER {
                    owner_events.push(Opcode::ActorDead);
                }
            }
            Some(Opcode::ActorRespawnTimer) => {
                let timer = RespawnTimerBody::read_padded_zero(&m.body).unwrap();
                if timer.actor == OWNER {
                    assert!(timer.seconds.is_finite() && timer.seconds > 0.);
                    owner_events.push(Opcode::ActorRespawnTimer);
                }
            }
            Some(Opcode::MakeAnnouncement) => panic!("historical announcement on reconnect"),
            _ => {}
        }
    }
    assert_eq!(
        owner_events,
        [
            Opcode::HeroSpawn,
            Opcode::ActorDeath,
            Opcode::ActorDead,
            Opcode::ActorRespawnTimer
        ]
    );
    // Wait briefly for the server write-completion path to record the flushed ModeName.
    timeout(Duration::from_secs(2), async {
        loop {
            let ready = {
                let r = shared.lock().unwrap();
                r.seats[0].scene_written && r.seats[0].world_actor_written
            };
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(shared.lock().unwrap().scene_views[0].knows(1));
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::StartMatch).await;

    // Keep reading complete frames while advancing the world. Cancelling a
    // short read timeout mid-frame would desynchronize the TCP stream.
    let advance = async {
        while shared.lock().unwrap().world.entities.hp(0) <= 0.0 {
            shared.lock().unwrap().tick();
            tokio::task::yield_now().await;
        }
    };
    let receive = async {
        loop {
            let body = crate::transport::frame(&mut socket).await.unwrap();
            let msg = cipher.decode_owned(body).unwrap();
            assert!(
                !declares_owner(&msg),
                "duplicate roster declaration at respawn"
            );
            if msg.is(Opcode::ActorRespawn)
                && ActorRespawnBody::read_with_padding(&msg.body)
                    .unwrap()
                    .0
                    .actor
                    == OWNER
            {
                return;
            }
        }
    };
    timeout(Duration::from_secs(8), async {
        tokio::join!(advance, receive);
    })
    .await
    .expect("rejoining owner did not receive a respawn");
}

#[tokio::test]
async fn solo_fog_reentry_emits_no_duplicate_declarations_or_additive_modifiers() {
    use halcyon_protocol::{ACK_FRAME, MatchCipher, hello};
    use halcyon_sim::{BasicItem, Event, Position};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn send(socket: &mut TcpStream, cipher: &MatchCipher, m: Message) {
        socket.write_all(&cipher.encode(&m).unwrap()).await.unwrap();
    }

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let player = Uuid::new_v4();
    let id = Uuid::new_v4();
    let cipher = MatchCipher::new(&id.to_string());
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut socket = TcpStream::connect(&hosted.address).await.unwrap();
    socket
        .write_all(&hello("127.0.0.1").unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    socket.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    send(
        &mut socket,
        &cipher,
        Message::known(
            crate::Opcode::RegisterPlayerUuid,
            player.to_string().as_bytes(),
        ),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::DraftRosterFull).await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::DraftLockHero, [0; 6]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::DraftLockHero).await;
    shared.lock().unwrap().phase_start = Instant::now() - Duration::from_secs(8);
    read_until(
        &mut socket,
        &cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
    )
    .await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::SceneReadinessRows).await;
    send(
        &mut socket,
        &cipher,
        Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
    )
    .await;
    read_until(&mut socket, &cipher, crate::wire_opcode::StartMatch).await;
    // Run the first authoritative tick so `initial_structures`, `solo_structure_snapshot`, and
    // full-map structure declarations (including away crystal 2007 + its 4 buffs) are delivered.
    shared.lock().unwrap().tick();
    send(&mut socket, &cipher, Message::clock(5.0)).await;
    let tick1 = read_until(&mut socket, &cipher, crate::wire_opcode::ClockSync).await;
    assert_eq!(
        tick1
            .iter()
            .filter(|m| m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == 2007u32.to_be_bytes())
            .count(),
        1
    );
    assert_eq!(
        tick1
            .iter()
            .filter(|m| {
                m.is(crate::Opcode::ApplyBuffExtended) && m.body[..4] == 2007u32.to_be_bytes()
            })
            .count(),
        4
    );

    let (home_pos, away_crystal_pos, enemy_pos) = {
        let mut r = shared.lock().unwrap();
        let home_pos = r.world.entities.position(0);
        let away_crystal_pos = r
            .world
            .entities
            .iter_views()
            .find(|e| e.id == 2007 - 1499)
            .unwrap()
            .position();
        r.world.entities.set_gold(1, 600);
        r.world.purchase(2, BasicItem::WeaponBlade).unwrap();
        r.world.entities.set_position(1, away_crystal_pos);
        // First sight of enemy hero 1501 (already declared in initial solo_opening) and away crystal 2007.
        r.world.entities.set_position(0, away_crystal_pos);
        r.replicate(&[Event::Lifecycle(LifecycleEvent::Move {
            id: 2,
            position: away_crystal_pos,
        })]);
        (home_pos, away_crystal_pos, away_crystal_pos)
    };
    send(&mut socket, &cipher, Message::clock(11.0)).await;
    let first_sight = read_until(&mut socket, &cipher, crate::wire_opcode::ClockSync).await;
    assert!(
        first_sight.iter().all(|m| {
            !(m.is(crate::Opcode::HeroSpawn) && m.body[8..12] == 1501u32.to_be_bytes())
                && !(m.is(crate::Opcode::EntitySpawn) && m.body[8..12] == 2007u32.to_be_bytes())
                && !m.is(crate::Opcode::ModifyActorAttribute)
                && !m.is(crate::Opcode::ItemGrant)
        }),
        "already-declared actors must not re-declare on first sighting"
    );
    assert!(
        first_sight.iter().any(|m| {
            m.is(crate::Opcode::MoveToCorrection) && m.body[..4] == 1501u32.to_be_bytes()
        }),
        "enemy hero entering vision must still receive 0x042E movement"
    );

    // Return to fog, then re-enter vision of both 1501 and 2007.
    {
        let mut r = shared.lock().unwrap();
        r.world.entities.set_position(0, home_pos);
        r.replicate(&[]);
        assert!(!r.visible[0].contains(&2));
        assert!(!r.visible[0].contains(&(2007 - 1499)));

        let moved = Position {
            x: enemy_pos.x + 1.0,
            y: enemy_pos.y,
        };
        r.world.entities.set_position(0, away_crystal_pos);
        r.world.entities.set_position(1, moved);
        r.replicate(&[Event::Lifecycle(LifecycleEvent::Move {
            id: 2,
            position: moved,
        })]);
    }
    send(&mut socket, &cipher, Message::clock(22.0)).await;
    let reentry = read_until(&mut socket, &cipher, crate::wire_opcode::ClockSync).await;
    assert!(
        reentry.iter().all(|m| !matches!(
            m.opcode,
            crate::wire_opcode::HeroSpawn
                | crate::wire_opcode::EntitySpawn
                | crate::wire_opcode::ModifyActorAttribute
                | crate::wire_opcode::ItemGrant
                | crate::wire_opcode::ApplyBuffExtended
        )),
        "fog re-entry emitted duplicate declarations/modifiers: {:?}",
        reentry.iter().map(|m| m.opcode).collect::<Vec<_>>()
    );
    assert!(
        reentry
            .iter()
            .any(|m| m.is(crate::Opcode::MoveToCorrection) && m.body[..4] == 1501u32.to_be_bytes())
    );
}

fn setup_confirmed_solo_room(mode: &str) -> (Rooms, Uuid, tokio::sync::mpsc::Receiver<Delivery>) {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: mode.into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx, rx) = mpsc::channel(4096);
    {
        let mut r = shared.lock().unwrap();
        r.admitted = true;
        r.phase(crate::RoomPhase::Running);
        r.seats[0].control_world = true;
        r.seats[0].world_actor_written = true;
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            1500,
        );
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            1500,
        );
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            1500,
        );
        r.seats[0].peers[0] = Some(crate::Peer {
            wire_buffs: r.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
    }
    (rooms, id, rx)
}

#[tokio::test]
async fn solo_5v5_destroys_dead_minions_via_040b_and_recycles_slots_past_three_minutes() {
    let (rooms, id, mut rx) = setup_confirmed_solo_room("5v5_bots_solo");
    let shared = rooms.room(id).unwrap();
    {
        let mut r = shared.lock().unwrap();
        r.world.use_solo_mid_lane().unwrap();
        // Position human hero in mid lane so wave clashes are continuously visible,
        // and fast-forward past opening crystal grace to accumulate 3.5+ minutes of waves.
        r.world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0.0, y: 0.0 });
        r.world.entities.set_hp(0, 50_000.0);
        r.world.entities.set_max_hp(0, 50_000.0);
    }
    let mut live_slots: std::collections::BTreeMap<u8, u32> = std::collections::BTreeMap::new();
    let mut live_actors: std::collections::BTreeMap<u32, u8> = std::collections::BTreeMap::new();
    let mut destroyed = 0usize;
    let mut dead_announcements = 0usize;
    for _ in 0..4200 {
        shared.lock().unwrap().tick();
        while let Ok(delivery) = rx.try_recv() {
            for m in delivery.into_records() {
                if m.is(crate::Opcode::EntitySpawn) && m.body.len() == 122 {
                    let slot = m.body[116];
                    if slot >= 52 {
                        let actor = u32::from_be_bytes(m.body[8..12].try_into().unwrap());
                        if let Some(prev) = live_slots.insert(slot, actor) {
                            assert_eq!(
                                prev, actor,
                                "slot {slot} reused for actor {actor} before 0x040B destroyed {prev}"
                            );
                        }
                        live_actors.insert(actor, slot);
                        assert!(
                            live_slots.len() < 148,
                            "client pool grew unboundedly ({} live slots)",
                            live_slots.len()
                        );
                    }
                } else if m.is(crate::Opcode::ActorDead) {
                    dead_announcements += 1;
                } else if m.is(crate::Opcode::DestroyEntity) {
                    destroyed += 1;
                    let actor = u32::from_be_bytes(m.body[..4].try_into().unwrap());
                    if let Some(slot) = live_actors.remove(&actor) {
                        live_slots.remove(&slot);
                    }
                }
            }
        }
    }
    assert!(
        destroyed >= 10,
        "expected sustained 0x040B DestroyEntity releases over 3.5 minutes, saw {destroyed}"
    );
    assert!(dead_announcements >= destroyed);

    // Verify a minion declared earlier that later dies in fog ALSO emits 0x040B DestroyEntity.
    let fog_minion = {
        let mut r = shared.lock().unwrap();
        let minion_id = r
            .world
            .entities
            .iter_views()
            .find(|e| e.kind == halcyon_sim::Kind::Minion && e.team == 1)
            .map(|e| e.id)
            .unwrap();
        let home_pos = halcyon_sim::Position { x: 0.0, y: 0.0 };
        r.world.entities.set_position(0, home_pos);
        let index = r.world.entities.gameplay_index(minion_id).unwrap();
        r.world.entities.set_position(index, home_pos);
        r.tick();
        let index = r.world.entities.gameplay_index(minion_id).unwrap();
        r.world
            .entities
            .set_position(index, halcyon_sim::Position { x: 80.0, y: 80.0 });
        r.tick();
        // Simulate World::step() removing a minion that died while in fog of war.
        let fog_death = [halcyon_sim::Event::Lifecycle(LifecycleEvent::Death {
            id: minion_id,
            killer: 2,
        })];
        r.world.entities.retain(|e| e.id != minion_id);
        crate::modes::aral::death::schedule(&mut r, &fog_death);
        r.replicate(&fog_death);
        minion_id
    };
    while rx.try_recv().is_ok() {}
    let mut saw_fog_destroy = false;
    let wire_fog = u32::from(messages::wire_id(fog_minion));
    for _ in 0..85 {
        shared.lock().unwrap().tick();
        while let Ok(delivery) = rx.try_recv() {
            for m in delivery.into_records() {
                if m.is(crate::Opcode::DestroyEntity) && m.body[..4] == wire_fog.to_be_bytes() {
                    saw_fog_destroy = true;
                }
            }
        }
    }
    assert!(
        saw_fog_destroy,
        "minion killed in fog must still emit 0x040B"
    );
}

#[tokio::test]
async fn solo_and_5v5_shops_grant_store_access_buff_174_and_cancel_on_exit() {
    let (rooms, id, mut rx) = setup_confirmed_solo_room("5v5_bots_solo");
    let shared = rooms.room(id).unwrap();
    {
        let mut r = shared.lock().unwrap();
        r.world.use_sovereigns_rise_5v5(None).unwrap();
    }
    let drain_all = |rx: &mut mpsc::Receiver<Delivery>| -> Vec<Message> {
        let mut out = Vec::new();
        while let Ok(d) = rx.try_recv() {
            out.extend(d.into_records());
        }
        out
    };

    // Tick 0 at base: expect BaseShop 329 (6530) + Buff 177/27 + Buff 173 + Buff 174 on hero 1500.
    shared.lock().unwrap().tick();
    let open_msgs = drain_all(&mut rx);
    assert!(open_msgs.iter().any(|m| {
        m.is(crate::Opcode::EntitySpawn)
            && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == 329
            && u32::from_be_bytes(m.body[8..12].try_into().unwrap())
                == halcyon_protocol::SoloStructure::BASE_SHOP_LEFT_ACTOR
    }));
    let mut saw_173 = false;
    let mut icon_inst = None;
    let mut allow_inst = None;
    let base_keeper = halcyon_protocol::SoloStructure::BASE_SHOP_LEFT_ACTOR;
    for m in &open_msgs {
        if let Ok(Fields::BuffApplication(b)) = m.fields()
            && b.prefix.target == 1500
        {
            if b.prefix.definition == 173 {
                assert_eq!(b.prefix.source, base_keeper);
                saw_173 = true;
                icon_inst = Some(b.prefix.instance);
            }
            if b.prefix.definition == 174 {
                // Retail c65272bb #37972-37973: living base-shop grants come from the base keeper.
                assert_eq!(b.prefix.source, base_keeper);
                assert_eq!(b.prefix.duration_bits, 0x3e00);
                assert_eq!(b.extras.unwrap().words[2], 451);
                allow_inst = Some(b.prefix.instance);
            }
        }
    }
    assert!(saw_173, "expected Buff_Shop_CanShopIcon (173)");
    let icon_inst = icon_inst.expect("expected Buff_Shop_CanShopIcon instance");
    let allow_inst = allow_inst.expect("expected Buff_Shop_AllowStorePurchase (174)");

    // Overlapping permissions have independent lifetimes.
    for _ in 0..halcyon_sim::TICK_HZ {
        shared.lock().unwrap().tick();
    }
    let refresh_msgs = drain_all(&mut rx);
    let refreshed_inst = refresh_msgs.iter().find_map(|m| {
        if let Ok(Fields::BuffApplication(b)) = m.fields()
            && b.prefix.target == 1500
            && b.prefix.definition == 174
        {
            assert_eq!(b.prefix.source, base_keeper);
            Some(b.prefix.instance)
        } else {
            None
        }
    });
    let refreshed_inst = refreshed_inst.expect("one second store refresh");
    assert_ne!(allow_inst, 0);
    assert_ne!(refreshed_inst, 0);
    assert_ne!(refreshed_inst, allow_inst);

    // Walk outside shop -> 174 expires naturally (never cancelled via 0x0445);
    // only 173 is cancelled 1.5s after the last 174 refresh (c65272bb #39290).
    {
        let mut r = shared.lock().unwrap();
        r.world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0.0, y: 0.0 });
    }
    shared.lock().unwrap().tick();
    let immediate_exit_msgs = drain_all(&mut rx);
    assert!(
        immediate_exit_msgs
            .iter()
            .filter_map(Message::buff_mutation)
            .all(|muta| muta.target != 1500),
        "leaving shop must not cancel 174 or prematurely cancel 173"
    );
    for _ in 1..(3 * halcyon_sim::TICK_HZ / 2) {
        shared.lock().unwrap().tick();
    }
    let lapse_msgs = drain_all(&mut rx);
    let cancels: Vec<_> = lapse_msgs
        .iter()
        .filter_map(Message::buff_mutation)
        .filter(|muta| muta.target == 1500 && muta.change == halcyon_protocol::BuffChange::Cancel)
        .map(|muta| muta.instance)
        .collect();
    assert_eq!(
        cancels,
        [icon_inst],
        "expected CancelBuff only for 173 after 1.5s lapse, never for 174"
    );

    // At 4:00 (RIVER_SHOP_SPAWN_TICK), RiverShop 330 (6532/6533) spawns and LRiverShop grants 174.
    {
        let mut r = shared.lock().unwrap();
        r.world.tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
        r.world
            .entities
            .set_position(0, halcyon_sim::Position { x: -16.3, y: -33.6 });
    }
    shared.lock().unwrap().tick();
    let river_msgs = drain_all(&mut rx);
    let river_decls: Vec<_> = river_msgs
        .iter()
        .filter(|m| {
            m.is(crate::Opcode::EntitySpawn)
                && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == 330
        })
        .map(|m| u32::from_be_bytes(m.body[8..12].try_into().unwrap()))
        .collect();
    assert_eq!(
        river_decls,
        [
            halcyon_protocol::SoloStructure::RIVER_SHOP_LEFT_ACTOR,
            halcyon_protocol::SoloStructure::RIVER_SHOP_RIGHT_ACTOR,
        ]
    );
    assert!(river_msgs.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == 1500
                    && b.prefix.source
                        == halcyon_protocol::SoloStructure::RIVER_SHOP_LEFT_ACTOR
                    && b.prefix.definition == 174
        )
    }));
}

#[tokio::test]
async fn enemy_turrets_2011_and_2012_spawn_compact_03f2_after_tick_zero() {
    let (rooms, id, mut rx) = setup_confirmed_solo_room("5v5_bots_solo");
    let shared = rooms.room(id).unwrap();
    {
        let mut r = shared.lock().unwrap();
        r.world.use_solo_mid_lane().unwrap();
        r.world.tick = 1800;
        for (wire, hp) in [(2011u32, 2438.125f32), (2012u32, 2750.0f32)] {
            let idx = r.world.entities.gameplay_index(wire - 1499).unwrap();
            r.world.entities.set_hp(idx, hp);
        }
        r.tick();
    }

    let mut seen = Vec::new();
    while let Ok(d) = rx.try_recv() {
        for m in d.into_records() {
            if m.is(crate::Opcode::HeroSpawn) {
                let tpl = u16::from_be_bytes(m.body[2..4].try_into().unwrap());
                assert!(
                    !matches!(tpl, 295..=297 | 339..=341),
                    "structure template {tpl} fell back to 0x03F3"
                );
            }
            if m.is(crate::Opcode::EntitySpawn) && m.body.len() == 122 {
                let actor = u32::from_be_bytes(m.body[8..12].try_into().unwrap());
                if matches!(actor, 2011 | 2012) {
                    let tpl = u32::from_be_bytes(m.body[..4].try_into().unwrap());
                    let hp = f32::from_be_bytes(m.body[36..40].try_into().unwrap());
                    seen.push((actor, tpl, m.body[116], hp));
                }
            }
        }
    }
    seen.sort_by_key(|row| row.0);
    assert_eq!(seen, [(2011, 340, 11, 2438.125), (2012, 340, 12, 2750.0)]);
}

#[tokio::test]
async fn five_v_five_bots_solo_initializes_full_map_5v5_camps_and_042c_visibility() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    {
        let mut r = shared.lock().unwrap();
        r.admitted = true;
        r.phase(crate::RoomPhase::Loading);
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            1500,
        );
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            1500,
        );
        r.seats[0].preamble.observe(
            &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            1500,
        );
        r.seats[0].peers[0] = Some(crate::Peer {
            wire_buffs: r.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let opening = super::solo_opening(&mut r, 0).unwrap();
        let mut grants = std::collections::BTreeMap::<_, Vec<_>>::new();
        for message in &opening {
            if message.is(crate::Opcode::ItemGrant) {
                let grant = halcyon_protocol::ItemGrantBody::read_exact(&message.body).unwrap();
                grants
                    .entry(grant.actor)
                    .or_default()
                    .push((grant.item, grant.instance));
            } else if let Ok(hero) =
                halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
            {
                assert!(grants.is_empty());
                assert_eq!(hero.item_count, 0);
            }
        }
        assert_eq!(grants.len(), 10);
        assert!(
            grants
                .values()
                .all(|items| items == &[(457, 2000), (526, 2001)])
        );
        super::initial_structures(&mut r);
        assert!(
            r.world.is_5v5_enabled(),
            "5v5_bots_solo must initialize Map5v5State instead of bare solo mid lane"
        );
        assert!(
            r.world.ghostwing_status().is_some() && r.world.blackclaw_status().is_some(),
            "Map5v5State must initialize Ghostwing and Blackclaw pits"
        );
        assert_eq!(r.world.camp_5v5_declarations().len(), 14);
        r.seats[0].control_world = true;
        r.seats[0].world_actor_written = true;
        r.phase(crate::RoomPhase::Running);
        let rejoin = super::solo_opening(&mut r, 0).unwrap();
        assert!(!rejoin.iter().any(|m| m.is(crate::Opcode::ItemGrant)));
        let heroes = rejoin
            .iter()
            .filter_map(|m| halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
            .collect::<Vec<_>>();
        assert_eq!(heroes.len(), 10);
        for hero in heroes {
            assert_eq!(hero.item_count, 2);
            assert_eq!(hero.item_ids[..2], [457, 526]);
            assert_eq!(hero.item_handles[..2], [2000, 2001]);
        }
    }

    // Advance past CAMP_SPAWN_TICK and observe 0x042C CampVisibility + camp actors.
    for _ in 0..=halcyon_sim::map_5v5::CAMP_SPAWN_TICK + 2 {
        shared.lock().unwrap().tick();
    }

    let mut camp_vis_count = 0usize;
    let mut marker_spawns = 0usize;
    while let Ok(d) = rx.try_recv() {
        for m in d.into_records() {
            if m.opcode == crate::wire_opcode::CampVisibility {
                camp_vis_count += 1;
            }
            if m.is(crate::Opcode::EntitySpawn) && m.body.len() == 122 {
                let tpl = u32::from_be_bytes(m.body[..4].try_into().unwrap());
                if matches!(tpl, 349..=352) {
                    marker_spawns += 1;
                }
            }
        }
    }
    assert_eq!(
        marker_spawns, 14,
        "initial_structures must declare all 14 camp & boss markers"
    );
    assert!(
        camp_vis_count >= 12,
        "expected 0x042C camp visibility updates for all 12 ordinary camps, got {camp_vis_count}"
    );
    let r = shared.lock().unwrap();
    let camp_neutrals = r
        .world
        .entities
        .iter_views()
        .filter(|e| e.kind == halcyon_sim::Kind::Neutral && e.hp() > 0.)
        .count();
    assert_eq!(camp_neutrals, 18);
}

#[tokio::test]
async fn unified_sync_shops_parity_across_5v5_fold_and_blitz() {
    use halcyon_protocol::{BuffChange, Fields, SoloStructure};

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 3, None);
    for (mode, expected_store_operand, expects_base_decl) in [
        ("5v5_bots_solo", None, true),
        ("solo_bots", Some(SoloStructure::STORE_3V3_OPERAND), false),
        (
            "blitz_bots_solo",
            Some(SoloStructure::STORE_BLITZ_OPERAND),
            false,
        ),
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
                difficulty: None,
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
        let wire_hero = u32::from(crate::replication::messages::wire_id(
            room.world.entities[0].id,
        ));
        let mut confirm = [0u8; 6];
        confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
        confirm[4..].copy_from_slice(&[1, 0]);
        let scene = room
            .receive(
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

        super::sync_shops(&mut room);
        let at_base: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(crate::transport::Delivery::into_records)
            .collect();
        let mut icon_instance = None;
        let mut allow_instance = None;
        let mut allow_operand = None;
        // Solo declares the fountain in the scene. Fold and Blitz grant
        // the same permissions on the first shop synchronization.
        for m in scene.iter().chain(&at_base) {
            if let Ok(Fields::BuffApplication(b)) = m.fields() {
                if b.prefix.definition == 173 && b.prefix.target == wire_hero {
                    icon_instance = Some(b.prefix.instance);
                }
                if b.prefix.definition == 174
                    && b.prefix.target == wire_hero
                    && (!expects_base_decl || b.prefix.source == wire_hero)
                {
                    allow_instance = Some(b.prefix.instance);
                    allow_operand = b.extras.as_ref().map(|e| e.words[2]);
                }
            }
        }
        let icon_instance = icon_instance.expect("missing Buff 173 in base shop");
        let instance = allow_instance.expect("missing Buff 174 in base shop");
        if let Some(op) = expected_store_operand {
            assert_eq!(allow_operand, Some(op), "store operand mismatch in {mode}");
        }
        assert_eq!(room.scene_views[0].shop_base_declared, expects_base_decl);

        // Moving away from shop: Solo Rise lets 174 expire naturally and cancels
        // only 173 after the opening store lifetime; Fold and Blitz cancel 174 immediately.
        room.world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0.0, y: 0.0 });
        super::sync_shops(&mut room);
        let left: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(crate::transport::Delivery::into_records)
            .collect();
        if expects_base_decl {
            assert!(
                left.iter()
                    .filter_map(Message::buff_mutation)
                    .all(|bm| bm.target != wire_hero),
                "Solo Rise must not cancel 174 or prematurely cancel 173 in {mode}"
            );
            room.world.tick = halcyon_sim::TICK_HZ * 11 / 10;
            super::sync_shops(&mut room);
            let lapsed: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(crate::transport::Delivery::into_records)
                .collect();
            let cancels: Vec<_> = lapsed
                .iter()
                .filter_map(Message::buff_mutation)
                .filter(|bm| bm.target == wire_hero && bm.change == BuffChange::Cancel)
                .map(|bm| bm.instance)
                .collect();
            assert_eq!(
                cancels,
                [icon_instance],
                "Solo Rise must cancel only 173 after opening permission expires in {mode}"
            );
        } else {
            assert!(
                left.iter().any(|m| {
                    matches!(
                        m.buff_mutation(),
                        Some(bm)
                            if bm.target == wire_hero
                                && bm.instance == instance
                                && bm.change == BuffChange::Cancel
                    )
                }),
                "leaving shop must emit BuffMutation::Cancel in {mode}"
            );
        }
    }
}

#[tokio::test]
async fn solo_opens_with_three_talent_descriptions_and_does_not_equip_or_refresh_them() {
    let (rooms, id, _) = setup_confirmed_solo_room("5v5_bots_solo");
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.unlock_all_talents = true;
    assert!(!room.talent_mode_enabled());
    let mut samples = 0;
    // c65272bb. Two bots share a hero, so there are nine distinct
    // declarations per chunk. In chunk 1 the entire block is empty.
    for row in include_str!("fixtures/rise_talents.tsv").lines().skip(1) {
        let [chunk, template, bot, bytes]: [&str; 4] = row
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let index = usize::from(bot == "1");
        room.world.tick = chunk.parse::<u64>().unwrap() * 10 * halcyon_sim::TICK_HZ;
        room.world.entities[index].type_id = template.parse().unwrap();
        let actor = room.world.entities.view(index);
        assert_eq!(actor.bot, bot == "1");
        let mut body = halcyon_protocol::HeroSpawnBody::new(
            u32::from(actor.type_id),
            0,
            1500 + index as u32,
            1,
            14,
        );
        crate::room::populate_hero_spawn_body(&room, actor, &mut body);
        assert_eq!(
            &body.encode().body[597..705],
            crate::modes::aral::fixtures::bytes(bytes),
            "template {template} chunk {chunk}"
        );
        assert_eq!(body.equipped_talent_hash, 0);
        samples += 1;
    }
    assert_eq!(samples, 18);
}
