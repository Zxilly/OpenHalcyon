mod draft_diagnostic;
pub(crate) mod observer;
pub(crate) mod playback;
pub(crate) mod reconnect;
pub(crate) mod recording;
mod zone_lifecycle;

use crate::host::admin_views::{EventDetail, EventKind};
use crate::host::manager::{Manager, Rooms, Shared};
use crate::modes::aral::inventory as aral_inventory;
use crate::replication::{
    Batch,
    messages::wire_id,
    wire_buffs::{BuffReservation, SharedWireBuffInstances, Viewer},
};
use crate::{Message, Opcode, RoomEndReason};
use halcyon_protocol::{
    ACK_FRAME, Fields, MatchCipher,
    async_frame::{FrameReader, FrameWriter},
    parse_hello,
};
use std::{
    io,
    sync::{Arc, OnceLock, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{self, timeout},
};
use uuid::Uuid;

fn bad(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

pub(crate) enum Delivery {
    Private(Batch),
    /// The room resolved these IDs before enqueueing the batch.
    Reserved {
        reservation: BuffReservation,
        messages: Batch,
    },
    Team(Arc<TeamBatch>),
}

/// CE encrypts each frame independently with the room key. Teammates admitted
/// to the same room can share the ciphertext for their common visibility set.
pub(crate) struct TeamBatch {
    messages: Batch,
    reserved: OnceLock<BuffReservation>,
    bytes: OnceLock<Result<Vec<u8>, io::ErrorKind>>,
}

impl TeamBatch {
    pub(crate) fn new(messages: Batch) -> Arc<Self> {
        Arc::new(Self {
            messages,
            reserved: OnceLock::new(),
            bytes: OnceLock::new(),
        })
    }

    pub(crate) fn messages(&self) -> &[Message] {
        &self.messages
    }
}

impl Delivery {
    pub(crate) fn reserved_in(self, reservation: Option<BuffReservation>) -> Self {
        match (self, reservation) {
            (Self::Private(messages), Some(reservation)) if !reservation.is_empty() => {
                Self::Reserved {
                    reservation,
                    messages,
                }
            }
            (Self::Team(team), Some(reservation)) => {
                team.reserved.get_or_init(|| reservation);
                Self::Team(team)
            }
            (delivery, _) => delivery,
        }
    }

    pub(crate) fn reservation(&self) -> Option<&BuffReservation> {
        match self {
            Self::Private(_) => None,
            Self::Reserved { reservation, .. } => Some(reservation),
            Self::Team(team) => team.reserved.get(),
        }
    }

    fn bytes<'a>(
        &'a self,
        cipher: &MatchCipher,
        instances: &SharedWireBuffInstances,
        scratch: &'a mut Vec<u8>,
    ) -> io::Result<&'a [u8]> {
        let rewritten = |messages| match self.reservation() {
            Some(reservation) => reservation.rewritten(messages),
            None => instances.rewritten(messages),
        };
        match self {
            Self::Private(messages) | Self::Reserved { messages, .. } => {
                scratch.clear();
                encode(cipher, &rewritten(messages)?, scratch)?;
                Ok(scratch)
            }
            Self::Team(team) => team
                .bytes
                .get_or_init(|| {
                    let mut bytes = Vec::new();
                    encode(cipher, &rewritten(&team.messages)?, &mut bytes)
                        .map_err(|error| error.kind())?;
                    Ok(bytes)
                })
                .as_deref()
                .map_err(|kind| io::Error::from(*kind)),
        }
    }

    pub(crate) fn messages(&self) -> &[Message] {
        match self {
            Self::Private(messages) | Self::Reserved { messages, .. } => messages,
            Self::Team(team) => team.messages(),
        }
    }

    fn contains(&self, opcode: u16) -> bool {
        self.messages().iter().any(|m| m.opcode == opcode)
    }

    fn declares_actor(&self, actor: u16, slot: u8) -> bool {
        self.messages().iter().any(|message| {
            message.is(crate::Opcode::HeroSpawn)
                && halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
                    .is_ok_and(|spawn| spawn.actor as u16 == actor && spawn.slot == slot)
        })
    }

    pub(crate) fn into_records(self) -> Batch {
        match self {
            Self::Private(messages) | Self::Reserved { messages, .. } => messages,
            Self::Team(team) => Arc::try_unwrap(team).map_or_else(
                |shared| shared.messages.clone(),
                |exclusive| exclusive.messages,
            ),
        }
    }
}

fn encode(cipher: &MatchCipher, messages: &[Message], buffer: &mut Vec<u8>) -> io::Result<()> {
    for message in messages {
        cipher.encode_into(message, buffer)?;
        if message.is(crate::Opcode::EntitySpawn)
            && tracing::enabled!(target: "openhalcyon::scene_spawn", tracing::Level::DEBUG)
            && let Ok((body, _)) = halcyon_protocol::EntitySpawnBody::read_padded(&message.body)
        {
            tracing::debug!(
                target: "openhalcyon::scene_spawn",
                "game spawn template={} skin=0x{:08X} actor={}",
                body.template, body.skin, body.actor
            );
        }
    }
    Ok(())
}
// Independent, exact-read test client so each assertion consumes just one frame.
#[cfg(test)]
pub(super) async fn frame<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let size = reader.read_u16().await? as usize;
    if !(2..=halcyon_protocol::MAX_PAYLOAD).contains(&size) {
        return Err(bad("invalid frame size"));
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    Ok(bytes)
}
pub(super) async fn acknowledge<W: AsyncWrite + Unpin>(
    writer: &mut W,
    manager: &Manager,
) -> io::Result<()> {
    let mut frames = FrameWriter::default();
    timeout(
        Duration::from_secs(5),
        frames.write(writer, (&ACK_FRAME[2..]).into()),
    )
    .await??;
    manager
        .bytes
        .fetch_add(ACK_FRAME.len() as u64, Ordering::Relaxed);
    Ok(())
}
pub(super) async fn write<W: AsyncWrite + Unpin>(
    writer: &mut W,
    manager: &Manager,
    bytes: &[u8],
) -> io::Result<()> {
    timeout(Duration::from_secs(15), writer.write_all(bytes)).await??;
    manager
        .bytes
        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
    Ok(())
}
/// Natural completion seals the queue after the last tick. A writer already in
/// write_all finishes that batch before reading the remainder in FIFO order.
pub(super) async fn next_delivery<T>(
    rx: &mut mpsc::Receiver<T>,
    ended: &mut watch::Receiver<bool>,
) -> Option<T> {
    if !*ended.borrow() {
        tokio::select! {
            biased;
            _=ended.changed()=>{},
            value=rx.recv()=>return value,
        }
    }
    rx.close();
    rx.recv().await
}

pub(super) async fn close_clients<T: Send + 'static>(tasks: &mut JoinSet<T>, completed: bool) {
    if completed {
        let _ = timeout(Duration::from_secs(1), async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
    }
    tasks.shutdown().await;
}

struct Connected(Shared, usize, usize, u64);
#[derive(Debug, PartialEq, Eq)]
enum StreamExit {
    PeerEof,
    ReadFailure,
    WriteDrained,
    WriteFailure,
    Backpressure,
    PeerWatchClosed,
    RoomStopped,
    FinalWriteDrained,
    FinalWriteFailure,
}

impl StreamExit {
    fn read(result: &io::Result<()>) -> Self {
        match result {
            Ok(()) => Self::PeerEof,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Self::Backpressure,
            Err(_) => Self::ReadFailure,
        }
    }

    fn slow_watch(changed: bool) -> Self {
        if changed {
            Self::Backpressure
        } else {
            Self::PeerWatchClosed
        }
    }

    fn write(result: &io::Result<()>, final_flush: bool) -> Self {
        match (result.is_ok(), final_flush) {
            (true, false) => Self::WriteDrained,
            (false, false) => Self::WriteFailure,
            (true, true) => Self::FinalWriteDrained,
            (false, true) => Self::FinalWriteFailure,
        }
    }
}

impl Connected {
    fn finish(&self, reason: StreamExit, result: io::Result<()>) -> io::Result<()> {
        const TARGET: &str = "openhalcyon::game_stream";
        if tracing::enabled!(target: TARGET, tracing::Level::DEBUG) {
            let room = self.0.lock().unwrap();
            tracing::debug!(
                target: TARGET,
                room = %room.id,
                seat = self.1,
                channel = self.2,
                generation = self.3,
                current_generation = room.seats[self.1].peers[self.2]
                    .as_ref()
                    .is_some_and(|peer| peer.generation == self.3),
                phase = ?room.phase,
                tick = room.world.tick,
                ?reason,
                error_kind = ?result.as_ref().err().map(io::Error::kind),
                "authenticated game stream ended"
            );
        }
        result
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.lock().unwrap().detach(self.1, self.2, self.3);
    }
}
fn roster_identity(value: &str, players: &[Uuid]) -> Option<Uuid> {
    use halcyon_types::player_tag::{
        TRUNCATED_JWT_WINDOW_BYTES, extract_truncated_jwt_tag, player_truncation_tag,
    };
    if let Ok(id) = Uuid::parse_str(value) {
        return players.contains(&id).then_some(id);
    }
    // The client copies exactly 63 bytes from its issued token into RegisterPlayerUuid.
    // This discriminator only selects a seat in this previously admitted room.
    if value.len() != TRUNCATED_JWT_WINDOW_BYTES || !value.starts_with("eyJ") {
        return None;
    }
    let tag = extract_truncated_jwt_tag(value)?;
    let mut seats = players
        .iter()
        .copied()
        .filter(|id| !id.is_nil() && player_truncation_tag(*id) == tag);
    let id = seats.next()?;
    seats.next().is_none().then_some(id)
}

async fn connection(mut sock: TcpStream, room: Shared, manager: Rooms) -> io::Result<()> {
    let (mut admitted, mut handshake_stop, mut ended) = {
        let room = room.lock().unwrap();
        (
            room.admission_ready.subscribe(),
            room.stop.subscribe(),
            room.settled.subscribe(),
        )
    };
    let mut frames = FrameReader::new();
    let handshake = async {
        timeout(Duration::from_secs(10), admitted.wait_for(|ready| *ready))
            .await?
            .map_err(|_| bad("reservation closed"))?;
        sock.set_nodelay(true)?;
        let cipher = MatchCipher::new(&room.lock().unwrap().id.to_string());
        let uuid = timeout(Duration::from_secs(10), async {
            parse_hello(&frames.required(&mut sock).await?)?;
            acknowledge(&mut sock, &manager.0).await?;
            let msg = cipher.decode_owned(frames.required(&mut sock).await?.into())?;
            let Fields::PlayerUuid(s) = msg.fields()? else {
                return Err(bad("expected roster identification"));
            };
            roster_identity(s, &room.lock().unwrap().players)
                .ok_or_else(|| bad("invalid roster identification"))
        })
        .await??;
        Ok::<_, io::Error>((cipher, uuid))
    };
    let (cipher, uuid) = tokio::select! {
        biased;
        _=handshake_stop.wait_for(|done|*done)=>return Ok(()),
        result=handshake=>result?,
    };
    let (stalled, mut slow) = watch::channel(false);
    // Hold ~12.8s of 20 Hz gameplay batches so brief Android `onPause` interruptions
    // (3–5s NFC popup / notification shade) never overflow backpressure and drop the socket.
    let (tx, mut rx) = mpsc::channel(256);
    let mut replay_health = recording::health::ReplayHealth::default();
    let mut replay_locomotion = recording::locomotion::ReplayLocomotion::default();
    let replay_dir = manager.0.replay_directory.lock().unwrap().clone();
    let ((seat, ch, generation, initial), reserved, mut replay_root, mut opening, wire_buffs) = {
        let mut state = room.lock().unwrap();
        let connection = state
            .attach(uuid, tx.clone(), stalled)
            .ok_or(bad("unavailable seat"))?;
        let (seat, ch, generation, ref initial) = connection;
        let root = replay_dir.filter(|_| {
            seat == 0
                && (ch == 1 || state.legacy_aral() || state.solo_scene() || state.shared_scene())
        });
        // A data-channel attach can release the simulation immediately. Bind
        // the keyframe to its scene while still holding the same lock. A
        // slow socket write must not turn a tick-zero opening into a rejoin.
        let first = (root.is_some()
            && (ch == 1 || initial.iter().any(|m| m.is(Opcode::SceneSettings))))
        .then(|| recording::Opening::capture(&state, seat, initial));
        let reserved = state
            .wire_buff_instances
            .reserve_for(Viewer::Peer(generation), initial);
        (
            connection,
            reserved,
            root,
            first,
            state.wire_buff_instances.clone(),
        )
    };
    // Channel zero sends the scene during 046E/0471, possibly minutes
    // after the draft socket attached. The reader hands off exactly one
    // sample before it enqueues the matching scene in the same room lock.
    let (mut scene_tx, mut scene_rx) = (replay_root.is_some() && ch == 0 && opening.is_none())
        .then(tokio::sync::oneshot::channel::<recording::Opening>)
        .unzip();
    let mut recording = None;
    let connected = Connected(room.clone(), seat, ch, generation);
    let (mut rd, mut wr) = sock.into_split();
    let write_loop = async {
        let mut next = Some(Delivery::Private(initial).reserved_in(Some(reserved)));
        let mut bytes = Vec::new();
        let (
            mut waiting_for_scene,
            mut registration,
            aral_owner,
            mut draft_deliveries,
            mut blitz_inventory,
        ) = {
            let state = room.lock().unwrap();
            let solo = ch == 0 && state.solo_scene();
            let shared_control = ch == 0 && state.shared_scene();
            let actor = state.world.entities.view(seat);
            let slot = if (ch == 0 && state.legacy_aral()) || solo || shared_control {
                state.hero_slot(&actor)
            } else {
                None
            };
            let registration = slot.map(|slot| (wire_id(actor.id), slot));
            let aral_owner = if state.legacy_aral() {
                registration
            } else {
                None
            };
            let blitz_solo =
                solo && state.known_queue == Some(halcyon_types::KnownQueue::BlitzBotsSolo);
            let draft_deliveries = (blitz_solo && state.phase == crate::RoomPhase::HeroSelect)
                .then(draft_diagnostic::DraftDeliveries::default);
            let blitz_inventory = blitz_solo.then(recording::keyframe::BlitzInventory::default);
            (
                solo || shared_control,
                registration,
                aral_owner,
                draft_deliveries,
                blitz_inventory,
            )
        };
        let mut zones = zone_lifecycle::ZoneLifecycle::default();
        let mut aral_inventory_known = false;
        let mut data_header = ch == 1;
        while let Some(mut batch) = next {
            // The filters below replace the batch, not its reservations.
            let reserved = batch.reservation().cloned();
            if let Some((actor, slot)) = aral_owner
                && aral_inventory_known
                && batch.declares_actor(actor, slot)
                && let Some(filtered) =
                    aral_inventory::without_existing_baseline(batch.messages(), u32::from(actor))
            {
                batch = Delivery::Private(filtered).reserved_in(reserved.clone());
            }
            let settlement = batch
                .contains(crate::wire_opcode::EndMatch)
                .then(|| {
                    let state = room.lock().unwrap();
                    state.seats[seat].peers[ch]
                        .as_ref()
                        .filter(|peer| peer.generation == generation)
                        .and_then(|_| recording::keyframe::BlitzSettlement::capture(&state, seat))
                })
                .flatten();
            // The replay reconciles against its own checkpoint rather than this connection.
            let mut replay_terminal = None;
            if let Some(inventory) = &mut blitz_inventory
                && let Some(settlement) = &settlement
            {
                if recording.is_some() || replay_root.is_some() {
                    replay_terminal = Some(batch.messages().to_vec());
                }
                let mut terminal = batch.into_records();
                inventory.reconcile_terminal(&mut terminal, settlement);
                batch = Delivery::Private(terminal).reserved_in(reserved.clone());
            }
            if let Some(filtered) = zones.project_delivery(batch.messages()) {
                batch = Delivery::Private(filtered).reserved_in(reserved.clone());
            }
            let wire = batch.bytes(&cipher, &wire_buffs, &mut bytes)?;
            write(&mut wr, &manager.0, wire).await?;
            if let Some(inventory) = &mut blitz_inventory
                && settlement.is_none()
            {
                inventory.observe(batch.messages());
            }
            if let Some(observation) = draft_deliveries.as_mut() {
                if batch.contains(crate::wire_opcode::DraftLockHero)
                    || batch.contains(crate::wire_opcode::SceneSettings)
                {
                    draft_deliveries = None;
                } else if let Some(stage) = observation.observe(batch.messages()) {
                    let messages = batch.messages();
                    let opcodes = messages
                        .iter()
                        .filter(|m| !m.is(Opcode::DraftCatalogEntry))
                        .take(16)
                        .map(|m| m.opcode.into())
                        .collect();
                    let fingerprint = draft_diagnostic::fingerprint(messages);
                    room.lock().unwrap().event(
                        EventKind::Protocol,
                        "Draft batch written",
                        EventDetail::DraftDelivery {
                            seat,
                            generation,
                            stage,
                            opcodes,
                            message_count: messages.len(),
                            wire_bytes: wire.len(),
                            fingerprint,
                        },
                    );
                }
            }
            if let Some((actor, _)) = aral_owner {
                let actor = u32::from(actor);
                if batch
                    .messages()
                    .iter()
                    .any(|m| aral_inventory::affects_owner(m, actor))
                {
                    let mut state = room.lock().unwrap();
                    let seat = &mut state.seats[seat];
                    if seat.peers[ch]
                        .as_ref()
                        .is_some_and(|peer| peer.generation == generation)
                    {
                        aral_inventory::record_delivery(
                            &mut seat.aral_reorder_view,
                            actor,
                            batch.messages(),
                        );
                        aral_inventory_known = seat.aral_reorder_view.is_some();
                    }
                }
            }
            let opening_scene = ch == 0 && batch.contains(crate::wire_opcode::SceneSettings);
            let declared_actor =
                registration.is_some_and(|(actor, slot)| batch.declares_actor(actor, slot));
            if (waiting_for_scene && opening_scene)
                || data_header
                || declared_actor
                || (opening_scene && registration.is_some())
            {
                let mut state = room.lock().unwrap();
                let current_peer = state.seats[seat].peers[ch]
                    .as_ref()
                    .is_some_and(|p| p.generation == generation);
                if waiting_for_scene && opening_scene {
                    if current_peer {
                        state.seats[seat].scene_written = true;
                    }
                    waiting_for_scene = false;
                }
                let dead_reconnect =
                    opening_scene && registration.is_some() && state.world.entities.hp(seat) <= 0.;
                if data_header || declared_actor || dead_reconnect {
                    if current_peer {
                        if ch == 0 {
                            state.seats[seat].world_actor_written = true;
                        }
                        state.world_connected(seat, ch);
                    }
                    registration = None;
                    data_header = false;
                }
            }
            // Large initial catalogs are sent once. Keep steady-state buffers small.
            if bytes.capacity() > 32 * 1024 {
                bytes = Vec::new();
            }
            // A shared control connection becomes a world stream at the scene header.
            // Skip the private draft, including controls that later yield to a second socket.
            if replay_root.is_some()
                && (ch == 1 || batch.contains(crate::wire_opcode::SceneSettings))
            {
                if let Some(mut rx) = scene_rx.take() {
                    opening = rx.try_recv().ok();
                }
                let state = room.lock().unwrap();
                let participants = (0..state.picks.len())
                    .filter_map(|slot| {
                        let entity = state.world.entities.get_view(slot)?;
                        let pick = state.picks.get(slot)?;
                        Some(halcyon_protocol::ReplayParticipantSummary {
                            slot: u8::try_from(slot).ok()?,
                            team: entity.team,
                            hero: pick.name.clone(),
                            skin: pick.skin,
                            bot: entity.bot,
                        })
                    })
                    .collect();
                let metadata = recording::RecordingMetadata {
                    queue: state.queue.clone(),
                    started_at: state.created.to_rfc3339(),
                    participants,
                };
                recording = replay_root.take().map(|root| {
                    recording::Recorder::start_with_metadata(
                        root,
                        state.id,
                        generation,
                        opening
                            .as_ref()
                            .map_or(state.world.tick, |scene| scene.snapshot.tick),
                        state.replay_bytes.clone(),
                        metadata,
                    )
                    .with_effects(state.replay_effects.clone())
                    .with_wire_buffs(state.wire_buff_instances.clone())
                });
            }
            if let Some(recorder) = recording.as_mut() {
                let mut state = room.lock().unwrap();
                let mut first_batch = None;
                let first_snapshot = opening.take().map(|scene| {
                    first_batch = scene.records;
                    replay_health = scene.health;
                    replay_locomotion = scene.locomotion;
                    scene.snapshot
                });
                let tick = first_snapshot
                    .as_ref()
                    .map_or(state.world.tick, |snapshot| snapshot.tick);
                if state.seats[seat].peers[ch]
                    .as_ref()
                    .is_some_and(|peer| peer.generation == generation)
                {
                    let fallback;
                    let checkpoint = if let Some(snapshot) = &first_snapshot {
                        Some(snapshot)
                    } else if recorder.wants_checkpoint(tick) {
                        if let Some(snapshot) = state.replay_keyframe.as_ref().filter(|snapshot| {
                            !recorder.is_first_sample()
                                && snapshot.tick / recording::CHUNK_TICKS
                                    == tick / recording::CHUNK_TICKS
                        }) {
                            Some(snapshot)
                        } else {
                            fallback = recording::keyframe::Snapshot::capture(&state, seat, tick);
                            Some(&fallback)
                        }
                    } else {
                        None
                    };
                    let mut records = first_batch
                        .or(replay_terminal)
                        .unwrap_or_else(|| batch.into_records());
                    // Only refresh seekable chunk-boundary keyframes; live non-checkpoint ticks
                    // must record the exact live TCP stream without .vgr-only synthetic packets.
                    if first_snapshot.is_none() && checkpoint.is_some() {
                        replay_health.append(&state, seat, &mut records, true);
                        replay_locomotion.append(&state, seat, &mut records, true);
                    }
                    if let Err(reason) = recorder.record_scene_with_settlement(
                        tick,
                        records,
                        reserved,
                        checkpoint,
                        settlement.as_ref(),
                    ) {
                        tracing::warn!(room=%state.id, generation, tick, ?reason, "replay recorder stopped");
                        state.event(
                            EventKind::Protocol,
                            "Replay recorder stopped",
                            EventDetail::ReplayStopped {
                                generation,
                                tick,
                                reason,
                            },
                        );
                        recording = None;
                    }
                } else {
                    recording = None;
                }
            }
            next = next_delivery(&mut rx, &mut ended).await;
        }
        // The existing authorized whole-room termination has a native menu-exit
        // signal. Each socket receives only its own authenticated UUID.
        let force_menu = room.lock().unwrap().reason == Some(crate::RoomEndReason::AdminTerminated);
        if force_menu {
            bytes.clear();
            encode(&cipher, &[kick(uuid)], &mut bytes)?;
            write(&mut wr, &manager.0, &bytes).await?;
        }
        wr.shutdown().await
    };
    let read_loop = async {
        let mut budget = 0;
        let mut start = Instant::now();
        loop {
            let raw = timeout(
                Duration::from_secs(if ch == 0 { 600 } else { 90 }),
                frames.next(&mut rd),
            )
            .await??;
            let Some(raw) = raw else {
                return Ok(());
            };
            if start.elapsed() >= Duration::from_secs(1) {
                start = Instant::now();
                budget = 0;
            }
            budget += 1;
            if budget > 300 {
                return Err(bad("input rate exceeded"));
            }
            let m = cipher.decode_owned(raw.into())?;
            let mut state = room.lock().unwrap();
            let out = match state.phase {
                // ARAL keeps its authenticated connections open between the
                // crystal defeat or surrender and the final statistics report.
                crate::RoomPhase::Ending
                    if state.reason == Some(crate::RoomEndReason::Completed)
                        && !*state.stop.borrow()
                        && m.is(crate::Opcode::ClockSync)
                        && halcyon_protocol::ClockSyncBody::read_with_padding(&m.body)
                            .is_ok_and(|(clock, pad)| {
                                !pad.is_empty() && clock.seconds.is_finite() && clock.seconds >= 0.
                            }) =>
                {
                    vec![m]
                }
                crate::RoomPhase::Ending if state.accepts_gameplay_input() => {
                    state.receive(seat, ch, m)?
                }
                crate::RoomPhase::Ending | crate::RoomPhase::Ended => continue,
                _ => state.receive(seat, ch, m)?,
            };
            if !out.is_empty() {
                if scene_tx.is_some()
                    && out.iter().any(|m| m.is(Opcode::SceneSettings))
                    && let Some(sender) = scene_tx.take()
                {
                    let _ = sender.send(recording::Opening::capture(&state, seat, &out));
                }
                let reserved = state
                    .wire_buff_instances
                    .reserve_for(Viewer::Peer(generation), &out);
                tx.try_send(Delivery::Private(out).reserved_in(Some(reserved)))
                    .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "output queue full"))?;
            }
        }
    };
    tokio::pin!(write_loop);
    // Stop reading on normal completion so a late input/EOF cannot cancel a partial write.
    tokio::select! {
        biased;
        changed=slow.changed()=>return connected.finish(StreamExit::slow_watch(changed.is_ok()), Err(bad("output queue full"))),
        _=handshake_stop.wait_for(|done|*done)=>{},
        result=&mut write_loop=>return connected.finish(StreamExit::write(&result, false), result),
        result=read_loop=>return connected.finish(StreamExit::read(&result), result),
    }
    if !allows_final_flush(room.lock().unwrap().reason) {
        return connected.finish(StreamExit::RoomStopped, Ok(()));
    }
    tokio::select! {
        biased;
        changed=slow.changed()=>connected.finish(StreamExit::slow_watch(changed.is_ok()), Err(bad("output queue full"))),
        result=&mut write_loop=>connected.finish(StreamExit::write(&result, true), result),
    }
}
fn kick(player: Uuid) -> Message {
    let mut uuid = Uuid::encode_buffer();
    let player_uuid = halcyon_protocol::FixedAscii::<64>::from_str_trunc(
        player.hyphenated().encode_lower(&mut uuid),
    );
    // Native disconnect code zero requests an immediate return to menus.
    halcyon_protocol::KickPlayerBody {
        player_uuid: player_uuid.into(),
        disconnect_code: 0,
    }
    .encode()
}

fn allows_final_flush(reason: Option<RoomEndReason>) -> bool {
    matches!(
        reason,
        Some(RoomEndReason::Completed | RoomEndReason::Dodged | RoomEndReason::AdminTerminated)
    )
}

pub(crate) async fn serve(
    listener: TcpListener,
    room: Shared,
    mut stopped: watch::Receiver<bool>,
    manager: &Rooms,
) {
    let mut tasks = JoinSet::new();
    let mut tick = time::interval(Duration::from_millis(1000 / halcyon_sim::TICK_HZ));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Burst);
    loop {
        tokio::select! {
            _=stopped.changed()=>break,
            scheduled=tick.tick()=>{
                {
                    let wake = time::Instant::now();
                    let mut state = room.lock().unwrap();
                    let locked = time::Instant::now();
                    let before = state.world.tick;
                    state.tick();
                    if state.world.tick != before {
                        state.latency.observe(scheduled, wake, locked, time::Instant::now());
                    }
                }
                // Share the runtime with sockets and other rooms between catch-up ticks.
                if scheduled.elapsed()>=tick.period(){tokio::task::yield_now().await;}

            },
            res=listener.accept()=>match res{
                Ok((sock,_)) if tasks.len()<64=>{tasks.spawn(connection(sock,room.clone(),manager.clone()));}
                Ok(_)=>{}
                Err(e)=>{tracing::warn!(%e,"game listener closed");break}
            },
            Some(_)=tasks.join_next(),if !tasks.is_empty()=>{}
        }
    }
    drop(listener);
    let final_flush = allows_final_flush(room.lock().unwrap().reason);
    // Commit match settlement before closing client sockets so immediate CE polls see PostMatch.
    manager.finished(&room).await;
    room.lock().unwrap().settled.send_replace(true);
    close_clients(&mut tasks, final_flush).await;
}

#[cfg(test)]
mod micro_trace_tests;
#[cfg(test)]
mod sync_equivalence_tests;
#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
