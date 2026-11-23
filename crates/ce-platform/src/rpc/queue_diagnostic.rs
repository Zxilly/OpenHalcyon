use halcyon_platform::{EventKind, PlayerProfile};
use halcyon_types::ce::RpcMethod;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

const TARGET: &str = "openhalcyon::ce_queue";
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub(super) fn begin(method: RpcMethod) -> Option<u64> {
    if !matches!(
        method,
        RpcMethod::Update
            | RpcMethod::JoinLobby
            | RpcMethod::NotifyExitPostMatch
            | RpcMethod::ExitLobby
            | RpcMethod::AcceptMatch
            | RpcMethod::QueryPendingMatch
            | RpcMethod::StartSessionForPlayer
            | RpcMethod::EndSession
    ) || !tracing::enabled!(target: TARGET, tracing::Level::DEBUG)
    {
        return None;
    }
    let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    tracing::debug!(target: TARGET, request, method = method.as_str(), "CE queue request started");
    Some(request)
}

pub(super) fn profile_read(request: u64, profile: &PlayerProfile) {
    let lobby = profile.lobby.as_ref();
    tracing::debug!(target: TARGET, request,
        phase = lobby.and_then(|lobby| lobby.phase_kind()).map(|phase| phase.as_str()),
        room = ?lobby.and_then(|lobby| lobby.match_id),
        "CE queue profile read"
    );
}

// Only selected projection metadata crosses the diagnostic boundary. Never log the RPC envelope,
// session or notification capabilities, account or network addresses, or nested bootstrap fields.
pub(super) fn respond(request: u64, method: RpcMethod, code: i32, data: &Value) {
    tracing::debug!(target: TARGET,
        request,
        method = method.as_str(),
        code,
        state = data["state"].as_str(),
        version = data["version"].as_str(),
        last_version = data["lastVersion"].as_str(),
        ttl = data["ttl"].as_f64(),
        room = data["matchId"].as_str(),
        has_endpoint = data["host"].is_string() && data["port"].is_number(),
        valid_offer = data["isValid"].as_bool(),
        success = data["success"].as_bool(),
        "CE queue response constructed"
    );
}

pub(super) fn post_match_rechecked(request: u64, room: Uuid) {
    tracing::debug!(target: TARGET, request, %room, "CE queue discarded an obsolete result projection");
}

pub(crate) fn notification(
    initial: bool,
    after: i64,
    next: i64,
    event: Option<EventKind>,
    snapshot: &super::wire::StateSnapshot,
) {
    if !initial
        && !matches!(
            event,
            Some(
                EventKind::Queued
                    | EventKind::QueueLeft
                    | EventKind::MatchOffered
                    | EventKind::MatchPlaying
                    | EventKind::MatchFinished
                    | EventKind::MatchAborted
                    | EventKind::PostMatchLeft
            )
        )
    {
        return;
    }
    let room = snapshot.match_id.flatten();
    tracing::debug!(target: TARGET,
        initial, after, next, ?event,
        state = snapshot.state.as_str(),
        ?room,
        has_endpoint = snapshot.host.is_some() && snapshot.port.flatten().is_some(),
        "CE queue notification constructed"
    );
}
