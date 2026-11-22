use crate::native_rpc::{RpcEnvelope, android_guest};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use futures_util::StreamExt;
use halcyon_ce_platform::{
    Config, Platform, RateLimitConfig, RpcMethod, TRUNCATED_JWT_WINDOW_BYTES,
    extract_truncated_jwt_tag, player_truncation_tag,
};
use halcyon_platform::{AppState, HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

struct DummyHost;

impl MatchHost for DummyHost {
    fn reserve(&self, _reservation: Reservation) -> HostResult<HostedMatch> {
        Ok(HostedMatch {
            address: "127.0.0.1:7123".into(),
        })
    }
}

#[derive(Serialize)]
struct SoloLobbyJoin<'a> {
    lobby: &'a str,
    difficulty: &'a str,
}

#[derive(Serialize)]
struct PvpLobbyJoin<'a> {
    lobby: &'a str,
}

#[derive(Serialize)]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Serialize)]
struct MatchWinner {
    winner: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RpcReply<T> {
    code: i32,
    session_token: String,
    return_value: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuestReturn {
    #[serde(rename = "playerUUID")]
    player_uuid: String,
    start_session_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionReturn {
    #[serde(rename = "playerUUID")]
    player_uuid: Uuid,
    platform_url: String,
    notify_url: String,
    notify_fallback_url: String,
    state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateReturn {
    state: String,
    match_id: Option<Uuid>,
}

fn assert_compact_ce_json_bytes(body: &[u8], label: &str) {
    assert!(!body.is_empty(), "{label}: empty JSON body");
    assert!(
        !body.ends_with(b"\n"),
        "{label}: trailing newline breaks CE 4.13.4 parse_next loop"
    );
    assert!(
        !body.last().is_some_and(u8::is_ascii_whitespace),
        "{label}: trailing whitespace breaks CE 4.13.4 parse_next loop"
    );
    let mut stream = serde_json::Deserializer::from_slice(body).into_iter::<Value>();
    let first = stream
        .next()
        .unwrap_or_else(|| panic!("{label}: missing root JSON value"))
        .unwrap_or_else(|err| panic!("{label}: invalid JSON body: {err}"));
    assert!(
        first.is_object(),
        "{label}: expected JSON object root, got {first:?}"
    );
    assert_eq!(
        stream.byte_offset(),
        body.len(),
        "{label}: parser cursor did not land cleanly at EOF ({} != {})",
        stream.byte_offset(),
        body.len()
    );
    assert!(
        stream.next().is_none(),
        "{label}: unexpected trailing data after root JSON object"
    );
}

async fn rpc_bytes(
    router: &Router,
    method: &str,
    params: impl Serialize,
    content_type: &str,
) -> (StatusCode, Vec<u8>) {
    let payload = serde_json::to_vec(&RpcEnvelope { method, params }).unwrap();
    let req = Request::post(format!("/JSONRpc/{method}"))
        .header(header::HOST, "untrusted-header.invalid")
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(payload))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let content_header = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    assert_eq!(
        content_header.as_deref(),
        Some("application/json"),
        "RPC {method} must return application/json"
    );
    let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    assert_compact_ce_json_bytes(&body, method);
    (status, body.to_vec())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rpc_and_notify_json_responses_have_no_trailing_newline_or_whitespace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("framing.sqlite");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let notify_addr = listener.local_addr().unwrap();

    let app = AppState::open(
        PlatformConfig {
            database_path: db.clone(),
            public_address: "rpc.example.test:8443".into(),
            seats_per_match: 10,
        },
        Arc::new(DummyHost),
    )
    .unwrap();
    let mut platform = Platform::new(
        app.clone(),
        Config {
            authority: "rpc.example.test:8443".into(),
            notify_authority: notify_addr.to_string(),
        },
        &[0x55; 32],
        &db,
        None,
    )
    .unwrap();
    Platform::configure_game_data(
        &mut platform,
        Some(Arc::clone(halcyon_data::GameData::builtin())),
    )
    .unwrap();

    let rpc = platform.rpc();
    let notify_router = platform.notifications();
    let notify_task =
        tokio::spawn(async move { axum::serve(listener, notify_router).await.unwrap() });

    let (_, guest_raw) = rpc_bytes(
        &rpc,
        RpcMethod::CreateGuestPlayer.as_str(),
        android_guest("device-a", "0"),
        "application/x-www-form-urlencoded",
    )
    .await;
    let guest: RpcReply<GuestReturn> = serde_json::from_slice(&guest_raw).unwrap();
    assert_eq!(guest.code, 0);
    assert_eq!(
        guest.return_value.start_session_url,
        "https://rpc.example.test:8443"
    );

    let (_, lookup_raw) = rpc_bytes(
        &rpc,
        RpcMethod::GetPlayerForGuestAccount.as_str(),
        (&guest.return_value.player_uuid,),
        "application/json",
    )
    .await;
    let lookup: RpcReply<GuestReturn> = serde_json::from_slice(&lookup_raw).unwrap();
    assert_eq!(lookup.code, 0);

    let (_, session_raw) = rpc_bytes(
        &rpc,
        RpcMethod::StartSessionForPlayer.as_str(),
        (&lookup.return_value.player_uuid,),
        "application/x-www-form-urlencoded",
    )
    .await;
    let session: RpcReply<SessionReturn> = serde_json::from_slice(&session_raw).unwrap();
    assert_eq!(session.code, 0);
    assert_eq!(
        session.return_value.platform_url,
        "https://rpc.example.test:8443"
    );
    assert_eq!(session.return_value.state, "menus");

    let token = session.session_token;
    let ws_uri: axum::http::Uri = session.return_value.notify_url.parse().unwrap();
    let lp_uri: axum::http::Uri = session.return_value.notify_fallback_url.parse().unwrap();

    // Check WS notification text frame and HTTP long-poll / fallback framing.
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{notify_addr}{}", ws_uri.path()))
            .await
            .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_compact_ce_json_bytes(frame.into_text().unwrap().as_bytes(), "ws notify frame");

    let lp_resp = platform
        .notifications()
        .oneshot(Request::get(lp_uri.path()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(lp_resp.status(), StatusCode::OK);
    let lp_bytes = to_bytes(lp_resp.into_body(), 1024 * 1024).await.unwrap();
    assert_compact_ce_json_bytes(&lp_bytes, "GET /lp/{grant}");

    let ws_fallback_resp = platform
        .notifications()
        .oneshot(Request::get(ws_uri.path()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(ws_fallback_resp.status(), StatusCode::OK);
    let ws_fallback_bytes = to_bytes(ws_fallback_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_compact_ce_json_bytes(&ws_fallback_bytes, "GET /ws/{grant} fallback");

    // Exercise key gameplay/lobby/session RPC endpoints & error responses.
    let (_, info_raw) = rpc_bytes(
        &rpc,
        RpcMethod::GetPlayerInfo.as_str(),
        (&token,),
        "application/json",
    )
    .await;
    let info: RpcReply<Value> = serde_json::from_slice(&info_raw).unwrap();
    assert_eq!(info.code, 0);

    let _ = rpc_bytes(
        &rpc,
        RpcMethod::GetSkinManifest.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::GetTalentsData.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::JoinLobby.as_str(),
        (
            &info.session_token,
            SoloLobbyJoin {
                lobby: "5v5_bots_solo",
                difficulty: "very_easy",
            },
            "147219",
        ),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::Update.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let (_, playing_raw) = rpc_bytes(
        &rpc,
        RpcMethod::Update.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let playing: RpcReply<StateReturn> = serde_json::from_slice(&playing_raw).unwrap();
    assert_eq!(playing.return_value.state, "playing");
    let match_id = playing.return_value.match_id.unwrap();

    // Error envelopes (-2, -1, -32601, -32602) must also serialize compactly.
    let (_, reject_err) = rpc_bytes(
        &rpc,
        RpcMethod::RejectMatch.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    assert_eq!(
        serde_json::from_slice::<RpcReply<Value>>(&reject_err)
            .unwrap()
            .code,
        -2
    );
    let (_, unauth_err) = rpc_bytes(
        &rpc,
        RpcMethod::Update.as_str(),
        ("not-a-valid-jwt",),
        "application/json",
    )
    .await;
    assert_eq!(
        serde_json::from_slice::<RpcReply<Value>>(&unauth_err)
            .unwrap()
            .code,
        -1
    );
    let (_, unsupported_err) = rpc_bytes(
        &rpc,
        "nonexistentMethod",
        (&info.session_token,),
        "application/json",
    )
    .await;
    assert_eq!(
        serde_json::from_slice::<RpcReply<Value>>(&unsupported_err)
            .unwrap()
            .code,
        -32601
    );

    // Malformed raw JSON body -> -32602 error envelope with compact framing.
    let bad_req = Request::post("/JSONRpc/update")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{broken"))
        .unwrap();
    let bad_resp = rpc.clone().oneshot(bad_req).await.unwrap();
    let bad_bytes = to_bytes(bad_resp.into_body(), 4096).await.unwrap();
    assert_compact_ce_json_bytes(&bad_bytes, "malformed RPC body");

    // Link account and test Authenticate compact framing as well.
    app.finish_match(
        match_id,
        serde_json::to_value(MatchWinner { winner: 0 }).unwrap(),
    )
    .unwrap();
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::ExitLobby.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::NotifyExitPostMatch.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::LinkAccount.as_str(),
        (&info.session_token, "alice@example.test", "secret-pass"),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::Authenticate.as_str(),
        (Credentials {
            username: "alice@example.test",
            password: "secret-pass",
        },),
        "application/json",
    )
    .await;
    let _ = rpc_bytes(
        &rpc,
        RpcMethod::EndSession.as_str(),
        (&info.session_token,),
        "application/json",
    )
    .await;

    // Rate-limited 429 JSON response also has no trailing newline or whitespace.
    let strict_rpc = platform.rpc_with_rate_limit(RateLimitConfig {
        enabled: true,
        requests_per_second: 1.0,
        burst: 1,
        ws_handshakes_per_second: 1.0,
        ws_burst: 1,
        max_buckets: 16,
        bucket_ttl_secs: 60,
        trust_proxy_headers: false,
    });
    let ip = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9)), 4242);
    for expected in [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS] {
        let payload = serde_json::to_vec(&RpcEnvelope {
            method: RpcMethod::CreateGuestPlayer.as_str(),
            params: android_guest("device-rl", "0"),
        })
        .unwrap();
        let mut req = Request::post("/JSONRpc/createGuestPlayer")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(ip));
        let resp = strict_rpc.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), expected);
        let bytes = to_bytes(resp.into_body(), 16 * 1024).await.unwrap();
        assert_compact_ce_json_bytes(&bytes, "rate-limit response");
    }

    notify_task.abort();
}

#[tokio::test]
async fn rpc_jwt_tokens_preserve_unique_player_tag_under_63_byte_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("jwt63.sqlite");
    let app = AppState::open(
        PlatformConfig {
            database_path: db.clone(),
            public_address: "127.0.0.1:8443".into(),
            seats_per_match: 10,
        },
        Arc::new(DummyHost),
    )
    .unwrap();
    let platform = Platform::new(
        app,
        Config {
            authority: "127.0.0.1:8443".into(),
            notify_authority: "127.0.0.1:2112".into(),
        },
        &[0x77; 32],
        &db,
        None,
    )
    .unwrap();
    let rpc = platform.rpc();

    let mut sessions = Vec::new();
    for hwid in ["shared-clone-hwid", "shared-clone-hwid"] {
        let (_, guest_raw) = rpc_bytes(
            &rpc,
            RpcMethod::CreateGuestPlayer.as_str(),
            android_guest(hwid, "0"),
            "application/json",
        )
        .await;
        let guest: RpcReply<GuestReturn> = serde_json::from_slice(&guest_raw).unwrap();
        let guest_jwt = guest.return_value.player_uuid;
        assert!(guest_jwt.len() > TRUNCATED_JWT_WINDOW_BYTES);

        let (_, session_raw) = rpc_bytes(
            &rpc,
            RpcMethod::StartSessionForPlayer.as_str(),
            (&guest_jwt,),
            "application/json",
        )
        .await;
        let session: RpcReply<SessionReturn> = serde_json::from_slice(&session_raw).unwrap();
        let player_id = session.return_value.player_uuid;
        let expected_tag = player_truncation_tag(player_id);

        // Guest JWT and Session JWT both carry the same player's tag within [:63].
        assert_eq!(
            extract_truncated_jwt_tag(&guest_jwt[..TRUNCATED_JWT_WINDOW_BYTES]),
            Some(expected_tag.clone())
        );
        assert_eq!(
            extract_truncated_jwt_tag(&session.session_token[..TRUNCATED_JWT_WINDOW_BYTES]),
            Some(expected_tag.clone())
        );

        // Subsequent RPC calls rotate the sessionToken while keeping the 63-byte prefix stable.
        let (_, rotated_raw) = rpc_bytes(
            &rpc,
            RpcMethod::JoinLobby.as_str(),
            (
                &session.session_token,
                PvpLobbyJoin {
                    lobby: "casual_aral",
                },
                "147219",
            ),
            "application/json",
        )
        .await;
        let rotated: RpcReply<Value> = serde_json::from_slice(&rotated_raw).unwrap();
        assert_ne!(rotated.session_token, session.session_token);
        assert_eq!(
            &rotated.session_token[..TRUNCATED_JWT_WINDOW_BYTES],
            &session.session_token[..TRUNCATED_JWT_WINDOW_BYTES]
        );
        assert_eq!(
            extract_truncated_jwt_tag(&rotated.session_token[..TRUNCATED_JWT_WINDOW_BYTES]),
            Some(expected_tag)
        );

        sessions.push((player_id, session.session_token));
    }

    assert_ne!(sessions[0].0, sessions[1].0);
    assert_ne!(
        &sessions[0].1[..TRUNCATED_JWT_WINDOW_BYTES],
        &sessions[1].1[..TRUNCATED_JWT_WINDOW_BYTES],
        "distinct players must not collide under CE 4.13.4's 63-byte c2s 1000 truncation"
    );
}
