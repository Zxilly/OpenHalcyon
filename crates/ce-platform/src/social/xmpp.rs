use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap},
    sync::{Arc, Mutex},
};

use halcyon_platform::PlayerProfile;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{Error, Platform, now};

const AUTH_LIFETIME: u64 = 10 * 60;

#[derive(Default)]
pub(crate) struct Chat {
    pub(crate) authority: Option<String>,
    grants: Mutex<Index>,
}

struct Grant {
    password: String,
    session: String,
    expires: u64,
}

#[derive(Default)]
struct Index {
    grants: HashMap<Uuid, Grant>,
    expiries: BinaryHeap<Reverse<(u64, Uuid)>>,
}

impl Index {
    fn expire(&mut self, current: u64) {
        while let Some(&Reverse((deadline, player))) = self.expiries.peek() {
            if deadline > current {
                break;
            }
            self.expiries.pop();
            if let Some(grant) = self.grants.get(&player) {
                if grant.expires > current {
                    self.expiries.push(Reverse((grant.expires, player)));
                } else {
                    self.grants.remove(&player);
                }
            }
        }
    }
}

impl Chat {
    pub(crate) fn fields(
        &self,
        session: &str,
        profile: &PlayerProfile,
    ) -> Result<Option<ChatFields>, Error> {
        let Some(authority) = self.authority.as_deref() else {
            return Ok(None);
        };
        Ok(Some(ChatFields {
            chat_url: format!("xmpp://{authority}"),
            chat_user: profile.player_id,
            chat_pass: self.issue(profile.player_id, session)?,
        }))
    }

    fn issue(&self, player: Uuid, session: &str) -> Result<String, Error> {
        let mut index = self.grants.lock().map_err(|_| Error::Internal)?;
        let current = now();
        index.expire(current);
        if let Some(grant) = index.grants.get(&player)
            && grant.session == session
            && grant.expires > current + 60
        {
            return Ok(grant.password.clone());
        }
        let mut password = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        password.truncate(40);
        let expires = current + AUTH_LIFETIME;
        let previous = index.grants.insert(
            player,
            Grant {
                password: password.clone(),
                session: session.to_owned(),
                expires,
            },
        );
        if previous.is_none() {
            index.expiries.push(Reverse((expires, player)));
        }
        Ok(password)
    }

    fn check(&self, player: Uuid, password: &str) -> Option<String> {
        if password.len() != 40 {
            return None;
        }
        let mut index = self.grants.lock().ok()?;
        index.expire(now());
        let grant = index.grants.get(&player)?;
        bool::from(grant.password.as_bytes().ct_eq(password.as_bytes()))
            .then(|| grant.session.clone())
    }
}

impl Platform {
    pub fn with_xmpp(mut self: Arc<Self>, authority: &str) -> Result<Arc<Self>, Error> {
        let authority = authority
            .parse::<axum::http::uri::Authority>()
            .ok()
            .filter(|value| {
                value.port_u16().is_some_and(|port| port != 0) && !value.as_str().contains('@')
            })
            .ok_or(Error::Config("expected XMPP public host:port"))?;
        let platform =
            Arc::get_mut(&mut self).ok_or(Error::Config("configure XMPP before serving"))?;
        platform.xmpp.authority = Some(authority.to_string());
        Ok(self)
    }

    async fn xmpp_presence_preferences(&self, session: &str) -> (bool, bool) {
        let Ok(actor) = self.app.profile(session).await else {
            return (false, false);
        };
        self.community
            .presence_preferences(actor.player_id)
            .await
            .unwrap_or((false, false))
    }
}

#[async_trait::async_trait]
impl halcyon_chat::Directory for Platform {
    async fn authenticate(&self, user: Uuid, pass: &str) -> Option<String> {
        let session = self.xmpp.check(user, pass)?;
        let actor = self.app.profile(&session).await.ok()?.player_id;
        (actor == user).then_some(session)
    }

    async fn contacts(&self, session: &str) -> Option<Vec<halcyon_chat::Contact>> {
        let actor = self.app.profile(session).await.ok()?.player_id;
        let mut contacts = BTreeMap::new();
        for (id, name) in self.app.local_match_contacts(session).await.ok()? {
            contacts.insert(id, name);
        }
        let friends = self
            .community
            .execute(actor, halcyon_community::Action::Friends)
            .await
            .ok()?;
        for contact in friends["friends"].as_array()? {
            let id = Uuid::parse_str(contact["playerId"].as_str()?).ok()?;
            let handle = contact["handle"].as_str()?;
            contacts.insert(id, handle.to_owned());
        }
        Some(
            contacts
                .into_iter()
                .map(|(id, name)| halcyon_chat::Contact { id, name })
                .collect(),
        )
    }

    async fn presence_allowed(&self, session: &str) -> bool {
        self.xmpp_presence_preferences(session).await.0
    }

    async fn receives_presence(&self, session: &str) -> bool {
        self.xmpp_presence_preferences(session).await.1
    }

    async fn authorize_room(
        &self,
        session: &str,
        kind: halcyon_chat::RoomKind,
        group_id: Uuid,
        conference_domain: &str,
    ) -> Option<halcyon_chat::RoomAccess> {
        let actor = self.app.profile(session).await.ok()?.player_id;
        let (room_name, role, default_nick) = self
            .community
            .authorize_group_member(actor, to_group_kind(kind), group_id)
            .await
            .ok()
            .flatten()?;
        Some(halcyon_chat::RoomAccess {
            room_jid: format!("{}-{group_id}@{conference_domain}", kind.prefix()),
            room_name,
            role: to_room_role(role),
            default_nick,
        })
    }

    async fn list_rooms(
        &self,
        session: &str,
        conference_domain: &str,
    ) -> Vec<halcyon_chat::RoomAccess> {
        let Ok(profile) = self.app.profile(session).await else {
            return Vec::new();
        };
        let Ok(rooms) = self.community.player_group_rooms(profile.player_id).await else {
            return Vec::new();
        };
        rooms
            .into_iter()
            .map(|(kind, id, room_name, role, default_nick)| {
                let room_kind = from_group_kind(kind);
                halcyon_chat::RoomAccess {
                    room_jid: format!("{}-{id}@{conference_domain}", room_kind.prefix()),
                    room_name,
                    role: to_room_role(role),
                    default_nick,
                }
            })
            .collect()
    }

    async fn persist_offline_message(
        &self,
        sender: Uuid,
        recipient: Uuid,
        body: &str,
        created_at_ms: i64,
    ) -> Result<bool, String> {
        self.community
            .persist_offline_chat_message(
                sender.to_string(),
                recipient.to_string(),
                body.to_owned(),
                created_at_ms,
            )
            .await
            .map(|_| true)
            .map_err(|err| err.to_string())
    }

    async fn fetch_offline_messages(&self, session: &str) -> Vec<halcyon_chat::StoredChatMessage> {
        let Ok(profile) = self.app.profile(session).await else {
            return Vec::new();
        };
        self.community
            .list_undelivered_chat_messages(profile.player_id, 200)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|row| halcyon_chat::StoredChatMessage {
                id: row.id,
                room_jid: row.room_jid,
                sender: row.sender,
                recipient: row.recipient,
                body: row.body,
                created_at_ms: row.created_at_ms,
            })
            .collect()
    }

    async fn ack_offline_messages(&self, session: &str, ids: &[i64]) -> Result<(), String> {
        let profile = self
            .app
            .profile(session)
            .await
            .map_err(|err| err.to_string())?;
        self.community
            .mark_chat_messages_delivered(profile.player_id, ids.to_vec())
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn save_room_message(
        &self,
        room_jid: &str,
        sender: Uuid,
        nick: &str,
        body: &str,
        created_at_ms: i64,
    ) -> Result<(), String> {
        self.community
            .persist_room_chat_message(
                room_jid.to_owned(),
                format!("{sender}/{nick}"),
                body.to_owned(),
                created_at_ms,
            )
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn room_history(
        &self,
        session: &str,
        room_jid: &str,
        limit: usize,
    ) -> Vec<halcyon_chat::StoredChatMessage> {
        let Ok(profile) = self.app.profile(session).await else {
            return Vec::new();
        };
        let Some((local, _)) = room_jid.split_once('@') else {
            return Vec::new();
        };
        let Some((kind, group_id)) = halcyon_chat::RoomKind::parse_localpart(local) else {
            return Vec::new();
        };
        let Ok(Some(_)) = self
            .community
            .authorize_group_member(profile.player_id, to_group_kind(kind), group_id)
            .await
        else {
            return Vec::new();
        };
        let rows = self
            .community
            .list_recent_room_messages(room_jid.to_owned(), limit as i64)
            .await
            .unwrap_or_default();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let sender = if row.sender.contains('/') {
                row.sender
            } else if let Ok(sender_id) = Uuid::parse_str(&row.sender) {
                if let Ok(Some(handle)) = self.community.player_handle(sender_id).await {
                    format!("{sender_id}/{handle}")
                } else {
                    row.sender
                }
            } else {
                row.sender
            };
            out.push(halcyon_chat::StoredChatMessage {
                id: row.id,
                room_jid: row.room_jid,
                sender,
                recipient: row.recipient,
                body: row.body,
                created_at_ms: row.created_at_ms,
            });
        }
        out
    }
}

fn to_group_kind(kind: halcyon_chat::RoomKind) -> halcyon_community::GroupKind {
    match kind {
        halcyon_chat::RoomKind::Guild => halcyon_community::GroupKind::Guild,
        halcyon_chat::RoomKind::Team => halcyon_community::GroupKind::Team,
        halcyon_chat::RoomKind::Party => halcyon_community::GroupKind::Party,
    }
}

fn from_group_kind(kind: halcyon_community::GroupKind) -> halcyon_chat::RoomKind {
    match kind {
        halcyon_community::GroupKind::Guild => halcyon_chat::RoomKind::Guild,
        halcyon_community::GroupKind::Team => halcyon_chat::RoomKind::Team,
        halcyon_community::GroupKind::Party => halcyon_chat::RoomKind::Party,
    }
}

fn to_room_role(role: halcyon_community::Role) -> halcyon_chat::RoomRole {
    match role {
        halcyon_community::Role::Owner => halcyon_chat::RoomRole::Owner,
        halcyon_community::Role::Officer => halcyon_chat::RoomRole::Admin,
        halcyon_community::Role::Member => halcyon_chat::RoomRole::Participant,
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatFields {
    pub chat_url: String,
    pub chat_user: Uuid,
    pub chat_pass: String,
}

#[cfg(test)]
mod tests {
    use halcyon_chat::{Directory, RoomKind, RoomRole};
    use halcyon_community::{Action, GroupKind, GroupSettings};
    use halcyon_platform::{
        AppState, HostError, HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation,
    };
    use std::sync::Arc;
    use uuid::Uuid;

    use crate::{Config, Platform};

    struct NoHost;
    impl MatchHost for NoHost {
        fn reserve(&self, _: Reservation) -> HostResult<HostedMatch> {
            Err(HostError::HostUnavailable)
        }
    }

    #[tokio::test]
    async fn sqlite_backed_xmpp_directory_enforces_muc_auth_history_and_offline_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("xmpp-social.sqlite");
        let open = || {
            let app = AppState::open(
                PlatformConfig {
                    database_path: db.clone(),
                    public_address: "127.0.0.1:8443".into(),
                    seats_per_match: 6,
                },
                Arc::new(NoHost),
            )
            .unwrap();
            Platform::new(
                app,
                Config {
                    authority: "127.0.0.1:8443".into(),
                    notify_authority: "127.0.0.1:2112".into(),
                },
                &[44; 32],
                &db,
                None,
            )
            .unwrap()
            .with_xmpp("127.0.0.1:5222")
            .unwrap()
        };

        let platform = open();
        let alice = platform.app.create_guest("Alice".into()).await.unwrap();
        let bob = platform.app.create_guest("Bob".into()).await.unwrap();
        let outsider = platform.app.create_guest("Outsider".into()).await.unwrap();
        for (guest, name) in [(&alice, "Alice"), (&bob, "Bob"), (&outsider, "Outsider")] {
            platform
                .community
                .observe_player(guest.player_id, name.to_owned(), true)
                .await
                .unwrap();
        }

        // Create guild, team, and party and add Bob to guild & team.
        let guild = platform
            .community
            .execute(
                alice.player_id,
                Action::CreateGroup {
                    kind: GroupKind::Guild,
                    name: "Vanguard".into(),
                    settings: GroupSettings {
                        invite_only: Some(false),
                        ..Default::default()
                    },
                },
            )
            .await
            .unwrap();
        let guild_id = Uuid::parse_str(guild["id"].as_str().unwrap()).unwrap();
        platform
            .community
            .execute(bob.player_id, Action::JoinOpenGuild { group: guild_id })
            .await
            .unwrap();

        let team = platform
            .community
            .execute(
                alice.player_id,
                Action::CreateGroup {
                    kind: GroupKind::Team,
                    name: "Apex".into(),
                    settings: GroupSettings {
                        tag: Some("APX".into()),
                        ..Default::default()
                    },
                },
            )
            .await
            .unwrap();
        let team_id = Uuid::parse_str(team["id"].as_str().unwrap()).unwrap();

        let party = platform
            .community
            .execute(
                alice.player_id,
                Action::CreateGroup {
                    kind: GroupKind::Party,
                    name: "Duo".into(),
                    settings: GroupSettings::default(),
                },
            )
            .await
            .unwrap();
        let party_id = Uuid::parse_str(party["id"].as_str().unwrap()).unwrap();

        let rooms = platform
            .list_rooms(&alice.session_token, "conference.localhost")
            .await;
        assert_eq!(rooms.len(), 3);
        let guild_access = platform
            .authorize_room(
                &alice.session_token,
                RoomKind::Guild,
                guild_id,
                "conference.localhost",
            )
            .await
            .unwrap();
        assert_eq!(guild_access.role, RoomRole::Owner);
        assert_eq!(
            guild_access.room_jid,
            format!("guild-{guild_id}@conference.localhost")
        );
        assert!(
            platform
                .authorize_room(
                    &bob.session_token,
                    RoomKind::Guild,
                    guild_id,
                    "conference.localhost",
                )
                .await
                .is_some()
        );
        assert!(
            platform
                .authorize_room(
                    &outsider.session_token,
                    RoomKind::Guild,
                    guild_id,
                    "conference.localhost",
                )
                .await
                .is_none()
        );
        assert!(
            platform
                .authorize_room(
                    &outsider.session_token,
                    RoomKind::Team,
                    team_id,
                    "conference.localhost",
                )
                .await
                .is_none()
        );
        assert!(
            platform
                .authorize_room(
                    &alice.session_token,
                    RoomKind::Party,
                    party_id,
                    "conference.localhost",
                )
                .await
                .is_some()
        );

        // Persist offline 1v1 messages and MUC room history, then reopen Platform to verify durability.
        assert!(
            platform
                .persist_offline_message(
                    alice.player_id,
                    bob.player_id,
                    "offline-1",
                    1_700_000_000_000
                )
                .await
                .unwrap()
        );
        assert!(
            platform
                .persist_offline_message(
                    alice.player_id,
                    bob.player_id,
                    "offline-2",
                    1_700_000_005_000
                )
                .await
                .unwrap()
        );
        platform
            .save_room_message(
                &guild_access.room_jid,
                alice.player_id,
                "Cap",
                "guild-hist-1",
                1_700_000_001_000,
            )
            .await
            .unwrap();
        platform
            .save_room_message(
                &guild_access.room_jid,
                bob.player_id,
                "Wing",
                "guild-hist-2",
                1_700_000_002_000,
            )
            .await
            .unwrap();

        drop(platform);
        let reopened = open();

        let pending = reopened.fetch_offline_messages(&bob.session_token).await;
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].body, "offline-1");
        assert_eq!(pending[1].body, "offline-2");
        let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
        reopened
            .ack_offline_messages(&bob.session_token, &ids)
            .await
            .unwrap();
        assert!(
            reopened
                .fetch_offline_messages(&bob.session_token)
                .await
                .is_empty()
        );

        let history = reopened
            .room_history(&bob.session_token, &guild_access.room_jid, 10)
            .await;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].body, "guild-hist-1");
        assert_eq!(history[1].body, "guild-hist-2");
        assert!(
            reopened
                .room_history(&outsider.session_token, &guild_access.room_jid, 10)
                .await
                .is_empty()
        );

        // Kick Bob from guild -> immediate MUC authorization and history revocation.
        reopened
            .community
            .execute(
                alice.player_id,
                Action::Kick {
                    kind: GroupKind::Guild,
                    target: bob.player_id,
                },
            )
            .await
            .unwrap();
        assert!(
            reopened
                .authorize_room(
                    &bob.session_token,
                    RoomKind::Guild,
                    guild_id,
                    "conference.localhost",
                )
                .await
                .is_none()
        );
        assert!(
            reopened
                .room_history(&bob.session_token, &guild_access.room_jid, 10)
                .await
                .is_empty()
        );
    }
}
