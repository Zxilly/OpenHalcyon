//! Buff instances as clients see them.
//!
//! Every official `043E`/`043F` instance comes from the match's own ID counter,
//! stays below 17,400 and is never given to a second grant. The simulation and
//! the replication layer instead key instances by namespace, and use the same
//! key again when an effect is reapplied. Outgoing frames replace those keys
//! with compact IDs here, after the last consumer that compares internal
//! instances.

use crate::modes::scene::hero_passives;
use halcyon_protocol::{BuffChange, Fields, Message, Opcode};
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
/// Output queues hold less than 13 seconds of deliveries. An ended grant stays
/// known for longer than that, then leaves the table for good.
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

#[derive(Clone, Copy)]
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
    created: u64,
    /// Local expiry on the client. None is an indefinite effect.
    expires: Option<u64>,
    released: Option<u64>,
}

impl Grant {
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

/// A grant by key and position. Grants are only removed between batches.
type Slot = (Key, usize);

/// A batch can end a grant and reapply the same key. Message order decides
/// which of the two a reference means.
#[derive(Default)]
struct BatchOrder {
    applications: HashSet<Key>,
    current: HashMap<Key, Slot>,
}

impl BatchOrder {
    fn new(messages: &[Message]) -> Self {
        Self {
            applications: messages
                .iter()
                .filter_map(Subject::read)
                .filter(|subject| matches!(subject.role, Role::Application { .. }))
                .map(|subject| subject.key)
                .collect(),
            current: HashMap::new(),
        }
    }

    fn pass(&mut self, subject: Subject, slot: Slot) {
        if matches!(subject.role, Role::Application { .. }) {
            self.current.insert(subject.key, slot);
        }
    }
}

struct WireBuffInstances {
    current_tick: u64,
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
            next_sweep: GRANT_RETENTION_TICKS,
            next_wire_buff_instance: FIRST_DYNAMIC_INSTANCE,
            grants: HashMap::new(),
            targets: HashMap::new(),
            fixed: HashSet::new(),
        }
    }
}

impl WireBuffInstances {
    fn set_tick(&mut self, tick: u64) {
        self.current_tick = self.current_tick.max(tick);
        if self.current_tick < self.next_sweep {
            return;
        }
        // A queued batch can still need whatever ended since the last sweep,
        // even if the clock has just jumped.
        let last_sweep = self.next_sweep - GRANT_RETENTION_TICKS;
        self.next_sweep = self.current_tick + GRANT_RETENTION_TICKS;
        self.grants.retain(|_, grants| {
            grants.retain(|grant| grant.end().is_none_or(|end| end >= last_sweep));
            !grants.is_empty()
        });
        let grants = &self.grants;
        self.targets
            .retain(|&internal, &mut target| grants.contains_key(&Key { target, internal }));
    }

    fn deadline(&self, seconds: f32) -> Option<u64> {
        // Includes the binary16 infinite duration (-1, 0xBC00).
        (seconds.is_finite() && seconds >= 0.).then(|| {
            let ticks = (seconds * TICK_HZ as f32).ceil() as u64;
            self.current_tick.saturating_add(ticks)
        })
    }

    /// The grant a batch reserved at `tick` means. Reservations made since then
    /// do not change the answer.
    fn resolve(&self, order: &BatchOrder, subject: Subject, tick: u64) -> Option<Slot> {
        let mut key = subject.key;
        if let Role::Application { definition } = subject.role {
            let grants = self.grants.get(&key)?;
            let named = |grant: &Grant| grant.names(definition);
            return grants
                .iter()
                .rposition(|grant| named(grant) && grant.created <= tick)
                .or_else(|| grants.iter().position(named))
                .map(|index| (key, index));
        }
        if let Some(&slot) = order.current.get(&key) {
            return Some(slot);
        }
        if !self.grants.contains_key(&key) {
            key.target = *self.targets.get(&key.internal)?;
        }
        let grants = self.grants.get(&key)?;
        let latest = grants
            .iter()
            .rposition(|grant| grant.created <= tick)
            .unwrap_or(0);
        // Another seat may already have received the replacement in this tick.
        // The rest still end the grant it replaced before they apply it.
        if grants[latest].created == tick
            && let Some(previous) = grants.iter().rposition(|grant| grant.created < tick)
            && (order.applications.contains(&subject.key)
                || matches!(subject.role, Role::End) && grants[previous].released == Some(tick))
        {
            return Some((key, previous));
        }
        Some((key, latest))
    }

    /// The grant an application delivers again: to another seat in the same
    /// tick, or to a viewer that meets the effect while it is still running.
    fn redelivered(&self, key: Key, definition: u16) -> Option<Slot> {
        let tick = self.current_tick;
        self.grants
            .get(&key)?
            .iter()
            .rposition(|grant| {
                grant.names(definition) && (grant.created == tick || grant.live(tick))
            })
            .map(|index| (key, index))
    }

    fn grant(&mut self, subject: Subject) -> Option<Slot> {
        let Key { target, internal } = subject.key;
        let definition = match subject.role {
            Role::Application { definition } => Some(definition),
            // Nothing dynamic is known by this low ID. It names a structure.
            _ if internal < FIRST_DYNAMIC_INSTANCE => return None,
            _ => None,
        };
        // A simulation counter can reach a low ID that a structure owns.
        let wire = if internal < FIRST_DYNAMIC_INSTANCE && self.fixed.insert(internal) {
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
        grants.push(Grant {
            wire,
            definition,
            created: self.current_tick,
            expires: None,
            released: None,
        });
        let slot = (subject.key, grants.len() - 1);
        self.targets.insert(internal, target);
        Some(slot)
    }

    fn applied_deadline(&self, message: &Message) -> Option<u64> {
        let Ok(Fields::BuffApplication(buff)) = message.fields() else {
            return None;
        };
        if hero_passives::increment_capacity(&buff).is_some()
            || hero_passives::transient_launcher(buff.prefix)
        {
            Some(self.current_tick)
        } else {
            self.deadline(buff.prefix.duration())
        }
    }

    fn reserve(&mut self, messages: &[Message], missing_only: bool) {
        let mut order = BatchOrder::new(messages);
        for message in messages {
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let known = match subject.role {
                Role::Application { definition } if !missing_only => {
                    self.redelivered(subject.key, definition)
                }
                _ => self.resolve(&order, subject, self.current_tick),
            };
            let Some((key, index)) = known.or_else(|| self.grant(subject)) else {
                continue;
            };
            order.pass(subject, (key, index));
            if missing_only && known.is_some() {
                continue;
            }
            let tick = self.current_tick;
            let expires = match subject.role {
                Role::Application { .. } => Some(self.applied_deadline(message)),
                Role::Duration => match message.buff_mutation().map(|m| m.change) {
                    Some(BuffChange::Duration(seconds)) => Some(self.deadline(seconds)),
                    _ => None,
                },
                // A stack or attribute reference does not change the timer.
                Role::End | Role::Reference => None,
            };
            let Some(grant) = self.grants.get_mut(&key).and_then(|g| g.get_mut(index)) else {
                continue;
            };
            if let Some(expires) = expires {
                grant.expires = expires;
            }
            match subject.role {
                Role::Application { definition } => grant.definition = Some(definition),
                Role::End => {
                    grant.released.get_or_insert(tick);
                }
                Role::Duration | Role::Reference => {}
            }
        }
    }

    fn rewrite(&self, messages: &mut [Message], tick: u64) -> Result<(), ErrorKind> {
        let mut order = BatchOrder::new(messages);
        for message in messages {
            let Some(subject) = Subject::read(message) else {
                continue;
            };
            let Some(slot) = self.resolve(&order, subject, tick) else {
                if subject.key.internal < FIRST_DYNAMIC_INSTANCE {
                    continue;
                }
                return Err(ErrorKind::InvalidData);
            };
            order.pass(subject, slot);
            let (key, index) = slot;
            message.body[subject.offset..subject.offset + size_of::<u32>()]
                .copy_from_slice(&self.grants[&key][index].wire.to_be_bytes());
        }
        Ok(())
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
        self.lock().set_tick(tick);
    }

    /// Fix the IDs while the room lock is held. Socket tasks can encode in
    /// any order and must not decide the numbering or change lifetimes.
    /// Returns the tick that [`Self::rewritten_at`] needs for this batch.
    pub(crate) fn reserve(&self, messages: &[Message]) -> u64 {
        let mut table = self.lock();
        table.reserve(messages, false);
        table.current_tick
    }

    /// A seek snapshot can introduce effects absent from every live seat.
    /// Never replay a delayed application, mutation or destroy over a newer
    /// live reservation. The room alone advances the clock.
    pub(crate) fn reserve_checkpoint(&self, messages: &[Message]) {
        self.lock().reserve(messages, true);
    }

    /// Rewrite a batch reserved in the current tick.
    pub(crate) fn rewrite(&self, messages: &mut [Message]) -> Result<(), ErrorKind> {
        let table = self.lock();
        table.rewrite(messages, table.current_tick)
    }

    /// Rewrite a batch that waited in a queue since `tick`. An effect without a
    /// reservation must never put a namespaced ID on the wire.
    pub(crate) fn rewrite_at(&self, messages: &mut [Message], tick: u64) -> Result<(), ErrorKind> {
        self.lock().rewrite(messages, tick)
    }

    /// [`Self::rewrite`] for a batch whose internal IDs are still needed.
    pub(crate) fn rewritten<'a>(
        &self,
        messages: &'a [Message],
    ) -> Result<Cow<'a, [Message]>, ErrorKind> {
        let tick = self.lock().current_tick;
        self.rewritten_at(messages, tick)
    }

    /// [`Self::rewrite_at`] for a batch whose internal IDs are still needed.
    pub(crate) fn rewritten_at<'a>(
        &self,
        messages: &'a [Message],
        tick: u64,
    ) -> Result<Cow<'a, [Message]>, ErrorKind> {
        if !names_an_instance(messages) {
            return Ok(Cow::Borrowed(messages));
        }
        let mut messages = messages.to_vec();
        self.rewrite_at(&mut messages, tick)?;
        Ok(Cow::Owned(messages))
    }
}

/// Whether the IDs of a batch depend on the tick that reserved it.
pub(crate) fn names_an_instance(messages: &[Message]) -> bool {
    messages.iter().any(|m| Subject::read(m).is_some())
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
        table.reserve(batch);
        wire(&table.rewritten(batch).unwrap())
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
        assert_eq!(send(&table, &[cancel]), [7_002], "the grant it replaced");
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
        assert_eq!(send(&table, &swap), expected);
        // A seat can receive the two halves in separate deliveries.
        assert_eq!(send(&table, &swap[..1]), [7_000]);
        assert_eq!(send(&table, &swap[2..]), [7_001, 7_001]);
        table.set_tick(2);
        assert_eq!(send(&table, &swap[..1]), [7_001]);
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
            .flat_map(|(tick, batch)| wire(&table.rewritten_at(*batch, *tick).unwrap()))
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
        table.set_tick(1);
        assert_eq!(apply(&table, 1500, internal, PERMANENT), 7_001);
        table.set_tick(2);
        let mut checkpoint = [
            DestroyEntityBody { actor: 1500 }.encode(),
            cancel,
            application(1500, internal + 1, 0, PERMANENT),
        ];
        table.reserve_checkpoint(&checkpoint);
        table.rewrite_at(&mut checkpoint, 0).unwrap();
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
        let tick = table.reserve(&grant);
        table.set_tick(10 * GRANT_RETENTION_TICKS);
        assert_eq!(wire(&table.rewritten_at(&grant, tick).unwrap()), [7_000]);
        table.set_tick(11 * GRANT_RETENTION_TICKS);
        assert!(table.lock().grants.is_empty());

        let table = SharedWireBuffInstances::default();
        let cancel = [reference(Opcode::CancelBuff, 1500, 0x50_0001)];
        let tick = table.reserve(&cancel);
        table.set_tick(2 * GRANT_RETENTION_TICKS);
        assert_eq!(wire(&table.rewritten_at(&cancel, tick).unwrap()), [7_000]);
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
}
