//! Replicated cluster state beyond matchmaking allocations:
//! cross-node player sessions/presence, social snapshots/deltas, and
//! idempotent completed match & MMR/penalty ledgers.
//!
//! All state uses deterministic `BTreeMap`/`BTreeSet` containers and fixed
//! integer/fixed-point arithmetic so Raft snapshots serialize identically
//! across all nodes.

use halcyon_matchmaking::Error as ApplyError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_STR_SHORT: usize = 64;
const MAX_STR_TOKEN: usize = 256;
const MAX_STR_MOTTO: usize = 256;
const MAX_FRIENDS: usize = 2000;
const MAX_REQUESTS: usize = 1000;
const MAX_PARTY_MEMBERS: usize = 10;
const MAX_GUILD_MEMBERS: usize = 250;
const MAX_MATCH_PARTICIPANTS: usize = 10;
const DEFAULT_KARMA_SCORE: i32 = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceStatus {
    Online,
    InQueue,
    InMatch,
    Spectating,
    Away,
    #[default]
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerSessionEntry {
    pub player_id: Uuid,
    pub account_id: Uuid,
    pub session_token: String,
    pub handle: String,
    pub owner_node: Uuid,
    pub status: PresenceStatus,
    pub invisible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_room: Option<Uuid>,
    pub version: u64,
    pub updated_at_ms: i64,
}

impl PlayerSessionEntry {
    pub fn is_online(&self) -> bool {
        self.status != PresenceStatus::Offline
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendEntry {
    pub friend_id: Uuid,
    pub handle: String,
    pub favorite: bool,
    pub since_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendRequestEntry {
    pub other_id: Uuid,
    pub incoming: bool,
    pub created_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerFriendsSnapshot {
    pub player_id: Uuid,
    pub version: u64,
    pub friends: BTreeMap<Uuid, FriendEntry>,
    pub pending_requests: BTreeMap<Uuid, FriendRequestEntry>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FriendDelta {
    AddOrUpdate {
        friend_id: Uuid,
        handle: String,
        favorite: bool,
    },
    Remove {
        friend_id: Uuid,
    },
    SetFavorite {
        friend_id: Uuid,
        favorite: bool,
    },
    AddRequest {
        other_id: Uuid,
        incoming: bool,
    },
    RemoveRequest {
        other_id: Uuid,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyRole {
    Leader,
    Member,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMemberEntry {
    pub player_id: Uuid,
    pub role: PartyRole,
    pub side: u8,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMembershipSnapshot {
    pub party_id: Uuid,
    pub version: u64,
    pub leader_id: Uuid,
    pub mode: String,
    pub members: BTreeMap<Uuid, PartyMemberEntry>,
    pub invites: BTreeSet<Uuid>,
    pub disbanded: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartyDelta {
    Join { player_id: Uuid, side: u8 },
    Leave { player_id: Uuid },
    SetLeader { leader_id: Uuid },
    SetReady { player_id: Uuid, ready: bool },
    SetMode { mode: String },
    Invite { player_id: Uuid },
    RevokeInvite { player_id: Uuid },
    Disband,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuildRole {
    Leader,
    Officer,
    Member,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildMemberEntry {
    pub player_id: Uuid,
    pub handle: String,
    pub role: GuildRole,
    pub fame_contributed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildSnapshot {
    pub guild_id: Uuid,
    pub version: u64,
    pub name: String,
    pub tag: String,
    pub motto: String,
    pub members: BTreeMap<Uuid, GuildMemberEntry>,
    pub fame: u64,
    pub xp: u64,
    pub level: u32,
    pub season_chest_level: u32,
    pub tier: u32,
    pub disbanded: bool,
    #[serde(default)]
    pub applied_deltas: BTreeSet<Uuid>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuildDelta {
    SetMember {
        player_id: Uuid,
        handle: String,
        role: GuildRole,
    },
    RemoveMember {
        player_id: Uuid,
    },
    RecordProgression {
        delta_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contributor_id: Option<Uuid>,
        fame_delta: u64,
        xp_delta: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        season_chest_level: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tier: Option<u32>,
    },
    UpdateInfo {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motto: Option<String>,
    },
    Disband,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerPenaltyKind {
    #[default]
    None,
    MatchRejection,
    Dodge,
    Afk,
    LowPriorityQueue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchParticipantLedger {
    pub player_id: Uuid,
    pub team: u8,
    pub won: bool,
    pub mmr_before: i32,
    pub mmr_after: i32,
    pub mmr_delta: i32,
    pub vst_before_milli: i64,
    pub vst_after_milli: i64,
    pub penalty: LedgerPenaltyKind,
    pub penalty_delta: i32,
    pub karma_delta: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchLedgerSummary {
    pub match_id: Uuid,
    pub queue: String,
    pub host_node: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_team: Option<u8>,
    pub duration_secs: u32,
    pub result_digest: String,
    pub settled_at_ms: i64,
    pub participants: BTreeMap<Uuid, MatchParticipantLedger>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerLedgerSummary {
    pub player_id: Uuid,
    pub matches_completed: u64,
    pub wins: u64,
    pub mmr_by_queue: BTreeMap<String, i32>,
    pub vst_milli_by_queue: BTreeMap<String, i64>,
    pub karma_score: i32,
    pub rejection_count: u32,
    pub dodge_count: u32,
    pub afk_count: u32,
    pub lpq_matches_remaining: u32,
    pub last_penalty: LedgerPenaltyKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_match_id: Option<Uuid>,
    pub updated_at_ms: i64,
}

impl PlayerLedgerSummary {
    fn new(player_id: Uuid) -> Self {
        Self {
            player_id,
            matches_completed: 0,
            wins: 0,
            mmr_by_queue: BTreeMap::new(),
            vst_milli_by_queue: BTreeMap::new(),
            karma_score: DEFAULT_KARMA_SCORE,
            rejection_count: 0,
            dodge_count: 0,
            afk_count: 0,
            lpq_matches_remaining: 0,
            last_penalty: LedgerPenaltyKind::None,
            last_match_id: None,
            updated_at_ms: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PenaltyLedgerEntry {
    pub event_id: Uuid,
    pub player_id: Uuid,
    pub penalty: LedgerPenaltyKind,
    pub penalty_delta: i32,
    pub lpq_matches_delta: i32,
    pub karma_delta: i32,
    pub occurred_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateCommand {
    UpsertSession(PlayerSessionEntry),
    UpdatePresence {
        player_id: Uuid,
        version: u64,
        status: PresenceStatus,
        invisible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status_message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_room: Option<Uuid>,
        updated_at_ms: i64,
    },
    EndSession {
        player_id: Uuid,
        session_token: String,
        version: u64,
        updated_at_ms: i64,
    },
    UpsertFriendsSnapshot(PlayerFriendsSnapshot),
    ApplyFriendDelta {
        player_id: Uuid,
        version: u64,
        delta: FriendDelta,
        updated_at_ms: i64,
    },
    UpsertPartySnapshot(PartyMembershipSnapshot),
    ApplyPartyDelta {
        party_id: Uuid,
        version: u64,
        delta: PartyDelta,
        updated_at_ms: i64,
    },
    UpsertGuildSnapshot(GuildSnapshot),
    ApplyGuildDelta {
        guild_id: Uuid,
        version: u64,
        delta: GuildDelta,
        updated_at_ms: i64,
    },
    CommitMatchLedger(MatchLedgerSummary),
    RecordPenaltyLedger(PenaltyLedgerEntry),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicatedState {
    sessions: BTreeMap<Uuid, PlayerSessionEntry>,
    sessions_by_token: BTreeMap<String, Uuid>,
    sessions_by_account: BTreeMap<Uuid, BTreeSet<Uuid>>,
    friends: BTreeMap<Uuid, PlayerFriendsSnapshot>,
    parties: BTreeMap<Uuid, PartyMembershipSnapshot>,
    player_parties: BTreeMap<Uuid, Uuid>,
    guilds: BTreeMap<Uuid, GuildSnapshot>,
    player_guilds: BTreeMap<Uuid, Uuid>,
    match_ledgers: BTreeMap<Uuid, MatchLedgerSummary>,
    player_ledgers: BTreeMap<Uuid, PlayerLedgerSummary>,
    penalty_events: BTreeMap<Uuid, PenaltyLedgerEntry>,
}

fn valid_text(value: &str, max_len: usize, allow_empty: bool) -> bool {
    (allow_empty || !value.trim().is_empty())
        && value.len() <= max_len
        && !value.chars().any(char::is_control)
}

fn effective_ts(explicit_ms: i64, epoch_secs: Option<i64>) -> i64 {
    if explicit_ms > 0 {
        explicit_ms
    } else {
        epoch_secs.unwrap_or(0).saturating_mul(1000)
    }
}

impl ReplicatedState {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
            && self.sessions_by_token.is_empty()
            && self.sessions_by_account.is_empty()
            && self.friends.is_empty()
            && self.parties.is_empty()
            && self.player_parties.is_empty()
            && self.guilds.is_empty()
            && self.player_guilds.is_empty()
            && self.match_ledgers.is_empty()
            && self.player_ledgers.is_empty()
            && self.penalty_events.is_empty()
    }

    pub fn sessions(&self) -> &BTreeMap<Uuid, PlayerSessionEntry> {
        &self.sessions
    }

    pub fn player_session(&self, player_id: Uuid) -> Option<&PlayerSessionEntry> {
        self.sessions.get(&player_id)
    }

    pub fn session_by_token(&self, token: &str) -> Option<&PlayerSessionEntry> {
        let player_id = self.sessions_by_token.get(token)?;
        self.sessions
            .get(player_id)
            .filter(|entry| entry.is_online() && entry.session_token == token)
    }

    pub fn sessions_for_account(&self, account_id: Uuid) -> Vec<&PlayerSessionEntry> {
        self.sessions_by_account
            .get(&account_id)
            .into_iter()
            .flatten()
            .filter_map(|id| self.sessions.get(id))
            .collect()
    }

    pub fn session_owner(&self, player_id: Uuid) -> Option<Uuid> {
        self.sessions
            .get(&player_id)
            .filter(|entry| entry.is_online())
            .map(|entry| entry.owner_node)
    }

    pub fn friends_snapshot(&self, player_id: Uuid) -> Option<&PlayerFriendsSnapshot> {
        self.friends.get(&player_id)
    }

    pub fn party_snapshot(&self, party_id: Uuid) -> Option<&PartyMembershipSnapshot> {
        self.parties.get(&party_id)
    }

    pub fn player_party(&self, player_id: Uuid) -> Option<&PartyMembershipSnapshot> {
        let party_id = self.player_parties.get(&player_id)?;
        self.parties.get(party_id).filter(|party| !party.disbanded)
    }

    pub fn guild_snapshot(&self, guild_id: Uuid) -> Option<&GuildSnapshot> {
        self.guilds.get(&guild_id)
    }

    pub fn player_guild(&self, player_id: Uuid) -> Option<&GuildSnapshot> {
        let guild_id = self.player_guilds.get(&player_id)?;
        self.guilds.get(guild_id).filter(|guild| !guild.disbanded)
    }

    pub fn match_ledger(&self, match_id: Uuid) -> Option<&MatchLedgerSummary> {
        self.match_ledgers.get(&match_id)
    }

    pub fn match_ledgers(&self) -> &BTreeMap<Uuid, MatchLedgerSummary> {
        &self.match_ledgers
    }

    pub fn player_ledger(&self, player_id: Uuid) -> Option<&PlayerLedgerSummary> {
        self.player_ledgers.get(&player_id)
    }

    pub fn penalty_event(&self, event_id: Uuid) -> Option<&PenaltyLedgerEntry> {
        self.penalty_events.get(&event_id)
    }

    pub fn apply(
        &mut self,
        caller: Uuid,
        command: StateCommand,
        epoch: Option<i64>,
    ) -> Result<(), ApplyError> {
        match command {
            StateCommand::UpsertSession(mut entry) => {
                if entry.player_id.is_nil()
                    || entry.account_id.is_nil()
                    || entry.owner_node.is_nil()
                    || entry.version == 0
                    || !valid_text(&entry.session_token, MAX_STR_TOKEN, false)
                    || !valid_text(&entry.handle, MAX_STR_SHORT, false)
                    || entry
                        .status_message
                        .as_deref()
                        .is_some_and(|msg| !valid_text(msg, MAX_STR_MOTTO, true))
                {
                    return Err(ApplyError::Invalid);
                }
                entry.updated_at_ms = effective_ts(entry.updated_at_ms, epoch);
                if entry.owner_node != caller {
                    return Err(ApplyError::Forbidden);
                }
                if let Some(existing) = self.sessions.get(&entry.player_id) {
                    if existing == &entry {
                        return Ok(());
                    }
                    if entry.version <= existing.version {
                        return Err(ApplyError::Conflict);
                    }
                }
                if entry.is_online()
                    && self
                        .sessions_by_token
                        .get(&entry.session_token)
                        .is_some_and(|owner| *owner != entry.player_id)
                {
                    return Err(ApplyError::Conflict);
                }
                if let Some(previous) = self.sessions.insert(entry.player_id, entry.clone()) {
                    if previous.account_id != entry.account_id
                        && let Some(set) = self.sessions_by_account.get_mut(&previous.account_id)
                    {
                        set.remove(&entry.player_id);
                        if set.is_empty() {
                            self.sessions_by_account.remove(&previous.account_id);
                        }
                    }
                    if previous.session_token != entry.session_token || !entry.is_online() {
                        self.sessions_by_token.remove(&previous.session_token);
                    }
                }
                self.sessions_by_account
                    .entry(entry.account_id)
                    .or_default()
                    .insert(entry.player_id);
                if entry.is_online() {
                    self.sessions_by_token
                        .insert(entry.session_token, entry.player_id);
                } else {
                    self.sessions_by_token.remove(&entry.session_token);
                }
                Ok(())
            }
            StateCommand::UpdatePresence {
                player_id,
                version,
                status,
                invisible,
                status_message,
                active_room,
                updated_at_ms,
            } => {
                if player_id.is_nil()
                    || version == 0
                    || status_message
                        .as_deref()
                        .is_some_and(|msg| !valid_text(msg, MAX_STR_MOTTO, true))
                {
                    return Err(ApplyError::Invalid);
                }
                let updated_at_ms = effective_ts(updated_at_ms, epoch);
                let Some(entry) = self.sessions.get_mut(&player_id) else {
                    return Err(ApplyError::Missing);
                };
                if entry.owner_node != caller {
                    return Err(ApplyError::Forbidden);
                }
                if entry.version == version
                    && entry.status == status
                    && entry.invisible == invisible
                    && entry.status_message == status_message
                    && entry.active_room == active_room
                    && entry.updated_at_ms == updated_at_ms
                {
                    return Ok(());
                }
                if version <= entry.version {
                    return Err(ApplyError::Conflict);
                }
                entry.version = version;
                entry.status = status;
                entry.invisible = invisible;
                entry.status_message = status_message;
                entry.active_room = active_room;
                entry.updated_at_ms = updated_at_ms;
                if entry.is_online() {
                    self.sessions_by_token
                        .insert(entry.session_token.clone(), player_id);
                } else {
                    self.sessions_by_token.remove(&entry.session_token);
                }
                Ok(())
            }
            StateCommand::EndSession {
                player_id,
                session_token,
                version,
                updated_at_ms,
            } => {
                if player_id.is_nil()
                    || version == 0
                    || !valid_text(&session_token, MAX_STR_TOKEN, false)
                {
                    return Err(ApplyError::Invalid);
                }
                let updated_at_ms = effective_ts(updated_at_ms, epoch);
                let Some(entry) = self.sessions.get_mut(&player_id) else {
                    return Err(ApplyError::Missing);
                };
                if entry.owner_node != caller {
                    return Err(ApplyError::Forbidden);
                }
                if entry.version == version
                    && entry.status == PresenceStatus::Offline
                    && entry.session_token == session_token
                    && entry.updated_at_ms == updated_at_ms
                {
                    return Ok(());
                }
                if version <= entry.version || entry.session_token != session_token {
                    return Err(ApplyError::Conflict);
                }
                entry.version = version;
                entry.status = PresenceStatus::Offline;
                entry.active_room = None;
                entry.updated_at_ms = updated_at_ms;
                self.sessions_by_token.remove(&session_token);
                Ok(())
            }
            StateCommand::UpsertFriendsSnapshot(mut snap) => {
                if snap.player_id.is_nil()
                    || snap.version == 0
                    || snap.friends.len() > MAX_FRIENDS
                    || snap.pending_requests.len() > MAX_REQUESTS
                    || snap.friends.contains_key(&snap.player_id)
                    || snap.pending_requests.contains_key(&snap.player_id)
                    || snap.friends.iter().any(|(k, v)| {
                        *k != v.friend_id
                            || k.is_nil()
                            || !valid_text(&v.handle, MAX_STR_SHORT, false)
                    })
                    || snap.pending_requests.iter().any(|(k, v)| {
                        *k != v.other_id || k.is_nil() || snap.friends.contains_key(k)
                    })
                {
                    return Err(ApplyError::Invalid);
                }
                snap.updated_at_ms = effective_ts(snap.updated_at_ms, epoch);
                if let Some(existing) = self.friends.get(&snap.player_id) {
                    if existing == &snap {
                        return Ok(());
                    }
                    if snap.version <= existing.version {
                        return Err(ApplyError::Conflict);
                    }
                }
                self.friends.insert(snap.player_id, snap);
                Ok(())
            }
            StateCommand::ApplyFriendDelta {
                player_id,
                version,
                delta,
                updated_at_ms,
            } => {
                if player_id.is_nil() || version == 0 {
                    return Err(ApplyError::Invalid);
                }
                let updated_at_ms = effective_ts(updated_at_ms, epoch);
                let snap = self
                    .friends
                    .entry(player_id)
                    .or_insert_with(|| PlayerFriendsSnapshot {
                        player_id,
                        ..Default::default()
                    });
                if version <= snap.version {
                    return Err(ApplyError::Conflict);
                }
                match delta {
                    FriendDelta::AddOrUpdate {
                        friend_id,
                        handle,
                        favorite,
                    } => {
                        if friend_id.is_nil()
                            || friend_id == player_id
                            || !valid_text(&handle, MAX_STR_SHORT, false)
                        {
                            return Err(ApplyError::Invalid);
                        }
                        if !snap.friends.contains_key(&friend_id)
                            && snap.friends.len() >= MAX_FRIENDS
                        {
                            return Err(ApplyError::Conflict);
                        }
                        snap.pending_requests.remove(&friend_id);
                        let since_ms = snap
                            .friends
                            .get(&friend_id)
                            .map_or(updated_at_ms, |f| f.since_ms);
                        snap.friends.insert(
                            friend_id,
                            FriendEntry {
                                friend_id,
                                handle,
                                favorite,
                                since_ms,
                            },
                        );
                    }
                    FriendDelta::Remove { friend_id } => {
                        if snap.friends.remove(&friend_id).is_none() {
                            return Err(ApplyError::Missing);
                        }
                    }
                    FriendDelta::SetFavorite {
                        friend_id,
                        favorite,
                    } => {
                        let Some(friend) = snap.friends.get_mut(&friend_id) else {
                            return Err(ApplyError::Missing);
                        };
                        friend.favorite = favorite;
                    }
                    FriendDelta::AddRequest { other_id, incoming } => {
                        if other_id.is_nil() || other_id == player_id {
                            return Err(ApplyError::Invalid);
                        }
                        if snap.friends.contains_key(&other_id)
                            || (!snap.pending_requests.contains_key(&other_id)
                                && snap.pending_requests.len() >= MAX_REQUESTS)
                        {
                            return Err(ApplyError::Conflict);
                        }
                        snap.pending_requests.insert(
                            other_id,
                            FriendRequestEntry {
                                other_id,
                                incoming,
                                created_ms: updated_at_ms,
                            },
                        );
                    }
                    FriendDelta::RemoveRequest { other_id } => {
                        if snap.pending_requests.remove(&other_id).is_none() {
                            return Err(ApplyError::Missing);
                        }
                    }
                }
                snap.version = version;
                snap.updated_at_ms = updated_at_ms;
                Ok(())
            }
            StateCommand::UpsertPartySnapshot(mut party) => {
                if party.party_id.is_nil()
                    || party.version == 0
                    || !valid_text(&party.mode, MAX_STR_SHORT, false)
                    || party.members.len() > MAX_PARTY_MEMBERS
                    || party
                        .members
                        .iter()
                        .any(|(k, v)| *k != v.player_id || k.is_nil())
                    || (!party.disbanded
                        && (party.members.is_empty()
                            || !party.members.contains_key(&party.leader_id)))
                {
                    return Err(ApplyError::Invalid);
                }
                party.updated_at_ms = effective_ts(party.updated_at_ms, epoch);
                if let Some(existing) = self.parties.get(&party.party_id) {
                    if existing == &party {
                        return Ok(());
                    }
                    if party.version <= existing.version {
                        return Err(ApplyError::Conflict);
                    }
                }
                if !party.disbanded
                    && party.members.keys().any(|pid| {
                        self.player_parties
                            .get(pid)
                            .is_some_and(|current| *current != party.party_id)
                    })
                {
                    return Err(ApplyError::Conflict);
                }
                if let Some(previous) = self.parties.insert(party.party_id, party.clone()) {
                    for pid in previous.members.keys() {
                        if self.player_parties.get(pid) == Some(&party.party_id) {
                            self.player_parties.remove(pid);
                        }
                    }
                }
                if !party.disbanded {
                    for pid in party.members.keys() {
                        self.player_parties.insert(*pid, party.party_id);
                    }
                }
                Ok(())
            }
            StateCommand::ApplyPartyDelta {
                party_id,
                version,
                delta,
                updated_at_ms,
            } => {
                if party_id.is_nil() || version == 0 {
                    return Err(ApplyError::Invalid);
                }
                let updated_at_ms = effective_ts(updated_at_ms, epoch);
                let Some(existing) = self.parties.get(&party_id) else {
                    return Err(ApplyError::Missing);
                };
                if version <= existing.version || existing.disbanded {
                    return Err(ApplyError::Conflict);
                }
                let mut next = existing.clone();
                match delta {
                    PartyDelta::Join { player_id, side } => {
                        if player_id.is_nil() {
                            return Err(ApplyError::Invalid);
                        }
                        if self
                            .player_parties
                            .get(&player_id)
                            .is_some_and(|current| *current != party_id)
                            || (!next.members.contains_key(&player_id)
                                && next.members.len() >= MAX_PARTY_MEMBERS)
                        {
                            return Err(ApplyError::Conflict);
                        }
                        next.invites.remove(&player_id);
                        let role = if next.leader_id == player_id {
                            PartyRole::Leader
                        } else {
                            PartyRole::Member
                        };
                        next.members.insert(
                            player_id,
                            PartyMemberEntry {
                                player_id,
                                role,
                                side,
                                ready: false,
                            },
                        );
                    }
                    PartyDelta::Leave { player_id } => {
                        if next.members.remove(&player_id).is_none() {
                            return Err(ApplyError::Missing);
                        }
                        if next.members.is_empty() {
                            next.disbanded = true;
                        } else if next.leader_id == player_id {
                            let promoted = *next.members.keys().next().expect("non-empty party");
                            next.leader_id = promoted;
                            if let Some(member) = next.members.get_mut(&promoted) {
                                member.role = PartyRole::Leader;
                            }
                        }
                    }
                    PartyDelta::SetLeader { leader_id } => {
                        if !next.members.contains_key(&leader_id) {
                            return Err(ApplyError::Missing);
                        }
                        for (pid, member) in &mut next.members {
                            member.role = if *pid == leader_id {
                                PartyRole::Leader
                            } else {
                                PartyRole::Member
                            };
                        }
                        next.leader_id = leader_id;
                    }
                    PartyDelta::SetReady { player_id, ready } => {
                        let Some(member) = next.members.get_mut(&player_id) else {
                            return Err(ApplyError::Missing);
                        };
                        member.ready = ready;
                    }
                    PartyDelta::SetMode { mode } => {
                        if !valid_text(&mode, MAX_STR_SHORT, false) {
                            return Err(ApplyError::Invalid);
                        }
                        next.mode = mode;
                    }
                    PartyDelta::Invite { player_id } => {
                        if player_id.is_nil() {
                            return Err(ApplyError::Invalid);
                        }
                        next.invites.insert(player_id);
                    }
                    PartyDelta::RevokeInvite { player_id } => {
                        next.invites.remove(&player_id);
                    }
                    PartyDelta::Disband => {
                        next.disbanded = true;
                    }
                }
                next.version = version;
                next.updated_at_ms = updated_at_ms;
                for pid in existing.members.keys() {
                    if self.player_parties.get(pid) == Some(&party_id) {
                        self.player_parties.remove(pid);
                    }
                }
                if !next.disbanded {
                    for pid in next.members.keys() {
                        self.player_parties.insert(*pid, party_id);
                    }
                }
                self.parties.insert(party_id, next);
                Ok(())
            }
            StateCommand::UpsertGuildSnapshot(mut guild) => {
                if guild.guild_id.is_nil()
                    || guild.version == 0
                    || !valid_text(&guild.name, MAX_STR_SHORT, false)
                    || !valid_text(&guild.tag, 16, true)
                    || !valid_text(&guild.motto, MAX_STR_MOTTO, true)
                    || guild.members.len() > MAX_GUILD_MEMBERS
                    || guild.members.iter().any(|(k, v)| {
                        *k != v.player_id
                            || k.is_nil()
                            || !valid_text(&v.handle, MAX_STR_SHORT, false)
                    })
                    || (!guild.disbanded && guild.members.is_empty())
                {
                    return Err(ApplyError::Invalid);
                }
                guild.updated_at_ms = effective_ts(guild.updated_at_ms, epoch);
                if let Some(existing) = self.guilds.get(&guild.guild_id) {
                    if existing == &guild {
                        return Ok(());
                    }
                    if guild.version <= existing.version {
                        return Err(ApplyError::Conflict);
                    }
                }
                if !guild.disbanded
                    && guild.members.keys().any(|pid| {
                        self.player_guilds
                            .get(pid)
                            .is_some_and(|current| *current != guild.guild_id)
                    })
                {
                    return Err(ApplyError::Conflict);
                }
                if let Some(previous) = self.guilds.insert(guild.guild_id, guild.clone()) {
                    for pid in previous.members.keys() {
                        if self.player_guilds.get(pid) == Some(&guild.guild_id) {
                            self.player_guilds.remove(pid);
                        }
                    }
                }
                if !guild.disbanded {
                    for pid in guild.members.keys() {
                        self.player_guilds.insert(*pid, guild.guild_id);
                    }
                }
                Ok(())
            }
            StateCommand::ApplyGuildDelta {
                guild_id,
                version,
                delta,
                updated_at_ms,
            } => {
                if guild_id.is_nil() || version == 0 {
                    return Err(ApplyError::Invalid);
                }
                let updated_at_ms = effective_ts(updated_at_ms, epoch);
                let Some(existing) = self.guilds.get(&guild_id) else {
                    return Err(ApplyError::Missing);
                };
                if let GuildDelta::RecordProgression { delta_id, .. } = &delta
                    && existing.applied_deltas.contains(delta_id)
                {
                    return if version == existing.version {
                        Ok(())
                    } else {
                        Err(ApplyError::Conflict)
                    };
                }
                if version <= existing.version || existing.disbanded {
                    return Err(ApplyError::Conflict);
                }
                let mut next = existing.clone();
                match delta {
                    GuildDelta::SetMember {
                        player_id,
                        handle,
                        role,
                    } => {
                        if player_id.is_nil() || !valid_text(&handle, MAX_STR_SHORT, false) {
                            return Err(ApplyError::Invalid);
                        }
                        if self
                            .player_guilds
                            .get(&player_id)
                            .is_some_and(|current| *current != guild_id)
                            || (!next.members.contains_key(&player_id)
                                && next.members.len() >= MAX_GUILD_MEMBERS)
                        {
                            return Err(ApplyError::Conflict);
                        }
                        let fame_contributed = next
                            .members
                            .get(&player_id)
                            .map_or(0, |m| m.fame_contributed);
                        next.members.insert(
                            player_id,
                            GuildMemberEntry {
                                player_id,
                                handle,
                                role,
                                fame_contributed,
                            },
                        );
                    }
                    GuildDelta::RemoveMember { player_id } => {
                        if next.members.remove(&player_id).is_none() {
                            return Err(ApplyError::Missing);
                        }
                        if next.members.is_empty() {
                            next.disbanded = true;
                        }
                    }
                    GuildDelta::RecordProgression {
                        delta_id,
                        contributor_id,
                        fame_delta,
                        xp_delta,
                        level,
                        season_chest_level,
                        tier,
                    } => {
                        if delta_id.is_nil() {
                            return Err(ApplyError::Invalid);
                        }
                        next.applied_deltas.insert(delta_id);
                        next.fame = next.fame.saturating_add(fame_delta);
                        next.xp = next.xp.saturating_add(xp_delta);
                        if let Some(level) = level {
                            next.level = next.level.max(level);
                        }
                        if let Some(chest) = season_chest_level {
                            next.season_chest_level = next.season_chest_level.max(chest);
                        }
                        if let Some(tier) = tier {
                            next.tier = tier;
                        }
                        if let Some(actor) = contributor_id
                            && let Some(member) = next.members.get_mut(&actor)
                        {
                            member.fame_contributed =
                                member.fame_contributed.saturating_add(fame_delta);
                        }
                    }
                    GuildDelta::UpdateInfo { name, tag, motto } => {
                        if let Some(name) = name {
                            if !valid_text(&name, MAX_STR_SHORT, false) {
                                return Err(ApplyError::Invalid);
                            }
                            next.name = name;
                        }
                        if let Some(tag) = tag {
                            if !valid_text(&tag, 16, true) {
                                return Err(ApplyError::Invalid);
                            }
                            next.tag = tag;
                        }
                        if let Some(motto) = motto {
                            if !valid_text(&motto, MAX_STR_MOTTO, true) {
                                return Err(ApplyError::Invalid);
                            }
                            next.motto = motto;
                        }
                    }
                    GuildDelta::Disband => {
                        next.disbanded = true;
                    }
                }
                next.version = version;
                next.updated_at_ms = updated_at_ms;
                for pid in existing.members.keys() {
                    if self.player_guilds.get(pid) == Some(&guild_id) {
                        self.player_guilds.remove(pid);
                    }
                }
                if !next.disbanded {
                    for pid in next.members.keys() {
                        self.player_guilds.insert(*pid, guild_id);
                    }
                }
                self.guilds.insert(guild_id, next);
                Ok(())
            }
            StateCommand::CommitMatchLedger(mut summary) => {
                if summary.match_id.is_nil()
                    || summary.host_node.is_nil()
                    || !valid_text(&summary.queue, MAX_STR_SHORT, false)
                    || !valid_text(&summary.result_digest, 128, false)
                    || summary.participants.is_empty()
                    || summary.participants.len() > MAX_MATCH_PARTICIPANTS
                    || summary.participants.iter().any(|(k, p)| {
                        *k != p.player_id
                            || k.is_nil()
                            || p.mmr_before < 0
                            || p.mmr_after < 0
                            || p.mmr_before.checked_add(p.mmr_delta) != Some(p.mmr_after)
                    })
                {
                    return Err(ApplyError::Invalid);
                }
                summary.settled_at_ms = effective_ts(summary.settled_at_ms, epoch);
                if let Some(existing) = self.match_ledgers.get(&summary.match_id) {
                    return if existing == &summary {
                        Ok(())
                    } else {
                        Err(ApplyError::Conflict)
                    };
                }
                for participant in summary.participants.values() {
                    let ledger = self
                        .player_ledgers
                        .entry(participant.player_id)
                        .or_insert_with(|| PlayerLedgerSummary::new(participant.player_id));
                    ledger.matches_completed = ledger.matches_completed.saturating_add(1);
                    if participant.won {
                        ledger.wins = ledger.wins.saturating_add(1);
                    }
                    ledger
                        .mmr_by_queue
                        .insert(summary.queue.clone(), participant.mmr_after);
                    ledger
                        .vst_milli_by_queue
                        .insert(summary.queue.clone(), participant.vst_after_milli);
                    ledger.karma_score = ledger
                        .karma_score
                        .saturating_add(participant.karma_delta)
                        .clamp(0, 100);
                    apply_penalty_to_ledger(
                        ledger,
                        participant.penalty,
                        participant.penalty_delta,
                        if participant.penalty == LedgerPenaltyKind::LowPriorityQueue
                            || (participant.penalty == LedgerPenaltyKind::None
                                && participant.penalty_delta < 0)
                        {
                            participant.penalty_delta
                        } else {
                            0
                        },
                    );
                    ledger.last_match_id = Some(summary.match_id);
                    ledger.updated_at_ms = summary.settled_at_ms;
                }
                self.match_ledgers.insert(summary.match_id, summary);
                Ok(())
            }
            StateCommand::RecordPenaltyLedger(mut event) => {
                if event.event_id.is_nil() || event.player_id.is_nil() {
                    return Err(ApplyError::Invalid);
                }
                event.occurred_at_ms = effective_ts(event.occurred_at_ms, epoch);
                if let Some(existing) = self.penalty_events.get(&event.event_id) {
                    return if existing == &event {
                        Ok(())
                    } else {
                        Err(ApplyError::Conflict)
                    };
                }
                let ledger = self
                    .player_ledgers
                    .entry(event.player_id)
                    .or_insert_with(|| PlayerLedgerSummary::new(event.player_id));
                ledger.karma_score = ledger
                    .karma_score
                    .saturating_add(event.karma_delta)
                    .clamp(0, 100);
                apply_penalty_to_ledger(
                    ledger,
                    event.penalty,
                    event.penalty_delta,
                    event.lpq_matches_delta,
                );
                ledger.updated_at_ms = event.occurred_at_ms;
                self.penalty_events.insert(event.event_id, event);
                Ok(())
            }
        }
    }
}

fn apply_penalty_to_ledger(
    ledger: &mut PlayerLedgerSummary,
    penalty: LedgerPenaltyKind,
    penalty_delta: i32,
    lpq_matches_delta: i32,
) {
    let delta_u32 = u32::try_from(penalty_delta.max(0)).unwrap_or(0);
    match penalty {
        LedgerPenaltyKind::None => {}
        LedgerPenaltyKind::MatchRejection => {
            ledger.rejection_count = ledger.rejection_count.saturating_add(delta_u32);
            ledger.last_penalty = penalty;
        }
        LedgerPenaltyKind::Dodge => {
            ledger.dodge_count = ledger.dodge_count.saturating_add(delta_u32);
            ledger.last_penalty = penalty;
        }
        LedgerPenaltyKind::Afk => {
            ledger.afk_count = ledger.afk_count.saturating_add(delta_u32);
            ledger.last_penalty = penalty;
        }
        LedgerPenaltyKind::LowPriorityQueue => {
            ledger.last_penalty = penalty;
        }
    }
    if lpq_matches_delta > 0 {
        ledger.lpq_matches_remaining = ledger
            .lpq_matches_remaining
            .saturating_add(lpq_matches_delta as u32);
    } else if lpq_matches_delta < 0 {
        ledger.lpq_matches_remaining = ledger
            .lpq_matches_remaining
            .saturating_sub(lpq_matches_delta.unsigned_abs());
    }
}
