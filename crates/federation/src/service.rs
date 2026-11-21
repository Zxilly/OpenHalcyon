use super::*;
use crate::{
    net::{MAX_BODY, Transport, cbor},
    store::Store,
};
use anyhow::{Context, ensure};
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use hyper_util::rt::TokioIo;
use openraft::{
    RaftMetrics,
    raft::{AppendEntriesRequest, InstallSnapshotRequest, VoteRequest},
    storage::Adaptor,
};
use std::{collections::BTreeSet, convert::Infallible, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch, time::timeout};

const DEADLINE: Duration = Duration::from_secs(4);
#[derive(Clone)]
pub struct Federation {
    pub(crate) raft: Raft,
    pub(crate) store: Store,
    pub(crate) membership_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) net: Transport,
    pub(crate) offers: crate::capacity::Offers,
    pub(crate) actions: crate::actions::Actions,
    pub(crate) chats: crate::chat::Chats,
    pub(crate) observers: crate::observation::Observers,
    stop: watch::Sender<bool>,
    listener_closed: watch::Receiver<bool>,
}
fn unix_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

impl Federation {
    pub async fn start(cfg: Config) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(cfg.listen).await?;
        Self::start_on(cfg, listener).await
    }

    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub async fn start_prebound(
        cfg: Config,
        listener: std::net::TcpListener,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            listener.local_addr()? == cfg.listen,
            "listener address must match configuration"
        );
        listener.set_nonblocking(true)?;
        Self::start_on(cfg, TcpListener::from_std(listener)?).await
    }

    async fn start_on(cfg: Config, listener: TcpListener) -> anyhow::Result<Self> {
        let net = Transport::new(cfg)?;
        let cfg = &net.cfg;
        let store = Store::open(&cfg.database, cfg.pool_id, cfg.node_id)?;
        let settings = openraft::Config {
            cluster_name: cfg.pool_id.to_string(),
            heartbeat_interval: 180,
            election_timeout_min: 650,
            election_timeout_max: 1200,
            snapshot_policy: openraft::SnapshotPolicy::LogsSinceLast(128),
            max_in_snapshot_log_to_keep: 32,
            ..Default::default()
        }
        .validate()?;
        let (logs, machine) = Adaptor::new(store.clone());
        let raft = Raft::new(cfg.node_id, Arc::new(settings), net.clone(), logs, machine).await?;
        if cfg.bootstrap == Bootstrap::Manual(true) && !raft.is_initialized().await? {
            let members = cfg
                .peers
                .iter()
                .map(|(id, p)| (*id, BasicNode::new(&p.address)))
                .collect::<BTreeMap<_, _>>();
            raft.initialize(members).await?;
        }
        let (stop, mut stopped) = watch::channel(false);
        let (listener_done, listener_closed) = watch::channel(false);
        let fed = Self {
            membership_lock: Default::default(),
            raft,
            store,
            net,
            offers: Default::default(),
            actions: Default::default(),
            chats: Default::default(),
            observers: Default::default(),
            stop,
            listener_closed,
        };
        let server = fed.clone();
        let mut discovering = fed.stop.subscribe();
        if fed.net.genesis.is_some() {
            let automatic = fed.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = discovering.wait_for(|stop| *stop) => {}
                    result = crate::genesis::discover(&automatic) => {
                        if let Err(error) = result {
                            tracing::error!(%error, "automatic pool initialization stopped");
                        }
                    }
                }
            });
        }
        tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _=stopped.changed()=>break,
                    Some(_)=connections.join_next(), if !connections.is_empty()=>{},
                    result=listener.accept()=> {
                        let Ok((socket,_))=result else { break; };
                        if connections.len() >= 128 { continue; }
                        let f = server.clone();
                        let mut closing = stopped.clone();
                        connections.spawn(async move {
                            tokio::select! {
                                _ = closing.changed() => {},
                                _ = f.serve_peer(socket) => {},
                            }
                        });
                    }
                }
            }
            drop(listener);
            connections.shutdown().await;
            listener_done.send_replace(true);
        });
        Ok(fed)
    }
    async fn serve_peer(&self, socket: tokio::net::TcpStream) -> anyhow::Result<()> {
        socket.set_nodelay(true)?;
        let tls = timeout(Duration::from_secs(5), self.net.accept.accept(socket)).await??;
        let peer = self.net.identity(tls.get_ref().1.peer_certificates())?;
        let service =
            hyper::service::service_fn(|request: Request<hyper::body::Incoming>| async move {
                let limit = if request.uri().path() == "/internal/reconfigure" {
                    crate::membership::CHANGE_REQUEST
                } else {
                    Duration::from_secs(12)
                };
                let response = match timeout(limit, self.route(peer, request.map(Body::new))).await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(e)) => {
                        tracing::debug!(%e,"peer request failed");
                        StatusCode::SERVICE_UNAVAILABLE.into_response()
                    }
                    Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
                };
                Ok::<_, Infallible>(response)
            });
        hyper::server::conn::http1::Builder::new()
            .timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(Duration::from_secs(12))
            .keep_alive(true)
            .serve_connection(TokioIo::new(tls), service)
            .await?;
        Ok(())
    }
    #[cfg(test)]
    pub(crate) async fn snapshot_then_purge(&self) {
        let applied = self.metrics().last_applied.unwrap();
        self.raft.trigger().snapshot().await.unwrap();
        let metrics = self
            .raft
            .wait(Some(Duration::from_secs(5)))
            .metrics(
                |m| m.snapshot.is_some_and(|s| s >= applied),
                "snapshot built",
            )
            .await
            .unwrap();
        let snapped = metrics.snapshot.unwrap();
        self.raft.trigger().purge_log(snapped.index).await.unwrap();
        self.raft
            .wait(Some(Duration::from_secs(5)))
            .metrics(|m| m.purged == Some(snapped), "prefix purged")
            .await
            .unwrap();
    }
    pub fn metrics(&self) -> RaftMetrics<Uuid, BasicNode> {
        self.raft.metrics().borrow().clone()
    }
    /// Keep a voter from timing out into candidacy in deterministic integration tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn suppress_test_nomination(&self) {
        self.raft.runtime_config().elect(false);
    }
    pub async fn shutdown(&self) -> anyhow::Result<()> {
        self.stop.send_replace(true);
        self.raft.shutdown().await?;
        let mut closed = self.listener_closed.clone();
        closed.wait_for(|done| *done).await?;
        Ok(())
    }
    pub async fn submit(&self, request_id: Uuid, command: Command) -> anyhow::Result<Outcome> {
        self.submit_as(Proposal::matchmaking(
            self.net.cfg.node_id,
            request_id,
            command,
        ))
        .await
    }

    pub async fn submit_state(
        &self,
        request_id: Uuid,
        command: StateCommand,
    ) -> anyhow::Result<Outcome> {
        self.submit_as(Proposal::state(self.net.cfg.node_id, request_id, command))
            .await
    }

    pub async fn upsert_session(
        &self,
        request_id: Uuid,
        entry: PlayerSessionEntry,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::UpsertSession(entry))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_presence(
        &self,
        request_id: Uuid,
        player_id: Uuid,
        version: u64,
        status: PresenceStatus,
        invisible: bool,
        status_message: Option<String>,
        active_room: Option<Uuid>,
        updated_at_ms: i64,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(
            request_id,
            StateCommand::UpdatePresence {
                player_id,
                version,
                status,
                invisible,
                status_message,
                active_room,
                updated_at_ms,
            },
        )
        .await
    }

    pub async fn end_session(
        &self,
        request_id: Uuid,
        player_id: Uuid,
        session_token: String,
        version: u64,
        updated_at_ms: i64,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(
            request_id,
            StateCommand::EndSession {
                player_id,
                session_token,
                version,
                updated_at_ms,
            },
        )
        .await
    }

    pub async fn upsert_friends_snapshot(
        &self,
        request_id: Uuid,
        snapshot: PlayerFriendsSnapshot,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::UpsertFriendsSnapshot(snapshot))
            .await
    }

    pub async fn apply_friend_delta(
        &self,
        request_id: Uuid,
        player_id: Uuid,
        version: u64,
        delta: FriendDelta,
        updated_at_ms: i64,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(
            request_id,
            StateCommand::ApplyFriendDelta {
                player_id,
                version,
                delta,
                updated_at_ms,
            },
        )
        .await
    }

    pub async fn upsert_party_snapshot(
        &self,
        request_id: Uuid,
        snapshot: PartyMembershipSnapshot,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::UpsertPartySnapshot(snapshot))
            .await
    }

    pub async fn apply_party_delta(
        &self,
        request_id: Uuid,
        party_id: Uuid,
        version: u64,
        delta: PartyDelta,
        updated_at_ms: i64,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(
            request_id,
            StateCommand::ApplyPartyDelta {
                party_id,
                version,
                delta,
                updated_at_ms,
            },
        )
        .await
    }

    pub async fn upsert_guild_snapshot(
        &self,
        request_id: Uuid,
        snapshot: GuildSnapshot,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::UpsertGuildSnapshot(snapshot))
            .await
    }

    pub async fn apply_guild_delta(
        &self,
        request_id: Uuid,
        guild_id: Uuid,
        version: u64,
        delta: GuildDelta,
        updated_at_ms: i64,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(
            request_id,
            StateCommand::ApplyGuildDelta {
                guild_id,
                version,
                delta,
                updated_at_ms,
            },
        )
        .await
    }

    pub async fn commit_match_ledger(
        &self,
        request_id: Uuid,
        summary: MatchLedgerSummary,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::CommitMatchLedger(summary))
            .await
    }

    pub async fn record_penalty_ledger(
        &self,
        request_id: Uuid,
        entry: PenaltyLedgerEntry,
    ) -> anyhow::Result<Outcome> {
        self.submit_state(request_id, StateCommand::RecordPenaltyLedger(entry))
            .await
    }

    pub(crate) fn voter(&self, id: Uuid) -> bool {
        self.metrics()
            .membership_config
            .voter_ids()
            .any(|v| v == id)
    }
    async fn submit_as(&self, p: Proposal) -> anyhow::Result<Outcome> {
        ensure!(self.voter(p.caller), "caller is not a voter");
        let id = self
            .raft
            .current_leader()
            .await
            .context("no elected leader")?;
        if id == self.net.cfg.node_id {
            return self.write_here(p).await;
        }
        self.net.post(id, "/internal/forward", &p, DEADLINE).await
    }
    async fn write_here(&self, mut p: Proposal) -> anyhow::Result<Outcome> {
        ensure!(self.voter(p.caller), "caller is not a voter");
        match (&p.command, &p.state_command) {
            (Some(Command::Allocate { host, .. }), None) => {
                if !self.voter(*host) {
                    return Ok(Err(ApplyError::Invalid));
                }
                p.epoch = Some(unix_epoch());
            }
            (Some(cmd), None) => {
                p.epoch = matches!(
                    cmd,
                    Command::Accept { .. }
                        | Command::Reject { .. }
                        | Command::HostReady { .. }
                        | Command::Expire { .. }
                )
                .then(unix_epoch);
            }
            (None, Some(_)) => {
                p.epoch = Some(unix_epoch());
            }
            _ => return Ok(Err(ApplyError::Invalid)),
        }
        Ok(timeout(DEADLINE, self.raft.client_write(p)).await??.data)
    }
    /// Read this node's last applied committed state without a quorum round trip.
    /// Use for display after authenticating local membership, not for admission decisions.
    pub fn inspect_applied<T>(&self, project: impl FnOnce(&Pool) -> T) -> T {
        self.store.inspect(project)
    }

    /// Read this node's last applied replicated session/social/ledger state without a quorum round trip.
    pub fn inspect_state_applied<T>(&self, project: impl FnOnce(&ReplicatedState) -> T) -> T {
        self.store.inspect_state(project)
    }

    pub async fn read(&self) -> anyhow::Result<Pool> {
        self.inspect(Clone::clone).await
    }

    pub async fn read_state(&self) -> anyhow::Result<ReplicatedState> {
        self.inspect_state(Clone::clone).await
    }

    /// Read a projection under the local state lock after confirming the quorum
    /// index. The closure must be short and must return owned data.
    pub async fn inspect<T>(&self, project: impl FnOnce(&Pool) -> T) -> anyhow::Result<T> {
        if let Some(old_leader) = self.read_barrier().await? {
            let pool = self
                .net
                .post(old_leader, "/internal/read", &(), DEADLINE)
                .await?;
            return Ok(project(&pool));
        }
        Ok(self.store.inspect(project))
    }

    pub async fn inspect_state<T>(
        &self,
        project: impl FnOnce(&ReplicatedState) -> T,
    ) -> anyhow::Result<T> {
        if let Some(old_leader) = self.read_barrier().await? {
            let state = self
                .net
                .post(old_leader, "/internal/read-state", &(), DEADLINE)
                .await?;
            return Ok(project(&state));
        }
        Ok(self.store.inspect_state(project))
    }

    pub async fn player_session(
        &self,
        player_id: Uuid,
    ) -> anyhow::Result<Option<PlayerSessionEntry>> {
        self.inspect_state(|s| s.player_session(player_id).cloned())
            .await
    }

    pub async fn session_by_token(
        &self,
        token: &str,
    ) -> anyhow::Result<Option<PlayerSessionEntry>> {
        self.inspect_state(|s| s.session_by_token(token).cloned())
            .await
    }

    pub async fn friends_snapshot(
        &self,
        player_id: Uuid,
    ) -> anyhow::Result<Option<PlayerFriendsSnapshot>> {
        self.inspect_state(|s| s.friends_snapshot(player_id).cloned())
            .await
    }

    pub async fn party_snapshot(
        &self,
        party_id: Uuid,
    ) -> anyhow::Result<Option<PartyMembershipSnapshot>> {
        self.inspect_state(|s| s.party_snapshot(party_id).cloned())
            .await
    }

    pub async fn player_party(
        &self,
        player_id: Uuid,
    ) -> anyhow::Result<Option<PartyMembershipSnapshot>> {
        self.inspect_state(|s| s.player_party(player_id).cloned())
            .await
    }

    pub async fn guild_snapshot(&self, guild_id: Uuid) -> anyhow::Result<Option<GuildSnapshot>> {
        self.inspect_state(|s| s.guild_snapshot(guild_id).cloned())
            .await
    }

    pub async fn player_guild(&self, player_id: Uuid) -> anyhow::Result<Option<GuildSnapshot>> {
        self.inspect_state(|s| s.player_guild(player_id).cloned())
            .await
    }

    pub async fn match_ledger(&self, match_id: Uuid) -> anyhow::Result<Option<MatchLedgerSummary>> {
        self.inspect_state(|s| s.match_ledger(match_id).cloned())
            .await
    }

    pub async fn player_ledger(
        &self,
        player_id: Uuid,
    ) -> anyhow::Result<Option<PlayerLedgerSummary>> {
        self.inspect_state(|s| s.player_ledger(player_id).cloned())
            .await
    }

    // A previous peer executable returns HTTP 404 for the read-index request.
    // During a rolling deployment its existing linearizable read RPC remains valid.
    async fn read_barrier(&self) -> anyhow::Result<Option<Uuid>> {
        let leader = self
            .raft
            .current_leader()
            .await
            .context("no elected leader")?;
        if leader == self.net.cfg.node_id {
            timeout(DEADLINE, self.raft.ensure_linearizable()).await??;
        } else {
            let index = match self
                .net
                .post::<_, Option<u64>>(leader, "/internal/read-index", &(), DEADLINE)
                .await
            {
                Ok(index) => index,
                Err(e)
                    if e.downcast_ref::<crate::net::PeerStatus>()
                        .is_some_and(|s| s.0 == StatusCode::NOT_FOUND) =>
                {
                    return Ok(Some(leader));
                }
                Err(e) => return Err(e),
            };
            self.raft
                .wait(Some(DEADLINE))
                .applied_index_at_least(index, "quorum read index")
                .await?;
        }
        Ok(None)
    }
    async fn read_here(&self) -> anyhow::Result<Pool> {
        timeout(DEADLINE, self.raft.ensure_linearizable()).await??;
        Ok(self.store.inspect(Clone::clone))
    }
    async fn read_state_here(&self) -> anyhow::Result<ReplicatedState> {
        timeout(DEADLINE, self.raft.ensure_linearizable()).await??;
        Ok(self.store.inspect_state(Clone::clone))
    }
    /// A linearizable read that sends the pool only when the applied index changed.
    pub async fn changes(&self, known: Option<u64>) -> anyhow::Result<(u64, Option<Pool>)> {
        if let Some(old_leader) = self.read_barrier().await? {
            return self
                .net
                .post(old_leader, "/internal/changes", &known, DEADLINE)
                .await;
        }
        Ok(self.store.pool_changes(known)?)
    }
    async fn changes_here(&self, known: Option<u64>) -> anyhow::Result<(u64, Option<Pool>)> {
        timeout(DEADLINE, self.raft.ensure_linearizable()).await??;
        Ok(self.store.pool_changes(known)?)
    }
    /// Run on the elected leader. All transports must already pin each proposed member.
    pub async fn change_membership(&self, voters: BTreeSet<Uuid>) -> anyhow::Result<()> {
        ensure!(!voters.is_empty(), "empty voter set");
        for id in &voters {
            let p = self.net.cfg.peers.get(id).context("unconfigured peer")?;
            if !self.voter(*id) {
                self.raft
                    .add_learner(*id, BasicNode::new(&p.address), true)
                    .await?;
            }
        }
        self.raft.change_membership(voters, false).await?;
        Ok(())
    }
    async fn route(&self, peer: Uuid, req: Request<Body>) -> anyhow::Result<Response<Body>> {
        if req
            .headers()
            .get("x-halcyon-pool")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse().ok())
            != Some(self.net.cfg.pool_id)
        {
            return Ok(StatusCode::FORBIDDEN.into_response());
        }
        let (parts, body) = req.into_parts();
        let path = parts.uri.path();
        let limit = if path == "/internal/genesis" {
            128
        } else if path == "/internal/rtt" {
            16
        } else if matches!(path, "/internal/chat" | "/internal/player-action") {
            1024
        } else if path == "/internal/session-action" {
            64 * 1024
        } else {
            MAX_BODY
        };
        let body = to_bytes(body, limit).await?;
        if parts.method == Method::POST {
            match path {
                "/internal/genesis" => {
                    let peer_genesis: [u8; 32] = decode(&body)?;
                    return if self.net.genesis == Some(peer_genesis)
                        && !self.raft.is_initialized().await?
                    {
                        cbor(&peer_genesis)
                    } else {
                        Ok(StatusCode::CONFLICT.into_response())
                    };
                }
                "/internal/append" => {
                    let r: AppendEntriesRequest<Types> = decode(&body)?;
                    ensure!(r.vote.leader_id.node_id == peer, "leader identity mismatch");
                    return cbor(&self.raft.append_entries(r).await);
                }
                "/internal/vote" => {
                    let r: VoteRequest<Uuid> = decode(&body)?;
                    ensure!(
                        r.vote.leader_id.node_id == peer,
                        "candidate identity mismatch"
                    );
                    return cbor(&self.raft.vote(r).await);
                }
                "/internal/snapshot" => {
                    let r: InstallSnapshotRequest<Types> = decode(&body)?;
                    ensure!(r.vote.leader_id.node_id == peer, "leader identity mismatch");
                    return cbor(&self.raft.install_snapshot(r).await);
                }
                _ => {}
            }
        }
        if path == "/internal/members" && parts.method == Method::POST {
            return cbor(&self.members().await?);
        }
        if path == "/federation/v1/membership" && parts.method == Method::GET {
            return Ok(axum::Json(self.members().await?).into_response());
        }
        if path == "/internal/observe/exited" && parts.method == Method::POST {
            let candidates: Vec<crate::ObserverExitCandidate> = decode(&body)?;
            return cbor(&self.observer_exit_here(peer, &candidates)?);
        }
        if path == "/internal/observe" && parts.method == Method::POST {
            return cbor(&self.observer_here(peer, decode(&body)?).await?);
        }
        if !self.voter(peer) {
            return Ok(StatusCode::FORBIDDEN.into_response());
        }
        if parts.method == Method::POST {
            match path {
                "/internal/player-action" => return cbor(&self.action_here(peer, decode(&body)?)?),
                "/internal/session-action" => {
                    return cbor(&self.session_action_here(peer, decode(&body)?).await?);
                }
                "/internal/chat" => {
                    self.chat_here(peer, decode(&body)?).await?;
                    return cbor(&());
                }
                "/internal/forward" => {
                    let p: Proposal = decode(&body)?;
                    if p.caller != peer {
                        return Ok(StatusCode::FORBIDDEN.into_response());
                    }
                    return cbor(&self.write_here(p).await?);
                }
                "/internal/capacity" => {
                    self.offers.update(peer, decode(&body)?)?;
                    return cbor(&());
                }
                "/internal/rtt" if self.voter(self.net.cfg.node_id) => {
                    decode::<()>(&body)?;
                    return cbor(&());
                }
                "/internal/read" => return cbor(&self.read_here().await?),
                "/internal/read-state" => return cbor(&self.read_state_here().await?),
                "/internal/read-index" => {
                    let (id, _) = timeout(DEADLINE, self.raft.get_read_log_id()).await??;
                    return cbor(&id.map(|id| id.index));
                }
                "/internal/reconfigure" => return cbor(&self.reconfigure(decode(&body)?).await),
                "/internal/changes" => return cbor(&self.changes_here(decode(&body)?).await?),
                _ => {}
            }
        }
        let Some(resource) = path.strip_prefix("/federation/v1/") else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let seg: Vec<_> = resource.split('/').collect();
        if let ["hosts", key, "capacity"] = seg.as_slice()
            && parts.method == Method::PUT
        {
            if peer.to_string() != *key {
                return Ok(StatusCode::FORBIDDEN.into_response());
            }
            let Ok(msg) = serde_json::from_slice(&body) else {
                return Ok(StatusCode::BAD_REQUEST.into_response());
            };
            return Ok(if self.offers.update(peer, msg).is_ok() {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::CONFLICT
            }
            .into_response());
        }
        if parts.method == Method::GET {
            let data = match seg.as_slice() {
                ["tickets", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect(|pool| {
                        id.and_then(|id| pool.tickets().get(&id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["allocations", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect(|pool| {
                        id.and_then(|id| pool.allocations().get(&id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["sessions", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.player_session(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["social", "friends", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.friends_snapshot(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["social", "parties", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.party_snapshot(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["social", "guilds", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.guild_snapshot(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["ledgers", "matches", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.match_ledger(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                ["ledgers", "players", id] => {
                    let id = Uuid::parse_str(id).ok();
                    self.inspect_state(|s| {
                        id.and_then(|id| s.player_ledger(id))
                            .map(serde_json::to_value)
                    })
                    .await?
                }
                _ => None,
            };
            return Ok(match data {
                Some(v) => axum::Json(v?).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            });
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Write {
            request_id: Uuid,
            command: Command,
        }
        let Ok(w) = serde_json::from_slice::<Write>(&body) else {
            return Ok(StatusCode::BAD_REQUEST.into_response());
        };
        let matches = match (&w.command, seg.as_slice()) {
            (Command::Enqueue(t), ["tickets", id]) => t.id.to_string() == *id,
            (Command::Cancel(t), ["tickets", id]) => t.id.to_string() == *id,
            (Command::Allocate { id, .. }, ["allocations", key]) => id.to_string() == *key,
            (Command::Accept { id, ticket }, ["allocations", key, "acceptances", t]) => {
                id.to_string() == *key && ticket.id.to_string() == *t
            }
            (Command::HostReady { id, .. }, ["allocations", key, "readiness"]) => {
                id.to_string() == *key
            }
            (Command::Abort { id }, ["allocations", key, "abort"]) => id.to_string() == *key,
            (Command::Finish { id, .. } | Command::Settle { id, .. }, ["results", key]) => {
                id.to_string() == *key
            }
            _ => false,
        };
        if !matches {
            return Ok(StatusCode::BAD_REQUEST.into_response());
        }
        let method = if matches!(w.command, Command::Cancel(_)) {
            Method::DELETE
        } else {
            Method::PUT
        };
        if method != parts.method {
            return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
        }
        // The originating certificate must reach the leader to authorize a REST write.
        if let Some(leader) = self.raft.current_leader().await
            && leader != self.net.cfg.node_id
        {
            let address = &self
                .net
                .cfg
                .peers
                .get(&leader)
                .context("unknown leader")?
                .address;
            return Ok(
                axum::response::Redirect::temporary(&format!("https://{address}{path}"))
                    .into_response(),
            );
        }
        let result = self
            .submit_as(Proposal::matchmaking(peer, w.request_id, w.command))
            .await?;
        Ok(match result {
            Ok(()) => StatusCode::NO_CONTENT,
            Err(ApplyError::Forbidden) => StatusCode::FORBIDDEN,
            Err(ApplyError::Missing) => StatusCode::NOT_FOUND,
            Err(ApplyError::Invalid) => StatusCode::BAD_REQUEST,
            Err(ApplyError::Conflict) => StatusCode::CONFLICT,
        }
        .into_response())
    }
}
