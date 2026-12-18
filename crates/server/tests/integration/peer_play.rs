use crate::native_rpc;
use halcyon_ce_platform::{LobbyState, RpcMethod};
use halcyon_platform::{Chat, CreateGuest, Queue};
use halcyon_protocol::wire_opcode;
use native_rpc::{RpcEnvelope, android_guest};
#[path = "../support/aral_talent_pool.rs"]
mod aral_talent_pool;
#[path = "../../../federation/tests/support/pool.rs"]
mod pool;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use halcyon_ce_platform::{Config as CeConfig, Platform};
use halcyon_federation::{Config as FederationConfig, Federation, ObserverRequest};
use halcyon_game::Rooms;
use halcyon_matchmaking::{Phase, Pool, Ticket, TicketPhase};
use halcyon_peer_play::{Config, PeerPlay};
use halcyon_platform::{AppState, BotDifficultyExt as _, PlatformConfig};
use halcyon_protocol::{ACK_FRAME, MatchCipher, Message, hello_with_port};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};
use tower::ServiceExt;
use uuid::Uuid;
async fn rpc_result(router: &Router, method: &str, args: impl serde::Serialize) -> Value {
    let req = Request::post(format!("/JSONRpc/{method}"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(Body::from(
            serde_json::to_string(&RpcEnvelope {
                method,
                params: args,
            })
            .unwrap(),
        ))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap()
}

async fn rpc(router: &Router, method: &str, args: impl serde::Serialize) -> Value {
    let payload = rpc_result(router, method, args).await;
    assert_eq!(payload["code"], 0, "{method}: {payload}");
    payload
}
async fn state(router: &Router, token: &Value, expected: LobbyState) -> Value {
    let expected = expected.as_str();
    timeout(Duration::from_secs(20), async {
        loop {
            let v = rpc(router, RpcMethod::Update.as_str(), (&token,)).await;
            if v["returnValue"]["state"] == expected {
                return v["returnValue"].clone();
            }
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {expected}"))
}
async fn login(addr: &str, id: Uuid, c: &MatchCipher) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&hello_with_port("127.0.0.1", s.peer_addr().unwrap().port()).unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    timeout(Duration::from_secs(4), s.read_exact(&mut ack))
        .await
        .expect("game hello acknowledgement timed out")
        .expect("game socket closed before hello acknowledgement");
    assert_eq!(ack, ACK_FRAME);
    let mut body = [0; 70];
    body[..36].copy_from_slice(id.to_string().as_bytes());
    s.write_all(
        &c.encode(&Message::new(wire_opcode::RegisterPlayerUuid, body))
            .unwrap(),
    )
    .await
    .unwrap();
    s
}

fn spectator_exit_count(db: &Path, viewer: Uuid) -> i64 {
    let db = rusqlite::Connection::open(db).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM events WHERE player=? AND json_extract(body,'$.type')='spectator_left'",
        [viewer.to_string()], |r|r.get(0)
    ).unwrap()
}

async fn until(s: &mut TcpStream, c: &MatchCipher, op: u16) -> Message {
    timeout(Duration::from_secs(4), async {
        loop {
            let len = s.read_u16().await.unwrap();
            let mut b = vec![0; len as usize];
            s.read_exact(&mut b).await.unwrap();
            let message = c.decode(&b).unwrap();
            if message.opcode == op {
                return message;
            }
        }
    })
    .await
    .unwrap()
}

fn assert_casual_mode(message: &Message, offset: usize) {
    let field = &message.body[offset..offset + 64];
    let expected = b"*GameMode_5v5_Casual*";
    assert_eq!(&field[..expected.len()], expected);
    assert!(field[expected.len()..].iter().all(|&byte| byte == 0));
}

struct Member {
    raft: Federation,
    peer_play: PeerPlay,
    rooms: Rooms,
    rpc: Router,
    app: AppState,
    path: PathBuf,
    peer_config: Config,
}

impl Member {
    async fn start(
        path: &Path,
        index: usize,
        config: FederationConfig,
        listener: Option<std::net::TcpListener>,
        host: Uuid,
    ) -> Self {
        Self::start_with_data(path, index, config, listener, host, None).await
    }

    async fn start_with_data(
        path: &Path,
        index: usize,
        config: FederationConfig,
        listener: Option<std::net::TcpListener>,
        host: Uuid,
        data: Option<Arc<halcyon_data::GameData>>,
    ) -> Self {
        let rooms = Rooms::new(
            Ipv4Addr::LOCALHOST.into(),
            "127.0.0.1".into(),
            usize::from(config.node_id == host),
            data,
        );
        let path_to_db = path.join(format!("platform-{index}.sqlite"));
        let app = AppState::open(
            PlatformConfig {
                database_path: path_to_db.clone(),
                public_address: "localhost:8443".into(),
                seats_per_match: 3,
            },
            Arc::new(rooms.clone()),
        )
        .unwrap();
        let peer_config = Config {
            pool_id: config.pool_id,
            node_id: config.node_id,
            database: path.join(format!("host-{index}.sqlite")),
            rules_digest: "validation-v1".into(),
            peer_latency_ms: BTreeMap::new(),
            max_latency_ms: 1200,
        };
        let raft = match listener {
            Some(listener) => Federation::start_prebound(config, listener).await,
            None => Federation::start(config).await,
        }
        .unwrap();
        if peer_config.node_id == host {
            // Both homes contend normally. The third member still casts a real vote.
            raft.suppress_test_nomination();
        }
        Self::start_worker(index, raft, rooms, app, path_to_db, peer_config)
    }

    fn start_worker(
        index: usize,
        raft: Federation,
        rooms: Rooms,
        app: AppState,
        path_to_db: PathBuf,
        peer_config: Config,
    ) -> Self {
        let peer_play = PeerPlay::start(
            raft.clone(),
            app.clone(),
            rooms.clone(),
            peer_config.clone(),
        )
        .unwrap();
        install_finish_handler(&rooms, &peer_play);
        let platform = Platform::with_peers(
            app.clone(),
            CeConfig {
                authority: "localhost:8443".into(),
                notify_authority: "localhost:2112".into(),
            },
            &[index as u8 + 40; 32],
            &path_to_db,
            None,
            Arc::new(peer_play.clone()),
        )
        .unwrap();
        let rpc = platform.rpc().merge(platform.public_api());
        Self {
            raft,
            peer_play,
            rooms,
            rpc,
            app,
            path: path_to_db,
            peer_config,
        }
    }

    fn reopen_worker(self, index: usize) -> Self {
        let Self {
            raft,
            peer_play,
            rooms,
            rpc,
            app,
            path,
            peer_config,
        } = self;
        rooms.set_finish_handler(Arc::new(|_, _| {}));
        drop(rpc);
        drop(peer_play);
        Self::start_worker(index, raft, rooms, app, path, peer_config)
    }

    async fn stop(self) {
        timeout(Duration::from_secs(8), async {
            let (_, raft) = tokio::join!(self.peer_play.shutdown(), self.raft.shutdown());
            raft.unwrap();
        })
        .await
        .expect("member shutdown timed out");
        self.rooms.set_finish_handler(Arc::new(|_, _| {}));
    }
}

fn install_finish_handler(rooms: &Rooms, peers: &PeerPlay) {
    let outbox = peers.clone();
    rooms.set_finish_handler(Arc::new(move |id, result| {
        assert!(outbox.finish(id, result).unwrap());
    }));
}

fn node(cluster: &[Option<Member>], index: usize) -> &Member {
    cluster[index].as_ref().expect("member is online")
}

async fn elected(cluster: &[Option<Member>], minimum_term: u64) -> (usize, u64) {
    let election = timeout(Duration::from_secs(12), async {
        loop {
            for (index, member) in cluster.iter().enumerate() {
                let Some(member) = member else { continue };
                let metrics = member.raft.metrics();
                if metrics.current_term >= minimum_term
                    && metrics.state.is_leader()
                    && metrics.current_leader == Some(metrics.id)
                    && member.raft.read().await.is_ok()
                {
                    assert_eq!(metrics.membership_config.voter_ids().count(), 3);
                    assert!(
                        index < 2,
                        "home voters should lead while test host is not a contender"
                    );
                    return (index, metrics.current_term);
                }
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
    election.unwrap_or_else(|_| {
        let metrics: Vec<_> = cluster
            .iter()
            .map(|member| {
                member
                    .as_ref()
                    .map(|member| member.raft.metrics().to_string())
            })
            .collect();
        panic!("quorum did not elect a home leader in term {minimum_term}; {metrics:?}")
    })
}

async fn wait_replication(cluster: &[Option<Member>], leader: usize) {
    let applied = node(cluster, leader)
        .raft
        .metrics()
        .last_applied
        .expect("leader applied a log")
        .index;
    timeout(Duration::from_secs(5), async {
        loop {
            if cluster.iter().flatten().all(|member| {
                member
                    .raft
                    .metrics()
                    .last_applied
                    .is_some_and(|log| log.index >= applied)
            }) {
                return;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("all voters did not apply the pre-failover log");
    let voter_ids: Vec<_> = cluster
        .iter()
        .flatten()
        .map(|member| member.raft.metrics().id)
        .collect();
    for (index, member) in cluster.iter().enumerate() {
        let Some(member) = member else { continue };
        let metrics = member.raft.metrics();
        assert_eq!(
            metrics.membership_config.voter_ids().collect::<Vec<_>>(),
            voter_ids
        );
        assert_eq!(metrics.state.is_leader(), index == leader);
    }
}

async fn recover<'a>(
    cluster: &mut [Option<Member>],
    root: &Path,
    config: FederationConfig,
    index: usize,
    host: Uuid,
    sessions: impl Iterator<Item = (&'a Uuid, &'a mut Value)>,
) {
    assert!(cluster[index].is_none());
    let member = Member::start(root, index, config, None, host).await;
    wait_pool(&member, |_| true).await;
    for (player, token) in sessions {
        let resumed = rpc(
            &member.rpc,
            RpcMethod::StartSessionForPlayer.as_str(),
            (&token,),
        )
        .await;
        assert_eq!(resumed["returnValue"]["playerUUID"], player.to_string());
        *token = resumed["sessionToken"].clone();
    }
    cluster[index] = Some(member);
}

async fn wait_pool(member: &Member, condition: impl Fn(&Pool) -> bool) -> Pool {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(pool) = member.raft.read().await
                && condition(&pool)
            {
                return pool;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("committed pool condition timed out")
}

async fn echo_clock(socket: &mut TcpStream, cipher: &MatchCipher, value: f32) {
    let mut body = [0; 6];
    body[..4].copy_from_slice(&value.to_be_bytes());
    socket
        .write_all(
            &cipher
                .encode(&Message::known(halcyon_protocol::Opcode::ClockSync, body))
                .unwrap(),
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(4), async {
        loop {
            let len = socket.read_u16().await.unwrap();
            let mut packet = vec![0; len as usize];
            socket.read_exact(&mut packet).await.unwrap();
            let m = cipher.decode(&packet).unwrap();
            if m.is(halcyon_protocol::Opcode::ClockSync) && m.body == body {
                break;
            }
        }
    })
    .await
    .expect("established game socket did not answer after election");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
async fn party_game_survives_two_home_elections_and_replays_result_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, listeners) = pool::configs(tmp.path());
    let host_id = cfg[2].node_id;
    let mut cluster = Vec::new();
    for (i, (config, listener)) in cfg.iter().zip(listeners).enumerate() {
        cluster.push(Some(
            Member::start(tmp.path(), i, config.clone(), Some(listener), host_id).await,
        ));
    }
    let (first_leader, first_term) = elected(&cluster, 1).await;
    wait_replication(&cluster, first_leader).await;
    let homes = [0, 0, 1];
    let mut tokens = Vec::new();
    let mut players = Vec::new();
    for home in homes {
        let home = &node(&cluster, home).rpc;
        let guest = rpc(
            home,
            RpcMethod::CreateGuestPlayer.as_str(),
            android_guest("device", "0"),
        )
        .await;
        let session = rpc(
            home,
            RpcMethod::StartSessionForPlayer.as_str(),
            (&guest["returnValue"]["playerUUID"],),
        )
        .await;
        players.push(
            serde_json::from_value::<Uuid>(session["returnValue"]["playerUUID"].clone()).unwrap(),
        );
        tokens.push(session["sessionToken"].clone());
    }
    let party = rpc(
        &node(&cluster, homes[0]).rpc,
        RpcMethod::CreateParty.as_str(),
        (
            &tokens[0],
            PartyQueue {
                party_queue_mode: "5v5_pvp_casual",
            },
        ),
    )
    .await;
    let party_id = party["returnValue"]["partyUUID"].clone();
    rpc(
        &node(&cluster, homes[0]).rpc,
        RpcMethod::PartyInviteSend.as_str(),
        (
            &tokens[0],
            PartyMember {
                player_uuid: players[1],
            },
        ),
    )
    .await;
    let invite = rpc(
        &node(&cluster, homes[1]).rpc,
        RpcMethod::QueryPartyInvites.as_str(),
        (&tokens[1],),
    )
    .await;
    assert_eq!(
        invite["returnValue"]["pendingPartyInvites"][0]["groupId"],
        party_id
    );
    rpc(
        &node(&cluster, homes[1]).rpc,
        RpcMethod::PartyInviteConfirm.as_str(),
        (
            &tokens[1],
            PartyInvite {
                party_uuid: serde_json::from_value(party_id.clone()).unwrap(),
            },
        ),
    )
    .await;
    for i in [0, 2] {
        rpc(
            &node(&cluster, homes[i]).rpc,
            RpcMethod::JoinLobby.as_str(),
            (
                &tokens[i],
                LobbyJoin {
                    lobby: "5v5_pvp_casual",
                },
                "147219",
            ),
        )
        .await;
    }
    let sampled = wait_pool(node(&cluster, first_leader), |pool| {
        pool.tickets().len() == 2
    })
    .await;
    for entry in sampled.tickets().values() {
        let ticket = &entry.ticket;
        assert_eq!(ticket.queue.name, "5v5_pvp_casual");
        assert_eq!(ticket.latency_ms[&ticket.home], 0);
        assert_eq!(
            ticket.latency_ms.len(),
            3,
            "unexpected measured voters {:?}",
            ticket.latency_ms
        );
        assert!((1..=ticket.max_latency_ms).contains(&ticket.latency_ms[&host_id]));
    }
    for (home, token) in homes.iter().zip(&tokens) {
        state(
            &node(&cluster, *home).rpc,
            token,
            LobbyState::MatchedPartners,
        )
        .await;
    }
    rpc(
        &node(&cluster, homes[0]).rpc,
        RpcMethod::AcceptMatch.as_str(),
        (&tokens[0],),
    )
    .await;
    rpc(
        &node(&cluster, homes[2]).rpc,
        RpcMethod::AcceptMatch.as_str(),
        (&tokens[2],),
    )
    .await;
    let snapshot = wait_pool(node(&cluster, first_leader), |pool| {
        pool.allocations()
            .values()
            .any(|a| a.phase == Phase::Preparing && a.endpoint.is_some() && a.accepted.len() == 1)
    })
    .await;
    let active = snapshot
        .allocations()
        .values()
        .find(|a| a.tickets.len() == 2)
        .unwrap();
    assert_eq!(
        active.accepted.len(),
        1,
        "captain's confirmation cannot accept the party ticket"
    );
    let roster = active
        .tickets
        .iter()
        .map(|ticket| &snapshot.tickets()[&ticket.id].ticket.players);
    assert!(
        roster
            .into_iter()
            .any(|players_in_ticket| players_in_ticket == &players[..2])
    );
    let allocation = active.id;
    assert_eq!(active.host, host_id);
    let initial_created = node(&cluster, 2).rooms.detail(allocation).unwrap()["createdAt"].clone();
    wait_replication(&cluster, first_leader).await;
    cluster[first_leader].take().unwrap().stop().await;
    assert!(TcpStream::connect(cfg[first_leader].listen).await.is_err());
    let (second_leader, second_term) = elected(&cluster, first_term + 1).await;
    assert_ne!(second_leader, first_leader);
    let remote = wait_pool(node(&cluster, second_leader), |pool| {
        pool.allocations()
            .get(&allocation)
            .is_some_and(|a| a.phase == Phase::Preparing && a.accepted.len() == 1)
    })
    .await;
    assert_eq!(remote.allocations().len(), 1);
    recover(
        &mut cluster,
        tmp.path(),
        cfg[first_leader].clone(),
        first_leader,
        host_id,
        players
            .iter()
            .zip(&mut tokens)
            .zip(homes)
            .filter(|(_, home)| *home == first_leader)
            .map(|(session, _)| session),
    )
    .await;
    assert_eq!(
        rpc_result(
            &node(&cluster, homes[1]).rpc,
            RpcMethod::NotifyExitPostMatch.as_str(),
            (&tokens[1],),
        )
        .await["code"],
        -2,
    );
    rpc(
        &node(&cluster, homes[1]).rpc,
        RpcMethod::AcceptMatch.as_str(),
        (&tokens[1],),
    )
    .await;
    let a = state(
        &node(&cluster, homes[0]).rpc,
        &tokens[0],
        LobbyState::Playing,
    )
    .await;
    let b = state(
        &node(&cluster, homes[2]).rpc,
        &tokens[2],
        LobbyState::Playing,
    )
    .await;
    let party_member = state(
        &node(&cluster, homes[1]).rpc,
        &tokens[1],
        LobbyState::Playing,
    )
    .await;
    assert_eq!(a["matchId"], party_member["matchId"]);
    assert_eq!(a["matchId"], b["matchId"]);
    assert_eq!(a["port"], b["port"]);
    assert_eq!(a["host"], b["host"]);
    let id: Uuid = a["matchId"].as_str().unwrap().parse().unwrap();
    let addr = format!("{}:{}", a["host"].as_str().unwrap(), a["port"]);
    assert_eq!(id, allocation);
    let room = node(&cluster, 2).rooms.detail(id).unwrap();
    assert_eq!(room["createdAt"], initial_created);
    let side = |player: Uuid| {
        room["participants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|seat| seat["playerId"] == player.to_string())
            .and_then(|seat| seat["team"].as_u64())
            .unwrap()
    };
    assert_eq!(side(players[0]), side(players[1]));
    assert_ne!(side(players[0]), side(players[2]));
    let cipher = MatchCipher::new(&id.to_string());
    let mut controls = Vec::new();
    for player in &players {
        let mut c = login(&addr, *player, &cipher).await;
        assert_casual_mode(
            &until(&mut c, &cipher, wire_opcode::MatchSettings).await,
            32,
        );
        assert_casual_mode(
            &until(&mut c, &cipher, wire_opcode::DraftModeAnnouncement).await,
            4,
        );
        until(&mut c, &cipher, wire_opcode::DraftRosterFull).await;
        c.write_all(
            &cipher
                .encode(&Message::new(wire_opcode::DraftReadyAccept, [0; 6]))
                .unwrap(),
        )
        .await
        .unwrap();
        until(&mut c, &cipher, wire_opcode::DraftReadyAccept).await;
        controls.push(c);
    }
    let mut games = Vec::new();
    for player in &players {
        let mut g = login(&addr, *player, &cipher).await;
        assert_casual_mode(
            &until(&mut g, &cipher, wire_opcode::MatchSettings).await,
            32,
        );
        assert_casual_mode(&until(&mut g, &cipher, wire_opcode::SceneSettings).await, 0);
        until(&mut g, &cipher, wire_opcode::HeroSpawn).await;
        games.push(g);
    }
    games[0]
        .write_all(&cipher.encode(&Message::movement(4., 0.)).unwrap())
        .await
        .unwrap();
    until(&mut games[0], &cipher, wire_opcode::MoveToCorrection).await;
    assert_eq!(
        node(&cluster, 2).rooms.detail(id).unwrap()["phase"],
        "running"
    );
    assert_eq!(
        node(&cluster, 0).rooms.active_rooms() + node(&cluster, 1).rooms.active_rooms(),
        0
    );

    wait_replication(&cluster, second_leader).await;
    cluster[second_leader].take().unwrap().stop().await;
    assert!(TcpStream::connect(cfg[second_leader].listen).await.is_err());
    let (third_leader, third_term) = elected(&cluster, second_term + 1).await;
    assert_eq!(third_leader, first_leader);
    assert!(third_term > second_term);
    let active = wait_pool(node(&cluster, third_leader), |pool| {
        pool.allocations()[&id].phase == Phase::Ready
    })
    .await;
    assert_eq!(active.allocations().len(), 1);
    assert_eq!(
        node(&cluster, 2).rooms.detail(id).unwrap()["createdAt"],
        initial_created
    );
    for (index, (control, game)) in controls.iter_mut().zip(&mut games).enumerate() {
        echo_clock(control, &cipher, 300. + index as f32).await;
        echo_clock(game, &cipher, 400. + index as f32).await;
    }
    recover(
        &mut cluster,
        tmp.path(),
        cfg[second_leader].clone(),
        second_leader,
        host_id,
        players
            .iter()
            .zip(&mut tokens)
            .zip(homes)
            .filter(|(_, home)| *home == second_leader)
            .map(|(session, _)| session),
    )
    .await;

    for (index, token) in tokens.iter().enumerate() {
        let home = &node(&cluster, homes[index]).rpc;
        for method in [RpcMethod::ExitLobby, RpcMethod::Update] {
            let snapshot = rpc(home, method.as_str(), (token,)).await;
            for field in ["state", "matchId", "host", "port", "site"] {
                assert_eq!(
                    snapshot["returnValue"][field], a[field],
                    "{method:?} changed {field} after recovery"
                );
            }
        }
    }

    let viewer_home = &node(&cluster, homes[0]).rpc;
    rpc(
        viewer_home,
        RpcMethod::RenamePlayerHandle.as_str(),
        (&tokens[0], "HarborCaptain"),
    )
    .await;
    let guest = rpc(
        viewer_home,
        RpcMethod::CreateGuestPlayer.as_str(),
        android_guest("device", "0"),
    )
    .await;
    let viewer = rpc(
        viewer_home,
        RpcMethod::StartSessionForPlayer.as_str(),
        (&guest["returnValue"]["playerUUID"],),
    )
    .await;
    let viewer_id: Uuid =
        serde_json::from_value(viewer["returnValue"]["playerUUID"].clone()).unwrap();
    let viewer_token = &viewer["sessionToken"];
    let denied = rpc_result(
        viewer_home,
        RpcMethod::SpectateFriend.as_str(),
        (&viewer_token, &players[0]),
    )
    .await;
    assert_ne!(
        denied["code"], 0,
        "a local spectator needs a confirmed friendship"
    );
    let wrong_home = node(&cluster, 1)
        .raft
        .observer_request(
            host_id,
            ObserverRequest {
                room: id,
                request: Uuid::new_v4(),
                viewer: viewer_id,
                target: players[0],
                revoke: false,
            },
        )
        .await;
    assert!(
        wrong_home.is_err(),
        "a member cannot vouch for a target on another home"
    );

    rpc(
        viewer_home,
        "friendRequestIssueByHandle",
        (&viewer_token, "HarborCaptain"),
    )
    .await;
    rpc(
        viewer_home,
        RpcMethod::FriendRequestConfirm.as_str(),
        (&tokens[0], &viewer_id),
    )
    .await;
    let grant = rpc(
        viewer_home,
        RpcMethod::SpectateFriend.as_str(),
        (&viewer_token, &players[0]),
    )
    .await;
    let observation = &grant["returnValue"];
    assert_eq!(observation["state"], "spectating");
    assert_eq!(observation["matchId"], id.to_string());
    let grant_id: Uuid = serde_json::from_value(observation["spectatorId"].clone()).unwrap();
    let observer_address = format!(
        "{}:{}",
        observation["host"].as_str().unwrap(),
        observation["port"]
    );
    assert_ne!(observer_address, addr);
    let home = node(&cluster, homes[0]);
    let claim = home
        .app
        .pooled_spectators(home.peer_config.pool_id)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.viewer == viewer_id)
        .unwrap();
    let candidate = halcyon_federation::ObserverExitCandidate {
        binding: ObserverRequest {
            room: id,
            request: claim.request,
            viewer: viewer_id,
            target: players[0],
            revoke: false,
        },
        grant: grant_id,
    };
    assert!(
        home.raft
            .observer_exited(host_id, &[candidate])
            .await
            .unwrap()
            .is_empty()
    );
    let mut viewing = login(&observer_address, grant_id, &cipher).await;
    until(&mut viewing, &cipher, wire_opcode::DraftRosterFull).await;
    let occupied = rpc_result(
        viewer_home,
        RpcMethod::JoinLobby.as_str(),
        (
            &viewer_token,
            LobbyJoin {
                lobby: "5v5_casual",
            },
        ),
    )
    .await;
    assert_ne!(
        occupied["code"], 0,
        "an active observer holds an exclusive home claim"
    );
    viewing
        .write_all(
            &cipher
                .encode(&Message::new(wire_opcode::SpectatorExitMatchRequest, [0]))
                .unwrap(),
        )
        .await
        .unwrap();
    state(viewer_home, viewer_token, LobbyState::Menus).await;
    timeout(Duration::from_secs(3), async {
        let mut bytes = [0; 4096];
        while viewing.read(&mut bytes).await.unwrap_or(0) != 0 {}
    })
    .await
    .expect("remote host did not revoke the observer stream");
    assert_eq!(
        spectator_exit_count(&node(&cluster, homes[0]).path, viewer_id),
        1
    );
    let wrong_grant = halcyon_federation::ObserverExitCandidate {
        grant: Uuid::new_v4(),
        ..candidate
    };
    let wrong_request = halcyon_federation::ObserverExitCandidate {
        binding: ObserverRequest {
            request: Uuid::new_v4(),
            ..candidate.binding
        },
        ..candidate
    };
    assert_eq!(
        home.raft
            .observer_exited(host_id, &[wrong_request, wrong_grant, candidate])
            .await
            .unwrap(),
        [claim.request]
    );
    assert!(
        node(&cluster, 2)
            .raft
            .observer_exited(host_id, &[candidate])
            .await
            .unwrap()
            .is_empty()
    );
    let renewed = rpc(
        viewer_home,
        RpcMethod::SpectateFriend.as_str(),
        (&viewer_token, &players[0]),
    )
    .await;
    assert_eq!(renewed["returnValue"]["state"], "spectating");
    assert_ne!(renewed["returnValue"]["spectatorId"], grant_id.to_string());
    rpc(viewer_home, "setPresenceInvisibility", (&tokens[0], true)).await;
    state(viewer_home, viewer_token, LobbyState::Menus).await;
    let hidden = rpc_result(
        viewer_home,
        RpcMethod::SpectateFriend.as_str(),
        (&viewer_token, &players[0]),
    )
    .await;
    assert_ne!(hidden["code"], 0);
    rpc(viewer_home, "setPresenceInvisibility", (&tokens[0], false)).await;
    let reap = rpc(
        viewer_home,
        RpcMethod::SpectateFriend.as_str(),
        (&viewer_token, &players[0]),
    )
    .await;
    assert_eq!(reap["returnValue"]["state"], "spectating");

    // Finish with the worker offline, then rebuild it from the same host journal.
    let gs = cluster[2].as_mut().unwrap();
    timeout(Duration::from_secs(8), gs.peer_play.shutdown())
        .await
        .unwrap();
    gs.rooms
        .terminate(id, "integration-test", "settlement outbox replay")
        .unwrap();
    let outbox = timeout(Duration::from_secs(4), async {
        loop {
            let row: (Option<String>, bool) = rusqlite::Connection::open(&gs.peer_config.database)
                .unwrap()
                .query_row(
                    "SELECT result,delivered FROM hosted WHERE id=?",
                    [id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            if let (Some(result), false) = row {
                break serde_json::from_str::<Value>(&result).unwrap();
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("host never stored an undelivered result");
    assert_eq!(outbox["reason"], "admin_terminated");
    assert!(
        gs.raft.read().await.unwrap().allocations()[&id]
            .result
            .is_none()
    );

    cluster[2] = Some(cluster[2].take().unwrap().reopen_worker(2));
    for (p, home) in homes.iter().enumerate() {
        let member = node(&cluster, *home);
        state(&member.rpc, &tokens[p], LobbyState::PostMatch).await;
        rpc(
            &member.rpc,
            RpcMethod::NotifyExitPostMatch.as_str(),
            (&tokens[p],),
        )
        .await;
        state(&member.rpc, &tokens[p], LobbyState::Menus).await;
        let db = rusqlite::Connection::open(&member.path).unwrap();
        let recorded: String = db.query_row(
            "SELECT json_extract(body,'$.result') FROM events WHERE player=?1 AND json_extract(body,'$.type')='match_finished' AND json_extract(body,'$.matchId')=?2",
            [players[p].to_string(), id.to_string()], |row| row.get(0),
        ).unwrap();
        let recorded: Value = serde_json::from_str(&recorded).unwrap();
        assert_eq!(recorded, outbox);
        let row = &recorded["players"][players[p].to_string()];
        assert_eq!(row["team"], side(players[p]));
        assert!(row["damageToHeroes"].is_number() && row["laneLastHits"].is_number());
        assert!(row.get("netWorthAtFive").is_none());
        let applied: u64=db.query_row(
            "SELECT count(*) FROM events WHERE player=?1 AND json_extract(body,'$.type')='match_finished'
               AND json_extract(body,'$.matchId')=?2",
            [players[p].to_string(),id.to_string()],|row|row.get(0),
        ).unwrap();
        assert_eq!(
            applied, 1,
            "exactly one settlement was applied for each player"
        );
    }
    state(
        &node(&cluster, homes[0]).rpc,
        viewer_token,
        LobbyState::Menus,
    )
    .await;
    let host = node(&cluster, 2);
    let pool = wait_pool(host, |state| {
        state.allocations()[&id].phase == Phase::Finished
    })
    .await;
    assert_eq!(pool.allocations().len(), 1);
    assert_eq!(pool.allocations()[&id].result.as_ref(), Some(&outbox));
    assert_eq!(pool.allocations()[&id].host, host_id);
    assert_eq!(host.rooms.list().len(), 1);
    timeout(Duration::from_secs(4), async {
        let journal = rusqlite::Connection::open(&host.peer_config.database).unwrap();
        loop {
            let delivered: u64 = journal
                .query_row("SELECT count(*) FROM hosted WHERE delivered=1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert!(delivered <= 1);
            if delivered == 1 {
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("outbox delivery was never acknowledged");
    for node in cluster.into_iter().flatten() {
        node.stop().await;
    }
}

fn frozen_ticket(journal: &Path, ticket: Uuid) -> Ticket {
    let body: String = rusqlite::Connection::open(journal)
        .unwrap()
        .query_row(
            "SELECT payload FROM enqueue_payloads WHERE id=?",
            [ticket.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&body).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
async fn enqueue_freezes_before_quorum_and_resumes_with_the_same_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, listeners) = pool::configs(tmp.path());
    let host = cfg[2].node_id;
    let mut cluster = Vec::new();
    for (i, (config, listener)) in cfg.iter().zip(listeners).enumerate() {
        cluster.push(Some(
            Member::start(tmp.path(), i, config.clone(), Some(listener), host).await,
        ));
    }
    let (leader, term) = elected(&cluster, 1).await;
    wait_replication(&cluster, leader).await;

    let mut home = cluster[0].take().unwrap();
    home.peer_play.shutdown().await;
    let explicit = BTreeMap::from([(host, 23)]);
    home.peer_config.peer_latency_ms = explicit.clone();
    home.peer_config.max_latency_ms = 75;
    let home = home.reopen_worker(0);
    let (other, transient_host) = (cluster[1].take().unwrap(), cluster[2].take().unwrap());
    tokio::join!(other.stop(), transient_host.stop());
    assert!(TcpStream::connect(cfg[1].listen).await.is_err());
    assert!(TcpStream::connect(cfg[2].listen).await.is_err());

    let guest = home.app.create_guest("Queued".into()).await.unwrap();
    let token = &guest.session_token;
    let enqueue = timeout(
        Duration::from_secs(7),
        home.peer_play.join_party_with_site_report(
            token,
            "5v5_bots_coop".into(),
            3,
            Some(halcyon_platform::BotDifficulty::VeryHard),
            BTreeMap::from([(host, 41), (Uuid::new_v4(), 1)]),
        ),
    )
    .await
    .expect("enqueue has a bounded deadline");
    assert!(enqueue.is_err(), "a single voter cannot commit");
    let intent = home.app.federated_intent(token).await.unwrap().unwrap();
    let id = intent.ticket;
    assert!(!intent.pre_freeze);
    let expected = frozen_ticket(&home.peer_config.database, id);
    assert_eq!(expected.latency_ms, BTreeMap::from([(host, 41)]));
    assert_eq!(intent.reported_ms[&host], 41);
    assert_eq!(expected.max_latency_ms, 75);
    assert_eq!(expected.players, [guest.player_id]);
    assert_eq!(expected.queue.name, "5v5_bots_coop");
    assert_eq!(
        expected.queue.rules_digest,
        halcyon_platform::BotDifficulty::VeryHard.rules_digest(&home.peer_config.rules_digest)
    );
    assert_eq!(
        serde_json::to_value(&expected.queue).unwrap(),
        serde_json::to_value(QueueVariant {
            name: "5v5_bots_coop",
            build: 147219,
            seats: 3,
            rules_digest: &expected.queue.rules_digest
        })
        .unwrap(),
        "replicated queue keeps the existing field layout"
    );
    home.stop().await;

    // Restore a majority from disk with auto RTT and different local policy.
    cluster[0] = Some(Member::start(tmp.path(), 0, cfg[0].clone(), None, host).await);
    assert!(node(&cluster, 0).peer_config.peer_latency_ms.is_empty());
    cluster[1] = Some(Member::start(tmp.path(), 1, cfg[1].clone(), None, host).await);
    cluster[2] = Some(Member::start(tmp.path(), 2, cfg[2].clone(), None, host).await);
    let (leader, _) = elected(&cluster, term).await;
    let committed = wait_pool(node(&cluster, leader), |pool| {
        pool.tickets().contains_key(&id)
    })
    .await;
    assert_eq!(committed.tickets().len(), 1);
    assert_eq!(committed.tickets()[&id].ticket, expected);
    let home = node(&cluster, 0);
    wait_pool(home, |pool| pool.tickets().contains_key(&id)).await;
    home.peer_play
        .join_party_with_difficulty(
            token,
            "5v5_bots_coop".into(),
            3,
            Some(halcyon_platform::BotDifficulty::VeryHard),
        )
        .await
        .unwrap();
    assert_eq!(frozen_ticket(&home.peer_config.database, id), expected);

    // Simulate upgrading a persisted committed intent from before enqueue payload snapshots.
    let home = cluster[0].take().unwrap();
    home.peer_play.shutdown().await;
    rusqlite::Connection::open(&home.path)
        .unwrap()
        .execute(
            "UPDATE federated_queue SET enqueue_schema=0 WHERE ticket=?",
            [id.to_string()],
        )
        .unwrap();
    rusqlite::Connection::open(&home.peer_config.database)
        .unwrap()
        .execute("DELETE FROM enqueue_payloads WHERE id=?", [id.to_string()])
        .unwrap();
    cluster[0] = Some(home.reopen_worker(0));
    let recovered = node(&cluster, 0);
    assert!(
        recovered
            .app
            .federated_intent(token)
            .await
            .unwrap()
            .unwrap()
            .pre_freeze
    );
    recovered.peer_play.leave(token).await.unwrap();
    assert!(
        recovered
            .app
            .federated_intent(token)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(frozen_ticket(&recovered.peer_config.database, id), expected);
    let pool = wait_pool(recovered, |pool| {
        pool.tickets()[&id].phase == TicketPhase::Closed
    })
    .await;
    assert_eq!(pool.tickets().len(), 1);
    assert_eq!(pool.tickets()[&id].ticket, expected);
    let home = node(&cluster, 0);
    let guest = rpc(
        &home.rpc,
        RpcMethod::CreateGuestPlayer.as_str(),
        android_guest("device", "0"),
    )
    .await;
    let session = rpc(
        &home.rpc,
        RpcMethod::StartSessionForPlayer.as_str(),
        (&guest["returnValue"]["playerUUID"],),
    )
    .await;
    let ce_token = &session["sessionToken"];
    rpc(
        &home.rpc,
        RpcMethod::JoinLobby.as_str(),
        (
            &ce_token,
            LobbyDifficulty {
                lobby: "5v5_bots_solo",
                difficulty: "very_easy",
            },
            "147219",
        ),
    )
    .await;
    let playing = state(&home.rpc, ce_token, LobbyState::Playing).await;
    let room_id: Uuid = serde_json::from_value(playing["matchId"].clone()).unwrap();
    let room = node(&cluster, 2).rooms.detail(room_id).unwrap();
    assert_eq!(room["queue"], "5v5_bots_solo");
    assert_eq!(room["difficulty"], "very_easy");
    for member in cluster.into_iter().flatten() {
        member.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn local_friend_spectates_read_only_and_revokes_on_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("spectator.sqlite");
    let rooms = Rooms::new(Ipv4Addr::LOCALHOST.into(), "127.0.0.1".into(), 1, None);
    let app = AppState::open(
        PlatformConfig {
            database_path: path.clone(),
            public_address: "localhost:8443".into(),
            seats_per_match: 1,
        },
        Arc::new(rooms.clone()),
    )
    .unwrap();
    let platform = Platform::new(
        app.clone(),
        CeConfig {
            authority: "localhost:8443".into(),
            notify_authority: "localhost:2112".into(),
        },
        &[73; 32],
        &path,
        None,
    )
    .unwrap();
    let rpc_router = platform.rpc();
    let mut sessions = Vec::new();
    for name in ["Operator", "Watcher"] {
        let guest = rpc(
            &rpc_router,
            RpcMethod::CreateGuestPlayer.as_str(),
            android_guest("device", "0"),
        )
        .await;
        let session = rpc(
            &rpc_router,
            RpcMethod::StartSessionForPlayer.as_str(),
            (&guest["returnValue"]["playerUUID"],),
        )
        .await;
        rpc(
            &rpc_router,
            RpcMethod::RenamePlayerHandle.as_str(),
            (&session["sessionToken"], &name),
        )
        .await;
        sessions.push(session);
    }
    let player = &sessions[0]["sessionToken"];
    let watcher = &sessions[1]["sessionToken"];
    let player_id: Uuid =
        serde_json::from_value(sessions[0]["returnValue"]["playerUUID"].clone()).unwrap();
    let watcher_id: Uuid =
        serde_json::from_value(sessions[1]["returnValue"]["playerUUID"].clone()).unwrap();
    rpc(
        &rpc_router,
        RpcMethod::JoinLobby.as_str(),
        (
            &player,
            LobbyDifficulty {
                lobby: "5v5_bots_solo",
                difficulty: "hard",
            },
        ),
    )
    .await;
    rpc(&rpc_router, RpcMethod::AcceptMatch.as_str(), (&player,)).await;
    let playing = state(&rpc_router, player, LobbyState::Playing).await;
    let id: Uuid = serde_json::from_value(playing["matchId"].clone()).unwrap();
    let room = rooms.detail(id).unwrap();
    assert_eq!(room["queue"], "5v5_bots_solo");
    assert_eq!(room["difficulty"], "hard");
    let addr = format!("{}:{}", playing["host"].as_str().unwrap(), playing["port"]);
    let cipher = MatchCipher::new(&id.to_string());
    let mut control = login(&addr, player_id, &cipher).await;
    until(&mut control, &cipher, wire_opcode::DraftRosterFull).await;
    control
        .write_all(
            &cipher
                .encode(&Message::new(wire_opcode::DraftReadyAccept, [0; 6]))
                .unwrap(),
        )
        .await
        .unwrap();
    until(&mut control, &cipher, wire_opcode::DraftReadyAccept).await;
    let mut game = login(&addr, player_id, &cipher).await;
    until(&mut game, &cipher, wire_opcode::HeroSpawn).await;

    let denied = rpc_result(
        &rpc_router,
        RpcMethod::SpectateFriend.as_str(),
        (&watcher, &player_id),
    )
    .await;
    assert_ne!(denied["code"], 0);
    rpc(
        &rpc_router,
        "friendRequestIssueByHandle",
        (&watcher, "Operator"),
    )
    .await;
    rpc(
        &rpc_router,
        RpcMethod::FriendRequestConfirm.as_str(),
        (&player, &watcher_id),
    )
    .await;
    rpc(&rpc_router, "setPresenceInvisibility", (&player, true)).await;
    let hidden = rpc_result(
        &rpc_router,
        RpcMethod::SpectateFriend.as_str(),
        (&watcher, &player_id),
    )
    .await;
    assert_ne!(hidden["code"], 0);
    rpc(&rpc_router, "setPresenceInvisibility", (&player, false)).await;
    let response = rpc(
        &rpc_router,
        RpcMethod::SpectateFriend.as_str(),
        (
            &watcher,
            FriendSelection {
                friend_uuid: player_id,
            },
        ),
    )
    .await;
    let value = response["returnValue"].clone();
    assert_eq!(value["state"], "spectating");
    assert_eq!(value["matchId"], id.to_string());
    let credential: Uuid = serde_json::from_value(value["spectatorId"].clone()).unwrap();
    assert_ne!(credential, watcher_id);
    let spectator_addr = format!("{}:{}", value["host"].as_str().unwrap(), value["port"]);
    assert_ne!(spectator_addr, addr);
    let mut viewing = login(&spectator_addr, credential, &cipher).await;
    until(&mut viewing, &cipher, wire_opcode::DraftRosterFull).await;
    let in_use = rpc_result(
        &rpc_router,
        RpcMethod::JoinLobby.as_str(),
        (
            &watcher,
            LobbyJoin {
                lobby: "5v5_casual",
            },
        ),
    )
    .await;
    assert_ne!(in_use["code"], 0);
    let fallback = value["notifyFallbackUrl"].as_str().unwrap();
    let uri: axum::http::Uri = fallback.parse().unwrap();
    let poll = platform
        .notifications()
        .oneshot(Request::get(uri.path()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let notification: Value =
        serde_json::from_slice(&to_bytes(poll.into_body(), 1 << 20).await.unwrap()).unwrap();
    let cursor: Uuid = serde_json::from_value(notification["tag"].clone()).unwrap();
    assert_eq!(
        notification["text"]["states"]["transition"],
        cursor.as_u128().to_string()
    );
    assert_eq!(notification["text"]["counts"]["transition"], 0);
    assert!(notification["text"]["states"].get("state").is_none());
    assert!(notification["text"]["states"].get("spectatorId").is_none());
    let other = halcyon_platform::MatchHost::spectate(&rooms, id, Uuid::new_v4()).unwrap();
    let mut other_stream = login(&other.address, other.spectator_id, &cipher).await;
    until(&mut other_stream, &cipher, wire_opcode::DraftRosterFull).await;
    // An invalid payload closes only its socket; its grant retains reconnect grace.
    viewing
        .write_all(
            &cipher
                .encode(&Message::new(wire_opcode::SpectatorExitMatchRequest, [1]))
                .unwrap(),
        )
        .await
        .unwrap();
    let mut drained = [0; 4096];
    timeout(Duration::from_secs(3), async {
        while viewing.read(&mut drained).await.unwrap_or(0) != 0 {}
    })
    .await
    .unwrap();
    state(&rpc_router, watcher, LobbyState::Spectating).await;
    let mut viewing = login(&spectator_addr, credential, &cipher).await;
    until(&mut viewing, &cipher, wire_opcode::DraftRosterFull).await;
    viewing
        .write_all(
            &cipher
                .encode(&Message::new(wire_opcode::SpectatorExitMatchRequest, [0]))
                .unwrap(),
        )
        .await
        .unwrap();
    state(&rpc_router, watcher, LobbyState::Menus).await;
    let exited = rpc(
        &rpc_router,
        RpcMethod::SpectatorExitMatch.as_str(),
        (&watcher,),
    )
    .await;
    assert_eq!(exited["returnValue"]["handle"], "Watcher");
    state(&rpc_router, watcher, LobbyState::Menus).await;
    timeout(Duration::from_secs(2), async {
        let mut bytes = [0; 4096];
        while viewing.read(&mut bytes).await.unwrap_or(0) != 0 {}
    })
    .await
    .unwrap();
    assert_eq!(spectator_exit_count(&path, watcher_id), 1);
    let next = rpc(
        &rpc_router,
        RpcMethod::SpectateFriend.as_str(),
        (&watcher, &player_id),
    )
    .await;
    // This old credential fails at the other observer's still-live endpoint.
    let mut old = login(&other.address, credential, &cipher).await;
    assert!(
        timeout(Duration::from_secs(2), old.read_u16())
            .await
            .unwrap()
            .is_err()
    );
    until(&mut other_stream, &cipher, wire_opcode::DraftRosterFull).await;
    assert_ne!(next["returnValue"]["spectatorId"], credential.to_string());
    assert_eq!(rooms.detail(id).unwrap()["phase"], "running");
    let route = format!("/api/v1/matches/{id}/actions");
    let router = platform.public_api();
    for (token, name, expected) in [
        (player, "LocalOperator", axum::http::StatusCode::OK),
        (watcher, "LocalViewer", axum::http::StatusCode::CONFLICT),
    ] {
        let secret = Uuid::new_v4().to_string();
        rpc(
            &rpc_router,
            RpcMethod::LinkAccount.as_str(),
            (token, name, &secret),
        )
        .await;
        let guest = app.login_account(name, secret).await.unwrap();
        let context = rest(
            &router,
            "GET",
            &route,
            Some(&guest.session_token),
            Value::Null,
            expected,
        )
        .await;
        if expected == axum::http::StatusCode::OK {
            assert_eq!(context["nextSequence"], 1);
        }
    }
}

#[path = "../support/process_pool.rs"]
mod process_pool;

async fn rest(
    router: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Value,
    expected: axum::http::StatusCode,
) -> Value {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json");
    if let Some(token) = token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    let res = router
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), expected, "{method} {uri}");
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn public_and_ce_players_share_a_pool_and_cross_home_match_chat() {
    use axum::http::StatusCode;
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, listeners) = pool::configs(tmp.path());
    let host = cfg[2].node_id;
    let mut cluster = Vec::new();
    for (i, (config, listener)) in cfg.into_iter().zip(listeners).enumerate() {
        cluster.push(Some(
            Member::start(tmp.path(), i, config, Some(listener), host).await,
        ));
    }
    let (leader, _) = elected(&cluster, 1).await;
    wait_replication(&cluster, leader).await;
    let a = &node(&cluster, 0).rpc;
    let b = &node(&cluster, 1).rpc;
    let mut guests = Vec::new();
    for (router, name) in [(a, "HarborOne"), (b, "HarborTwo"), (a, "Outside")] {
        guests.push(
            rest(
                router,
                "POST",
                "/api/v1/guests",
                None,
                serde_json::to_value(CreateGuest {
                    name: name.to_string(),
                })
                .unwrap(),
                StatusCode::OK,
            )
            .await,
        );
    }
    let token = |i: usize| guests[i]["sessionToken"].as_str().unwrap();
    let mode = "5v5_pvp_casual";
    rest(
        a,
        "DELETE",
        "/api/v1/queue",
        None,
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    rest(
        a,
        "DELETE",
        "/api/v1/queue",
        Some(token(0)),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    rest(
        a,
        "POST",
        "/api/v1/queue",
        Some(token(0)),
        serde_json::to_value(Queue {
            mode: "cancel_me".to_string(),
            difficulty: None,
        })
        .unwrap(),
        StatusCode::NO_CONTENT,
    )
    .await;
    let cancel = || {
        rest(
            a,
            "DELETE",
            "/api/v1/queue",
            Some(token(0)),
            Value::Null,
            StatusCode::NO_CONTENT,
        )
    };
    tokio::join!(cancel(), cancel());
    cancel().await;
    timeout(Duration::from_secs(10), async {
        loop {
            if node(&cluster, 0)
                .app
                .profile(token(0))
                .await
                .unwrap()
                .lobby
                .is_none()
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let events = node(&cluster, 0)
        .app
        .events(token(0), 0, false)
        .await
        .unwrap();
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.body["type"] == "queue_left")
            .count(),
        1
    );
    rest(
        a,
        "POST",
        "/api/v1/queue",
        Some(token(0)),
        serde_json::to_value(Queue {
            mode: "ranked".to_string(),
            difficulty: None,
        })
        .unwrap(),
        StatusCode::NO_CONTENT,
    )
    .await;
    let ranked = node(&cluster, 0)
        .app
        .federated_intent(token(0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ranked.seats, 6);
    rest(
        a,
        "DELETE",
        "/api/v1/queue",
        Some(token(0)),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    let ce_guest = rpc(
        b,
        RpcMethod::CreateGuestPlayer.as_str(),
        android_guest("device", "0"),
    )
    .await;
    let ce = rpc(
        b,
        RpcMethod::StartSessionForPlayer.as_str(),
        (&ce_guest["returnValue"]["playerUUID"],),
    )
    .await;
    let ce_token = &ce["sessionToken"];
    // The public API has no party invitation endpoint. Use the same community
    // service as CE for the REST participant's acceptance.
    let member = guests[1]["playerId"].as_str().unwrap().parse().unwrap();
    let community = halcyon_community::Community::open(&node(&cluster, 1).path).unwrap();
    community
        .observe_player(member, "HarborTwo".into(), true)
        .await
        .unwrap();
    let party = rpc(
        b,
        RpcMethod::CreateParty.as_str(),
        (
            &ce_token,
            PartyQueue {
                party_queue_mode: mode,
            },
        ),
    )
    .await;
    let group = party["returnValue"]["partyUUID"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    rpc(
        b,
        RpcMethod::PartyInviteSend.as_str(),
        (
            &ce_token,
            PartyMember {
                player_uuid: member,
            },
        ),
    )
    .await;
    community
        .execute(
            member,
            halcyon_community::Action::ResolveInvite {
                group,
                accept: true,
            },
        )
        .await
        .unwrap();
    rest(
        a,
        "POST",
        "/api/v1/queue",
        Some(token(0)),
        serde_json::to_value(Queue {
            mode: mode.to_string(),
            difficulty: None,
        })
        .unwrap(),
        StatusCode::NO_CONTENT,
    )
    .await;
    rpc(
        b,
        RpcMethod::JoinLobby.as_str(),
        (&ce_token, LobbyJoin { lobby: mode }),
    )
    .await;
    state(b, ce_token, LobbyState::MatchedPartners).await;
    let id = timeout(Duration::from_secs(10), async {
        loop {
            let p = rest(
                a,
                "GET",
                "/api/v1/me",
                Some(token(0)),
                Value::Null,
                StatusCode::OK,
            )
            .await;
            if let Some(id) = p["lobby"]["matchId"].as_str() {
                break id.to_owned();
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let pending = || rpc(b, RpcMethod::QueryPendingMatch.as_str(), (&ce_token,));
    let initial = pending().await;
    let initial = &initial["returnValue"];
    assert_eq!(initial["matchId"], id);
    let responses = initial["responses"].as_array().unwrap();
    assert_eq!(responses.len(), 3);
    assert!(responses.iter().all(|row| row["response"] == 0));
    assert_eq!(
        pending().await["returnValue"]["responses"],
        initial["responses"]
    );
    let home = &node(&cluster, 0).peer_play;
    let first = home.native_offer(token(0)).await.unwrap().unwrap();
    assert_eq!(first.entries, 2);
    let expiry = first
        .expires
        .expect("federation publishes a committed deadline");
    let projected = state(b, ce_token, LobbyState::MatchedPartners).await;
    assert_eq!(projected["expiry"], expiry);
    let ttl = projected["ttl"].as_i64().unwrap();
    assert!((1..=halcyon_matchmaking::OFFER_WINDOW_SECS).contains(&ttl));
    assert!(initial["ttl"].as_i64().unwrap() >= ttl);

    for (seat, row) in first.seats.iter().zip(responses) {
        assert_eq!(row["playerUUID"], seat.player.to_string());
        assert!(!seat.accepted);
    }
    assert!(home.native_offer(token(2)).await.unwrap().is_none());
    assert!(home.native_offer(token(1)).await.is_err());
    let accept = format!("/api/v1/matches/{id}/accept");
    rest(
        a,
        "POST",
        &accept,
        Some(token(0)),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    rest(
        b,
        "POST",
        &accept,
        Some(token(1)),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    let party_home = pending().await;
    let partial = party_home["returnValue"]["responses"].as_array().unwrap();
    assert!(
        partial
            .iter()
            .any(|row| row["playerUUID"] == member.to_string() && row["response"] == 1)
    );
    let solo_home = home.native_offer(token(0)).await.unwrap().unwrap();
    assert!(
        solo_home
            .seats
            .iter()
            .any(|s| s.player.to_string() == guests[0]["playerId"] && s.accepted)
    );
    assert!(
        solo_home
            .seats
            .iter()
            .any(|s| s.player == member && !s.accepted)
    );
    rpc(b, RpcMethod::AcceptMatch.as_str(), (&ce_token,)).await;
    let playing = state(b, ce_token, LobbyState::Playing).await;
    assert_eq!(playing["matchId"], id);
    assert_eq!(playing["numPlayers"], 3);
    assert_eq!(playing["numQueuedEntries"], 2);
    let final_poll = pending().await;
    let receipt = &final_poll["returnValue"];
    assert_eq!(receipt["matchId"], id);
    let rows = receipt["responses"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["response"] == 1));
    rest(
        b,
        "DELETE",
        "/api/v1/queue",
        Some(token(1)),
        Value::Null,
        StatusCode::CONFLICT,
    )
    .await;
    let hosted_room = node(&cluster, 2);
    let operator = |index| {
        use argon2::{Argon2, PasswordHasher, password_hash::SaltString};

        let member = node(&cluster, index);
        let salt = SaltString::encode_b64(b"fixture salt").unwrap();
        let hash = Argon2::default()
            .hash_password(b"test-only password", &salt)
            .unwrap();
        halcyon_admin::router(
            halcyon_admin::AdminConfig {
                origin: "https://admin.example.test".into(),
                username: "owner".into(),
                password_hash: hash.to_string(),
                instance_id: member.peer_config.node_id,
                started_at: chrono::Utc::now(),
                client_build: 147219,
                client_builds: vec![147219, 102405],
            },
            member.app.clone(),
            member.rooms.clone(),
            Arc::new(Vec::new),
        )
        .unwrap()
    };
    let admin_match = |app: Router| {
        let path = format!("/api/admin/v1/matches/{id}");
        async move {
            let session = app
                .clone()
                .oneshot(
                    Request::post("/api/admin/v1/session")
                        .header("Origin", "https://admin.example.test")
                        .header("Content-Type", "application/json")
                        .body(Body::from(
                            serde_json::to_value(Credentials {
                                username: "owner",
                                password: "test-only password",
                            })
                            .unwrap()
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(session.status(), StatusCode::OK);
            let cookie = session.headers()["Set-Cookie"]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            let response = app
                .oneshot(
                    Request::get(path)
                        .header("Cookie", cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            (
                status,
                serde_json::from_slice::<Value>(
                    &to_bytes(response.into_body(), 1 << 20).await.unwrap(),
                )
                .unwrap(),
            )
        }
    };
    let (status, room) = admin_match(operator(2)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(room["poolId"], hosted_room.peer_config.pool_id.to_string());
    let participants = room["participants"].as_array().unwrap();
    let expected = [
        (
            guests[0]["playerId"].clone(),
            node(&cluster, 0).peer_config.node_id,
        ),
        (
            guests[1]["playerId"].clone(),
            node(&cluster, 1).peer_config.node_id,
        ),
        (
            ce["returnValue"]["playerUUID"].clone(),
            node(&cluster, 1).peer_config.node_id,
        ),
    ];
    for (seat, row) in first.seats.iter().zip(participants) {
        let (player, home) = expected
            .iter()
            .find(|(player, _)| *player == seat.player.to_string())
            .unwrap();
        assert_eq!(&row["playerId"], player);
        assert_eq!(row["homeInstanceId"], home.to_string());
    }
    assert_eq!(participants.len(), 10);
    assert!(
        participants[3..]
            .iter()
            .all(|row| row["playerId"].is_null() && row["homeInstanceId"].is_null())
    );
    assert_eq!(admin_match(operator(0)).await.0, StatusCode::NOT_FOUND);

    // The three committed players reach Running through their ordinary game sockets.
    let match_id = Uuid::parse_str(&id).unwrap();
    let address = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(address) = node(&cluster, 0)
                .app
                .profile(token(0))
                .await
                .unwrap()
                .lobby
                .and_then(|lobby| lobby.address)
            {
                break address;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let cipher = MatchCipher::new(&id);
    let players: Vec<Uuid> = expected
        .iter()
        .map(|(id, _)| serde_json::from_value(id.clone()).unwrap())
        .collect();
    let mut controls = Vec::new();
    let mut games = Vec::new();
    for player in &players {
        let mut c = login(&address, *player, &cipher).await;
        until(&mut c, &cipher, wire_opcode::DraftRosterFull).await;
        c.write_all(
            &cipher
                .encode(&Message::new(wire_opcode::DraftReadyAccept, [0; 6]))
                .unwrap(),
        )
        .await
        .unwrap();
        until(&mut c, &cipher, wire_opcode::DraftReadyAccept).await;
        controls.push(c);
    }
    for player in &players {
        let mut g = login(&address, *player, &cipher).await;
        until(&mut g, &cipher, wire_opcode::HeroSpawn).await;
        games.push(g);
    }
    use halcyon_protocol::player_actions::{
        ActionCall, ActionDecision, ActionReply, ActionRequest, PlayerAction,
    };
    let route = format!("/api/v1/matches/{id}/actions");
    rest(
        a,
        "GET",
        &route,
        None,
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    rest(
        a,
        "GET",
        &route,
        Some(token(2)),
        Value::Null,
        StatusCode::CONFLICT,
    )
    .await;
    rest(
        b,
        "GET",
        &route,
        Some(token(0)),
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert!(matches!(
        node(&cluster, 1)
            .raft
            .player_action(match_id, players[0], ActionCall::Inspect)
            .await
            .unwrap(),
        ActionReply::Decision(ActionDecision::Unavailable)
    ));
    // This validation queue starts without gold. Missing inventory is an authoritative rejection.
    let instance = 40000;
    let other = rest(
        b,
        "GET",
        &route,
        Some(token(1)),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(other["items"].as_array().unwrap().len(), 0);
    let sale = ActionRequest {
        sequence: 1,
        expires_at_ms: chrono::Utc::now().timestamp_millis() + 25_000,
        action: PlayerAction::Sell { instance },
    };
    let payload = serde_json::to_value(sale).unwrap();
    let call = || {
        rest(
            a,
            "POST",
            &route,
            Some(token(0)),
            payload.clone(),
            StatusCode::CONFLICT,
        )
    };
    tokio::join!(call(), call());
    let used = serde_json::to_value(ActionRequest {
        action: PlayerAction::ConsumeInfusion { instance },
        ..sale
    })
    .unwrap();
    rest(
        a,
        "POST",
        &route,
        Some(token(0)),
        used,
        StatusCode::CONFLICT,
    )
    .await;
    rest(
        b,
        "POST",
        &route,
        Some(token(1)),
        payload,
        StatusCode::CONFLICT,
    )
    .await;
    let after = rest(
        a,
        "GET",
        &route,
        Some(token(0)),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(after["nextSequence"], 2);
    assert_eq!(after["items"].as_array().unwrap().len(), 0);
    let chat = format!("/api/v1/matches/{id}/chat");
    rest(
        a,
        "POST",
        &chat,
        Some(token(2)),
        serde_json::to_value(Chat {
            text: "outside".to_string(),
        })
        .unwrap(),
        StatusCode::CONFLICT,
    )
    .await;
    rest(
        a,
        "POST",
        &chat,
        Some(token(1)),
        serde_json::to_value(Chat {
            text: "wrong home".to_string(),
        })
        .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    rest(
        b,
        "POST",
        &chat,
        Some(token(1)),
        serde_json::to_value(Chat {
            text: "across homes".to_string(),
        })
        .unwrap(),
        StatusCode::NO_CONTENT,
    )
    .await;
    timeout(Duration::from_secs(12), async {
        let mut cursor = 0;
        loop {
            let events = rest(
                a,
                "GET",
                &format!("/api/v1/events?after={cursor}"),
                Some(token(0)),
                Value::Null,
                StatusCode::OK,
            )
            .await;
            cursor = events["cursor"].as_i64().unwrap();
            if let Some(chat) = events["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| &e["body"])
                .find(|e| e["type"] == "chat")
            {
                assert_eq!(chat["playerId"], guests[1]["playerId"]);
                assert_eq!(chat["matchId"], id);
                assert_eq!(chat["text"], "across homes");
                break;
            }
        }
    })
    .await
    .expect("chat did not reach the other home");
    assert!(
        !node(&cluster, 0)
            .app
            .events(token(2), 0, false)
            .await
            .unwrap()
            .events
            .iter()
            .any(|e| e.body["type"] == "chat")
    );
    for member in cluster.into_iter().flatten() {
        member.stop().await;
    }
}

#[derive(serde::Serialize)]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(serde::Serialize)]
struct LobbyJoin<'a> {
    lobby: &'a str,
}

#[derive(serde::Serialize)]
struct PartyMember {
    #[serde(rename = "playerUUID")]
    player_uuid: Uuid,
}

#[derive(serde::Serialize)]
struct PartyQueue<'a> {
    #[serde(rename = "partyQueueMode")]
    party_queue_mode: &'a str,
}

#[derive(serde::Serialize)]
struct FriendSelection {
    #[serde(rename = "friendUUID")]
    friend_uuid: Uuid,
}

#[derive(serde::Serialize)]
struct LobbyDifficulty<'a> {
    lobby: &'a str,
    difficulty: &'a str,
}

#[derive(serde::Serialize)]
struct QueueVariant<'a> {
    name: &'a str,
    build: u32,
    seats: u32,
    rules_digest: &'a str,
}

#[derive(serde::Serialize)]
struct PartyInvite {
    #[serde(rename = "partyUUID")]
    party_uuid: Uuid,
}
