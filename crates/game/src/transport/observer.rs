use super::{acknowledge, close_clients, next_delivery, write};
use crate::abilities::hero_wire::{AralFrame, contacts};
use crate::host::manager::{Rooms, Shared};
use crate::modes::{aral, fold_blitz, scene};
use crate::replication::{
    Batch, hero_progress,
    messages::{self, snapshot, wire_id},
    npc_attack, npc_projectile, result_frames,
    slots::{point_move, tower_aggro},
    wire_buffs::{SharedWireBuffInstances, Viewer},
};
use crate::room::Room;
use crate::{Message, Opcode, RoomEndReason};
use halcyon_protocol::{
    Fields, MatchCipher, PauseCommand, SpectatorTimelineControl, WorldClockBody, parse_hello,
};
use halcyon_sim::{ActorShieldState, Event};
use halcyon_sim::{CombatEvent, ItemEvent, LifecycleEvent, ProgressionEvent};
use halcyon_types::{HostError, HostResult, SpectatorExit};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc, watch},
    time::{self, timeout},
};
use uuid::Uuid;

pub(crate) const MAX_SPECTATOR_HISTORY_FRAMES: usize = 2400;
pub(crate) const MAX_SPECTATOR_HISTORY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct SpectatorFrame {
    pub(crate) seq: u64,
    pub(crate) tick: u64,
    pub(crate) seconds: f32,
    pub(crate) batch: Batch,
    pub(crate) bytes_estimate: usize,
}

pub(crate) struct SpectatorHistory {
    pub(crate) frames: VecDeque<SpectatorFrame>,
    pub(crate) total_bytes: usize,
    pub(crate) next_seq: u64,
    pub(crate) read_cursor: u64,
    pub(crate) paused: bool,
    pub(crate) speed: f32,
    pub(crate) replaying_past: bool,
    pub(crate) seek_pending: bool,
    pub(crate) control_epoch: u64,
    /// Sends collected for one combined flush, see [`Room::hold_observers`].
    held: Option<Batch>,
}

impl Default for SpectatorHistory {
    fn default() -> Self {
        Self {
            held: None,
            frames: VecDeque::new(),
            total_bytes: 0,
            next_seq: 0,
            read_cursor: 0,
            paused: false,
            speed: 1.0,
            replaying_past: false,
            seek_pending: false,
            control_epoch: 0,
        }
    }
}

impl SpectatorHistory {
    pub(crate) fn push(&mut self, tick: u64, seconds: f32, batch: Batch) -> Option<u64> {
        if batch.is_empty() {
            return None;
        }
        let bytes_estimate: usize = batch.iter().map(|m| 2 + m.body.len()).sum();
        if bytes_estimate > MAX_SPECTATOR_HISTORY_BYTES {
            return None;
        }
        while self.frames.len() >= MAX_SPECTATOR_HISTORY_FRAMES
            || self.total_bytes.saturating_add(bytes_estimate) > MAX_SPECTATOR_HISTORY_BYTES
        {
            let Some(oldest) = self.frames.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(oldest.bytes_estimate);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes_estimate);
        self.frames.push_back(SpectatorFrame {
            seq,
            tick,
            seconds,
            batch,
            bytes_estimate,
        });
        Some(seq)
    }

    pub(crate) fn oldest_seq(&self) -> Option<u64> {
        self.frames.front().map(|f| f.seq)
    }

    pub(crate) fn frame_at_or_after_seq(&self, seq: u64) -> Option<SpectatorFrame> {
        let front = self.frames.front()?;
        let effective = seq.max(front.seq);
        let offset = usize::try_from(effective.checked_sub(front.seq)?).ok()?;
        self.frames.get(offset).cloned()
    }

    pub(crate) fn seek_to_tick(&mut self, target_tick: u64) -> Option<SpectatorFrame> {
        let target = self
            .frames
            .iter()
            .find(|frame| frame.tick >= target_tick)
            .or_else(|| self.frames.back())?
            .clone();
        self.read_cursor = target.seq;
        self.replaying_past = true;
        self.seek_pending = true;
        Some(target)
    }

    pub(crate) fn apply_timeline_control(&mut self, control: SpectatorTimelineControl) -> bool {
        let changed = match control {
            SpectatorTimelineControl::Pause(body) => match body.command() {
                PauseCommand::Resume => {
                    self.paused = false;
                    true
                }
                PauseCommand::Pause => {
                    self.paused = true;
                    true
                }
                PauseCommand::Unknown(_) => false,
            },
            SpectatorTimelineControl::Speed(body) => {
                if let Some(speed) = body.validated_spectator_speed() {
                    self.speed = speed;
                    if (speed - 1.0).abs() >= f32::EPSILON && self.read_cursor < self.next_seq {
                        self.replaying_past = true;
                    }
                    true
                } else {
                    false
                }
            }
            SpectatorTimelineControl::Seek(body) => {
                if let Some(target_tick) = body.resolve_tick(halcyon_sim::TICK_HZ) {
                    self.seek_to_tick(target_tick).is_some()
                } else {
                    false
                }
            }
        };
        if changed {
            self.control_epoch = self.control_epoch.wrapping_add(1);
        }
        changed
    }
}

pub(crate) struct Observer {
    view: tower_aggro::View,
    shields: HashMap<u32, ActorShieldState>,
    scene: Option<tower_aggro::ObserverScene>,
    exit: Option<SpectatorExit>,
    viewer: Uuid,
    address: String,
    stop: watch::Sender<bool>,
    pub(crate) live: Option<mpsc::Sender<Batch>>,
    pub(crate) history: Arc<Mutex<SpectatorHistory>>,
    pub(crate) notify: Arc<Notify>,
    wire_buffs: SharedWireBuffInstances,
    expires: Instant,
}

enum Projection<'a> {
    Spawn {
        actor: u32,
        fallback: Message,
        shields: ActorShieldState,
    },
    FinishShields,
    ShieldImpact(&'a Event),
    ShieldDelta(u32, ActorShieldState),
    AbilityUpdate(crate::abilities::hero_wire::impact_update::Update),
    Contact(contacts::Projection<'a>),
    Movement(&'a crate::replication::motion::Change),
    RetirePath(u32),
    Attack(&'a npc_attack::Release),
    Ammo(u32, halcyon_sim::CaineAmmo),
    TauntStarted(u32, crate::replication::mirror::TauntStart),
    TauntInterrupted(u32, u32),
    DeferredLegacyCast(Vec<(Uuid, Batch)>),
}

/// Capture ordinary records before the seat pass consumes shared state.
/// Keep projections attached to their offsets until late reactions (such
/// as the interrupted charge) have been resolved for this same frame.
pub(crate) struct ObserverFrame<'a> {
    plan: &'a contacts::Plan<'a>,
    releases: &'a npc_attack::Releases,
    announcements: &'a aral::announcements::TickAnnouncements,
    out: Batch,
    projections: Vec<(usize, Projection<'a>)>,
}

/// Combat and ability projections can arrive in separate sends. Match the
/// victim's update order even for marks that survive death. New applications
/// after death must still precede their own updates.
fn order_lethal_updates(batch: &mut [Message]) {
    for i in 0..batch.len() {
        let update = &batch[i];
        let key = match update.known_opcode() {
            Some(Opcode::ModifyBuffDuration) => {
                update.buff_mutation().map(|b| (b.target, b.instance))
            }
            Some(Opcode::ModifyBuffStack) => update.buff_stack().map(|b| (b.target, b.instance)),
            _ => None,
        };
        let Some((target, instance)) = key else {
            continue;
        };
        let Some(death) = batch[..i].iter().rposition(|m| {
            m.is(Opcode::ActorDeath)
                && halcyon_protocol::DeathBody::read_body(&m.body).is_ok_and(|d| d.victim == target)
        }) else {
            continue;
        };
        if !batch[death + 1..i].iter().any(|m| {
            matches!(m.fields(), Ok(Fields::BuffApplication(b))
                if (b.prefix.target, b.prefix.instance) == (target, instance))
        }) {
            batch[death..=i].rotate_right(1);
        }
    }
}

impl Observer {
    fn uses_live_view(&self, world: &halcyon_sim::World) -> bool {
        self.scene.is_some() || world.is_5v5_enabled()
    }

    pub(crate) fn buff_anchors(&self) -> impl Iterator<Item = (u32, u32)> {
        self.view.bonesaw.anchors()
    }

    // Both the opening inventory and direct item grants precede the
    // combat stream. Count only the rows addressed to this observer,
    // including Crucible's recipient and snapshots without a native scene.
    fn observe_shields(&mut self, batch: &[Message]) {
        use halcyon_protocol::{ActorResource, HeroSpawnBody, ResourceChange};
        for message in batch {
            // A hero declaration replaces both balances.
            if message.is(Opcode::HeroSpawn) {
                if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&message.body)
                    && let Some(actor) = spawn.actor.checked_sub(u32::from(wire_id(0)))
                {
                    self.shields.insert(
                        actor,
                        ActorShieldState {
                            barrier: spawn.barrier,
                            fortified_health: spawn.fortified_health,
                        },
                    );
                }
                continue;
            }
            let Some(row) = ResourceChange::read(message) else {
                continue;
            };
            let Some(actor) = row.actor.checked_sub(u32::from(wire_id(0))) else {
                continue;
            };
            let balance = match row.resource() {
                ActorResource::Barrier => &mut self.shields.entry(actor).or_default().barrier,
                ActorResource::FortifiedHealth => {
                    &mut self.shields.entry(actor).or_default().fortified_health
                }
                _ => continue,
            };
            *balance = if row.set_mode == 0 {
                (*balance + row.value).max(0.)
            } else {
                row.value
            };
        }
    }

    fn change_shields(&mut self, out: &mut Batch, actor: u32, current: ActorShieldState) {
        let previous = self.shields.get(&actor).copied().unwrap_or_default();
        if previous != current {
            messages::append_shield_delta(out, actor, previous, current);
            self.shields.insert(actor, current);
        }
    }

    pub(crate) fn project_and_send(
        &mut self,
        tick: u64,
        project: impl FnOnce(&mut crate::replication::mirror::ClientActorMirror) -> Batch,
    ) -> bool {
        if self.live.is_none() {
            return true;
        }
        let batch = project(&mut self.view.mirror);
        self.record_and_send(tick, batch)
    }

    fn record_and_send(&self, tick: u64, batch: Batch) -> bool {
        if batch.is_empty() {
            return true;
        }
        if let Some(held) = &mut self.history.lock().unwrap().held {
            held.extend(batch);
            return true;
        }
        let Some(tx) = &self.live else {
            return true;
        };
        self.wire_buffs.set_tick(tick);
        let reserved = self
            .wire_buffs
            .reserve_for(Viewer::Observer(self.viewer), &batch);
        let Ok(wire) = reserved.rewritten(&batch) else {
            self.stop.send_replace(true);
            return false;
        };
        let seconds = tick as f32 / halcyon_sim::TICK_HZ as f32;
        self.history
            .lock()
            .unwrap()
            .push(tick, seconds, wire.into_owned());
        self.notify.notify_one();
        if tx.try_send(batch).is_err() {
            self.stop.send_replace(true);
            return false;
        }
        true
    }
}
impl Rooms {
    pub(crate) fn observe(&self, id: Uuid, viewer: Uuid) -> HostResult<(String, Uuid)> {
        self.observe_with_exit(id, viewer, None)
    }
    pub(crate) fn observe_with_exit(
        &self,
        id: Uuid,
        viewer: Uuid,
        exit: Option<SpectatorExit>,
    ) -> HostResult<(String, Uuid)> {
        let room = self.room(id).ok_or(HostError::HostUnavailable)?;
        let mut r = room.lock().unwrap();
        if r.phase != crate::RoomPhase::Running || r.players.contains(&viewer) {
            return Err(HostError::Conflict("room unavailable for spectating"));
        }
        if let Some((grant, observer)) = r.observers.iter_mut().find(|(_, o)| o.viewer == viewer) {
            if exit.is_some() {
                observer.exit = exit;
            }
            return Ok((observer.address.clone(), *grant));
        }
        if r.observers.len() >= 16 {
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
        let (stop, mut revoked) = watch::channel(false);
        let mut ended = r.stop.subscribe();
        let wire_buffs = r.wire_buff_instances.clone();
        r.observers.insert(
            grant,
            Observer {
                wire_buffs,
                view: Default::default(),
                shields: Default::default(),
                scene: None,
                exit,
                viewer,
                address: address.clone(),
                stop,
                live: None,
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        drop(r);
        let m = self.clone();
        rt.spawn(async move {
            // A dedicated endpoint accepts one active read-only stream per grant.
            let mut clients = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _=ended.changed()=>break,
                    _=revoked.changed()=>break,
                    res=listener.accept()=>match res{
                        Ok((sock,_)) if clients.len()<4=>{clients.spawn(client(sock,room.clone(),m.clone(),grant));},
                        Ok(_)=>{},Err(_)=>break,
                    },
                    Some(_)=clients.join_next(),if !clients.is_empty()=>{},
                }
            }
            drop(listener);
        let completed = room.lock().unwrap().reason == Some(RoomEndReason::Completed);
        let mut settled = room.lock().unwrap().settled.subscribe();
        tokio::select! {
            biased;
            _=revoked.wait_for(|cancel|*cancel)=>{},
            _=async {
                if completed {
                    let _ = settled.wait_for(|done| *done).await;
                }
                close_clients(&mut clients,completed).await;
            }=>{},
        }
        // Dropping the JoinSet also cancels clients when explicitly revoked.
    });
        Ok((address, grant))
    }
    pub(crate) fn revoke_observer(&self, id: Uuid, grant: Uuid) -> HostResult<()> {
        if let Some(r) = self.room(id)
            && let Some(o) = r.lock().unwrap().observers.remove(&grant)
        {
            o.stop.send_replace(true);
        }
        Ok(())
    }
}
struct Attached(Shared, Uuid);
impl Drop for Attached {
    fn drop(&mut self) {
        if let Some(o) = self.0.lock().unwrap().observers.get_mut(&self.1) {
            o.live = None;
            o.expires = Instant::now() + Duration::from_secs(60);
        }
    }
}
async fn client(
    mut socket: TcpStream,
    room: Shared,
    manager: Rooms,
    grant: Uuid,
) -> io::Result<()> {
    let (cipher, mut handshake_stop, mut ended) = {
        let room = room.lock().unwrap();
        (
            MatchCipher::new(&room.id.to_string()),
            room.stop.subscribe(),
            room.settled.subscribe(),
        )
    };
    let mut frames = halcyon_protocol::async_frame::FrameReader::new();
    let handshake = timeout(Duration::from_secs(10), async {
        parse_hello(&frames.required(&mut socket).await?)?;
        acknowledge(&mut socket, &manager.0).await?;
        let m = cipher.decode_owned(frames.required(&mut socket).await?.into())?;
        if !matches!(m.fields()?,Fields::PlayerUuid(s) if Uuid::parse_str(s)==Ok(grant)) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok::<_, io::Error>(())
    });
    tokio::select! {
        biased;
        _=handshake_stop.wait_for(|done|*done)=>return Ok(()),
        result=handshake=>result??,
    }
    // Hold ~12.8s of 20 Hz gameplay batches so observer pauses never overflow backpressure.
    let (tx, mut rx) = mpsc::channel(256);
    let (initial, initial_tick, history, notify, mut revoked) = {
        let mut r = room.lock().unwrap();
        if r.phase != crate::RoomPhase::Running {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let o = r
            .observers
            .get_mut(&grant)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        if o.live.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let revoked = o.stop.subscribe();
        let viewer = o.viewer;
        let mut b = vec![r.observer_snapshot()];
        let mut scene = tower_aggro::ObserverScene::new(&r);
        if scene.is_some() {
            // Seat-scoped setters address player-info actors, including defeated heroes.
            b.extend(scene::players(&r).map(|mut info| {
                messages::redact_player_info(&mut info.body);
                info
            }));
        }
        let (declarations, statuses) = r.spawn_declarations(None);
        b.extend(declarations);
        if matches!(scene, Some(tower_aggro::ObserverScene::Aral(_))) {
            b.extend(aral::shop::keepers().map(|(_, message)| message));
        }
        b.extend(r.absent_players());
        let mut view = tower_aggro::View::default();
        if let Some(scene) = &mut scene {
            scene.prepare(
                &r.world,
                &r.picks,
                r.data.as_deref(),
                &mut view,
                &mut b,
                false,
            );
        } else {
            // Fixed slots in the opening also identify both ends of a restored lock.
            view.declarations_at(&b, r.world.tick);
        }
        view.restore_emotes(&b);
        statuses.append_registered(&r.world, &r.ability_wire, &mut view, &mut b);
        r.ability_wire.resume_sight(&r.world, &view, None, &mut b);
        if matches!(scene, Some(tower_aggro::ObserverScene::Aral(_))) {
            view.observer_guard_links(&r.world, &mut b);
            aral::shop::PublicIcons::capture(&r).attach(&mut view, &mut b);
        } else {
            r.solo_structure_snapshot.append(&mut b);
        }
        // Restore the live ramp handle, stacks and both additive layers
        // after registering the tower, before the next contact or reset.
        if r.world.is_aral_lane() || r.world.is_5v5_enabled() {
            crate::replication::aral_towers::resume(&r.world, &view, &|id| view.knows(id), &mut b);
        }
        if let Some(tower_aggro::ObserverScene::Solo(slots)) = &mut scene {
            scene::rise_shop::declare(
                r.known_queue,
                &r.world,
                slots,
                &mut view,
                &mut b,
                scene::rise_shop::KeeperPhase::Snapshot,
            );
            r.ability_wire.append_inara_spectator(&view, &mut b);
        }
        r.ability_wire
            .resume_children(&r.world, &view, None, &mut b);
        r.ability_wire
            .resume_skye(r.world.tick, &|id| view.knows(id), &mut b);
        r.ability_wire
            .resume_lance_strafing(r.world.tick, &|id| view.knows(id), &mut b);
        let added = r
            .ability_wire
            .append_observer_frames(&r.world, &view, &mut b);
        if added > 0 {
            view.restore_scene(&r.world, &b[b.len() - added..]);
        }
        for reboot in crate::abilities::legacy::reboot::Resume::capture(&r.world, None) {
            reboot.append(&mut b);
        }
        r.ability_wire
            .append_scout_devices(&r.world, &view, None, &mut b);
        view.mirror.observe_child_lifecycle(&b);
        let tick = r.world.tick;
        r.wire_buff_instances.set_tick(tick);
        r.wire_buff_instances
            .reserve_for(Viewer::Observer(viewer), &b)
            .rewrite(&mut b)?;
        let o = r.observers.get_mut(&grant).unwrap();
        o.shields.clear();
        o.observe_shields(&b);
        o.live = Some(tx);
        o.scene = scene;
        o.view = view;
        let history = o.history.clone();
        let notify = o.notify.clone();
        {
            let mut hist = history.lock().unwrap();
            let seconds = tick as f32 / halcyon_sim::TICK_HZ as f32;
            if let Some(seq) = hist.push(tick, seconds, b.clone()) {
                hist.read_cursor = seq + 1;
            }
            hist.paused = false;
            hist.replaying_past = false;
            hist.seek_pending = false;
        }
        (b, tick, history, notify, revoked)
    };
    let _attached = Attached(room.clone(), grant);
    let (mut rd, mut wr) = socket.into_split();
    let outgoing_history = history.clone();
    let outgoing_notify = notify.clone();
    let outgoing = async {
        let mut bytes = Vec::new();
        let mut zones = super::zone_lifecycle::ZoneLifecycle::default();
        for m in zones.messages(&initial) {
            cipher.encode_into(m, &mut bytes)?;
        }
        write(&mut wr, &manager.0, &bytes).await?;
        let mut last_replayed_time = Some(initial_tick as f32 / halcyon_sim::TICK_HZ as f32);
        let mut rx_closed = false;

        'outgoing: loop {
            while rx.try_recv().is_ok() {}
            let (
                paused,
                speed,
                replaying_past,
                seek_pending,
                control_epoch,
                frame_opt,
                has_caught_up,
            ) = {
                let mut hist = outgoing_history.lock().unwrap();
                let seek_pending = std::mem::take(&mut hist.seek_pending);
                if let Some(oldest) = hist.oldest_seq()
                    && hist.read_cursor < oldest
                {
                    hist.read_cursor = oldest;
                }
                let caught_up = hist.read_cursor >= hist.next_seq;
                if caught_up && !seek_pending {
                    hist.replaying_past = false;
                }
                let frame_opt = if hist.paused && !seek_pending {
                    None
                } else {
                    hist.frame_at_or_after_seq(hist.read_cursor)
                };
                (
                    hist.paused,
                    hist.speed,
                    hist.replaying_past,
                    seek_pending,
                    hist.control_epoch,
                    frame_opt,
                    caught_up,
                )
            };

            if seek_pending && let Some(frame) = frame_opt {
                {
                    let mut hist = outgoing_history.lock().unwrap();
                    if !hist.seek_pending {
                        hist.read_cursor = frame.seq.saturating_add(1);
                    }
                }
                last_replayed_time = Some(frame.seconds);
                bytes.clear();
                if !frame.batch.iter().any(|m| m.is(Opcode::SyncWorldClock)) {
                    let clock = WorldClockBody {
                        seconds: frame.seconds,
                    }
                    .encode();
                    cipher.encode_into(&clock, &mut bytes)?;
                }
                for m in zones.messages(&frame.batch) {
                    cipher.encode_into(m, &mut bytes)?;
                }
                write(&mut wr, &manager.0, &bytes).await?;
                continue;
            }

            if paused || has_caught_up || frame_opt.is_none() {
                if !paused && has_caught_up && rx_closed {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = outgoing_notify.notified() => {}
                    delivery = next_delivery(&mut rx, &mut ended), if !rx_closed => {
                        if delivery.is_none() {
                            rx_closed = true;
                        }
                    }
                }
                continue;
            }

            let Some(frame) = frame_opt else {
                continue;
            };
            if replaying_past && let Some(prev_time) = last_replayed_time {
                let dt = f64::from((frame.seconds - prev_time).max(0.0));
                if dt > 0.0 {
                    let delay = Duration::from_secs_f64(dt / f64::from(speed));
                    let sleep = time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            biased;
                            _ = outgoing_notify.notified() => {
                                let hist = outgoing_history.lock().unwrap();
                                if hist.paused
                                    || hist.seek_pending
                                    || hist.control_epoch != control_epoch
                                {
                                    continue 'outgoing;
                                }
                            }
                            delivery = next_delivery(&mut rx, &mut ended), if !rx_closed => {
                                if delivery.is_none() {
                                    rx_closed = true;
                                } else {
                                    while rx.try_recv().is_ok() {}
                                }
                            }
                            _ = &mut sleep => break,
                        }
                    }
                }
            }
            {
                let mut hist = outgoing_history.lock().unwrap();
                if hist.paused || hist.seek_pending || hist.control_epoch != control_epoch {
                    continue 'outgoing;
                }
                hist.read_cursor = frame.seq.saturating_add(1);
                if hist.read_cursor >= hist.next_seq {
                    hist.replaying_past = false;
                }
            }
            last_replayed_time = Some(frame.seconds);
            bytes.clear();
            for m in zones.messages(&frame.batch) {
                cipher.encode_into(m, &mut bytes)?;
            }
            write(&mut wr, &manager.0, &bytes).await?;
        }
        wr.shutdown().await
    };
    let incoming = async {
        let mut start = Instant::now();
        let mut count = 0;
        loop {
            if start.elapsed() >= Duration::from_secs(1) {
                start = Instant::now();
                count = 0;
            }
            count += 1;
            if count > 300 {
                return Err(io::ErrorKind::InvalidData.into());
            }

            let Some(mut raw) = frames.next(&mut rd).await? else {
                return Ok(());
            };
            let (opcode, body) = cipher.decrypt_in_place(&mut raw)?;
            // Every valid encrypted frame contains at least six body bytes, enough for
            // the clock float. Neither a heartbeat nor a clock changes observer state.
            if matches!(
                Opcode::try_from(opcode),
                Ok(Opcode::ClockSync | Opcode::ServerHelloAck)
            ) {
                continue;
            }
            if Message::is_spectator_exit_frame(opcode, body) {
                // Handshake already bound this socket to this grant. Keep the room
                // lock out of the home transaction. A transient write error retains
                // the grant and ordinary reconnect grace.
                let exit = room
                    .lock()
                    .unwrap()
                    .observers
                    .get(&grant)
                    .and_then(|o| o.exit.clone());
                if let Some(exit) = exit {
                    tokio::task::spawn_blocking(move || exit(grant))
                        .await
                        .map_err(io::Error::other)?
                        .map_err(io::Error::other)?;
                }
                let id = room.lock().unwrap().id;
                manager
                    .revoke_observer(id, grant)
                    .map_err(io::Error::other)?;
                return Ok(());
            }
            if let Ok(Some(control)) = SpectatorTimelineControl::decode(opcode, body) {
                // Timeline controls only modify this spectator's history cursor/playback state.
                // Never route to Room::receive or World::command.
                if history.lock().unwrap().apply_timeline_control(control) {
                    notify.notify_one();
                }
                continue;
            }
            // No route from this socket to Room::receive or World::command.
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    };
    tokio::pin!(outgoing);
    tokio::select! {
        biased;
        _=revoked.wait_for(|cancel|*cancel)=>return Ok(()),
        _=handshake_stop.wait_for(|done|*done)=>{},
        r=&mut outgoing=>return r,
        r=incoming=>return r,
    }
    if room.lock().unwrap().reason != Some(crate::RoomEndReason::Completed) {
        return Ok(());
    }
    tokio::select! {biased; _=revoked.wait_for(|cancel|*cancel)=>Ok(()),r=&mut outgoing=>r}
}
impl Room {
    fn observer_snapshot(&self) -> Message {
        if self.legacy_aral() {
            return aral::roster(self, 0., true);
        }
        // Observer rosters must not disclose the UUIDs used by player admission.
        let mut m = snapshot(&self.world, &self.players, &self.picks);
        if let Ok(mut roster) = halcyon_protocol::DraftRosterBody::read_body(&m.body) {
            roster.redact_identities(self.players.len());
            let _ = roster.write_body(&mut m.body);
        }
        m
    }
    #[cfg(test)]
    pub(crate) fn tick_observers(&mut self, events: &[Event]) {
        let parities = vec![false; events.len()];
        let reveals = self.next_attack_reveals(events);
        let announcements = self.aral_announcements.prepare(&self.world, events);
        let plan = contacts::Plan::prepare(self, events);
        let releases = npc_attack::Releases::prepare(self, &plan, &parities, &reveals);
        if let Some(frame) = self.prepare_observers(&plan, &releases, &announcements) {
            let aral = self
                .legacy_aral()
                .then(|| AralFrame::new(self, &plan, Default::default()));
            self.publish_observer_frame(frame, aral.as_ref());
        }
    }

    pub(crate) fn prepare_observers<'a>(
        &mut self,
        plan: &'a contacts::Plan<'_>,
        releases: &'a npc_attack::Releases,
        announcements: &'a aral::announcements::TickAnnouncements,
    ) -> Option<ObserverFrame<'a>> {
        self.observers.retain(|_, o| {
            if o.live.is_none() && Instant::now() >= o.expires {
                o.stop.send_replace(true);
                false
            } else {
                true
            }
        });
        if !self.observers.values().any(|o| o.live.is_some()) {
            return None;
        }
        let mut out = vec![];
        let mut recall_cleanup = Vec::new();
        let events = plan.events();
        let mut projections = Vec::new();
        if events.iter().any(|event| {
            matches!(event, Event::Combat(CombatEvent::BuffUpdated { target, .. })
                if events.iter().any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if id == target)))
        }) {
            self.hold_observers();
        }
        let aral = self.legacy_aral();
        let postgame = result_frames::lost_crystal(&self.world);
        let spawned = |actor| {
            events
                .iter()
                .any(|e| matches!(e,Event::Lifecycle(LifecycleEvent::Spawn{id}) if *id==actor))
        };
        let mut target_feedback = None;
        for step in plan.iter() {
            let (ev_idx, ev) = match step {
                contacts::Step::Event(index, event) => (index, event),
                contacts::Step::Project(action) => {
                    projections.push((out.len(), Projection::Contact(action)));
                    continue;
                }
            };
            if aral && !self.ability_wire.deferred_legacy_casts.is_empty() {
                for deferred in &self.ability_wire.deferred_legacy_casts {
                    if deferred.event_index == ev_idx && !deferred.observer_batches.is_empty() {
                        projections.push((
                            out.len(),
                            Projection::DeferredLegacyCast(deferred.observer_batches.clone()),
                        ));
                    }
                }
            }
            if aral
                && let Some(update) = crate::abilities::hero_wire::impact_update::update(
                    &self.world,
                    &self.ability_wire,
                    ev,
                )
            {
                projections.push((out.len(), Projection::AbilityUpdate(update)));
                continue;
            }
            if let Some(release) = releases.get(ev_idx) {
                projections.push((out.len(), Projection::Attack(release)));
                continue;
            }
            result_frames::append_postgame(&mut out, ev, postgame, aral);
            if let Event::Objective(halcyon_sim::ObjectiveEvent::RiverEffect {
                actor,
                effect,
                cancel,
            }) = *ev
            {
                crate::replication::rise_map::append_river(
                    &mut out,
                    actor,
                    effect,
                    cancel,
                    self.world.tick,
                    false,
                );
                continue;
            }
            if let Event::Objective(halcyon_sim::ObjectiveEvent::CaptainEffect { actor, effect }) =
                *ev
            {
                out.push(crate::replication::captain::apply(
                    actor,
                    effect,
                    self.world.tick,
                    false,
                ));
                continue;
            }
            if let Event::Objective(halcyon_sim::ObjectiveEvent::AceEffect {
                actor,
                effect,
                change,
            }) = *ev
            {
                if !spawned(actor) {
                    crate::replication::ace::append(&mut out, actor, effect, change);
                }
                continue;
            }
            if let Event::Objective(halcyon_sim::ObjectiveEvent::TreantReward {
                actor,
                source,
                change,
            }) = *ev
            {
                if !spawned(actor) {
                    crate::replication::treant_reward::append(
                        &mut out,
                        actor,
                        source,
                        change,
                        |out, current| {
                            projections.push((out.len(), Projection::ShieldDelta(actor, current)));
                        },
                    );
                }
                continue;
            }
            if let Event::Item(item) = ev
                && let Some((actor, updates)) =
                    crate::modes::aral::inventory::equipment::progress(&self.world, item)
            {
                if !spawned(actor) {
                    crate::replication::impact::TargetFeedback::equipment(
                        target_feedback.take(),
                        &mut out,
                        ev_idx,
                        item,
                        updates,
                    );
                }
                continue;
            }
            if let Some((id, message)) =
                hero_progress::secondary_update(&self.world, self.known_queue, ev)
            {
                if !spawned(id) {
                    out.push(message);
                    if let Some(play) = plan.stamina_play(ev_idx) {
                        if play.stops_walk {
                            projections.push((out.len(), Projection::RetirePath(id)));
                        }
                        out.extend_from_slice(&play.messages);
                    }
                }
                continue;
            }
            if hero_progress::append(&self.world, &mut out, ev, |id| !spawned(id)) {
                continue;
            }
            match *ev {
                Event::Combat(
                    CombatEvent::CaineAmmo { actor, .. } | CombatEvent::BaptisteReap { actor, .. },
                ) if spawned(actor) => {}
                Event::Combat(CombatEvent::CaineAmmo { actor, change }) => {
                    projections.push((out.len(), Projection::Ammo(actor, change)));
                }
                Event::Combat(
                    CombatEvent::ForcedMove { .. }
                    | CombatEvent::ForcedMoveRedirected { .. }
                    | CombatEvent::ForcedMoveInterrupted { .. },
                ) => {
                    if let Some(change) = plan.movement(ev_idx) {
                        projections.push((out.len(), Projection::Movement(change)));
                    }
                }
                Event::Combat(CombatEvent::AttackSwingCancelled { source, .. }) => {
                    let alt_swing = !self
                        .attack_swing_parity
                        .get(&source)
                        .copied()
                        .unwrap_or(true);
                    let aa_override = self.ability_wire.swing_selector(source);
                    if let Some(cancel) =
                        npc_attack::cancel_swing(&self.world, source, alt_swing, aa_override)
                    {
                        out.push(cancel);
                    }
                }
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor, stat, delta, ..
                }) => {
                    if !spawned(actor)
                        && delta.is_finite()
                        && delta.abs() > 1e-4
                        && !matches!(
                            stat,
                            halcyon_sim::NativeItemStat::MoveSpeedFlat
                                | halcyon_sim::NativeItemStat::MoveSpeedAmplifier
                        )
                    {
                        let wire_actor = u32::from(wire_id(actor));
                        if wire_actor != u32::from(u16::MAX) {
                            out.extend(crate::replication::rise_map::power_increment(
                                &self.world,
                                wire_actor,
                                stat,
                                delta,
                            ));
                            out.push(messages::modifier(wire_actor, stat, delta));
                        }
                    }
                }
                Event::Combat(CombatEvent::AttackSwingStarted { .. }) => {}
                Event::Lifecycle(LifecycleEvent::RecallStarted { id, duration_ticks }) => {
                    projections.push((out.len(), Projection::RetirePath(id)));
                    if let Some(idx) = self.world.entities.gameplay_index(id) {
                        let pos = self.world.entities.position(idx);
                        let type_id = self.world.entities[idx].type_id;
                        out.push(point_move::stop(&self.world, id, pos));
                        crate::replication::mirror::encode_recall_started_cast_and_buffs(
                            id,
                            type_id,
                            duration_ticks,
                            &mut out,
                        );
                    }
                }
                Event::Lifecycle(LifecycleEvent::EmoteTauntStarted {
                    id,
                    application,
                    starts_voice_cooldown,
                    was_moving,
                }) => {
                    if let Some(start) = crate::replication::mirror::TauntStart::new(
                        &self.world,
                        id,
                        application,
                        starts_voice_cooldown,
                        was_moving,
                    ) {
                        projections.push((out.len(), Projection::TauntStarted(id, start)));
                    }
                }
                Event::Lifecycle(LifecycleEvent::EmoteTauntInterrupted { id, application }) => {
                    projections.push((out.len(), Projection::TauntInterrupted(id, application)));
                }
                Event::Lifecycle(LifecycleEvent::RecallInterrupted { id }) => {
                    crate::replication::mirror::encode_recall_cancel_buffs(id, &mut out);
                }
                Event::Lifecycle(LifecycleEvent::RecallComplete { id, position }) => {
                    let height = crate::replication::messages::spawn_stage_height(
                        &self.world,
                        position,
                        0.0,
                    );
                    recall_cleanup.extend(crate::replication::mirror::encode_recall_complete(
                        self.known_queue,
                        id,
                        position,
                        height,
                        &mut out,
                    ));
                }
                Event::Lifecycle(LifecycleEvent::Move { id, position }) => {
                    if plan
                        .movement(ev_idx + 1)
                        .and_then(|m| m.departure(id, position))
                        .is_none()
                    {
                        out.push(Message::position(wire_id(id), position.x, position.y));
                    }
                }
                Event::Lifecycle(LifecycleEvent::Respawn { id, position }) => {
                    out.push(messages::actor_respawn(
                        &self.world,
                        self.known_queue,
                        id,
                        position,
                    ));
                    plan.after_respawn(ev_idx, &mut out);
                }
                Event::Lifecycle(LifecycleEvent::Spawn { id }) => {
                    if fold_blitz::is_managed(self.known_queue)
                        && let Some(index) = self
                            .world
                            .entities
                            .iter()
                            .position(|a| a.id == id && a.kind != halcyon_sim::Kind::Hero)
                    {
                        if let Some(declaration) =
                            fold_blitz::allocate_declaration(self, index, false, true)
                        {
                            fold_blitz::append_unit_declaration(
                                &self.world,
                                self.world.entities.view(index),
                                declaration,
                                true,
                                &mut out,
                            );
                        }
                        continue;
                    }
                    if let Some(e) = self.world.entities.iter_views().find(|e| e.id == id) {
                        let decl = point_move::full_spawn(
                            &self.world,
                            e,
                            &self.picks,
                            self.data.as_deref(),
                            aral,
                        );
                        projections.push((
                            out.len(),
                            Projection::Spawn {
                                actor: id,
                                shields: e.shield_state(),
                                fallback: crate::room::populate_hero_spawn(self, e, decl),
                            },
                        ));
                        messages::append_hero_snapshot(&mut out, &self.world, e);
                    }
                }
                Event::Item(ItemEvent::Purchase(ref receipt)) => {
                    let respawned = spawned(receipt.actor);
                    if aral && respawned {
                        continue;
                    }
                    messages::append_purchase(&mut out, &self.world, receipt, !respawned);
                }
                Event::Progression(ProgressionEvent::GoldAward { id, amount, reward }) => {
                    if aral && spawned(id) {
                        continue;
                    }
                    out.push(hero_progress::reward_change(
                        id,
                        amount as f32,
                        halcyon_protocol::ActorResource::SpendableGold,
                        reward,
                    ));
                }
                _ => {
                    if matches!(
                        ev,
                        Event::Combat(CombatEvent::Damage {
                            presentation: Some(_),
                            ..
                        }) | Event::Item(ItemEvent::FlaskPulse {
                            shields: Some(_),
                            ..
                        }) | Event::HeroAbility(
                            halcyon_sim::HeroAbilityEvent::ReimFortified { .. }
                        )
                    ) {
                        projections.push((out.len(), Projection::ShieldImpact(ev)));
                    }
                    let start = out.len();
                    messages::append_combat(&mut out, &self.world, ev, |_| true);
                    if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *ev {
                        projections.push((out.len(), Projection::RetirePath(id)));
                        aral::death::append_presentation(
                            &self.world,
                            &self.dead_actors,
                            id,
                            &mut out,
                            start,
                        );
                    }
                    target_feedback = self.ability_wire.append_idris_lockout(
                        &self.world,
                        ev,
                        ev_idx,
                        &mut out,
                        start,
                    );
                }
            }
        }
        out.extend(recall_cleanup);
        projections.push((out.len(), Projection::FinishShields));
        if self.world.tick.is_multiple_of(20) {
            out.push(self.observer_snapshot());
        }
        Some(ObserverFrame {
            plan,
            releases,
            announcements,
            out,
            projections,
        })
    }

    pub(crate) fn publish_observer_frame(
        &mut self,
        frame: ObserverFrame<'_>,
        reactions: Option<&AralFrame<'_>>,
    ) {
        let ObserverFrame {
            plan,
            releases,
            announcements,
            out,
            projections,
        } = frame;
        let events = plan.events();
        let aral = reactions.is_some();
        let legacy_aral = self.legacy_aral();
        let empty = aral::stun::Interruptions::default();
        let interruptions = reactions.map_or(&empty, AralFrame::interruptions);
        let tick = self.world.tick;
        self.observers.retain(|&grant, o| {
            if o.live.is_none() {
                return true;
            }
            let mut batch =
                contacts::interleave(&out, &projections, |projection, out| match *projection {
                    Projection::ShieldImpact(event) => {
                        messages::prepare_shield_impact(out, &mut o.shields, event, |_| true);
                    }
                    Projection::ShieldDelta(actor, current) => {
                        o.change_shields(out, actor, current)
                    }
                    Projection::AbilityUpdate(ref update) => {
                        if o.view.knows(update.source) {
                            update.append(o.shields.entry(update.source).or_default(), out);
                        }
                    }
                    Projection::FinishShields => {
                        for actor in self
                            .world
                            .entities
                            .iter_views()
                            .filter(|actor| actor.hp() > 0.)
                        {
                            o.change_shields(out, actor.id, actor.shield_state());
                        }
                        // Death clears the balance locally, without a negative row.
                        o.shields.retain(|&id, shield| {
                            *shield != ActorShieldState::default()
                                && self.world.entities.gameplay_index(id).is_some_and(|i| {
                                    self.world.entities.hp(i) > 0.
                                        && self.world.entities.lifecycle(i).alive
                                })
                        });
                    }
                    Projection::Spawn {
                        actor,
                        shields,
                        ref fallback,
                    } => {
                        o.shields.insert(actor, shields);
                        if let Some(scene) = o.scene.as_mut() {
                            if let Some(declaration) = scene.declaration(
                                &self.world,
                                &self.picks,
                                self.data.as_deref(),
                                actor,
                                true,
                            ) {
                                o.view
                                    .declarations_at(std::slice::from_ref(&declaration), tick);
                                out.push(declaration);
                            }
                        } else {
                            out.push(fallback.clone());
                        }
                    }
                    Projection::Contact(action) => {
                        let scene = if action.requires_guard_scene() {
                            matches!(o.scene, Some(tower_aggro::ObserverScene::Aral(_)))
                        } else {
                            o.scene.is_some()
                        };
                        action.observe(&mut o.view, scene, interruptions, out);
                    }
                    Projection::Movement(change) => {
                        change.deliver_observer(&mut o.view, o.scene.is_some(), out)
                    }
                    Projection::RetirePath(id) => {
                        o.view.movement.remove(id);
                    }
                    Projection::TauntStarted(id, ref start) => {
                        if o.scene.is_none() || o.view.knows(id) {
                            start.deliver(&self.world, &mut o.view, out);
                            out.extend(start.messages.iter().cloned());
                        }
                    }
                    Projection::TauntInterrupted(id, application) => {
                        crate::replication::mirror::interrupt_taunt(
                            &mut o.view,
                            id,
                            application,
                            out,
                        );
                    }
                    Projection::Attack(release) => {
                        let view = o.uses_live_view(&self.world).then_some(&o.view);
                        release.observe(&self.world, view, out);
                    }
                    Projection::Ammo(actor, change) => {
                        crate::replication::caine::deliver(
                            &mut o.view,
                            &self.world,
                            actor,
                            change,
                            out,
                        );
                    }
                    Projection::DeferredLegacyCast(ref batches) => {
                        for (observer_grant, messages) in batches {
                            if *observer_grant == grant {
                                out.extend(messages.iter().cloned());
                            }
                        }
                    }
                });
            if let Some(reactions) = reactions {
                if o.scene.is_some() {
                    aral::stun::finish_observer(
                        &self.world,
                        plan,
                        &mut o.view,
                        interruptions,
                        &mut batch,
                    );
                }
                crate::abilities::hero_wire::lorelai::place_snaps(
                    &self.ability_wire,
                    &o.view,
                    &mut batch,
                );
                crate::abilities::hero_wire::lorelai::place_waterwall(
                    &self.world,
                    events,
                    &mut batch,
                    |id| o.view.knows(id),
                );
                reactions
                    .contacts
                    .place(None, &mut batch, |id| o.view.knows(id));
                crate::abilities::hero_wire::lance::place_guards(
                    &self.world,
                    events,
                    &mut batch,
                    |id| o.view.knows(id),
                );
                crate::abilities::hero_wire::ardan_vanguard::place(
                    &self.world,
                    &self.ability_wire,
                    events,
                    &mut batch,
                    &o.view,
                    None,
                    |id| o.view.knows(id),
                );
                crate::abilities::hero_wire::ylva::place_fangs(events, None, &mut batch);
                crate::abilities::hero_wire::ylva::place_mines(
                    &self.ability_wire,
                    &mut batch,
                    &o.view,
                    None,
                    |id| o.view.knows(id),
                );
            }
            if legacy_aral
                || self.world.is_5v5_enabled()
                || fold_blitz::is_managed(self.known_queue)
            {
                for ev in events {
                    if let Event::Combat(
                        CombatEvent::CastStarted { source, .. } | CombatEvent::Cast { source, .. },
                    ) = *ev
                    {
                        o.view.movement.record_cast(source, self.world.tick);
                    }
                }
                // Planar corrections alone never update a spectator's height.
                // Project the same hero paths and three-dimensional stops as a seat.
                point_move::append_observer_movement(&self.world, &mut o.view, &mut batch);
            }
            if self.world.is_aral_lane() {
                aral::item_debuffs::sync(&self.world, &mut o.view, |_| true, &mut batch);
            }
            announcements.append_to(&mut batch);
            if let Some(scene) = &mut o.scene {
                scene.finish(&self.world, &mut o.view, &mut batch, |id| {
                    projections
                        .iter()
                        .any(|(_, p)| matches!(p, Projection::Spawn{actor,..} if *actor == id))
                });
                crate::replication::aral_towers::append(&self.world, &o.view, &mut batch);
                if let tower_aggro::ObserverScene::Solo(slots) = scene {
                    scene::rise_shop::declare(
                        self.known_queue,
                        &self.world,
                        slots,
                        &mut o.view,
                        &mut batch,
                        scene::rise_shop::KeeperPhase::Live,
                    );
                }
            } else if self.world.is_5v5_enabled() || fold_blitz::is_managed(self.known_queue) {
                o.view.declarations_at(&batch, tick);
            }
            let mut stopped_actors = std::collections::HashSet::new();
            batch.retain(|m| {
                if m.is(Opcode::StopActor)
                    && let Ok(stop) = halcyon_protocol::StopActorBody::read_body(&m.body)
                {
                    if o.scene.is_some()
                        && let Some(id) = stop.actor.checked_sub(u32::from(wire_id(0)))
                        && !o.view.knows(id)
                    {
                        return false;
                    }
                    if !aral {
                        return stopped_actors.insert(stop.actor);
                    }
                    return true;
                }
                if aral
                    && o.scene.is_some()
                    && m.is(Opcode::PlayPointAbility)
                    && let Ok(play) = halcyon_protocol::PlayPointAbilityBody::read_body(&m.body)
                    && let Some(id) = play.actor.checked_sub(u32::from(wire_id(0)))
                    && self.world.actor_uses_stamina(id)
                {
                    return o.view.knows(id);
                }
                if o.scene.is_some()
                    && let Some(resource) = halcyon_protocol::ResourceChange::read(m)
                    && resource.index == halcyon_protocol::ActorResource::SecondaryResource.raw()
                    && let Some(id) = resource.actor.checked_sub(u32::from(wire_id(0)))
                    && self.world.actor_secondary_resource(id).is_some()
                {
                    return o.view.knows(id);
                }
                true
            });
            releases.finish(|actor| o.scene.is_none() || o.view.knows(actor), &mut batch);
            o.record_and_send(tick, batch)
        });
    }
    /// Project a batch against every live observer (whether or not it uses a native scene view),
    /// coalescing into a single `record_and_send` per observer per tick.
    pub(crate) fn project_all_observers(
        &mut self,
        project: impl Fn(Option<&mut tower_aggro::View>) -> Option<Batch>,
    ) {
        self.project_observer_views(|view, live| project(live.then_some(view)));
    }

    /// Collect per-observer projected batches without sending immediately (used
    /// when a legacy ARAL cast must be spliced after a same-tick `LevelUp`).
    pub(crate) fn collect_observer_projections(
        &self,
        project: impl Fn(&tower_aggro::View) -> Option<Batch>,
    ) -> Vec<(Uuid, Batch)> {
        let mut collected = Vec::new();
        for (&grant, observer) in &self.observers {
            if observer.live.is_some()
                && let Some(batch) = project(&observer.view)
            {
                collected.push((grant, batch));
            }
        }
        collected
    }

    /// Even observers without a live scene have the slots declared in their opening.
    pub(crate) fn project_observer_views(
        &mut self,
        project: impl Fn(&mut tower_aggro::View, bool) -> Option<Batch>,
    ) {
        let tick = self.world.tick;
        self.observers.retain(|_, observer| {
            if observer.live.is_some() {
                let live = observer.uses_live_view(&self.world);
                if let Some(batch) = project(&mut observer.view, live) {
                    return observer.record_and_send(tick, batch);
                }
            }
            true
        });
    }
    /// Project a native batch against each connected observer's own active scene.
    /// Projectors may update registration state only after those checks succeed.
    pub(crate) fn project_observer_scenes(
        &mut self,
        project: impl Fn(&mut tower_aggro::View) -> Option<Batch>,
    ) {
        let tick = self.world.tick;
        self.observers.retain(|_, observer| {
            if observer.live.is_some()
                && observer.scene.is_some()
                && let Some(batch) = project(&mut observer.view)
            {
                return observer.record_and_send(tick, batch);
            }
            true
        });
    }
    /// Collect this tick's remaining sends, so that records produced by
    /// separate passes can be ordered together like a seat's single flush.
    pub(crate) fn hold_observers(&mut self) {
        for observer in self.observers.values() {
            if observer.live.is_some() {
                let mut history = observer.history.lock().unwrap();
                history.held.get_or_insert_default();
            }
        }
    }
    pub(crate) fn release_observers(&mut self, order: impl Fn(&mut [Message])) {
        let tick = self.world.tick;
        self.observers.retain(|_, observer| {
            let held = observer.history.lock().unwrap().held.take();
            let Some(mut batch) = held else {
                return true;
            };
            order(&mut batch);
            order_lethal_updates(&mut batch);
            observer.record_and_send(tick, batch)
        });
    }
    /// Like [`Self::project_observer_scenes`], but a held observer's
    /// projector can place its records within the pending batch.
    pub(crate) fn splice_observer_scenes(
        &mut self,
        splice: impl Fn(&tower_aggro::View, &mut Batch),
    ) {
        let tick = self.world.tick;
        self.observers.retain(|_, observer| {
            if observer.live.is_none() || observer.scene.is_none() {
                return true;
            }
            if let Some(held) = &mut observer.history.lock().unwrap().held {
                splice(&observer.view, held);
                return true;
            }
            let mut batch = Batch::new();
            splice(&observer.view, &mut batch);
            observer.record_and_send(tick, batch)
        });
    }
    pub(crate) fn publish_observer_item(
        &mut self,
        actor: u32,
        batch: &[Message],
        mut deferred: Option<&mut Vec<(Uuid, Batch)>>,
        eligible: impl Fn(&mut tower_aggro::View) -> bool,
    ) {
        let tick = self.world.tick;
        self.observers.retain(|&grant, observer| {
            if observer.live.is_none()
                || observer.scene.is_none()
                || !observer.view.knows(actor)
                || !eligible(&mut observer.view)
            {
                return true;
            }
            // Like seats, reserve same-tick purchases before combat, but
            // send the activation only after its inventory grant.
            observer.observe_shields(batch);
            if let Some(pending) = &mut deferred {
                pending.push((grant, batch.to_vec()));
                return true;
            }
            observer.record_and_send(tick, batch.to_vec())
        });
    }

    pub(crate) fn publish_deferred_items(&mut self, pending: Vec<(Uuid, Batch)>) {
        for (grant, batch) in pending {
            if let Some(o) = self.observers.get(&grant)
                && !o.record_and_send(self.world.tick, batch)
            {
                self.observers.remove(&grant);
            }
        }
    }

    pub(crate) fn publish_observer_actor(&mut self, actor: u32, batch: &[Message]) {
        self.publish_observer_actors(&[actor], batch);
    }
    pub(crate) fn publish_observer_actors(&mut self, actors: &[u32], batch: &[Message]) {
        let tick = self.world.tick;
        self.project_observer_scenes(|view| {
            if !actors.iter().all(|&actor| view.knows(actor)) {
                return None;
            }
            view.mirror.observe_batch(batch, tick);
            for message in batch {
                if let Some(motion) = message.forced_move()
                    && let Some(actor) = motion.actor.checked_sub(u32::from(wire_id(0)))
                {
                    view.movement.remove(actor);
                } else if message.is(Opcode::StopActor)
                    && let Ok((body, _)) =
                        halcyon_protocol::StopActorBody::read_with_padding(&message.body)
                    && let Some(actor) = body.actor.checked_sub(u32::from(wire_id(0)))
                {
                    view.movement.remove(actor);
                }
            }
            Some(batch.to_vec())
        });
    }
    pub(crate) fn death_observers(&self) -> Vec<mpsc::WeakSender<Batch>> {
        self.observers
            .values()
            .filter_map(|o| o.live.as_ref().map(mpsc::Sender::downgrade))
            .collect()
    }
    pub(crate) fn publish_witnessed_death(
        &mut self,
        observed: &[mpsc::WeakSender<Batch>],
        retired_actor: Option<u32>,
        project: impl Fn(Option<&tower_aggro::View>) -> Batch,
    ) {
        let tick = self.world.tick;
        self.observers.retain(|_, o| {
            if let Some(tx) = &o.live
                && observed
                    .iter()
                    .any(|prior| prior.upgrade().is_some_and(|old| old.same_channel(tx)))
            {
                let out = project(o.scene.is_some().then_some(&o.view));
                o.view.mirror.observe_child_lifecycle(&out);
                if let Some(scene) = &mut o.scene {
                    scene.release(&out);
                    // Releasing the allocator slot does not revoke the
                    // actor's registration for subsequent targeted updates.
                    if let Some(id) = retired_actor {
                        o.view.release_effect(id);
                    }
                }
                return o.record_and_send(tick, out);
            }
            true
        });
    }
    pub(crate) fn publish_observer_projectiles(&mut self, shots: &[npc_projectile::Shot]) {
        self.project_observer_views(|view, live| {
            let batch = if live {
                npc_projectile::batch(shots, view, |_| true)
            } else {
                // A bare observer knows the hero but has no projectile slots.
                shots
                    .iter()
                    .filter_map(|shot| shot.energy_debit(view))
                    .collect()
            };
            (!batch.is_empty()).then_some(batch)
        });
    }
    pub(crate) fn publish_observers(&mut self, out: &[Message]) {
        let tick = self.world.tick;
        self.observers
            .retain(|_, o| o.record_and_send(tick, out.to_vec()));
    }
}

#[cfg(test)]
#[path = "observer_tests.rs"]
mod tests;

#[cfg(test)]
mod aral_snapshot_tests {
    use super::*;
    use crate::replication::aral_towers::tests::ramp_changes;
    use crate::transport::sync_equivalence_tests::aral_room_with_heroes;
    use halcyon_protocol::{BuffDefinition, EntitySpawnBody};
    use halcyon_sim::{Position, TICK_HZ, TurretEffect};

    const TOWER: u32 = 2015;

    // ff8a37e1 #29589..29601. A peer joining immediately before the
    // transaction learns Idris's path from the direct scene response.
    #[tokio::test]
    async fn direct_ally_snapshot_binds_the_idris_path_before_the_upgrade() {
        use crate::transport::sync_equivalence_tests::Client;
        use halcyon_protocol::{BuyItemBody, ConfirmSceneOwnerBody, ItemAction, ce::KnownQueue};

        let (rooms, room) = aral_room_with_heroes(
            0x5eed_0000,
            ["Idris", "Alpha", "Lyra", "Lorelai", "Varya", "Lance"],
        );
        let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room.clone());
        let direct = |r: &mut Room, seat: usize, channel, request| {
            let generation = r.seats[seat].peers[0].as_ref().unwrap().generation;
            let batch = r.receive(seat, channel, request).unwrap();
            r.wire_buff_instances
                .reserve_for(Viewer::Peer(generation), &batch)
                .rewritten(&batch)
                .unwrap()
                .into_owned()
        };
        let buy = |item| BuyItemBody { actor: 1500, item }.encode();
        room.lock().unwrap().world.entities.set_gold(0, 50000);
        for item in [477, 459, 459, 459, 459, 494, 512] {
            direct(&mut room.lock().unwrap(), 0, 1, buy(item));
            client.step(&[]);
        }
        room.lock()
            .unwrap()
            .world
            .practice_add_levels(1, 1)
            .unwrap();
        direct(
            &mut room.lock().unwrap(),
            0,
            1,
            ItemAction::Activate {
                instance: 2007,
                suffix: &[],
            }
            .to_message()
            .unwrap(),
        );
        client.step(&[]);
        let mut r = room.lock().unwrap();
        let player = r.players[2];
        let (tx, mut rx) = mpsc::channel(64);
        let (seat, channel, generation, initial) =
            r.attach(player, tx, watch::channel(false).0).unwrap();
        r.wire_buff_instances
            .reserve_for(Viewer::Peer(generation), &initial);
        direct(
            &mut r,
            seat,
            channel,
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        );
        let scene = direct(
            &mut r,
            seat,
            channel,
            ConfirmSceneOwnerBody {
                actor: 1502,
                flag: 1,
            }
            .encode_padded(),
        );
        let path = |batch: &[Message]| {
            batch
                .iter()
                .find_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b)
                        if b.prefix.target == 1500
                            && b.prefix.definition
                                == BuffDefinition::IdrisPerkCrystalPath.as_raw() =>
                    {
                        Some(b.prefix.instance)
                    }
                    _ => None,
                })
                .unwrap()
        };
        let old = path(&scene);
        direct(
            &mut r,
            seat,
            channel,
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        );
        r.seats[seat].world_actor_written = true;
        r.world_connected(seat, channel);
        while rx.try_recv().is_ok() {}
        r.world.practice_add_levels(1, 2).unwrap();
        let owner = direct(&mut r, 0, 1, buy(509));
        let delivery = rx.try_recv().unwrap();
        let ally = delivery
            .reservation()
            .unwrap()
            .rewritten(delivery.messages())
            .unwrap();
        assert_eq!(ally.as_ref(), owner);
        assert_eq!(owner.len(), 12);
        assert!(owner[3].is(Opcode::CancelBuff));
        assert_eq!(owner[3].buff_mutation().unwrap().instance, old);
        assert_ne!(path(&owner), old);

        // The same transaction may be the first public view of the path.
        // Its prerequisite must be identical to the joining ally's actual
        // scene pair, followed by the entire unmodified owner receipt.
        let late = r
            .wire_buff_instances
            .reserve_for(Viewer::Observer(Uuid::new_v4()), delivery.messages())
            .rewritten(delivery.messages())
            .unwrap();
        let start = scene
            .iter()
            .position(|m| {
                matches!(
                    m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance == old
                )
            })
            .unwrap();
        assert_eq!(late[..2], scene[start..start + 2]);
        assert_eq!(late[2..], owner);
    }

    #[test]
    fn observer_update_does_not_cross_a_new_grant_or_an_unrelated_death() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffStack;

        let grant =
            apply_buff(1500, 1503, 7995, BuffDefinition::BlackfeatherHeartThrob, 4.).unwrap();
        let stack = BuffStack {
            target: 1500,
            instance: 7995,
            count: 2,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let other = Message::actor_death(1502, 1503);
        let victim = Message::actor_death(1500, 1503);
        for mut rows in [
            vec![other.clone(), stack.clone()],
            vec![victim.clone(), grant, stack.clone()],
        ] {
            let before = rows.clone();
            order_lethal_updates(&mut rows);
            assert_eq!(rows, before);
        }
        let mut rows = [other.clone(), victim.clone(), stack.clone()];
        order_lethal_updates(&mut rows);
        assert_eq!(rows, [other, stack, victim]);
    }

    #[tokio::test]
    async fn connected_observer_finishes_existing_marks_before_actor_death() {
        use crate::transport::sync_equivalence_tests::Client;
        use halcyon_protocol::{BuffChange, ce::KnownQueue::CasualAral};
        use halcyon_sim::{AbilitySlot, CastTarget, Command};

        use BuffDefinition::{BlackfeatherHeartThrob, FortressBleeding, KrulSpectralSmiteDebuff};
        for (hero, mark, tick, logical, wire, duration) in [
            (
                "Blackfeather",
                BlackfeatherHeartThrob,
                706,
                4194601,
                7028,
                7.,
            ),
            ("Fortress", FortressBleeding, 712, 4194609, 7028, 5.),
            ("Hero009", KrulSpectralSmiteDebuff, 706, 4194607, 7029, 4.),
        ] {
            let (rooms, room) = aral_room_with_heroes(
                0x5eed_0000,
                ["Baptiste", hero, "Ardan", "Lance", "Lyra", "Ringo"],
            );
            {
                let mut r = room.lock().unwrap();
                r.world.tick = 700;
                for i in 0..6 {
                    r.world.entities[i].bot = false;
                    r.world.entities.set_position(i, Position { x: 9., y: 0. });
                }
                r.world.entities.set_position(0, Position::default());
                r.world.entities.set_position(1, Position { x: 1.5, y: 0. });
                r.world.entities.set_ability_ranks(1, [1, 1, 1]);
            }
            let mut seat = Client::from_room(CasualAral, rooms.clone(), room.clone());
            seat.step(&[]);
            let command = if hero == "Fortress" {
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                }
            } else {
                Command::Attack(1)
            };
            seat.step(&[(2, command)]);
            for _ in 702..tick {
                seat.step(&[]);
            }
            let id = {
                let mut r = room.lock().unwrap();
                r.tutorial_paused = true;
                r.id
            };
            let (_socket, history) = rooms.attach_test_spectator(id).await;
            {
                let mut r = room.lock().unwrap();
                r.tutorial_paused = false;
                let mut events = r.world.apply_true_damage(1, 50_000.);
                events.insert(
                    0,
                    CombatEvent::BuffUpdated {
                        target: 1,
                        instance: logical,
                        remaining_seconds: Some(duration),
                        stacks: Some(2),
                    }
                    .into(),
                );
                r.tick_with_command_events(events);
            }
            let history = history.lock().unwrap();
            assert!(history.frames[0].batch.iter().any(|m| matches!(m.fields(),
                Ok(Fields::BuffApplication(app)) if (app.prefix.target, app.prefix.instance, app.prefix.definition) == (1500, wire, mark.as_raw()))));
            let rows: Vec<_> = history
                .frames
                .iter()
                .filter(|f| f.tick == tick + 1)
                .flat_map(|f| &f.batch)
                .collect();
            let death = rows
                .iter()
                .position(|m| **m == Message::actor_death(1500, u32::MAX))
                .unwrap();
            assert!(rows[death - 1].is(Opcode::ModifyBuffStack));
            let stack = rows[death - 1].buff_stack().unwrap();
            assert_eq!((stack.target, stack.instance, stack.count), (1500, wire, 2));
            let hit = if hero == "Fortress" {
                let refresh = rows[death - 2].buff_mutation().unwrap();
                assert_eq!(
                    (refresh.target, refresh.instance, refresh.change),
                    (1500, wire, BuffChange::Duration(duration))
                );
                death - 3
            } else {
                death - 2
            };
            assert_eq!(
                halcyon_protocol::ImpactBody::read_body(&rows[hit].body)
                    .unwrap()
                    .target,
                1500
            );
        }
    }

    async fn opening(rooms: &Rooms, id: Uuid) -> Batch {
        let (_socket, history) = rooms.attach_test_spectator(id).await;
        history.lock().unwrap().frames[0].batch.clone()
    }

    #[tokio::test]
    async fn late_spectator_gets_the_six_opening_icons_in_declaration_order() {
        use crate::transport::sync_equivalence_tests::Client;
        let (rooms, room) = aral_room_with_heroes(
            0x5eed_0000,
            ["Idris", "Alpha", "Lyra", "Lorelai", "Varya", "Lance"],
        );
        let mut seat = Client::from_room(
            halcyon_protocol::ce::KnownQueue::CasualAral,
            rooms.clone(),
            room,
        );
        for _ in 0..200 {
            seat.step(&[]);
        }
        let id = {
            let mut room = seat.room.lock().unwrap();
            room.tutorial_paused = true;
            assert_eq!(room.world.tick, 200);
            room.id
        };
        let batch = opening(&rooms, id).await;
        let mut icons = Vec::new();
        for (i, message) in batch.iter().enumerate() {
            if let Ok(Fields::BuffApplication(app)) = message.fields()
                && app.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw()
            {
                let p = app.prefix;
                assert!(message.is(Opcode::ApplyBuffExtended));
                assert_eq!(p.duration_bits, 0xbc00);
                let extra = app.extras.unwrap();
                assert_eq!((extra.stacks, extra.words), (1, [0; 4]));
                if p.source != p.target {
                    assert!(batch[..i].iter().any(|row| {
                        row.is(Opcode::EntitySpawn)
                            && EntitySpawnBody::read_body(&row.body)
                                .is_ok_and(|b| b.actor == p.source)
                    }));
                }
                icons.push((p.target, p.source, p.instance));
            }
        }
        // ff8a37e1 server rows 633..685. The keeper recipients depend
        // on team placement (8033dd36 #794..842 has this pad layout).
        assert_eq!(
            icons,
            [
                (1505, 2008, 7005),
                (1504, 1504, 7017),
                (1503, 1503, 7026),
                (1502, 2000, 7032),
                (1501, 1501, 7045),
                (1500, 1500, 7056),
            ]
        );
    }

    fn ramps(batch: &[Message]) -> Vec<(usize, u32, f32, u16)> {
        batch
            .iter()
            .enumerate()
            .filter_map(|(i, m)| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == TOWER
                        && b.prefix.definition == BuffDefinition::TurretDamageAmp.as_raw() =>
                {
                    assert_eq!(b.prefix.source, TOWER);
                    Some((
                        i,
                        b.prefix.instance,
                        b.prefix.duration(),
                        b.extras.unwrap().stacks,
                    ))
                }
                _ => None,
            })
            .collect()
    }

    fn ramped_room() -> (Rooms, Shared, Uuid, u32, u32) {
        // ff8a37e1 #9351..9354: one contact adds 0.625 to attributes 13 and 14.
        let (rooms, shared) =
            aral_room_with_heroes(193, ["Lance", "Baptiste", "Ardan", "Gwen", "Lyra", "Ringo"]);
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        room.world.tick = 35 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: 15.06, y: 1.93 });
        for _ in 0..2 * TICK_HZ {
            room.world.step();
            for (tower, change) in room.world.active_turret_effects() {
                if u32::from(wire_id(tower)) == TOWER
                    && let TurretEffect::Amplify {
                        instance,
                        ticks,
                        stacks,
                        ..
                    } = change
                {
                    assert_eq!((ticks, stacks), (4 * TICK_HZ, 1));
                    return (
                        rooms,
                        shared.clone(),
                        room.id,
                        tower,
                        instance + u32::from(wire_id(0)),
                    );
                }
            }
        }
        panic!("no turret contact");
    }

    #[tokio::test]
    async fn late_aral_observer_restores_the_remaining_ramp_until_its_deadline() {
        let (rooms, room, id, _, instance) = ramped_room();
        room.lock().unwrap().world.tick += TICK_HZ;
        let batch = opening(&rooms, id).await;
        let declaration = batch
            .iter()
            .position(|m| {
                m.is(Opcode::EntitySpawn)
                    && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(b, _)| b.actor == TOWER)
            })
            .unwrap();
        let grants = ramps(&batch);
        let &[(index, handle, remaining, stacks)] = grants.as_slice() else {
            panic!("expected one ramp, got {grants:?}");
        };
        assert!(declaration < index);
        assert_eq!((handle, remaining, stacks), (instance, 3., 1));
        assert_eq!(ramp_changes(&batch, TOWER), [(13, 0.625), (14, 0.625)]);

        room.lock().unwrap().world.tick += 3 * TICK_HZ;
        let expired = opening(&rooms, id).await;
        assert!(ramps(&expired).is_empty());
        assert!(ramp_changes(&expired, TOWER).is_empty());
    }

    #[tokio::test]
    async fn late_aral_observer_omits_the_ramp_after_tower_death() {
        let (rooms, room, id, tower, _) = ramped_room();
        {
            let mut room = room.lock().unwrap();
            room.world.apply_true_damage(tower, 100000.);
            let i = room.world.entities.gameplay_index(tower).unwrap();
            assert_eq!(room.world.entities.hp(i), 0.);
        }
        let batch = opening(&rooms, id).await;
        assert!(ramps(&batch).is_empty());
        assert!(ramp_changes(&batch, TOWER).is_empty());
    }
}
