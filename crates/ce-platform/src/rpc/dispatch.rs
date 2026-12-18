use std::{
    path::Path as FsPath,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    routing::{get, post},
};
use halcyon_platform::{
    AppState, BotDifficulty, Guest, LobbyPhase, PlatformError, PlayerProfile, PublicMatches,
};
use halcyon_types::{
    PeerPlayPort,
    ce::{KnownQueue, LobbyState, RpcMethod},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{
    queue_diagnostic,
    wire::{CompactJson, Empty, PlayerHandle, Seconds, StateRevision, StateSnapshot, Success},
};
use crate::{
    ClientBuild, Config, Error, Platform, RateLimitConfig,
    auth::{Scope, Tokens, profile, provider},
    catalog::{content, talents},
    match_flow::{ping, spectator},
    notify,
    social::{activity, community, xmpp},
    store::meta::{Meta, Preference, install_match_stats_hook},
};

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn expiry_in(ttl: u64) -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        + ttl as f64
}

pub(crate) fn create_platform(
    app: AppState,
    config: Config,
    secret: &[u8],
    database: &FsPath,
    manifests: Option<&FsPath>,
) -> Result<Arc<Platform>, Error> {
    for authority in [&config.authority, &config.notify_authority] {
        authority
            .parse::<axum::http::uri::Authority>()
            .ok()
            .filter(|a| a.port_u16().is_some() && !a.as_str().contains('@'))
            .ok_or(Error::Config("expected public host:port"))?;
    }
    let load = |name: &str, default: Value| -> Result<Value, Error> {
        let Some(dir) = manifests else {
            return Ok(default);
        };
        // Operator-supplied archive envelopes may contain account credentials.
        // Retain only the public manifest payload.
        let value: Value = serde_json::from_reader(std::fs::File::open(dir.join(name))?)?;
        value
            .get("returnValue")
            .cloned()
            .ok_or(Error::Config("manifest is missing returnValue"))
    };
    let community = halcyon_community::Community::open(database)?;
    community.define_items_sync(&content::default_items())?;
    let meta = Meta::open(database)?;
    install_match_stats_hook(&app)?;
    Ok(Arc::new(Platform {
        client_build: Default::default(),
        started_at_secs: now(),
        game_data: None,
        app,
        config,
        tokens: Tokens::new(secret)?,
        grants: Default::default(),
        native_state_updates: false,
        unlock_all_talents: false,
        xmpp: Default::default(),
        sites: Default::default(),
        versions: Default::default(),
        queue_order: Default::default(),
        community,
        meta,
        provider: None,
        content: content::Content::builtin_defaults(),
        peers: None,
        talents: talents::Catalog::parse(load(
            "official_getTalentsData.json",
            serde_json::to_value(Empty {})?,
        )?)?,
        skins: load("official_getSkinManifest.json", Value::from("{}"))?,
        archived_manifests: manifests.is_some(),
        rate_limit: RateLimitConfig::default(),
    }))
}

pub(crate) fn attach_game_data(
    platform: &mut Arc<Platform>,
    data: Option<Arc<halcyon_data::GameData>>,
) -> Result<(), Error> {
    let this = Arc::get_mut(platform).ok_or(Error::Config(
        "configure content before sharing the platform",
    ))?;
    if let Some(data) = data.as_deref() {
        this.talents.add_supplement(data);
        if let Some(catalog) = data.cosmetics() {
            let cosmetic_items = this.content.merge_cosmetics(catalog);
            this.community.define_items_sync(&cosmetic_items)?;
            if !this.archived_manifests {
                #[derive(Serialize)]
                struct SkinManifest<'a> {
                    skins: &'a [halcyon_data::skins::OfficialSkin],
                    themes: &'a [halcyon_data::skins::Theme],
                }
                this.skins = Value::String(serde_json::to_string(&SkinManifest {
                    skins: &catalog.official_skins,
                    themes: &catalog.official_themes,
                })?);
            }
        }
    }
    this.game_data = data;
    Ok(())
}

pub(crate) fn with_peers_platform(
    app: AppState,
    config: Config,
    secret: &[u8],
    database: &FsPath,
    manifests: Option<&FsPath>,
    peers: Arc<dyn PeerPlayPort>,
) -> Result<Arc<Platform>, Error> {
    let mut platform = create_platform(app, config, secret, database, manifests)?;
    Arc::get_mut(&mut platform)
        .expect("new platform has one owner")
        .peers = Some(peers);
    Ok(platform)
}

pub(crate) fn bootstrap_router(platform: Arc<Platform>) -> Router {
    let mut router = Router::new();
    for build in platform.supported_builds() {
        let revision = build.revision();
        router = router.route(
            &format!("/kindred/live/{revision}-status-redirect"),
            get(move |State(s): State<Arc<Platform>>| async move {
                tracing::debug!(revision, "CE bootstrap");
                format!("{}\n", s.config.authority)
            }),
        );
    }
    router.with_state(platform)
}

pub(crate) fn rpc_router(platform: Arc<Platform>) -> Router {
    Router::new()
        .route("/JSONRpc/{method}", post(rpc))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(platform)
}

pub(crate) fn notify_router(platform: Arc<Platform>) -> Router {
    notify::router(platform)
}

#[derive(Deserialize)]
struct Request {
    method: String,
    params: Vec<Value>,
}

pub(crate) async fn rpc(
    State(s): State<Arc<Platform>>,
    Path(method): Path<String>,
    body: Bytes,
) -> CompactJson<RpcResponse> {
    let rpc_method = RpcMethod::from_wire(&method);
    let diagnostic = queue_diagnostic::begin(rpc_method);
    let mut turn = None;
    let result = match serde_json::from_slice::<Request>(&body) {
        Ok(request) if request.method == method => {
            dispatch(&s, rpc_method, &request.params, diagnostic, &mut turn).await
        }
        _ => Err(Error::Invalid),
    };
    tracing::debug!(method, success = result.is_ok(), "CE RPC");
    let value = match result {
        Ok((token, rv)) => RpcResponse {
            code: 0,
            session_token: token,
            return_value: rv,
            reason: None,
        },
        Err(err) => {
            let (code, reason) = match &err {
                Error::Unauthorized | Error::Platform(PlatformError::Unauthorized) => {
                    (-1, "invalid credentials")
                }
                Error::Unsupported => (-32601, "method not implemented"),
                Error::Unavailable(reason) => (-6, *reason),
                Error::Invalid
                | Error::Platform(PlatformError::Invalid(_))
                | Error::Community(halcyon_community::CommunityError::Invalid(_)) => {
                    (-32602, "invalid parameters")
                }
                Error::Platform(PlatformError::Conflict(_))
                | Error::Community(halcyon_community::CommunityError::Conflict(_)) => {
                    (-2, "state conflict")
                }
                Error::Community(halcyon_community::CommunityError::Missing(_)) => {
                    (-4, "resource not found")
                }
                Error::Community(halcyon_community::CommunityError::Forbidden) => {
                    (-5, "operation forbidden")
                }
                _ => (-3, "service unavailable"),
            };
            tracing::debug!(method,%code,reason,"CE request failed");
            RpcResponse {
                code,
                session_token: String::new(),
                return_value: Value::Null,
                reason: Some(reason),
            }
        }
    };
    if let Some(request) = diagnostic {
        queue_diagnostic::respond(request, rpc_method, value.code, &value.return_value);
    }
    CompactJson(value)
}

fn arg(params: &[Value], i: usize) -> Result<&str, Error> {
    params.get(i).and_then(Value::as_str).ok_or(Error::Invalid)
}

fn local_credentials(params: &[Value]) -> Result<(&str, String), Error> {
    if let Some(obj) = params.first().and_then(Value::as_object) {
        let name = obj
            .get("username")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid)?;
        let password = obj
            .get("password")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid)?;
        Ok((name, password.to_owned()))
    } else {
        Ok((arg(params, 0)?, arg(params, 1)?.to_owned()))
    }
}

async fn dispatch<'a>(
    s: &'a Platform,
    m: RpcMethod,
    params: &[Value],
    diagnostic: Option<u64>,
    turn: &mut Option<tokio::sync::MutexGuard<'a, ()>>,
) -> Result<(String, Value), Error> {
    if m == RpcMethod::CreateGuestPlayer {
        // Verified with Android 147219 and a fresh Windows 102405 guest.
        // Only the arity, game identifier and revision are checked here.
        if params.len() != 13 || arg(params, 0)? != "kindred" {
            return Err(Error::Invalid);
        }
        let build = ClientBuild::from_revision(arg(params, 8)?).ok_or(Error::Invalid)?;
        if s.client_build.is_some_and(|pin| pin != build) {
            return Err(Error::Invalid);
        }
        return s.guest_response(build, s.app.create_guest("Guest".into()).await?, None);
    }
    let fallback = s.client_build.unwrap_or_default();
    if m == RpcMethod::GetPlayerFromPlatform {
        let (name, password) = local_credentials(params)?;
        return s.guest_response(fallback, s.app.login_account(name, password).await?, None);
    }
    if m == RpcMethod::Authenticate && params.first().is_some_and(Value::is_object) {
        let (name, password) = local_credentials(params)?;
        let guest = s.app.login_account(name, password).await?;
        *turn = Some(s.queue_order.lock(guest.player_id).await);
        let profile = s.app.profile(&guest.session_token).await?;
        s.community
            .observe_player(profile.player_id, profile.name.clone(), true)
            .await?;
        s.ensure_starter_heroes_if_enforced(profile.player_id)
            .await?;
        let token = s.tokens.sign(
            profile.player_id,
            &guest.session_token,
            Scope::Session,
            fallback,
        )?;
        let bootstrap = s
            .session_bootstrap(
                fallback,
                &guest.session_token,
                &profile,
                SessionProjection::AccountLogin,
                None,
            )
            .await?;
        return Ok((token, bootstrap));
    }
    let token = arg(params, 0)?;
    // The native login calls carry the revision at different positions.
    // Short calls and older tokens fall back to the signed build or instance
    // default. Never infer it from a shared remote address or another player.
    let revision = match m {
        RpcMethod::GetPlayerForGuestAccount => params.get(3),
        RpcMethod::StartSessionForPlayer => params.get(1),
        _ => None,
    }
    .and_then(Value::as_str)
    .and_then(ClientBuild::from_revision);
    if revision.is_some_and(|build| s.client_build.is_some_and(|pin| pin != build)) {
        return Err(Error::Invalid);
    }
    let resolve_build = |signed| s.client_build.or(revision).or(signed).unwrap_or_default();
    if m == RpcMethod::GetPlayerForGuestAccount {
        let claims = s.tokens.verify(token, Scope::Guest)?;
        let build = resolve_build(claims.build);
        let refreshed = if revision.is_some() && claims.build != Some(build) {
            Some(s.tokens.rebind_guest(claims.clone(), build)?)
        } else {
            None
        };
        let guest = s.app.resume_guest(claims.credential).await?;
        return s.guest_response(build, guest, Some(refreshed.as_deref().unwrap_or(token)));
    }
    let (session, player, build) = match s.tokens.verify(token, Scope::Session) {
        Ok(claims) => (
            claims.credential,
            claims.player_id,
            resolve_build(claims.build),
        ),
        Err(_) if m == RpcMethod::StartSessionForPlayer || m == RpcMethod::Authenticate => {
            let resume = s.tokens.verify(token, Scope::Guest)?;
            let guest = s.app.resume_guest(resume.credential).await?;
            (
                guest.session_token,
                guest.player_id,
                resolve_build(resume.build),
            )
        }
        Err(err) => return Err(err),
    };
    // A parallel Update must read through the same ordering boundary as the
    // acknowledgement. Otherwise it can mint a fresh version for an old result.
    if matches!(
        m,
        RpcMethod::Update
            | RpcMethod::NotifyExitPostMatch
            | RpcMethod::JoinLobby
            | RpcMethod::ExitLobby
            | RpcMethod::QueryPendingMatch
            | RpcMethod::AcceptMatch
            | RpcMethod::RejectMatch
            | RpcMethod::StartSessionForPlayer
            | RpcMethod::Authenticate
            | RpcMethod::EndSession
    ) {
        // Keep this through response construction in the caller.
        *turn = Some(s.queue_order.lock(player).await);
    }
    let mut profile = s.app.profile(&session).await?;
    if matches!(
        m,
        RpcMethod::Update
            | RpcMethod::JoinLobby
            | RpcMethod::StartSessionForPlayer
            | RpcMethod::Authenticate
    ) {
        profile = expire_post_match(s, &session, profile).await?;
    }
    let (profile, post_match) =
        if let (RpcMethod::Update, Some(room)) = (m, finished_room(&profile)) {
            let refreshed = recheck_post_match(
                s,
                &session,
                profile.player_id,
                room,
                turn,
                s.projected_state(&session, &profile),
            )
            .await?;
            if let Some(request) = diagnostic
                && refreshed.1.is_none()
            {
                queue_diagnostic::post_match_rechecked(request, room);
            }
            refreshed
        } else {
            (profile, None)
        };
    if let Some(request) = diagnostic {
        queue_diagnostic::profile_read(request, &profile);
    }
    let id = profile.player_id;
    let rv = match m {
        RpcMethod::LinkAccount | RpcMethod::CreateAccountForPlayer => {
            let (name, password) = local_credentials(&params[1..])?;
            s.app.link_account(&session, name, password).await?;
            serde_json::to_value(AccountLinked {
                success: true,
                username: name,
                player_uuid: id,
            })?
        }
        RpcMethod::IsGovernmentIdVerified
        | RpcMethod::VerifyGovernmentId
        | RpcMethod::StorePrepareIAP
        | RpcMethod::StoreProcessIAP => {
            provider::dispatch(s.provider.as_ref(), &s.community, id, m, &params[1..]).await?
        }
        RpcMethod::Authenticate | RpcMethod::StartSessionForPlayer => {
            s.community
                .observe_player(id, profile.name.clone(), true)
                .await?;
            s.ensure_starter_heroes_if_enforced(id).await?;
            s.meta
                .set(id, Preference::LastLogin, Value::from(now() as f64))
                .await?;
            s.session_bootstrap(build, &session, &profile, SessionProjection::Resume, None)
                .await?
        }
        RpcMethod::GetPlayerInfo => {
            if let Some(target) = params.get(1) {
                let requested = Uuid::parse_str(target.as_str().ok_or(Error::Invalid)?)
                    .map_err(|_| Error::Invalid)?;
                if requested != id {
                    let other = s
                        .app
                        .player_activity(requested)
                        .await?
                        .ok_or(halcyon_community::CommunityError::Missing("unknown player"))?;
                    return Ok((
                        s.tokens.sign(id, &session, Scope::Session, build)?,
                        serde_json::to_value(PlayerHandle {
                            player_uuid: requested,
                            handle: other.profile.name,
                        })?,
                    ));
                }
            }
            s.project_player_info(build, &profile).await?
        }
        RpcMethod::GetSkinManifest => s.skins.clone(),
        RpcMethod::GetTalentsData => s.talents_for(id).await?,
        RpcMethod::QueryPendingMatch => s.pending_match(&session, &profile).await?,
        RpcMethod::Update => {
            if let Some(snapshot) = post_match {
                s.state_response(id, snapshot)?
            } else if let Some(lobby) = &profile.lobby {
                if KnownQueue::parse(&lobby.mode).is_some_and(KnownQueue::is_single_human)
                    && lobby.phase_kind() == Some(LobbyPhase::Offered)
                {
                    let mut snapshot = s.projected_state(&session, &profile).await?;
                    s.accept(&session, lobby.match_id.ok_or(Error::Internal)?)
                        .await?;
                    // The local bot host is already allocated; CE polls again at expiry.
                    snapshot.ttl = Seconds::Whole(1);
                    snapshot.expiry = Seconds::Fraction(expiry_in(1));
                    s.state_response(id, snapshot)?
                } else {
                    s.state_response(id, s.projected_state(&session, &profile).await?)?
                }
            } else {
                s.state_response(id, StateSnapshot::from_profile(&profile))?
            }
        }
        RpcMethod::JoinLobby => {
            let lobby = params.get(1).ok_or(Error::Invalid)?;
            let parsed;
            let payload = if let Some(raw) = lobby.as_str() {
                parsed = serde_json::from_str::<Value>(raw).map_err(|_| Error::Invalid)?;
                &parsed
            } else {
                lobby
            };
            let request = JoinLobbyRequest::deserialize(payload).map_err(|_| Error::Invalid)?;
            let mode = request.lobby.as_str();
            let difficulty = match request.difficulty {
                Some(value) if BotDifficulty::supports_queue(mode) => Some(
                    value
                        .as_str()
                        .and_then(BotDifficulty::from_wire)
                        .ok_or(Error::Invalid)?,
                ),
                _ => None,
            };
            s.enqueue_with_estimates(
                &session,
                mode.to_owned(),
                difficulty,
                s.sites
                    .report(request.sites.as_ref().unwrap_or(&Value::Null)),
            )
            .await?;
            let mut joined = Joined {
                success: true,
                ttl: 100,
                state: None,
                num_players: None,
            };
            if KnownQueue::parse(mode).is_some_and(|queue| !queue.is_single_human()) {
                let current = StateSnapshot::from_profile(&s.app.profile(&session).await?);
                if current.state == LobbyState::PendingAuto {
                    joined.state = Some(current.state);
                    joined.num_players = Some(s.meta.queued_party_size(id).await?);
                }
            }
            serde_json::to_value(joined)?
        }
        RpcMethod::AcceptMatch => {
            let requested = params
                .get(1)
                .map(|v| v.as_str().ok_or(Error::Invalid))
                .transpose()?;
            let room = match requested {
                Some(raw) if !raw.is_empty() => Uuid::parse_str(raw).map_err(|_| Error::Invalid)?,
                _ => profile
                    .lobby
                    .as_ref()
                    .and_then(|l| l.match_id)
                    .ok_or(Error::Invalid)?,
            };
            s.accept(&session, room).await?;
            if requested.is_some() {
                Value::Bool(true)
            } else {
                s.start_session(build, &session, &s.app.profile(&session).await?)
                    .await?
            }
        }
        RpcMethod::SpectateFriend => spectator::begin(s, build, &session, params).await?,
        RpcMethod::SpectatorExitMatch => spectator::exit(s, build, &session).await?,
        // The Android startup sequence calls exitLobby even after resuming a
        // live seat. Leaving the pre-match lobby must preserve that seat.
        RpcMethod::ExitLobby
            if profile
                .lobby
                .as_ref()
                .is_some_and(|l| l.phase_kind() == Some(LobbyPhase::Playing)) =>
        {
            s.state_response(id, s.projected_state(&session, &profile).await?)?
        }
        RpcMethod::RejectMatch if params.len() > 1 => {
            let room = params[1].as_str().ok_or(Error::Invalid)?;
            if room.is_empty() {
                Value::Bool(false)
            } else {
                let room = Uuid::parse_str(room).map_err(|_| Error::Invalid)?;
                Value::Bool(if let Some(peers) = &s.peers {
                    peers.reject_offer(&session, room).await?
                } else {
                    s.app.reject_local_offer(&session, room).await?
                })
            }
        }
        RpcMethod::NotifyExitPostMatch => {
            s.app.acknowledge_post_match(&session).await?;
            serde_json::to_value(Success { success: true })?
        }
        RpcMethod::ExitLobby | RpcMethod::RejectMatch => {
            if spectator::is_spectating(&profile) || profile.lobby.is_none() {
                spectator::leave(s, &session).await?;
            } else if profile.lobby.is_some() {
                s.cancel_queue(&session).await?;
            }
            s.state_response(
                id,
                StateSnapshot::from_profile(&s.app.profile(&session).await?),
            )?
        }
        RpcMethod::RenamePlayerHandle | RpcMethod::SetPlayerHandle => {
            let native = m == RpcMethod::RenamePlayerHandle
                && params.len() == 3
                && params[1].as_str() == Some("");
            let name = arg(params, if native { 2 } else { 1 })?;
            s.app.rename(&session, name.to_owned()).await?;
            let updated = s.app.profile(&session).await?;
            s.community
                .observe_player(id, updated.name.clone(), true)
                .await?;
            if native {
                serde_json::to_value(RenamedPlayer {
                    handle: updated.name,
                    status: 0,
                    success: true,
                })?
            } else {
                s.project_player_info(build, &updated).await?
            }
        }
        RpcMethod::UpdatePlatformPlayerConfig => {
            let field = params.get(1).ok_or(Error::Invalid)?;
            let v = if let Some(raw) = field.as_str() {
                serde_json::from_str(raw).map_err(|_| Error::Invalid)?
            } else {
                field.clone()
            };
            if !v.is_object() {
                return Err(Error::Invalid);
            }
            s.meta.set(id, Preference::PlatformConfig, v).await?;
            serde_json::to_value(Empty {})?
        }
        RpcMethod::SetTutorialState => {
            let mut state = profile::tutorial_state(params.get(1).ok_or(Error::Invalid)?)
                .ok_or(Error::Invalid)?;
            if let Some(mode) = params.get(2) {
                state.client_mode = mode.as_i64().ok_or(Error::Invalid)?;
            }
            s.meta
                .set(id, Preference::Tutorial, serde_json::to_value(state)?)
                .await?;
            s.project_player_info(build, &profile).await?
        }
        RpcMethod::RecordMatchExperienceMetrics => {
            let room = Uuid::parse_str(arg(params, 1)?).map_err(|_| Error::Invalid)?;
            s.meta.metrics(id, room, params[2..].to_vec()).await?;
            serde_json::to_value(Empty {})?
        }
        RpcMethod::NotifyPlayerAction => {
            s.meta
                .set(
                    id,
                    Preference::RecentAction,
                    Value::Array(params[1..].to_vec()),
                )
                .await?;
            if params.len() == 3 && params[1..].iter().all(Value::is_string) {
                serde_json::to_value(Empty {})?
            } else {
                s.project_player_info(build, &profile).await?
            }
        }
        m if activity::handles(m) => s.activity_rpc(build, &profile, m, params).await?,
        m if content::Content::handles(m) => s.content_rpc(build, &profile, m, params).await?,
        RpcMethod::GetLeaderboardData => s.meta.ranking().await?,
        RpcMethod::EndSession => {
            let mut snapshot = s.projected_state(&session, &profile).await?;
            spectator::leave(s, &session).await?;
            s.app.end_session(&session).await?;
            s.community
                .observe_player(id, profile.name.clone(), false)
                .await?;
            if snapshot.state == LobbyState::Menus {
                snapshot.ttl = Seconds::Fraction(5.0);
            }
            return Ok((String::new(), s.state_response(id, snapshot)?));
        }
        _ => {
            let reply =
                community::dispatch(&s.community, &profile, m, params, Some(&s.app)).await?;
            let (patch, is_profile) = match reply {
                community::Reply::Standalone(data) => (data, false),
                community::Reply::PlayerInfo(data) => (data, true),
            };
            if matches!(
                m,
                RpcMethod::PartyLobbyEnter
                    | RpcMethod::PartyLobbyExit
                    | RpcMethod::QuintPartyLobbyEnter
                    | RpcMethod::GetInventoryGroups
                    | RpcMethod::GetEquipmentSlotInfo
                    | RpcMethod::SetPresenceInvisibility
            ) {
                s.session_bootstrap(
                    build,
                    &session,
                    &profile,
                    SessionProjection::Current,
                    patch.as_object().map(|_| &patch),
                )
                .await?
            } else if m == RpcMethod::FriendRequestIssueByHandle
                && params.len() == 2
                && params[1].is_string()
            {
                serde_json::to_value(Empty {})?
            } else if is_profile {
                let mut info = s.project_player_info(build, &profile).await?;
                info.as_object_mut()
                    .ok_or(Error::Internal)?
                    .extend(patch.as_object().ok_or(Error::Internal)?.clone());
                info
            } else {
                patch
            }
        }
    };
    Ok((s.tokens.sign(id, &session, Scope::Session, build)?, rv))
}

fn finished_room(profile: &PlayerProfile) -> Option<Uuid> {
    profile
        .lobby
        .as_ref()
        .filter(|lobby| {
            matches!(
                lobby.phase_kind(),
                Some(LobbyPhase::Finished | LobbyPhase::PostMatch)
            )
        })
        .and_then(|lobby| lobby.match_id)
}

async fn expire_post_match(
    s: &Platform,
    session: &str,
    profile: PlayerProfile,
) -> Result<PlayerProfile, Error> {
    let cutoff = chrono::Utc::now().timestamp_millis() - super::wire::POST_MATCH_TTL_MS;
    if let Some(room) = finished_room(&profile)
        && profile
            .lobby
            .as_ref()
            .and_then(|lobby| lobby.settled_at_ms)
            .is_some_and(|settled| settled <= cutoff)
    {
        s.app.expire_post_match(session, room, cutoff).await?;
        return Ok(s.app.profile(session).await?);
    }
    Ok(profile)
}

/// Revalidate a finished room after building its projection. An acknowledgement
/// already queued for this player can commit while the projection is in flight.
pub(crate) async fn recheck_post_match<'a>(
    s: &'a Platform,
    session: &str,
    player: Uuid,
    room: Uuid,
    turn: &mut Option<tokio::sync::MutexGuard<'a, ()>>,
    projection: impl std::future::Future<Output = Result<StateSnapshot, PlatformError>>,
) -> Result<(PlayerProfile, Option<StateSnapshot>), Error> {
    drop(turn.take());
    let snapshot = projection.await;
    *turn = Some(s.queue_order.lock(player).await);
    let current = s.app.profile(session).await?;
    if current.player_id != player {
        return Err(Error::Unauthorized);
    }
    let current = expire_post_match(s, session, current).await?;
    let snapshot = (finished_room(&current) == Some(room))
        .then_some(snapshot)
        .transpose()?;
    Ok((current, snapshot))
}

impl Platform {
    pub(crate) fn guest_response(
        &self,
        build: ClientBuild,
        guest: Guest,
        recovery: Option<&str>,
    ) -> Result<(String, Value), Error> {
        let token = match guest.recovery_token.as_deref() {
            Some(key) => self
                .tokens
                .sign(guest.player_id, key, Scope::Guest, build)?,
            None => recovery.ok_or(Error::Unauthorized)?.to_string(),
        };
        Ok((
            String::new(),
            serde_json::to_value(GuestBootstrap {
                player_uuid: token,
                start_session_url: format!("https://{}", self.config.authority),
            })?,
        ))
    }

    /// Link consecutive RPC snapshots for this local player. The first
    /// predecessor is a fresh local version when no prior response is known.
    fn stamp_state_version(&self, id: Uuid, state: &mut StateSnapshot) -> Result<(), Error> {
        let mut versions = self.versions.lock().map_err(|_| Error::Internal)?;
        let current = now();
        if versions.len() >= 8192 {
            versions.retain(|_, entry| entry.valid_until > current);
        }
        let prior = versions.get(&id).filter(|p| p.valid_until > current);
        let same = prior.filter(|prior| {
            prior.state == state.state
                && prior.room == state.local_offer
                && prior.players == state.num_players
        });
        let mut refresh_at = None;
        let reuse = match state.state {
            LobbyState::PendingAuto | LobbyState::MatchedPartners | LobbyState::PostMatch => {
                same.filter(|prev| prev.expiry == state.expiry)
            }
            LobbyState::MatchPending if state.local_offer.is_some() => same,
            LobbyState::Playing if state.local_offer.is_some() => {
                // The hand-off and game heartbeat have independent deadlines.
                // The first poll after assignment has notify=true and ttl=100.
                // After ~20 s of loading the trace has ttl=40 and ~100 s
                // left on the same 120 s game lease.
                let assigned = prior.is_some_and(|p| {
                    matches!(
                        p.state,
                        LobbyState::PendingAuto
                            | LobbyState::MatchedPartners
                            | LobbyState::MatchPending
                    )
                });
                state.notify = assigned;
                state.expiry = Seconds::Fraction(expiry_in(120));
                refresh_at = Some(current + if assigned { 60 } else { 100 });
                same.filter(|p| p.refresh_at.is_some_and(|until| until > current))
            }
            _ => None,
        };
        if let Some(prior) = reuse {
            state.version = prior.current;
            state.last_version = prior.previous;
            state.expiry = prior.expiry;
            state.timestamp.clone_from(&prior.timestamp);
            if let Some(until) = prior.refresh_at {
                state.ttl = Seconds::Whole(until.saturating_sub(current) as i64);
            } else if state.state == LobbyState::MatchPending
                && let Seconds::Fraction(until) = state.expiry
            {
                state.ttl = Seconds::Whole((until as i64 - current as i64).max(0));
            }
            return Ok(());
        }
        state.last_version = prior.map(|p| p.current).unwrap_or_else(Uuid::new_v4);
        versions.insert(
            id,
            StateRevision {
                current: state.version,
                previous: state.last_version,
                state: state.state,
                players: state.num_players,
                expiry: state.expiry,
                room: state.local_offer,
                timestamp: state.timestamp.clone(),
                refresh_at,
                valid_until: current + 3600,
            },
        );
        Ok(())
    }

    pub(crate) fn state_response(
        &self,
        id: Uuid,
        mut state: StateSnapshot,
    ) -> Result<Value, Error> {
        self.stamp_state_version(id, &mut state)?;
        Ok(serde_json::to_value(state)?)
    }

    pub(crate) async fn project_player_info(
        &self,
        build: ClientBuild,
        profile: &PlayerProfile,
    ) -> Result<Value, Error> {
        let fields = self.meta.player_fields(profile.player_id).await?;
        let entitlements = self.ownership_entitlements(profile.player_id).await?;
        Ok(self.player_info_with_entitlements(build, profile, fields, entitlements))
    }

    pub(crate) async fn start_session(
        &self,
        build: ClientBuild,
        session: &str,
        p: &PlayerProfile,
    ) -> Result<Value, Error> {
        self.session_bootstrap(build, session, p, SessionProjection::Current, None)
            .await
    }

    async fn session_bootstrap(
        &self,
        build: ClientBuild,
        session: &str,
        p: &PlayerProfile,
        projection: SessionProjection,
        extras: Option<&Value>,
    ) -> Result<Value, Error> {
        let mut state = self.projected_state(session, p).await?;
        self.stamp_state_version(p.player_id, &mut state)?;
        let fields = if projection == SessionProjection::AccountLogin {
            activity::PlayerActivityFields::default()
        } else {
            self.meta.player_fields(p.player_id).await?
        };
        let entitlements = self.ownership_entitlements(p.player_id).await?;
        let pending = fields.pending.with_defaults();
        let player_config = if projection == SessionProjection::Resume {
            Some(
                self.meta
                    .prefs(p.player_id, Preference::PlatformConfig)
                    .await?,
            )
        } else {
            None
        };
        let grant = self.grants.issue(session, p.player_id)?;
        let origin = &self.config.notify_authority;
        let json_chat = format!("ws://{origin}/chat/{grant}");
        let xmpp = self.xmpp.fields(session, p)?;
        let in_game_chat = xmpp.is_some();
        let chat = xmpp.unwrap_or_else(|| xmpp::ChatFields {
            chat_url: json_chat.clone(),
            chat_pass: grant.to_string(),
            chat_user: p.player_id,
        });
        let reference = self
            .game_data
            .as_deref()
            .and_then(halcyon_data::GameData::references);
        let constants = reference.map(|r| &r.constants);
        let flags = constants.map(|c| &c.official_session_constants.features_enabled);
        Ok(serde_json::to_value(SessionBootstrap {
            state,
            player_uuid: p.player_id,
            player_info: self.player_info_with_entitlements(build, p, fields, entitlements),
            handle: &p.name,
            platform_url: format!("https://{}", self.config.authority),
            region: "na",
            country: "US",
            platform_time: now(),
            enable_state_updates: self.native_state_updates,
            missed_state_update_messages_threshold: constants.map_or(-1, |c| {
                c.official_session_meta
                    .missed_state_update_messages_threshold
            }),
            notify_url: format!("ws://{origin}/ws/{grant}"),
            notify_fallback_url: format!("http://{origin}/lp/{grant}"),
            chat,
            json_chat_url: in_game_chat.then_some(json_chat),
            ping_post_to_analytics: false,
            ping_host_port_info: self.sites.announcement(),
            unity_ads_game_id: "",
            ironsource_app_id: None,
            experiment_details: [],
            ask_registration_consent: false,
            bucket_incrementer: 3000,
            failover_threshold: constants
                .map_or(4000, |c| c.official_session_meta.failover_threshold),
            support_urls: SupportUrls {
                static_content_url: "",
            },
            constants: SessionConstants {
                features_enabled: (in_game_chat || flags.is_some()).then_some(FeatureFlags {
                    in_game_chat,
                    leaderboards: flags.map(|f| f.leaderboards),
                    leaderboards_always_query_offline_friends: flags
                        .map(|f| f.leaderboards_always_query_offline_friends),
                    live_events: flags.map(|f| f.live_events),
                }),
                experiments: constants.map(|c| &c.official_session_constants.experiments),
            },
            player_config,
            extras,
            pending,
        })?)
    }
}

#[derive(Deserialize)]
struct JoinLobbyRequest {
    lobby: String,
    difficulty: Option<Value>,
    sites: Option<Value>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Joined {
    success: bool,
    ttl: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<LobbyState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_players: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuestBootstrap {
    #[serde(rename = "playerUUID")]
    player_uuid: String,
    start_session_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RpcResponse {
    code: i32,
    session_token: String,
    return_value: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

#[derive(Serialize)]
struct AccountLinked<'a> {
    success: bool,
    username: &'a str,
    #[serde(rename = "playerUUID")]
    player_uuid: Uuid,
}

#[derive(Serialize)]
struct RenamedPlayer {
    handle: String,
    status: u8,
    success: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionBootstrap<'a> {
    #[serde(flatten)]
    state: StateSnapshot,
    #[serde(rename = "playerUUID")]
    player_uuid: Uuid,
    player_info: Value,
    handle: &'a str,
    platform_url: String,
    region: &'static str,
    country: &'static str,
    platform_time: u64,
    enable_state_updates: bool,
    missed_state_update_messages_threshold: i32,
    notify_url: String,
    notify_fallback_url: String,
    #[serde(flatten)]
    chat: xmpp::ChatFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    json_chat_url: Option<String>,
    ping_post_to_analytics: bool,
    ping_host_port_info: Vec<ping::SiteAnnouncement<'a>>,
    unity_ads_game_id: &'static str,
    ironsource_app_id: Option<String>,
    experiment_details: [(); 0],
    ask_registration_consent: bool,
    bucket_incrementer: u32,
    failover_threshold: u32,
    support_urls: SupportUrls,
    constants: SessionConstants<'a>,
    player_config: Option<Value>,
    #[serde(flatten)]
    extras: Option<&'a Value>,
    #[serde(flatten)]
    pending: activity::PendingCounts,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SupportUrls {
    static_content_url: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionConstants<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    features_enabled: Option<FeatureFlags>,
    #[serde(flatten)]
    experiments:
        Option<&'a std::collections::BTreeMap<String, std::collections::BTreeMap<String, Value>>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FeatureFlags {
    in_game_chat: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    leaderboards: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    leaderboards_always_query_offline_friends: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_events: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionProjection {
    AccountLogin,
    Resume,
    Current,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppState, Config};
    use halcyon_platform::{HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation};
    use halcyon_types::{HostError, PeerPlayPort};
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicBool, Ordering},
    };

    struct NoHost;
    impl MatchHost for NoHost {
        fn reserve(&self, _: Reservation) -> HostResult<HostedMatch> {
            Err(HostError::HostUnavailable)
        }
    }

    #[derive(Default)]
    struct StubPeers {
        rejected: AtomicBool,
    }

    impl PeerPlayPort for StubPeers {
        fn player_action<'a>(
            &'a self,
            _session: &'a str,
            _room: Uuid,
            _call: halcyon_types::player_actions::ActionCall,
        ) -> halcyon_types::BoxFuture<'a, HostResult<halcyon_types::player_actions::ActionReply>>
        {
            Box::pin(async { Err(HostError::HostUnavailable) })
        }

        fn join_party_with_site_report<'a>(
            &'a self,
            _token: &'a str,
            _mode: String,
            _seats: u8,
            _difficulty: Option<BotDifficulty>,
            _estimates: BTreeMap<Uuid, u32>,
        ) -> halcyon_types::BoxFuture<'a, HostResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn native_offer<'a>(
            &'a self,
            _session: &'a str,
        ) -> halcyon_types::BoxFuture<'a, HostResult<Option<halcyon_types::NativeOffer>>> {
            Box::pin(async { Ok(None) })
        }

        fn accept<'a>(
            &'a self,
            _token: &'a str,
            _room: Uuid,
        ) -> halcyon_types::BoxFuture<'a, HostResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn reject_offer<'a>(
            &'a self,
            _token: &'a str,
            _room: Uuid,
        ) -> halcyon_types::BoxFuture<'a, HostResult<bool>> {
            Box::pin(async {
                self.rejected.store(true, Ordering::SeqCst);
                Ok(true)
            })
        }

        fn leave<'a>(&'a self, _token: &'a str) -> halcyon_types::BoxFuture<'a, HostResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn send_chat<'a>(
            &'a self,
            _token: &'a str,
            _room: Uuid,
            _message: String,
        ) -> halcyon_types::BoxFuture<'a, HostResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn spectate_friend<'a>(
            &'a self,
            _token: &'a str,
            _friend: Uuid,
        ) -> halcyon_types::BoxFuture<'a, HostResult<bool>> {
            Box::pin(async { Ok(false) })
        }

        fn leave_spectating<'a>(
            &'a self,
            _token: &'a str,
        ) -> halcyon_types::BoxFuture<'a, HostResult<bool>> {
            Box::pin(async { Ok(false) })
        }
    }

    #[tokio::test]
    async fn with_peers_accepts_boxed_peer_play_port_trait_object() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("platform.sqlite");
        let app = AppState::open(
            PlatformConfig {
                database_path: db.clone(),
                public_address: "127.0.0.1:8443".into(),
                seats_per_match: 2,
            },
            Arc::new(NoHost),
        )
        .unwrap();
        let peers = Arc::new(StubPeers::default());
        let platform = Platform::with_peers(
            app,
            Config {
                authority: "127.0.0.1:8443".into(),
                notify_authority: "127.0.0.1:2112".into(),
            },
            &[9; 32],
            &db,
            None,
            peers.clone(),
        )
        .unwrap();
        let port = platform.peers.as_ref().expect("peer port wired");
        assert!(port.reject_offer("session", Uuid::new_v4()).await.unwrap());
        assert!(peers.rejected.load(Ordering::SeqCst));
        assert!(matches!(
            Error::from(HostError::Conflict("occupied")),
            Error::Platform(PlatformError::Conflict("occupied"))
        ));
    }
}
