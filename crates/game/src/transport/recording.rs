//! First-human scene recording. The socket writer offers bounded batches after a successful write.
mod gameplay;
pub(crate) mod health;
pub(crate) mod keyframe;
pub(crate) mod locomotion;
#[cfg(test)]
mod rejoin;
#[cfg(test)]
mod wire_instances;
use crate::abilities;
use crate::abilities::legacy::{mobile_bulwark, ringo};
use crate::host::admin_views::ReplayStopReason;
use crate::host::manager::Rooms;
use crate::modes::{aral, scene};
use crate::replication::{
    Batch, npc_attack, npc_projectile, structure_effects,
    wire_buffs::{BuffReservation, SharedWireBuffInstances},
};
use crate::{Message, Opcode};
use halcyon_protocol::{
    FixedAscii, REPLAY_FORMAT_VERSION, REPLAY_MANIFEST_FILE, ReplayChunkMetadata, ReplayManifest,
    ReplayParticipantSummary, ReplayWriter, VgrHeaderFrame,
};
use std::{
    collections::BTreeMap,
    io,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::{fs, io::AsyncWriteExt, sync::mpsc};
use uuid::Uuid;

const BATCH_LIMIT: usize = 64 * 1024;
const MATCH_LIMIT: u64 = 128 * 1024 * 1024;
// Keep the former eight maximum-sized samples' byte allowance while letting
// small board, health and movement updates share it during a short disk stall.
const QUEUE_BYTE_LIMIT: usize = 8 * BATCH_LIMIT;
const RECORD_HEADER_BYTES: usize = 10;
const QUEUE_DEPTH: usize =
    QUEUE_BYTE_LIMIT / (size_of::<Sample>() + size_of::<Message>() + RECORD_HEADER_BYTES);
pub(crate) const CHUNK_TICKS: u64 = halcyon_sim::TICK_HZ * 10;

/// Freeze the scene and its replay-only overlays with the response, before
/// the next simulation tick. Only the socket writer may submit this sample.
pub(super) struct Opening {
    pub snapshot: keyframe::Snapshot,
    pub records: Option<Batch>,
    pub health: health::ReplayHealth,
    pub locomotion: locomotion::ReplayLocomotion,
}

impl Opening {
    pub(super) fn capture(room: &crate::Room, seat: usize, batch: &[Message]) -> Self {
        let snapshot = keyframe::Snapshot::capture(room, seat, room.world.tick);
        let mut health = health::ReplayHealth::default();
        let mut locomotion = locomotion::ReplayLocomotion::default();
        // ARAL has no replay-only health or path fixes. Keep the actual
        // post-filter delivery there, including inventory deduplication.
        let records = (!room.legacy_aral()).then(|| {
            let mut records = batch.to_vec();
            health.append(room, seat, &mut records, true);
            locomotion.append(room, seat, &mut records, true);
            records
        });
        Self {
            snapshot,
            records,
            health,
            locomotion,
        }
    }
}

impl Rooms {
    /// Call before serving. The caller controls retention and the directory's Windows ACL.
    pub fn set_replay_directory(&self, path: &Path) -> io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
        let root = path.canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::other("replay path must be a directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if root.metadata()?.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "replay directory must be private to its owner",
                ));
            }
        }
        *self.0.replay_directory.lock().unwrap() = Some(root);
        Ok(())
    }
}
struct Sample {
    tick: u64,
    checkpoint: Option<(u64, Batch)>,
    records: Batch,
    _queued_bytes: Option<QueueReservation>,
}

struct QueueReservation {
    used: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for QueueReservation {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RecordingMetadata {
    pub(crate) queue: String,
    pub(crate) started_at: String,
    pub(crate) participants: Vec<ReplayParticipantSummary>,
}

struct SaveContext {
    match_dir: PathBuf,
    room_id: Uuid,
    generation: u64,
    metadata: RecordingMetadata,
}

pub(crate) struct Recorder {
    solo_rise: bool,
    tx: mpsc::Sender<Sample>,
    budget: Arc<AtomicU64>,
    queued_bytes: Arc<AtomicUsize>,
    last_chunk: Option<u64>,
    effects: keyframe::SharedEffects,
    wire_buffs: SharedWireBuffInstances,
    blitz: Option<keyframe::blitz::Recording>,
}
impl Recorder {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn start(
        root: PathBuf,
        room_id: Uuid,
        generation: u64,
        first_tick: u64,
        budget: Arc<AtomicU64>,
    ) -> Self {
        Self::start_with_metadata(
            root,
            room_id,
            generation,
            first_tick,
            budget,
            RecordingMetadata::default(),
        )
    }

    pub fn start_with_metadata(
        root: PathBuf,
        room_id: Uuid,
        generation: u64,
        first_tick: u64,
        budget: Arc<AtomicU64>,
        metadata: RecordingMetadata,
    ) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let queue = halcyon_protocol::ce::KnownQueue::parse(&metadata.queue);
        let blitz =
            crate::modes::fold_blitz::is_managed(queue).then(keyframe::blitz::Recording::default);
        tokio::spawn(async move {
            let match_dir = root.join(room_id.to_string());
            let directory = match_dir.join(format!("seat-0-{generation}-{}", Uuid::new_v4()));
            let context = SaveContext {
                match_dir,
                room_id,
                generation,
                metadata,
            };
            if let Err(error) = save_with_context(directory, first_tick, rx, Some(context)).await {
                tracing::warn!(room=%room_id,%error,"replay recording stopped");
            }
        });
        Self {
            tx,
            budget,
            solo_rise: queue == Some(halcyon_protocol::ce::KnownQueue::SoloBots),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: keyframe::SharedEffects::default(),
            wire_buffs: Default::default(),
            blitz,
        }
    }

    pub fn with_effects(mut self, effects: keyframe::SharedEffects) -> Self {
        self.effects = effects;
        self
    }

    pub fn with_wire_buffs(mut self, instances: SharedWireBuffInstances) -> Self {
        self.wire_buffs = instances;
        self
    }

    pub fn is_first_sample(&self) -> bool {
        self.last_chunk.is_none()
    }

    pub fn wants_checkpoint(&self, tick: u64) -> bool {
        self.last_chunk != Some(tick / CHUNK_TICKS)
    }

    #[cfg(test)]
    pub fn record(&mut self, tick: u64, batch: Batch) -> bool {
        self.record_scene(tick, batch, None).is_ok()
    }

    #[cfg(test)]
    pub fn record_scene(
        &mut self,
        tick: u64,
        batch: Batch,
        snapshot: Option<&keyframe::Snapshot>,
    ) -> Result<(), ReplayStopReason> {
        self.record_scene_with_settlement(tick, batch, None, snapshot, None)
    }

    pub(crate) fn record_scene_with_settlement(
        &mut self,
        tick: u64,
        mut batch: Batch,
        reserved: Option<BuffReservation>,
        snapshot: Option<&keyframe::Snapshot>,
        settlement: Option<&keyframe::BlitzSettlement>,
    ) -> Result<(), ReplayStopReason> {
        batch.retain_mut(|message| {
            if self.solo_rise {
                // Solo VGR carries the validated readiness echoes. Its chunk
                // timestamps already carry the simulation clock.
                match message.known_opcode() {
                    Some(Opcode::SyncWorldClock) => return false,
                    Some(Opcode::RequestSceneSnapshot | Opcode::SceneReadyConfirm) => {
                        return message.body == [0; 6];
                    }
                    Some(Opcode::ConfirmSceneOwner) => {
                        return halcyon_protocol::ConfirmSceneOwnerBody::read_padded(&message.body)
                            .is_ok_and(|(owner, pad)| {
                                (1500..=1523).contains(&owner.actor) && owner.flag == 1 && pad == 0
                            });
                    }
                    _ => {}
                }
            }
            sanitize(message)
        });
        let mut effects = self.effects.lock();
        let fresh_scene = keyframe::fresh_scene(&batch);
        if fresh_scene && let Some(blitz) = &mut self.blitz {
            blitz.begin_scene(&batch);
        }
        let checkpoint = snapshot
            .filter(|_| self.wants_checkpoint(tick))
            .and_then(|snapshot| {
                if tick == 0 {
                    if self.solo_rise {
                        return Some((tick, snapshot.opening(&mut batch)));
                    }
                    if !batch.iter().any(|m| m.is(Opcode::MatchSettings)) {
                        batch.insert(0, snapshot.settings());
                    }
                    None
                } else if snapshot.tick / CHUNK_TICKS == tick / CHUNK_TICKS {
                    let rejoining = batch
                        .iter()
                        .any(|m| m.is(Opcode::MatchSettings) || m.is(Opcode::SceneSettings));
                    let records = snapshot.render_recorded(&effects, &batch, self.blitz.as_ref());
                    if rejoining {
                        batch.retain(|message| !snapshot.covers_opening_record(message));
                        keyframe::remove_restored_effects(&records, &mut batch);
                    }
                    Some((snapshot.tick, records))
                } else {
                    None
                }
            });
        if batch.is_empty() && checkpoint.is_none() {
            return Ok(());
        }
        let reset_inventory = self.wants_checkpoint(tick);
        if let Some(blitz) = &mut self.blitz {
            if !fresh_scene {
                blitz.observe(&batch);
            }
            let inventory = &mut blitz.inventory;
            if reset_inventory {
                *inventory = keyframe::BlitzInventory::default();
            }
            if let Some((_, records)) = &checkpoint {
                inventory.observe(records);
            }
            if let Some(settlement) = settlement {
                inventory.reconcile_terminal(&mut batch, settlement);
                sync_terminal_clock(&mut batch, tick);
            } else {
                inventory.observe(&batch);
            }
        }
        // In c65272bb every delivered record after the compact scene header
        // includes the entire block-aligned body. Do this before accounting
        // and leave ReplayWriter lossless for arbitrary input files.
        if self.solo_rise {
            for message in &mut batch {
                message.pad_transport_body();
            }
        }
        let records = checkpoint
            .iter()
            .flat_map(|(_, records)| records)
            .chain(&batch);
        let size: usize = records
            .clone()
            .map(|m| RECORD_HEADER_BYTES + m.body.len())
            .sum();
        if size > BATCH_LIMIT {
            return Err(ReplayStopReason::BatchByteLimit);
        }
        let permit = self.tx.try_reserve().map_err(|error| match error {
            mpsc::error::TrySendError::Full(()) => ReplayStopReason::QueueCapacity,
            mpsc::error::TrySendError::Closed(()) => ReplayStopReason::WriterClosed,
        })?;
        let in_memory = size
            + size_of::<Sample>()
            + records
                .map(|m| m.body.capacity() - m.body.len())
                .sum::<usize>()
            + size_of::<Message>()
                * (batch.capacity()
                    + checkpoint
                        .as_ref()
                        .map_or(0, |(_, messages)| messages.capacity()));
        self.queued_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(in_memory)
                    .filter(|n| *n <= QUEUE_BYTE_LIMIT)
            })
            .map_err(|_| ReplayStopReason::QueueCapacity)?;
        let reservation = QueueReservation {
            used: self.queued_bytes.clone(),
            bytes: in_memory,
        };
        self.budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(size as u64).filter(|n| *n <= MATCH_LIMIT)
            })
            .map_err(|_| ReplayStopReason::MatchByteLimit)?;
        if fresh_scene {
            effects.reset_mines();
        }
        effects.observe_recorded(tick, &batch, self.solo_rise, self.blitz.is_some());
        self.last_chunk = Some(tick / CHUNK_TICKS);
        // The snapshot, the effect cache and the deltas are reconciled by
        // internal instance above. Only the stored bytes use compact IDs.
        let mut checkpoint = checkpoint;
        if let (Some((_, records)), Some(snapshot)) = (&mut checkpoint, snapshot) {
            self.wire_buffs
                .reserve_checkpoint(records, snapshot.buff_boundary)
                .rewrite(records)
                .map_err(|_| ReplayStopReason::UnmappedBuffInstance)?;
        }
        // The live producer already reserved this delivery before the write.
        // An old cancel can reach us after the room has reapplied its buff.
        match reserved {
            Some(reservation) => reservation.rewrite(&mut batch),
            None => self.wire_buffs.rewrite(&mut batch),
        }
        .map_err(|_| ReplayStopReason::UnmappedBuffInstance)?;
        permit.send(Sample {
            tick,
            checkpoint,
            records: batch,
            _queued_bytes: Some(reservation),
        });
        Ok(())
    }
}

/// Replay playback interpolates between periodic clock samples. Freeze it at
/// the authoritative simulation tick before the ordered statistics/end group.
fn sync_terminal_clock(batch: &mut Batch, tick: u64) {
    if !batch.iter().any(|message| message.is(Opcode::EndMatch)) {
        return;
    }
    let clock = crate::replication::messages::world_clock(tick);
    if let Some(previous) = batch
        .iter_mut()
        .rev()
        .find(|m| m.is(Opcode::SyncWorldClock))
    {
        *previous = clock;
    } else {
        batch.insert(0, clock);
    }
}
const SOLO_SERVER_MOVE_HEIGHT: f32 = f32::from_bits(0x3d75be29);

fn recordable_solo_server_move(message: &Message) -> bool {
    matches!(
        message.fields(),
        Ok(halcyon_protocol::Fields::ServerMove {
            selector: 14..=23,
            values: [x, y, z],
            flag: 1,
            remaining: [],
        }) if y == SOLO_SERVER_MOVE_HEIGHT && x.abs() <= 512.0 && z.abs() <= 512.0
    )
}

#[cfg(test)]
pub(crate) fn is_recordable_message(mut m: Message) -> bool {
    sanitize(&mut m)
}

fn sanitize(m: &mut Message) -> bool {
    if mobile_bulwark::recordable(m)
        || crate::abilities::hero_wire::bulwark::recordable(m)
        || crate::abilities::hero_wire::shimmer_strike::recordable(m)
        || crate::abilities::hero_wire::inara::recordable(m)
    {
        return true;
    }
    match m.known_opcode() {
        // The handle belongs to an actor, including world entities and
        // attackable devices. The wire buff registry resolves the pair.
        Some(Opcode::ModifyBuffStack)
            if m.buff_stack().is_some_and(|s| {
                (1500..=u32::from(u16::MAX)).contains(&s.target)
                    && s.instance > 1499
                    && s.suffix.iter().all(|&byte| byte == 0)
            }) => {}
        Some(Opcode::ApplyBuffCompact)
            if matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(buff))
            if [halcyon_protocol::BuffDefinition::WeaponInfusion as u16,halcyon_protocol::BuffDefinition::CrystalInfusion as u16].contains(&buff.prefix.definition)
            && buff.prefix.duration_bits==0x58b0 && buff.prefix.target==buff.prefix.source
            && (1500..=1509).contains(&buff.prefix.target) && buff.extras.is_none() && buff.suffix.is_empty()) =>
            {}
        Some(Opcode::ActorUndead)
            if halcyon_protocol::ActorUndeadBody::read_padded_zero(&m.body)
                .is_ok_and(|b| (1500..=1509).contains(&b.actor)) => {}
        Some(
            Opcode::ActorUndead
            | Opcode::ApplyBuffCompact
            | Opcode::ModifyBuffDuration
            | Opcode::ModifyCooldown,
        ) if abilities::recordable_reboot(m) => {}
        Some(Opcode::PlayerInfo) => {
            let Ok(mut info) = halcyon_protocol::PlayerInfoBody::read_body(&m.body) else {
                return false;
            };
            info.redact();
            return info.write_body(&mut m.body).is_ok();
        }
        Some(Opcode::DraftRosterFull) => {
            let Ok(mut roster) = halcyon_protocol::DraftRosterBody::read_body(&m.body) else {
                return false;
            };
            if roster.padding.is_none() {
                return false;
            }
            roster.redact_non_bots();
            return roster.write_body(&mut m.body).is_ok();
        }
        Some(
            Opcode::RequestActivateItemSelf
            | Opcode::RequestActivateItemPoint
            | Opcode::ItemActivated
            | Opcode::SellItem,
        ) => return aral::item_actions::recordable(m),
        Some(Opcode::MoveToServerAuthoritative) if recordable_solo_server_move(m) => {}
        // Audited outbound gameplay opcodes only. Unknown and control messages stay out.
        Some(Opcode::ModifyVisibility)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::ActorVisibility {
                    actor,
                    index,
                    state: 1,
                    masks: [0 | 1 | 3 | 7 | 15, 0],
                    remaining: [0, 0, 0, 0, 0, 0],
                }) if actor < 65536 && index <= 7
            ) => {}
        Some(Opcode::MoveTo)
            if halcyon_protocol::MoveToBody::read_exact(&m.body).is_ok_and(|body| {
                (14..=199).contains(&body.selector) && body.x.is_finite() && body.y.is_finite()
            }) => {}
        // Only the authored hero-slot and target combinations have verified wire meanings.
        Some(Opcode::InitCooldown) if abilities::cooldowns::recordable(m) => {}
        Some(Opcode::ModifyGameModeVar) if scene::mode_variables::recordable(&m.body) => {}
        Some(Opcode::MakeAnnouncement) if aral::announcements::recordable(&m.body) => {}
        Some(Opcode::GrantAbility)
            if halcyon_protocol::GrantAbilityBody::read_exact(&m.body).is_ok_and(|body| {
                (1500..=1509).contains(&body.actor)
                    && u8::try_from(body.operand).is_ok_and(|operand| {
                        halcyon_sim::known_native_learn_operand(operand)
                            // ff8a37e1 #92746. Varya's ultimate is learned
                            // on selector 8, beyond the legacy input table.
                            || ((1500..=1505).contains(&body.actor)
                                && abilities::catalog::learn_operand(
                                    halcyon_data::EntityTemplate::Varya.as_raw(),
                                    halcyon_sim::AbilitySlot::C,
                                ) == Some(operand))
                    })
            }) => {}
        Some(
            Opcode::FirePointProjectile
            | Opcode::FireDirectedProjectile
            | Opcode::DetonateProjectile,
        ) if abilities::recordable_spell_projectile(m) => {}
        Some(Opcode::ApplyBuffCompact | Opcode::AutoActorBounce)
            if abilities::recordable_amael(m) => {}
        Some(Opcode::AutoMoveTo) if abilities::recordable_dash(m) => {}
        Some(Opcode::FireProjectile) if npc_projectile::recordable(m) => {}
        Some(Opcode::DecrementBuffStack)
            if m.buff_mutation().is_some_and(|e| {
                (1500..=1509).contains(&e.target)
                    && e.instance > 1499
                    && e.padding.iter().all(|&v| v == 0)
            }) => {}
        Some(Opcode::ApplyBuffExtended | Opcode::DecrementBuffStack)
            if aral::guard::recordable(m) => {}
        Some(Opcode::ApplyBuffCompact | Opcode::ShowFlyoutText | Opcode::ModifyCooldown)
            if abilities::recordable_skedaddle(m) => {}
        Some(Opcode::ApplyBuffExtended | Opcode::ApplyBuffCompact)
            if structure_effects::recordable(m) => {}
        Some(Opcode::ApplyBuffCompact)
            if matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(effect))
            if effect.prefix.source == effect.prefix.target
                && effect.prefix.instance > 1505
                && effect.extras.is_none()
                && matches!(effect.suffix, [] | [0, 0, 0, 0, 0, 0])
                && ((effect.prefix.definition == halcyon_protocol::BuffDefinition::Revealed.as_raw()
                    && effect.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
                    && (1500..65535).contains(&effect.prefix.target))
                    || (effect.prefix.definition == halcyon_protocol::BuffDefinition::GwenPerkTimer.as_raw()
                        && (1500..=1509).contains(&effect.prefix.target)
                        && effect.prefix.duration().is_finite() && effect.prefix.duration() > 0.)
                    || ((1500..=1509).contains(&effect.prefix.target)
                        && matches!((effect.prefix.definition, effect.prefix.duration_bits), (268 | 18, 0x3e00)))
                    || ((1500..=1509).contains(&effect.prefix.target)
                        && effect.prefix.duration_bits == halcyon_protocol::BuffApplication::INFINITE_DURATION_BITS
                        && halcyon_protocol::BuffDefinition::from_raw(effect.prefix.definition)
                            .is_some_and(|buff| {
                                buff == halcyon_protocol::BuffDefinition::BlitzRegeneration
                                    || aral::inventory::equipment::is_controller(buff)
                            })))) => {}
        Some(Opcode::TimeoutBuff)
            if m.buff_mutation().is_some_and(|e| {
                (1500..=1509).contains(&e.target)
                    && e.instance > 1505
                    && e.padding.iter().all(|&v| v == 0)
            }) => {}
        Some(Opcode::ApplyBuffCompact)
            if matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(effect))
            if effect.prefix.definition==654 && effect.prefix.duration_bits==0x3c00 && (1500..=1509).contains(&effect.prefix.source)
                && effect.prefix.target!=effect.prefix.source && (1500..=u32::from(u16::MAX)).contains(&effect.prefix.target) && effect.prefix.instance>1505
                && effect.suffix==[0;6]) => {}
        Some(Opcode::ApplyBuffCompact)
            if matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(effect))
                if (1500..=1509).contains(&effect.prefix.source)
                    && (1500..=1509).contains(&effect.prefix.target)
                    && effect.prefix.instance > 1505
                    && matches!((effect.prefix.definition, effect.prefix.duration_bits,
                                 effect.prefix.source == effect.prefix.target),
                                 (954, 0x4400, false) | (61 | 820, 0x4066, true))
                    && effect.suffix == [0; 6]) => {}
        Some(
            Opcode::ApplyBuffCompact
            | Opcode::CancelBuff
            | Opcode::PlayTargetAbility
            | Opcode::OverrideAbility
            | Opcode::ClearAbilityOverride,
        ) if ringo::references(m).is_some() => {}
        Some(Opcode::OverrideAbility)
            if halcyon_protocol::OverrideAbilityBody::read_padded_zero(&m.body)
                .is_ok_and(|ov| (1500..=1509).contains(&ov.actor) && ov.flag == 0) => {}
        Some(Opcode::ClearAbilityOverride)
            if halcyon_protocol::ClearAbilityOverrideBody::read_padded_zero(&m.body)
                .is_ok_and(|clr| (1500..=1509).contains(&clr.actor)) => {}
        Some(Opcode::PlayPfxAtLocation) if abilities::recordable_chill_winds(m) => {}
        Some(Opcode::PlayTargetAbility) if npc_attack::actors(m).is_some() => {}
        Some(Opcode::PlayTargetAbility)
            if crate::replication::slots::tower_aggro::recordable_turret_rotation(m) => {}
        Some(Opcode::PlayTargetAbility)
            if halcyon_protocol::PlayTargetAbilityBody::read_with_padding(&m.body).is_ok_and(
                |(body, padding)| {
                    (1500..=1509).contains(&body.actor)
                        && (body.target == u32::MAX || (1500..65535).contains(&body.target))
                        && abilities::catalog::known_release_selector(
                            Opcode::PlayTargetAbility,
                            body.selector,
                        )
                        && padding.iter().all(|&byte| byte == 0)
                },
            ) => {}
        Some(Opcode::PlayPointAbility) if abilities::hero_wire::treant::recordable_cast(m) => {}
        Some(Opcode::PlayPointAbility)
            if halcyon_protocol::PlayPointAbilityBody::read_with_padding(&m.body).is_ok_and(
                |(body, padding)| {
                    (1500..=1509).contains(&body.actor)
                        && abilities::catalog::known_release_selector(
                            Opcode::PlayPointAbility,
                            body.selector,
                        )
                        && body.coordinates.iter().all(|v| v.is_finite())
                        && padding.iter().all(|&byte| byte == 0)
                },
            ) => {}
        Some(Opcode::MoveAndFace) if ringo::recordable_face(m) => {}
        Some(Opcode::SendAggroState)
            if halcyon_protocol::TowerAggro::decode(m).is_some_and(|state| {
                state.tower_slot < 200 && state.target_slot.is_none_or(|slot| slot < 200)
            }) => {}
        Some(Opcode::RequestModifyBasicAttackTarget)
            if halcyon_protocol::RequestModifyBasicAttackTargetBody::read_with_padding(&m.body)
                .is_ok_and(|(body, tail)| body.flag <= 1 && tail.iter().all(|&b| b == 0)) => {}
        Some(Opcode::ModifyBasicAttackTarget)
            if halcyon_protocol::ModifyBasicAttackTargetBody::read_exact(&m.body).is_ok() => {}
        Some(Opcode::EquipTalent)
            if halcyon_protocol::EquippedTalent::read_exact(&m.body).is_ok_and(|talent| {
                (1500..=1509).contains(&talent.actor)
                    && match talent.selection {
                        halcyon_protocol::TalentSelection::NoTalent => talent.level == 0,
                        halcyon_protocol::TalentSelection::Slot0
                        | halcyon_protocol::TalentSelection::Slot1
                        | halcyon_protocol::TalentSelection::Slot2 => talent.level > 0,
                    }
            }) => {}
        Some(Opcode::SetRecommendedBuildPath)
            if halcyon_protocol::SetRecommendedBuildPathBody::read_exact(&m.body)
                .is_ok_and(|body| body.actor < 65536) => {}
        Some(Opcode::SceneReadinessRows)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::ControlTable { remaining, .. })
                    if matches!(remaining.len(), 0 | 6) && remaining.iter().all(|&v| v == 0)
            ) => {}
        Some(Opcode::StartMatch)
            if halcyon_protocol::StartMatchBody::read_with_padding(&m.body)
                .is_ok_and(|(_, tail)| tail.iter().all(|&v| v == 0)) => {}
        Some(Opcode::HealthImpact)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::HealthImpact {
                    operand, byte: 0..=4, flag: 0..=1, remaining, ..
                }) if operand.is_finite() && remaining.iter().all(|&byte| byte == 0)
            ) => {}
        Some(Opcode::LevelUp)
            if halcyon_protocol::LevelUpBody::read_padded_zero(&m.body)
                .is_ok_and(|body| body.operand == 1) => {}
        Some(Opcode::TeleportTo)
            if matches!(m.fields(),Ok(halcyon_protocol::Fields::ActorRelocation{actor:1500..=1505,xyz,flag:1,remaining:[0,0,0,0,0]}) if [
            [-78.18,1.3,0.88],[-81.81,1.3,1.97],[-77.03,1.3,-1.94],
            [79.66,1.5,-0.91],[78.60,1.5,-5.06],[83.22,1.5,0.72]
        ].contains(&xyz)) => {}
        Some(Opcode::ActorRespawn)
            if halcyon_protocol::ActorRespawnBody::read_padded_zero(&m.body).is_ok() => {}
        Some(Opcode::ActorRespawnTimer)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::RespawnTimer {
                    actor: 1500..=1509, seconds, remaining: [0, 0, 0, 0, 0, 0]
                }) if seconds.is_finite() && seconds > 0.0
            ) => {}
        Some(Opcode::ActorDead)
            if halcyon_protocol::ActorDeadBody::read_padded_zero(&m.body)
                .is_ok_and(|body| body.actor < 65536) => {}
        Some(Opcode::DestroyEntity)
            if halcyon_protocol::DestroyEntityBody::read_padded_zero(&m.body)
                .is_ok_and(|body| body.actor < 65536) => {}
        Some(Opcode::ActorDeath)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::ActorDeath {
                    remaining: [0, 0, 0, 0, 0, 0],
                    ..
                })
            ) => {}
        // Recorded surrender boards cover both 3-seat (ARAL/3v3/Blitz) and 5-seat (5v5) teams.
        Some(Opcode::TeamSurrenderStateChanged) => match m.fields() {
            Ok(halcyon_protocol::Fields::Live(
                halcyon_protocol::LiveFields::AralSurrenderBoard(b),
            )) => {
                if !Message::aral_surrender_board(
                    b.wire_team,
                    b.phase,
                    b.deadline,
                    b.actors,
                    b.votes,
                    b.cooldowns,
                )
                .is_ok_and(|canonical| canonical == *m)
                {
                    return false;
                }
            }
            Ok(halcyon_protocol::Fields::Live(
                halcyon_protocol::LiveFields::TeamSurrenderBoard(b),
            )) => {
                let n = usize::from(b.count);
                if !Message::team_surrender_board(
                    b.wire_team,
                    b.phase,
                    b.deadline,
                    &b.actors[..n],
                    &b.votes[..n],
                    &b.cooldowns[..n],
                )
                .is_ok_and(|canonical| canonical == *m)
                {
                    return false;
                }
            }
            _ => return false,
        },
        Some(Opcode::StopActor) if abilities::recordable_stop(m) => {}
        Some(crate::Opcode::CrystalShattered)
            if halcyon_protocol::CrystalShatteredBody::read_exact(&m.body).is_ok() => {}
        Some(crate::Opcode::SetSimulationSpeed)
            if halcyon_protocol::SetSimulationSpeedBody::read_exact(&m.body)
                .is_ok_and(|body| body.speed.is_finite() && body.speed > 0.0) => {}
        Some(crate::Opcode::RejectBuyItem)
            if halcyon_protocol::RejectBuyItemBody::read_exact(&m.body).is_ok() => {}
        Some(crate::Opcode::PostMatchStats)
            if halcyon_protocol::StatisticsWireBody::read_exact(&m.body).is_ok() => {}
        Some(crate::Opcode::EndMatch)
            if halcyon_protocol::EndMatchBody::read_with_padding(&m.body).is_ok_and(
                |(body, tail)| {
                    tail == [0]
                        && matches!(body.team_word, 1 | 2)
                        && matches!(
                            body.reason,
                            halcyon_protocol::EndMatchReason::CrystalShattered
                                | halcyon_protocol::EndMatchReason::Surrender
                                | halcyon_protocol::EndMatchReason::ScoreOrTimeLimit
                        )
                },
            ) => {}
        Some(crate::Opcode::ReorderItem)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::Live(
                    halcyon_protocol::LiveFields::Item(halcyon_protocol::ItemAction::Reorder {
                        actor: 1500..=1509,
                        slots,
                    })
                )) if slots[0] != slots[1]
                    && slots
                        .iter()
                        .all(|slot| usize::from(*slot) < halcyon_sim::ARAL_ITEM_CAPACITY)
            ) => {}
        Some(crate::Opcode::CampVisibility)
            if matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::CampVisibility { .. })
            ) => {}
        _ => return gameplay::recordable(m),
    }
    true
}
struct Chunk {
    file: fs::File,
    partial: PathBuf,
    index: u64,
    bytes: u64,
    first_tick: Option<u64>,
    last_tick: u64,
    record_count: u64,
}
impl Chunk {
    async fn open(dir: &Path, index: u64) -> io::Result<Self> {
        let partial = dir.join(format!("{index:08}.vgr.partial"));
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(&partial).await?;
        Ok(Self {
            file,
            partial,
            index,
            bytes: 0,
            first_tick: None,
            last_tick: 0,
            record_count: 0,
        })
    }

    fn metadata(&self, complete: bool) -> ReplayChunkMetadata {
        let file_name = if complete {
            format!("{:08}.vgr", self.index)
        } else {
            format!("{:08}.vgr.partial", self.index)
        };
        ReplayChunkMetadata {
            index: self.index,
            file_name,
            complete,
            bytes: self.bytes,
            first_tick: self.first_tick.unwrap_or(0),
            last_tick: self.last_tick,
            record_count: self.record_count,
        }
    }

    async fn close(mut self, complete: bool) -> io::Result<ReplayChunkMetadata> {
        let meta = self.metadata(complete);
        self.file.flush().await?;
        self.file.sync_data().await?;
        drop(self.file);
        if complete {
            fs::rename(&self.partial, self.partial.with_extension("")).await?;
        }
        Ok(meta)
    }
}

async fn write_header_frame(dir: &Path, first_tick: u64, ctx: &SaveContext) -> io::Result<()> {
    let header = VgrHeaderFrame {
        version: REPLAY_FORMAT_VERSION,
        tick_hz: halcyon_sim::TICK_HZ as u16,
        first_tick,
        generation: ctx.generation,
        participant_count: u8::try_from(ctx.metadata.participants.len()).unwrap_or(u8::MAX),
        match_id: *ctx.room_id.as_bytes(),
        queue: FixedAscii::from_str_trunc(&ctx.metadata.queue),
    };
    let msg = header.to_message()?;
    let mut buf = Vec::new();
    let seconds = first_tick as f32 / halcyon_sim::TICK_HZ as f32;
    ReplayWriter::new(&mut buf).write_record(seconds, &msg)?;
    let path = dir.join("header.vgr");
    let tmp = dir.join(format!("header.vgr.tmp.{}", Uuid::new_v4()));
    write_private_file(&tmp, &buf).await?;
    fs::rename(&tmp, &path).await?;
    Ok(())
}

async fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    file.sync_data().await?;
    Ok(())
}

struct ManifestTracker {
    segment_dir: PathBuf,
    match_dir: PathBuf,
    manifest: ReplayManifest,
    chunks: BTreeMap<u64, ReplayChunkMetadata>,
    first_recorded_tick: Option<u64>,
    last_recorded_tick: Option<u64>,
}

impl ManifestTracker {
    fn new(segment_dir: PathBuf, ctx: SaveContext) -> Self {
        let started_at = if ctx.metadata.started_at.is_empty() {
            chrono::Utc::now().to_rfc3339()
        } else {
            ctx.metadata.started_at
        };
        Self {
            segment_dir,
            match_dir: ctx.match_dir,
            manifest: ReplayManifest {
                version: REPLAY_FORMAT_VERSION,
                match_id: ctx.room_id.hyphenated().to_string(),
                queue: ctx.metadata.queue,
                started_at,
                chunk_count: 0,
                duration_ticks: 0,
                total_bytes: 0,
                participants: ctx.metadata.participants,
                chunks: Vec::new(),
            },
            chunks: BTreeMap::new(),
            first_recorded_tick: None,
            last_recorded_tick: None,
        }
    }

    fn record_batch(&mut self, tick: u64) {
        self.first_recorded_tick =
            Some(self.first_recorded_tick.map_or(tick, |prev| prev.min(tick)));
        self.last_recorded_tick = Some(self.last_recorded_tick.map_or(tick, |prev| prev.max(tick)));
    }

    fn upsert_chunk(&mut self, chunk: ReplayChunkMetadata) {
        self.chunks.insert(chunk.index, chunk);
    }

    async fn flush(&mut self) -> io::Result<()> {
        self.manifest.chunks = self.chunks.values().cloned().collect();
        self.manifest.chunk_count = self.manifest.chunks.len() as u64;
        self.manifest.total_bytes = self.manifest.chunks.iter().map(|c| c.bytes).sum();
        self.manifest.duration_ticks = match (self.first_recorded_tick, self.last_recorded_tick) {
            (Some(first), Some(last)) => last.saturating_sub(first).saturating_add(1),
            _ => 0,
        };
        let encoded = serde_json::to_vec_pretty(&self.manifest)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for dir in [&self.segment_dir, &self.match_dir] {
            let target = dir.join(REPLAY_MANIFEST_FILE);
            let tmp = dir.join(format!("{REPLAY_MANIFEST_FILE}.tmp.{}", Uuid::new_v4()));
            write_private_file(&tmp, &encoded).await?;
            fs::rename(&tmp, &target).await?;
        }
        Ok(())
    }
}

#[cfg_attr(not(test), allow(dead_code))]
async fn save(dir: PathBuf, first_tick: u64, rx: mpsc::Receiver<Sample>) -> io::Result<()> {
    save_with_context(dir, first_tick, rx, None).await
}

async fn save_with_context(
    dir: PathBuf,
    first_tick: u64,
    mut rx: mpsc::Receiver<Sample>,
    context: Option<SaveContext>,
) -> io::Result<()> {
    fs::create_dir_all(&dir).await?;
    let mut tracker = match context {
        Some(ctx) => {
            write_header_frame(&dir, first_tick, &ctx).await?;
            let mut tracker = ManifestTracker::new(dir.clone(), ctx);
            tracker.flush().await?;
            Some(tracker)
        }
        None => None,
    };
    let mut chunk: Option<Chunk> = None;
    let mut bytes = Vec::new();
    while let Some(sample) = rx.recv().await {
        let index = sample.tick / CHUNK_TICKS;
        let mut rotated_or_opened = false;
        if chunk.as_ref().is_none_or(|c| c.index != index) {
            if let Some(previous) = chunk.take() {
                let full = first_tick <= previous.index * CHUNK_TICKS;
                let closed_meta = previous.close(full).await?;
                if let Some(tracker) = tracker.as_mut() {
                    tracker.upsert_chunk(closed_meta);
                }
            }
            chunk = Some(Chunk::open(&dir, index).await?);
            rotated_or_opened = true;
        }
        bytes.clear();
        let mut writer = ReplayWriter::new(&mut bytes);
        let seconds = sample.tick as f32 / halcyon_sim::TICK_HZ as f32;
        let mut count = sample.records.len() as u64;
        let mut first_tick = sample.tick;
        if let Some((tick, records)) = sample.checkpoint {
            first_tick = tick;
            count += records.len() as u64;
            let seconds = tick as f32 / halcyon_sim::TICK_HZ as f32;
            for message in records {
                writer.write_record(seconds, &message)?;
            }
        }
        for msg in sample.records {
            writer.write_record(seconds, &msg)?;
        }
        let active = chunk.as_mut().unwrap();
        active.file.write_all(&bytes).await?;
        active.bytes = active.bytes.saturating_add(bytes.len() as u64);
        active.first_tick = Some(active.first_tick.map_or(first_tick, |t| t.min(first_tick)));
        active.last_tick = active.last_tick.max(sample.tick);
        active.record_count = active.record_count.saturating_add(count);
        if let Some(tracker) = tracker.as_mut() {
            tracker.record_batch(first_tick);
            tracker.record_batch(sample.tick);
            tracker.upsert_chunk(active.metadata(false));
            if rotated_or_opened {
                tracker.flush().await?;
            }
        }
    }
    if let Some(last) = chunk {
        let closed_meta = last.close(false).await?;
        if let Some(tracker) = tracker.as_mut() {
            tracker.upsert_chunk(closed_meta);
        }
    }
    if let Some(tracker) = tracker.as_mut() {
        tracker.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use halcyon_sim::HeroAbilityEvent;

    use super::*;
    use crate::replication::slots::actor_slots;
    use halcyon_protocol::ReplayReader;
    #[test]
    fn records_the_authored_double_down_instance_and_rejects_surplus_bytes() {
        let mut out = Batch::new();
        for attack_target in [None, Some(2)] {
            ringo::append(
                &mut out,
                &halcyon_sim::Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                    source: 1,
                    instance: 100,
                    attack_target,
                }),
                |_| true,
            );
        }
        for opcode in [
            crate::wire_opcode::ApplyBuffCompact,
            crate::wire_opcode::CancelBuff,
        ] {
            let mut message = out.iter().find(|m| m.opcode == opcode).unwrap().clone();
            assert!(sanitize(&mut message));
            *message.body.last_mut().unwrap() = 1;
            assert!(!sanitize(&mut message));
        }
    }
    #[test]
    fn relocation_recording_accepts_map_positions_and_checks_actor_flag_and_padding() {
        let mut m = Message::actor_relocation(1503, [79.66, 1.5, -0.91], 1);
        assert!(sanitize(&mut m));
        m.body[5] = 0;
        assert!(sanitize(&mut m));
        let mut enter_aoi = Message::actor_relocation(1503, [79.66, 0.0, -0.91], 0);
        assert!(sanitize(&mut enter_aoi));
        for (offset, byte) in [(0, 1), (16, 2), (17, 1)] {
            let mut altered = m.clone();
            altered.body[offset] = byte;
            assert!(!sanitize(&mut altered));
        }
    }
    #[test]
    fn keeps_authored_combat_frames_without_arbitrary_tails() {
        let mut death = Message::actor_death(1510, 1511);
        let mut impact = Message::health_impact(1510, 1511, -7., 5, 0, 0);
        assert!(sanitize(&mut death) && sanitize(&mut impact));
        let mut tower = halcyon_protocol::TowerAggro {
            tower_slot: 7,
            target_slot: Some(17),
        }
        .message()
        .unwrap();
        assert!(sanitize(&mut tower));
        tower.body[7] = 1;
        assert!(!sanitize(&mut tower));
        death.body.push(0);
        impact.body[16] = 1;
        assert!(!sanitize(&mut death) && !sanitize(&mut impact));
    }

    #[test]
    fn records_authored_actions_and_discards_request_controls_and_surplus_bytes() {
        let mut move_to = vec![14];
        move_to.extend_from_slice(&(-80.0_f32).to_be_bytes());
        move_to.extend_from_slice(&1.0_f32.to_be_bytes());
        for mut m in [
            Message::known(crate::Opcode::MoveTo, move_to),
            Message::known(crate::Opcode::ActorDead, [0, 0, 5, 220, 0, 0]),
            Message::known(crate::Opcode::DestroyEntity, [0, 0, 8, 13, 0, 0]),
            Message::known(
                crate::Opcode::RequestModifyBasicAttackTarget,
                [0, 0, 5, 221, 0, 0],
            ),
            Message::ability_learned(1501, 3),
            Message::ability_learned(1501, 4),
            Message::ability_learned(1504, 8),
            Message::ability_point_used(1501, [-40.5, -0.0, 1.], 3),
            Message::ability_point_used(1508, [3.5, 0.005_715, -1.25], 2),
            Message::known(
                crate::Opcode::PlayTargetAbility,
                [0, 0, 5, 220, 0, 0, 5, 221, 2],
            ),
            halcyon_protocol::BuffApplication {
                prefix: halcyon_protocol::BuffPrefix {
                    target: 1502,
                    source: 1500,
                    duration_bits: 0x4400,
                    instance: 1800,
                    definition: 954,
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .unwrap(),
            Message::known(crate::Opcode::EquipTalent, [0, 0, 5, 220, 255, 0]),
            Message::known(crate::Opcode::EquipTalent, [0, 0, 5, 225, 1, 1]),
            Message::known(crate::Opcode::SetRecommendedBuildPath, [0, 0, 5, 220, 254]),
            crate::abilities::modify_basic_attack_target_message(Some(2)),
            crate::abilities::modify_basic_attack_target_message(None),
            crate::replication::attack_reveal_buff_message(
                1,
                100_000,
                halcyon_protocol::BuffDefinition::Revealed,
            )
            .unwrap(),
            crate::replication::attack_reveal_buff_message(
                1,
                100_002,
                halcyon_protocol::BuffDefinition::GloballyVisible,
            )
            .unwrap(),
            crate::replication::attack_reveal_buff_message(
                500,
                100_001,
                halcyon_protocol::BuffDefinition::Revealed,
            )
            .unwrap(),
        ] {
            assert!(sanitize(&mut m));
            m.body.push(42);
            assert!(!sanitize(&mut m));
        }
        assert!(!sanitize(&mut Message::ability_point_used(
            1501,
            [f32::NAN, 0., 0.],
            0
        )));
        assert!(!sanitize(&mut Message::ability_point_used(
            1501,
            [0., 1., 0.],
            u8::MAX
        )));
        assert!(!sanitize(&mut Message::ability_learned(1550, 3)));
        assert!(!sanitize(&mut Message::ability_learned(1501, 5)));
        assert!(!sanitize(&mut Message::ability_learned(1506, 8)));
        let mut board =
            Message::aral_surrender_board(1, 1, 30., [1500, 1502, 1504], [1, 0, 0], [120.; 3])
                .unwrap();
        assert!(sanitize(&mut board));
        board.body[55] = 42;
        assert!(!sanitize(&mut board));
        for control in [
            crate::wire_opcode::SetSurrenderStateRequest,
            crate::wire_opcode::RequestMovePoint,
            crate::wire_opcode::RequestTargetAbility,
            crate::wire_opcode::RequestPointAbility,
            crate::wire_opcode::RequestUpgradeAbility,
            crate::wire_opcode::RequestEquipTalent,
            crate::wire_opcode::RequestRecommendedBuildPath,
        ] {
            assert!(!sanitize(&mut Message::new(control, [0; 6])));
        }
    }

    #[tokio::test]
    async fn rotation_marks_only_complete_simulated_windows() {
        let temp = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        for tick in [40, 200, 399, 400] {
            tx.send(Sample {
                tick,
                checkpoint: None,
                records: vec![Message::position(1500, 1., 2.)],
                _queued_bytes: None,
            })
            .await
            .unwrap();
        }
        drop(tx);
        save(temp.path().to_owned(), 40, rx).await.unwrap();
        assert!(temp.path().join("00000000.vgr.partial").is_file());
        assert!(temp.path().join("00000002.vgr.partial").is_file());
        let data = std::fs::read(temp.path().join("00000001.vgr")).unwrap();
        let mut reader = ReplayReader::new(&data[..]);
        assert_eq!(reader.next_record().unwrap().unwrap().time, 10.);
        assert_eq!(reader.next_record().unwrap().unwrap().time, 19.95);
        assert!(reader.next_record().unwrap().is_none());
    }
    #[test]
    fn blitz_terminal_clock_uses_the_last_simulation_tick() {
        use halcyon_protocol::{EndMatchBody, EndMatchReason, WorldClockBody};
        let end = EndMatchBody {
            team_word: 1,
            reason: EndMatchReason::ScoreOrTimeLimit,
        }
        .encode_padded();
        for seconds in [315.0, 126.55] {
            let tick = (seconds * halcyon_sim::TICK_HZ as f32).round() as u64;
            let mut batch = vec![end.clone()];
            sync_terminal_clock(&mut batch, tick);
            sync_terminal_clock(&mut batch, tick);
            assert_eq!(batch.len(), 2);
            assert!(batch[0].is(Opcode::SyncWorldClock));
            assert_eq!(
                WorldClockBody::read_body(&batch[0].body).unwrap().seconds,
                seconds
            );
            assert_eq!(batch[1], end);
        }
    }

    #[test]
    fn recording_keeps_blitz_score_or_time_limit_end_match() {
        use halcyon_protocol::{EndMatchBody, EndMatchReason};

        let end = |team_word, reason| EndMatchBody { team_word, reason }.encode_padded();
        let mut finished = end(2, EndMatchReason::ScoreOrTimeLimit);
        let original = finished.clone();
        assert!(sanitize(&mut finished));
        assert_eq!(finished, original);

        assert!(!sanitize(&mut end(0, EndMatchReason::ScoreOrTimeLimit)));
        assert!(!sanitize(&mut end(1, EndMatchReason::DraftSync)));
        let mut malformed = original;
        malformed.body[5] = 1;
        assert!(!sanitize(&mut malformed));
    }

    #[tokio::test]
    async fn keyframes_rotate_before_deltas_and_partial_reconnect_keeps_remaining_effects() {
        use halcyon_protocol::{
            BuffApplication, BuffDefinition, BuffPrefix, CooldownMode, Fields, ModifyCooldownBody,
        };
        use halcyon_types::MatchHost;
        let player = Uuid::new_v4();
        let id = Uuid::new_v4();
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        rooms
            .reserve(halcyon_types::Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![player],
                teams: vec![0],
                mode: "solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        {
            let mut room = shared.lock().unwrap();
            let mut frames = Vec::new();
            let tower = room
                .world
                .entities
                .iter_views()
                .find(|actor| actor.kind == halcyon_sim::Kind::Tower && actor.team == 0)
                .unwrap();
            frames.push(
                halcyon_protocol::EntitySpawnBody::new(
                    u32::from(tower.type_id),
                    halcyon_protocol::EntitySpawnBody::STRUCTURE_SKIN,
                    u32::from(crate::replication::messages::wire_id(tower.id)),
                    24,
                    1,
                )
                .encode(),
            );
            let mut hidden = crate::replication::messages::hero_spawn_body(
                Some(&room.world),
                room.world.entities.view(1),
                &room.picks,
                room.data.as_deref(),
            );
            hidden.slot = 19;
            frames.push(hidden.encode());
            room.scene_views[0].declarations(&frames);
            assert!(!room.world.visible_index(0, 1));
        }
        let snapshot = |tick| keyframe::Snapshot::capture(&shared.lock().unwrap(), 0, tick);
        let temp = tempfile::tempdir().unwrap();
        let effects = keyframe::SharedEffects::default();
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let mut recording = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: effects.clone(),
            blitz: None,
        };
        let delta = Message::position(1500, 1., 2.);
        assert!(
            recording
                .record_scene(0, vec![delta.clone()], Some(&snapshot(0)))
                .is_ok()
        );
        effects.lock().observe(
            199,
            &[
                BuffApplication {
                    prefix: BuffPrefix::timed_self(1500, 5000, BuffDefinition::Revealed, 4.),
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .unwrap(),
                ModifyCooldownBody::from_mode(1500, 42, 2., CooldownMode::Set).encode(),
            ],
        );
        assert!(
            recording
                .record_scene(201, vec![delta.clone()], Some(&snapshot(200)))
                .is_ok()
        );
        recording
            .tx
            .try_send(Sample {
                tick: 400,
                checkpoint: None,
                records: vec![delta.clone()],
                _queued_bytes: None,
            })
            .unwrap();
        drop(recording);
        save(temp.path().to_owned(), 0, rx).await.unwrap();

        let opening = std::fs::read(temp.path().join("00000000.vgr")).unwrap();
        let mut reader = ReplayReader::new(&opening[..]);
        assert!(
            reader
                .next_record()
                .unwrap()
                .unwrap()
                .message
                .is(Opcode::MatchSettings)
        );
        let middle = std::fs::read(temp.path().join("00000001.vgr")).unwrap();
        let mut reader = ReplayReader::new(&middle[..]);
        let mut messages = Vec::new();
        loop {
            let record = reader.next_record().unwrap().unwrap();
            if record.message == delta {
                assert_eq!(record.time, 201. / 20.);
                break;
            }
            assert_eq!(record.time, 10.);
            messages.push(record.message);
        }
        assert_eq!(keyframe::prefix_len(&messages), Some(messages.len()));
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.is(Opcode::HeroSpawn))
                .count(),
            1,
            "the scene already knows the hidden hero, but its position must not enter the checkpoint"
        );
        assert!(messages.iter().any(|m| m.is(Opcode::EntitySpawn)));
        assert!(
            messages
                .iter()
                .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(app))
            if (app.prefix.duration() - 3.95).abs() < 0.01))
        );
        assert!(messages.iter().any(|m| {
            ModifyCooldownBody::read_exact(&m.body)
                .is_ok_and(|cd| m.is(Opcode::ModifyCooldown) && (cd.value - 1.95).abs() < 0.001)
        }));
        let encoded_player = player.hyphenated().to_string();
        assert!(
            !middle
                .windows(encoded_player.len())
                .any(|bytes| bytes == encoded_player.as_bytes())
        );

        let temp = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let mut reconnect = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects,
            blitz: None,
        };
        assert!(
            reconnect
                .record_scene(225, vec![delta], Some(&snapshot(225)))
                .is_ok()
        );
        drop(reconnect);
        save(temp.path().to_owned(), 225, rx).await.unwrap();
        let partial = std::fs::read(temp.path().join("00000001.vgr.partial")).unwrap();
        let mut reader = ReplayReader::new(&partial[..]);
        let start = reader.next_record().unwrap().unwrap();
        assert_eq!(start.time, 225. / 20.);
        assert!(start.message.is(Opcode::PlayerInfo));
        let active = std::iter::from_fn(|| reader.next_record().unwrap()).any(|record| {
            matches!(record.message.fields(), Ok(Fields::BuffApplication(app))
                if (app.prefix.duration() - 2.7).abs() < 0.01)
        });
        assert!(
            active,
            "the prior socket's active buff survives a partial reconnect"
        );
    }

    #[tokio::test]
    async fn filesystem_failure_closes_only_the_recorder() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        std::fs::write(&file, b"existing").unwrap();
        let mut recorder = Recorder::start(file.clone(), Uuid::new_v4(), 1, 0, Arc::default());
        tokio::time::timeout(std::time::Duration::from_secs(3), recorder.tx.closed())
            .await
            .unwrap();
        assert_eq!(
            recorder.record_scene(0, vec![Message::position(1, 0., 0.)], None),
            Err(ReplayStopReason::WriterClosed)
        );
        assert_eq!(std::fs::read(file).unwrap(), b"existing");
    }

    #[tokio::test]
    async fn overflow_stops_without_waiting_for_disk() {
        let (tx, _rx) = mpsc::channel(1);
        let mut r = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: keyframe::SharedEffects::default(),
            blitz: None,
        };
        assert!(r.record(0, vec![Message::position(1, 0., 0.)]));
        assert_eq!(
            r.record_scene(1, vec![Message::position(2, 0., 0.)], None),
            Err(ReplayStopReason::QueueCapacity)
        );
        let (tx, _rx) = mpsc::channel(1);
        let mut r = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::new(AtomicU64::new(MATCH_LIMIT)),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: keyframe::SharedEffects::default(),
            blitz: None,
        };
        assert_eq!(
            r.record_scene(2, vec![Message::position(3, 0., 0.)], None),
            Err(ReplayStopReason::MatchByteLimit)
        );
        assert_eq!(r.queued_bytes.load(Ordering::Relaxed), 0);
        r.queued_bytes.store(QUEUE_BYTE_LIMIT, Ordering::Relaxed);
        assert_eq!(
            r.record_scene(3, vec![Message::position(3, 0., 0.)], None),
            Err(ReplayStopReason::QueueCapacity)
        );
        assert_eq!(
            r.record_scene(4, vec![Message::position(3, 0., 0.); 4096], None),
            Err(ReplayStopReason::BatchByteLimit)
        );
    }

    #[tokio::test]
    async fn bounded_byte_queue_records_a_delivery_burst_and_terminal_frame() {
        let (tx, _stalled_rx) = mpsc::channel(8);
        let mut old_queue = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: keyframe::SharedEffects::default(),
            blitz: None,
        };
        for sequence in 0..8 {
            old_queue
                .record_scene(
                    2384,
                    vec![Message::position(1500, sequence as f32, 0.)],
                    None,
                )
                .unwrap();
        }
        assert_eq!(
            old_queue.record_scene(2384, vec![Message::position(1500, 8., 0.)], None),
            Err(ReplayStopReason::QueueCapacity)
        );

        let temp = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let mut recorder = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: queued_bytes.clone(),
            last_chunk: None,
            effects: keyframe::SharedEffects::default(),
            blitz: None,
        };
        // Feed the burst before polling the disk receiver. The old eight-item
        // channel stopped here even though these messages use a few KiB.
        for sequence in 0..16 {
            let movement = Message::position(1500, sequence as f32, 0.);
            recorder.record_scene(2384, vec![movement], None).unwrap();
        }
        let terminal = halcyon_protocol::EndMatchBody {
            team_word: 2,
            reason: halcyon_protocol::EndMatchReason::ScoreOrTimeLimit,
        }
        .encode_padded();
        recorder
            .record_scene(6300, vec![terminal.clone()], None)
            .unwrap();
        assert!(queued_bytes.load(Ordering::Relaxed) < QUEUE_BYTE_LIMIT);
        drop(recorder);
        save(temp.path().to_owned(), 0, rx).await.unwrap();
        assert_eq!(queued_bytes.load(Ordering::Relaxed), 0);

        let chunk = std::fs::read(temp.path().join("00000011.vgr")).unwrap();
        let mut reader = ReplayReader::new(chunk.as_slice());
        for sequence in 0..16 {
            let record = reader.next_record().unwrap().unwrap();
            assert_eq!(record.message, Message::position(1500, sequence as f32, 0.));
        }
        assert!(reader.next_record().unwrap().is_none());
        let chunk = std::fs::read(temp.path().join("00000031.vgr.partial")).unwrap();
        let mut reader = ReplayReader::new(chunk.as_slice());
        let record = reader.next_record().unwrap().unwrap();
        assert_eq!(record.time, 315.);
        assert_eq!(record.message, terminal);
    }

    #[test]
    fn retains_mask_zero_solo_lane_minions_across_all_three_lanes() {
        let mut world = halcyon_sim::World::new(7, 1);
        world.use_solo_mid_lane().unwrap();
        let mut slots = actor_slots::ActorSlots::from_roster(&world.entities);
        for _ in 0..19 * halcyon_sim::TICK_HZ {
            world.step();
        }
        let mut routes_seen = std::collections::BTreeSet::new();
        for index in 0..world.entities.len() {
            if world.entities[index].kind != halcyon_sim::Kind::Minion {
                continue;
            }
            world
                .entities
                .set_hp(index, world.entities.hp(index) - 10.0);
            let damaged = world.entities.view(index);
            let mut message = slots
                .declaration_at(&world, damaged, &[], None, false)
                .unwrap();
            assert_eq!(message.body[117], 0);
            routes_seen.insert((message.body[120], message.body[121]));
            assert!(
                sanitize(&mut message),
                "expected route {} team {} minion snapshot to be recorded",
                message.body[120],
                message.body[121]
            );
        }
        assert_eq!(
            routes_seen,
            [(0, 1), (1, 1), (2, 1), (3, 2), (4, 2), (5, 2)]
                .into_iter()
                .collect()
        );
        let mut bad = slots
            .declaration_at(
                &world,
                world
                    .entities
                    .iter_views()
                    .find(|e| e.kind == halcyon_sim::Kind::Minion && e.team == 0)
                    .unwrap(),
                &[],
                None,
                false,
            )
            .unwrap();
        for (route, team) in [(3, 1), (0, 2), (6, 1)] {
            bad.body[120] = route;
            bad.body[121] = team;
            assert!(!sanitize(&mut bad));
        }
    }

    #[tokio::test]
    async fn recorder_emits_structured_vgr_header_and_manifest_without_player_uuids() {
        let temp = tempfile::tempdir().unwrap();
        let match_id = Uuid::new_v4();
        let player_id = Uuid::new_v4();
        let metadata = RecordingMetadata {
            queue: "5v5_bots_solo".into(),
            started_at: "2026-11-21T16:00:00Z".into(),
            participants: vec![
                ReplayParticipantSummary {
                    slot: 0,
                    team: 0,
                    hero: "Ringo".into(),
                    skin: 0xf240_ebfe,
                    bot: false,
                },
                ReplayParticipantSummary {
                    slot: 1,
                    team: 1,
                    hero: "Catherine".into(),
                    skin: 0x0102_0304,
                    bot: true,
                },
            ],
        };
        let mut recorder = Recorder::start_with_metadata(
            temp.path().to_path_buf(),
            match_id,
            2,
            10,
            Arc::default(),
            metadata,
        );
        assert!(recorder.record(10, vec![Message::position(1500, 1.0, 2.0)]));
        assert!(recorder.record(210, vec![Message::position(1500, 3.0, 4.0)]));
        drop(recorder.tx);

        let match_dir = temp.path().join(match_id.to_string());
        let manifest_bytes = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(bytes) = std::fs::read(match_dir.join(REPLAY_MANIFEST_FILE))
                    && let Ok(parsed) = serde_json::from_slice::<ReplayManifest>(&bytes)
                    && parsed.chunk_count == 2
                    && parsed.duration_ticks == 201
                {
                    break bytes;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            !manifest_bytes
                .windows(36)
                .any(|w| w == player_id.to_string().as_bytes())
        );
        let manifest: ReplayManifest = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(manifest.match_id, match_id.hyphenated().to_string());
        assert_eq!(manifest.queue, "5v5_bots_solo");
        assert_eq!(manifest.started_at, "2026-11-21T16:00:00Z");
        assert_eq!(manifest.chunk_count, 2);
        assert_eq!(manifest.duration_ticks, 201);
        assert!(manifest.total_bytes > 0);
        assert_eq!(manifest.participants.len(), 2);
        assert_eq!(manifest.chunks.len(), 2);
        assert_eq!(manifest.chunks[0].index, 0);
        assert!(!manifest.chunks[0].complete);
        assert_eq!(manifest.chunks[1].index, 1);

        let segment = std::fs::read_dir(&match_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.is_dir())
            .unwrap();
        let header_bytes = std::fs::read(segment.join("header.vgr")).unwrap();
        let mut reader = ReplayReader::new(header_bytes.as_slice());
        let record = reader.next_record().unwrap().unwrap();
        let header = VgrHeaderFrame::from_message(&record.message).unwrap();
        assert_eq!(header.match_id, *match_id.as_bytes());
        assert_eq!(header.queue.trimmed_str(), Some("5v5_bots_solo"));
        assert_eq!(header.first_tick, 10);
        assert_eq!(header.generation, 2);
        assert_eq!(header.participant_count, 2);
        assert!(reader.next_record().unwrap().is_none());
    }
}

#[cfg(test)]
mod offline_ai_replay {
    use super::*;
    use crate::protocol_invariants_tests::confirm_solo_roster;
    use crate::replication::messages::wire_id;
    use halcyon_protocol::{Fields, HealthImpactType, HeroSpawnBody, ReplayParticipantSummary};
    use halcyon_sim::{CombatEvent, Event, LifecycleEvent, TICK_HZ};
    use halcyon_types::BotDifficulty;
    use std::time::Duration;

    /// The seat-zero client connection is represented by the same private delivery queue used by
    /// the socket writer. Bot control begins after the normal draft/scene preamble, before tick 1.
    #[tokio::test]
    #[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
    async fn offline_ai_blitz_generates_native_owner_replay() {
        let root = PathBuf::from(
            std::env::var_os("HALCYON_QA_AI_REPLAY_DIR")
                .expect("set HALCYON_QA_AI_REPLAY_DIR for this explicit offline run"),
        );
        assert!(
            root.is_absolute(),
            "use an absolute, separate QA output directory"
        );
        std::fs::create_dir(&root).expect("choose a fresh QA output directory");
        run_match(
            &root,
            "blitz_bots_solo",
            None,
            BotDifficulty::Medium,
            false,
            3600 * TICK_HZ,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
    async fn offline_ai_aral_generates_native_owner_replay() {
        let root = PathBuf::from(
            std::env::var_os("HALCYON_QA_AI_REPLAY_DIR")
                .expect("set HALCYON_QA_AI_REPLAY_DIR for this explicit offline run"),
        );
        assert!(root.is_absolute());
        std::fs::create_dir_all(&root).expect("create QA output directory");
        run_match(
            &root,
            "battle_royale_bots_solo",
            None,
            BotDifficulty::Medium,
            false,
            3600 * TICK_HZ,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
    async fn offline_ai_5v5_generates_native_owner_replay() {
        let root = PathBuf::from(
            std::env::var_os("HALCYON_QA_AI_REPLAY_DIR")
                .expect("set HALCYON_QA_AI_REPLAY_DIR for this explicit offline run"),
        );
        assert!(root.is_absolute());
        std::fs::create_dir_all(&root).expect("create QA output directory");
        run_match(
            &root,
            "5v5_bots_solo",
            None,
            BotDifficulty::Medium,
            false,
            600 * TICK_HZ,
        )
        .await;
    }

    // c65272bb has slots 14..18 on blue and 19..23 on red. Room seats
    // alternate teams. Both teams field Tony, with independent actor state.
    const SOLO_RISE_ROSTER: [&str; 10] = [
        "Amael", "Skye", "Inara", "Alpha", "Ardan", "Tony", "Tony", "Idris", "Varya", "Baron",
    ];

    #[tokio::test]
    async fn rise_replay_separates_compact_scene_and_padded_live_delivery() {
        let temp = tempfile::tempdir().unwrap();
        let mode = "5v5_bots_solo";
        let (rooms, id, shared, _rx, mut opening) = confirm_solo_roster(
            mode,
            Some(&SOLO_RISE_ROSTER),
            Some(BotDifficulty::Medium),
            Some(20261124),
        );
        rooms.set_replay_directory(temp.path()).unwrap();
        let (start, next) = {
            let room = shared.lock().unwrap();
            (
                keyframe::Snapshot::capture(&room, 0, 0),
                keyframe::Snapshot::capture(&room, 0, CHUNK_TICKS),
            )
        };
        // Neither a foreign actor nor nonzero control padding belongs in the replay.
        opening.extend([
            Message::known(Opcode::ConfirmSceneOwner, [0, 0, 0, 1, 1, 0]),
            Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 1]),
            Message::known(Opcode::SceneReadyConfirm, [0, 0, 0, 0, 0, 1]),
            Message::known(Opcode::RequestSceneSnapshot, [0, 1]),
        ]);
        let metadata = RecordingMetadata {
            queue: mode.into(),
            ..Default::default()
        };
        let (manifest, _) = record_replay(
            &rooms,
            temp.path(),
            id,
            CHUNK_TICKS,
            metadata,
            vec![(0, opening, Some(start)), (CHUNK_TICKS, vec![], Some(next))],
            None,
        )
        .await;
        assert_eq!(manifest.chunks.len(), 2);
        for index in 0..2 {
            let messages = rooms
                .read_replay_chunk(id, index)
                .unwrap()
                .into_iter()
                .map(|record| record.message)
                .collect::<Vec<_>>();
            let (checkpoint, live) = messages.split_at(keyframe::prefix_len(&messages).unwrap());
            let roster = &checkpoint[..10];
            for message in roster
                .iter()
                .chain(live.iter().filter(|m| m.is(Opcode::PlayerInfo)))
            {
                assert!(message.is(Opcode::PlayerInfo));
                let mut player =
                    halcyon_protocol::PlayerInfoBody::read_body(&message.body).unwrap();
                player.redact();
                let mut redacted = message.body.clone();
                player.write_body(&mut redacted).unwrap();
                assert_eq!(redacted, message.body);
            }
            // c65272bb records a 13-message opening before the first live roster.
            assert!(roster.iter().all(|m| m.body.len() == 216));
            // Independent compact 03E9 fixture, repeated at each c65272bb boundary.
            let mut settings = [0_u8; 101];
            settings[..4].copy_from_slice(&1500_u32.to_be_bytes());
            let mode = b"*GameMode_5v5_SoloBots*";
            settings[32..32 + mode.len()].copy_from_slice(mode);
            settings[100] = 1;
            assert!(checkpoint[10].is(Opcode::MatchSettings));
            assert_eq!(checkpoint[10].body, settings);
            assert_eq!(checkpoint[11].body.len(), 69);
            assert_eq!(checkpoint.last().unwrap().body, [0]);
            assert!(live.iter().all(|m| m.body.len() % 8 == 6));
            assert!(messages.iter().all(|m| !m.is(Opcode::SyncWorldClock)));
            if index == 0 {
                assert_eq!(checkpoint.len(), 13);
                assert!(
                    live[..10]
                        .iter()
                        .all(|m| m.is(Opcode::PlayerInfo) && m.body.len() == 222)
                );
                assert_eq!(
                    live.iter()
                        .filter(|m| m.is(Opcode::HeroSpawn) && m.body.len() == 750)
                        .count(),
                    10
                );
                let controls = live
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.known_opcode(),
                            Some(
                                Opcode::RequestSceneSnapshot
                                    | Opcode::ConfirmSceneOwner
                                    | Opcode::SceneLoadedDismiss
                                    | Opcode::SceneReadyConfirm
                                    | Opcode::StartMatch
                            )
                        )
                    })
                    .map(|m| m.opcode)
                    .collect::<Vec<_>>();
                assert_eq!(controls, [0x46e, 0x471, 0x470, 0x46d, 0x470, 0x3ef]);
            } else {
                assert!(
                    checkpoint
                        .iter()
                        .any(|m| m.is(Opcode::HeroSpawn) && m.body.len() == 746)
                );
                assert!(checkpoint.iter().all(|m| !m.is(Opcode::ApplyBuffCompact)));
                assert!(live.is_empty());
            }
        }
    }

    fn solo_difficulty() -> Option<BotDifficulty> {
        match std::env::var("HALCYON_QA_SOLO_DIFFICULTY") {
            Ok(name) => Some(BotDifficulty::from_wire(&name).expect("unknown Solo bot difficulty")),
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => panic!("invalid Solo bot difficulty: {error}"),
        }
    }

    #[tokio::test]
    #[ignore = "explicit 5v5 reference roster QA; set HALCYON_QA_AI_REPLAY_DIR"]
    async fn offline_ai_5v5_reference_roster() {
        let root = PathBuf::from(std::env::var_os("HALCYON_QA_AI_REPLAY_DIR").unwrap());
        assert!(root.is_absolute());
        let difficulty = solo_difficulty().unwrap_or(BotDifficulty::Medium);
        std::fs::create_dir(&root).expect("choose a fresh QA output directory");
        eprintln!("Solo Rise reference difficulty {}", difficulty.as_str());
        run_match(
            &root,
            "5v5_bots_solo",
            Some(&SOLO_RISE_ROSTER),
            difficulty,
            false,
            3600 * TICK_HZ,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "explicit offline QA batch; set HALCYON_QA_AI_REPLAY_DIR"]
    async fn offline_ai_behavior_batch() {
        let root = PathBuf::from(
            std::env::var_os("HALCYON_QA_AI_REPLAY_DIR").expect("fresh absolute output directory"),
        );
        assert!(root.is_absolute());
        std::fs::create_dir(&root).expect("choose a fresh QA output directory");
        for (heroes, difficulty) in audit::ROSTERS {
            for mode in ["standard_bots_solo", "blitz_bots_solo"] {
                run_match(&root, mode, Some(&heroes), difficulty, true, 3600 * TICK_HZ).await;
            }
        }
    }

    mod audit;
    mod campaign;
    mod fold;
    mod oracle;
    mod rise_rosters;

    async fn run_match(
        root: &Path,
        mode: &str,
        heroes: Option<&[&str]>,
        difficulty: BotDifficulty,
        write_audit: bool,
        max_ticks: u64,
    ) -> Vec<halcyon_protocol::ReplayRecord> {
        let seed = (mode == "5v5_bots_solo" && heroes.is_some()).then_some(20261124);
        let (rooms, id, shared, mut rx, mut opening) =
            confirm_solo_roster(mode, heroes, Some(difficulty), seed);
        let mut audit = write_audit.then(|| audit::Audit::new(root, id, mode, difficulty));
        let mut oracle = oracle::Oracle::from_env(id);
        rooms.set_replay_directory(root).unwrap();

        let (owner_wire, tick, winner, metadata, batches, settlement) = {
            // Run synchronously under the room lock. The regular socket tick task cannot race
            // this test's clock, and no wall-time pacing is fed to game AI.
            let mut room = shared.lock().unwrap();
            assert_eq!(room.world.tick, 0);
            assert!(!room.world.entities[0].bot);
            room.world.entities[0].bot = true;
            let id = room.world.entities[0].id;
            let mut movements = 0;
            let mut attacks = 0;
            let mut casts = 0;
            let mut damage = 0;
            let mut replay_health = super::health::ReplayHealth::default();
            let mut locomotion = super::locomotion::ReplayLocomotion::default();
            replay_health.append(&room, 0, &mut opening, true);
            oracle.observe(0, &opening);
            oracle.sample(&room.world);
            let mut batches = vec![(0, opening, Some(keyframe::Snapshot::capture(&room, 0, 0)))];
            if let Some(audit) = &mut audit {
                audit.capture(&room, &[]);
            }
            while room.world.winner.is_none() && room.world.tick < max_ticks {
                let next = room.world.tick + 1;
                let checkpoint = next
                    .is_multiple_of(CHUNK_TICKS)
                    .then(|| keyframe::Snapshot::capture(&room, 0, next));
                let events = room.tick_capturing_events();
                if let Some(audit) = &mut audit {
                    audit.capture(&room, &events);
                }
                for event in events {
                    match event {
                        Event::Combat(CombatEvent::Attack { source, .. }) if source == id => {
                            attacks += 1
                        }
                        Event::Combat(CombatEvent::Cast { source, .. }) if source == id => {
                            casts += 1
                        }
                        Event::Combat(CombatEvent::Damage { source, amount, .. })
                            if source == id && amount > 0.0 =>
                        {
                            damage += 1
                        }
                        Event::Lifecycle(LifecycleEvent::Move { id: actor, .. }) if actor == id => {
                            movements += 1
                        }
                        _ => {}
                    }
                }
                let mut messages = Vec::new();
                while let Ok(delivery) = rx.try_recv() {
                    messages.extend(delivery.into_records());
                }
                oracle.observe(room.world.tick, &messages);
                oracle.sample(&room.world);
                if checkpoint.is_some() {
                    replay_health.append(&room, 0, &mut messages, true);
                    locomotion.append(&room, 0, &mut messages, true);
                }
                if checkpoint.is_some() || !messages.is_empty() {
                    batches.push((room.world.tick, messages, checkpoint));
                }
            }
            if room.world.winner.is_some()
                && room.phase == crate::RoomPhase::Ending
                && !*room.stop.borrow()
            {
                room.finish_world();
                let mut final_messages = Vec::new();
                while let Ok(delivery) = rx.try_recv() {
                    final_messages.extend(delivery.into_records());
                }
                if !final_messages.is_empty() {
                    batches.push((room.world.tick, final_messages, None));
                }
            }
            assert!(
                movements > 0 && attacks > 0 && damage > 0,
                "seat 0 sim movement={movements} attacks={attacks} casts={casts} damage={damage}"
            );
            let metadata = RecordingMetadata {
                queue: room.queue.clone(),
                started_at: room.created.to_rfc3339(),
                participants: room
                    .picks
                    .iter()
                    .enumerate()
                    .map(|(slot, pick)| {
                        let actor = room.world.entities.view(slot);
                        ReplayParticipantSummary {
                            slot: u8::try_from(slot).unwrap(),
                            team: actor.team,
                            hero: pick.name.clone(),
                            skin: pick.skin,
                            bot: actor.bot,
                        }
                    })
                    .collect(),
            };
            if let Some(audit) = audit {
                audit.finish(&room, &metadata);
            }
            (
                u32::from(wire_id(id)),
                room.world.tick,
                room.world.winner,
                metadata,
                batches,
                keyframe::BlitzSettlement::capture(&room, 0),
            )
        };

        oracle.finish();
        let (manifest, records) =
            record_replay(&rooms, root, id, tick, metadata, batches, settlement).await;
        let owner = &manifest.participants[0];
        assert_eq!((owner.slot, owner.team, owner.bot), (0, 0, true));
        assert!(manifest.participants.iter().all(|actor| actor.bot));
        if let Some(roster) = heroes {
            assert!(
                manifest
                    .participants
                    .iter()
                    .map(|p| p.hero.as_str())
                    .eq(roster.iter().copied())
            );
        }
        assert!(records.windows(2).all(|pair| pair[0].time <= pair[1].time));
        assert!(records.iter().any(|record| {
            record.time == 0.0
                && record.message.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_unpadded_or_padded(&record.message.body)
                    .is_ok_and(|body| body.actor == owner_wire)
        }));
        if !write_audit && mode == "blitz_bots_solo" {
            assert_eq!(owner.hero, "Ringo");
            verify_ringo_hit(&records, owner_wire);
            let last_chunk = rooms
                .read_replay_chunk(id, manifest.chunks.last().unwrap().index)
                .unwrap();
            verify_blitz_terminal_chunk(&last_chunk);
        }
        if let Some(winner) = winner {
            assert!(
                records
                    .iter()
                    .any(|record| record.message.is(Opcode::PostMatchStats))
            );
            let game_over = records.last().expect("final VGR record");
            assert_eq!(game_over.time, tick as f32 / TICK_HZ as f32);
            assert!(game_over.message.is(Opcode::EndMatch));
            assert_eq!(
                game_over.message.body[..4],
                (u32::from(winner) + 1).to_be_bytes()
            );
        } else {
            assert_eq!(mode, "5v5_bots_solo", "non-5v5 mode must finish naturally");
        }
        println!(
            "AI owner replay {id}, {mode}, {:?}, tick {tick}, winner {winner:?}, {} chunks, {} records, path {}",
            difficulty,
            manifest.chunk_count,
            records.len(),
            root.join(id.to_string()).display()
        );
        records
    }

    type TickBatch = (u64, Vec<Message>, Option<keyframe::Snapshot>);

    fn reserve_offline(
        table: &SharedWireBuffInstances,
        tick: u64,
        messages: &[Message],
        checkpoint: Option<&mut keyframe::Snapshot>,
    ) -> BuffReservation {
        table.set_tick(tick);
        // This producer reserves its own ordered stream, independently of
        // the room's per-peer allocator. Freeze its generation before the
        // boundary tick can replace a reused simulation slot.
        if let Some(frame) = checkpoint {
            frame.buff_boundary = table.boundary();
        }
        table.reserve(messages)
    }

    #[tokio::test]
    async fn offline_boundary_uses_the_producers_last_grant_before_replacement() {
        use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation};
        let (_, _, shared, _, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let table = SharedWireBuffInstances::default();
        let mut snapshot = keyframe::Snapshot::capture(&shared.lock().unwrap(), 0, CHUNK_TICKS);
        let id = 0x70_0001;
        let grant = crate::abilities::hero_wire::packets::apply_buff(
            1500,
            1500,
            id,
            BuffDefinition::WeaponInfusion,
            150.,
        )
        .unwrap();
        let cancel = BuffMutation {
            target: 1500,
            instance: id,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        let instance = |m: &Message| match m.fields().unwrap() {
            Fields::BuffApplication(b) => b.prefix.instance,
            _ => panic!("expected application"),
        };
        let mut opening = vec![grant.clone(), cancel.clone(), grant.clone()];
        reserve_offline(&table, 0, &opening, None)
            .rewrite(&mut opening)
            .unwrap();
        assert_ne!(instance(&opening[0]), instance(&opening[2]));
        let mut delta = vec![cancel, grant.clone()];
        reserve_offline(&table, CHUNK_TICKS, &delta, Some(&mut snapshot))
            .rewrite(&mut delta)
            .unwrap();
        let mut prefix = vec![grant];
        table
            .reserve_checkpoint(&prefix, snapshot.buff_boundary)
            .rewrite(&mut prefix)
            .unwrap();
        assert_eq!(instance(&prefix[0]), instance(&opening[2]));
        assert_eq!(
            instance(&prefix[0]),
            delta[0].buff_mutation().unwrap().instance
        );
        assert_ne!(instance(&prefix[0]), instance(&delta[1]));
    }

    async fn record_replay(
        rooms: &Rooms,
        root: &Path,
        id: Uuid,
        tick: u64,
        metadata: RecordingMetadata,
        batches: Vec<TickBatch>,
        settlement: Option<keyframe::BlitzSettlement>,
    ) -> (ReplayManifest, Vec<halcyon_protocol::ReplayRecord>) {
        let mut recorder =
            Recorder::start_with_metadata(root.to_path_buf(), id, 1, 0, Arc::default(), metadata);
        for (tick, messages, mut checkpoint) in batches {
            wait_for_capacity(&recorder).await;
            let ends_match = messages.iter().any(|frame| frame.is(Opcode::EndMatch));
            let reserved =
                reserve_offline(&recorder.wire_buffs, tick, &messages, checkpoint.as_mut());
            recorder
                .record_scene_with_settlement(
                    tick,
                    messages,
                    Some(reserved),
                    checkpoint.as_ref(),
                    settlement.as_ref().filter(|_| ends_match),
                )
                .unwrap();
        }
        // Closing the sender lets the regular writer finish the final partial chunk and header.
        drop(recorder);
        read_finished_replay(rooms, id, tick).await
    }

    // An offline producer can run faster than disk. Keep the live recorder's
    // bounded queue and wait between ticks without holding the room lock.
    async fn wait_for_capacity(recorder: &Recorder) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while recorder.queued_bytes.load(Ordering::Relaxed) > QUEUE_BYTE_LIMIT / 2
                || recorder.tx.capacity() == 0
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("native replay writer drains its queue");
    }

    async fn read_finished_replay(
        rooms: &Rooms,
        id: Uuid,
        tick: u64,
    ) -> (ReplayManifest, Vec<halcyon_protocol::ReplayRecord>) {
        let manifest = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(manifest) = rooms.replay_manifest(id)
                    && manifest
                        .chunks
                        .last()
                        .is_some_and(|chunk| chunk.last_tick == tick)
                    && rooms
                        .read_replay_header(id)
                        .is_ok_and(|header| header.is_some())
                {
                    break manifest;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("native replay is readable through the existing playback API");
        let records: Vec<_> = manifest
            .chunks
            .iter()
            .flat_map(|chunk| rooms.read_replay_chunk(id, chunk.index).unwrap())
            .collect();
        (manifest, records)
    }

    fn verify_blitz_terminal_chunk(records: &[halcyon_protocol::ReplayRecord]) {
        let mut actors: BTreeMap<u32, halcyon_protocol::ItemStacks> = BTreeMap::new();
        for record in records {
            let message = &record.message;
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
                    actors
                        .entry(spawn.actor)
                        .or_default()
                        .extend(spawn.inventory_stacks().unwrap());
                }
                Some(Opcode::ItemGrant) => {
                    let (grant, _) =
                        halcyon_protocol::ItemGrantBody::read_with_padding(&message.body).unwrap();
                    if let Some(items) = actors.get_mut(&grant.actor) {
                        grant.apply_to(items);
                    }
                }
                Some(Opcode::ItemActivated) => {
                    if let Some((actor, handle)) = message.self_targeted_item()
                        && let Some(items) = actors.get_mut(&actor)
                    {
                        halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
                    }
                }
                Some(Opcode::ConsumeItem) => {
                    let (consume, _) =
                        halcyon_protocol::ConsumeItemBody::read_with_padding(&message.body)
                            .unwrap();
                    if let Some(items) = actors.get_mut(&consume.actor) {
                        consume.apply_to(items);
                    }
                }
                Some(Opcode::PostMatchStats) => {
                    let Fields::MatchStatistics(stats) = message.fields().unwrap() else {
                        panic!("expected terminal statistics");
                    };
                    assert_eq!(actors.len(), 6);
                    for slot in 0..6 {
                        let hero = stats.slot(slot).unwrap();
                        // 03F3 retains both free tools. 048D only lists purchases.
                        let mut items = actors.remove(&hero.player).unwrap();
                        for starter in [
                            halcyon_sim::AralStarter::HealingFlask,
                            halcyon_sim::AralStarter::VisionTotem,
                        ] {
                            let grant = starter.grant();
                            assert_eq!(
                                items.remove(&grant.instance),
                                Some(halcyon_protocol::ItemStack::single(grant.template)),
                                "missing {starter:?} on actor {}",
                                hero.player
                            );
                        }
                        let mut visible_items =
                            items.into_values().map(|s| s.template).collect::<Vec<_>>();
                        let mut authoritative_items = hero
                            .items
                            .into_iter()
                            .filter(|&item| item != 0xffff)
                            .collect::<Vec<_>>();
                        visible_items.sort_unstable();
                        authoritative_items.sort_unstable();
                        assert_eq!(
                            visible_items, authoritative_items,
                            "terminal actor {}",
                            hero.player
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
        panic!("missing terminal statistics");
    }

    fn verify_ringo_hit(records: &[halcyon_protocol::ReplayRecord], owner_wire: u32) {
        let ringo = halcyon_data::hero_basic_attack_profile_by_raw(
            halcyon_data::EntityTemplate::Ringo.as_raw(),
        )
        .expect("Ringo basic-attack profile");
        let selectors = [
            ringo.selector_for_swing(false),
            ringo.selector_for_swing(true),
        ];
        assert!(
            records.iter().enumerate().any(|(index, record)| {
                let Ok(Fields::AbilityAction {
                    actor,
                    reference: target,
                    selector,
                    ..
                }) = record.message.fields()
                else {
                    return false;
                };
                record.message.is(Opcode::PlayTargetAbility)
                && actor == owner_wire
                && selectors.contains(&selector)
                && records[index + 1..]
                    .iter()
                    .take_while(|impact| impact.time <= record.time + 0.4)
                    .any(|impact| matches!(
                        impact.message.fields(),
                        Ok(Fields::HealthImpact { source, target: victim, operand, byte, .. })
                            if source == owner_wire && victim == target && operand < 0.0
                                && HealthImpactType::from_raw(byte) == HealthImpactType::Weapon
                    ))
            }),
            "Ringo basic attack and same-target weapon impact on the owner wire"
        );
    }

    #[test]
    fn stack_recording_preserves_world_actor_updates_and_checks_padding() {
        // Continuous ARAL +877, 1102a102 #4372 and 1104a104 #2516.
        for body in [
            [0, 0, 7, 215, 0, 0, 46, 58, 0, 0, 0, 2, 0, 0],
            [0, 0, 8, 41, 0, 0, 44, 252, 0, 0, 0, 2, 0, 0],
        ] {
            let mut update = Message::known(Opcode::ModifyBuffStack, body);
            assert!(sanitize(&mut update));
            assert_eq!(update.body, body);
            *update.body.last_mut().unwrap() = 1;
            assert!(!sanitize(&mut update));
            update.body.pop();
            assert!(!sanitize(&mut update));
            update.body.pop();
            assert!(sanitize(&mut update));
        }
    }

    #[test]
    fn stack_recording_checks_actor_and_instance_domains_independently() {
        for (target, instance, valid) in [
            (1499, 11834, false),
            (2007, 1499, false),
            (65536, 11834, false),
            (u32::MAX, 11834, false),
            (1510, 70000, true),
            (3024, 70001, true),
            (40000, 70002, true),
        ] {
            let message = halcyon_protocol::BuffStack {
                target,
                instance,
                count: 0,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            assert_eq!(is_recordable_message(message), valid, "{target}/{instance}");
        }
    }

    #[test]
    fn sprint8_recording_accepts_5v5_stacks_surrender_boards_and_shop_active_items() {
        // 5v5 actor 1509 buff stacks > 12 and 0 clear must not be silently dropped.
        for count in [0u32, 25u32] {
            let stack = halcyon_protocol::BuffStack {
                target: 1509,
                instance: 9001,
                count,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            assert!(
                is_recordable_message(stack),
                "5v5 ModifyBuffStack count={count} must be recordable"
            );
        }

        // 5-seat surrender board must be recordable alongside 3-seat ARAL board.
        let five_seat = Message::team_surrender_board(
            2,
            1,
            30.0,
            &[1501, 1503, 1505, 1507, 1509],
            &[1, 0, 0, 0, 0],
            &[120.0; 5],
        )
        .unwrap();
        assert!(is_recordable_message(five_seat));

        // 5v5 actor 1509 ActorUndead, EquipTalent, ReorderItem, and shop Position/Target items.
        assert!(is_recordable_message(
            halcyon_protocol::ActorUndeadBody { actor: 1509 }.encode()
        ));
        assert!(is_recordable_message(
            halcyon_protocol::EquippedTalent {
                actor: 1509,
                selection: halcyon_protocol::TalentSelection::Slot0,
                level: 1,
            }
            .encode()
        ));
        let shop_pos_item = halcyon_protocol::ItemAction::Activation {
            actor: 1509,
            instance: 55_123,
            target_word: u32::MAX,
            coordinate_bits: [10.0f32.to_bits(), (-5.0f32).to_bits()],
            mode: halcyon_protocol::ItemActivationMode::Position,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        assert!(is_recordable_message(shop_pos_item));
        let shop_target_item = halcyon_protocol::ItemAction::Activation {
            actor: 1509,
            instance: 55_124,
            target_word: 1508,
            coordinate_bits: [0, 0],
            mode: halcyon_protocol::ItemActivationMode::Target,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        assert!(is_recordable_message(shop_target_item));
    }
}
