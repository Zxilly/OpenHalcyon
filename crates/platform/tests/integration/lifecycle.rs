use halcyon_platform::{Chat, CreateGuest, Queue, ResumeGuest};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use halcyon_platform::{
    AppState, HostResult, HostedMatch, MatchHost, PlatformConfig, PlatformError, Reservation,
    router,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct Host(AtomicUsize);

impl MatchHost for Host {
    fn reserve(&self, reservation: Reservation) -> HostResult<HostedMatch> {
        assert_eq!(reservation.players.len(), 2);
        assert_eq!(reservation.mode, "duo");
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(HostedMatch {
            address: "localhost:8001".into(),
        })
    }
}

async fn request(
    app: &Router,
    method: &str,
    uri: &str,
    key: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json");
    if let Some(key) = key {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, value)
}

#[tokio::test]
async fn guest_rotation_match_acceptance_and_result_survive_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let config = PlatformConfig {
        database_path: directory.path().join("platform.sqlite"),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(Host::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let app = router(state.clone());
    let (_, first) = request(
        &app,
        "POST",
        "/api/v1/guests",
        None,
        serde_json::to_value(CreateGuest {
            name: "First".to_string(),
        })
        .unwrap(),
    )
    .await;
    let (_, second) = request(
        &app,
        "POST",
        "/api/v1/guests",
        None,
        serde_json::to_value(CreateGuest {
            name: "Second".to_string(),
        })
        .unwrap(),
    )
    .await;
    let (_, resumed) = request(
        &app,
        "POST",
        "/api/v1/sessions",
        None,
        serde_json::to_value(ResumeGuest {
            recovery_token: first["recoveryToken"].as_str().unwrap().to_owned(),
        })
        .unwrap(),
    )
    .await;
    assert_eq!(first["playerId"], resumed["playerId"]);
    assert_eq!(
        request(
            &app,
            "GET",
            "/api/v1/me",
            first["sessionToken"].as_str(),
            Value::Null
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED,
    );

    let first_key = resumed["sessionToken"].as_str();
    let second_key = second["sessionToken"].as_str();
    for key in [first_key, second_key] {
        assert_eq!(
            request(
                &app,
                "POST",
                "/api/v1/queue",
                key,
                serde_json::to_value(Queue {
                    mode: "duo".to_string(),
                    difficulty: None
                })
                .unwrap()
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
    }
    let (_, events) = request(&app, "GET", "/api/v1/events", first_key, Value::Null).await;
    let match_id = events["events"][1]["body"]["matchId"].as_str().unwrap();
    let endpoint = format!("/api/v1/matches/{match_id}/accept");
    let (first_accept, second_accept) = tokio::join!(
        request(&app, "POST", &endpoint, first_key, Value::Null),
        request(&app, "POST", &endpoint, second_key, Value::Null),
    );
    assert_eq!(first_accept.0, StatusCode::NO_CONTENT);
    assert_eq!(second_accept.0, StatusCode::NO_CONTENT);
    assert_eq!(host.0.load(Ordering::SeqCst), 1);
    let match_id = Uuid::parse_str(match_id).unwrap();
    state
        .finish_match(
            match_id,
            serde_json::to_value(Winner {
                winner: TestTeam::Blue,
            })
            .unwrap(),
        )
        .unwrap();
    state
        .finish_match(
            match_id,
            serde_json::to_value(Winner {
                winner: TestTeam::Blue,
            })
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(
        state.finish_match(
            match_id,
            serde_json::to_value(Winner {
                winner: TestTeam::Red
            })
            .unwrap()
        ),
        Err(PlatformError::Conflict(_))
    ));
    drop(app);
    drop(state);

    let app = router(AppState::open(config, host).unwrap());
    let (_, profile) = request(&app, "GET", "/api/v1/me", first_key, Value::Null).await;
    assert_eq!(profile["name"], "First");
    assert_eq!(profile["lobby"]["phase"], "finished");
    assert_eq!(profile["lobby"]["result"]["winner"], "blue");
    let uri = format!("/api/v1/events?after={}", events["cursor"]);
    let (_, events) = request(&app, "GET", &uri, first_key, Value::Null).await;
    assert_eq!(events["events"].as_array().unwrap().len(), 2);
    assert_eq!(events["events"][0]["body"]["type"], "match_playing");
    assert_eq!(events["events"][1]["body"]["type"], "match_finished");
}

#[tokio::test]
async fn federation_intent_reopens_and_excludes_local_queue_until_confirmed_release() {
    let directory = tempfile::tempdir().unwrap();
    let config = PlatformConfig {
        database_path: directory.path().join("platform.sqlite"),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let pool = Uuid::new_v4();
    let host = Arc::new(Host::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let guest = state.create_guest("Remote".into()).await.unwrap();
    let key = &guest.session_token;
    let intent = state
        .federated_join(key, pool, "cross_pool".into(), 2)
        .await
        .unwrap();
    assert_eq!(intent.phase, "pending");
    assert!(state.events(key, 0, false).await.unwrap().events.is_empty());
    assert!(matches!(
        state.join(key, "duo".into()).await,
        Err(PlatformError::Conflict(_))
    ));
    assert!(matches!(
        state
            .federated_join(key, Uuid::new_v4(), "cross_pool".into(), 2)
            .await,
        Err(PlatformError::Conflict(_)),
    ));
    assert!(matches!(
        state.federated_release(intent.ticket).await,
        Err(PlatformError::Conflict(_))
    ));

    state
        .federated_project(intent.ticket, "queued", None, None, None)
        .await
        .unwrap();
    let match_id = Uuid::new_v4();
    state
        .federated_project(intent.ticket, "offered", Some(match_id), None, None)
        .await
        .unwrap();
    state
        .federated_action(intent.ticket, Some(match_id), false)
        .await
        .unwrap();
    assert_eq!(state.counts().await.unwrap().queued_players, 1);
    drop(state);

    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let loaded = state.federated_intents(pool).await.unwrap().remove(0);
    assert_eq!(loaded.ticket, intent.ticket);
    assert_eq!(loaded.accepted_match, Some(match_id));
    let address = Some("127.0.0.1:9000".into());
    state
        .federated_project(
            intent.ticket,
            "playing",
            Some(match_id),
            address.clone(),
            None,
        )
        .await
        .unwrap();
    state
        .federated_project(intent.ticket, "playing", Some(match_id), address, None)
        .await
        .unwrap();
    let lobby = state.profile(key).await.unwrap().lobby.unwrap();
    assert_eq!(lobby.phase, "playing");
    assert_eq!(lobby.match_id, Some(match_id));
    assert_eq!(state.counts().await.unwrap().queued_players, 0);
    assert_eq!(
        state
            .events(key, 0, false)
            .await
            .unwrap()
            .events
            .iter()
            .filter(|event| event.body["type"] == "match_playing")
            .count(),
        1,
    );
    state
        .federated_project(
            intent.ticket,
            "finished",
            Some(match_id),
            None,
            Some(
                serde_json::to_value(Winner {
                    winner: TestTeam::Blue,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let settled = state
        .profile(key)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .settled_at_ms
        .unwrap();
    let reopened = AppState::open(config.clone(), host.clone()).unwrap();
    reopened
        .federated_project(
            intent.ticket,
            "finished",
            Some(match_id),
            None,
            Some(
                serde_json::to_value(Winner {
                    winner: TestTeam::Blue,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let lobby = reopened.profile(key).await.unwrap().lobby.unwrap();
    assert_eq!(lobby.settled_at_ms, Some(settled));
    assert_eq!(lobby.match_id, Some(match_id));
    assert_eq!(
        lobby.result,
        Some(
            serde_json::to_value(Winner {
                winner: TestTeam::Blue
            })
            .unwrap()
        )
    );
    state.federated_release(intent.ticket).await.unwrap();
    assert!(state.federated_intent(key).await.unwrap().is_none());
    assert!(state.profile(key).await.unwrap().lobby.is_none());
    state.join(key, "duo".into()).await.unwrap();
}

async fn party(
    community: &halcyon_community::Community,
    state: &AppState,
) -> Vec<halcyon_platform::Guest> {
    use halcyon_community::{Action, GroupKind, GroupSettings};
    let mut guests = Vec::new();
    for name in ["Captain", "Wayfinder"] {
        let guest = state.create_guest(name.into()).await.unwrap();
        community
            .observe_player(guest.player_id, name.into(), true)
            .await
            .unwrap();
        guests.push(guest);
    }
    let party = community
        .execute(
            guests[0].player_id,
            Action::CreateGroup {
                kind: GroupKind::Party,
                name: "Party".into(),
                settings: GroupSettings::default(),
            },
        )
        .await
        .unwrap();
    let group = Uuid::parse_str(party["id"].as_str().unwrap()).unwrap();
    community
        .execute(
            guests[0].player_id,
            Action::Invite {
                kind: GroupKind::Party,
                target: guests[1].player_id,
            },
        )
        .await
        .unwrap();
    community
        .execute(
            guests[1].player_id,
            Action::ResolveInvite {
                group,
                accept: true,
            },
        )
        .await
        .unwrap();
    guests
}

#[tokio::test]
async fn local_party_claim_is_atomic_and_every_player_confirms() {
    use halcyon_community::{Action, Community, CommunityError, GroupKind};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("party.sqlite");
    let state = AppState::open(
        PlatformConfig {
            database_path: path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        Arc::new(Host::default()),
    )
    .unwrap();
    let community = Community::open(&path).unwrap();
    let players = party(&community, &state).await;
    let captain = &players[0].session_token;
    let member = &players[1].session_token;
    assert!(matches!(
        state.join_party_or_solo(member, "duo".into(), 2).await,
        Err(PlatformError::Conflict(_))
    ));

    state
        .join_with_seats(member, "independent".into(), 3)
        .await
        .unwrap();
    assert!(matches!(
        state.join_party_or_solo(captain, "duo".into(), 2).await,
        Err(PlatformError::Conflict(_))
    ));
    assert!(state.profile(captain).await.unwrap().lobby.is_none());
    state.leave(member).await.unwrap();

    state
        .join_party_or_solo(captain, "duo".into(), 3)
        .await
        .unwrap();
    assert_eq!(
        state.profile(member).await.unwrap().lobby.unwrap().phase,
        "queued"
    );
    assert!(matches!(
        community
            .execute(
                players[1].player_id,
                Action::LeaveGroup {
                    kind: GroupKind::Party
                }
            )
            .await,
        Err(CommunityError::Conflict(_)),
    ));
    state.leave(member).await.unwrap();
    assert!(state.profile(captain).await.unwrap().lobby.is_none());
    assert!(state.profile(member).await.unwrap().lobby.is_none());

    state
        .join_party_or_solo(captain, "duo".into(), 2)
        .await
        .unwrap();
    let game = state
        .profile(captain)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    assert_eq!(
        state.profile(member).await.unwrap().lobby.unwrap().match_id,
        Some(game)
    );
    state.accept(captain, game).await.unwrap();
    assert_eq!(
        state.profile(captain).await.unwrap().lobby.unwrap().phase,
        "offered"
    );
    state.accept(member, game).await.unwrap();
    assert_eq!(
        state.profile(captain).await.unwrap().lobby.unwrap().phase,
        "playing"
    );
    state
        .finish_match(
            game,
            serde_json::to_value(Winner {
                winner: TestTeam::Blue,
            })
            .unwrap(),
        )
        .unwrap();
    state.leave(captain).await.unwrap();
    assert!(state.profile(captain).await.unwrap().lobby.is_none());
    assert_eq!(
        state.profile(member).await.unwrap().lobby.unwrap().phase,
        "finished"
    );
    community
        .execute(
            players[1].player_id,
            Action::LeaveGroup {
                kind: GroupKind::Party,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn federated_party_keeps_roster_and_acknowledges_each_player() {
    use halcyon_community::Community;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("federated.sqlite");
    let config = PlatformConfig {
        database_path: path.clone(),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(Host::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let community = Community::open(&path).unwrap();
    let players = party(&community, &state).await;
    let captain = &players[0].session_token;
    let member = &players[1].session_token;
    let pool = Uuid::new_v4();
    let solo = state
        .federated_join(captain, pool, "duo".into(), 3)
        .await
        .unwrap();
    assert!(matches!(
        state
            .federated_join_party_or_solo(captain, pool, "duo".into(), 3)
            .await,
        Err(PlatformError::Conflict(_)),
    ));
    state
        .federated_project(solo.ticket, "closed", None, None, None)
        .await
        .unwrap();
    state.federated_release(solo.ticket).await.unwrap();
    let intent = state
        .federated_join_party_or_solo(captain, pool, "duo".into(), 3)
        .await
        .unwrap();
    assert_eq!(intent.players, [players[0].player_id, players[1].player_id]);
    assert!(matches!(
        state.join(member, "duo".into()).await,
        Err(PlatformError::Conflict(_))
    ));
    let id = Uuid::new_v4();
    state
        .federated_project(intent.ticket, "offered", Some(id), None, None)
        .await
        .unwrap();
    assert!(matches!(
        state
            .federated_accept_in_window(captain, intent.ticket, id, 0)
            .await,
        Err(PlatformError::Conflict(_))
    ));
    assert!(
        state
            .federated_offer_binding(captain, pool)
            .await
            .unwrap()
            .unwrap()
            .accepted
            .is_empty()
    );
    let first = state
        .federated_accept_in_window(captain, intent.ticket, id, i64::MAX)
        .await
        .unwrap();
    assert!(first.accepted_match.is_none());
    drop(state);

    let state = AppState::open(config, host).unwrap();
    assert_eq!(
        state
            .federated_intent(member)
            .await
            .unwrap()
            .unwrap()
            .match_id,
        Some(id)
    );
    let confirmed = state
        .federated_action_as(member, intent.ticket, Some(id), false)
        .await
        .unwrap();
    assert_eq!(confirmed.accepted_match, Some(id));
    state
        .federated_project(
            intent.ticket,
            "playing",
            Some(id),
            Some("localhost:9001".into()),
            None,
        )
        .await
        .unwrap();
    for token in [captain, member] {
        let lobby = state.profile(token).await.unwrap().lobby.unwrap();
        assert_eq!(lobby.phase, "playing");
        assert_eq!(lobby.match_id, Some(id));
    }
    state
        .federated_project(
            intent.ticket,
            "finished",
            Some(id),
            None,
            Some(
                serde_json::to_value(Winner {
                    winner: TestTeam::Blue,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_post_match_left BEFORE INSERT ON events
         WHEN json_extract(NEW.body,'$.type')='post_match_left'
         BEGIN SELECT RAISE(ABORT, 'injected notification failure'); END;",
    )
    .unwrap();
    assert!(state.acknowledge_post_match(captain).await.is_err());
    assert_eq!(
        state
            .profile(captain)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id,
        Some(id),
    );
    db.execute_batch("DROP TRIGGER reject_post_match_left")
        .unwrap();

    state.acknowledge_post_match(captain).await.unwrap();
    state.acknowledge_post_match(captain).await.unwrap();
    let events: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE player=? AND json_extract(body, '$.type')='post_match_left'",
        [players[0].player_id.to_string()],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(events, 1);
    assert!(state.profile(captain).await.unwrap().lobby.is_none());
    assert_eq!(
        state.profile(member).await.unwrap().lobby.unwrap().phase,
        "finished"
    );
    let new = state
        .federated_join(captain, pool, "duo".into(), 3)
        .await
        .unwrap();
    assert_ne!(new.ticket, intent.ticket);
    assert_eq!(state.federated_intents(pool).await.unwrap().len(), 2);
    let pending = state.pending_federated_intents(pool).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].ticket, new.ticket);
    state.acknowledge_post_match(member).await.unwrap();
    assert_eq!(state.federated_intents(pool).await.unwrap().len(), 1);
}

#[test]
fn team_layout_keeps_parties_together_when_possible() {
    let teams = halcyon_platform::plan_teams(&[2, 1]);
    assert_eq!(teams.len(), 3);
    assert_eq!(teams[0], teams[1]);
    assert_ne!(teams[0], teams[2]);
    let crowded = halcyon_platform::plan_teams(&[4, 4, 2]);
    assert_eq!(crowded.iter().filter(|team| **team == 0).count(), 5);
    assert_eq!(crowded.iter().filter(|team| **team == 1).count(), 5);
    assert_eq!(
        crowded
            .chunks(4)
            .filter(|party| party.iter().any(|team| *team != party[0]))
            .count(),
        1
    );
    let aral = halcyon_platform::plan_teams_for_mode("casual_aral", &[2, 2, 2]);
    assert_eq!(aral.iter().filter(|team| **team == 0).count(), 3);
    assert_eq!(aral.iter().filter(|team| **team == 1).count(), 3);
    assert!(halcyon_platform::plan_teams(&[1, 1]).is_empty());
}

#[tokio::test]
async fn legacy_single_player_federation_ticket_migrates_without_reissuing() {
    let directory = tempfile::tempdir().unwrap();
    let config = PlatformConfig {
        database_path: directory.path().join("legacy.sqlite"),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(Host::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let guest = state.create_guest("Existing".into()).await.unwrap();
    drop(state);
    let ticket = Uuid::new_v4();
    let pool = Uuid::new_v4();
    let game = Uuid::new_v4();
    {
        let db = rusqlite::Connection::open(&config.database_path).unwrap();
        db.execute_batch(
            "DROP TRIGGER native_offer_assignment;
             DROP TRIGGER native_offer_accept;
             DROP TABLE native_offer_seats;
             DROP TRIGGER native_local_settlement;
             DROP TABLE native_settlements;
             DROP TABLE federated_queue_members;
             DROP TABLE federated_queue;
             ALTER TABLE tickets DROP COLUMN seat_limit;
             ALTER TABLE tickets DROP COLUMN difficulty;
             ALTER TABLE matches DROP COLUMN difficulty;
             ALTER TABLE tickets DROP COLUMN batch;
             CREATE TABLE federated_intents(
                ticket TEXT PRIMARY KEY, player TEXT NOT NULL UNIQUE, pool TEXT NOT NULL,
                mode TEXT NOT NULL, seats INTEGER NOT NULL, accepted_match TEXT,
                cancel INTEGER NOT NULL, phase TEXT NOT NULL, match_id TEXT, address TEXT, result TEXT
             );",
        ).unwrap();
        db.execute(
            "INSERT INTO federated_intents VALUES(?,?,?,'duo',2,?,0,'offered',?,NULL,NULL)",
            rusqlite::params![
                ticket.to_string(),
                guest.player_id.to_string(),
                pool.to_string(),
                game.to_string(),
                game.to_string()
            ],
        )
        .unwrap();
    }
    let reopened = AppState::open(config.clone(), host.clone()).unwrap();
    let intent = reopened
        .federated_intent(&guest.session_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(intent.ticket, ticket);
    assert_eq!(intent.players, [guest.player_id]);
    assert_eq!(intent.accepted_match, Some(game));
    assert_eq!(
        reopened
            .profile(&guest.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id,
        Some(game)
    );
    reopened
        .federated_project(ticket, "closed", None, None, None)
        .await
        .unwrap();
    reopened.federated_release(ticket).await.unwrap();
    drop(reopened);
    let reopened = AppState::open(config, host).unwrap();
    assert!(
        reopened
            .federated_intent(&guest.session_token)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn rest_difficulty_keeps_queue_variants_separate_and_survives_reopen() {
    use halcyon_platform::BotDifficulty;
    #[derive(Default)]
    struct DifficultyHost(std::sync::Mutex<Vec<Reservation>>);
    impl MatchHost for DifficultyHost {
        fn reserve_with_handles(
            &self,
            reservation: Reservation,
            handles: std::collections::BTreeMap<Uuid, String>,
        ) -> HostResult<HostedMatch> {
            assert_eq!(handles.len(), 2);
            assert_eq!(handles[&reservation.players[0]], "小鱼");
            assert_eq!(handles[&reservation.players[1]], "C");
            self.reserve(reservation)
        }

        fn reserve(&self, reservation: Reservation) -> HostResult<HostedMatch> {
            self.0.lock().unwrap().push(reservation);
            Ok(HostedMatch {
                address: "localhost:8001".into(),
            })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let config = PlatformConfig {
        database_path: temp.path().join("difficulty.sqlite"),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(DifficultyHost::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let a = state.create_guest("A".into()).await.unwrap();
    let b = state.create_guest("B".into()).await.unwrap();
    let c = state.create_guest("C".into()).await.unwrap();
    state.rename(&a.session_token, "小鱼".into()).await.unwrap();
    let app = router(state.clone());
    for (guest, difficulty) in [(&a, "easy"), (&b, "very_hard")] {
        assert_eq!(
            request(
                &app,
                "POST",
                "/api/v1/queue",
                Some(&guest.session_token),
                serde_json::to_value(Queue {
                    mode: "5v5_bots_coop".to_string(),
                    difficulty: Some(
                        halcyon_platform::BotDifficulty::from_wire(difficulty).unwrap()
                    )
                })
                .unwrap()
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert!(
            state
                .profile(&guest.session_token)
                .await
                .unwrap()
                .lobby
                .unwrap()
                .match_id
                .is_none()
        );
    }
    drop(app);
    drop(state);
    let state = AppState::open(config, host.clone()).unwrap();
    let app = router(state.clone());
    assert_eq!(
        request(
            &app,
            "POST",
            "/api/v1/queue",
            Some(&c.session_token),
            serde_json::to_value(Queue {
                mode: "5v5_bots_coop".to_string(),
                difficulty: Some(halcyon_platform::BotDifficulty::Easy)
            })
            .unwrap()
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let room = state
        .profile(&a.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    assert!(
        state
            .profile(&b.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .is_none()
    );
    for guest in [&a, &c] {
        state.accept(&guest.session_token, room).await.unwrap();
    }
    let reservations = host.0.lock().unwrap();
    assert_eq!(reservations.len(), 1);
    assert_eq!(reservations[0].difficulty, Some(BotDifficulty::Easy));
    assert_eq!(reservations[0].mode, "5v5_bots_coop");
}

#[tokio::test]
async fn public_match_routes_dispatch_to_the_selected_home_authority() {
    use halcyon_platform::{BotDifficulty, PublicMatches, Result, router_with_matches};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Authority(Mutex<Vec<&'static str>>);
    const TEST_BEARER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[async_trait::async_trait]
    impl PublicMatches for Authority {
        async fn enqueue(
            &self,
            token: &str,
            mode: String,
            difficulty: Option<BotDifficulty>,
        ) -> Result<()> {
            assert_eq!(token, TEST_BEARER);
            assert_eq!(mode, "5v5_bots_solo");
            assert!(difficulty.is_some());
            self.0.lock().unwrap().push("join");
            Ok(())
        }
        async fn cancel_queue(&self, token: &str) -> Result<()> {
            assert_eq!(token, TEST_BEARER);
            self.0.lock().unwrap().push("cancel");
            Ok(())
        }
        async fn accept_offer(&self, token: &str, id: Uuid) -> Result<()> {
            assert_eq!(token, TEST_BEARER);
            assert_eq!(id, Uuid::nil());
            self.0.lock().unwrap().push("accept");
            Err(PlatformError::Conflict("offer expired"))
        }
        async fn match_chat(&self, token: &str, id: Uuid, text: String) -> Result<()> {
            assert_eq!(token, TEST_BEARER);
            assert_eq!(id, Uuid::nil());
            assert_eq!(text, "hello");
            self.0.lock().unwrap().push("chat");
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(
        PlatformConfig {
            database_path: dir.path().join("platform.sqlite"),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        Arc::new(Host::default()),
    )
    .unwrap();
    let authority = Arc::new(Authority::default());
    let app = router_with_matches(state, authority.clone());
    let room = format!("/api/v1/matches/{}", Uuid::nil());
    let token = Some(TEST_BEARER);
    let join = serde_json::to_value(Queue {
        mode: "5v5_bots_solo".to_string(),
        difficulty: Some(halcyon_platform::BotDifficulty::Hard),
    })
    .unwrap();
    assert_eq!(
        request(&app, "POST", "/api/v1/queue", None, join.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "POST", "/api/v1/queue", token, join).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, "POST", &format!("{room}/accept"), token, Value::Null)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("{room}/chat"),
            token,
            serde_json::to_value(Chat {
                text: "hello".to_string()
            })
            .unwrap()
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, "DELETE", "/api/v1/queue", token, Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        *authority.0.lock().unwrap(),
        ["join", "accept", "chat", "cancel"]
    );
}

#[tokio::test]
async fn legacy_waiting_tickets_gain_one_persistent_timestamp_on_migration() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue.sqlite");
    let cfg = PlatformConfig {
        database_path: db.clone(),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let open = || AppState::open(cfg.clone(), Arc::new(Host::default())).unwrap();
    let state = open();
    let local = state
        .create_guest("Local".into())
        .await
        .unwrap()
        .session_token;
    let peer = state
        .create_guest("Remote".into())
        .await
        .unwrap()
        .session_token;
    let pool = Uuid::new_v4();
    state.join(&local, "duo".into()).await.unwrap();
    let ticket = state
        .federated_join(&peer, pool, "duo".into(), 2)
        .await
        .unwrap()
        .ticket;
    let before = state
        .profile(&peer)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .queued_at_ms
        .unwrap();
    state
        .federated_join(&peer, pool, "duo".into(), 2)
        .await
        .unwrap();
    state
        .federated_project(ticket, "queued", None, None, None)
        .await
        .unwrap();
    assert_eq!(
        state
            .profile(&peer)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .queued_at_ms,
        Some(before)
    );
    drop(state);
    // Recreate the previous queue schemas while retaining their live ticket rows.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "ALTER TABLE tickets DROP COLUMN queued_at_ms;
         ALTER TABLE federated_queue DROP COLUMN queued_at_ms;",
        )
        .unwrap();
    let state = open();
    let local_stamp = state
        .profile(&local)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .queued_at_ms
        .unwrap();
    let peer_stamp = state
        .profile(&peer)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .queued_at_ms
        .unwrap();
    drop(state);
    let state = open();
    for (key, stamp) in [(local, local_stamp), (peer, peer_stamp)] {
        for _ in 0..2 {
            let lobby = state.profile(&key).await.unwrap().lobby.unwrap();
            assert_eq!(lobby.phase, "queued");
            assert_eq!(lobby.queued_at_ms, Some(stamp));
        }
    }
}

#[derive(serde::Serialize)]
struct Winner {
    winner: TestTeam,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum TestTeam {
    Blue,
    Red,
}

#[test]
fn rest_request_wire_forms_preserve_spelling_and_optional_difficulty() {
    let resume = ResumeGuest {
        recovery_token: "example".into(),
    };
    assert_eq!(
        serde_json::to_string(&resume).unwrap(),
        r#"{"recoveryToken":"example"}"#
    );
    let queue = Queue {
        mode: "duo".into(),
        difficulty: None,
    };
    assert_eq!(serde_json::to_string(&queue).unwrap(), r#"{"mode":"duo"}"#);
    for raw in [r#"{"mode":"duo"}"#, r#"{"mode":"duo","difficulty":null}"#] {
        assert!(
            serde_json::from_str::<Queue>(raw)
                .unwrap()
                .difficulty
                .is_none()
        );
    }
}
#[tokio::test]
async fn unrecognized_federated_phase_roundtrips_without_authorizing_seat_changes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("platform.sqlite");
    let state = AppState::open(
        PlatformConfig {
            database_path: path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        Arc::new(Host::default()),
    )
    .unwrap();
    assert_eq!(state.seats_for_mode("community_example"), 2);
    let guest = state.create_guest("Local".into()).await.unwrap();
    let key = &guest.session_token;
    let intent = state
        .federated_join(key, Uuid::new_v4(), "community_example".into(), 2)
        .await
        .unwrap();
    assert_eq!(
        intent.phase_kind(),
        Some(halcyon_platform::LobbyPhase::Pending)
    );
    let room = Uuid::new_v4();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute(
        "UPDATE federated_queue SET phase=?,match_id=? WHERE ticket=?",
        [
            "future_phase",
            &room.to_string(),
            &intent.ticket.to_string(),
        ],
    )
    .unwrap();
    let saved = state.federated_intent(key).await.unwrap().unwrap();
    assert_eq!(saved.phase, "future_phase");
    assert_eq!(saved.phase_kind(), None);
    assert_eq!(
        state
            .profile(key)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .phase_kind(),
        None
    );
    for (accept, cancel) in [(Some(room), false), (None, true)] {
        assert!(matches!(
            state.federated_action(intent.ticket, accept, cancel).await,
            Err(PlatformError::Conflict(_))
        ));
    }
    let after = state.federated_intent(key).await.unwrap().unwrap();
    assert_eq!(after.phase, saved.phase);
    assert!(!after.cancel);
    assert!(after.accepted_match.is_none());
}

#[tokio::test]
async fn notification_reader_reopens_legacy_events_and_authenticates_in_memory() {
    let directory = tempfile::tempdir().unwrap();
    for path in [":memory:".into(), directory.path().join("old.sqlite")] {
        let config = PlatformConfig {
            database_path: path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        };
        let mut state = AppState::open(config.clone(), Arc::new(Host::default())).unwrap();
        let one = state.create_guest("One".into()).await.unwrap();
        let other = state.create_guest("Other".into()).await.unwrap();
        state
            .refresh_friends(vec![one.player_id, other.player_id])
            .await
            .unwrap();
        state.refresh_friends(vec![one.player_id]).await.unwrap();

        if path != std::path::Path::new(":memory:") {
            // Older DBs had only the common events table. Opening again backfills
            // recipient-local ordinals without rewriting their event bodies.
            drop(state);
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch("DROP TRIGGER event_notifications; DROP TABLE notification_events;")
                .unwrap();
            drop(db);
            state = AppState::open(config, Arc::new(Host::default())).unwrap();
        }

        for (after, initial, expected) in [(0, false, 1), (0, true, 2), (500, false, 2)] {
            let item = state
                .next_notification(&one.session_token, after, initial)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(item.cursor, expected);
            assert_eq!(
                item.kind(),
                Some(halcyon_platform::EventKind::FriendsChanged)
            );
        }
        let item = state
            .next_notification(&other.session_token, 0, true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(item.cursor, 1);

        let restored = state
            .resume_guest(one.recovery_token.unwrap())
            .await
            .unwrap();
        assert!(matches!(
            state.next_notification(&one.session_token, 0, true).await,
            Err(PlatformError::Unauthorized)
        ));
        assert_eq!(
            state
                .next_notification(&restored.session_token, 0, true)
                .await
                .unwrap()
                .unwrap()
                .cursor,
            2
        );
    }
}

#[tokio::test]
async fn duplicate_settlement_and_cross_home_federated_projection_are_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let local_db_path = dir.path().join("local.sqlite");
    let home_a_path = dir.path().join("home-a.sqlite");
    let home_b_path = dir.path().join("home-b.sqlite");

    let host = Arc::new(Host::default());
    let local = AppState::open(
        PlatformConfig {
            database_path: local_db_path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        host.clone(),
    )
    .unwrap();
    let home_a = AppState::open(
        PlatformConfig {
            database_path: home_a_path.clone(),
            public_address: "localhost:8001".into(),
            seats_per_match: 2,
        },
        host.clone(),
    )
    .unwrap();
    let home_b = AppState::open(
        PlatformConfig {
            database_path: home_b_path.clone(),
            public_address: "localhost:8002".into(),
            seats_per_match: 2,
        },
        host,
    )
    .unwrap();

    let p1 = local.create_guest("LocalA".into()).await.unwrap();
    let p2 = local.create_guest("LocalB".into()).await.unwrap();
    for guest in [&p1, &p2] {
        local
            .join(&guest.session_token, "duo".into())
            .await
            .unwrap();
    }
    let local_room = local
        .profile(&p1.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    for guest in [&p1, &p2] {
        local
            .accept(&guest.session_token, local_room)
            .await
            .unwrap();
    }

    let blue_win = serde_json::to_value(Winner {
        winner: TestTeam::Blue,
    })
    .unwrap();
    let red_win = serde_json::to_value(Winner {
        winner: TestTeam::Red,
    })
    .unwrap();

    local.finish_match(local_room, blue_win.clone()).unwrap();
    local.finish_match(local_room, blue_win.clone()).unwrap();
    assert!(matches!(
        local.finish_match(local_room, red_win.clone()),
        Err(PlatformError::Conflict(_))
    ));
    assert!(matches!(
        local.abort_match(local_room),
        Err(PlatformError::Conflict(_))
    ));
    let local_db = rusqlite::Connection::open(&local_db_path).unwrap();
    for guest in [&p1, &p2] {
        let count: i64 = local_db
            .query_row(
                "SELECT count(*) FROM events WHERE player=? AND json_extract(body,'$.type')='match_finished'",
                [guest.player_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    let pool = Uuid::new_v4();
    let fed_room = Uuid::new_v4();
    let guest_a = home_a.create_guest("HomeA".into()).await.unwrap();
    let guest_b = home_b.create_guest("HomeB".into()).await.unwrap();
    let intent_a = home_a
        .federated_join(&guest_a.session_token, pool, "duo".into(), 2)
        .await
        .unwrap();
    let intent_b = home_b
        .federated_join(&guest_b.session_token, pool, "duo".into(), 2)
        .await
        .unwrap();
    for (home, ticket) in [(&home_a, intent_a.ticket), (&home_b, intent_b.ticket)] {
        home.federated_project(ticket, "offered", Some(fed_room), None, None)
            .await
            .unwrap();
        home.federated_action(ticket, Some(fed_room), false)
            .await
            .unwrap();
        home.federated_project(
            ticket,
            "playing",
            Some(fed_room),
            Some("127.0.0.1:9100".into()),
            None,
        )
        .await
        .unwrap();
        home.federated_project(
            ticket,
            "finished",
            Some(fed_room),
            None,
            Some(blue_win.clone()),
        )
        .await
        .unwrap();
        home.federated_project(
            ticket,
            "finished",
            Some(fed_room),
            None,
            Some(blue_win.clone()),
        )
        .await
        .unwrap();
        assert!(matches!(
            home.federated_project(
                ticket,
                "finished",
                Some(fed_room),
                None,
                Some(red_win.clone()),
            )
            .await,
            Err(PlatformError::Conflict(_))
        ));
    }

    let lobby_a = home_a
        .profile(&guest_a.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap();
    let lobby_b = home_b
        .profile(&guest_b.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap();
    assert_eq!(lobby_a.match_id, Some(fed_room));
    assert_eq!(lobby_b.match_id, Some(fed_room));
    assert_eq!(lobby_a.phase, "finished");
    assert_eq!(lobby_b.phase, "finished");
    assert_eq!(lobby_a.result.as_ref(), Some(&blue_win));
    assert_eq!(lobby_b.result.as_ref(), Some(&blue_win));

    for (db_path, player_id) in [
        (&home_a_path, guest_a.player_id),
        (&home_b_path, guest_b.player_id),
    ] {
        let db = rusqlite::Connection::open(db_path).unwrap();
        let finished_count: i64 = db
            .query_row(
                "SELECT count(*) FROM events WHERE player=? AND json_extract(body,'$.type')='match_finished'",
                [player_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(finished_count, 1);
        let settled_count: i64 = db
            .query_row(
                "SELECT count(*) FROM native_settlements WHERE room=?",
                [fed_room.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(settled_count, 1);
    }
}

#[tokio::test]
async fn atomic_rollback_and_restart_recovery_for_local_and_federated_settlement() {
    use halcyon_community::{Action, Community};
    use halcyon_platform::HostedSpectator;

    #[derive(Default)]
    struct SpectatableHost;
    impl MatchHost for SpectatableHost {
        fn reserve(&self, reservation: Reservation) -> HostResult<HostedMatch> {
            assert_eq!(reservation.mode, "duo");
            Ok(HostedMatch {
                address: "localhost:8001".into(),
            })
        }

        fn spectate(&self, _match_id: Uuid, _viewer: Uuid) -> HostResult<HostedSpectator> {
            Ok(HostedSpectator {
                address: "localhost:8002".into(),
                spectator_id: Uuid::new_v4(),
            })
        }

        fn stop_spectating(&self, _match_id: Uuid, _spectator_id: Uuid) -> HostResult<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback-restart.sqlite");
    let config = PlatformConfig {
        database_path: path.clone(),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(SpectatableHost);
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let community = Community::open(&path).unwrap();

    let local_party = party(&community, &state).await;
    let local_captain = &local_party[0].session_token;
    let local_member = &local_party[1].session_token;
    state
        .join_party_or_solo(local_captain, "duo".into(), 2)
        .await
        .unwrap();
    let local_room = state
        .profile(local_captain)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    for token in [local_captain, local_member] {
        state.accept(token, local_room).await.unwrap();
    }

    let watcher = state.create_guest("Watcher".into()).await.unwrap();
    community
        .observe_player(watcher.player_id, "Watcher".into(), true)
        .await
        .unwrap();
    community
        .execute(
            watcher.player_id,
            Action::RequestFriend {
                target: local_party[0].player_id,
            },
        )
        .await
        .unwrap();
    community
        .execute(
            local_party[0].player_id,
            Action::ResolveFriend {
                requester: watcher.player_id,
                accept: true,
            },
        )
        .await
        .unwrap();
    state
        .start_spectating(&watcher.session_token, local_party[0].player_id)
        .await
        .unwrap();

    let fed_party = party(&community, &state).await;
    let fed_captain = &fed_party[0].session_token;
    let fed_member = &fed_party[1].session_token;
    let pool = Uuid::new_v4();
    let fed_intent = state
        .federated_join_party_or_solo(fed_captain, pool, "duo".into(), 2)
        .await
        .unwrap();
    let fed_room = Uuid::new_v4();
    state
        .federated_project(fed_intent.ticket, "offered", Some(fed_room), None, None)
        .await
        .unwrap();
    for token in [fed_captain, fed_member] {
        state
            .federated_action_as(token, fed_intent.ticket, Some(fed_room), false)
            .await
            .unwrap();
    }
    state
        .federated_project(
            fed_intent.ticket,
            "playing",
            Some(fed_room),
            Some("localhost:9001".into()),
            None,
        )
        .await
        .unwrap();

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_match_finished BEFORE INSERT ON events
         WHEN json_extract(NEW.body,'$.type')='match_finished'
         BEGIN SELECT RAISE(ABORT, 'injected settlement failure'); END;",
    )
    .unwrap();

    let blue_win = serde_json::to_value(Winner {
        winner: TestTeam::Blue,
    })
    .unwrap();
    assert!(state.finish_match(local_room, blue_win.clone()).is_err());
    assert!(
        state
            .federated_project(
                fed_intent.ticket,
                "finished",
                Some(fed_room),
                None,
                Some(blue_win.clone()),
            )
            .await
            .is_err()
    );

    assert_eq!(
        db.query_row(
            "SELECT phase FROM matches WHERE id=?",
            [local_room.to_string()],
            |row| row.get::<_, String>(0),
        )
        .unwrap(),
        "playing"
    );
    assert_eq!(
        db.query_row(
            "SELECT phase FROM federated_queue WHERE ticket=?",
            [fed_intent.ticket.to_string()],
            |row| row.get::<_, String>(0),
        )
        .unwrap(),
        "playing"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM spectator_sessions WHERE match_id=?",
            [local_room.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM community_party_queues", [], |row| row
            .get::<_, i64>(0),)
            .unwrap(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE json_extract(body,'$.type') IN ('match_finished','spectator_left')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM native_settlements WHERE room IN (?,?)",
            rusqlite::params![local_room.to_string(), fed_room.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );

    drop(community);
    drop(state);
    let reopened = AppState::open(config.clone(), host.clone()).unwrap();
    for token in [local_captain, local_member, fed_captain, fed_member] {
        assert_eq!(
            reopened.profile(token).await.unwrap().lobby.unwrap().phase,
            "playing"
        );
    }
    assert_eq!(
        reopened
            .profile(&watcher.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .phase,
        "spectating"
    );

    db.execute_batch("DROP TRIGGER reject_match_finished")
        .unwrap();
    reopened.finish_match(local_room, blue_win.clone()).unwrap();
    reopened
        .federated_project(
            fed_intent.ticket,
            "finished",
            Some(fed_room),
            None,
            Some(blue_win.clone()),
        )
        .await
        .unwrap();

    assert_eq!(
        db.query_row("SELECT count(*) FROM spectator_sessions", [], |row| row
            .get::<_, i64>(0),)
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM community_party_queues", [], |row| row
            .get::<_, i64>(0),)
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE player=? AND json_extract(body,'$.type')='spectator_left'",
            [watcher.player_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM native_settlements WHERE room IN (?,?)",
            rusqlite::params![local_room.to_string(), fed_room.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        2
    );

    drop(reopened);
    let settled = AppState::open(config, host).unwrap();
    for token in [local_captain, local_member, fed_captain, fed_member] {
        let lobby = settled.profile(token).await.unwrap().lobby.unwrap();
        assert_eq!(lobby.phase, "finished");
        assert_eq!(lobby.result.as_ref(), Some(&blue_win));
        assert!(lobby.settled_at_ms.is_some());
        let notice = settled
            .next_notification(token, 0, true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            notice.kind(),
            Some(halcyon_platform::EventKind::MatchFinished)
        );
    }
    for player_id in [
        local_party[0].player_id,
        local_party[1].player_id,
        fed_party[0].player_id,
        fed_party[1].player_id,
    ] {
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM notification_events ne JOIN events e ON e.cursor=ne.event_cursor
                 WHERE ne.player=? AND json_extract(e.body,'$.type')='match_finished'",
                [player_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }
    for token in [local_captain, local_member] {
        settled.acknowledge_post_match(token).await.unwrap();
        assert!(settled.profile(token).await.unwrap().lobby.is_none());
    }
    assert!(matches!(
        settled.federated_release(fed_intent.ticket).await,
        Err(PlatformError::Conflict(_))
    ));
    settled
        .federated_acknowledge(fed_captain, fed_intent.ticket)
        .await
        .unwrap();
    settled
        .federated_acknowledge(fed_captain, fed_intent.ticket)
        .await
        .unwrap();
    assert!(settled.profile(fed_captain).await.unwrap().lobby.is_none());
    assert_eq!(
        settled
            .profile(fed_member)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .phase,
        "finished"
    );
    settled
        .federated_acknowledge(fed_member, fed_intent.ticket)
        .await
        .unwrap();
    assert!(settled.profile(fed_member).await.unwrap().lobby.is_none());
}

#[tokio::test]
async fn abort_match_rolls_back_atomically_and_persists_idempotently() {
    use halcyon_community::Community;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("abort.sqlite");
    let config = PlatformConfig {
        database_path: path.clone(),
        public_address: "localhost:8000".into(),
        seats_per_match: 2,
    };
    let host = Arc::new(Host::default());
    let state = AppState::open(config.clone(), host.clone()).unwrap();
    let community = Community::open(&path).unwrap();
    let players = party(&community, &state).await;
    let captain = &players[0].session_token;
    let member = &players[1].session_token;
    state
        .join_party_or_solo(captain, "duo".into(), 2)
        .await
        .unwrap();
    let room = state
        .profile(captain)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    for token in [captain, member] {
        state.accept(token, room).await.unwrap();
    }

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_match_aborted BEFORE INSERT ON events
         WHEN json_extract(NEW.body,'$.type')='match_aborted'
         BEGIN SELECT RAISE(ABORT, 'injected abort failure'); END;",
    )
    .unwrap();
    assert!(state.abort_match(room).is_err());
    assert_eq!(
        db.query_row(
            "SELECT phase FROM matches WHERE id=?",
            [room.to_string()],
            |row| { row.get::<_, String>(0) }
        )
        .unwrap(),
        "playing"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM community_party_queues", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM tickets WHERE match_id=?",
            [room.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        2
    );

    db.execute_batch("DROP TRIGGER reject_match_aborted")
        .unwrap();
    state.abort_match(room).unwrap();
    state.abort_match(room).unwrap();
    assert!(matches!(
        state.finish_match(
            room,
            serde_json::to_value(Winner {
                winner: TestTeam::Blue,
            })
            .unwrap()
        ),
        Err(PlatformError::Conflict(_))
    ));
    drop(community);
    drop(state);

    let reopened = AppState::open(config, host).unwrap();
    for token in [captain, member] {
        assert!(reopened.profile(token).await.unwrap().lobby.is_none());
    }
    reopened.abort_match(room).unwrap();
}

#[derive(Default)]
struct ModeRecordingHost(
    std::sync::Mutex<Vec<(String, usize, Option<halcyon_platform::BotDifficulty>)>>,
);

impl MatchHost for ModeRecordingHost {
    fn reserve(&self, reservation: Reservation) -> HostResult<HostedMatch> {
        self.0.lock().unwrap().push((
            reservation.mode,
            reservation.players.len(),
            reservation.difficulty,
        ));
        Ok(HostedMatch {
            address: "127.0.0.1:8765".into(),
        })
    }
}

#[tokio::test]
async fn solo_practice_and_blitz_queue_aliases_match_expected_human_seats() {
    use halcyon_platform::PublicMatches as _;
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ModeRecordingHost::default());
    let state = AppState::open(
        PlatformConfig {
            database_path: dir.path().join("queues.sqlite"),
            public_address: "localhost:8000".into(),
            seats_per_match: 10,
        },
        host.clone(),
    )
    .unwrap();

    for (mode, difficulty) in [
        (
            "blitz_bots_solo",
            Some(halcyon_platform::BotDifficulty::Medium),
        ),
        ("solo_bots", Some(halcyon_platform::BotDifficulty::Easy)),
        (
            "standard_bots_solo",
            Some(halcyon_platform::BotDifficulty::Hard),
        ),
        (
            "battle_royale_bots_solo",
            Some(halcyon_platform::BotDifficulty::VeryEasy),
        ),
        ("5v5_practice", None),
    ] {
        assert_eq!(state.seats_for_mode(mode), 1, "{mode}");
        let guest = state.create_guest(format!("Solo_{mode}")).await.unwrap();
        assert!(
            state
                .join_with_seats(&guest.session_token, mode.into(), 6)
                .await
                .is_err()
        );
        state
            .enqueue(&guest.session_token, mode.into(), difficulty)
            .await
            .unwrap();
        let match_id = state
            .profile(&guest.session_token)
            .await
            .unwrap()
            .lobby
            .and_then(|l| l.match_id)
            .expect(mode);
        state.accept(&guest.session_token, match_id).await.unwrap();
    }

    for pvp_blitz in ["blitz_pvp_revamp", "blitz_pvp_pure"] {
        assert_eq!(state.seats_for_mode(pvp_blitz), 6, "{pvp_blitz}");
        let mut tokens = Vec::with_capacity(6);
        for seat in 0..6 {
            let guest = state
                .create_guest(format!("Blitz_{pvp_blitz}_{seat}"))
                .await
                .unwrap();
            state
                .enqueue(&guest.session_token, pvp_blitz.into(), None)
                .await
                .unwrap();
            tokens.push(guest.session_token);
        }
        let match_id = state
            .profile(&tokens[0])
            .await
            .unwrap()
            .lobby
            .and_then(|l| l.match_id)
            .expect(pvp_blitz);
        for token in &tokens {
            state.accept(token, match_id).await.unwrap();
        }
    }

    let recorded = host.0.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            (
                "blitz_bots_solo".to_string(),
                1,
                Some(halcyon_platform::BotDifficulty::Medium)
            ),
            (
                "solo_bots".to_string(),
                1,
                Some(halcyon_platform::BotDifficulty::Easy)
            ),
            (
                "standard_bots_solo".to_string(),
                1,
                Some(halcyon_platform::BotDifficulty::Hard)
            ),
            (
                "battle_royale_bots_solo".to_string(),
                1,
                Some(halcyon_platform::BotDifficulty::VeryEasy)
            ),
            ("5v5_practice".to_string(), 1, None),
            ("blitz_pvp_revamp".to_string(), 6, None),
            ("blitz_pvp_pure".to_string(), 6, None),
        ]
    );
}

#[derive(serde::Serialize)]
struct RankedPlayerOutcome<'a> {
    team: u8,
    victory: bool,
    hero: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    afk: Option<bool>,
}

#[derive(serde::Serialize)]
struct RankedFinish<'a> {
    reason: &'a str,
    deserters: Vec<String>,
    players: std::collections::BTreeMap<String, RankedPlayerOutcome<'a>>,
}

#[tokio::test]
async fn ranked_settlement_and_escalating_penalties_enforce_queue_lockouts() {
    #[derive(Default)]
    struct AnyHost;
    impl MatchHost for AnyHost {
        fn reserve(&self, _: Reservation) -> HostResult<HostedMatch> {
            Ok(HostedMatch {
                address: "localhost:9100".into(),
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ranked.sqlite");
    let state = AppState::open(
        PlatformConfig {
            database_path: db_path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        Arc::new(AnyHost),
    )
    .unwrap();

    let p1 = state.create_guest("Winner".into()).await.unwrap();
    let p2 = state.create_guest("Deserter".into()).await.unwrap();

    // Two offer rejections escalate to an active lockout.
    for _ in 0..2 {
        state
            .join(&p1.session_token, "5v5_pvp_casual".into())
            .await
            .unwrap();
        state
            .join(&p2.session_token, "5v5_pvp_casual".into())
            .await
            .unwrap();
        let room = state
            .profile(&p2.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .unwrap();
        assert!(
            state
                .reject_local_offer(&p2.session_token, room)
                .await
                .unwrap()
        );
        state.leave(&p1.session_token).await.unwrap();
    }
    assert!(matches!(
        state.join(&p2.session_token, "5v5_pvp_casual".into()).await,
        Err(PlatformError::Conflict(_))
    ));

    // Clear offer-rejection lockout to exercise ranked AFK + LPQ settlement.
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute(
        "UPDATE player_penalties SET locked_until_ms = 0 WHERE player = ?",
        [p2.player_id.to_string()],
    )
    .unwrap();

    state
        .join(&p1.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    state
        .join(&p2.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    let room = state
        .profile(&p1.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    state.accept(&p1.session_token, room).await.unwrap();
    state.accept(&p2.session_token, room).await.unwrap();

    let finish = serde_json::to_value(RankedFinish {
        reason: "completed",
        deserters: vec![p2.player_id.to_string()],
        players: std::collections::BTreeMap::from([
            (
                p1.player_id.to_string(),
                RankedPlayerOutcome {
                    team: 0,
                    victory: true,
                    hero: "Ringo",
                    afk: None,
                },
            ),
            (
                p2.player_id.to_string(),
                RankedPlayerOutcome {
                    team: 1,
                    victory: false,
                    hero: "Catherine",
                    afk: Some(true),
                },
            ),
        ]),
    })
    .unwrap();
    state.finish_match(room, finish).unwrap();
    state
        .acknowledge_post_match(&p1.session_token)
        .await
        .unwrap();
    state
        .acknowledge_post_match(&p2.session_token)
        .await
        .unwrap();

    let mut orm = halcyon_storage::DatabaseAddress::new(&db_path)
        .connect()
        .unwrap();
    let r1 = halcyon_storage::ce_stats::read_player_ratings(&mut orm, &p1.player_id.to_string())
        .unwrap();
    assert_eq!(r1.mmr_5v5, 1216);
    assert!(r1.vst_5v5 > 0.0);
    assert_eq!(r1.account_xp, 120);
    assert_eq!(r1.account_level, 2);

    let pen2 =
        halcyon_storage::ce_stats::read_player_penalties(&mut orm, &p2.player_id.to_string())
            .unwrap();
    assert_eq!(pen2.afk_count, 1);
    assert_eq!(pen2.lpq_matches_remaining, 2);
    assert!(matches!(
        state.join(&p2.session_token, "5v5_pvp_ranked".into()).await,
        Err(PlatformError::Conflict(_))
    ));

    // Expire lockout timer: ranked remains blocked by LPQ while casual is open and clears LPQ.
    raw.execute(
        "UPDATE player_penalties SET locked_until_ms = 0 WHERE player = ?",
        [p2.player_id.to_string()],
    )
    .unwrap();
    assert!(matches!(
        state.join(&p2.session_token, "5v5_pvp_ranked".into()).await,
        Err(PlatformError::Conflict(_))
    ));
    for _ in 0..2 {
        state
            .join(&p1.session_token, "5v5_pvp_casual".into())
            .await
            .unwrap();
        state
            .join(&p2.session_token, "5v5_pvp_casual".into())
            .await
            .unwrap();
        let casual_room = state
            .profile(&p1.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .unwrap();
        state.accept(&p1.session_token, casual_room).await.unwrap();
        state.accept(&p2.session_token, casual_room).await.unwrap();
        let clean = serde_json::to_value(RankedFinish {
            reason: "completed",
            deserters: Vec::new(),
            players: std::collections::BTreeMap::from([
                (
                    p1.player_id.to_string(),
                    RankedPlayerOutcome {
                        team: 0,
                        victory: true,
                        hero: "Ringo",
                        afk: None,
                    },
                ),
                (
                    p2.player_id.to_string(),
                    RankedPlayerOutcome {
                        team: 1,
                        victory: false,
                        hero: "Catherine",
                        afk: None,
                    },
                ),
            ]),
        })
        .unwrap();
        state.finish_match(casual_room, clean).unwrap();
        state
            .acknowledge_post_match(&p1.session_token)
            .await
            .unwrap();
        state
            .acknowledge_post_match(&p2.session_token)
            .await
            .unwrap();
    }
    let pen2_after =
        halcyon_storage::ce_stats::read_player_penalties(&mut orm, &p2.player_id.to_string())
            .unwrap();
    assert_eq!(pen2_after.lpq_matches_remaining, 0);
    state
        .join(&p2.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
}

#[tokio::test]
async fn local_matchmaking_respects_mmr_spread_and_balances_teams() {
    #[derive(Default)]
    struct AnyHost;
    impl MatchHost for AnyHost {
        fn reserve(&self, _: Reservation) -> HostResult<HostedMatch> {
            Ok(HostedMatch {
                address: "localhost:9101".into(),
            })
        }
    }

    let teams = halcyon_platform::plan_teams_for_mode_with_mmr(
        "5v5_pvp_ranked",
        &[2, 2, 1, 1, 1, 1, 1, 1],
        &[1300, 1200, 1200, 1300, 1250, 1250, 1250, 1250],
    );
    assert_eq!(teams.len(), 10);
    assert_eq!(teams[0], teams[1]);
    assert_eq!(teams[2], teams[3]);
    assert_ne!(teams[0], teams[2]);

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("mmr_spread.sqlite");
    let state = AppState::open(
        PlatformConfig {
            database_path: db_path.clone(),
            public_address: "localhost:8000".into(),
            seats_per_match: 2,
        },
        Arc::new(AnyHost),
    )
    .unwrap();

    let low = state.create_guest("Low".into()).await.unwrap();
    let high = state.create_guest("High".into()).await.unwrap();
    let near = state.create_guest("Near".into()).await.unwrap();
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute(
        "UPDATE player_ratings SET mmr_5v5 = 1000 WHERE player = ?",
        [low.player_id.to_string()],
    )
    .unwrap();
    raw.execute(
        "UPDATE player_ratings SET mmr_5v5 = 1400 WHERE player = ?",
        [high.player_id.to_string()],
    )
    .unwrap();
    raw.execute(
        "UPDATE player_ratings SET mmr_5v5 = 1060 WHERE player = ?",
        [near.player_id.to_string()],
    )
    .unwrap();

    state
        .join(&low.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    state
        .join(&high.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    assert!(
        state
            .profile(&low.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .is_none()
    );

    // Near MMR player matches Low immediately while High stays queued.
    state
        .join(&near.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    let matched_room = state
        .profile(&low.session_token)
        .await
        .unwrap()
        .lobby
        .unwrap()
        .match_id
        .unwrap();
    assert_eq!(
        state
            .profile(&near.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id,
        Some(matched_room)
    );
    assert!(
        state
            .profile(&high.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .is_none()
    );

    // Backdating High's queued_at_ms by 25s expands spread to 150 + 25*15 = 525 >= 400.
    raw.execute(
        "UPDATE tickets SET queued_at_ms = queued_at_ms - 25000 WHERE player = ?",
        [high.player_id.to_string()],
    )
    .unwrap();
    let other_low = state.create_guest("OtherLow".into()).await.unwrap();
    raw.execute(
        "UPDATE player_ratings SET mmr_5v5 = 1000 WHERE player = ?",
        [other_low.player_id.to_string()],
    )
    .unwrap();
    state
        .join(&other_low.session_token, "5v5_pvp_ranked".into())
        .await
        .unwrap();
    assert!(
        state
            .profile(&high.session_token)
            .await
            .unwrap()
            .lobby
            .unwrap()
            .match_id
            .is_some()
    );
}
