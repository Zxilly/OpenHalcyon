//! Buff instances as clients see them.
//!
//! Outgoing frames replace internal keys with compact match IDs after the
//! last consumer that compares internal instances. Ordinary effects get a
//! fresh ID per grant. Permanent controller slots keep their ID across a
//! cancellation, but each grant still has a separate lifetime.

use crate::abilities::hero_wire::idris;
use crate::modes::scene::{hero_passives, spawn_stage::periodic_instance};
use halcyon_protocol::{BuffChange, BuffDefinition, BuffPrefix, Fields, Message, Opcode};
use halcyon_sim::TICK_HZ;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

/// First ID given to a dynamic effect. The structure openings of every map own
/// fixed IDs below it, up to 6,565 on the outer turrets of Rise. The 58,000 IDs
/// from here to `u16::MAX` outlast a match, so the high half of the instance
/// word stays zero.
const FIRST_DYNAMIC_INSTANCE: u32 = 7_000;
const FIRST_WIDE_INSTANCE: u32 = u16::MAX as u32 + 1;
/// An 041C without an owning buff carries this instead of an instance.
const NO_INSTANCE: u32 = u32::MAX;
/// Retain ended grants for delayed checkpoint rendering and late references.
const GRANT_RETENTION_TICKS: u64 = 60 * TICK_HZ;

const TARGET: Range<usize> = 0..4;
/// 043E/043F carry target, source and binary16 duration before the instance.
const APPLIED_INSTANCE_OFFSET: usize = 10;
const APPLIED_DEFINITION: Range<usize> = 14..16;
/// Mutations and 041C name the instance immediately after the actor.
const REFERENCED_INSTANCE_OFFSET: usize = 4;

fn seconds(tick: u64) -> f64 {
    tick as f64 / TICK_HZ as f64
}

fn control_grant(prefix: BuffPrefix) -> bool {
    matches!(
        BuffDefinition::from_raw(prefix.definition),
        Some(BuffDefinition::Stunned | BuffDefinition::Slow | BuffDefinition::Taunt)
    )
}

/// The generic stun, slow and taunt timers can be restored from the
/// simulation clock. Subtracting elapsed time from their rounded binary16
/// grant can leave a positive duration at expiry (0.3 s is 0x34cd).
/// Retain the original clock for non-tick grants and ambiguous encodings.
pub(crate) fn effect_deadline(tick: u64, prefix: BuffPrefix, update: Option<f32>) -> f64 {
    let duration = update.unwrap_or_else(|| prefix.duration());
    let observed = seconds(tick) + f64::from(duration);
    if !control_grant(prefix) {
        return observed;
    }
    let steps = (duration * TICK_HZ as f32).round() as u64;
    let matches = |candidate| {
        let value = seconds(candidate) as f32;
        if update.is_some() {
            // 0441 carries an uncompressed float.
            return duration == value;
        }
        let mut grant = prefix;
        grant.set_duration(value);
        // ARAL's live 22 truncates. Reconnect and Solo grants round.
        grant.duration_bits == prefix.duration_bits
            || (prefix.definition == BuffDefinition::Stunned.as_raw()
                && BuffPrefix::truncated_duration_bits(value) == prefix.duration_bits)
    };
    if steps > 0 && matches(steps) && !matches(steps - 1) && !matches(steps.saturating_add(1)) {
        seconds(tick.saturating_add(steps))
    } else {
        observed
    }
}

/// Independent producers can pick the same low number for different actors.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    target: u32,
    internal: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Application { definition: u16 },
    Duration,
    End,
    Reference,
}

/// The internal instance one message names.
#[derive(Clone, Copy)]
struct Subject {
    offset: usize,
    key: Key,
    role: Role,
}

impl Subject {
    /// Read an internal instance before the single rewrite at the output boundary.
    fn read(message: &Message) -> Option<Self> {
        let (offset, role) = match message.known_opcode()? {
            Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
                let definition = message.body.get(APPLIED_DEFINITION)?;
                let definition = u16::from_be_bytes(definition.try_into().ok()?);
                (APPLIED_INSTANCE_OFFSET, Role::Application { definition })
            }
            Opcode::ModifyBuffDuration => (REFERENCED_INSTANCE_OFFSET, Role::Duration),
            Opcode::CancelBuff | Opcode::TimeoutBuff => (REFERENCED_INSTANCE_OFFSET, Role::End),
            Opcode::ModifyBuffStack | Opcode::DecrementBuffStack | Opcode::ModifyActorAttribute => {
                (REFERENCED_INSTANCE_OFFSET, Role::Reference)
            }
            _ => return None,
        };
        let word = |range: Range<usize>| {
            let bytes = message.body.get(range)?;
            Some(u32::from_be_bytes(bytes.try_into().ok()?))
        };
        let key = Key {
            target: word(TARGET)?,
            internal: word(offset..offset + size_of::<u32>())?,
        };
        (key.internal != NO_INSTANCE).then_some(Self { offset, key, role })
    }
}

/// One application of an effect, from its 043E/043F to its end.
struct Grant {
    wire: u32,
    /// None while only references have named the instance.
    definition: Option<u16>,
    heartthrob_source: Option<u32>,
    /// A permanent self controller in the scene's periodic namespace.
    controller: bool,
    /// Inventory controllers can share a definition with a simulation grant.
    cleared_by_death: bool,
    created: u64,
    sequence: u64,
    /// Local expiry on the client. None is an indefinite effect.
    expires: Option<u64>,
    // Unlike slot expiry this is never shortened by another generation.
    checkpoint_end: Option<f64>,
    released: Option<u64>,
}

impl Grant {
    // Withdraw's countdown is only the channel indicator. Its explicit
    // 0445 still owns the removal after 0446, just like native f24=0.
    fn timeout_removes(&self) -> Option<bool> {
        let def = self.definition?;
        let flags = halcyon_protocol::NativeBuffFlags::from_raw(def)?;
        Some(def != BuffDefinition::Withdraw.as_raw() && flags.client_expires_on_timeout())
    }

    fn expired_at_seek(&self, tick: u64) -> bool {
        use crate::transport::recording::CHUNK_TICKS;
        let start = tick - tick % CHUNK_TICKS;
        // A seed expires on its advertised timer. Its owner can leave
        // sight between chunks, so the next prefix need not declare the
        // child. Early detonations and continuous delivery still need 0445.
        let cutoff = if self.definition == Some(BuffDefinition::PetalSeedLandMine.as_raw()) {
            tick
        } else {
            start
        };
        self.created < start
            && self
                .checkpoint_end
                .is_some_and(|end| end <= seconds(cutoff))
            && !self
                .definition
                .and_then(BuffDefinition::from_raw)
                .is_some_and(|def| {
                    def == BuffDefinition::SpawnStageMatchStartShoppingDelay
                        || crate::abilities::hero_wire::alpha::is_overload(def)
                })
    }

    fn controller_slot(message: &Message) -> bool {
        let Ok(Fields::BuffApplication(buff)) = message.fields() else {
            return false;
        };
        let prefix = buff.prefix;
        let Some(hero) = prefix
            .target
            .checked_sub(u32::from(super::messages::wire_id(0)))
        else {
            return false;
        };
        super::slots::tower_aggro::hero_index(hero).is_some()
            && BuffDefinition::from_raw(prefix.definition)
                .is_some_and(|definition| prefix.instance == periodic_instance(definition, hero))
            && hero_passives::persists_through_death(prefix)
            && hero_passives::increment_capacity(&buff).is_none()
    }

    fn names(&self, definition: u16) -> bool {
        self.definition.is_none_or(|known| known == definition)
    }

    fn end(&self) -> Option<u64> {
        self.released.into_iter().chain(self.expires).min()
    }

    fn live(&self, tick: u64) -> bool {
        self.end().is_none_or(|end| tick < end)
    }
}

/// A connection generation is unique within a room. Observers have their own IDs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Viewer {
    Peer(u64),
    Observer(uuid::Uuid),
}

#[derive(Clone)]
struct Binding {
    subject: Subject,
    opcode: Opcode,
    instance: BoundInstance,
}

#[derive(Clone, Copy)]
enum BoundInstance {
    Known(u32),
    /// A seek can omit the continuous end at the next chunk boundary.
    BoundaryRefresh {
        wire: u32,
        remaining: f32,
    },
    /// A continuous stream closes an expired field pulse before replacing
    /// it. A standalone scene cannot name a pulse that ended before seek.
    ContinuousEnd(u32),
    /// Consume the reservation position without mutating an unseen grant.
    Unseen,
    /// The debit in this receipt needs the corresponding path and range.
    RestoreCrystalPath(u32),
    Rose(RoseContact),
}

// The simulation and checkpoints keep one aggregate Heartthrob. Retail
// delivers an independent instance for a Rose hit, even on a marked unit
// (8454884c #17596..99, #17623..26 and 2f7085e8 #34051..53).
#[derive(Clone, Copy)]
struct RoseContact {
    source: u32,
    target: u32,
    marker: u32,
    mark: u32,
}

impl RoseContact {
    fn impact(source: u32, target: u32, batch: &[Message]) -> Option<usize> {
        batch.iter().rposition(|m| {
            m.is(Opcode::HealthImpact)
                && halcyon_protocol::ImpactBody::read_body(&m.body).is_ok_and(|h| {
                    (h.source, h.target, h.word, h.byte)
                        == (source, target, super::impact::ROSE_CRYSTAL, 1)
                        && h.operand < 0.
                })
        })
    }

    fn emit(self, batch: &mut Vec<Message>) -> Result<(), ErrorKind> {
        let Some(hit) = Self::impact(self.source, self.target, batch) else {
            return Ok(());
        };
        let vamp = batch.get(hit + 1).is_some_and(|m| {
            m.is(Opcode::HealthImpact)
                && halcyon_protocol::ImpactBody::read_body(&m.body).is_ok_and(|h| {
                    h.target == self.source && h.source == u32::MAX && h.operand > 0.
                })
        });
        // Buff_Blackfeather_HitByRoseOffensive in kindred_buffs_table.json.
        const HIT_BY_ROSE_OFFENSIVE: u16 = 645;
        let compact = |definition, instance, seconds| {
            halcyon_protocol::BuffApplication {
                prefix: BuffPrefix {
                    target: self.target,
                    source: self.source,
                    instance,
                    definition,
                    duration_bits: BuffPrefix::truncated_duration_bits(seconds),
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .map_err(|e| e.kind())
        };
        let at = hit + 1 + usize::from(vamp);
        batch.splice(
            at..at,
            [
                compact(HIT_BY_ROSE_OFFENSIVE, self.marker, 0.1)?,
                compact(
                    BuffDefinition::BlackfeatherHeartThrob.as_raw(),
                    self.mark,
                    7.,
                )?,
            ],
        );
        Ok(())
    }
}

/// Filters may drop records and add unrelated ones before encoding. Keep the
/// ordered subsequence of instance-bearing records, including repeated keys.
#[derive(Clone, Default)]
pub(crate) struct BuffReservation(Option<Arc<[Binding]>>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Continuous,
    Standalone,
}

impl BuffReservation {
    /// The offline recorder groups all deliveries for a seat into one tick.
    #[cfg(test)]
    pub(crate) fn combine(parts: Vec<Self>) -> Option<Self> {
        match parts.len() {
            0 => None,
            1 => parts.into_iter().next(),
            _ => Some(Self(Some(
                parts
                    .iter()
                    .filter_map(|part| part.0.as_deref())
                    .flatten()
                    .cloned()
                    .collect(),
            ))),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn rewrite(&self, messages: &mut Vec<Message>) -> Result<(), ErrorKind> {
        self.project(messages, Stream::Standalone)
    }

    fn project(&self, messages: &mut Vec<Message>, stream: Stream) -> Result<(), ErrorKind> {
        let mut bindings = self.0.as_deref().unwrap_or_default().iter();
        let mut restores = Vec::new();
        let mut roses = Vec::new();
        rewrite_visible(messages, |message, subject| {
            let binding = bindings
                .find(|b| {
                    b.subject.key == subject.key
                        && b.subject.role == subject.role
                        && message.is(b.opcode)
                })
                .ok_or(ErrorKind::InvalidData)?;
            match binding.instance {
                BoundInstance::Known(wire) => Ok(Some(wire)),
                BoundInstance::BoundaryRefresh { wire, remaining } => {
                    if stream == Stream::Standalone {
                        let mut update = message.buff_mutation().ok_or(ErrorKind::InvalidData)?;
                        update.change = BuffChange::Duration(remaining);
                        *message = update.to_message().map_err(|e| e.kind())?;
                    }
                    Ok(Some(wire))
                }
                BoundInstance::ContinuousEnd(wire) => {
                    Ok((stream == Stream::Continuous).then_some(wire))
                }
                BoundInstance::Unseen => Ok(None),
                BoundInstance::Rose(contact) => {
                    roses.push(contact);
                    Ok(None)
                }
                BoundInstance::RestoreCrystalPath(wire) => {
                    restores.push((subject.key.target, wire));
                    Ok(Some(wire))
                }
            }
        })?;
        for contact in roses {
            contact.emit(messages)?;
        }
        for (actor, wire) in restores {
            let end = messages
                .iter()
                .position(|m| {
                    m.is(Opcode::CancelBuff)
                        && m.buff_mutation()
                            .is_some_and(|b| b.target == actor && b.instance == wire)
                })
                .ok_or(ErrorKind::InvalidData)?;
            let buy = messages[..end]
                .iter()
                .rposition(|m| {
                    m.is(Opcode::BuyItem)
                        && matches!(m.fields(), Ok(Fields::ShopRequest { actor: buyer, .. }) if buyer == actor)
                })
                .ok_or(ErrorKind::InvalidData)?;
            let path = idris::crystal_path_snapshot(actor, wire).ok_or(ErrorKind::InvalidData)?;
            messages.splice(buy..buy, path);
        }
        Ok(())
    }

    pub(crate) fn rewritten<'a>(
        &self,
        messages: &'a [Message],
    ) -> Result<Cow<'a, [Message]>, ErrorKind> {
        if self.is_empty() {
            return Ok(Cow::Borrowed(messages));
        }
        let mut copy = messages.to_vec();
        self.project(&mut copy, Stream::Continuous)?;
        Ok(Cow::Owned(copy))
    }
}

fn rewrite_visible(
    messages: &mut Vec<Message>,
    mut resolve: impl FnMut(&mut Message, Subject) -> Result<Option<u32>, ErrorKind>,
) -> Result<(), ErrorKind> {
    let mut result = Ok(());
    messages.retain_mut(|message| {
        if result.is_err() {
            return true;
        }
        let Some(subject) = Subject::read(message) else {
            return true;
        };
        match resolve(message, subject) {
            Ok(None) => return false,
            Ok(Some(wire)) => result = write_instance(message, subject, wire),
            Err(error) => result = Err(error),
        }
        true
    });
    result
}

fn write_instance(message: &mut Message, subject: Subject, wire: u32) -> Result<(), ErrorKind> {
    if wire == NO_INSTANCE {
        return Err(ErrorKind::InvalidData);
    }
    message.body[subject.offset..subject.offset + size_of::<u32>()]
        .copy_from_slice(&wire.to_be_bytes());
    Ok(())
}

// The VGR timestamp and 0441 duration are independent binary32 fields.
// A tick-aligned refresh can therefore extend beyond a seek boundary
// even though its 0445 is continuous-only. Encode the exact interval
// from the stored timestamp in that case. Leave fractional timers alone.
fn boundary_refresh(tick: u64, message: &Message) -> Option<f32> {
    use crate::transport::recording::CHUNK_TICKS;
    let BuffChange::Duration(duration) = message.buff_mutation()?.change else {
        return None;
    };
    let steps = (duration * TICK_HZ as f32).round() as u64;
    let end = tick.checked_add(steps)?;
    if steps == 0 || !end.is_multiple_of(CHUNK_TICKS) || duration != seconds(steps) as f32 {
        return None;
    }
    let at = f64::from(tick as f32 / TICK_HZ as f32);
    let remaining = seconds(end) - at;
    (remaining > 0. && remaining < f64::from(duration) && f64::from(remaining as f32) == remaining)
        .then_some(remaining as f32)
}

type Slot = (Key, usize);

/// The last delivery belongs to one connection. A different seat can
/// replace the same internal slot while this viewer still holds it.
struct Delivery {
    sequence: u64,
    ended: Option<u64>,
    // Equipped boots retain the live debit through death. The scene
    // only declares the intrinsic Travel controller on living heroes.
    travel_death: Option<u64>,
}

struct WireBuffInstances {
    current_tick: u64,
    sequence: u64,
    /// Offline streams without Peer::send retain the connection identified
    /// by their opening MatchSettings for subsequent headerless deliveries.
    #[cfg(test)]
    direct_peer: u64,
    /// Each viewer walks this tick's replacements independently. The last
    /// grant in each history is the room's current application.
    cursor: HashMap<(Viewer, Key), usize>,
    /// Unlike a history index, the sequence survives retention compaction.
    /// A different viewer can release this grant while we still display it.
    delivered: HashMap<(Viewer, Key), Delivery>,
    fallen_heroes: HashSet<u32>,
    next_sweep: u64,
    next_wire_buff_instance: u32,
    // Wire-only grants have no simulation key. Allocate them from the
    // opposite end of the compact band without renumbering persistent grants.
    transient_end: u32,
    rose_contacts: HashMap<(u32, u32), RoseContact>,
    /// In creation order for each key.
    grants: HashMap<Key, Vec<Grant>>,
    /// The target that last received an instance, for references that name
    /// another actor.
    targets: HashMap<u32, u32>,
    /// Low IDs already on the wire. The opening claims its own first.
    fixed: HashSet<u32>,
}

impl Default for WireBuffInstances {
    fn default() -> Self {
        Self {
            current_tick: 0,
            sequence: 0,
            #[cfg(test)]
            direct_peer: 0,
            cursor: HashMap::new(),
            delivered: HashMap::new(),
            fallen_heroes: HashSet::new(),
            next_sweep: GRANT_RETENTION_TICKS,
            next_wire_buff_instance: FIRST_DYNAMIC_INSTANCE,
            transient_end: FIRST_WIDE_INSTANCE,
            rose_contacts: HashMap::new(),
            grants: HashMap::new(),
            targets: HashMap::new(),
            fixed: HashSet::new(),
        }
    }
}

impl WireBuffInstances {
    fn set_tick(&mut self, tick: u64, anchors: impl Iterator<Item = (u32, u32)>) {
        if tick > self.current_tick {
            // Death clears these grants without a cancel. Wait until every
            // viewer has reserved the final references on the death tick.
            if !self.fallen_heroes.is_empty() {
                for (key, grants) in &mut self.grants {
                    if self.fallen_heroes.contains(&key.target)
                        && let Some(grant) = grants.last_mut()
                        && grant.cleared_by_death
                    {
                        grant.released.get_or_insert(self.current_tick);
                    }
                }
                self.fallen_heroes.clear();
            }
            self.cursor.clear();
            self.rose_contacts.clear();
            self.current_tick = tick;
        }
        if self.current_tick < self.next_sweep {
            return;
        }
        let pinned: HashSet<_> = anchors
            .map(|(target, internal)| Key { target, internal })
            .collect();
        let last_sweep = self.next_sweep - GRANT_RETENTION_TICKS;
        self.next_sweep = self.current_tick + GRANT_RETENTION_TICKS;
        self.grants.retain(|key, grants| {
            // A later recipe can reclaim a controller even minutes after a
            // sale. Pin only its last generation, not every use of the ID.
            let last = grants.last().unwrap();
            let anchor = (last.controller || pinned.contains(key)).then_some(last.sequence);
            grants.retain(|grant| {
                Some(grant.sequence) == anchor || grant.end().is_none_or(|end| end >= last_sweep)
            });
            !grants.is_empty()
        });
        let grants = &self.grants;
        self.delivered.retain(|(_, key), delivery| {
            grants.get(key).is_some_and(|history| {
                history
                    .binary_search_by_key(&delivery.sequence, |g| g.sequence)
                    .is_ok()
            })
        });
        self.targets
            .retain(|&internal, &mut target| grants.contains_key(&Key { target, internal }));
    }

    fn deadline(tick: u64, seconds: f32) -> Option<u64> {
        // Includes the binary16 infinite duration (-1, 0xBC00).
        (seconds.is_finite() && seconds >= 0.).then(|| {
            let ticks = (seconds * TICK_HZ as f32).ceil() as u64;
            tick.saturating_add(ticks)
        })
    }

    fn key(&self, subject: Subject) -> Key {
        let mut key = subject.key;
        if !matches!(subject.role, Role::Application { .. })
            && !self.grants.contains_key(&key)
            && let Some(target) = self.targets.get(&key.internal)
        {
            key.target = *target;
        }
        key
    }

    fn live_slot(&self, viewer: Viewer, subject: Subject, remaining: &[Message]) -> Option<Slot> {
        let key = self.key(subject);
        let grants = self.grants.get(&key)?;
        let latest = grants.len() - 1;
        let seen = self.cursor.get(&(viewer, key)).copied();
        let held = || {
            let delivery = self.delivered.get(&(viewer, key))?;
            if subject.role == Role::End
                && delivery.ended.is_some_and(|end| end < self.current_tick)
            {
                return None;
            }
            grants
                .binary_search_by_key(&delivery.sequence, |g| g.sequence)
                .ok()
        };
        let tick = self.current_tick;
        let index = match subject.role {
            Role::Application { definition } => {
                // After this viewer ends a grant, another viewer may already
                // have reserved its successor, even within this very tick.
                let index = match seen {
                    Some(i) if grants[i].released.is_some() || i < latest => {
                        // A viewer catching up may have skipped several older
                        // replacements. Its next apply belongs to this tick.
                        (i + 1).max(grants.partition_point(|g| g.created < tick))
                    }
                    // An entire apply/end/apply sequence can be fanned out
                    // seat by seat. A lone late declaration takes the latest.
                    None if latest > 0 && grants[latest].created == tick => {
                        let later = remaining
                            .iter()
                            .filter_map(Subject::read)
                            .filter(|s| s.key == key && matches!(s.role, Role::Application { .. }))
                            .count();
                        latest
                            .saturating_sub(later)
                            .max(grants.partition_point(|g| g.created < tick))
                    }
                    _ => latest,
                };
                let grant = grants.get(index)?;
                if !grant.names(definition) {
                    // A live permanent fixed map aura (e.g. RiverAuraChecker)
                    // can share a low internal ID with a later dynamic buff.
                    // Rejoins and late viewers must still match the fixed grant.
                    if seen.is_none()
                        && let Some(fixed_idx) = grants.iter().rposition(|g| {
                            g.wire < FIRST_DYNAMIC_INSTANCE
                                && g.expires.is_none()
                                && g.released.is_none()
                                && g.names(definition)
                        })
                    {
                        return Some((key, fixed_idx));
                    }
                    return None;
                }
                if index == latest
                    && (grant.released.is_some() || !(grant.live(tick) || grant.created == tick))
                {
                    return None;
                }
                index
            }
            Role::End => held()?,
            Role::Duration | Role::Reference => seen.or_else(held).unwrap_or(latest),
        };
        Some((key, index))
    }

    /// Checkpoints describe the scene at capture, even when the following
    /// step has the same tick label. A checkpoint-only grant can be first
    /// encountered later, when the recorder renders the scene.
    fn snapshot_slot(&self, subject: Subject, boundary: u64) -> Option<Slot> {
        let key = self.key(subject);
        let grants = self.grants.get(&key)?;
        let matches = |grant: &Grant| match subject.role {
            Role::Application { definition } => grant.names(definition),
            _ => true,
        };
        grants
            .iter()
            .rposition(|g| g.sequence <= boundary && matches(g))
            .or_else(|| grants.iter().position(matches))
            .map(|index| (key, index))
    }

    fn lookup(&self, subject: Subject) -> Result<Option<u32>, ErrorKind> {
        if let Some((key, index)) = self.snapshot_slot(subject, self.sequence) {
            Ok(Some(self.grants[&key][index].wire))
        } else if subject.key.internal < FIRST_DYNAMIC_INSTANCE {
            // Built-in structures have fixed, client-known instances.
            Ok(Some(subject.key.internal))
        } else if subject.role == Role::End {
            Ok(None)
        } else {
            Err(ErrorKind::InvalidData)
        }
    }

    fn grant(&mut self, subject: Subject, message: &Message) -> Option<Slot> {
        let Key { target, internal } = subject.key;
        let definition = match subject.role {
            Role::Application { definition } => Some(definition),
            // Nothing dynamic is known by this low ID. It names a structure.
            _ if internal < FIRST_DYNAMIC_INSTANCE => return None,
            _ => None,
        };
        // b98d3255 #19285..92 and 8454884c #82226..33. A cancel ends
        // the generation selected by live_slot, not the controller's ID.
        let controller = definition.is_some() && Grant::controller_slot(message);
        let previous = self
            .grants
            .get(&subject.key)
            .and_then(|history| history.last());
        let wire = if let Some(previous) = previous
            && controller
            && previous.controller
            && previous.definition == definition
            && previous.released.is_some()
            && !previous.live(self.current_tick)
        {
            previous.wire
        } else if internal < FIRST_DYNAMIC_INSTANCE && self.fixed.insert(internal) {
            internal
        } else {
            if self.next_wire_buff_instance == self.transient_end {
                self.next_wire_buff_instance = FIRST_WIDE_INSTANCE;
            }
            let wire = self.next_wire_buff_instance;
            if wire == NO_INSTANCE {
                return None;
            }
            self.next_wire_buff_instance += 1;
            wire
        };
        let grants = self.grants.entry(subject.key).or_default();
        // An implicit definition change also ends an indefinite predecessor,
        // unless that predecessor is a fixed low-ID map/structure opening
        // effect that a later dynamic buff collided with.
        if let Some(previous) = grants.last_mut()
            && previous.live(self.current_tick)
            && !(previous.wire < FIRST_DYNAMIC_INSTANCE
                && previous.expires.is_none()
                && previous.definition != definition)
        {
            previous.expires = Some(self.current_tick);
        }
        self.sequence += 1;
        grants.push(Grant {
            sequence: self.sequence,
            wire,
            definition,
            heartthrob_source: None,
            controller,
            cleared_by_death: false,
            created: self.current_tick,
            expires: None,
            checkpoint_end: None,
            released: None,
        });
        let slot = (subject.key, grants.len() - 1);
        self.targets.insert(internal, target);
        Some(slot)
    }

    fn application_lifetime(tick: u64, message: &Message) -> (Option<u64>, bool) {
        let Ok(Fields::BuffApplication(buff)) = message.fields() else {
            return (None, false);
        };
        let expires = if hero_passives::increment_capacity(&buff).is_some()
            || hero_passives::transient_launcher(buff.prefix)
        {
            Some(tick)
        } else {
            Self::deadline(tick, buff.prefix.duration())
        };
        let cleared = halcyon_protocol::NativeBuffFlags::from_raw(buff.prefix.definition)
            .is_some_and(halcyon_protocol::NativeBuffFlags::cleared_by_death)
            && !Self::outlives_native_clear(buff.prefix);
        (expires, cleared)
    }

    /// Grants the captures keep across a death although the native table
    /// clears their definition. Their wire handles must stay stable.
    fn outlives_native_clear(prefix: BuffPrefix) -> bool {
        hero_passives::persists_through_death(prefix)
            || crate::abilities::hero_wire::idris::permanent_paths(prefix).is_some()
            || crate::replication::rise_map::survives_death(prefix)
            || (prefix.target == prefix.source
                && matches!(
                    BuffDefinition::from_raw(prefix.definition),
                    Some(
                        BuffDefinition::RebootCooldown
                            | BuffDefinition::GlaiveAbilityPerkBloodsong
                            | BuffDefinition::CaineAmmoPerk
                            | BuffDefinition::CaineAmmoPerkTalent
                    )
                ))
    }

    fn rose(
        &mut self,
        slot: Slot,
        message: &Message,
        preceding: &[Message],
    ) -> Option<RoseContact> {
        let opcode = message.known_opcode()?;
        let (key, index) = slot;
        let grant = &self.grants[&key][index];
        if !matches!(opcode, Opcode::ApplyBuffCompact | Opcode::ModifyBuffStack)
            || grant.definition != Some(BuffDefinition::BlackfeatherHeartThrob.as_raw())
        {
            return None;
        }
        let source = match message.fields() {
            Ok(Fields::BuffApplication(b)) => b.prefix.source,
            _ => grant.heartthrob_source?,
        };
        let target = key.target;
        RoseContact::impact(source, target, preceding)?;
        if let Some(contact) = self.rose_contacts.get(&(source, target)) {
            return Some(*contact);
        }
        let existing = (opcode == Opcode::ApplyBuffCompact).then_some(grant.wire);
        let count = if existing.is_some() { 1 } else { 2 };
        let marker = if self
            .transient_end
            .saturating_sub(self.next_wire_buff_instance)
            >= count
        {
            self.transient_end -= count;
            self.transient_end
        } else {
            let start = self.next_wire_buff_instance.max(FIRST_WIDE_INSTANCE);
            self.next_wire_buff_instance = start.checked_add(count)?;
            start
        };
        let contact = RoseContact {
            source,
            target,
            marker,
            mark: existing.unwrap_or(marker + 1),
        };
        self.rose_contacts.insert((source, target), contact);
        Some(contact)
    }

    fn reserve(
        &mut self,
        messages: &[Message],
        viewer: Option<Viewer>,
        boundary: u64,
    ) -> BuffReservation {
        let mut bindings = Vec::new();
        for (position, message) in messages.iter().enumerate() {
            // A dead hero loses the intrinsic movement effect. Equipped
            // boots also own this handle until the component is consumed.
            // An upgrade must still debit both controllers on a live seat.
            if let Some(viewer) = viewer
                && message.is(Opcode::ActorDeath)
                && let Ok(Fields::ActorDeath { victim, .. }) = message.fields()
                && let Some(hero) = victim.checked_sub(u32::from(super::messages::wire_id(0)))
                && super::slots::tower_aggro::hero_index(hero).is_some()
            {
                let key = Key {
                    target: victim,
                    internal: periodic_instance(BuffDefinition::ItemTravel, hero),
                };
                let boots = Key {
                    target: victim,
                    internal: periodic_instance(BuffDefinition::ItemTravelBoots, hero),
                };
                if self
                    .delivered
                    .get(&(viewer, boots))
                    .is_some_and(|d| d.ended.is_none())
                {
                    if let Some(travel) = self.delivered.get_mut(&(viewer, key)) {
                        travel.travel_death = Some(self.current_tick);
                    }
                } else {
                    self.delivered.remove(&(viewer, key));
                }
            }
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let mut known = match viewer {
                Some(viewer) => self.live_slot(viewer, subject, &messages[position + 1..]),
                None => self.snapshot_slot(subject, boundary),
            };
            let opcode = message.known_opcode().unwrap();
            // A newly attached scoreboard viewer can receive an upgrade before
            // seeing the path. The receipt debits the old range unconditionally,
            // so restore that exact permanent grant and range before the buy.
            let restore_crystal_path = if viewer.is_some()
                && known.is_none()
                && opcode == Opcode::CancelBuff
                && idris::replaces_crystal_path(
                    subject.key.target,
                    subject.key.internal,
                    &messages[..position],
                    &messages[position + 1..],
                )
                && let Some(index) = self.grants.get(&subject.key).and_then(|history| {
                    history.iter().position(|g| {
                        g.definition == Some(BuffDefinition::IdrisPerkCrystalPath.as_raw())
                            && g.expires.is_none()
                            && g.released.is_none_or(|tick| tick == self.current_tick)
                    })
                }) {
                known = Some((subject.key, index));
                true
            } else {
                false
            };
            // Fold +1387: Grace's 61 at 696.20 expires locally at 697.70
            // (Kindred f24). The later cleanse at 701.35 has no remaining
            // sight handle to cancel. Neither c65272bb nor the three ARAL
            // references cancel 61. Keep early cleanses and same-tick ends,
            // and use the advertised deadline including any 0441 renewal.
            let expired = opcode == Opcode::CancelBuff
                && known.is_some_and(|(key, index)| {
                    let grant = &self.grants[&key][index];
                    grant.timeout_removes() == Some(true)
                        && grant.expires.is_some_and(|end| end < self.current_tick)
                        && index + 1 == self.grants[&key].len()
                });
            if viewer.is_some() && subject.role == Role::End && (known.is_none() || expired) {
                bindings.push(Binding {
                    subject,
                    opcode,
                    instance: BoundInstance::Unseen,
                });
                continue;
            }
            let slot = known.or_else(|| self.grant(subject, message));
            let wire = match slot {
                Some((key, index)) => self.grants[&key][index].wire,
                None if subject.key.internal < FIRST_DYNAMIC_INSTANCE
                    && !matches!(subject.role, Role::Application { .. }) =>
                {
                    subject.key.internal
                }
                None => NO_INSTANCE,
            };
            bindings.push(Binding {
                subject,
                opcode,
                instance: if restore_crystal_path {
                    BoundInstance::RestoreCrystalPath(wire)
                } else if opcode == Opcode::CancelBuff
                    && let Some((key, index)) = slot
                    && (self.grants[&key][index].expired_at_seek(self.current_tick)
                        || viewer
                            .and_then(|seat| self.delivered.get(&(seat, key)))
                            .and_then(|d| d.travel_death)
                            .is_some_and(|death| {
                                death / crate::transport::recording::CHUNK_TICKS
                                    < self.current_tick / crate::transport::recording::CHUNK_TICKS
                            }))
                {
                    BoundInstance::ContinuousEnd(wire)
                } else if subject.role == Role::Duration
                    && let Some(remaining) = boundary_refresh(self.current_tick, message)
                {
                    BoundInstance::BoundaryRefresh { wire, remaining }
                } else if let Some(rose) = viewer
                    .and(slot)
                    .and_then(|slot| self.rose(slot, message, &messages[..position]))
                {
                    BoundInstance::Rose(rose)
                } else {
                    BoundInstance::Known(wire)
                },
            });
            let Some((key, index)) = slot else { continue };
            if let Some(viewer) = viewer {
                if matches!(subject.role, Role::Application { .. } | Role::End) {
                    self.cursor.insert((viewer, key), index);
                    // Lance's loss of stance sends the same end twice
                    // (ff8a37e1 #6865..66). Both refer to the same grant.
                    if matches!(subject.role, Role::Application { .. }) {
                        self.delivered.insert(
                            (viewer, key),
                            Delivery {
                                sequence: self.grants[&key][index].sequence,
                                ended: None,
                                travel_death: None,
                            },
                        );
                    } else if let Some(delivery) = self.delivered.get_mut(&(viewer, key))
                        && (opcode != Opcode::TimeoutBuff
                            || self.grants[&key][index].timeout_removes() != Some(false))
                    {
                        // A timeout releases the producer slot for the next
                        // application, even if this client still awaits 0445.
                        delivery.ended = Some(self.current_tick);
                    }
                }
            } else if known.is_some() {
                continue;
            }
            let tick = self.current_tick;
            let grant = &mut self.grants.get_mut(&key).unwrap()[index];
            match subject.role {
                Role::Application { definition } => {
                    let (expires, cleared) = Self::application_lifetime(tick, message);
                    if grant.definition.is_none() {
                        grant.controller = Grant::controller_slot(message);
                    }
                    grant.definition = Some(definition);
                    if definition == BuffDefinition::BlackfeatherHeartThrob.as_raw()
                        && let Ok(Fields::BuffApplication(b)) = message.fields()
                    {
                        grant.heartthrob_source = Some(b.prefix.source);
                    }
                    grant.expires = expires;
                    grant.checkpoint_end = match message.fields() {
                        Ok(Fields::BuffApplication(app)) if app.prefix.duration() > 0. => {
                            Some(effect_deadline(tick, app.prefix, None))
                        }
                        _ => None,
                    };
                    grant.cleared_by_death = cleared;
                }
                Role::Duration => {
                    if let Some(BuffChange::Duration(seconds)) =
                        message.buff_mutation().map(|m| m.change)
                    {
                        grant.expires = Self::deadline(tick, seconds);
                        grant.checkpoint_end = grant.expires.map(|t| t as f64 / TICK_HZ as f64);
                    }
                }
                Role::End => {
                    grant.released.get_or_insert(tick);
                }
                Role::Reference => {}
            }
        }
        BuffReservation((!bindings.is_empty()).then(|| bindings.into()))
    }
}

/// One room's table. Seats, observers and the recorder share it, so a rejoin
/// or a checkpoint names a buff exactly as the live stream did.
#[derive(Clone, Default)]
pub(crate) struct SharedWireBuffInstances(Arc<Mutex<WireBuffInstances>>);

impl SharedWireBuffInstances {
    fn lock(&self) -> MutexGuard<'_, WireBuffInstances> {
        self.0.lock().unwrap()
    }

    pub(crate) fn set_tick(&self, tick: u64) {
        self.advance(tick, std::iter::empty());
    }

    pub(crate) fn advance(&self, tick: u64, anchors: impl Iterator<Item = (u32, u32)>) {
        self.lock().set_tick(tick, anchors);
    }

    /// A refresh can name a different instance while the original remains
    /// the handle for cancellation. Never revive an ended grant.
    pub(crate) fn extend_expiry(&self, target: u32, internal: u32, end: u64) {
        let mut table = self.lock();
        let tick = table.current_tick;
        if let Some(grant) = table
            .grants
            .get_mut(&Key { target, internal })
            .and_then(|g| g.last_mut())
            && grant.live(tick)
            && let Some(expires) = &mut grant.expires
        {
            *expires = (*expires).max(end);
            if let Some(deadline) = &mut grant.checkpoint_end {
                *deadline = deadline.max(seconds(end));
            }
        }
    }

    /// Defer retirement until the next tick, even if nobody saw the death.
    pub(crate) fn mark_deaths(&self, fallen: &HashSet<u32>) {
        if !fallen.is_empty() {
            self.lock()
                .fallen_heroes
                .extend(fallen.iter().filter_map(|&id| {
                    super::slots::tower_aggro::hero_index(id)?;
                    Some(u32::from(super::messages::wire_id(id)))
                }));
        }
    }

    /// Only the room can retire an actor. A viewer-local DestroyEntity may
    /// just mean the actor left sight.
    pub(crate) fn despawn(&self, targets: impl Iterator<Item = u32>) {
        let removed: HashSet<_> = targets.collect();
        if removed.is_empty() {
            return;
        }
        let mut table = self.lock();
        let tick = table.current_tick;
        for (key, grants) in &mut table.grants {
            if removed.contains(&key.target) {
                for grant in grants {
                    grant.released.get_or_insert(tick);
                }
            }
        }
    }

    pub(crate) fn boundary(&self) -> u64 {
        self.lock().sequence
    }

    pub(crate) fn reserve_for(&self, viewer: Viewer, messages: &[Message]) -> BuffReservation {
        self.lock().reserve(messages, Some(viewer), 0)
    }

    #[cfg(test)]
    pub(crate) fn reserve(&self, messages: &[Message]) -> BuffReservation {
        // The offline campaign attaches the seats in roster order. Its direct
        // tick-zero replies bypass Peer::send, but the following deliveries
        // still belong to those same connections.
        let mut table = self.lock();
        if let Some(generation) = messages
            .first()
            .filter(|m| m.is(Opcode::MatchSettings))
            .and_then(|m| halcyon_protocol::MatchSettingsBody::read_prefix(&m.body).ok())
            .and_then(|settings| {
                settings
                    .local_actor
                    .checked_sub(u32::from(super::messages::wire_id(0)))
            })
        {
            table.direct_peer = generation.into();
        }
        let viewer = Viewer::Peer(table.direct_peer);
        table.reserve(messages, Some(viewer), 0)
    }

    pub(crate) fn reserve_checkpoint(
        &self,
        messages: &[Message],
        boundary: u64,
    ) -> BuffReservation {
        self.lock().reserve(messages, None, boundary)
    }

    /// Read-only lookup for unqueued records without a delivery reservation.
    pub(crate) fn rewrite(&self, messages: &mut [Message]) -> Result<(), ErrorKind> {
        let table = self.lock();
        for message in messages {
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let wire = table.lookup(subject)?.ok_or(ErrorKind::InvalidData)?;
            write_instance(message, subject, wire)?;
        }
        Ok(())
    }

    pub(crate) fn rewritten<'a>(
        &self,
        messages: &'a [Message],
    ) -> Result<Cow<'a, [Message]>, ErrorKind> {
        if !messages.iter().any(|m| Subject::read(m).is_some()) {
            return Ok(Cow::Borrowed(messages));
        }
        let mut messages = messages.to_vec();
        let table = self.lock();
        rewrite_visible(&mut messages, |_, subject| table.lookup(subject))?;
        Ok(Cow::Owned(messages))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{
        AttributeChange, BuffApplication, BuffDefinition, BuffExtras, BuffMutation, BuffPrefix,
        DestroyEntityBody,
    };

    const PERMANENT: u16 = BuffApplication::INFINITE_DURATION_BITS;
    const THREE_SECONDS: u16 = 0x4200;
    const ONE_AND_A_HALF_SECONDS: u16 = 0x3e00;
    /// The Round 6 invariant: 043E bytes 10 and 11 stay zero.
    const COMPACT_LIMIT: u32 = 0x1_0000;

    fn frame(opcode: Opcode, offset: usize, instance: u32) -> Message {
        let len = match opcode {
            Opcode::ApplyBuffExtended => 34,
            Opcode::ModifyBuffDuration | Opcode::ModifyBuffStack => 12,
            Opcode::CancelBuff | Opcode::TimeoutBuff => 8,
            _ => 16,
        };
        let mut body = vec![0; len];
        if offset == APPLIED_INSTANCE_OFFSET {
            body[8..10].copy_from_slice(&PERMANENT.to_be_bytes());
        }
        body[offset..offset + 4].copy_from_slice(&instance.to_be_bytes());
        Message::known(opcode, body)
    }

    fn instance(message: &Message, offset: usize) -> u32 {
        u32::from_be_bytes(message.body[offset..offset + 4].try_into().unwrap())
    }

    fn application(target: u32, internal: u32, definition: u16, duration_bits: u16) -> Message {
        let mut message = frame(Opcode::ApplyBuffCompact, 10, internal);
        message.body[..4].copy_from_slice(&target.to_be_bytes());
        message.body[8..10].copy_from_slice(&duration_bits.to_be_bytes());
        message.body[14..16].copy_from_slice(&definition.to_be_bytes());
        message
    }

    fn reference(opcode: Opcode, target: u32, internal: u32) -> Message {
        let mut message = frame(opcode, 4, internal);
        message.body[..4].copy_from_slice(&target.to_be_bytes());
        message
    }

    /// Reserve and encode one batch, then list the instance of each message.
    fn send(table: &SharedWireBuffInstances, batch: &[Message]) -> Vec<u32> {
        wire(&table.reserve(batch).rewritten(batch).unwrap())
    }

    fn wire(batch: &[Message]) -> Vec<u32> {
        batch
            .iter()
            .map(|m| instance(m, Subject::read(m).unwrap().offset))
            .collect()
    }

    #[test]
    fn rose_reservations_share_both_handles_across_viewers_and_delayed_encoding() {
        let table = SharedWireBuffInstances::default();
        let (source, target, instance) = (1501, 2005, 0x40_0042);
        let first = BuffApplication {
            prefix: BuffPrefix {
                source,
                target,
                instance,
                definition: 641,
                duration_bits: 0x4700,
            },
            extras: None,
            suffix: &[0; 6],
        }
        .to_message()
        .unwrap();
        let hit = Message::health_impact(target, source, -125., 67, 1, 0);
        // 2f7085e8 #22275..78. The unmarked target gets the pair even
        // without a vamp. A second viewer reserves before either encodes.
        let batch = [hit.clone(), first];
        let send = |viewer| table.reserve_for(Viewer::Peer(viewer), &batch);
        let a = send(1);
        let b = send(2);
        table.set_tick(5);
        let stack = halcyon_protocol::BuffStack {
            target,
            instance,
            count: 2,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let refresh = [hit, stack.clone()];
        let later = table.reserve_for(Viewer::Peer(2), &refresh);
        let old = a.rewritten(&batch).unwrap();
        assert_eq!(old, b.rewritten(&batch).unwrap());
        let pair = |batch: &[Message]| {
            assert_eq!(batch.len(), 3);
            let grant = |index: usize| match batch[index].fields().unwrap() {
                Fields::BuffApplication(b) => b.prefix,
                _ => panic!("expected compact grant"),
            };
            let (rose, mark) = (grant(1), grant(2));
            assert_eq!((rose.definition, rose.duration_bits), (645, 0x2e66));
            assert_eq!((mark.definition, mark.duration_bits), (641, 0x4700));
            [rose.instance, mark.instance]
        };
        let initial = pair(&old);
        let next = pair(&later.rewritten(&refresh).unwrap());
        assert_eq!(
            initial
                .into_iter()
                .chain(next)
                .collect::<HashSet<_>>()
                .len(),
            4
        );
        // A regular stack mutation is not a Rose contact. Nor does
        // another actor hitting this target turn it into one.
        let unrelated = [Message::health_impact(target, 1502, -125., 67, 1, 0), stack];
        let out = table
            .reserve_for(Viewer::Peer(1), &unrelated)
            .rewritten(&unrelated)
            .unwrap();
        assert_eq!(out[1].buff_stack().unwrap().instance, initial[1]);
    }

    #[test]
    fn direct_opening_and_subsequent_tick_use_the_same_viewer() {
        use halcyon_protocol::{MatchSettingsBody, ce::KnownQueue};
        let table = SharedWireBuffInstances::default();
        let key = periodic_instance(BuffDefinition::ShopCanShopIcon, 4);
        let opening = [
            MatchSettingsBody::world(1503, KnownQueue::CasualAral.asset()).encode(),
            application(
                1503,
                key,
                BuffDefinition::ShopCanShopIcon.as_raw(),
                PERMANENT,
            ),
        ];
        let direct = table.reserve(&opening);
        let granted = wire(&direct.rewritten(&opening).unwrap()[1..]);
        assert_eq!(granted, [FIRST_DYNAMIC_INSTANCE]);
        table.set_tick(300);
        let end = [reference(Opcode::CancelBuff, 1503, key)];
        assert_eq!(send(&table, &end), granted);
        let peer = table.reserve_for(Viewer::Peer(4), &end);
        assert_eq!(wire(&peer.rewritten(&end).unwrap()), granted);
        let other = table.reserve_for(Viewer::Peer(5), &end);
        assert!(other.rewritten(&end).unwrap().is_empty());
    }

    #[test]
    fn gwen_partial_replacement_ends_each_viewers_timer_after_compaction() {
        // ARAL 1104a104 +743, 166.90 / 167.10 / 167.90. Run the
        // final fan-out in both orders, with a retention sweep in between.
        for first in [0, 1] {
            let table = SharedWireBuffInstances::default();
            let key = periodic_instance(BuffDefinition::GwenPerkTimer, 4);
            let timer = |bits| {
                let mut m = application(1503, key, BuffDefinition::GwenPerkTimer.as_raw(), bits);
                m.body[4..8].copy_from_slice(&1503u32.to_be_bytes());
                m
            };
            let end = reference(Opcode::CancelBuff, 1503, key);
            let deliver = |seat, batch: &[Message]| {
                wire(
                    &table
                        .reserve_for(Viewer::Peer(seat), batch)
                        .rewritten(batch)
                        .unwrap(),
                )
            };
            deliver(1500, &[timer(THREE_SECONDS)]);
            table.set_tick(GRANT_RETENTION_TICKS);
            let sweep = GRANT_RETENTION_TICKS * 2;
            table.set_tick(sweep - 10);
            table.lock().next_wire_buff_instance = 0x38a5;
            for seat in 1500..1506 {
                assert_eq!(deliver(seat, &[timer(0x3dcd)]), [0x38a5]);
            }
            table.set_tick(sweep - 6);
            table.lock().next_wire_buff_instance = 0x38ab;
            for seat in [1500, 1502, 1504] {
                assert_eq!(
                    deliver(seat, &[end.clone(), timer(0x3d00)]),
                    [0x38a5, 0x38ab]
                );
            }
            table.set_tick(sweep + 10);
            table.lock().next_wire_buff_instance = 0x38ba;
            for n in 0..6 {
                let seat = 1500 + (n + first) % 6;
                let old = if seat % 2 == 0 { 0x38ab } else { 0x38a5 };
                assert_eq!(deliver(seat, &[end.clone(), timer(0x3733)]), [old, 0x38ba]);
            }
            table.set_tick(sweep + 20);
            for seat in 1500..1506 {
                assert_eq!(deliver(seat, &[timer(THREE_SECONDS)]), [0x38bb]);
            }
        }
    }

    #[test]
    fn seek_omits_only_cancels_of_pulses_already_expired_at_the_boundary() {
        use crate::transport::recording::CHUNK_TICKS;
        for (before, restored) in [(2, true), (3, false), (4, false)] {
            let table = SharedWireBuffInstances::default();
            let key = periodic_instance(BuffDefinition::Slow, 5);
            let slow = application(1504, key, BuffDefinition::Slow.as_raw(), 0x30cd);
            table.set_tick(CHUNK_TICKS - before);
            let original = send(&table, std::slice::from_ref(&slow));
            table.set_tick(CHUNK_TICKS - before + 4);
            let mut pulse = vec![reference(Opcode::CancelBuff, 1504, key), slow];
            let reservation = table.reserve(&pulse);
            let live = wire(&reservation.rewritten(&pulse).unwrap());
            assert_eq!(live.len(), 2);
            assert_eq!(live[..1], original);
            assert_ne!(live[0], live[1]);
            reservation.rewrite(&mut pulse).unwrap();
            assert_eq!(wire(&pulse), live[usize::from(!restored)..]);
        }
    }

    #[test]
    fn seek_omits_spent_seed_end_but_keeps_early_detonation_and_live_end() {
        use crate::transport::recording::CHUNK_TICKS;
        for (elapsed, spent) in [(237, false), (238, true)] {
            let table = SharedWireBuffInstances::default();
            table.set_tick(CHUNK_TICKS);
            let seed = application(
                40044,
                30000,
                BuffDefinition::PetalSeedLandMine.as_raw(),
                0x49f3,
            );
            let original = send(&table, &[seed]);
            table.set_tick(CHUNK_TICKS + elapsed);
            let mut end = vec![reference(Opcode::CancelBuff, 40044, 30000)];
            let reservation = table.reserve(&end);
            assert_eq!(wire(&reservation.rewritten(&end).unwrap()), original);
            reservation.rewrite(&mut end).unwrap();
            assert_eq!(wire(&end), original[usize::from(spent)..]);
        }
    }

    #[test]
    fn warhawk_slow_on_leo_shares_one_generation_when_three_seats_regain_sight() {
        // 1106a106 +0, 568.35..568.95. The wire duration 0x30cd is
        // slightly longer than three ticks. Every replacement is at expiry.
        const LEO: u32 = 1504;
        const WARHAWK: u32 = 1505;
        const CONTINUOUS: [u64; 3] = [1501, 1502, 1504];
        let key = periodic_instance(BuffDefinition::Slow, 5);
        let mut slow = application(LEO, key, BuffDefinition::Slow.as_raw(), 0x30cd);
        slow.body[4..8].copy_from_slice(&WARHAWK.to_be_bytes());
        let pulse = [reference(Opcode::CancelBuff, LEO, key), slow];
        for first in [1500, 1501] {
            let table = SharedWireBuffInstances::default();
            let deliver = |seat, batch: &[Message]| {
                wire(
                    &table
                        .reserve_for(Viewer::Peer(seat), batch)
                        .rewritten(batch)
                        .unwrap(),
                )
            };
            table.set_tick(11367);
            table.lock().next_wire_buff_instance = 22228;
            for seat in CONTINUOUS {
                assert_eq!(deliver(seat, &pulse[1..]), [22228]);
            }
            for (tick, previous, next) in [
                (11371, 22228, 22232),
                (11375, 22232, 22240),
                (11379, 22240, 22246),
            ] {
                table.set_tick(tick);
                table.lock().next_wire_buff_instance = next;
                for offset in 0..6 {
                    let seat = 1500 + (first + offset) % 6;
                    if tick == 11371 && !CONTINUOUS.contains(&seat) {
                        assert_eq!(deliver(seat, &pulse[1..]), [next]);
                    } else {
                        assert_eq!(deliver(seat, &pulse), [previous, next]);
                    }
                }
                assert_eq!(table.lock().next_wire_buff_instance, next + 1);
            }
        }
    }

    #[test]
    fn cleanse_only_addresses_sight_still_held_by_the_client() {
        let actor = 1504;
        let key = periodic_instance(BuffDefinition::Revealed, 5);
        for (tick, renew, delivered) in [
            (29, false, true),
            (30, false, true),
            (31, false, false),
            (31, true, true),
            (103, true, false),
        ] {
            let table = SharedWireBuffInstances::default();
            let grant = BuffApplication {
                prefix: BuffPrefix::timed_self(actor, key, BuffDefinition::Revealed, 1.5),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            let handle = send(&table, &[grant]);
            assert_eq!(handle.len(), 1);
            if renew {
                table.set_tick(20);
                let update = halcyon_protocol::BuffMutation {
                    target: actor,
                    instance: key,
                    change: BuffChange::Duration(2.),
                    padding: &[],
                }
                .to_message()
                .unwrap();
                assert_eq!(send(&table, &[update]), handle);
            }
            table.set_tick(tick);
            let cancel = reference(Opcode::CancelBuff, actor, key);
            assert_eq!(
                send(&table, &[cancel]),
                if delivered { handle } else { vec![] }
            );
        }
    }

    #[test]
    fn unseen_cancel_does_not_retire_another_viewers_grant() {
        let table = SharedWireBuffInstances::default();
        let key = periodic_instance(BuffDefinition::GwenPerkTimer, 4);
        let grant = application(
            1503,
            key,
            BuffDefinition::GwenPerkTimer.as_raw(),
            THREE_SECONDS,
        );
        let end = reference(Opcode::CancelBuff, 1503, key);
        let unseen = Viewer::Observer(uuid::Uuid::nil());
        let active = send(&table, std::slice::from_ref(&grant));
        table.set_tick(1);
        let batch = [end.clone(), grant.clone()];
        let reservation = table.reserve_for(unseen, &batch);
        assert_eq!(wire(&reservation.rewritten(&batch).unwrap()), active);
        assert_eq!(send(&table, &[end]), active);
        assert_eq!(table.boundary(), 1);
    }

    fn apply(
        table: &SharedWireBuffInstances,
        target: u32,
        internal: u32,
        duration_bits: u16,
    ) -> u32 {
        send(table, &[application(target, internal, 0, duration_bits)])[0]
    }

    #[test]
    fn aral_upgrades_reuse_cancelled_controller_handles_across_viewers() {
        use BuffDefinition::*;
        // b98d3255 #19285..92, 8454884c #48000..06 and #82223..33.
        for (defs, retail) in [
            (
                &[ItemBookOfEulogiesControl, ItemUnifiedVampControl][..],
                &[4429, 4430][..],
            ),
            (&[ItemLifespring], &[3171]),
            (&[ItemTravelBoots, ItemTravel], &[8475, 2089]),
        ] {
            let table = SharedWireBuffInstances::default();
            let mut grants = vec![];
            let mut upgrade = vec![];
            for (&def, &handle) in defs.iter().zip(retail) {
                table.lock().next_wire_buff_instance = handle;
                let internal = periodic_instance(def, 1);
                let grant = controller(def);
                assert_eq!(send(&table, std::slice::from_ref(&grant)), [handle]);
                grants.push(grant);
                upgrade.push(reference(Opcode::CancelBuff, 1500, internal));
            }
            table.lock().next_wire_buff_instance = 9000;
            let ally = table.reserve_for(Viewer::Peer(1), &grants);
            assert_eq!(wire(&ally.rewritten(&grants).unwrap()), retail);
            upgrade.extend(grants);
            table.set_tick(1);
            let boundary = table.boundary();
            for viewer in [Viewer::Peer(0), Viewer::Peer(1)] {
                let reserved = table.reserve_for(viewer, &upgrade);
                assert_eq!(
                    wire(&reserved.rewritten(&upgrade).unwrap()),
                    retail.repeat(2)
                );
            }
            assert_eq!(table.boundary(), boundary + defs.len() as u64);
            for history in table.lock().grants.values() {
                assert_eq!(history.len(), 2);
                assert_eq!(history[0].released, Some(1));
                assert!(history[1].live(1));
            }
        }
    }

    fn controller(def: BuffDefinition) -> Message {
        BuffApplication {
            prefix: BuffPrefix::timed_self(1500, periodic_instance(def, 1), def, -1.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    }

    #[test]
    fn travel_replacement_after_public_death_reuses_the_number_without_a_stale_cancel() {
        let table = SharedWireBuffInstances::default();
        let grant = controller(BuffDefinition::ItemTravel);
        let end = reference(
            Opcode::CancelBuff,
            1500,
            periodic_instance(BuffDefinition::ItemTravel, 1),
        );
        let send_to = |seat, rows: &[Message]| {
            wire(
                &table
                    .reserve_for(Viewer::Peer(seat), rows)
                    .rewritten(rows)
                    .unwrap(),
            )
        };
        let initial = send_to(1, std::slice::from_ref(&grant));
        assert_eq!(send_to(2, std::slice::from_ref(&grant)), initial);
        table.set_tick(200);
        table.reserve_for(Viewer::Peer(1), &[Message::actor_death(1500, 1501)]);
        table.set_tick(400);
        assert_eq!(send_to(1, &[end.clone(), grant]), initial);
        assert_eq!(send_to(2, std::slice::from_ref(&end)), initial);
        assert_eq!(send_to(1, std::slice::from_ref(&end)), initial);
        table.set_tick(401);
        assert!(send_to(1, &[end]).is_empty());
    }

    #[test]
    fn equipped_travel_debits_both_live_controllers_but_only_the_restored_one_on_seek() {
        use BuffDefinition::{ItemTravel, ItemTravelBoots};
        let table = SharedWireBuffInstances::default();
        let grant = [controller(ItemTravelBoots), controller(ItemTravel)];
        let original = send(&table, &grant);
        table.set_tick(100);
        table.reserve(&[Message::actor_death(1500, 1501)]);
        table.set_tick(205);
        let mut receipt = vec![
            reference(
                Opcode::CancelBuff,
                1500,
                periodic_instance(ItemTravelBoots, 1),
            ),
            reference(Opcode::CancelBuff, 1500, periodic_instance(ItemTravel, 1)),
        ];
        receipt.extend(grant);
        let reservation = table.reserve(&receipt);
        assert_eq!(
            wire(&reservation.rewritten(&receipt).unwrap()),
            original.repeat(2)
        );
        reservation.rewrite(&mut receipt).unwrap();
        assert_eq!(wire(&receipt), [original[0], original[0], original[1]]);
    }

    #[test]
    fn withdraw_timeout_leaves_one_explicit_cancel_for_the_original_handle() {
        let table = SharedWireBuffInstances::default();
        let grant = application(1500, 7913, BuffDefinition::Withdraw.as_raw(), THREE_SECONDS);
        let original = send(&table, &[grant]);
        table.set_tick(3 * TICK_HZ);
        assert_eq!(
            send(&table, &[reference(Opcode::TimeoutBuff, 1500, 7913)]),
            original
        );
        let end = reference(Opcode::CancelBuff, 1500, 7913);
        table.set_tick(3 * TICK_HZ + 1);
        assert_eq!(send(&table, std::slice::from_ref(&end)), original);
        table.set_tick(3 * TICK_HZ + 2);
        assert!(send(&table, &[end]).is_empty());
    }

    #[test]
    fn locally_expired_cancels_do_not_retire_later_grants() {
        for def in [
            BuffDefinition::Slow,
            BuffDefinition::SkyeJumpJetsPending,
            BuffDefinition::SpawnStageMidMatchSpeedBoost,
        ] {
            let table = SharedWireBuffInstances::default();
            let app = application(1500, 7913, def.as_raw(), THREE_SECONDS);
            let cancel = reference(Opcode::CancelBuff, 1500, 7913);
            let original = send(&table, std::slice::from_ref(&app));
            table.set_tick(3 * TICK_HZ + 1);
            let fresh = send(&table, &[cancel.clone(), app]);
            assert_eq!(fresh.len(), 1);
            assert_ne!(fresh, original);
            assert_eq!(send(&table, &[cancel]), fresh);
        }
    }

    #[test]
    fn travel_keeps_its_scene_handle_across_death_respawn_and_late_upgrade() {
        // 8033dd36 #837, #44203, #45338. Death alone does not retire Travel.
        let table = SharedWireBuffInstances::default();
        let def = BuffDefinition::ItemTravel;
        let batch = [controller(def)];
        let initial = send(&table, &batch);
        let boundary = table.boundary();
        table.mark_deaths(&HashSet::from([1]));
        table.set_tick(20 * TICK_HZ);
        let respawn = table.reserve_checkpoint(&batch, table.boundary());
        assert_eq!(wire(&respawn.rewritten(&batch).unwrap()), initial);
        assert_eq!(table.boundary(), boundary);
        let cancel = [reference(
            Opcode::CancelBuff,
            1500,
            periodic_instance(def, 1),
        )];
        for cycle in 1..=3 {
            assert_eq!(send(&table, &cancel), initial);
            for sweep in 1..=3 {
                table.set_tick(((cycle - 1) * 3 + sweep) * GRANT_RETENTION_TICKS);
            }
            assert_eq!(table.lock().grants.values().next().unwrap().len(), 1);
            assert_eq!(send(&table, &batch), initial);
            assert_eq!(table.boundary(), boundary + cycle);
        }
    }

    #[test]
    fn matching_definition_alone_does_not_reserve_a_controller() {
        let def = BuffDefinition::ItemTravel;
        let internal = periodic_instance(def, 1);
        for prefix in [
            BuffPrefix::timed_self(1500, internal, def, 3.),
            BuffPrefix::timed_self(1500, internal + 1, def, -1.),
            BuffPrefix {
                source: 1501,
                ..BuffPrefix::timed_self(1500, internal, def, -1.)
            },
        ] {
            let table = SharedWireBuffInstances::default();
            let grant = [BuffApplication {
                prefix,
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()];
            let initial = send(&table, &grant);
            let cancel = [reference(Opcode::CancelBuff, 1500, prefix.instance)];
            assert_eq!(send(&table, &cancel), initial);
            assert_ne!(send(&table, &grant), initial);
        }
    }

    #[test]
    fn applications_and_references_share_one_compact_id() {
        let table = SharedWireBuffInstances::default();
        let batch = [
            frame(Opcode::ApplyBuffCompact, 10, 0x7000_0001),
            frame(Opcode::ApplyBuffExtended, 10, 0x50_0001),
            frame(Opcode::ModifyBuffDuration, 4, 0x7000_0001),
            frame(Opcode::ModifyBuffStack, 4, 0x50_0001),
            frame(Opcode::CancelBuff, 4, 0x7000_0001),
            frame(Opcode::TimeoutBuff, 4, 0x50_0001),
            frame(Opcode::DecrementBuffStack, 4, 0x50_0001),
            // The bonus can sit on an actor that does not carry the buff.
            AttributeChange::buff_modifier(1500, 0x7000_0001, 18, 1, 0.2).message(),
        ];
        let expected = [7_000, 7_001, 7_000, 7_001, 7_000, 7_001, 7_001, 7_000];
        assert_eq!(send(&table, &batch), expected);
        let again = table.rewritten(&batch).unwrap();
        assert_eq!(wire(&again), expected, "a rejoin keeps the IDs");
    }

    #[test]
    fn sequential_ids_entering_the_output_band_cannot_alias_a_live_controller() {
        let table = SharedWireBuffInstances::default();
        let controller = 0x7000_0001;
        assert_eq!(apply(&table, 1500, controller, PERMANENT), 7_000);
        assert_eq!(apply(&table, 1500, 7_000, THREE_SECONDS), 7_001);
        let changes = [
            reference(Opcode::CancelBuff, 1500, 7_000),
            reference(Opcode::ModifyBuffStack, 1500, controller),
        ];
        assert_eq!(send(&table, &changes), [7_001, 7_000]);
        let again = [reference(Opcode::CancelBuff, 1500, controller)];
        assert_eq!(send(&table, &again), [7_000]);
    }

    #[test]
    fn fixed_ids_and_other_values_pass_through() {
        let table = SharedWireBuffInstances::default();
        let batch = vec![
            frame(Opcode::ApplyBuffCompact, 10, 6_999),
            // ARAL Base Shops, Vain Crystals and turrets.
            frame(Opcode::ApplyBuffExtended, 10, 2_016),
            frame(Opcode::ApplyBuffExtended, 10, 2_056),
            frame(Opcode::ApplyBuffExtended, 10, 2_083),
            frame(Opcode::CancelBuff, 4, 3_000),
            frame(Opcode::ModifyBuffStack, 4, 4_000),
            frame(Opcode::ModifyActorAttribute, 4, u32::MAX),
            AttributeChange::flat_move_speed(1500, 0.4).message(),
            frame(Opcode::MoveToCorrection, 4, 0x7000_0001),
            Message::known(Opcode::ApplyBuffCompact, vec![0xff; 12]),
        ];
        table.reserve(&batch);
        assert_eq!(*table.rewritten(&batch).unwrap(), *batch);
        assert_eq!(table.lock().next_wire_buff_instance, FIRST_DYNAMIC_INSTANCE);
        assert!(matches!(table.rewritten(&batch[6..]), Ok(Cow::Borrowed(_))));
    }

    #[test]
    fn colliding_low_range_instances_remap_cleanly() {
        const TURRET: u32 = 2_081;
        let table = SharedWireBuffInstances::default();
        let mut turret = frame(Opcode::ApplyBuffExtended, 10, TURRET);
        turret.body[..4].copy_from_slice(&2_015_u32.to_be_bytes());
        turret.body[14..16].copy_from_slice(&194_u16.to_be_bytes());
        // 8033dd36: a lane effect and a stun counter both reach the turret's ID.
        let lane = application(3_485, TURRET, 657, THREE_SECONDS);
        let stun = application(1_501, TURRET, 22, ONE_AND_A_HALF_SECONDS);
        assert_eq!(
            send(&table, &[turret.clone(), lane, stun]),
            [TURRET, 7_000, 7_001]
        );
        let changes = [
            reference(Opcode::CancelBuff, 1_501, TURRET),
            reference(Opcode::ModifyBuffDuration, 3_485, TURRET),
            reference(Opcode::CancelBuff, 2_015, TURRET),
        ];
        assert_eq!(send(&table, &changes), [7_001, 7_000, TURRET]);
        table.set_tick(1);
        assert_eq!(send(&table, &[turret]), [7_002], "the fixed ID has ended");
    }

    #[test]
    fn a_low_id_is_never_used_twice() {
        let table = SharedWireBuffInstances::default();
        // The growth controller of an outer turret is timed.
        assert_eq!(apply(&table, 2_013, 6_563, THREE_SECONDS), 6_563);
        assert_eq!(apply(&table, 1_501, 6_563, PERMANENT), 7_000);
        table.set_tick(3 * TICK_HZ);
        assert_eq!(apply(&table, 2_013, 6_563, THREE_SECONDS), 7_001);
    }

    #[test]
    fn deterministic_internal_id_allocates_fresh_wire_id_on_different_definition_or_reapply() {
        // suite/medium: definitions 691, 35 and 691 again shared 48334.
        const SLOWED: u32 = 0x40_0100;
        let table = SharedWireBuffInstances::default();
        let slow = |definition| application(1504, SLOWED, definition, ONE_AND_A_HALF_SECONDS);
        let cancel = reference(Opcode::CancelBuff, 1504, SLOWED);
        assert_eq!(send(&table, &[slow(691)]), [7_000]);
        table.set_tick(10);
        assert_eq!(send(&table, &[slow(691)]), [7_000], "a late viewer");
        assert_eq!(send(&table, &[slow(35)]), [7_001]);
        let stack = reference(Opcode::ModifyBuffStack, 1504, SLOWED);
        assert_eq!(send(&table, &[stack, cancel.clone()]), [7_001, 7_001]);
        // The first grant has run out by now, without a removal on the wire.
        table.set_tick(40);
        assert_eq!(send(&table, &[slow(691)]), [7_002]);
        table.set_tick(41);
        assert_eq!(send(&table, &[cancel.clone(), slow(691)]), [7_002, 7_003]);
        assert_eq!(send(&table, &[cancel]), [7_003], "the current grant");
    }

    #[test]
    fn every_seat_ends_the_old_grant_before_the_shared_replacement() {
        const KEY: u32 = 0x40_0100;
        let table = SharedWireBuffInstances::default();
        assert_eq!(apply(&table, 1504, KEY, PERMANENT), 7_000);
        let initial = [application(1504, KEY, 0, PERMANENT)];
        for seat in 1..=3 {
            let opening = table.reserve_for(Viewer::Peer(seat), &initial);
            assert_eq!(wire(&opening.rewritten(&initial).unwrap()), [7_000]);
        }
        table.set_tick(1);
        let swap = [
            reference(Opcode::CancelBuff, 1504, KEY),
            AttributeChange::buff_modifier(1504, KEY, 18, 1, -0.2).message(),
            application(1504, KEY, 0, PERMANENT),
            AttributeChange::buff_modifier(1504, KEY, 18, 1, 0.2).message(),
        ];
        let expected = [7_000, 7_000, 7_001, 7_001];
        assert_eq!(send(&table, &swap), expected);
        let deliver = |seat, batch: &[Message]| {
            wire(
                &table
                    .reserve_for(Viewer::Peer(seat), batch)
                    .rewritten(batch)
                    .unwrap(),
            )
        };
        assert_eq!(deliver(1, &swap), expected);
        // A seat can receive the two halves in separate deliveries.
        assert_eq!(deliver(2, &swap[..1]), [7_000]);
        assert_eq!(deliver(2, &swap[2..]), [7_001, 7_001]);
        let combined = BuffReservation::combine(vec![
            table.reserve_for(Viewer::Peer(3), &swap[..2]),
            table.reserve_for(Viewer::Peer(3), &swap[2..]),
        ])
        .unwrap();
        assert_eq!(wire(&combined.rewritten(&swap).unwrap()), expected);
        table.set_tick(2);
        assert_eq!(send(&table, &swap[..1]), [7_001]);
    }

    #[test]
    fn queued_standalone_updates_keep_the_pre_replacement_handle_within_a_tick() {
        let table = SharedWireBuffInstances::default();
        let key = 0x50_0001;
        let old = apply(&table, 1500, key, PERMANENT);
        table.set_tick(1);
        let stack = [reference(Opcode::ModifyBuffStack, 1500, key)];
        let duration = [reference(Opcode::ModifyBuffDuration, 1500, key)];
        let queued = [table.reserve(&stack), table.reserve(&duration)];
        let swap = [
            reference(Opcode::CancelBuff, 1500, key),
            application(1500, key, 0, PERMANENT),
        ];
        assert_eq!(send(&table, &swap), [old, old + 1]);
        assert_eq!(send(&table, &stack), [old + 1]);
        for (reservation, batch) in queued.iter().zip([stack, duration]) {
            assert_eq!(wire(&reservation.rewritten(&batch).unwrap()), [old]);
        }
    }

    #[test]
    fn returning_to_a_previous_definition_allocates_a_new_current_grant() {
        let table = SharedWireBuffInstances::default();
        let key = 0x50_0001;
        for (tick, def) in [691, 35, 691].into_iter().enumerate() {
            table.set_tick(tick as u64);
            assert_eq!(
                send(&table, &[application(1500, key, def, THREE_SECONDS)]),
                [FIRST_DYNAMIC_INSTANCE + tick as u32]
            );
        }
        assert_eq!(
            send(&table, &[reference(Opcode::CancelBuff, 1500, key)]),
            [FIRST_DYNAMIC_INSTANCE + 2]
        );
    }

    #[test]
    fn same_tick_apply_cancel_reapply_binds_each_reference_to_its_application() {
        let table = SharedWireBuffInstances::default();
        let key = 0x50_0001;
        let grant = application(1500, key, 0, PERMANENT);
        let end = reference(Opcode::CancelBuff, 1500, key);
        let batch = [grant.clone(), end.clone(), grant];
        assert_eq!(send(&table, &batch), [7_000, 7_000, 7_001]);
        let other = table.reserve_for(Viewer::Peer(1), &batch);
        assert_eq!(
            wire(&other.rewritten(&batch).unwrap()),
            [7_000, 7_000, 7_001]
        );
        assert_eq!(send(&table, &[end]), [7_001]);
        assert_eq!(table.lock().next_wire_buff_instance, 7_002);
    }

    #[test]
    fn inventory_banner_keeps_its_handle_when_the_simulation_banner_dies() {
        let table = SharedWireBuffInstances::default();
        let banner = BuffDefinition::ItemStormguardBanner;
        let controller = crate::modes::scene::spawn_stage::periodic_instance(banner, 1);
        let batch = [controller, 0x40_0101].map(|instance| {
            BuffApplication {
                prefix: BuffPrefix::timed_self(1500, instance, banner, -1.),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        });
        let before = send(&table, &batch);
        table.mark_deaths(&HashSet::from([1]));
        table.set_tick(1);
        let reconnect = table.reserve_for(Viewer::Peer(2), &batch);
        let after = wire(&reconnect.rewritten(&batch).unwrap());
        assert_eq!(before[0], after[0]);
        assert_ne!(before[1], after[1]);
    }

    #[tokio::test]
    async fn empty_room_death_retires_the_grant_before_respawn_and_rejoin() {
        use halcyon_sim::{Command, Event, LifecycleEvent, Position};
        let shared = super::super::aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world.use_aral_lane().unwrap();
        room.world.tick = 30 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(3, Position { x: 1., y: 4. });
        room.world.entities.set_hp(0, 1.);
        let victim = room.world.entities[0].id;
        let killer = room.world.entities[3].id;
        let table = room.wire_buff_instances.clone();
        table.set_tick(room.world.tick);
        let batch = [application(
            1500,
            7100,
            BuffDefinition::ItemStormguardBanner.as_raw(),
            PERMANENT,
        )];
        let before = send(&table, &batch);
        assert!(room.seats.iter().all(|seat| seat.gameplay_peer().is_none()));
        assert!(room.observers.is_empty());
        room.world.command(killer, Command::Attack(victim)).unwrap();
        assert!(
            (0..3 * TICK_HZ).any(|_| room.tick_capturing_events().iter().any(
                |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == victim)
            ))
        );
        let respawn = room.world.tick + 2;
        room.world.entities.set_respawn(0, respawn);
        assert!((0..3).any(|_| room.tick_capturing_events().iter().any(
            |e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id, .. }) if *id == victim)
        )));
        let player = room.players[0];
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (_, _, generation, _) = room
            .attach(player, tx, tokio::sync::watch::channel(false).0)
            .unwrap();
        let reconnect = table.reserve_for(Viewer::Peer(generation), &batch);
        assert_ne!(wire(&reconnect.rewritten(&batch).unwrap()), before);
    }

    #[test]
    fn death_retires_only_local_death_grants_and_preserves_earlier_checkpoints() {
        let table = SharedWireBuffInstances::default();
        let banner = BuffDefinition::ItemStormguardBanner.as_raw();
        let revealed = BuffDefinition::Revealed.as_raw();
        let batch = [
            application(1500, 7100, banner, PERMANENT),
            application(1500, 7101, revealed, PERMANENT),
            application(1501, 7100, banner, PERMANENT),
        ];
        let before = send(&table, &batch);
        let boundary = table.boundary();
        table.mark_deaths(&HashSet::from([1]));
        let ally = table.reserve_for(Viewer::Peer(1), &batch);
        assert_eq!(wire(&ally.rewritten(&batch).unwrap()), before);
        table.set_tick(1);
        let after = send(&table, &batch);
        assert_ne!(after[0], before[0]);
        assert_eq!(after[1..], before[1..]);
        let snapshot = table.reserve_checkpoint(&batch, boundary);
        assert_eq!(wire(&snapshot.rewritten(&batch).unwrap()), before);
    }

    #[test]
    fn despawn_reclaims_indefinite_child_grants_and_reverse_lookups() {
        let table = SharedWireBuffInstances::default();
        let active = apply(&table, 1500, 0x50_0001, PERMANENT);
        for generation in 0..8 {
            let children = (0..64).map(|i| 40_000 + generation * 64 + i);
            for target in children.clone() {
                apply(&table, target, target + 10_000, PERMANENT);
            }
            table.despawn(children);
            table.set_tick(u64::from(generation + 1) * GRANT_RETENTION_TICKS);
            assert!(table.lock().grants.len() <= 65);
        }
        table.set_tick(9 * GRANT_RETENTION_TICKS);
        assert_eq!(table.lock().grants.len(), 1);
        assert_eq!(table.lock().targets.len(), 1);
        assert_eq!(apply(&table, 1500, 0x50_0001, PERMANENT), active);
    }

    #[test]
    fn a_queued_batch_keeps_the_ids_of_its_own_tick() {
        const KEY: u32 = 0x40_0100;
        let table = SharedWireBuffInstances::default();
        let grant = [application(1504, KEY, 0, PERMANENT)];
        let cancel = [reference(Opcode::CancelBuff, 1504, KEY)];
        let mut queued = Vec::new();
        for tick in (0..8).step_by(2) {
            table.set_tick(tick);
            queued.push((table.reserve(&grant), &grant));
            table.set_tick(tick + 1);
            queued.push((table.reserve(&cancel), &cancel));
        }
        let ids: Vec<_> = queued
            .iter()
            .flat_map(|(reservation, batch)| wire(&reservation.rewritten(*batch).unwrap()))
            .collect();
        assert_eq!(
            ids,
            [7_000, 7_000, 7_001, 7_001, 7_002, 7_002, 7_003, 7_003]
        );
    }

    #[test]
    fn monotonic_allocator_never_wraps_or_steals_expired_slots() {
        let table = SharedWireBuffInstances::default();
        for i in 0..20_000 {
            table.set_tick(u64::from(i));
            let id = apply(&table, 1501 + i % 100, 0x50_0000 + i, THREE_SECONDS);
            assert_eq!(id, FIRST_DYNAMIC_INSTANCE + i);
        }
    }

    #[test]
    fn infusion_survives_fifty_thousand_short_effects() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x1_0000;
        let infusion = BuffPrefix::timed_self(1500, internal, BuffDefinition::WeaponInfusion, 150.);
        let slot = apply(&table, 1500, internal, infusion.duration_bits);
        assert_eq!(slot, FIRST_DYNAMIC_INSTANCE);
        let mut previous = slot;
        for i in 0..50_000 {
            // 340 applications/second for almost the full 150 seconds.
            table.set_tick(u64::from(i) * TICK_HZ / 340);
            let id = apply(&table, 1501 + i % 100, 0x50_0000 + i, THREE_SECONDS);
            assert!(id > previous && id < COMPACT_LIMIT);
            previous = id;
        }
        let changes = [reference(Opcode::CancelBuff, 1500, internal)];
        assert_eq!(send(&table, &changes), [slot]);
    }

    #[test]
    fn a_match_past_the_sixteen_bit_range_advances_without_reuse() {
        let table = SharedWireBuffInstances::default();
        let pinned = apply(&table, 1500, 0x7000_0000, PERMANENT);
        for i in 0..200_000 {
            table.set_tick(u64::from(i));
            let id = apply(&table, 1501 + i % 512, 0x50_0000 + i, THREE_SECONDS);
            assert_eq!(id, pinned + 1 + i);
        }
        let state = table.lock();
        // Ended grants leave the table within two retention periods.
        assert!(state.grants.len() < 3 * GRANT_RETENTION_TICKS as usize);
        assert_eq!(state.targets.len(), state.grants.len());
        assert_eq!(state.targets[&0x7000_0000], 1500);
    }

    #[test]
    fn delayed_checkpoint_cannot_retire_a_reapplied_live_buff() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x50_0001;
        assert_eq!(apply(&table, 1500, internal, PERMANENT), 7_000);
        let cancel = reference(Opcode::CancelBuff, 1500, internal);
        table.reserve(std::slice::from_ref(&cancel));
        let boundary = table.boundary();
        table.set_tick(1);
        assert_eq!(apply(&table, 1500, internal, PERMANENT), 7_001);
        table.set_tick(2);
        let mut checkpoint = vec![
            DestroyEntityBody { actor: 1500 }.encode(),
            cancel,
            application(1500, internal + 1, 0, PERMANENT),
        ];
        table
            .reserve_checkpoint(&checkpoint, boundary)
            .rewrite(&mut checkpoint)
            .unwrap();
        assert_eq!(wire(&checkpoint[1..]), [7_000, 7_002]);
        assert_eq!(apply(&table, 1500, internal, PERMANENT), 7_001);
    }

    #[test]
    fn blood_rush_refresh_ends_exactly_at_seek_without_changing_the_live_timer() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x50_0001;
        table.set_tick(14850);
        let owner = send(
            &table,
            &[application(
                1501,
                internal,
                BuffDefinition::KoshkaHeroicPerkBloodRush.as_raw(),
                0x4200,
            )],
        );
        let refresh = |seconds| {
            BuffMutation {
                target: 1501,
                instance: internal,
                change: BuffChange::Duration(seconds),
                padding: &[0; 2],
            }
            .to_message()
            .unwrap()
        };
        table.set_tick(14899);
        send(&table, &[refresh(3.)]);
        table.set_tick(14954);
        let mut update = vec![refresh(2.3)];
        let reserved = table.reserve(&update);
        table.set_tick(15000);
        let mut end = vec![reference(Opcode::CancelBuff, 1501, internal)];
        let close = table.reserve(&end);
        assert_eq!(wire(&close.rewritten(&end).unwrap()), owner);
        close.rewrite(&mut end).unwrap();
        assert!(end.is_empty());
        let live = reserved.rewritten(&update).unwrap();
        assert_eq!(
            live[0].buff_mutation().unwrap().change,
            BuffChange::Duration(2.3)
        );
        assert_eq!(wire(&live), owner);
        let length = live[0].body.len();
        reserved.rewrite(&mut update).unwrap();
        assert_eq!(wire(&update), owner);
        assert_eq!(update[0].body.len(), length);
        let BuffChange::Duration(seconds) = update[0].buff_mutation().unwrap().change else {
            panic!()
        };
        assert_eq!(f64::from(747.7_f32) + f64::from(seconds), 750.);
        assert_eq!(boundary_refresh(14954, &refresh(2.301)), None);
        assert_eq!(boundary_refresh(14955, &refresh(2.3)), None);
    }

    #[test]
    fn duration_update_rounds_up_and_references_preserve_the_deadline() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x50_0001;
        let expires = || {
            let state = table.lock();
            state.grants.values().next().unwrap()[0].expires
        };
        let slot = apply(&table, 1500, internal, THREE_SECONDS);
        table.set_tick(40);
        table.set_tick(10);
        let duration = |seconds| {
            BuffMutation {
                target: 1500,
                instance: internal,
                change: BuffChange::Duration(seconds),
                padding: &[],
            }
            .to_message()
            .unwrap()
        };
        for seconds in [f32::NAN, f32::INFINITY, -1.] {
            table.reserve(&[duration(seconds)]);
            assert_eq!(expires(), None);
        }
        table.reserve(&[duration(15.01)]);
        table.reserve(&[
            reference(Opcode::ModifyBuffStack, 1500, internal),
            reference(Opcode::DecrementBuffStack, 1500, internal),
            AttributeChange::buff_modifier(1500, internal, 18, 1, 0.2).message(),
        ]);
        let end = 40 + 301;
        assert_eq!(expires(), Some(end));
        table.set_tick(end - 1);
        assert_eq!(apply(&table, 1500, internal, 0), slot);
        table.set_tick(end);
        assert_eq!(apply(&table, 1500, internal, PERMANENT), slot + 1);
    }

    #[test]
    fn untimed_increments_end_at_once_but_keep_the_controller() {
        for definition in [
            BuffDefinition::BaptistePerkSoulStacks,
            BuffDefinition::AmaelEmpowerMeter,
        ] {
            let table = SharedWireBuffInstances::default();
            let grant = |id, extras| {
                BuffApplication {
                    prefix: BuffPrefix::timed_self(1500, id, definition, -1.),
                    extras,
                    suffix: &[],
                }
                .to_message()
                .unwrap()
            };
            let meter = Some(BuffExtras {
                stacks: 0,
                words: [0; 4],
            });
            let controller = 0x50_0001;
            let batch = [grant(controller, meter), grant(controller + 1, None)];
            assert_eq!(send(&table, &batch), [7_000, 7_001]);
            assert_eq!(send(&table, &batch), [7_000, 7_001], "another seat");
            table.set_tick(1);
            assert_eq!(send(&table, &batch), [7_000, 7_002]);
        }
    }

    #[test]
    fn a_destroy_for_one_viewer_keeps_a_running_effect() {
        let table = SharedWireBuffInstances::default();
        let id = 0x50_0001;
        let slot = apply(&table, 1500, id, PERMANENT);
        table.reserve(&[DestroyEntityBody { actor: 1500 }.encode()]);
        table.set_tick(10 * GRANT_RETENTION_TICKS);
        assert_eq!(apply(&table, 1500, id, PERMANENT), slot);
    }

    #[test]
    fn a_clock_jump_keeps_the_grants_of_queued_batches() {
        let table = SharedWireBuffInstances::default();
        let grant = [application(1500, 0x50_0001, 0, THREE_SECONDS)];
        let reserved = table.reserve(&grant);
        table.set_tick(10 * GRANT_RETENTION_TICKS);
        assert_eq!(wire(&reserved.rewritten(&grant).unwrap()), [7_000]);
        table.set_tick(11 * GRANT_RETENTION_TICKS);
        assert!(table.lock().grants.is_empty());

        let table = SharedWireBuffInstances::default();
        let cancel = [reference(Opcode::CancelBuff, 1500, 0x50_0001)];
        assert_eq!(apply(&table, 1500, 0x50_0001, PERMANENT), 7_000);
        let reserved = table.reserve(&cancel);
        table.set_tick(2 * GRANT_RETENTION_TICKS);
        assert_eq!(wire(&reserved.rewritten(&cancel).unwrap()), [7_000]);
        table.set_tick(3 * GRANT_RETENTION_TICKS);
        assert!(table.lock().grants.is_empty());
    }

    #[test]
    fn an_unreserved_or_exhausted_instance_never_reaches_the_wire() {
        let table = SharedWireBuffInstances::default();
        table.lock().next_wire_buff_instance = NO_INSTANCE - 1;
        let last = apply(&table, 1500, 0x7000_0000, PERMANENT);
        assert_eq!(last, NO_INSTANCE - 1);
        let overflow = [application(1500, 0x7100_0000, 0, PERMANENT)];
        table.reserve(&overflow);
        assert_eq!(table.rewritten(&overflow), Err(ErrorKind::InvalidData));
        assert_eq!(apply(&table, 1500, 0x7000_0000, PERMANENT), last);
    }

    #[test]
    fn colliding_dynamic_buff_preserves_permanent_river_aura_checker_grant() {
        const ACTOR: u32 = 1507;
        const CHECKER_ID: u32 = 6534;
        let table = SharedWireBuffInstances::default();
        let checker = [application(
            ACTOR,
            CHECKER_ID,
            BuffDefinition::RiverAuraChecker.as_raw(),
            PERMANENT,
        )];
        assert_eq!(send(&table, &checker), [CHECKER_ID]);

        table.set_tick(8648);
        let attackable = [application(
            ACTOR,
            CHECKER_ID,
            BuffDefinition::TurretAttackableTarget.as_raw(),
            THREE_SECONDS,
        )];
        let dynamic_wire = send(&table, &attackable)[0];
        assert!(dynamic_wire >= FIRST_DYNAMIC_INSTANCE);

        // Even after the dynamic buff expires and GC runs, both checkpoints and
        // rejoining viewers must still map RiverAuraChecker back to 6534.
        table.set_tick(8648 + 3 * GRANT_RETENTION_TICKS);
        let boundary = table.boundary();
        let checkpoint = table
            .reserve_checkpoint(&checker, boundary)
            .rewritten(&checker)
            .unwrap();
        assert_eq!(wire(&checkpoint), [CHECKER_ID]);
        let rejoin = table
            .reserve_for(Viewer::Peer(2), &checker)
            .rewritten(&checker)
            .unwrap();
        assert_eq!(wire(&rejoin), [CHECKER_ID]);
    }

    #[test]
    fn caine_ammo_perk_outlives_death_and_keeps_handle_across_checkpoint_and_stack_updates() {
        for def in [
            BuffDefinition::CaineAmmoPerk,
            BuffDefinition::CaineAmmoPerkTalent,
        ] {
            let table = SharedWireBuffInstances::default();
            let internal = 3_018;
            let grant = [application(1500, internal, def.as_raw(), PERMANENT)];
            let initial = send(&table, &grant)[0];

            // Caine dies; client keeps indefinite self-buff 1203/1204 across death.
            table.mark_deaths(&HashSet::from([1]));
            table.set_tick(20);
            let boundary = table.boundary();
            let checkpoint = table
                .reserve_checkpoint(&grant, boundary)
                .rewritten(&grant)
                .unwrap();
            assert_eq!(
                wire(&checkpoint),
                [initial],
                "checkpoint must reuse live wire handle for {def:?}"
            );

            // Post-respawn 0x0443 stack decrements must still address the original handle.
            table.set_tick(40);
            let stack = [reference(Opcode::ModifyBuffStack, 1500, internal)];
            assert_eq!(
                send(&table, &stack),
                [initial],
                "post-death 0x0443 must reuse original handle for {def:?}"
            );
        }
    }

    #[test]
    fn outlives_native_clear_exceptions_match_native_table_diff() {
        let mut finite_self_overrides = Vec::new();
        for raw in 0..=halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID {
            let Some(def) = BuffDefinition::from_raw(raw) else {
                continue;
            };
            let msg = halcyon_protocol::BuffApplication {
                prefix: BuffPrefix {
                    target: 1500,
                    source: 1500,
                    instance: 9_001,
                    definition: raw,
                    duration_bits: THREE_SECONDS,
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .expect("encode compact self buff");
            let (_, cleared) = WireBuffInstances::application_lifetime(0, &msg);
            let table = def.native_flags().cleared_by_death();
            assert!(
                !cleared || table,
                "{def:?} cannot be cleared when native f2c=1"
            );
            if cleared != table {
                finite_self_overrides.push(def);
            }
        }
        assert_eq!(
            finite_self_overrides,
            vec![
                BuffDefinition::GlaiveAbilityPerkBloodsong,
                BuffDefinition::RebootCooldown,
                BuffDefinition::CaineAmmoPerk,
                BuffDefinition::CaineAmmoPerkTalent,
            ]
        );
        // Permanent Idris path and Rise river survival overrides must also still be f2c=0
        // in the native table (not stale overrides of definitions that already have f2c=1).
        for def in [
            BuffDefinition::RiverAuraChecker,
            BuffDefinition::RiverCombatLockout,
            BuffDefinition::IdrisPerkWeaponPath,
            BuffDefinition::IdrisPerkCrystalPath,
            BuffDefinition::IdrisPerkHybridPath,
        ] {
            assert!(
                def.native_flags().cleared_by_death(),
                "{def:?} already survives death in NATIVE_BUFF_FLAGS"
            );
        }
    }
}

// Compare the compact IDs after delivery reservations are resolved. Actors
// and handles are match-local, so bind them and compare the remaining fields.
#[cfg(test)]
mod lane_contacts {
    use super::*;
    use crate::{Room, RoomPhase, Rooms, replication::messages::wire_id, transport::Delivery};
    use halcyon_data::{EntityTemplate as Unit, GameData};
    use halcyon_protocol::{
        ConfirmSceneOwnerBody, ImpactBody, PlayTargetAbilityBody, ce::KnownQueue,
    };
    use halcyon_sim::{BasicItem, Command, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[derive(Debug, PartialEq)]
    enum Contact {
        Play(u8),
        Anchor,
        Reveal(u16),
        Global(u16),
        Damage(u32, u16, u8, u8),
        Vamp(u32, u16, u8, u8),
    }
    use Contact::*;

    fn strike(
        room: &mut Room,
        rx: &mut mpsc::Receiver<Delivery>,
        template: Unit,
        origin: Position,
        alternate: bool,
        expected: &[Contact],
    ) {
        let actor = room.world.entities[0].id;
        let index = (0..120 * TICK_HZ)
            .find_map(|_| {
                room.tick();
                let entities = &room.world.entities;
                (0..entities.len()).find(|&i| {
                    entities[i].type_id == template.as_raw()
                        && entities[i].team != entities[0].team
                        && entities.hp(i) > 0.
                })
            })
            .expect("enemy wave");
        let target = room.world.entities[index].id;
        room.world.entities.set_hp(0, 500.);
        room.world.entities.set_position(0, origin);
        room.world.entities.set_position(
            index,
            Position {
                x: origin.x + 1.,
                ..origin
            },
        );
        room.attack_swing_parity.insert(actor, alternate);
        // Publish the initial placement before the attack. Only the ARAL
        // releases have a fresh 042E after play, outside the correction window.
        let settle = if room.legacy_aral() {
            crate::replication::mirror::ClientActorMirror::HERO_CORRECTION_MIN_TICKS
        } else {
            1
        };
        for _ in 0..settle {
            room.tick();
        }
        while rx.try_recv().is_ok() {}
        room.world.command(actor, Command::Attack(target)).unwrap();
        let source = u32::from(wire_id(actor));
        let victim = u32::from(wire_id(target));
        let mut sequence = Vec::new();
        for _ in 0..14 {
            room.tick();
            while let Ok(delivery) = rx.try_recv() {
                let messages = delivery.messages();
                let batch = match delivery.reservation() {
                    Some(r) => r.rewritten(messages).unwrap(),
                    None => Cow::Borrowed(messages),
                };
                for m in batch.iter() {
                    if m.is(Opcode::PlayTargetAbility) {
                        let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                        if p.actor == source {
                            assert_eq!(p.target, victim);
                            sequence.push(Play(p.selector));
                        }
                    } else if m.is(Opcode::MoveToCorrection) {
                        let p = halcyon_protocol::PositionBody::read_body(&m.body).unwrap();
                        if p.actor == source {
                            assert_eq!(
                                [p.x.to_bits(), p.y.to_bits()],
                                [origin.x.to_bits(), origin.y.to_bits()]
                            );
                            sequence.push(Anchor);
                        }
                    } else if m.is(Opcode::ApplyBuffCompact) {
                        let Fields::BuffApplication(grant) = m.fields().unwrap() else {
                            panic!("compact buff")
                        };
                        let b = grant.prefix;
                        if b.target == source
                            && matches!(
                                BuffDefinition::from_raw(b.definition),
                                Some(BuffDefinition::Revealed | BuffDefinition::GloballyVisible)
                            )
                        {
                            assert_eq!(b.source, source);
                            assert!(
                                (FIRST_DYNAMIC_INSTANCE..=u32::from(u16::MAX))
                                    .contains(&b.instance)
                            );
                            sequence.push(if b.definition == BuffDefinition::Revealed.as_raw() {
                                Reveal(b.duration_bits)
                            } else {
                                Global(b.duration_bits)
                            });
                        }
                    } else if m.is(Opcode::HealthImpact) {
                        let h = ImpactBody::read_body(&m.body).unwrap();
                        if (h.source, h.target) == (source, victim) {
                            sequence.push(Damage(h.operand.to_bits(), h.word, h.byte, h.flag));
                        } else if h.target == source && (h.operand > 0. || h.source == u32::MAX) {
                            assert_eq!(h.source, u32::MAX);
                            sequence.push(Vamp(h.operand.to_bits(), h.word, h.byte, h.flag));
                        }
                    }
                }
            }
        }
        assert_eq!(sequence, expected);
    }

    fn enemy_view(
        hero: Unit,
        level: u8,
        items: &[u32],
        run: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
    ) {
        aral_view(hero, Unit::Gwen, level, items, 5, run);
    }

    fn aral_view(
        hero: Unit,
        victim: Unit,
        level: u8,
        items: &[u32],
        viewer: usize,
        run: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
    ) {
        let data = GameData::builtin();
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            8,
            Some(Arc::clone(data)),
        );
        let match_id = Uuid::from_u128(0x4d54_0045);
        rooms
            .reserve(Reservation {
                match_id,
                players: (1..=6).map(Uuid::from_u128).collect(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: KnownQueue::CasualAral.as_str().into(),
                difficulty: None,
                talent_levels: vec![],
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        room.admitted = true;
        for (i, name) in [
            hero.hero_id().unwrap(),
            victim.hero_id().unwrap(),
            "Ardan",
            "Alpha",
            "Lyra",
            "Malene",
        ]
        .into_iter()
        .enumerate()
        {
            room.world.select_hero(i, name, data).unwrap();
            room.picks[i].name = name.into();
        }
        room.world.enable_builtin_hero_kits();
        room.phase(RoomPhase::Running);
        let (tx, mut rx) = mpsc::channel(4096);
        let player = room.players[viewer];
        let (seat, channel, _, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        let actor = wire_id(room.world.entities[seat].id).into();
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.receive(seat, channel, frame).unwrap();
        }
        room.seats[seat].world_actor_written = true;
        let opening = crate::modes::aral::opening(&mut room, seat, None);
        room.scene_views[seat].accept_guard_links(&opening);
        room.world_connected(seat, channel);
        room.tick();
        let actor = room.world.entities[0].id;
        let start = room.world.entities.level(0);
        room.world
            .practice_add_levels(actor, level - start)
            .unwrap();
        room.world.entities.set_gold(0, 20_000);
        for &item in items {
            room.world
                .purchase(actor, BasicItem::from_template(item).unwrap())
                .unwrap();
        }
        run(&mut room, &mut rx);
    }

    // Retain the retail hand, opening XZ, viewer team, sight pair and all
    // damage/vamp operands through contact. A repeated 61 fails equality.
    #[tokio::test]
    async fn aral_hero_releases_keep_one_sight_pair_through_impact() {
        use Unit::*;
        macro_rules! contact {
            ($hero:ident, $victim:ident, $level:literal, $items:expr, $viewer:literal,
             $x:literal, $z:literal, $alt:literal, $play:literal, $($hit:expr),+) => {
                aral_view($hero, $victim, $level, &$items, $viewer, |r, rx| {
                    strike(r, rx, $victim, Position {x: f32::from_bits($x), y: f32::from_bits($z)}, $alt,
                       &[Play($play), Anchor, Reveal(0x4066), Global(0x4066), $($hit),+]);
                });
            };
        }
        // 8033dd36 #5180, ff8a37e1 #10306, b98d3255 #6580.
        contact!(
            Ylva,
            Amael,
            4,
            [505, 500],
            2,
            0x408790a8,
            0x3e303c33,
            false,
            11,
            Damage(0xc2c11a7c, 5, 0, 0),
            Vamp(0x411a7b97, 5, 0, 0)
        );
        contact!(
            Lance,
            Alpha,
            4,
            [534],
            5,
            0xc0a968c5,
            0xbf6db0a6,
            true,
            9,
            Damage(0xc29869ee, 5, 0, 0)
        );
        contact!(
            Amael,
            Inara,
            4,
            [458, 499, 460, 477, 467, 504],
            2,
            0xc0da5800,
            0x40fe516b,
            true,
            9,
            Damage(0xc2a4234f, 5, 0, 0),
            Vamp(0x40834f73, 5, 0, 0)
        );
        // 8454884c #6261, 36d93919 #10260, 2f7085e8 #8376.
        contact!(
            Ringo,
            Karas,
            4,
            [490, 459, 459],
            2,
            0xc0b0fb64,
            0x40563b59,
            false,
            8,
            Damage(0xc284b841, 5, 0, 0)
        );
        contact!(
            Vox,
            Hero009,
            5,
            [490, 499, 459],
            5,
            0x4146dc48,
            0x407d55af,
            true,
            11,
            Damage(0xc259ee58, 5, 0, 0),
            Vamp(0x402e5847, 5, 0, 0),
            Damage(0xc1cfc656, 1, 1, 0),
            Vamp(0x3fa63845, 5, 0, 0)
        );
        contact!(
            Ylva,
            Skye,
            4,
            [461, 458, 518, 469],
            5,
            0xc187f530,
            0x40fbd547,
            false,
            11,
            Damage(0xc2ad1cdb, 5, 0, 0)
        );
    }

    // The victim's level and equipment matter to the exact 041E operand.
    // Check through contact, including all intervening 61 and 66 grants.
    macro_rules! ranked_duel {
        ($test:ident, $source:ident, $level:literal, $items:expr, $viewer:literal,
         $target:ident, $rank:literal, $armor:expr, $x:literal, $z:literal, $alt:literal,
         $play:literal, $bits:literal, $byte:literal) => {
            #[tokio::test]
            async fn $test() {
                aral_view(
                    Unit::$source,
                    Unit::$target,
                    $level,
                    &$items,
                    $viewer,
                    |room, rx| {
                        let target = room.world.entities[1].id;
                        let start = room.world.entities.level(1);
                        room.world
                            .practice_add_levels(target, $rank - start)
                            .unwrap();
                        room.world.entities.set_gold(1, 20_000);
                        for item in $armor {
                            room.world
                                .purchase(target, BasicItem::from_template(item).unwrap())
                                .unwrap();
                        }
                        strike(
                            room,
                            rx,
                            Unit::$target,
                            Position {
                                x: f32::from_bits($x),
                                y: f32::from_bits($z),
                            },
                            $alt,
                            &[
                                Play($play),
                                Anchor,
                                Reveal(0x4066),
                                Global(0x4066),
                                Damage($bits, 5, $byte, 0),
                            ],
                        );
                    },
                );
            }
        };
    }

    ranked_duel!(
        inara_glaive_12400,
        Inara,
        5,
        [490, 459, 459],
        5,
        Glaive,
        5,
        [505, 500],
        0xc1d06a35,
        0x40cfe6de,
        true,
        10,
        0xc28b3333,
        0
    );
    ranked_duel!(
        hero016_ardan_3453,
        Rona,
        4,
        [513, 477, 475],
        2,
        Ardan,
        4,
        [458, 458, 504, 501, 469],
        0xc11b09b5,
        0x4126d5e3,
        false,
        10,
        0xc247b7fb,
        0
    );
    ranked_duel!(
        karas_hero016_6323,
        Karas,
        4,
        [459, 460, 477, 463],
        5,
        Rona,
        4,
        [513, 477, 475],
        0xc14b641c,
        0x4045bb55,
        false,
        8,
        0xc294313a,
        1
    );
    ranked_duel!(
        ardan_hero016_10262,
        Ardan,
        5,
        [458, 458, 504, 501, 469],
        5,
        Rona,
        5,
        [513, 477, 475],
        0x4047ec63,
        0x4060259d,
        true,
        8,
        0xc2a2aaab,
        0
    );
    ranked_duel!(
        magnus_krul_10547,
        Magnus,
        5,
        [462, 512, 472],
        5,
        Hero009,
        5,
        [513, 477, 475],
        0x41412cc2,
        0x40f3c92b,
        false,
        8,
        0xc2908889,
        0
    );
    ranked_duel!(
        hero010_caine_9994,
        Skaarf,
        5,
        [512, 472, 462],
        5,
        Caine,
        5,
        [505, 461, 481, 481, 481, 481],
        0xc105c3ab,
        0x3ff1e208,
        false,
        10,
        0xc295ee19,
        0
    );

    #[derive(Debug, PartialEq)]
    enum CastRow {
        Energy(f32),
        SelfPlay,
        Grant(u16, u16),
        Override(u32, u32),
        Attribute(u8, u8, f32),
        Cooldown(u32),
    }
    use CastRow::*;

    fn self_release(
        room: &mut Room,
        rx: &mut mpsc::Receiver<Delivery>,
        rank: u8,
        ticks: u64,
    ) -> Vec<CastRow> {
        use halcyon_protocol::{
            ActorResource, AttributeChange, ModifyCooldownBody, OverrideAbilityBody, ResourceChange,
        };
        let actor = room.world.entities[0].id;
        let wire = u32::from(wire_id(actor));
        room.world.entities.set_ability_ranks(0, [rank, 0, 0]);
        while rx.try_recv().is_ok() {}
        room.world
            .command(
                actor,
                Command::Cast {
                    slot: halcyon_sim::AbilitySlot::A,
                    target: halcyon_sim::CastTarget::SelfCast,
                },
            )
            .unwrap();
        let mut rows = Vec::new();
        for _ in 0..ticks {
            room.tick();
            while let Ok(d) = rx.try_recv() {
                let batch = d.reservation().map_or(Cow::Borrowed(d.messages()), |ids| {
                    ids.rewritten(d.messages()).unwrap()
                });
                for m in batch.iter() {
                    if let Some(c) = ResourceChange::read(m) {
                        if c.actor == wire && c.resource() == ActorResource::Energy && c.value < 0.
                        {
                            rows.push(Energy(c.value));
                        }
                    } else if m.is(Opcode::PlayTargetAbility) {
                        let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                        if p.actor == wire {
                            assert_eq!((p.target, p.selector), (u32::MAX, 0));
                            rows.push(SelfPlay);
                        }
                    } else if let Some(c) = AttributeChange::read(m) {
                        if c.actor == wire {
                            rows.push(Attribute(c.index, c.layer, c.value));
                        }
                    } else if m.is(Opcode::ModifyCooldown) {
                        let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                        if cd.owner == wire {
                            rows.push(Cooldown(cd.key));
                        }
                    } else if m.is(Opcode::OverrideAbility) {
                        let o = OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap();
                        if o.actor == wire {
                            rows.push(Override(o.key, o.replacement));
                        }
                    } else if let Ok(Fields::BuffApplication(b)) = m.fields()
                        && b.prefix.target == wire
                        && b.prefix.source == wire
                    {
                        rows.push(Grant(b.prefix.definition, b.prefix.duration_bits));
                    }
                }
            }
        }
        rows
    }

    #[tokio::test]
    async fn ylva_charge_control_carries_the_self_slow_13213() {
        aral_view(Unit::Ylva, Unit::Gwen, 5, &[], 2, |room, rx| {
            room.world.entities.set_position(0, Position::default());
            assert_eq!(
                self_release(room, rx, 3, 4),
                [
                    Energy(-35.),
                    SelfPlay,
                    Grant(1047, 0x4600),
                    Grant(1048, 0x3e66)
                ]
            );
            let actor = u32::from(wire_id(room.world.entities[0].id));
            for _ in 0..=6 * TICK_HZ {
                room.tick();
                while let Ok(d) = rx.try_recv() {
                    for m in d.messages() {
                        if let Some(a) = halcyon_protocol::AttributeChange::read(m) {
                            assert_ne!((a.actor, a.index, a.layer), (actor, 18, 2), "{a:?}");
                        }
                    }
                }
            }
        });
    }

    fn assert_ylva_layers(room: &Room, viewer: usize, pct: f32) {
        use crate::transport::recording::keyframe::Snapshot;
        use halcyon_protocol::HeroSpawnBody;
        let id = room.world.entities[0].id;
        let mirror = room.scene_views[viewer].mirror.get(id).unwrap();
        let hero = Snapshot::capture(room, viewer, room.world.tick + 1)
            .render_observed(&[])
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|hero| hero.actor == u32::from(wire_id(id)))
            .unwrap();
        assert_eq!(hero.move_speed_pct, pct);
        assert_eq!(
            (hero.move_speed, hero.move_speed_bonus, hero.move_speed_pct),
            (
                mirror.move_speed_base,
                mirror.move_speed_flat,
                mirror.move_speed_pct
            )
        );
    }

    #[tokio::test]
    async fn ylva_charge_projects_enemy_and_overdrive_windups() {
        // 2f7085e8 #7150, 2becf48d #16864 and 8033dd36 #41956.
        for (viewer, level, rank, cost, windup) in [
            (1, 4, 1, 25., 0x3e66),
            (1, 6, 3, 35., 0x3e66),
            (2, 8, 5, 45., 0x3ccc),
        ] {
            aral_view(Unit::Ylva, Unit::Gwen, level, &[], viewer, |room, rx| {
                room.world.entities.set_position(0, Position::default());
                room.world
                    .entities
                    .set_position(viewer, Position { x: 1., y: 0. });
                assert_eq!(
                    self_release(room, rx, rank, 4),
                    [
                        Energy(-cost),
                        SelfPlay,
                        Grant(1047, 0x4600),
                        Grant(1048, windup)
                    ]
                );
                assert_eq!(room.world.actor_move_speed_snapshot(0).pct_amp, -0.3);
                assert_ylva_layers(room, viewer, 0.);
            });
        }
    }

    #[tokio::test]
    async fn ylva_charge_death_and_respawn_balance_only_the_owners_debit() {
        use halcyon_sim::{Event, LifecycleEvent};
        for viewer in 0..=2 {
            aral_view(Unit::Ylva, Unit::Gwen, 5, &[], viewer, |room, rx| {
                let victim = room.world.entities[0].id;
                let killer = room.world.entities[1].id;
                room.world.entities.set_position(0, Position::default());
                room.world
                    .entities
                    .set_position(1, Position { x: 1., y: 0. });
                let rows = self_release(room, rx, 3, 4);
                let changes: Vec<_> = rows
                    .iter()
                    .filter_map(|row| match row {
                        Attribute(18, 2, v) => Some(*v),
                        _ => None,
                    })
                    .collect();
                let owner = viewer == 0;
                assert_eq!(changes, if owner { vec![-0.3] } else { vec![] });
                assert_ylva_layers(room, viewer, if owner { -0.3 } else { 0. });
                room.world.entities.set_hp(0, 1.);
                room.world.command(killer, Command::Attack(victim)).unwrap();
                let died = |e: &Event| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == victim);
                assert!((0..3 * TICK_HZ).any(|_| room.tick_capturing_events().iter().any(died)));
                let respawn = room.world.tick + 7 * TICK_HZ;
                room.world.entities.set_respawn(0, respawn);
                let returned = |e: &Event| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id, .. }) if *id == victim);
                assert!(
                    (0..=7 * TICK_HZ).any(|_| room.tick_capturing_events().iter().any(returned))
                );
                room.tick();
                let mut restores = Vec::new();
                while let Ok(d) = rx.try_recv() {
                    for m in d.messages() {
                        if let Some(a) = halcyon_protocol::AttributeChange::read(m)
                            && (a.actor, a.index, a.layer) == (u32::from(wire_id(victim)), 18, 2)
                        {
                            restores.push(a.value);
                        }
                    }
                }
                assert_eq!(restores, if owner { vec![0.3] } else { vec![] });
                assert_ylva_layers(room, viewer, 0.);
            });
        }
    }

    #[tokio::test]
    async fn tony_jawbreaker_opens_with_five_overrides_12464() {
        let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            KnownQueue::SoloBots.as_str(),
            Some(&["Tony"]),
            Some(halcyon_data::BotDifficulty::VeryEasy),
            None,
        );
        let mut room = shared.lock().unwrap();
        assert_eq!(
            self_release(&mut room, &mut rx, 1, 2),
            [
                Energy(-40.),
                SelfPlay,
                Grant(61, 0x4066),
                Grant(860, 0x4400),
                Override(2, 1),
                Override(3, 1),
                Override(10, 1),
                Override(11, 1),
                Override(12, 1),
                Attribute(16, 1, 1.8),
                Grant(863, 0x4400)
            ]
        );
    }

    // 36d93919 #12886..12922 (6703), #12993..13037 (6737), same 042E.
    #[tokio::test]
    async fn vox_tank_12886_and_12993() {
        enemy_view(Unit::Vox, 5, &[490, 499, 459], |r, rx| {
            strike(
                r,
                rx,
                Unit::TankMinion,
                Position {
                    x: f32::from_bits(0x4224_2a09),
                    y: f32::from_bits(0x4079_bfe6),
                },
                false,
                &[
                    Play(10),
                    Anchor,
                    Reveal(0x4066),
                    Damage(0xc29e_0000, 5, 0, 0),
                    Vamp(0x407c_cccd, 5, 0, 0),
                    Damage(0xc208_0000, 1, 1, 0),
                    Vamp(0x3fd9_999a, 5, 0, 0),
                ],
            );
        });
    }
    // 2f7085e8 #20586..20627 (7601), #20918..20932 (7649).
    #[tokio::test]
    async fn blackfeather_first_mark_20586_and_20918() {
        for (unit, x, y) in [
            (Unit::TankMinion, 0xc21d_ee1b, 0x4091_f698),
            (Unit::LeadMinion, 0xc221_faa7, 0x409c_0a1c),
        ] {
            enemy_view(
                Unit::Blackfeather,
                6,
                &[459, 459, 477, 462, 512],
                |r, rx| {
                    strike(
                        r,
                        rx,
                        unit,
                        Position {
                            x: f32::from_bits(x),
                            y: f32::from_bits(y),
                        },
                        true,
                        &[
                            Play(8),
                            Anchor,
                            Reveal(0x4066),
                            Damage(0xc2ea_0000, 5, 0, 0),
                        ],
                    );
                },
            );
        }
    }
    // 8454884c #17383..17404 (5594).
    #[tokio::test]
    async fn blackfeather_first_vamp_17383() {
        enemy_view(
            Unit::Blackfeather,
            6,
            &[505, 500, 460, 463, 458],
            |r, rx| {
                strike(
                    r,
                    rx,
                    Unit::LeadMinion,
                    Position {
                        x: f32::from_bits(0xc0e1_45a2),
                        y: f32::from_bits(0x4096_11ac),
                    },
                    true,
                    &[
                        Play(8),
                        Anchor,
                        Reveal(0x4066),
                        Damage(0xc336_0000, 5, 0, 0),
                        Vamp(0x4191_999a, 5, 0, 0),
                    ],
                );
            },
        );
    }
    fn next_contact(
        r: &mut Room,
        rx: &mut mpsc::Receiver<Delivery>,
        source: u32,
        target: u32,
    ) -> Vec<Message> {
        for _ in 0..2 * TICK_HZ {
            r.tick();
            while let Ok(d) = rx.try_recv() {
                let messages = d.messages();
                if messages.iter().any(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body)
                            .is_ok_and(|h| (h.source, h.target) == (source, target))
                }) {
                    return d
                        .reservation()
                        .unwrap()
                        .rewritten(messages)
                        .unwrap()
                        .into_owned();
                }
            }
        }
        panic!("missing contact {source} -> {target}")
    }

    // 8454884c #17402..04, #17591..99 and #17723..28, with the
    // captured opening HP restored before the last attack.
    #[tokio::test]
    async fn rose_offensive_enemy_view() {
        use halcyon_sim::{AbilitySlot, CastTarget};
        enemy_view(
            Unit::Blackfeather,
            6,
            &[505, 500, 460, 463, 458],
            |r, rx| {
                let actor = r.world.entities[0].id;
                r.world.entities.set_ability_ranks(0, [3, 2, 1]);
                let i = (0..120 * TICK_HZ)
                    .find_map(|_| {
                        r.tick();
                        r.world.entities.iter().position(|e| {
                            e.type_id == Unit::LeadMinion.as_raw()
                                && e.team != r.world.entities[0].team
                        })
                    })
                    .unwrap();
                let victim = r.world.entities[i].id;
                let origin = Position { x: 0., y: 4. };
                let source = u32::from(wire_id(actor));
                let target = u32::from(wire_id(victim));
                let mut first = None;
                for (n, command) in [
                    Command::Attack(victim),
                    Command::Cast {
                        slot: AbilitySlot::C,
                        target: CastTarget::Point(Position { x: 6., ..origin }),
                    },
                    Command::Attack(victim),
                ]
                .into_iter()
                .enumerate()
                {
                    r.world.entities.set_position(0, origin);
                    r.world
                        .entities
                        .set_position(i, Position { x: 1., ..origin });
                    if n == 2 {
                        r.world.entities.set_hp(i, f32::from_bits(0x429510d2));
                    }
                    while rx.try_recv().is_ok() {}
                    r.world.command(actor, command).unwrap();
                    let batch = next_contact(r, rx, source, target);
                    let marks: Vec<_> = batch
                        .iter()
                        .filter_map(|m| match m.fields() {
                            Ok(Fields::BuffApplication(b))
                                if m.is(Opcode::ApplyBuffCompact)
                                    && (b.prefix.source, b.prefix.target) == (source, target) =>
                            {
                                Some(b.prefix)
                            }
                            _ => None,
                        })
                        .collect();
                    let impacts: Vec<_> = batch
                        .iter()
                        .filter(|m| m.is(Opcode::HealthImpact))
                        .map(|m| ImpactBody::read_body(&m.body).unwrap())
                        .filter(|h| h.target == source || h.target == target)
                        .map(|h| {
                            (
                                h.target,
                                h.source,
                                h.operand.to_bits(),
                                h.word,
                                h.byte,
                                h.flag,
                            )
                        })
                        .collect();
                    match n {
                        0 => {
                            assert_eq!(marks.len(), 1);
                            assert_eq!(marks[0].definition, 641);
                            first = Some(marks[0].instance);
                        }
                        1 => {
                            assert_eq!(
                                marks
                                    .iter()
                                    .map(|b| (b.definition, b.duration_bits))
                                    .collect::<Vec<_>>(),
                                [(645, 0x2e66), (641, 0x4700)]
                            );
                            assert_ne!(marks[0].instance, marks[1].instance);
                            assert!(marks.iter().all(|b| Some(b.instance) != first));
                            assert!(
                                !batch.iter().any(|m| {
                                    m.buff_stack().is_some_and(|b| b.target == target)
                                })
                            );
                            let last = batch
                                .iter()
                                .position(|m| {
                                    m.is(Opcode::HealthImpact)
                                        && ImpactBody::read_body(&m.body)
                                            .is_ok_and(|h| h.target == target && h.word == 67)
                                })
                                .unwrap();
                            assert_eq!(
                                batch[last + 1],
                                Message::health_impact(source, u32::MAX, 6., 5, 0, 0)
                            );
                            for (i, b) in marks.iter().enumerate() {
                                assert!(
                                    matches!(batch[last + 2 + i].fields(), Ok(Fields::BuffApplication(a)) if a.prefix == *b)
                                );
                            }
                        }
                        _ => assert_eq!(
                            impacts,
                            [
                                (source, source, 0x41f00000, 5, 0, 0),
                                (target, source, 0xc168ba2f, 16, 1, 0),
                                (source, u32::MAX, 0x3fba2e8c, 5, 0, 0),
                                (target, source, 0xc3360000, 5, 0, 0),
                                (source, u32::MAX, 0x40ee8150, 5, 0, 0)
                            ]
                        ),
                    }
                    r.world.command(actor, Command::Stop).unwrap();
                    for _ in 0..TICK_HZ {
                        r.tick();
                    }
                }
            },
        );
    }
    fn rise_strike(hero: &str, unit: Unit, alternate: bool, expected: &[Contact]) {
        let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            KnownQueue::SoloBots.as_str(),
            Some(&[hero]),
            Some(halcyon_data::BotDifficulty::VeryEasy),
            None,
        );
        strike(
            &mut shared.lock().unwrap(),
            &mut rx,
            unit,
            Position::default(),
            alternate,
            expected,
        );
    }

    // c65272bb #14107..08 (10117), #19387..88 (11290).
    #[tokio::test]
    async fn rise_strike_bear() {
        rise_strike("Tony", Unit::BigBear, true, &[Play(11), Reveal(0x4066)]);
    }

    #[tokio::test]
    async fn rise_strike_crystal_treant() {
        rise_strike(
            "Tony",
            Unit::CrystalTreant,
            false,
            &[Play(10), Reveal(0x4066)],
        );
    }

    // c65272bb #16999..17001 (10789, 10790).
    #[tokio::test]
    async fn rise_strike_outer_turret() {
        rise_strike(
            "Skye",
            Unit::OuterTurret5v5,
            true,
            &[
                Play(14),
                Reveal(0x4066),
                Global(0x4066),
                Damage(0xc2100000, 5, 0, 0),
            ],
        );
    }

    // c65272bb #18079..18107 (11080).
    #[tokio::test]
    async fn inara_ranged_18079() {
        rise_strike(
            "Inara",
            Unit::MinionRange5v5,
            true,
            &[Play(10), Reveal(0x4066), Damage(0xc2ab_999a, 5, 0, 0)],
        );
    }
}
