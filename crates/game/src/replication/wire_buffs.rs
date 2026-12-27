//! Buff instances as clients see them.
//!
//! Outgoing frames replace internal keys with compact match IDs after the
//! last consumer that compares internal instances. Ordinary effects get a
//! fresh ID per grant. Permanent controller slots keep their ID across a
//! cancellation, but each grant still has a separate lifetime.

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
    /// A permanent self controller in the scene's periodic namespace.
    controller: bool,
    /// Inventory controllers can share a definition with a simulation grant.
    cleared_by_death: bool,
    created: u64,
    sequence: u64,
    /// Local expiry on the client. None is an indefinite effect.
    expires: Option<u64>,
    released: Option<u64>,
}

impl Grant {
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
    wire: u32,
}

/// Filters may drop records and add unrelated ones before encoding. Keep the
/// ordered subsequence of instance-bearing records, including repeated keys.
#[derive(Clone, Default)]
pub(crate) struct BuffReservation(Option<Arc<[Binding]>>);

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

    pub(crate) fn rewrite(&self, messages: &mut [Message]) -> Result<(), ErrorKind> {
        let mut bindings = self.0.as_deref().unwrap_or_default().iter();
        for message in messages {
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let binding = bindings
                .find(|b| {
                    b.subject.key == subject.key
                        && b.subject.role == subject.role
                        && message.is(b.opcode)
                })
                .ok_or(ErrorKind::InvalidData)?;
            write_instance(message, subject, binding.wire)?;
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
        self.rewrite(&mut copy)?;
        Ok(Cow::Owned(copy))
    }
}

fn write_instance(message: &mut Message, subject: Subject, wire: u32) -> Result<(), ErrorKind> {
    if wire == NO_INSTANCE {
        return Err(ErrorKind::InvalidData);
    }
    message.body[subject.offset..subject.offset + size_of::<u32>()]
        .copy_from_slice(&wire.to_be_bytes());
    Ok(())
}

type Slot = (Key, usize);

struct WireBuffInstances {
    current_tick: u64,
    sequence: u64,
    /// Each viewer walks this tick's replacements independently. The last
    /// grant in each history is the room's current application.
    delivered: HashMap<(Viewer, Key), usize>,
    fallen_heroes: HashSet<u32>,
    next_sweep: u64,
    next_wire_buff_instance: u32,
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
            delivered: HashMap::new(),
            fallen_heroes: HashSet::new(),
            next_sweep: GRANT_RETENTION_TICKS,
            next_wire_buff_instance: FIRST_DYNAMIC_INSTANCE,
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
            self.delivered.clear();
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
        let seen = self.delivered.get(&(viewer, key)).copied();
        let tick = self.current_tick;
        let index = match subject.role {
            Role::Application { definition } => {
                // After this viewer ends a grant, another viewer may already
                // have reserved its successor, even within this very tick.
                let index = match seen {
                    Some(i) if grants[i].released == Some(tick) || i < latest => i + 1,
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
            Role::End => seen.unwrap_or_else(|| {
                grants
                    .iter()
                    .position(|g| g.released == Some(tick))
                    .unwrap_or(latest)
            }),
            Role::Duration | Role::Reference => seen.unwrap_or(latest),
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
            controller,
            cleared_by_death: false,
            created: self.current_tick,
            expires: None,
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

    fn reserve(
        &mut self,
        messages: &[Message],
        viewer: Option<Viewer>,
        boundary: u64,
    ) -> BuffReservation {
        let mut bindings = Vec::new();
        for (position, message) in messages.iter().enumerate() {
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let known = match viewer {
                Some(viewer) => self.live_slot(viewer, subject, &messages[position + 1..]),
                None => self.snapshot_slot(subject, boundary),
            };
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
                opcode: message.known_opcode().unwrap(),
                wire,
            });
            let Some((key, index)) = slot else { continue };
            if let Some(viewer) = viewer {
                if matches!(subject.role, Role::Application { .. } | Role::End) {
                    self.delivered.insert((viewer, key), index);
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
                    grant.expires = expires;
                    grant.cleared_by_death = cleared;
                }
                Role::Duration => {
                    if let Some(BuffChange::Duration(seconds)) =
                        message.buff_mutation().map(|m| m.change)
                    {
                        grant.expires = Self::deadline(tick, seconds);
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
        self.reserve_for(Viewer::Peer(0), messages)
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
            let Some((key, index)) = table.snapshot_slot(subject, table.sequence) else {
                if subject.key.internal < FIRST_DYNAMIC_INSTANCE {
                    continue;
                }
                return Err(ErrorKind::InvalidData);
            };
            write_instance(message, subject, table.grants[&key][index].wire)?;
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
        self.rewrite(&mut messages)?;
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
        let mut checkpoint = [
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
