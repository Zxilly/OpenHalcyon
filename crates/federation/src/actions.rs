use crate::Federation;
use halcyon_matchmaking::{Phase, TicketPhase};
use halcyon_types::player_actions::{ActionCall, ActionDecision, ActionReply};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Request {
    room: Uuid,
    player: Uuid,
    call: ActionCall,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionActionRequest {
    pub(crate) player_id: Uuid,
    pub(crate) kind: String,
    pub(crate) payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionActionReply {
    Delivered(Vec<u8>),
    Offline,
}

type Handler = dyn Fn(Uuid, Uuid, Uuid, ActionCall) -> ActionReply + Send + Sync;
type SessionHandler = dyn Fn(Uuid, Uuid, &str, &[u8]) -> Option<Vec<u8>> + Send + Sync;

#[derive(Default, Clone)]
pub(crate) struct Actions {
    match_handler: Arc<RwLock<Option<Arc<Handler>>>>,
    session_handler: Arc<RwLock<Option<Arc<SessionHandler>>>>,
}

impl Federation {
    pub fn attach_actions(
        &self,
        handler: impl Fn(Uuid, Uuid, Uuid, ActionCall) -> ActionReply + Send + Sync + 'static,
    ) {
        *self
            .actions
            .match_handler
            .write()
            .expect("action handler lock") = Some(Arc::new(handler));
    }

    pub fn attach_session_actions(
        &self,
        handler: impl Fn(Uuid, Uuid, &str, &[u8]) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) {
        *self
            .actions
            .session_handler
            .write()
            .expect("session action handler lock") = Some(Arc::new(handler));
    }

    pub fn session_owner_applied(&self, player_id: Uuid) -> Option<Uuid> {
        self.store
            .inspect_state(|state| state.session_owner(player_id))
            .filter(|owner| self.voter(*owner))
    }

    pub async fn session_owner(&self, player_id: Uuid) -> anyhow::Result<Option<Uuid>> {
        let owner = self
            .inspect_state(|state| state.session_owner(player_id))
            .await?;
        Ok(owner.filter(|id| self.voter(*id)))
    }

    pub async fn forward_session_action(
        &self,
        player_id: Uuid,
        kind: &str,
        payload: &[u8],
    ) -> anyhow::Result<SessionActionReply> {
        let local = self.net.cfg.node_id;
        let Some(owner) = self.session_owner(player_id).await? else {
            return Ok(SessionActionReply::Offline);
        };
        let request = SessionActionRequest {
            player_id,
            kind: kind.to_owned(),
            payload: payload.to_vec(),
        };
        if owner == local {
            self.session_action_here(local, request).await
        } else {
            self.net
                .post(
                    owner,
                    "/internal/session-action",
                    &request,
                    Duration::from_secs(3),
                )
                .await
        }
    }

    pub(crate) async fn session_action_here(
        &self,
        origin: Uuid,
        request: SessionActionRequest,
    ) -> anyhow::Result<SessionActionReply> {
        if !self.voter(origin)
            || self
                .inspect_state(|state| state.session_owner(request.player_id))
                .await?
                != Some(self.net.cfg.node_id)
        {
            return Ok(SessionActionReply::Offline);
        }
        let handler = self
            .actions
            .session_handler
            .read()
            .expect("session action handler lock")
            .clone()
            .ok_or_else(|| anyhow::anyhow!("session action host offline"))?;
        Ok(
            match handler(origin, request.player_id, &request.kind, &request.payload) {
                Some(reply) => SessionActionReply::Delivered(reply),
                None => SessionActionReply::Offline,
            },
        )
    }

    fn action_host(&self, home: Uuid, room: Uuid, player: Uuid) -> Option<Uuid> {
        if !self.voter(home) {
            return None;
        }
        self.store.inspect(|pool| {
            let alloc = pool.allocations().get(&room)?;
            if alloc.phase != Phase::Ready {
                return None;
            }
            alloc
                .tickets
                .iter()
                .any(|seat| {
                    pool.tickets().get(&seat.id).is_some_and(|entry| {
                        entry.ticket.generation == seat.generation
                            && entry.phase == TicketPhase::Assigned(room)
                            && entry.ticket.home == home
                            && entry.ticket.players.contains(&player)
                    })
                })
                .then_some(alloc.host)
        })
    }
    pub async fn player_action(
        &self,
        room: Uuid,
        player: Uuid,
        call: ActionCall,
    ) -> anyhow::Result<ActionReply> {
        let local = self.net.cfg.node_id;
        let request = Request { room, player, call };
        let Some(host) = self.action_host(local, room, player) else {
            return Ok(ActionReply::Decision(ActionDecision::Unavailable));
        };
        if host == local {
            self.action_here(local, request)
        } else {
            self.net
                .post(
                    host,
                    "/internal/player-action",
                    &request,
                    Duration::from_secs(3),
                )
                .await
        }
    }
    pub(crate) fn action_here(&self, home: Uuid, r: Request) -> anyhow::Result<ActionReply> {
        if self.action_host(home, r.room, r.player) != Some(self.net.cfg.node_id) {
            return Ok(ActionReply::Decision(ActionDecision::Unavailable));
        }
        let handler = self
            .actions
            .match_handler
            .read()
            .expect("action handler lock")
            .clone()
            .ok_or_else(|| anyhow::anyhow!("action host offline"))?;
        Ok(handler(home, r.room, r.player, r.call))
    }
}
