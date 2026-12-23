use super::*;
use crate::{Peer, Room};
use halcyon_sim::{Event, Position};
use halcyon_sim::{ItemEvent, LifecycleEvent, ProgressionEvent};
use halcyon_types::{MatchHost, Reservation};
use std::sync::{Mutex, atomic::AtomicBool};
use tokio::io::AsyncReadExt;

async fn identified(addr: &str, identity: Uuid, cipher: &MatchCipher) -> TcpStream {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let port = sock.peer_addr().unwrap().port();
    sock.write_all(&halcyon_protocol::hello_with_port("127.0.0.1", port).unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    sock.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    sock.write_all(
        &cipher
            .encode(&Message::known(
                crate::Opcode::RegisterPlayerUuid,
                identity.to_string().as_bytes(),
            ))
            .unwrap(),
    )
    .await
    .unwrap();
    // Reading a complete initial frame confirms that this socket is registered.
    let _ = frame(&mut sock).await.unwrap();
    sock
}

async fn final_frames(mut stream: TcpStream, cipher: &MatchCipher) -> Vec<Message> {
    let mut received = Vec::new();
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let mut slice = bytes.as_slice();
    while let Some(body) = halcyon_protocol::read_frame(&mut slice).unwrap() {
        received.push(cipher.decode(&body).unwrap());
    }
    received
}

#[tokio::test]
async fn authenticated_peer_eof_records_a_reason_without_client_identity() {
    use tracing::{
        Event as TraceEvent, Metadata, Subscriber,
        field::{Field, Visit},
        span::{Attributes, Id, Record},
    };

    struct Capture(Arc<Mutex<Vec<(String, bool)>>>);
    #[derive(Default)]
    struct FieldsSeen {
        reason: String,
        client_identity: bool,
    }
    impl Visit for FieldsSeen {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "reason" {
                self.reason = format!("{value:?}");
            }
            if matches!(field.name(), "player" | "player_id" | "peer" | "error") {
                self.client_identity = true;
            }
        }
    }
    impl Subscriber for Capture {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.target() == "openhalcyon::game_stream"
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &TraceEvent<'_>) {
            let mut fields = FieldsSeen::default();
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap()
                .push((fields.reason, fields.client_identity));
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    let reasons = Arc::new(Mutex::new(Vec::new()));
    let dispatch = tracing::Dispatch::new(Capture(reasons.clone()));
    // With a single dispatcher alive, tracing asks only the thread that first
    // reaches an event whether anyone wants it. A parallel test closing its
    // own peer then disables the event for this one too. A second dispatcher
    // makes it ask them all.
    let _all_threads = tracing::Dispatch::new(Capture(Arc::default()));
    let _capturing = tracing::dispatcher::set_default(&dispatch);
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let mut client = identified(&hosted.address, player, &cipher).await;
    client.shutdown().await.unwrap();
    timeout(Duration::from_secs(2), async {
        while reasons.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(*reasons.lock().unwrap(), [("PeerEof".into(), false)]);
}

#[tokio::test]
async fn blitz_control_records_only_first_written_draft_batches() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let mut client = identified(&hosted.address, player, &cipher).await;
    let ready = Message::known(Opcode::DraftReadyControl, [0; 6]);
    let refresh = Message::known(Opcode::DraftRefreshRequest, [0; 6]);
    for request in [&refresh, &refresh, &ready] {
        client
            .write_all(&cipher.encode(request).unwrap())
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            loop {
                if cipher.decode(&frame(&mut client).await.unwrap()).unwrap() == *request {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    let events = timeout(Duration::from_secs(2), async {
        loop {
            let page = rooms.events(id, 0, 100).unwrap();
            let observed: Vec<_> = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| {
                    event["message"] == "Draft batch written" && event["stage"] != "countdown"
                })
                .cloned()
                .collect();
            if observed.iter().any(|event| event["stage"] == "ready") {
                break observed;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["stage"], "setup");
    assert_eq!(events[1]["stage"], "refresh");
    assert!(events.iter().all(|event| event["generation"] == 1
        && event["wireBytes"].as_u64().unwrap() > 0
        && event.get("playerId").is_none()));
    assert_eq!(events[0]["opcodes"][0]["opcodeName"], "ActionMatchSettings");
    assert_eq!(
        events[0]["fingerprint"]["roster"]["remainingSeconds"],
        300.0
    );
    assert_eq!(events[0]["fingerprint"]["roster"]["allottedSeconds"], 300.0);
    assert_eq!(
        events[0]["fingerprint"]["normalizedSha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        events[1]["opcodes"].as_array().unwrap().last().unwrap()["opcode"],
        "0x0458"
    );
}

#[tokio::test]
async fn blitz_draft_compares_initial_and_rejoined_control_generations() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: Vec::new(),
            mode: "blitz_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let refresh = Message::known(Opcode::DraftRefreshRequest, [0; 6]);
    let ready = Message::known(Opcode::DraftReadyControl, [0; 6]);
    let ringo = halcyon_data::EntityTemplate::Ringo as u32;
    let mut pick = ringo.to_be_bytes().to_vec();
    pick.extend([0; 2]);
    let pick = Message::known(Opcode::DraftSelectHero, pick);

    for generation in 1..=2 {
        let mut client = identified(&hosted.address, player, &cipher).await;
        for request in [&refresh, &ready, &pick] {
            client
                .write_all(&cipher.encode(request).unwrap())
                .await
                .unwrap();
            timeout(Duration::from_secs(2), async {
                loop {
                    let message = cipher.decode(&frame(&mut client).await.unwrap()).unwrap();
                    if message == *request {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        timeout(Duration::from_secs(2), async {
            loop {
                let events = rooms.events(id, 0, 100).unwrap();
                if events["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| event["generation"] == generation && event["stage"] == "selection")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(client);
        timeout(Duration::from_secs(2), async {
            loop {
                let events = rooms.events(id, 0, 100).unwrap();
                if events["items"].as_array().unwrap().iter().any(|event| {
                    event["generation"] == generation && event["message"] == "Disconnected"
                }) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        rooms.room(id).unwrap().lock().unwrap().phase_start -= Duration::from_secs(30);
    }

    let events = rooms.events(id, 0, 100).unwrap();
    let fingerprint = |generation: u64, stage: &str| {
        &events["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["generation"] == generation && event["stage"] == stage)
            .unwrap()["fingerprint"]
    };
    let setup_first = fingerprint(1, "setup");
    let setup_rejoin = fingerprint(2, "setup");
    assert_eq!(setup_first["roster"]["remainingSeconds"], 300.0);
    assert_eq!(setup_rejoin["roster"]["remainingSeconds"], 300.0);
    assert_eq!(setup_first["roster"]["slots"][0]["selected"], 0);
    assert_eq!(setup_rejoin["roster"]["slots"][0]["selected"], 1);
    assert_ne!(
        setup_first["normalizedSha256"],
        setup_rejoin["normalizedSha256"]
    );
    assert_eq!(fingerprint(1, "ready"), fingerprint(2, "ready"));
    let pick_first = fingerprint(1, "selection");
    let pick_rejoin = fingerprint(2, "selection");
    assert_eq!(
        pick_first["normalizedSha256"],
        pick_rejoin["normalizedSha256"]
    );
    assert!(
        pick_first["roster"]["remainingSeconds"].as_f64().unwrap()
            - pick_rejoin["roster"]["remainingSeconds"].as_f64().unwrap()
            >= 30.0
    );
}

#[tokio::test]
async fn grants_no_grace_on_forced_close_and_bounds_a_stalled_natural_flush() {
    let mut tasks = JoinSet::<()>::new();
    tasks.spawn(std::future::pending());
    timeout(Duration::from_millis(250), close_clients(&mut tasks, false))
        .await
        .unwrap();
    assert!(tasks.is_empty());
    tasks.spawn(std::future::pending());
    timeout(Duration::from_secs(3), close_clients(&mut tasks, true))
        .await
        .unwrap();
    assert!(tasks.is_empty());

    let (tx, _rx) = mpsc::channel(1);
    let (stalled, slow) = watch::channel(false);
    let peer = Peer {
        wire_buffs: Default::default(),
        generation: 1,
        tx,
        stalled,
    };
    peer.send(Delivery::Private(vec![]));
    peer.send(Delivery::Private(vec![]));
    assert!(*slow.borrow());
}

#[tokio::test]
async fn admin_termination_writes_one_targeted_native_exit_before_eof() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players = [Uuid::new_v4(), Uuid::new_v4()];
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.to_vec(),
            teams: vec![0, 1],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let a = identified(&hosted.address, players[0], &cipher).await;
    let b = identified(&hosted.address, players[1], &cipher).await;
    rooms.terminate(id, "operator", "maintenance").unwrap();
    let (a, b) = tokio::join!(final_frames(a, &cipher), final_frames(b, &cipher));
    for (stream, id) in [a, b].iter().zip(players) {
        let mut kicks = stream.iter().filter(|m| m.is(crate::Opcode::KickPlayer));
        let m = kicks.next().unwrap();
        assert!(kicks.next().is_none());
        assert_eq!(stream.last(), Some(m));
        let Fields::Live(halcyon_protocol::LiveFields::KickPlayer {
            player_uuid,
            disconnect_code,
        }) = m.fields().unwrap()
        else {
            panic!("expected native exit")
        };
        assert_eq!(&player_uuid[..36], id.to_string().as_bytes());
        assert_eq!(&player_uuid[36..], &[0; 28]);
        assert_eq!(disconnect_code, 0);
    }
}

#[tokio::test]
async fn natural_crystal_death_is_written_before_player_and_observer_eof() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let player = Uuid::new_v4();
    let id = Uuid::new_v4();
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let room = rooms.room(id).unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let target = {
        let mut r = room.lock().unwrap();
        let crystal = r
            .world
            .entities
            .iter_views()
            .find(|e| e.kind == halcyon_sim::Kind::Crystal && e.team == 1)
            .unwrap();
        let (id, pos) = (crystal.id, crystal.position());
        r.world.entities.set_position(0, pos);
        r.seats[0].locked = true;
        r.phase(crate::RoomPhase::Running);
        id
    };
    let data = identified(&hosted.address, player, &cipher).await;
    let observer = rooms.spectate(id, Uuid::new_v4()).unwrap();
    let view = identified(&observer.address, observer.spectator_id, &cipher).await;
    let withdrawn = rooms.spectate(id, Uuid::new_v4()).unwrap();
    let revoked_view = identified(&withdrawn.address, withdrawn.spectator_id, &cipher).await;
    {
        let mut r = room.lock().unwrap();
        let index = r.world.entities.gameplay_index(target).unwrap();
        r.world.entities.set_hp(index, 0.1);
        r.world.tick = 15;
        r.world
            .command(1, halcyon_sim::Command::Attack(target))
            .unwrap();
        for _ in 0..5 {
            r.tick();
        }
        let reason = r.reason;
        drop(r);
        assert_eq!(reason, Some(crate::RoomEndReason::Completed));
    }
    // The final batch is pending for this grant, but revocation takes priority.
    rooms.stop_spectating(id, withdrawn.spectator_id).unwrap();
    // The current-thread runtime cannot poll either writer between tick()'s
    // fanout and stop signal. The final snapshot is the last queued frame.
    let (player, observer) = tokio::join!(final_frames(data, &cipher), final_frames(view, &cipher));
    let revoked = final_frames(revoked_view, &cipher).await;
    assert!(!revoked.iter().any(|m| matches!(
        m.opcode,
        crate::wire_opcode::ActorDeath
            | crate::wire_opcode::PostMatchStats
            | crate::wire_opcode::EndMatch
    )));
    for stream in [&player, &observer] {
        let opcodes: Vec<_> = stream.iter().map(|m| m.opcode).collect();
        let death = opcodes
            .iter()
            .position(|&op| op == crate::wire_opcode::ActorDeath)
            .unwrap();
        assert!(opcodes[..death].contains(&crate::wire_opcode::HealthImpact));
        assert!(opcodes[death + 1..].contains(&crate::wire_opcode::DraftRosterFull));
        assert!(opcodes.ends_with(&[
            crate::wire_opcode::PostMatchStats,
            crate::wire_opcode::EndMatch
        ]));
    }
    let player_report = &player[player.len() - 2];
    assert_eq!(player_report, &observer[observer.len() - 2]);
    let halcyon_protocol::Fields::MatchStatistics(stats) = player_report.fields().unwrap() else {
        panic!("expected match statistics")
    };
    assert_eq!(stats.slot(0).unwrap().player, 1500);
    assert!(stats.slot(0).unwrap().damage_to_structures > 0.0);
    assert_eq!(stats.slot(10).unwrap().player, u32::MAX);
}

#[tokio::test]
async fn bot_inventory_is_stable_across_visibility_and_reconnect() {
    use halcyon_sim::BasicItem;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players = [Uuid::new_v4(), Uuid::new_v4()];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.to_vec(),
            teams: vec![0, 1],
            mode: "5v5".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    r.phase(crate::RoomPhase::Running);
    r.world.tick = 1;
    for s in &mut r.seats {
        s.locked = true;
    }
    let attach = |r: &mut Room, id| {
        let (tx, rx) = mpsc::channel(16);
        let (_, ch, _, batch) = r.attach(id, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        (rx, batch)
    };
    let (mut ally, _) = attach(&mut r, players[0]);
    let (mut enemy, _) = attach(&mut r, players[1]);
    let i = r
        .world
        .entities
        .iter()
        .position(|e| e.kind == halcyon_sim::Kind::Hero && e.bot && e.team == 0)
        .unwrap();
    let id = r.world.entities[i].id;
    let actor = u32::from(wire_id(id));
    let grants = |messages: &[Message]| {
        let mut out = Vec::new();
        for m in messages {
            if let Ok(Fields::ItemGrant {
                actor: a, instance, ..
            }) = m.fields()
                && a == actor
            {
                out.push(instance);
            } else if m.is(crate::Opcode::HeroSpawn)
                && let Ok(spawn) = halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body)
                && spawn.actor == actor
            {
                let count = (spawn.item_count as usize).min(spawn.item_handles.len());
                out.extend_from_slice(&spawn.item_handles[..count]);
            }
        }
        out
    };
    r.world.entities.set_gold(i, 2000);
    let first = r.world.purchase(id, BasicItem::WeaponBlade).unwrap();
    r.replicate(&[Event::Item(ItemEvent::Purchase(first.clone()))]);
    let batch = ally.try_recv().unwrap().into_records();
    assert_eq!(
        batch.iter().map(|m| m.opcode).collect::<Vec<_>>(),
        [
            crate::wire_opcode::ModifyActorResource,
            crate::wire_opcode::ItemGrant,
            crate::wire_opcode::ModifyActorAttribute
        ]
    );
    assert_eq!(grants(&batch), [first.granted.instance]);
    assert!(enemy.try_recv().is_err());
    r.visible[0].remove(&id);
    let second = r.world.purchase(id, BasicItem::LightArmor).unwrap();
    let events = [
        Event::Item(ItemEvent::Purchase(second.clone())),
        Event::Progression(ProgressionEvent::GoldAward {
            id,
            amount: 25,
            reward: halcyon_sim::RewardSource::Bounty,
        }),
    ];
    r.replicate(&events);
    let batch = ally.try_recv().unwrap().into_records();
    let expected = [first.granted.instance, second.granted.instance];
    assert_eq!(grants(&batch), expected);
    assert_eq!(
        batch
            .iter()
            .filter_map(|m| match m.fields().unwrap() {
                Fields::EntityStat { stat: 6, value, .. } => Some(value),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [-300., 25.]
    );
    assert!(enemy.try_recv().is_err());
    // Mid-match reconnect declares fogged enemy heroes for scoreboard/inventory completeness
    // while keeping them masked hidden from the opposing team (no ModifyVisibility(true)).
    let enemy_view = r.spawn_view(Some(1));
    assert!(
        !enemy_view.iter().any(|m| {
            matches!(
                m.fields(),
                Ok(Fields::ActorVisibility { actor: a, state, .. }) if a == actor && state != 0
            )
        }),
        "fogged enemy hero must remain hidden from team 1 on reconnect"
    );
    assert_eq!(grants(&r.spawn_view(None)), expected);
    let generation = r.seats[0].peers[1].as_ref().unwrap().generation;
    r.detach(0, 1, generation);
    let (_, reconnect) = attach(&mut r, players[0]);
    assert_eq!(grants(&reconnect), expected);
    let spawn = batch
        .iter()
        .find(|m| m.is(crate::Opcode::HeroSpawn))
        .unwrap();
    let spawn_body = halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&spawn.body).unwrap();
    assert_eq!(
        spawn_body.armor + spawn_body.armor_bonus,
        r.world.entities[i].armor()
    );
    assert_eq!(spawn_body.armor_bonus, 25.0);
}

#[tokio::test]
async fn teammates_share_ciphertext_while_opponents_and_reconnects_keep_their_view() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.to_vec(),
            teams: vec![0, 0, 1],
            mode: "5v5".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world.tick = 1;
    for idx in 0..room.world.entities.len() {
        let x = if room.world.entities[idx].team == 0 {
            -80.
        } else {
            80.
        };
        room.world.entities.set_position(idx, Position { x, y: 0. });
    }
    let position = room.world.entities.position(0);
    for seat in &mut room.seats {
        seat.locked = true;
    }
    let attach = |room: &mut Room, id| {
        let (tx, rx) = mpsc::channel(16);
        let (_, channel, generation, _) = room.attach(id, tx, watch::channel(false).0).unwrap();
        assert_eq!(channel, 1);
        (rx, generation)
    };
    let (mut a, generation) = attach(&mut room, players[0]);
    let (mut b, _) = attach(&mut room, players[1]);
    let (mut other, _) = attach(&mut room, players[2]);
    let movement = [Event::Lifecycle(LifecycleEvent::Move { id: 1, position })];
    room.replicate(&movement);
    let first = a.try_recv().unwrap();
    let second = b.try_recv().unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let (mut scratch_a, mut scratch_b) = (Vec::new(), Vec::new());
    let bytes_a = first
        .bytes(&cipher, &room.wire_buff_instances, &mut scratch_a)
        .unwrap();
    let bytes_b = second
        .bytes(&cipher, &room.wire_buff_instances, &mut scratch_b)
        .unwrap();
    assert!(std::ptr::eq(bytes_a, bytes_b));
    assert_eq!(
        bytes_a,
        cipher
            .encode(&Message::position(wire_id(1), position.x, position.y))
            .unwrap()
    );
    assert!(other.try_recv().is_err());

    room.detach(0, 1, generation);
    let (mut reconnect, _) = attach(&mut room, players[0]);
    room.replicate(&movement);
    assert_eq!(
        reconnect.try_recv().unwrap().into_records(),
        second.into_records()
    );
    assert!(other.try_recv().is_err());
}

#[tokio::test]
async fn unavailable_data_peer_can_rejoin_without_replacing_a_healthy_control_peer() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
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
    let cipher = MatchCipher::new(&id.to_string());
    let control = identified(&hosted.address, player, &cipher).await;
    let (control_generation, data_generation) = {
        let mut room = shared.lock().unwrap();
        room.seats[0].locked = true;
        let (data_tx, data_rx) = mpsc::channel(8);
        let (_, channel, generation, _) = room
            .attach(player, data_tx, watch::channel(false).0)
            .unwrap();
        assert_eq!(channel, 1);
        let current_control = room.seats[0].peers[0].as_ref().unwrap().generation;

        let (duplicate, _rx) = mpsc::channel(8);
        assert!(
            room.attach(player, duplicate, watch::channel(false).0)
                .is_none()
        );
        drop(data_rx);
        (current_control, generation)
    };
    // The old receiver has closed, but its asynchronous detach has not run.
    let replacement = identified(&hosted.address, player, &cipher).await;
    let mut room = shared.lock().unwrap();
    let current_data = room.seats[0].peers[1].as_ref().unwrap().generation;
    assert!(current_data > data_generation);
    room.detach(0, 1, data_generation);
    assert_eq!(
        room.seats[0].peers[0].as_ref().unwrap().generation,
        control_generation
    );
    assert_eq!(
        room.seats[0].peers[1].as_ref().unwrap().generation,
        current_data
    );
    drop(room);
    drop(replacement);
    drop(control);
}

#[tokio::test]
async fn stalled_control_peer_allows_authenticated_replacement_while_healthy_peer_rejects() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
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
    let cipher = MatchCipher::new(&id.to_string());

    let first = identified(&hosted.address, player, &cipher).await;
    // Healthy ch == 0 socket still rejects concurrent duplicate attaches.
    let mut rejected = TcpStream::connect(&hosted.address).await.unwrap();
    let port = rejected.peer_addr().unwrap().port();
    rejected
        .write_all(&halcyon_protocol::hello_with_port("127.0.0.1", port).unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    rejected.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    rejected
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
    assert_eq!(
        timeout(Duration::from_secs(2), rejected.read(&mut [0; 1]))
            .await
            .unwrap()
            .unwrap(),
        0
    );

    let first_gen = {
        let room = shared.lock().unwrap();
        let peer = room.seats[0].peers[0].as_ref().unwrap();
        peer.stalled.send_replace(true);
        peer.generation
    };
    let replacement = identified(&hosted.address, player, &cipher).await;
    let replacement_gen = shared.lock().unwrap().seats[0].peers[0]
        .as_ref()
        .unwrap()
        .generation;
    assert!(replacement_gen > first_gen);
    // Late detach from the superseded generation must not drop the replacement peer.
    shared.lock().unwrap().detach(0, 0, first_gen);
    assert_eq!(
        shared.lock().unwrap().seats[0].peers[0]
            .as_ref()
            .unwrap()
            .generation,
        replacement_gen
    );
    drop(first);
    drop(replacement);
}

#[tokio::test]
async fn finish_handler_commits_before_client_tcp_eof() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let committed = Arc::new(AtomicBool::new(false));
    let flag = committed.clone();
    rooms.set_finish_handler(Arc::new(move |_id, _result| {
        std::thread::sleep(Duration::from_millis(80));
        flag.store(true, Ordering::Release);
    }));
    let player = Uuid::new_v4();
    let id = Uuid::new_v4();
    let hosted = rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let room = rooms.room(id).unwrap();
    let cipher = MatchCipher::new(&id.to_string());
    let target = {
        let mut r = room.lock().unwrap();
        let crystal = r
            .world
            .entities
            .iter_views()
            .find(|e| e.kind == halcyon_sim::Kind::Crystal && e.team == 1)
            .unwrap();
        let (cid, pos) = (crystal.id, crystal.position());
        r.world.entities.set_position(0, pos);
        r.seats[0].locked = true;
        r.phase(crate::RoomPhase::Running);
        cid
    };
    let data = identified(&hosted.address, player, &cipher).await;
    {
        let mut r = room.lock().unwrap();
        let index = r.world.entities.gameplay_index(target).unwrap();
        r.world.entities.set_hp(index, 0.1);
        r.world.tick = 15;
        r.world
            .command(1, halcyon_sim::Command::Attack(target))
            .unwrap();
        for _ in 0..5 {
            r.tick();
        }
        assert_eq!(r.reason, Some(crate::RoomEndReason::Completed));
    }
    let messages = final_frames(data, &cipher).await;
    assert!(
        committed.load(Ordering::Acquire),
        "client observed TCP EOF before finish handler committed"
    );
    let opcodes: Vec<_> = messages.iter().map(|m| m.opcode).collect();
    assert!(opcodes.ends_with(&[
        crate::wire_opcode::PostMatchStats,
        crate::wire_opcode::EndMatch
    ]));
}
#[test]
fn truncated_guest_registration_requires_one_matching_room_seat() {
    const PREFIX: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJkIjoiM2U0NTM2ZmI2MmFlIi";
    let player = Uuid::from_u128(99);
    assert_eq!(
        roster_identity(PREFIX, &[Uuid::from_u128(12), player]),
        Some(player)
    );
    assert_eq!(roster_identity(PREFIX, &[Uuid::from_u128(12)]), None);
    assert_eq!(roster_identity(PREFIX, &[player, player]), None);
    assert_eq!(roster_identity(&PREFIX[..62], &[player]), None);
}
