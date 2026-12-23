//! Buff instances as clients see them.
//!
//! Every official `043E`/`043F` instance comes from the match's own ID counter
//! and stays below 17,400. The simulation and the replication layer instead
//! key instances by namespace, which keeps them stable and collision-free but
//! far larger. Outgoing frames replace those with compact IDs here, after the
//! last consumer that compares internal instances.

use crate::modes::scene::hero_passives;
use halcyon_protocol::{BuffChange, Fields, Message, Opcode};
use halcyon_sim::TICK_HZ;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

/// Reserved for output. Even sequential producer IDs can grow into this band.
const COMPACT_INSTANCES: Range<u32> = 48_000..65_000;
const REUSE_GRACE_TICKS: u64 = 10 * TICK_HZ;

const TARGET: Range<usize> = 0..4;
/// 043E/043F carry target, source and binary16 duration before the instance.
const APPLIED_INSTANCE_OFFSET: usize = 10;
/// Mutations and 041C name the instance immediately after the actor.
const REFERENCED_INSTANCE_OFFSET: usize = 4;

struct Holder {
    internal: u32,
    target: u32,
    /// Earliest safe reuse, including grace. None pins an indefinite effect.
    expires_tick: Option<u64>,
}

struct WireBuffInstances {
    current_tick: u64,
    next_wire_buff_instance: u32,
    compact: HashMap<u32, u32>,
    holders: HashMap<u32, Holder>,
    by_target: HashMap<u32, Vec<u32>>,
}

impl Default for WireBuffInstances {
    fn default() -> Self {
        Self {
            current_tick: 0,
            next_wire_buff_instance: COMPACT_INSTANCES.start,
            compact: HashMap::new(),
            holders: HashMap::new(),
            by_target: HashMap::new(),
        }
    }
}

impl WireBuffInstances {
    fn unindex(&mut self, target: u32, slot: u32) {
        if let Some(slots) = self.by_target.get_mut(&target) {
            if let Some(i) = slots.iter().position(|&id| id == slot) {
                slots.swap_remove(i);
            }
            if slots.is_empty() {
                self.by_target.remove(&target);
            }
        }
    }

    fn allocate(&mut self, internal: u32, target: u32) -> Option<u32> {
        for _ in COMPACT_INSTANCES {
            let candidate = self.next_wire_buff_instance;
            self.next_wire_buff_instance += 1;
            if self.next_wire_buff_instance == COMPACT_INSTANCES.end {
                self.next_wire_buff_instance = COMPACT_INSTANCES.start;
            }
            if let Some(old) = self.holders.get(&candidate) {
                if old.expires_tick.is_none_or(|end| self.current_tick < end) {
                    continue;
                }
                self.compact.remove(&old.internal);
                self.unindex(old.target, candidate);
            }
            self.compact.insert(internal, candidate);
            self.holders.insert(
                candidate,
                Holder {
                    internal,
                    target,
                    expires_tick: None,
                },
            );
            self.by_target.entry(target).or_default().push(candidate);
            return Some(candidate);
        }
        // Never steal an active slot, even if a malformed stream exhausts the band.
        None
    }

    fn deadline(&self, seconds: f32) -> Option<u64> {
        // Includes the binary16 infinite duration (-1, 0xBC00).
        (seconds.is_finite() && seconds >= 0.).then(|| {
            let ticks = (seconds * TICK_HZ as f32).ceil() as u64;
            self.current_tick
                .saturating_add(ticks)
                .saturating_add(REUSE_GRACE_TICKS)
        })
    }

    fn reserve(&mut self, message: &Message) {
        let Some(bytes) = message.body.get(TARGET) else {
            return;
        };
        let target = u32::from_be_bytes(bytes.try_into().unwrap());
        if message.is(Opcode::DestroyEntity) {
            if let Some(slots) = self.by_target.remove(&target) {
                for slot in slots {
                    self.holders.get_mut(&slot).unwrap().expires_tick = self.deadline(0.);
                }
            }
            return;
        }
        let Some((_, internal)) = remapped_instance(message) else {
            return;
        };
        let known = self.compact.get(&internal).copied();
        let Some(slot) = known.or_else(|| self.allocate(internal, target)) else {
            return;
        };
        let deadline = match message.known_opcode() {
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                let Ok(Fields::BuffApplication(buff)) = message.fields() else {
                    return;
                };
                // A re-declared target can reapply a buff during its destroy grace.
                let previous = self.holders[&slot].target;
                if previous != target {
                    self.unindex(previous, slot);
                    self.holders.get_mut(&slot).unwrap().target = target;
                }
                let slots = self.by_target.entry(target).or_default();
                if known.is_some() && !slots.contains(&slot) {
                    slots.push(slot);
                }
                if hero_passives::increment_capacity(&buff).is_some()
                    || hero_passives::transient_launcher(buff.prefix)
                {
                    self.deadline(0.)
                } else {
                    self.deadline(buff.prefix.duration())
                }
            }
            Some(Opcode::ModifyBuffDuration) => {
                let Some(BuffChange::Duration(seconds)) = message.buff_mutation().map(|m| m.change)
                else {
                    return;
                };
                self.deadline(seconds)
            }
            Some(Opcode::CancelBuff | Opcode::TimeoutBuff) => self.deadline(0.),
            // A stack or attribute reference does not change the timer.
            _ => return,
        };
        self.holders.get_mut(&slot).unwrap().expires_tick = deadline;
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
        let mut table = self.lock();
        table.current_tick = table.current_tick.max(tick);
    }

    /// Fix the IDs while the room lock is held. Socket tasks can encode in
    /// any order and must not decide the numbering or change lifetimes.
    pub(crate) fn reserve(&self, messages: &[Message]) {
        let mut table = self.lock();
        for message in messages {
            table.reserve(message);
        }
    }

    /// A seek snapshot can introduce effects absent from every live seat.
    /// Never replay a delayed application, mutation or destroy over a newer
    /// live reservation. The room alone advances the clock.
    pub(crate) fn reserve_checkpoint(&self, messages: &[Message]) {
        let mut table = self.lock();
        for message in messages {
            if let Some((_, internal)) = remapped_instance(message)
                && !table.compact.contains_key(&internal)
            {
                table.reserve(message);
            }
        }
    }

    /// An exhausted table or a delivery that outlived its reservation must
    /// never put a namespaced ID on the wire or alias another live effect.
    pub(crate) fn rewrite(&self, messages: &mut [Message]) -> Result<(), ErrorKind> {
        let table = self.lock();
        for message in messages {
            if let Some((offset, internal)) = remapped_instance(message) {
                let compact = table.compact.get(&internal).ok_or(ErrorKind::InvalidData)?;
                message.body[offset..offset + size_of::<u32>()]
                    .copy_from_slice(&compact.to_be_bytes());
            }
        }
        Ok(())
    }

    /// [`Self::rewrite`] for a batch whose internal IDs are still needed.
    pub(crate) fn rewritten<'a>(
        &self,
        messages: &'a [Message],
    ) -> Result<Cow<'a, [Message]>, ErrorKind> {
        if !messages.iter().any(|m| remapped_instance(m).is_some()) {
            return Ok(Cow::Borrowed(messages));
        }
        let mut messages = messages.to_vec();
        self.rewrite(&mut messages)?;
        Ok(Cow::Owned(messages))
    }
}

/// Read an internal instance before the single rewrite at the output boundary.
fn remapped_instance(message: &Message) -> Option<(usize, u32)> {
    let offset = match message.known_opcode()? {
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => APPLIED_INSTANCE_OFFSET,
        Opcode::ModifyBuffDuration
        | Opcode::ModifyBuffStack
        | Opcode::CancelBuff
        | Opcode::TimeoutBuff
        | Opcode::DecrementBuffStack
        | Opcode::ModifyActorAttribute => REFERENCED_INSTANCE_OFFSET,
        _ => return None,
    };
    let bytes = message.body.get(offset..offset + size_of::<u32>())?;
    let instance = u32::from_be_bytes(bytes.try_into().ok()?);
    // An 041C without an owning buff carries u32::MAX.
    (instance >= COMPACT_INSTANCES.start && instance != u32::MAX).then_some((offset, instance))
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{
        AttributeChange, BuffApplication, BuffDefinition, BuffExtras, BuffMutation, BuffPrefix,
        DestroyEntityBody,
    };

    fn frame(opcode: Opcode, offset: usize, instance: u32) -> Message {
        let len = match opcode {
            Opcode::ApplyBuffExtended => 34,
            Opcode::ModifyBuffDuration | Opcode::ModifyBuffStack => 12,
            Opcode::CancelBuff | Opcode::TimeoutBuff => 8,
            _ => 16,
        };
        let mut body = vec![0; len];
        body[offset..offset + 4].copy_from_slice(&instance.to_be_bytes());
        Message::known(opcode, body)
    }

    fn instance(message: &Message, offset: usize) -> u32 {
        u32::from_be_bytes(message.body[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn applications_and_references_share_one_compact_id() {
        let table = SharedWireBuffInstances::default();
        let mut batch = vec![
            frame(Opcode::ApplyBuffCompact, 10, 0x7000_0001),
            frame(Opcode::ApplyBuffExtended, 10, 0x50_0001),
            frame(Opcode::ModifyBuffDuration, 4, 0x7000_0001),
            frame(Opcode::ModifyBuffStack, 4, 0x50_0001),
            frame(Opcode::CancelBuff, 4, 0x7000_0001),
            frame(Opcode::TimeoutBuff, 4, 0x50_0001),
            frame(Opcode::DecrementBuffStack, 4, 0x50_0001),
            AttributeChange::buff_modifier(1500, 0x7000_0001, 18, 1, 0.2).message(),
        ];
        let internal = batch.clone();
        table.reserve(&internal);
        table.rewrite(&mut batch).unwrap();
        let ids: Vec<_> = batch
            .iter()
            .zip([10, 10, 4, 4, 4, 4, 4, 4])
            .map(|(message, offset)| instance(message, offset))
            .collect();
        assert_eq!(
            ids,
            [
                48_000, 48_001, 48_000, 48_001, 48_000, 48_001, 48_001, 48_000
            ]
        );
        assert_eq!(
            *table.rewritten(&internal).unwrap(),
            *batch,
            "a rejoin keeps the IDs"
        );
    }

    #[test]
    fn sequential_ids_entering_the_output_band_cannot_alias_a_live_controller() {
        let table = SharedWireBuffInstances::default();
        let controller = 0x7000_0001;
        assert_eq!(apply(&table, 1500, controller, PERMANENT), 48_000);
        assert_eq!(apply(&table, 1500, 48_000, THREE_SECONDS), 48_001);
        let mut changes = [
            frame(Opcode::CancelBuff, 4, 48_000),
            frame(Opcode::ModifyBuffStack, 4, controller),
        ];
        table.reserve(&changes);
        table.rewrite(&mut changes).unwrap();
        assert_eq!(instance(&changes[0], 4), 48_001);
        assert_eq!(instance(&changes[1], 4), 48_000);
        assert_eq!(table.lock().holders[&48_000].expires_tick, None);
    }

    #[test]
    fn other_values_pass_through() {
        let table = SharedWireBuffInstances::default();
        let batch = vec![
            frame(Opcode::ApplyBuffCompact, 10, 47_999),
            frame(Opcode::ApplyBuffExtended, 10, 20_000),
            frame(Opcode::CancelBuff, 4, 30_000),
            frame(Opcode::ModifyBuffStack, 4, 40_000),
            frame(Opcode::ModifyActorAttribute, 4, u32::MAX),
            AttributeChange::flat_move_speed(1500, 0.4).message(),
            frame(Opcode::MoveToCorrection, 4, 0x7000_0001),
            Message::known(Opcode::ApplyBuffCompact, vec![0xff; 12]),
        ];
        table.reserve(&batch);
        assert!(matches!(table.rewritten(&batch), Ok(Cow::Borrowed(_))));
        assert!(table.lock().compact.is_empty());
    }

    const PERMANENT: u16 = BuffApplication::INFINITE_DURATION_BITS;
    const THREE_SECONDS: u16 = 0x4200;

    fn apply(
        table: &SharedWireBuffInstances,
        target: u32,
        internal: u32,
        duration_bits: u16,
    ) -> u32 {
        let mut message = frame(Opcode::ApplyBuffCompact, 10, internal);
        message.body[..4].copy_from_slice(&target.to_be_bytes());
        message.body[8..10].copy_from_slice(&duration_bits.to_be_bytes());
        table.reserve(std::slice::from_ref(&message));
        table.rewrite(std::slice::from_mut(&mut message)).unwrap();
        instance(&message, 10)
    }

    #[test]
    fn infusion_survives_sixty_thousand_short_effects() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x1_0000;
        let infusion = BuffPrefix::timed_self(1500, internal, BuffDefinition::WeaponInfusion, 150.);
        let slot = apply(&table, 1500, internal, infusion.duration_bits);
        assert_eq!(slot, COMPACT_INSTANCES.start);
        for i in 0..60_000 {
            // 400 applications/second for the full 150 seconds.
            table.set_tick(u64::from(i) * TICK_HZ / 400);
            let id = apply(&table, 1501 + i % 100, 0x50_0000 + i, THREE_SECONDS);
            assert!(COMPACT_INSTANCES.contains(&id));
            assert_ne!(id, slot);
        }
        let state = table.lock();
        assert_eq!(state.compact[&internal], slot);
        assert_eq!(state.holders[&slot].expires_tick, Some(160 * TICK_HZ));
    }

    #[test]
    fn delayed_checkpoint_cannot_retire_a_reapplied_live_buff() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x50_0001;
        let slot = apply(&table, 1500, internal, PERMANENT);
        let cancel = frame(Opcode::CancelBuff, 4, internal);
        table.reserve(std::slice::from_ref(&cancel));
        table.set_tick(1);
        assert_eq!(apply(&table, 1500, internal, PERMANENT), slot);
        let mut checkpoint = [
            DestroyEntityBody { actor: 1500 }.encode(),
            cancel,
            frame(Opcode::ApplyBuffCompact, 10, internal + 1),
        ];
        table.reserve_checkpoint(&checkpoint);
        table.rewrite(&mut checkpoint).unwrap();
        assert_eq!(instance(&checkpoint[1], 4), slot);
        assert_eq!(instance(&checkpoint[2], 10), slot + 1);
        table.set_tick(1 + REUSE_GRACE_TICKS);
        table.lock().next_wire_buff_instance = slot;
        assert_eq!(apply(&table, 1501, internal + 2, PERMANENT), slot + 1);
        assert_eq!(table.lock().compact[&internal], slot);
    }

    #[test]
    fn duration_update_rounds_up_and_references_preserve_the_deadline() {
        let table = SharedWireBuffInstances::default();
        let internal = 0x50_0001;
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
            assert_eq!(table.lock().holders[&slot].expires_tick, None);
        }
        table.reserve(&[duration(15.01)]);
        let end = 40 + 301 + REUSE_GRACE_TICKS;
        table.set_tick(end - 1);
        table.reserve(&[
            frame(Opcode::ModifyBuffStack, 4, internal),
            frame(Opcode::DecrementBuffStack, 4, internal),
            AttributeChange::buff_modifier(1500, internal, 18, 1, 0.2).message(),
        ]);
        table.lock().next_wire_buff_instance = slot;
        assert_ne!(apply(&table, 1501, internal + 1, PERMANENT), slot);
        table.set_tick(end);
        table.lock().next_wire_buff_instance = slot;
        assert_eq!(apply(&table, 1502, internal + 2, PERMANENT), slot);
        let state = table.lock();
        assert!(!state.compact.contains_key(&internal));
        assert!(!state.by_target.contains_key(&1500));
    }

    #[test]
    fn untimed_increments_release_their_handles_but_keep_the_controller() {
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
            let controller = 0x50_0001;
            let increment = controller + 1;
            table.reserve(&[
                grant(
                    controller,
                    Some(BuffExtras {
                        stacks: 0,
                        words: [0; 4],
                    }),
                ),
                grant(increment, None),
            ]);
            let first = COMPACT_INSTANCES.start;
            table.set_tick(REUSE_GRACE_TICKS - 1);
            table.lock().next_wire_buff_instance = first;
            assert_eq!(apply(&table, 1501, controller + 2, PERMANENT), first + 2);
            table.set_tick(REUSE_GRACE_TICKS);
            table.lock().next_wire_buff_instance = first;
            assert_eq!(apply(&table, 1501, controller + 3, PERMANENT), first + 1);
            let state = table.lock();
            assert_eq!(state.compact[&controller], first);
            assert!(!state.compact.contains_key(&increment));
        }
    }

    #[test]
    fn permanent_effects_are_recycled_only_after_removal_and_grace() {
        let table = SharedWireBuffInstances::default();
        let base = 0x50_0000;
        for i in 0..5 {
            apply(&table, 1500 + i / 2, base + i, PERMANENT);
        }
        table.set_tick(300 * TICK_HZ);
        table.reserve(&[
            DestroyEntityBody { actor: 1500 }.encode(),
            frame(Opcode::CancelBuff, 4, base + 2),
            frame(Opcode::TimeoutBuff, 4, base + 3),
        ]);
        let first = COMPACT_INSTANCES.start;
        table.set_tick(310 * TICK_HZ - 1);
        table.lock().next_wire_buff_instance = first;
        assert_eq!(apply(&table, 1600, base + 5, PERMANENT), first + 5);
        table.set_tick(310 * TICK_HZ);
        table.lock().next_wire_buff_instance = first;
        for i in 0..4 {
            assert_eq!(apply(&table, 1601, base + 6 + i, PERMANENT), first + i);
        }
        table.reserve(&[DestroyEntityBody { actor: 1501 }.encode()]);
        let state = table.lock();
        assert_eq!(state.compact[&(base + 4)], first + 4);
        assert!(state.holders.values().all(|h| h.expires_tick.is_none()));
    }

    #[test]
    fn multi_hour_match_keeps_two_hundred_thousand_allocations_bounded() {
        let table = SharedWireBuffInstances::default();
        let mut last_use = HashMap::new();
        let pinned = apply(&table, 1500, 0x7000_0000, PERMANENT);
        for i in 0..200_000 {
            let tick = u64::from(i);
            table.set_tick(tick);
            let id = apply(&table, 1501 + i % 512, 0x50_0000 + i, THREE_SECONDS);
            assert!(COMPACT_INSTANCES.contains(&id));
            assert_ne!(id, pinned);
            if let Some(last) = last_use.insert(id, tick) {
                assert!(tick >= last + 3 * TICK_HZ + REUSE_GRACE_TICKS);
            }
        }
        let state = table.lock();
        assert_eq!(state.compact.len(), COMPACT_INSTANCES.len());
        assert_eq!(state.holders.len(), state.compact.len());
        assert_eq!(
            state.by_target.values().map(Vec::len).sum::<usize>(),
            state.compact.len()
        );
        for (target, slots) in &state.by_target {
            for slot in slots {
                let holder = &state.holders[slot];
                assert_eq!(holder.target, *target);
                assert_eq!(state.compact[&holder.internal], *slot);
            }
        }
    }

    #[test]
    fn reapplying_after_destroy_restores_the_target_index() {
        let table = SharedWireBuffInstances::default();
        let id = 0x50_0001;
        let slot = apply(&table, 1500, id, PERMANENT);
        let destroy = DestroyEntityBody { actor: 1500 }.encode();
        table.reserve(std::slice::from_ref(&destroy));
        table.set_tick(1);
        assert_eq!(apply(&table, 1500, id, PERMANENT), slot);
        assert_eq!(table.lock().holders[&slot].expires_tick, None);
        table.reserve(&[destroy]);
        assert_eq!(
            table.lock().holders[&slot].expires_tick,
            Some(1 + REUSE_GRACE_TICKS)
        );
    }

    #[test]
    fn a_range_of_live_buffs_keeps_unique_ids() {
        let table = SharedWireBuffInstances::default();
        for count in 0..COMPACT_INSTANCES.len() as u32 {
            assert_eq!(
                apply(&table, count, 0x7000_0000 + count, PERMANENT),
                COMPACT_INSTANCES.start + count
            );
        }
        let overflow = [frame(Opcode::ApplyBuffCompact, 10, 0x7100_0000)];
        table.reserve(&overflow);
        assert_eq!(table.rewritten(&overflow), Err(ErrorKind::InvalidData));
        assert_eq!(
            apply(&table, 0, 0x7000_0000, PERMANENT),
            COMPACT_INSTANCES.start
        );
    }
}
