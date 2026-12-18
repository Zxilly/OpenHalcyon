//! Compatibility layer for Android and Windows Community Edition clients.
//!
//! ## Transport & TLS compatibility boundary
//!
//! `halcyon-ce-platform` exposes transport-agnostic [`axum::Router`] instances
//! ([`Platform::bootstrap`], [`Platform::rpc`], [`Platform::notifications`], and
//! [`Platform::public_api_with_rate_limit`]) and configures **no** TLS listener,
//! protocol-version floor, or cipher-suite filter internally. TLS termination is
//! owned by the host application (`crates/server/src/application.rs`, which uses
//! `axum-server` + `rustls` with the `ring` crypto provider and TLS 1.2 enabled).
//!
//! Note for strict legacy CE 4.13.4 deployments: `rustls` + `ring` offers TLS 1.3
//! and TLS 1.2 ECDHE-AEAD cipher suites only and does not implement legacy CBC/SHA1
//! suites (`TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA` / OpenSSL `ECDHE-RSA-AES128-SHA`).
//! While `halcyon-ce-platform` places no restriction on TLS negotiation, clients
//! restricted solely to `ECDHE-RSA-AES128-SHA` require an RSA leaf certificate
//! and an OpenSSL-capable TLS terminator (`DEFAULT@SECLEVEL=2`).
pub use halcyon_types::ce::{LobbyState, RpcMethod};

mod auth;
mod catalog;
mod match_flow;
mod notify;
mod rpc;
mod social;
mod store;

pub use auth::{
    PLAYER_TAG_HEX_LEN, ProviderConfig, ProviderProduct, TRUNCATED_JWT_WINDOW_BYTES,
    extract_truncated_jwt_tag, player_truncation_tag,
};
pub use catalog::TalentProgress;
pub use halcyon_platform::{RateLimitConfig, RateLimitErrorBody};
pub use match_flow::PingSite;

use auth::Tokens;
use axum::Router;
use halcyon_platform::{AppState, PlatformError, wrap_rate_limit};
use halcyon_types::{HostError, PeerPlayPort};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::Path as FsPath,
    sync::{Arc, Mutex},
};
use store::meta::Meta;
use thiserror::Error;
use uuid::Uuid;

pub(crate) use rpc::dispatch::{expiry_in, now};

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid arguments")]
    Invalid,
    #[error("invalid credentials")]
    Unauthorized,
    #[error("unsupported method")]
    Unsupported,
    #[error("{0}")]
    Unavailable(&'static str),
    #[error(transparent)]
    Community(#[from] halcyon_community::CommunityError),
    #[error("internal platform error")]
    Internal,
    #[error("metadata storage error")]
    Storage(#[from] halcyon_storage::Error),
    #[error("ORM storage error")]
    Orm(#[from] diesel::result::Error),
    #[error("{0}")]
    Config(&'static str),
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl From<HostError> for Error {
    fn from(error: HostError) -> Self {
        Self::Platform(error.into())
    }
}

/// Native bootstrap revision and session-specific RPC representation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClientBuild {
    #[default]
    #[serde(rename = "android-147219")]
    Android147219,
    #[serde(rename = "windows-102405")]
    Windows102405,
}

impl ClientBuild {
    pub const ALL: [Self; 2] = [Self::Android147219, Self::Windows102405];

    fn from_revision(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|build| build.revision().to_string() == value)
    }

    pub const fn revision(self) -> u32 {
        match self {
            Self::Android147219 => 147219,
            Self::Windows102405 => 102405,
        }
    }
}

pub struct Config {
    /// Public host:port returned by bootstrap.
    pub authority: String,
    /// Public plaintext notify HTTP and WS authority.
    pub notify_authority: String,
}

pub struct Platform {
    client_build: Option<ClientBuild>,
    started_at_secs: u64,
    pub(crate) game_data: Option<Arc<halcyon_data::GameData>>,
    pub(crate) app: AppState,
    pub(crate) config: Config,
    pub(crate) tokens: Tokens,
    pub(crate) grants: notify::Grants,
    pub(crate) native_state_updates: bool,
    pub(crate) unlock_all_talents: bool,
    pub(crate) xmpp: social::xmpp::Chat,
    pub(crate) sites: match_flow::ping::Sites,
    pub(crate) versions: Mutex<HashMap<Uuid, rpc::wire::StateRevision>>,
    pub(crate) queue_order: rpc::queue_order::QueueOrder,
    pub(crate) meta: Meta,
    pub(crate) provider: Option<auth::provider::Verifier>,
    pub(crate) community: halcyon_community::Community,
    pub(crate) content: catalog::content::Content,
    pub(crate) peers: Option<Arc<dyn PeerPlayPort>>,
    pub(crate) talents: catalog::talents::Catalog,
    pub(crate) skins: Value,
    pub(crate) archived_manifests: bool,
    pub(crate) rate_limit: RateLimitConfig,
}

impl Platform {
    pub fn new(
        app: AppState,
        config: Config,
        secret: &[u8],
        database: &FsPath,
        manifests: Option<&FsPath>,
    ) -> Result<Arc<Self>, Error> {
        rpc::dispatch::create_platform(app, config, secret, database, manifests)
    }

    pub fn supported_builds(&self) -> impl Iterator<Item = ClientBuild> {
        ClientBuild::ALL
            .into_iter()
            .filter(|build| self.client_build.is_none_or(|pin| pin == *build))
    }

    /// Restrict the default dual-build service to one client contract before mounting any of the platform routers.
    pub fn configure_client_build(
        platform: &mut Arc<Self>,
        build: ClientBuild,
    ) -> Result<(), Error> {
        Arc::get_mut(platform)
            .ok_or(Error::Config(
                "configure client build before sharing the platform",
            ))?
            .client_build = Some(build);
        Ok(())
    }

    /// Attach the same immutable pack used by the match host before routing requests.
    pub fn configure_game_data(
        platform: &mut Arc<Self>,
        data: Option<Arc<halcyon_data::GameData>>,
    ) -> Result<(), Error> {
        rpc::dispatch::attach_game_data(platform, data)
    }

    /// Opt in to the native client's state subscription.
    pub fn configure_native_state_updates(
        platform: &mut Arc<Self>,
        enabled: bool,
    ) -> Result<(), Error> {
        Arc::get_mut(platform)
            .ok_or(Error::Config(
                "configure state updates before sharing the platform",
            ))?
            .native_state_updates = enabled;
        Ok(())
    }

    /// Unlock all hero talents with Vainglory CE official guest levels (`10/10/5`).
    pub fn configure_unlock_all_talents(
        platform: &mut Arc<Self>,
        enabled: bool,
    ) -> Result<(), Error> {
        Arc::get_mut(platform)
            .ok_or(Error::Config(
                "configure talent defaults before sharing the platform",
            ))?
            .unlock_all_talents = enabled;
        Ok(())
    }

    /// Configure HTTP, CE RPC, and WebSocket/chat handshake rate limits before sharing the platform.
    pub fn configure_rate_limit(
        platform: &mut Arc<Self>,
        config: RateLimitConfig,
    ) -> Result<(), Error> {
        config.validate().map_err(Error::Config)?;
        Arc::get_mut(platform)
            .ok_or(Error::Config(
                "configure rate limit before sharing the platform",
            ))?
            .rate_limit = config;
        Ok(())
    }

    pub fn with_peers(
        app: AppState,
        config: Config,
        secret: &[u8],
        database: &FsPath,
        manifests: Option<&FsPath>,
        peers: Arc<dyn PeerPlayPort>,
    ) -> Result<Arc<Self>, Error> {
        rpc::dispatch::with_peers_platform(app, config, secret, database, manifests, peers)
    }

    pub(crate) async fn accept(&self, session: &str, id: Uuid) -> Result<(), Error> {
        halcyon_platform::PublicMatches::accept_offer(self, session, id).await?;
        Ok(())
    }

    pub fn bootstrap(self: &Arc<Self>) -> Router {
        self.bootstrap_with_rate_limit(self.rate_limit.clone())
    }

    pub fn bootstrap_with_rate_limit(self: &Arc<Self>, config: RateLimitConfig) -> Router {
        wrap_rate_limit(rpc::dispatch::bootstrap_router(self.clone()), config)
    }

    pub fn rpc(self: &Arc<Self>) -> Router {
        self.rpc_with_rate_limit(self.rate_limit.clone())
    }

    pub fn rpc_with_rate_limit(self: &Arc<Self>, config: RateLimitConfig) -> Router {
        wrap_rate_limit(rpc::dispatch::rpc_router(self.clone()), config)
    }

    pub fn notifications(self: &Arc<Self>) -> Router {
        self.notifications_with_rate_limit(self.rate_limit.clone())
    }

    pub fn notifications_with_rate_limit(self: &Arc<Self>, config: RateLimitConfig) -> Router {
        wrap_rate_limit(rpc::dispatch::notify_router(self.clone()), config)
    }

    pub fn public_api_with_rate_limit(self: &Arc<Self>, config: RateLimitConfig) -> Router {
        halcyon_platform::router_with_matches_and_rate_limit(self.app.clone(), self.clone(), config)
    }
}

#[cfg(test)]
mod rate_limit_tests {
    use super::*;
    use crate::auth::Scope;
    use axum::{
        body::{Body, to_bytes},
        extract::ConnectInfo,
        http::{Request, StatusCode, header},
    };
    use halcyon_platform::{HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation};
    use serde::{Deserialize, Serialize};
    use std::{
        net::{IpAddr, Ipv4Addr, SocketAddr},
        time::Duration,
    };
    use tower::ServiceExt;

    #[derive(Clone, Default)]
    struct DummyHost;

    impl MatchHost for DummyHost {
        fn reserve(&self, _req: Reservation) -> HostResult<HostedMatch> {
            Ok(HostedMatch {
                address: "127.0.0.1:12345".into(),
            })
        }
    }

    #[derive(Serialize)]
    struct RpcCallBody<P> {
        method: &'static str,
        params: P,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RpcReplyEnvelope {
        code: i32,
        session_token: String,
    }

    fn test_platform(dir: &FsPath) -> Arc<Platform> {
        let app = AppState::open(
            PlatformConfig {
                database_path: dir.join("ce.sqlite"),
                public_address: "127.0.0.1:8443".into(),
                seats_per_match: 10,
            },
            Arc::new(DummyHost),
        )
        .unwrap();
        let secret = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        Platform::new(
            app,
            Config {
                authority: "127.0.0.1:8443".into(),
                notify_authority: "127.0.0.1:2112".into(),
            },
            &secret,
            &dir.join("ce.sqlite"),
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn post_match_acknowledgement_precedes_waiting_update_and_requeue() {
        use std::{future::Future, pin::pin, task::Context};

        #[derive(Serialize)]
        struct Lobby {
            lobby: &'static str,
            difficulty: &'static str,
        }
        #[derive(Serialize)]
        struct ResultBody {
            winner: u8,
        }

        let dir = tempfile::tempdir().unwrap();
        let platform = test_platform(dir.path());
        let guest = platform.app.create_guest("CeA".into()).await.unwrap();
        let token = platform
            .tokens
            .sign(
                guest.player_id,
                &guest.session_token,
                Scope::Session,
                ClientBuild::default(),
            )
            .unwrap();
        let invoke = |method: RpcMethod, body: Vec<u8>| {
            let request = rpc::dispatch::rpc(
                axum::extract::State(platform.clone()),
                axum::extract::Path(method.as_str().to_owned()),
                body.into(),
            );
            async move { serde_json::to_value(request.await.0).unwrap() }
        };
        let token_body = |method: RpcMethod| {
            serde_json::to_vec(&RpcCallBody {
                method: method.as_str(),
                params: (&token,),
            })
            .unwrap()
        };
        let join = || {
            let method = RpcMethod::JoinLobby;
            invoke(
                method,
                serde_json::to_vec(&RpcCallBody {
                    method: method.as_str(),
                    params: (
                        &token,
                        Lobby {
                            lobby: "blitz_bots_solo",
                            difficulty: "very_easy",
                        },
                        "147219",
                    ),
                })
                .unwrap(),
            )
        };
        let poll = || invoke(RpcMethod::Update, token_body(RpcMethod::Update));
        assert_eq!(join().await["code"], 0);
        assert_eq!(poll().await["returnValue"]["state"], "match_pending");
        let playing = poll().await["returnValue"].clone();
        let previous = playing["matchId"].as_str().unwrap();
        platform
            .app
            .finish_match(
                previous.parse().unwrap(),
                serde_json::to_value(ResultBody { winner: 0 }).unwrap(),
            )
            .unwrap();
        let old = tokio::time::timeout(Duration::from_secs(2), poll())
            .await
            .expect("post-match query finishes without an acknowledgement")["returnValue"]
            .clone();
        assert_eq!(old["state"], "post_match");

        // Queue requests at the first snapshot-read boundary in actual arrival order.
        // Holding the lane makes the overlap deterministic without sleeping.
        let lane = platform.queue_order.lock(guest.player_id).await;
        let exit_method = RpcMethod::NotifyExitPostMatch;
        let mut acknowledgement = pin!(invoke(exit_method, token_body(exit_method)));
        let mut update = pin!(poll());
        let mut requeue = pin!(join());
        let mut context = Context::from_waker(std::task::Waker::noop());
        assert!(acknowledgement.as_mut().poll(&mut context).is_pending());
        assert!(update.as_mut().poll(&mut context).is_pending());
        assert!(requeue.as_mut().poll(&mut context).is_pending());
        drop(lane);
        let (acknowledgement, update, requeue) = tokio::join!(acknowledgement, update, requeue);
        assert_eq!(acknowledgement["returnValue"]["success"], true);
        let menus = &update["returnValue"];
        assert_eq!(menus["state"], "menus");
        assert_eq!(menus["lastVersion"], old["version"]);
        assert_eq!(requeue["code"], 0);
        let offer = poll().await["returnValue"].clone();
        assert_eq!(offer["state"], "match_pending");
        assert_eq!(offer["lastVersion"], menus["version"]);
        let current = poll().await["returnValue"].clone();
        assert_eq!(current["state"], "playing");
        assert_ne!(current["matchId"].as_str(), Some(previous));

        let current_room = current["matchId"].as_str().unwrap().parse().unwrap();
        platform
            .app
            .finish_match(
                current_room,
                serde_json::to_value(ResultBody { winner: 0 }).unwrap(),
            )
            .unwrap();
        let previous = platform.app.profile(&guest.session_token).await.unwrap();
        let mut turn = Some(platform.queue_order.lock(guest.player_id).await);
        let mut acknowledgement = pin!(invoke(exit_method, token_body(exit_method)));
        let mut requeue = pin!(join());
        assert!(acknowledgement.as_mut().poll(&mut context).is_pending());
        assert!(requeue.as_mut().poll(&mut context).is_pending());
        let projection = platform.projected_state(&guest.session_token, &previous);
        let validation = rpc::dispatch::recheck_post_match(
            &platform,
            &guest.session_token,
            guest.player_id,
            current_room,
            &mut turn,
            projection,
        );
        let (validation, acknowledgement, requeue) =
            tokio::join!(validation, acknowledgement, requeue);
        assert_eq!(acknowledgement["returnValue"]["success"], true);
        assert_eq!(requeue["code"], 0);
        let (fresh, cached) = validation.unwrap();
        assert!(cached.is_none(), "the old result was acknowledged");
        let fresh = fresh.lobby.unwrap();
        assert_eq!(
            fresh.phase_kind(),
            Some(halcyon_platform::LobbyPhase::Offered)
        );
        let fresh_room = fresh.match_id.unwrap();
        assert_ne!(fresh_room, current_room);
        drop(turn);

        let other = platform.app.create_guest("CeB".into()).await.unwrap();
        let other_token = platform
            .tokens
            .sign(
                other.player_id,
                &other.session_token,
                Scope::Session,
                ClientBuild::default(),
            )
            .unwrap();
        let other_update = invoke(
            RpcMethod::Update,
            serde_json::to_vec(&RpcCallBody {
                method: RpcMethod::Update.as_str(),
                params: (&other_token,),
            })
            .unwrap(),
        );
        let (duplicate, other_update) =
            tokio::join!(invoke(exit_method, token_body(exit_method)), other_update);
        assert_eq!(
            duplicate["code"], -2,
            "a duplicate exit preserves the new offer"
        );
        assert_eq!(other_update["returnValue"]["state"], "menus");
        assert_eq!(poll().await["returnValue"]["state"], "match_pending");
        assert_eq!(
            poll().await["returnValue"]["matchId"],
            fresh_room.to_string()
        );
    }

    #[tokio::test]
    async fn configure_rate_limit_applies_to_bootstrap_rpc_and_ws_chat_handshakes() {
        let dir = tempfile::tempdir().unwrap();
        let mut platform = test_platform(dir.path());
        let strict = RateLimitConfig {
            enabled: true,
            requests_per_second: 20.0,
            burst: 2,
            ws_handshakes_per_second: 1.0,
            ws_burst: 1,
            max_buckets: 32,
            bucket_ttl_secs: 60,
            trust_proxy_headers: false,
        };
        Platform::configure_rate_limit(&mut platform, strict.clone()).unwrap();

        // Once shared, configure_rate_limit must reject mutation cleanly.
        let shared_copy = platform.clone();
        assert!(matches!(
            Platform::configure_rate_limit(&mut platform, strict.clone()),
            Err(Error::Config(_))
        ));
        drop(shared_copy);

        // 1. Bootstrap router enforces configured rate limit.
        let bootstrap = platform.bootstrap();
        let ip1 = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 4001);
        let ip2 = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)), 4002);
        for _ in 0..2 {
            let mut req = Request::get("/kindred/live/147219-status-redirect")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(ip1));
            assert_eq!(
                bootstrap.clone().oneshot(req).await.unwrap().status(),
                StatusCode::OK
            );
        }
        let mut req_limited = Request::get("/kindred/live/147219-status-redirect")
            .body(Body::empty())
            .unwrap();
        req_limited.extensions_mut().insert(ConnectInfo(ip1));
        let limited = bootstrap.clone().oneshot(req_limited).await.unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            limited
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let body: RateLimitErrorBody =
            serde_json::from_slice(&to_bytes(limited.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(body.error, "rate limit exceeded");

        // bootstrap_with_rate_limit overrides cleanly for other callers / IPs.
        let permissive = platform.bootstrap_with_rate_limit(RateLimitConfig::default());
        let mut req_p = Request::get("/kindred/live/147219-status-redirect")
            .body(Body::empty())
            .unwrap();
        req_p.extensions_mut().insert(ConnectInfo(ip2));
        assert_eq!(
            permissive.oneshot(req_p).await.unwrap().status(),
            StatusCode::OK
        );

        // 2. RPC router enforces per-IP unauthenticated limits & per-session isolation.
        let rpc = platform.rpc();
        let guest_a = platform.app.create_guest("CeA".into()).await.unwrap();
        let guest_b = platform.app.create_guest("CeB".into()).await.unwrap();
        let tok_a = platform
            .tokens
            .sign(
                guest_a.player_id,
                &guest_a.session_token,
                Scope::Session,
                ClientBuild::default(),
            )
            .unwrap();
        let tok_b = platform
            .tokens
            .sign(
                guest_b.player_id,
                &guest_b.session_token,
                Scope::Session,
                ClientBuild::default(),
            )
            .unwrap();

        let rpc_req = |method: &'static str, token: &str, ip: SocketAddr| {
            let payload = serde_json::to_vec(&RpcCallBody {
                method,
                params: [token],
            })
            .unwrap();
            let mut req = Request::post(format!("/JSONRpc/{method}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload))
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(ip));
            req
        };

        for _ in 0..2 {
            let res = rpc
                .clone()
                .oneshot(rpc_req("update", &tok_a, ip1))
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let parsed: RpcReplyEnvelope =
                serde_json::from_slice(&to_bytes(res.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            assert_eq!(parsed.code, 0);
            assert!(!parsed.session_token.is_empty());
        }
        let rpc_limited = rpc
            .clone()
            .oneshot(rpc_req("update", &tok_a, ip1))
            .await
            .unwrap();
        assert_eq!(rpc_limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(rpc_limited.headers().contains_key(header::RETRY_AFTER));

        // Session B on the exact same IP still succeeds because buckets are per-session.
        let rpc_b = rpc
            .clone()
            .oneshot(rpc_req("update", &tok_b, ip1))
            .await
            .unwrap();
        assert_eq!(rpc_b.status(), StatusCode::OK);

        // Refill restores session A.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let rpc_refilled = rpc
            .clone()
            .oneshot(rpc_req("update", &tok_a, ip1))
            .await
            .unwrap();
        assert_eq!(rpc_refilled.status(), StatusCode::OK);

        // 3. Notifications / chat WS handshake throttling (ws_burst = 1).
        let notify = platform.notifications();
        let grant = platform
            .grants
            .issue(&guest_a.session_token, guest_a.player_id)
            .unwrap();
        let ws_chat_req = |grant: Uuid, ip: SocketAddr| {
            let mut req = Request::get(format!("/chat/{grant}"))
                .header(header::UPGRADE, "websocket")
                .header(header::CONNECTION, "Upgrade")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("sec-websocket-version", "13")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(ip));
            req
        };
        let first_ws = notify
            .clone()
            .oneshot(ws_chat_req(grant, ip1))
            .await
            .unwrap();
        assert_ne!(first_ws.status(), StatusCode::TOO_MANY_REQUESTS);
        let second_ws = notify
            .clone()
            .oneshot(ws_chat_req(grant, ip1))
            .await
            .unwrap();
        assert_eq!(second_ws.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(second_ws.headers().contains_key(header::RETRY_AFTER));
    }

    #[test]
    fn configure_rate_limit_preserves_unique_ownership_for_with_xmpp() {
        let dir = tempfile::tempdir().unwrap();
        let mut platform = test_platform(dir.path());
        let strict = RateLimitConfig {
            enabled: true,
            requests_per_second: 20.0,
            burst: 2,
            ws_handshakes_per_second: 1.0,
            ws_burst: 1,
            max_buckets: 32,
            bucket_ttl_secs: 60,
            trust_proxy_headers: false,
        };

        assert!(matches!(
            Platform::configure_rate_limit(
                &mut platform,
                RateLimitConfig {
                    burst: 0,
                    ..strict.clone()
                },
            ),
            Err(Error::Config(_))
        ));

        Platform::configure_rate_limit(&mut platform, strict.clone()).unwrap();

        let shared_copy = platform.clone();
        assert!(matches!(
            Platform::configure_rate_limit(&mut platform, strict.clone()),
            Err(Error::Config(_))
        ));
        drop(shared_copy);

        let platform = platform.with_xmpp("127.0.0.1:5222").unwrap();
        assert_eq!(platform.rate_limit, strict);
    }
}
