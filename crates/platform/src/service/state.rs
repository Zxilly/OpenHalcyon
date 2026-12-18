use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use diesel::{dsl::exists, prelude::*, sql_types::Text, sqlite::SqliteConnection};
use halcyon_data::{BotDifficulty, KnownQueue};
use halcyon_storage::{AccountStore, DatabaseAddress};
use halcyon_types::{MatchHost, Reservation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use uuid::Uuid;

use super::{PlatformConfig, PlatformError, Result};
use crate::{
    AbortReason, EventBody,
    events::{
        accounts,
        orm_schema::{events, matches, players, tickets},
        talent_levels,
    },
    match_lifecycle::{queue, spectator},
};

diesel::define_sql_function!(#[sql_name = "unixepoch"] fn unixepoch_after(base: Text, modifier: Text) -> diesel::sql_types::BigInt);

/// Application-level observer invoked atomically inside platform queue and match transactions.
pub trait MatchEventObserver: Send + Sync {
    fn on_queued(&self, db: &mut SqliteConnection, players: &[String], mode: &str) -> Result<()>;

    fn on_match_offered(&self, db: &mut SqliteConnection, players: &[String]) -> Result<()>;

    fn on_match_finished(
        &self,
        db: &mut SqliteConnection,
        match_id: Uuid,
        mode: Option<&str>,
        players: &[String],
        result: Option<&Value>,
    ) -> Result<()>;
}

#[derive(Clone)]
pub struct AppState {
    pub(crate) accounts: Arc<Mutex<AccountStore>>,
    pub(crate) host: Arc<dyn MatchHost>,
    pub(crate) changes: watch::Sender<()>,
    pub(crate) config: Arc<PlatformConfig>,
    pub(crate) talent_levels: Arc<Mutex<Option<talent_levels::Resolver>>>,
    pub(crate) event_observer: Arc<Mutex<Option<Arc<dyn MatchEventObserver>>>>,
    pub(crate) replay_dir: Arc<Mutex<Option<PathBuf>>>,
}

impl AppState {
    pub fn seats_per_match(&self) -> usize {
        self.config.seats_per_match
    }

    pub fn seats_for_mode(&self, mode: &str) -> usize {
        match KnownQueue::parse(mode) {
            Some(queue) => queue.human_seats(self.seats_per_match()),
            None => self.seats_per_match(),
        }
    }

    pub fn open(config: PlatformConfig, host: Arc<dyn MatchHost>) -> Result<Self> {
        if !(1..=64).contains(&config.seats_per_match) {
            return Err(PlatformError::Invalid(
                "seats_per_match must be between 1 and 64",
            ));
        }
        let address = DatabaseAddress::new(&config.database_path);
        let accounts = AccountStore::open(&address).map_err(PlatformError::Database)?;
        let (changes, _) = watch::channel(());
        let state = Self {
            accounts: Arc::new(Mutex::new(accounts)),
            host,
            changes,
            config: Arc::new(config),
            talent_levels: Default::default(),
            event_observer: Default::default(),
            replay_dir: Default::default(),
        };
        state.resume_reservations()?;
        Ok(state)
    }

    /// Configures the directory used by `/replays*` endpoints to index and serve `.vgr` replays.
    pub fn set_replay_directory(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if path.exists() && !path.is_dir() {
            return Err(PlatformError::Invalid("replay path must be a directory"));
        }
        std::fs::create_dir_all(path).map_err(|_| PlatformError::Invalid("invalid replay path"))?;
        let canonical = path
            .canonicalize()
            .map_err(|_| PlatformError::Invalid("invalid replay path"))?;
        if !canonical.is_dir() {
            return Err(PlatformError::Invalid("replay path must be a directory"));
        }
        *self
            .replay_dir
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)? = Some(canonical);
        Ok(())
    }

    /// Builder convenience for configuring the replay directory on an opened [`AppState`].
    pub fn with_replay_directory(self, path: impl AsRef<Path>) -> Result<Self> {
        self.set_replay_directory(path)?;
        Ok(self)
    }

    /// Returns the configured canonical replay directory, if set.
    #[must_use]
    pub fn replay_directory(&self) -> Option<PathBuf> {
        self.replay_dir.lock().ok().and_then(|guard| guard.clone())
    }

    /// Install an application observer notified inside queue, offer, and settlement transactions.
    pub fn set_event_observer(&self, observer: Arc<dyn MatchEventObserver>) -> Result<()> {
        self.event_observer
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)?
            .replace(observer);
        Ok(())
    }

    pub(crate) fn observer(&self) -> Result<Option<Arc<dyn MatchEventObserver>>> {
        Ok(self
            .event_observer
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)?
            .clone())
    }

    pub(crate) fn transaction<T>(
        &self,
        work: impl FnOnce(&mut SqliteConnection) -> Result<T>,
    ) -> Result<T> {
        let (value, changed) = self
            .accounts
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)?
            .write_observing_changes(work)?;
        if changed {
            self.changes.send_replace(());
        }
        Ok(value)
    }

    pub(crate) fn read<T>(
        &self,
        work: impl FnOnce(&mut SqliteConnection) -> Result<T>,
    ) -> Result<T> {
        self.accounts
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)?
            .read(work)
    }

    pub(crate) fn read_as<T>(
        &self,
        key: &[u8],
        work: impl FnOnce(&mut SqliteConnection, &str) -> Result<T>,
    ) -> Result<T> {
        self.accounts
            .lock()
            .map_err(|_| PlatformError::WorkerUnavailable)?
            .read_as(key, work)
    }

    pub(crate) fn read_and_touch_as<T>(
        &self,
        key: &[u8],
        work: impl FnOnce(&mut SqliteConnection, &str) -> Result<T>,
    ) -> Result<T> {
        let (value, stale, id) = self.read_as(key, |db, id| {
            let stale = diesel::select(exists(
                players::table
                    .find(id)
                    .filter(players::last_seen.lt(unixepoch_after("now", "-15 seconds"))),
            ))
            .get_result::<bool>(db)?;
            Ok((work(db, id)?, stale, id.to_owned()))
        })?;
        if stale {
            self.accounts
                .lock()
                .map_err(|_| PlatformError::WorkerUnavailable)?
                .write(|db| halcyon_storage::touch_presence(db, &id))
                .map_err(accounts::storage_error)?;
        }
        Ok(value)
    }

    pub(crate) async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&AppState) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || work(&state))
            .await
            .map_err(|_| PlatformError::WorkerUnavailable)?
    }

    fn resume_reservations(&self) -> Result<()> {
        let reservations = self.transaction(|db| {
            let rows = matches::table
                .filter(matches::phase.eq("reserving"))
                .select((
                    matches::id,
                    matches::mode,
                    matches::difficulty,
                    matches::talent_levels,
                ))
                .load::<(String, String, Option<String>, Option<String>)>(db)?;
            rows.into_iter()
                .map(|(match_id, mode, difficulty, stored)| {
                    let difficulty = difficulty
                        .as_deref()
                        .map(|raw| {
                            BotDifficulty::from_wire(raw).ok_or(PlatformError::WorkerUnavailable)
                        })
                        .transpose()?;
                    let (players, teams, _) = queue::match_players(db, &match_id, &mode)?;
                    Ok(Reservation {
                        talent_levels: talent_levels::decode(stored.as_deref())?,
                        match_id: parse_id(&match_id)?,
                        players,
                        teams,
                        mode,
                        difficulty,
                    })
                })
                .collect::<Result<Vec<_>>>()
        })?;
        for reservation in reservations {
            match self.reserve_match(reservation) {
                Ok(()) | Err(PlatformError::HostUnavailable) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) fn reserve_match(&self, reservation: Reservation) -> Result<()> {
        let match_id = reservation.match_id.to_string();
        // Read the persisted profiles in one query, including on recovery. Never
        // use a name supplied in the join request as another seat's identity.
        let handles = self.read(|db| {
            players::table
                .filter(players::id.eq_any(reservation.players.iter().map(Uuid::to_string)))
                .select((players::id, players::name))
                .load::<(String, String)>(db)?
                .into_iter()
                .map(|(id, name)| Ok((parse_id(&id)?, name)))
                .collect::<Result<BTreeMap<_, _>>>()
        })?;
        let host = match self.host.reserve_with_handles(reservation, handles) {
            Ok(hosted) if !hosted.address.trim().is_empty() => hosted,
            result => {
                if let Err(error) = result {
                    tracing::warn!(%match_id, %error, "match host rejected reservation");
                }
                self.transaction(|db| abort(db, &match_id, AbortReason::HostUnavailable))?;
                return Err(PlatformError::HostUnavailable);
            }
        };
        self.transaction(|db| {
            diesel::update(matches::table.find(&match_id))
                .set((
                    matches::phase.eq("playing"),
                    matches::address.eq(&host.address),
                ))
                .execute(db)?;
            announce(
                db,
                &match_id,
                EventBody::MatchPlaying {
                    match_id: parse_id(&match_id)?,
                    address: &host.address,
                },
            )
        })
    }

    /// Expire unanswered offers. A deployment may call this periodically.
    pub async fn expire_offers(&self) -> Result<()> {
        self.run(|state| {
            state.transaction(|db| {
                use crate::match_lifecycle::native_offer::{
                    CE_OFFER_SECONDS, offer_deadline, offer_time,
                };
                let now = offer_time(db)?;
                let candidates = matches::table
                    .filter(matches::phase.eq("offered"))
                    .filter(matches::offered_at.le(now - CE_OFFER_SECONDS))
                    .select((matches::id, matches::mode, matches::offered_at))
                    .load::<(String, String, i64)>(db)?;
                for (id, mode, start) in candidates {
                    if offer_deadline(&mode, start) <= now {
                        abort(db, &id, AbortReason::OfferExpired)?;
                    }
                }
                Ok(())
            })
        })
        .await
    }
}

pub(crate) fn parse_id(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| PlatformError::WorkerUnavailable)
}

pub(crate) fn display_name(name: String) -> Result<String> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 32 || name.chars().any(char::is_control) {
        return Err(PlatformError::Invalid("invalid display name"));
    }
    Ok(name)
}

pub(crate) fn credential() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub(crate) fn session_owner(db: &mut SqliteConnection, key: &[u8]) -> Result<String> {
    halcyon_storage::session_owner(db, key).map_err(accounts::storage_error)
}

pub(crate) fn player(db: &mut SqliteConnection, key: &[u8]) -> Result<String> {
    let id = session_owner(db, key)?;
    halcyon_storage::touch_presence(db, &id).map_err(accounts::storage_error)?;
    Ok(id)
}

pub(crate) fn insert_event(db: &mut SqliteConnection, id: &str, body: EventBody<'_>) -> Result<()> {
    let encoded = body.encode()?;
    diesel::insert_into(events::table)
        .values((events::player.eq(id), events::body.eq(&encoded)))
        .execute(db)?;
    Ok(())
}

pub(crate) fn announce(
    db: &mut SqliteConnection,
    match_id: &str,
    body: EventBody<'_>,
) -> Result<()> {
    let encoded = body.encode()?;
    let recipients = tickets::table
        .filter(tickets::match_id.eq(match_id))
        .order(tickets::serial)
        .select(tickets::player)
        .load::<String>(db)?;
    if !recipients.is_empty() {
        let rows: Vec<_> = recipients
            .iter()
            .map(|id| (events::player.eq(id), events::body.eq(&encoded)))
            .collect();
        diesel::insert_into(events::table)
            .values(&rows)
            .execute(db)?;
    }
    Ok(())
}

pub(crate) fn abort(db: &mut SqliteConnection, match_id: &str, reason: AbortReason) -> Result<()> {
    queue::release_matches(db, match_id)?;
    spectator::close_match(db, match_id)?;
    diesel::update(matches::table.find(match_id))
        .set(matches::phase.eq("aborted"))
        .execute(db)?;
    announce(
        db,
        match_id,
        EventBody::MatchAborted {
            match_id: parse_id(match_id)?,
            reason,
        },
    )?;
    diesel::delete(tickets::table.filter(tickets::match_id.eq(match_id))).execute(db)?;
    Ok(())
}

pub(crate) const REPLAY_MANIFEST_FILE: &str = "replay_manifest.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReplayParticipantSummary {
    pub slot: u8,
    pub team: u8,
    pub hero: String,
    pub skin: u32,
    pub bot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReplayChunkMetadata {
    pub index: u64,
    #[serde(alias = "fileName")]
    pub file_name: String,
    pub complete: bool,
    pub bytes: u64,
    #[serde(alias = "firstTick")]
    pub first_tick: u64,
    #[serde(alias = "lastTick")]
    pub last_tick: u64,
    #[serde(alias = "recordCount")]
    pub record_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReplayManifest {
    #[serde(default = "default_replay_version")]
    pub version: u16,
    #[serde(alias = "matchId")]
    pub match_id: String,
    pub queue: String,
    #[serde(alias = "startedAt")]
    pub started_at: String,
    #[serde(alias = "chunkCount")]
    pub chunk_count: u64,
    #[serde(alias = "durationTicks")]
    pub duration_ticks: u64,
    #[serde(alias = "totalBytes")]
    pub total_bytes: u64,
    #[serde(default)]
    pub participants: Vec<ReplayParticipantSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chunks: Vec<ReplayChunkMetadata>,
}

const fn default_replay_version() -> u16 {
    1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayLookupError {
    BadRequest(&'static str),
    NotFound(&'static str),
    Internal,
}

pub(crate) fn parse_safe_replay_match_id(
    raw: &str,
) -> std::result::Result<Uuid, ReplayLookupError> {
    if raw.is_empty()
        || raw.contains(['.', '/', '\\', '\0', '%'])
        || raw.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(ReplayLookupError::BadRequest("invalid replay match id"));
    }
    Uuid::parse_str(raw).map_err(|_| ReplayLookupError::BadRequest("invalid replay match id"))
}

pub(crate) fn parse_safe_chunk_index(raw: &str) -> std::result::Result<u64, ReplayLookupError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ReplayLookupError::BadRequest("invalid replay chunk index"));
    }
    raw.parse::<u64>()
        .map_err(|_| ReplayLookupError::BadRequest("invalid replay chunk index"))
}

fn canonical_replay_root(state: &AppState) -> std::result::Result<PathBuf, ReplayLookupError> {
    let root = state.replay_directory().ok_or(ReplayLookupError::NotFound(
        "replay directory not configured",
    ))?;
    let canonical = root
        .canonicalize()
        .map_err(|_| ReplayLookupError::NotFound("replay directory unavailable"))?;
    if !canonical.is_dir() {
        return Err(ReplayLookupError::NotFound("replay directory unavailable"));
    }
    Ok(canonical)
}

fn resolve_replay_match_dir(
    root: &Path,
    match_id: Uuid,
) -> std::result::Result<PathBuf, ReplayLookupError> {
    let candidate = root.join(match_id.hyphenated().to_string());
    if !candidate.exists() {
        return Err(ReplayLookupError::NotFound("replay not found"));
    }
    let resolved = candidate
        .canonicalize()
        .map_err(|_| ReplayLookupError::NotFound("replay not found"))?;
    if !resolved.starts_with(root) || !resolved.is_dir() {
        return Err(ReplayLookupError::BadRequest("invalid replay match path"));
    }
    Ok(resolved)
}

fn parse_chunk_filename(name: &str) -> Option<(u64, bool)> {
    let (digits, complete) = if let Some(stem) = name.strip_suffix(".vgr") {
        (stem, true)
    } else {
        let stem = name.strip_suffix(".vgr.partial")?;
        (stem, false)
    };
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().map(|index| (index, complete))
}

fn list_chunk_files(
    dir: &Path,
) -> std::result::Result<Vec<(u64, bool, PathBuf)>, ReplayLookupError> {
    let mut by_index: BTreeMap<u64, (bool, PathBuf)> = BTreeMap::new();
    let entries = std::fs::read_dir(dir).map_err(|_| ReplayLookupError::Internal)?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((index, complete)) = parse_chunk_filename(&name) else {
            continue;
        };
        match by_index.get(&index) {
            Some((true, _)) if !complete => {}
            _ => {
                by_index.insert(index, (complete, path));
            }
        }
    }
    Ok(by_index
        .into_iter()
        .map(|(index, (complete, path))| (index, complete, path))
        .collect())
}

fn resolve_segment_dir(
    root: &Path,
    match_dir: &Path,
) -> std::result::Result<PathBuf, ReplayLookupError> {
    if !list_chunk_files(match_dir)?.is_empty() || match_dir.join("header.vgr").is_file() {
        return Ok(match_dir.to_path_buf());
    }
    let entries = std::fs::read_dir(match_dir).map_err(|_| ReplayLookupError::Internal)?;
    let mut best: Option<(usize, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if !canonical.starts_with(root) {
            continue;
        }
        let chunks = list_chunk_files(&canonical)?.len();
        let has_manifest = canonical.join(REPLAY_MANIFEST_FILE).is_file();
        let has_header = canonical.join("header.vgr").is_file();
        if chunks == 0 && !has_manifest && !has_header {
            continue;
        }
        let score = chunks * 4 + usize::from(has_manifest) * 2 + usize::from(has_header);
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, canonical));
        }
    }
    best.map(|(_, path)| path)
        .ok_or(ReplayLookupError::NotFound("replay chunks not found"))
}

fn read_manifest_if_present(
    root: &Path,
    path: &Path,
) -> std::result::Result<Option<ReplayManifest>, ReplayLookupError> {
    if !path.is_file() {
        return Ok(None);
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| ReplayLookupError::NotFound("replay manifest not found"))?;
    if !canonical.starts_with(root) {
        return Err(ReplayLookupError::BadRequest(
            "invalid replay manifest path",
        ));
    }
    let bytes = std::fs::read(&canonical).map_err(|_| ReplayLookupError::Internal)?;
    let manifest = serde_json::from_slice(&bytes).map_err(|_| ReplayLookupError::Internal)?;
    Ok(Some(manifest))
}

fn load_manifest_in_root(
    root: &Path,
    match_id: Uuid,
) -> std::result::Result<ReplayManifest, ReplayLookupError> {
    let match_dir = resolve_replay_match_dir(root, match_id)?;
    if let Some(manifest) = read_manifest_if_present(root, &match_dir.join(REPLAY_MANIFEST_FILE))? {
        return Ok(manifest);
    }
    let segment = resolve_segment_dir(root, &match_dir)?;
    if let Some(manifest) = read_manifest_if_present(root, &segment.join(REPLAY_MANIFEST_FILE))? {
        return Ok(manifest);
    }
    let chunk_files = list_chunk_files(&segment)?;
    if chunk_files.is_empty() {
        return Err(ReplayLookupError::NotFound("replay not found"));
    }
    let mut total_bytes = 0u64;
    let mut chunks = Vec::with_capacity(chunk_files.len());
    for (index, complete, path) in chunk_files {
        let len = path
            .metadata()
            .map(|m| m.len())
            .map_err(|_| ReplayLookupError::Internal)?;
        total_bytes = total_bytes.saturating_add(len);
        chunks.push(ReplayChunkMetadata {
            index,
            file_name: path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned(),
            complete,
            bytes: len,
            first_tick: 0,
            last_tick: 0,
            record_count: 0,
        });
    }
    Ok(ReplayManifest {
        version: 1,
        match_id: match_id.hyphenated().to_string(),
        queue: String::new(),
        started_at: String::new(),
        chunk_count: chunks.len() as u64,
        duration_ticks: 0,
        total_bytes,
        participants: Vec::new(),
        chunks,
    })
}

pub(crate) fn list_replay_manifests(
    state: &AppState,
) -> std::result::Result<Vec<ReplayManifest>, ReplayLookupError> {
    let Some(root) = state.replay_directory() else {
        return Ok(Vec::new());
    };
    let Ok(canonical_root) = root.canonicalize() else {
        return Ok(Vec::new());
    };
    if !canonical_root.is_dir() {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&canonical_root).map_err(|_| ReplayLookupError::Internal)?;
    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(match_id) = parse_safe_replay_match_id(&name) else {
            continue;
        };
        if let Ok(manifest) = load_manifest_in_root(&canonical_root, match_id) {
            manifests.push(manifest);
        }
    }
    manifests.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| a.match_id.cmp(&b.match_id))
    });
    Ok(manifests)
}

pub(crate) fn load_replay_manifest(
    state: &AppState,
    match_id: Uuid,
) -> std::result::Result<ReplayManifest, ReplayLookupError> {
    let root = canonical_replay_root(state)?;
    load_manifest_in_root(&root, match_id)
}

pub(crate) fn read_replay_chunk(
    state: &AppState,
    match_id: Uuid,
    index: u64,
) -> std::result::Result<Vec<u8>, ReplayLookupError> {
    let root = canonical_replay_root(state)?;
    let match_dir = resolve_replay_match_dir(&root, match_id)?;
    let segment = resolve_segment_dir(&root, &match_dir)?;
    for name in [format!("{index:08}.vgr"), format!("{index:08}.vgr.partial")] {
        let candidate = segment.join(name);
        if candidate.is_file() {
            let canonical = candidate
                .canonicalize()
                .map_err(|_| ReplayLookupError::NotFound("replay chunk not found"))?;
            if !canonical.starts_with(&root) {
                return Err(ReplayLookupError::BadRequest("invalid replay chunk path"));
            }
            return std::fs::read(&canonical).map_err(|_| ReplayLookupError::Internal);
        }
    }
    Err(ReplayLookupError::NotFound("replay chunk not found"))
}

pub(crate) fn read_replay_stream_bundle(
    state: &AppState,
    match_id: Uuid,
) -> std::result::Result<(ReplayManifest, Vec<u8>), ReplayLookupError> {
    let root = canonical_replay_root(state)?;
    let manifest = load_manifest_in_root(&root, match_id)?;
    let match_dir = resolve_replay_match_dir(&root, match_id)?;
    let segment = resolve_segment_dir(&root, &match_dir)?;
    let files = list_chunk_files(&segment)?;
    if files.is_empty() {
        return Err(ReplayLookupError::NotFound("replay chunks not found"));
    }
    let mut combined = Vec::new();
    for (_, _, path) in files {
        let canonical = path
            .canonicalize()
            .map_err(|_| ReplayLookupError::NotFound("replay chunk not found"))?;
        if !canonical.starts_with(&root) {
            return Err(ReplayLookupError::BadRequest("invalid replay chunk path"));
        }
        let chunk = std::fs::read(&canonical).map_err(|_| ReplayLookupError::Internal)?;
        combined.extend_from_slice(&chunk);
    }
    Ok((manifest, combined))
}
