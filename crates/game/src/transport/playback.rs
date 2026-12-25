//! Safe `.vgr` chunk indexing, manifest loading, timed batch streaming, and replay observer playback.
use super::{acknowledge, write};
use crate::Batch;
use crate::host::manager::Rooms;
use halcyon_protocol::{
    Fields, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED, MatchCipher, Message, Opcode, PauseCommand,
    REPLAY_FORMAT_VERSION, REPLAY_MANIFEST_FILE, ReplayChunkMetadata, ReplayManifest, ReplayReader,
    ReplayRecord, SpectatorTimelineControl, VGR_HEADER_EXTENSION_OPCODE, VgrHeaderFrame,
    WorldClockBody, async_frame::FrameReader, parse_hello,
};
use halcyon_types::{HostError, HostResult};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
    time::{self, timeout},
};
use uuid::Uuid;

/// A group of recorded messages sharing a simulation timestamp.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TimedReplayBatch {
    pub(crate) time: f32,
    pub(crate) tick: u64,
    pub(crate) messages: Batch,
}

/// Parses a match UUID strictly, rejecting path separators, traversal tokens, or non-UUID text.
pub(crate) fn parse_safe_match_id(raw: &str) -> io::Result<Uuid> {
    if raw.is_empty()
        || raw.contains(['.', '/', '\\', '\0', '%'])
        || raw.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid replay match identifier",
        ));
    }
    Uuid::parse_str(raw)
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "invalid replay match UUID"))
}

fn canonical_root(root: &Path) -> io::Result<PathBuf> {
    let canonical = root.canonicalize()?;
    if !canonical.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "replay root is not a directory",
        ));
    }
    Ok(canonical)
}

fn resolve_match_dir(root: &Path, match_id: Uuid) -> io::Result<(PathBuf, PathBuf)> {
    let base = canonical_root(root)?;
    let candidate = base.join(match_id.hyphenated().to_string());
    if !candidate.exists() {
        return Err(io::Error::new(ErrorKind::NotFound, "replay not found"));
    }
    let resolved = candidate.canonicalize()?;
    if !resolved.starts_with(&base) || !resolved.is_dir() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "replay directory outside configured root",
        ));
    }
    Ok((base, resolved))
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

fn list_chunk_files(dir: &Path) -> io::Result<Vec<(u64, bool, PathBuf)>> {
    let mut by_index: BTreeMap<u64, (bool, PathBuf)> = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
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

fn resolve_segment_dir(canonical_root: &Path, match_dir: &Path) -> io::Result<PathBuf> {
    if !list_chunk_files(match_dir)?.is_empty() || match_dir.join("header.vgr").is_file() {
        return Ok(match_dir.to_path_buf());
    }
    let mut best: Option<(usize, PathBuf)> = None;
    for entry in std::fs::read_dir(match_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let canonical = path.canonicalize()?;
        if !canonical.starts_with(canonical_root) {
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
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no replay segment found"))
}

fn read_records_from_slice(
    bytes: &[u8],
    allow_partial_tail: bool,
) -> io::Result<Vec<ReplayRecord>> {
    let mut reader = ReplayReader::new(bytes);
    let mut records = Vec::new();
    loop {
        match reader.next_record() {
            Ok(Some(record)) => records.push(record),
            Ok(None) => break,
            Err(err) if allow_partial_tail && err.kind() == ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(err),
        }
    }
    Ok(records)
}

fn read_header_in_dir(segment_dir: &Path) -> io::Result<Option<VgrHeaderFrame>> {
    let header_path = segment_dir.join("header.vgr");
    if !header_path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&header_path)?;
    let mut reader = ReplayReader::new(bytes.as_slice());
    let Some(record) = reader.next_record()? else {
        return Ok(None);
    };
    VgrHeaderFrame::from_message(&record.message).map(Some)
}

/// Reads the structured `.vgr` header frame (`header.vgr`) for `match_id`, if present.
pub(crate) fn read_header(root: &Path, match_id: Uuid) -> io::Result<Option<VgrHeaderFrame>> {
    let (base, match_dir) = resolve_match_dir(root, match_id)?;
    let segment_dir = resolve_segment_dir(&base, &match_dir)?;
    read_header_in_dir(&segment_dir)
}

fn read_manifest_file(base: &Path, path: &Path) -> io::Result<Option<ReplayManifest>> {
    if !path.is_file() {
        return Ok(None);
    }
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(base) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "manifest path escapes replay root",
        ));
    }
    let bytes = std::fs::read(&canonical)?;
    let manifest: ReplayManifest =
        serde_json::from_slice(&bytes).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
    Ok(Some(manifest))
}

fn synthesize_manifest(match_id: Uuid, segment_dir: &Path) -> io::Result<ReplayManifest> {
    let header = read_header_in_dir(segment_dir)?;
    let chunk_files = list_chunk_files(segment_dir)?;
    let mut chunks = Vec::with_capacity(chunk_files.len());
    let mut first_tick_overall: Option<u64> = header.map(|h| h.first_tick);
    let mut last_tick_overall: Option<u64> = None;
    let mut total_bytes = 0u64;

    for (index, complete, path) in chunk_files {
        let bytes = std::fs::read(&path)?;
        let len = bytes.len() as u64;
        total_bytes = total_bytes.saturating_add(len);
        let records = read_records_from_slice(&bytes, !complete)?;
        let mut first_tick = None;
        let mut last_tick = 0u64;
        for record in &records {
            let tick = (record.time.max(0.0) * halcyon_sim::TICK_HZ as f32).round() as u64;
            first_tick = Some(first_tick.map_or(tick, |t: u64| t.min(tick)));
            last_tick = last_tick.max(tick);
            first_tick_overall = Some(first_tick_overall.map_or(tick, |t| t.min(tick)));
            last_tick_overall = Some(last_tick_overall.map_or(tick, |t| t.max(tick)));
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        chunks.push(ReplayChunkMetadata {
            index,
            file_name,
            complete,
            bytes: len,
            first_tick: first_tick.unwrap_or(0),
            last_tick,
            record_count: records.len() as u64,
        });
    }

    let duration_ticks = match (first_tick_overall, last_tick_overall) {
        (Some(first), Some(last)) => last.saturating_sub(first).saturating_add(1),
        _ => 0,
    };

    Ok(ReplayManifest {
        version: header.map_or(REPLAY_FORMAT_VERSION, |h| h.version),
        match_id: match_id.hyphenated().to_string(),
        queue: header
            .and_then(|h| h.queue.trimmed_str().map(str::to_owned))
            .unwrap_or_default(),
        started_at: String::new(),
        chunk_count: chunks.len() as u64,
        duration_ticks,
        total_bytes,
        participants: Vec::new(),
        chunks,
    })
}

/// Loads [`ReplayManifest`] for `match_id`, falling back to segment inspection if no JSON file exists yet.
pub(crate) fn load_manifest(root: &Path, match_id: Uuid) -> io::Result<ReplayManifest> {
    let (base, match_dir) = resolve_match_dir(root, match_id)?;
    if let Some(manifest) = read_manifest_file(&base, &match_dir.join(REPLAY_MANIFEST_FILE))? {
        return Ok(manifest);
    }
    let segment_dir = resolve_segment_dir(&base, &match_dir)?;
    if let Some(manifest) = read_manifest_file(&base, &segment_dir.join(REPLAY_MANIFEST_FILE))? {
        return Ok(manifest);
    }
    synthesize_manifest(match_id, &segment_dir)
}

/// Lists all valid replay manifests stored under `root`.
pub(crate) fn list_manifests(root: &Path) -> io::Result<Vec<ReplayManifest>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let base = canonical_root(root)?;
    let mut manifests = Vec::new();
    for entry in std::fs::read_dir(&base)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(match_id) = parse_safe_match_id(&name) else {
            continue;
        };
        if let Ok(manifest) = load_manifest(&base, match_id) {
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

fn resolve_chunk_path(root: &Path, match_id: Uuid, index: u64) -> io::Result<(bool, PathBuf)> {
    let (base, match_dir) = resolve_match_dir(root, match_id)?;
    let segment_dir = resolve_segment_dir(&base, &match_dir)?;
    for (name, complete) in [
        (format!("{index:08}.vgr"), true),
        (format!("{index:08}.vgr.partial"), false),
    ] {
        let candidate = segment_dir.join(name);
        if candidate.is_file() {
            let canonical = candidate.canonicalize()?;
            if !canonical.starts_with(&base) {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "chunk path escapes replay root",
                ));
            }
            return Ok((complete, canonical));
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "replay chunk not found",
    ))
}

/// Reads raw `.vgr` bytes for chunk `index` of `match_id`.
pub(crate) fn read_chunk_bytes(root: &Path, match_id: Uuid, index: u64) -> io::Result<Vec<u8>> {
    let (_, path) = resolve_chunk_path(root, match_id, index)?;
    std::fs::read(&path)
}

/// Reads and parses [`ReplayRecord`] entries for chunk `index` of `match_id`.
pub(crate) fn read_chunk_records(
    root: &Path,
    match_id: Uuid,
    index: u64,
) -> io::Result<Vec<ReplayRecord>> {
    let (complete, path) = resolve_chunk_path(root, match_id, index)?;
    let bytes = std::fs::read(&path)?;
    read_records_from_slice(&bytes, !complete)
}

/// Reads all [`ReplayRecord`] entries across every chunk of `match_id` in index order.
pub(crate) fn read_all_records(root: &Path, match_id: Uuid) -> io::Result<Vec<ReplayRecord>> {
    let (base, match_dir) = resolve_match_dir(root, match_id)?;
    let segment_dir = resolve_segment_dir(&base, &match_dir)?;
    let files = list_chunk_files(&segment_dir)?;
    if files.is_empty() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "replay contains no chunks",
        ));
    }
    let mut all = Vec::new();
    for (_, complete, path) in files {
        let canonical = path.canonicalize()?;
        if !canonical.starts_with(&base) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "chunk path escapes replay root",
            ));
        }
        let bytes = std::fs::read(&canonical)?;
        all.extend(read_records_from_slice(&bytes, !complete)?);
    }
    Ok(all)
}

/// Groups sequential [`ReplayRecord`] entries sharing the same timestamp into timed [`Batch`]es.
pub(crate) fn group_timed_batches(records: Vec<ReplayRecord>) -> Vec<TimedReplayBatch> {
    let mut batches: Vec<TimedReplayBatch> = Vec::new();
    for record in records {
        if record.message.opcode == VGR_HEADER_EXTENSION_OPCODE {
            continue;
        }
        let tick = (record.time.max(0.0) * halcyon_sim::TICK_HZ as f32).round() as u64;
        if let Some(last) = batches.last_mut()
            && last.time.to_bits() == record.time.to_bits()
        {
            last.messages.push(record.message);
        } else {
            batches.push(TimedReplayBatch {
                time: record.time,
                tick,
                messages: vec![record.message],
            });
        }
    }
    batches
}

/// Shared timeline state controlling pause/resume (`0x0475`), speed (`0x0476`), and seek (`0x0477`).
#[derive(Clone)]
pub(crate) struct ReplayPlaybackController {
    inner: Arc<Mutex<PlaybackState>>,
    notify: Arc<Notify>,
}

use super::recording::keyframe;

struct PlaybackState {
    paused: bool,
    speed: f32,
    cursor: usize,
    seek_requested: bool,
    seek_from: Option<usize>,
    batches: Arc<Vec<TimedReplayBatch>>,
}

impl ReplayPlaybackController {
    pub(crate) fn new(batches: Vec<TimedReplayBatch>, speed: f32) -> io::Result<Self> {
        if !speed.is_finite() || !(MIN_PLAYBACK_SPEED..=MAX_PLAYBACK_SPEED).contains(&speed) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "replay playback speed must be between 0.25 and 4.0",
            ));
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(PlaybackState {
                paused: false,
                speed,
                cursor: 0,
                seek_requested: false,
                seek_from: None,
                batches: Arc::new(batches),
            })),
            notify: Arc::new(Notify::new()),
        })
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> (bool, f32, usize) {
        let guard = self.inner.lock().unwrap();
        (guard.paused, guard.speed, guard.cursor)
    }

    pub(crate) fn apply_control(&self, control: SpectatorTimelineControl) -> bool {
        let mut guard = self.inner.lock().unwrap();
        let changed = match control {
            SpectatorTimelineControl::Pause(body) => match body.command() {
                PauseCommand::Resume => {
                    guard.paused = false;
                    true
                }
                PauseCommand::Pause => {
                    guard.paused = true;
                    true
                }
                PauseCommand::Unknown(_) => false,
            },
            SpectatorTimelineControl::Speed(body) => {
                if let Some(valid) = body.validated_spectator_speed() {
                    guard.speed = valid;
                    true
                } else {
                    false
                }
            }
            SpectatorTimelineControl::Seek(body) => {
                if let Some(target_tick) = body.resolve_tick(halcyon_sim::TICK_HZ) {
                    let target_idx = guard
                        .batches
                        .iter()
                        .position(|b| b.tick >= target_tick)
                        .unwrap_or_else(|| guard.batches.len().saturating_sub(1));
                    guard.cursor = target_idx;
                    guard.seek_from = guard.batches.get(..=target_idx).and_then(|history| {
                        history
                            .iter()
                            .rposition(|batch| keyframe::prefix_len(&batch.messages).is_some())
                    });
                    guard.seek_requested = true;
                    true
                } else {
                    false
                }
            }
        };
        drop(guard);
        if changed {
            self.notify.notify_waiters();
        }
        changed
    }
}

/// Sequential playback skips the checkpoint, so both the scene header and
/// its live delta can carry the same clock. When restoring both, send one
/// copy of each earlier sample and finish with the requested instant.
fn seek_records(history: &[TimedReplayBatch], target: f32) -> Batch {
    let mut last_clock = None;
    let mut restored = Vec::new();
    for message in history.iter().flat_map(|batch| &batch.messages) {
        if message.is(Opcode::SyncWorldClock)
            && let Ok(clock) = WorldClockBody::read_exact_or_padded(&message.body)
        {
            if clock.seconds == target || last_clock == Some(clock.seconds) {
                continue;
            }
            last_clock = Some(clock.seconds);
        }
        restored.push(message.clone());
    }
    restored.push(WorldClockBody { seconds: target }.encode());
    restored
}

/// Spawns a timed playback task streaming [`TimedReplayBatch`]es over an `mpsc::Receiver`.
pub(crate) fn spawn_timed_stream(
    batches: Vec<TimedReplayBatch>,
    speed: f32,
) -> io::Result<(ReplayPlaybackController, mpsc::Receiver<TimedReplayBatch>)> {
    let controller = ReplayPlaybackController::new(batches, speed)?;
    let (tx, rx) = mpsc::channel(32);
    let task_ctrl = controller.clone();
    tokio::spawn(async move {
        let mut last_emitted_time: Option<f32> = None;
        loop {
            let (paused, speed, batch_opt, seeked) = {
                let mut guard = task_ctrl.inner.lock().unwrap();
                let seeked = std::mem::take(&mut guard.seek_requested);
                if seeked {
                    last_emitted_time = None;
                }
                if guard.paused && !seeked {
                    (true, guard.speed, None, false)
                } else if let Some(mut batch) = guard.batches.get(guard.cursor).cloned() {
                    if seeked && let Some(start) = guard.seek_from.take() {
                        batch.messages =
                            seek_records(&guard.batches[start..=guard.cursor], batch.time);
                    }
                    guard.cursor += 1;
                    (guard.paused, guard.speed, Some(batch), seeked)
                } else {
                    if guard.paused {
                        (true, guard.speed, None, false)
                    } else {
                        break;
                    }
                }
            };
            if paused && batch_opt.is_none() {
                task_ctrl.notify.notified().await;
                continue;
            }
            let Some(mut batch) = batch_opt else {
                break;
            };
            if !seeked && let Some(prev_time) = last_emitted_time {
                if let Some(len) = keyframe::prefix_len(&batch.messages) {
                    batch.messages.drain(..len);
                }
                let dt = f64::from((batch.time - prev_time).max(0.0));
                if dt > 0.0 {
                    let delay = Duration::from_secs_f64(dt / f64::from(speed));
                    tokio::select! {
                        biased;
                        _ = task_ctrl.notify.notified() => {
                            // Rewind cursor only if not explicitly seeked so pause/speed takes effect immediately.
                            let mut guard = task_ctrl.inner.lock().unwrap();
                            if !guard.seek_requested && guard.cursor > 0 {
                                guard.cursor -= 1;
                            }
                            continue;
                        }
                        _ = time::sleep(delay) => {}
                    }
                }
            }
            last_emitted_time = Some(batch.time);
            if seeked && !batch.messages.iter().any(|m| m.is(Opcode::SyncWorldClock)) {
                batch.messages.insert(
                    0,
                    WorldClockBody {
                        seconds: batch.time,
                    }
                    .encode(),
                );
            }
            if !batch.messages.is_empty() && tx.send(batch).await.is_err() {
                break;
            }
        }
    });
    Ok((controller, rx))
}

async fn replay_observer_client(
    mut socket: TcpStream,
    match_id: Uuid,
    grant: Uuid,
    batches: Vec<TimedReplayBatch>,
    speed: f32,
    manager: Rooms,
) -> io::Result<()> {
    let cipher = MatchCipher::new(&match_id.to_string());
    let mut frames = FrameReader::new();
    timeout(Duration::from_secs(10), async {
        parse_hello(&frames.required(&mut socket).await?)?;
        acknowledge(&mut socket, &manager.0).await?;
        let msg = cipher.decode_owned(frames.required(&mut socket).await?.into())?;
        if !matches!(msg.fields()?, Fields::PlayerUuid(s) if Uuid::parse_str(s) == Ok(grant)) {
            return Err(io::Error::from(ErrorKind::PermissionDenied));
        }
        Ok::<_, io::Error>(())
    })
    .await??;

    let (controller, mut rx) = spawn_timed_stream(batches, speed)?;
    let (mut rd, mut wr) = socket.into_split();

    let outgoing = async {
        let mut bytes = Vec::new();
        let mut zones = super::zone_lifecycle::ZoneLifecycle::default();
        while let Some(batch) = rx.recv().await {
            bytes.clear();
            for message in zones.messages(&batch.messages) {
                cipher.encode_into(message, &mut bytes)?;
            }
            write(&mut wr, &manager.0, &bytes).await?;
        }
        wr.shutdown().await
    };

    let incoming = async {
        let mut start = Instant::now();
        let mut count = 0usize;
        loop {
            if start.elapsed() >= Duration::from_secs(1) {
                start = Instant::now();
                count = 0;
            }
            count += 1;
            if count > 300 {
                return Err(io::Error::from(ErrorKind::InvalidData));
            }
            let Some(mut raw) = frames.next(&mut rd).await? else {
                return Ok(());
            };
            let (opcode, body) = cipher.decrypt_in_place(&mut raw)?;
            if matches!(
                Opcode::try_from(opcode),
                Ok(Opcode::ClockSync | Opcode::ServerHelloAck)
            ) {
                continue;
            }
            if Message::is_spectator_exit_frame(opcode, body) {
                return Ok(());
            }
            if let Ok(Some(control)) = SpectatorTimelineControl::decode(opcode, body) {
                controller.apply_control(control);
                continue;
            }
            // Isolated from Room::receive and World::command.
            return Err(io::Error::from(ErrorKind::PermissionDenied));
        }
    };

    tokio::select! {
        biased;
        res = outgoing => res,
        res = incoming => res,
    }
}

impl Rooms {
    /// Lists all recorded replay manifests in the configured replay directory.
    pub fn list_replays(&self) -> io::Result<Vec<ReplayManifest>> {
        let Some(root) = self.0.replay_directory.lock().unwrap().clone() else {
            return Ok(Vec::new());
        };
        list_manifests(&root)
    }

    /// Loads the [`ReplayManifest`] for `match_id` from the configured replay directory.
    pub fn replay_manifest(&self, match_id: Uuid) -> io::Result<ReplayManifest> {
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "replay directory not configured")
            })?;
        load_manifest(&root, match_id)
    }

    /// Reads the structured `.vgr` header frame (`header.vgr`) for `match_id`, if present.
    pub fn read_replay_header(&self, match_id: Uuid) -> io::Result<Option<VgrHeaderFrame>> {
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "replay directory not configured")
            })?;
        read_header(&root, match_id)
    }

    /// Reads raw `.vgr` bytes for chunk `index` of `match_id`.
    pub fn read_replay_chunk_bytes(&self, match_id: Uuid, index: u64) -> io::Result<Vec<u8>> {
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "replay directory not configured")
            })?;
        read_chunk_bytes(&root, match_id, index)
    }

    /// Reads and parses [`ReplayRecord`] entries for chunk `index` of `match_id`.
    pub fn read_replay_chunk(&self, match_id: Uuid, index: u64) -> io::Result<Vec<ReplayRecord>> {
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "replay directory not configured")
            })?;
        read_chunk_records(&root, match_id, index)
    }

    /// Streams timed [`Batch`]es for `match_id` at `speed` (`0.25..=4.0`).
    pub fn stream_replay(&self, match_id: Uuid, speed: f32) -> io::Result<mpsc::Receiver<Batch>> {
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "replay directory not configured")
            })?;
        let records = read_all_records(&root, match_id)?;
        let batches = group_timed_batches(records);
        let (_, mut timed_rx) = spawn_timed_stream(batches, speed)?;
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(async move {
            while let Some(batch) = timed_rx.recv().await {
                if tx.send(batch.messages).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    /// Opens an encrypted observer TCP socket playing back recorded `.vgr` chunks for `match_id`
    /// with spectator timeline controls (`0x0475`, `0x0476`, `0x0477`), isolated from any live room.
    pub fn observe_replay(
        &self,
        match_id: Uuid,
        _viewer: Uuid,
        speed: f32,
    ) -> HostResult<(String, Uuid)> {
        if !speed.is_finite() || !(MIN_PLAYBACK_SPEED..=MAX_PLAYBACK_SPEED).contains(&speed) {
            return Err(HostError::Invalid("invalid replay playback speed"));
        }
        let root = self
            .0
            .replay_directory
            .lock()
            .unwrap()
            .clone()
            .ok_or(HostError::HostUnavailable)?;
        let records = read_all_records(&root, match_id).map_err(|_| HostError::HostUnavailable)?;
        let batches = group_timed_batches(records);
        if batches.is_empty() {
            return Err(HostError::HostUnavailable);
        }
        let rt = tokio::runtime::Handle::try_current().map_err(|_| HostError::HostUnavailable)?;
        let listener = self
            .0
            .ports
            .bind(self.0.bind_ip)
            .map_err(|_| HostError::HostUnavailable)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| HostError::HostUnavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| HostError::HostUnavailable)?
            .port();
        let address = self.advertise(port);
        let listener = TcpListener::from_std(listener).map_err(|_| HostError::HostUnavailable)?;
        let grant = Uuid::new_v4();
        let manager = self.clone();
        rt.spawn(async move {
            if let Ok(Ok((sock, _))) = timeout(Duration::from_secs(30), listener.accept()).await {
                drop(listener);
                let _ =
                    replay_observer_client(sock, match_id, grant, batches, speed, manager).await;
            }
        });
        Ok((address, grant))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{
        ACK_FRAME, PauseTutorialBody, ReplayWriter, SetPlayerAsSpectatorBody,
        SetSimulationSpeedBody, hello_with_port,
    };
    use tokio::io::AsyncReadExt;

    fn write_sample_match(root: &Path, match_id: Uuid, times: &[f32]) {
        let match_dir = root.join(match_id.to_string());
        let segment = match_dir.join(format!("seat-0-1-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&segment).unwrap();
        let mut chunk = Vec::new();
        {
            let mut writer = ReplayWriter::new(&mut chunk);
            for (idx, &t) in times.iter().enumerate() {
                writer
                    .write_record(t, &Message::position(1500, idx as f32 + 1.0, 2.0))
                    .unwrap();
            }
        }
        std::fs::write(segment.join("00000000.vgr"), &chunk).unwrap();
        let manifest = ReplayManifest {
            version: REPLAY_FORMAT_VERSION,
            match_id: match_id.hyphenated().to_string(),
            queue: "5v5_bots_solo".into(),
            started_at: "2026-11-21T16:30:00Z".into(),
            chunk_count: 1,
            duration_ticks: times.len() as u64,
            total_bytes: chunk.len() as u64,
            participants: Vec::new(),
            chunks: vec![ReplayChunkMetadata {
                index: 0,
                file_name: "00000000.vgr".into(),
                complete: true,
                bytes: chunk.len() as u64,
                first_tick: 0,
                last_tick: times.len().saturating_sub(1) as u64,
                record_count: times.len() as u64,
            }],
        };
        std::fs::write(
            match_dir.join(REPLAY_MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn rejects_path_traversal_and_indexes_safe_chunks() {
        for bad in [
            "",
            "..",
            "../etc",
            "not-a-uuid",
            "550e8400/../../etc",
            "550e8400-e29b-41d4-a716-446655440000 ",
        ] {
            assert!(parse_safe_match_id(bad).is_err(), "accepted {bad:?}");
        }
        let temp = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        write_sample_match(temp.path(), id, &[0.0, 0.05]);
        let list = list_manifests(temp.path()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].match_id, id.hyphenated().to_string());
        let records = read_chunk_records(temp.path(), id, 0).unwrap();
        assert_eq!(records.len(), 2);
        assert!(read_chunk_records(temp.path(), id, 1).is_err());
    }

    #[test]
    fn seeking_at_and_after_a_clock_boundary_does_not_replay_both_samples() {
        let clock = WorldClockBody { seconds: 110. }.encode();
        let mut padded = clock.clone();
        padded.pad_transport_body();
        let delta = Message::position(1500, 4., 2.);
        let next = Message::position(1500, 4.25, 2.);
        let dismiss = Message::known(Opcode::SceneLoadedDismiss, [0]);
        let history = [
            TimedReplayBatch {
                tick: 2200,
                time: 110.,
                messages: vec![clock.clone(), dismiss.clone(), delta.clone(), padded],
            },
            TimedReplayBatch {
                tick: 2201,
                time: 110.05,
                messages: vec![next.clone()],
            },
        ];
        assert_eq!(
            seek_records(&history[..1], 110.),
            [dismiss.clone(), delta.clone(), clock.clone()]
        );
        assert_eq!(
            seek_records(&history, 110.05),
            [
                clock,
                dismiss,
                delta,
                next,
                WorldClockBody { seconds: 110.05 }.encode()
            ]
        );
        assert_eq!(history[0].messages.len(), 4);
    }

    #[tokio::test]
    async fn seek_installs_nearest_keyframe_then_replays_its_deltas() {
        let prefix = [
            Message::known(Opcode::PlayerInfo, []),
            Message::known(Opcode::MatchSettings, []),
            Message::known(Opcode::SceneSettings, []),
            Message::known(Opcode::SceneLoadedDismiss, [0]),
        ];
        let at = |tick, messages| TimedReplayBatch {
            time: tick as f32 / halcyon_sim::TICK_HZ as f32,
            tick,
            messages,
        };
        let move1 = Message::position(1500, 2., 0.);
        let move2 = Message::position(1500, 3., 0.);
        let move3 = Message::position(1500, 4., 0.);
        let batches = vec![
            at(199, vec![Message::position(1500, 1., 0.)]),
            at(200, prefix.iter().cloned().chain([move1.clone()]).collect()),
            at(201, vec![move2.clone()]),
            at(400, prefix.iter().cloned().chain([move3]).collect()),
        ];
        let (controller, mut rx) = spawn_timed_stream(batches, 4.).unwrap();
        assert_eq!(rx.recv().await.unwrap().tick, 199);
        assert_eq!(
            rx.recv().await.unwrap().messages.as_slice(),
            std::slice::from_ref(&move1)
        );
        assert_eq!(
            rx.recv().await.unwrap().messages.as_slice(),
            std::slice::from_ref(&move2)
        );
        assert!(controller.apply_control(SpectatorTimelineControl::Seek(
            SetPlayerAsSpectatorBody::seek_tick(201),
        )));
        let restored = timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.tick, 201);
        assert!(restored.messages.starts_with(&prefix));
        assert_eq!(
            restored.messages[prefix.len()..prefix.len() + 2],
            [move1, move2]
        );
        assert_eq!(
            restored.messages.last(),
            Some(
                &WorldClockBody {
                    seconds: 201. / 20.
                }
                .encode()
            )
        );
    }

    #[tokio::test]
    async fn timed_stream_and_observer_playback_support_pause_speed_and_seek() {
        let temp = tempfile::tempdir().unwrap();
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        rooms.set_replay_directory(temp.path()).unwrap();
        let id = Uuid::new_v4();
        write_sample_match(temp.path(), id, &[0.0, 0.05, 0.10, 0.15]);

        let (address, grant) = rooms.observe_replay(id, Uuid::new_v4(), 4.0).unwrap();
        let mut sock = TcpStream::connect(&address).await.unwrap();
        let port = sock.peer_addr().unwrap().port();
        sock.write_all(&hello_with_port("127.0.0.1", port).unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        sock.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, ACK_FRAME);
        let cipher = MatchCipher::new(&id.to_string());
        let mut uuid_body = [0u8; 70];
        let grant_str = grant.to_string();
        uuid_body[..grant_str.len()].copy_from_slice(grant_str.as_bytes());
        sock.write_all(
            &cipher
                .encode(&Message::known(Opcode::RegisterPlayerUuid, uuid_body))
                .unwrap(),
        )
        .await
        .unwrap();

        // Pause immediately, verify playback can seek back to tick 0 and resume at 4.0x.
        sock.write_all(
            &cipher
                .encode(&PauseTutorialBody::pause().encode_padded())
                .unwrap(),
        )
        .await
        .unwrap();
        sock.write_all(
            &cipher
                .encode(&SetSimulationSpeedBody { speed: 4.0 }.encode_padded())
                .unwrap(),
        )
        .await
        .unwrap();
        sock.write_all(
            &cipher
                .encode(&SetPlayerAsSpectatorBody::seek_tick(0).encode_padded())
                .unwrap(),
        )
        .await
        .unwrap();
        sock.write_all(
            &cipher
                .encode(&PauseTutorialBody::resume().encode_padded())
                .unwrap(),
        )
        .await
        .unwrap();

        let mut received = Vec::new();
        let mut raw_bytes = Vec::new();
        timeout(Duration::from_secs(3), sock.read_to_end(&mut raw_bytes))
            .await
            .unwrap()
            .unwrap();
        let mut slice = raw_bytes.as_slice();
        while let Some(frame) = halcyon_protocol::read_frame(&mut slice).unwrap() {
            received.push(cipher.decode(&frame).unwrap());
        }
        assert!(received.iter().any(|m| m.is(Opcode::SyncWorldClock)));
        assert!(received.iter().any(|m| m.is(Opcode::MoveToCorrection)));
    }

    #[tokio::test]
    async fn rooms_playback_api_and_controller_verify_timing_pause_and_seek() {
        let temp = tempfile::tempdir().unwrap();
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        rooms.set_replay_directory(temp.path()).unwrap();
        let id = Uuid::new_v4();
        write_sample_match(temp.path(), id, &[0.0, 0.05, 0.10, 0.15]);

        let manifests = rooms.list_replays().unwrap();
        assert_eq!(manifests.len(), 1);
        assert_eq!(rooms.replay_manifest(id).unwrap(), manifests[0]);
        assert!(rooms.read_replay_header(id).unwrap().is_none());
        assert!(!rooms.read_replay_chunk_bytes(id, 0).unwrap().is_empty());
        assert_eq!(rooms.read_replay_chunk(id, 0).unwrap().len(), 4);

        let mut stream_rx = rooms.stream_replay(id, 4.0).unwrap();
        let mut streamed = Vec::new();
        while let Some(batch) = stream_rx.recv().await {
            streamed.extend(batch);
        }
        assert_eq!(streamed.len(), 4);
        assert!(rooms.stream_replay(id, 0.1).is_err());

        let records = read_all_records(temp.path(), id).unwrap();
        let batches = group_timed_batches(records);
        let (controller, mut rx) = spawn_timed_stream(batches, 4.0).unwrap();
        let first = rx.recv().await.unwrap();
        assert_eq!(first.tick, 0);

        controller.apply_control(SpectatorTimelineControl::Pause(PauseTutorialBody::pause()));
        assert!(controller.snapshot().0);
        controller.apply_control(SpectatorTimelineControl::Pause(PauseTutorialBody::pause()));
        assert!(controller.snapshot().0, "a repeated pause must not resume");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(rx.try_recv().is_err());

        controller.apply_control(SpectatorTimelineControl::Seek(
            SetPlayerAsSpectatorBody::seek_tick(2),
        ));
        let seeked = timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seeked.tick, 2);
        assert!(seeked.messages[0].is(Opcode::SyncWorldClock));

        controller.apply_control(SpectatorTimelineControl::Pause(PauseTutorialBody::resume()));
        let next = timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.tick, 3);
    }
}
