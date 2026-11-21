//! Local XMPP client streams using STARTTLS, SASL PLAIN, resource binding,
//! XEP-0045 Multi-User Chat, and XEP-0203 delayed/offline message delivery.
use async_trait::async_trait;
use std::io;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Contact {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomKind {
    Guild,
    Team,
    Party,
}

impl RoomKind {
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Guild => "guild",
            Self::Team => "team",
            Self::Party => "party",
        }
    }

    #[must_use]
    pub fn parse_localpart(local: &str) -> Option<(Self, Uuid)> {
        let (kind, raw_id) = if let Some(rest) = local.strip_prefix("guild-") {
            (Self::Guild, rest)
        } else if let Some(rest) = local.strip_prefix("team-") {
            (Self::Team, rest)
        } else {
            let rest = local.strip_prefix("party-")?;
            (Self::Party, rest)
        };
        let id = Uuid::parse_str(raw_id).ok()?;
        Some((kind, id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomRole {
    Owner,
    Admin,
    Participant,
}

impl RoomRole {
    #[must_use]
    pub const fn affiliation(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Participant => "member",
        }
    }

    #[must_use]
    pub const fn muc_role(self) -> &'static str {
        match self {
            Self::Owner | Self::Admin => "moderator",
            Self::Participant => "participant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomAccess {
    pub room_jid: String,
    pub room_name: String,
    pub role: RoomRole,
    pub default_nick: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredChatMessage {
    pub id: i64,
    pub room_jid: Option<String>,
    pub sender: String,
    pub recipient: Option<String>,
    pub body: String,
    pub created_at_ms: i64,
}

#[async_trait]
pub trait Directory: Send + Sync + 'static {
    async fn authenticate(&self, user: Uuid, pass: &str) -> Option<String>;
    /// None signals an invalid session. Only authorized contacts belong here.
    async fn contacts(&self, session: &str) -> Option<Vec<Contact>>;
    /// Revalidated when delivering presence, including initial presence and disconnect.
    async fn presence_allowed(&self, _session: &str) -> bool {
        true
    }
    async fn receives_presence(&self, _session: &str) -> bool {
        true
    }
    /// Verify membership for a MUC room (`guild-<id>`, `team-<id>`, `party-<id>`).
    async fn authorize_room(
        &self,
        _session: &str,
        _kind: RoomKind,
        _group_id: Uuid,
        _conference_domain: &str,
    ) -> Option<RoomAccess> {
        None
    }
    /// List authorized MUC rooms for XEP-0030 `disco#items` on `conference.<domain>`.
    async fn list_rooms(&self, _session: &str, _conference_domain: &str) -> Vec<RoomAccess> {
        Vec::new()
    }
    /// Persist an offline 1v1 chat message (`delivered = 0`). Returning `Ok(true)` marks persisted.
    async fn persist_offline_message(
        &self,
        _sender: Uuid,
        _recipient: Uuid,
        _body: &str,
        _created_at_ms: i64,
    ) -> Result<bool, String> {
        Ok(false)
    }
    /// Fetch undelivered 1v1 messages for the authenticated user on initial available presence.
    async fn fetch_offline_messages(&self, _session: &str) -> Vec<StoredChatMessage> {
        Vec::new()
    }
    /// Mark flushed offline 1v1 messages as delivered (`delivered = 1`).
    async fn ack_offline_messages(&self, _session: &str, _ids: &[i64]) -> Result<(), String> {
        Ok(())
    }
    /// Persist a MUC `type='groupchat'` message for room history replay.
    async fn save_room_message(
        &self,
        _room_jid: &str,
        _sender: Uuid,
        _nick: &str,
        _body: &str,
        _created_at_ms: i64,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Fetch recent MUC `type='groupchat'` history ordered oldest-to-newest.
    async fn room_history(
        &self,
        _session: &str,
        _room_jid: &str,
        _limit: usize,
    ) -> Vec<StoredChatMessage> {
        Vec::new()
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid XMPP stream")
}
mod server;
mod xml;
pub use server::Server;
