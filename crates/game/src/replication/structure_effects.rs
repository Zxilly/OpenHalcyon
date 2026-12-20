//! Initial structure effects observed on pristine native maps.

use crate::{Batch, Message, Opcode};
use halcyon_protocol::{
    BuffApplication, BuffDefinition, BuffExtras, BuffPrefix, Fields, SoloStructure,
};
use halcyon_sim::LifecycleEvent;

const MAP_SOURCE: u32 = u32::MAX;
const SIDE_REDUCTION_TICKS: u64 = 300 * halcyon_sim::TICK_HZ;
const MAP_STRUCTURE_EFFECT: u16 = BuffDefinition::TurretInvulnerable.as_raw();
const DURATION: u16 = BuffApplication::INFINITE_DURATION_BITS;
const EXTRAS: BuffExtras = BuffExtras {
    stacks: 1,
    words: [0; 4],
};

#[derive(Clone, Copy)]
pub(crate) struct Opening {
    actor: u32,
    first_instance: u32,
    definitions: &'static [u16],
    map_instance: Option<u32>,
}

impl Opening {
    pub(crate) fn aral(slot: u8) -> Option<Self> {
        let (side, local) = (slot / 8, slot % 8);
        if side > 1 || !(3..=7).contains(&local) {
            return None;
        }
        let actor = 2000 + u32::from(slot);
        Some(Self {
            actor,
            first_instance: actor + 19 + 5 * u32::from(local - 3) + 27 * u32::from(side),
            definitions: &[194, 198, 204],
            map_instance: None,
        })
    }

    pub(crate) fn fold_blitz(slot: u8, protected: bool) -> Option<Self> {
        let mut opening = Self::aral(slot)?;
        if protected {
            opening.map_instance = Some(opening.first_instance + opening.definitions.len() as u32);
        }
        Some(opening)
    }

    pub(crate) fn solo(slot: u8) -> Option<Self> {
        let actor = SoloStructure::at_slot(slot)?.actor();
        let (first_instance, definitions): (_, &'static [u16]) = match slot {
            0..=5 => (2014 + 4 * u32::from(slot), &[207, 208, 209]),
            6..=7 => (2038 + 2 * u32::from(slot - 6), &[178, 179]),
            8..=13 => (2042 + 14 * u32::from(slot - 8), &[194, 199, 204]),
            24..=35 => (actor + 1, &[194, 199, 204]),
            _ => return None,
        };
        Some(Self {
            actor,
            first_instance,
            definitions,
            map_instance: match slot {
                0..=5 => Some(2169 - u32::from(slot)),
                24..=35 => Some(2152 + 2 * u32::from((35 - slot) / 2) + u32::from(slot % 2)),
                _ => None,
            },
        })
    }

    pub(crate) fn unlock(self) -> Option<Message> {
        halcyon_protocol::BuffMutation {
            target: self.actor,
            instance: self.map_instance?,
            change: halcyon_protocol::BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .ok()
    }

    pub(crate) fn actor(self) -> u32 {
        self.actor
    }

    pub(crate) fn first_instance(self) -> u32 {
        self.first_instance
    }

    fn prefixes(self) -> impl Iterator<Item = BuffPrefix> {
        self.definitions
            .iter()
            .enumerate()
            .map(move |(ordinal, &definition)| BuffPrefix {
                target: self.actor,
                source: self.actor,
                duration_bits: DURATION,
                instance: self.first_instance + ordinal as u32,
                definition,
            })
            .chain(self.map_instance.map(|instance| BuffPrefix {
                target: self.actor,
                source: MAP_SOURCE,
                duration_bits: DURATION,
                instance,
                definition: MAP_STRUCTURE_EFFECT,
            }))
    }

    pub(crate) fn messages(self) -> impl Iterator<Item = Message> {
        self.prefixes().map(|prefix| {
            BuffApplication {
                prefix,
                extras: Some(EXTRAS),
                suffix: &[],
            }
            .to_message()
            .expect("verified opening effect")
        })
    }
}

/// The Solo recording groups effects after declarations, in descending order
/// of each structure's first effect instance. Only declared actors are passed in.
pub(crate) fn append_solo(batch: &mut Batch, visible: &mut [Opening]) {
    visible.sort_unstable_by_key(|group| std::cmp::Reverse(group.first_instance));
    batch.extend(visible.iter().flat_map(|group| group.messages()));
}

/// Observed in c65272bb chunk 0. Each lane has separate outer, middle and base
/// instances. The middle lane's effect is permanent and the side lanes last five minutes.
fn damage_reduction_prefix(slot: u8, actor: u32, tick: u64) -> Option<BuffPrefix> {
    let (lane, tier) = match slot {
        8..=13 => (slot - 8, 0),
        24..=35 => ((slot - 24) / 2, 2 + (slot - 24) % 2),
        _ => return None,
    };
    let seconds = if matches!(lane, 1 | 4) {
        -1.
    } else {
        let remaining = SIDE_REDUCTION_TICKS.checked_sub(tick)?;
        if remaining == 0 {
            return None;
        }
        remaining as f32 / halcyon_sim::TICK_HZ as f32
    };
    let instance = 6562 - 4 * u32::from(lane) + u32::from(tier);
    let mut prefix = BuffPrefix::timed_self(
        actor,
        instance,
        BuffDefinition::TurretDamageReduction5v5,
        seconds,
    );
    prefix.source = MAP_SOURCE;
    Some(prefix)
}

fn damage_reduction(slot: u8, actor: u32, tick: u64) -> Option<Message> {
    BuffApplication {
        prefix: damage_reduction_prefix(slot, actor, tick)?,
        extras: None,
        suffix: &[],
    }
    .to_message()
    .ok()
}

pub(crate) fn append_turret_effects(batch: &mut Batch, world: &halcyon_sim::World) {
    let mut declared = Vec::new();
    for message in batch.iter() {
        let (slot, actor, template) = match message.known_opcode() {
            Some(Opcode::EntitySpawn) => {
                let Ok(b) = halcyon_protocol::EntitySpawnBody::read_body(&message.body) else {
                    continue;
                };
                (b.slot, b.actor, b.template)
            }
            Some(Opcode::HeroSpawn) => {
                let Ok(b) = halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
                else {
                    continue;
                };
                (b.slot, b.actor, b.template)
            }
            _ => continue,
        };
        if SoloStructure::at_slot(slot)
            .is_some_and(|s| s.actor() == actor && u32::from(s.template()) == template)
            && let Some(opening) = damage_reduction_prefix(slot, actor, 0)
        {
            declared.push((opening.instance, slot, actor));
        }
    }
    // #3458..3481. The descending lanes each declare their outer
    // reduction and growth, then their two interior reductions.
    declared.sort_unstable();
    for (_, slot, actor) in declared {
        batch.extend(damage_reduction(slot, actor, world.tick));
        super::rise_map::append_power(world, actor, batch);
    }
}

fn crystal_start_prefixes() -> impl Iterator<Item = BuffPrefix> {
    halcyon_sim::SOLO_CRYSTAL_START_INSTANCES
        .enumerate()
        .map(|(i, instance)| BuffPrefix {
            target: if i < 6 { 2007 } else { 2006 },
            source: MAP_SOURCE,
            duration_bits: DURATION,
            instance,
            definition: if i % 2 == 0 {
                MAP_STRUCTURE_EFFECT
            } else {
                180
            },
        })
}

/// Called only after the initial start marker and declarations for this stream.
pub(crate) fn append_crystal_start(batch: &mut Batch, declared: &[Opening]) {
    for prefix in crystal_start_prefixes().filter(|p| declared.iter().any(|g| g.actor == p.target))
    {
        batch.push(
            BuffApplication {
                prefix,
                extras: None,
                suffix: &[],
            }
            .to_message()
            .expect("verified Solo crystal startup effect"),
        );
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct SoloSnapshot {
    started: bool,
    // Fixed slots survive fog and are reused when a VainNode rebuilds.
    lost_slots: u64,
}

impl SoloSnapshot {
    pub fn start(&mut self) {
        self.started = true;
    }

    pub fn observe(&mut self, events: &[halcyon_sim::Event]) {
        if self.started {
            for event in events {
                if let halcyon_sim::Event::Lifecycle(LifecycleEvent::Death { id, .. }) = event
                    && let Some(structure) = id.checked_add(1499).and_then(SoloStructure::at_actor)
                {
                    self.lost_slots |= 1_u64 << structure.slot();
                }
            }
        }
    }

    pub fn append(self, batch: &mut Batch) {
        if !self.started {
            return;
        }
        let mut groups = Vec::new();
        for message in batch.iter() {
            let (slot, actor, template) = match message.known_opcode() {
                Some(Opcode::EntitySpawn) => {
                    let Ok(spawn) = halcyon_protocol::EntitySpawnBody::read_body(&message.body)
                    else {
                        continue;
                    };
                    (spawn.slot, spawn.actor, spawn.template)
                }
                Some(Opcode::HeroSpawn) => {
                    let Ok(spawn) =
                        halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
                    else {
                        continue;
                    };
                    (spawn.slot, spawn.actor, spawn.template)
                }
                _ => continue,
            };
            let Some(profile) = SoloStructure::at_slot(slot) else {
                continue;
            };
            if self.lost_slots & (1_u64 << profile.slot()) == 0
                && actor == profile.actor()
                && template == u32::from(profile.template())
            {
                groups.push(Opening::solo(profile.slot()).expect("known Solo structure"));
            }
        }
        groups.sort_unstable_by_key(|g| g.first_instance);
        for mut group in groups {
            if self.lost_slots != 0 {
                // No archive shows which map-owned instances survive a structure loss.
                group.map_instance = None;
            }
            batch.extend(group.messages());
            if self.lost_slots == 0 && matches!(group.actor, 2006 | 2007) {
                for prefix in crystal_start_prefixes()
                    .filter(|p| p.target == group.actor)
                    .take(2)
                {
                    batch.push(
                        BuffApplication {
                            prefix,
                            extras: Some(BuffExtras {
                                stacks: 3,
                                ..EXTRAS
                            }),
                            suffix: &[],
                        }
                        .to_message()
                        .expect("verified crystal snapshot"),
                    );
                }
            }
        }
    }
}

fn recordable_reduction(prefix: BuffPrefix) -> bool {
    let Some(expected) = SoloStructure::at_actor(prefix.target)
        .and_then(|structure| damage_reduction_prefix(structure.slot(), prefix.target, 0))
    else {
        return false;
    };
    let seconds = prefix.duration();
    prefix.definition == expected.definition
        && prefix.source == expected.source
        && prefix.instance == expected.instance
        && if expected.duration() < 0.0 {
            seconds == expected.duration()
        } else {
            seconds > 0.0 && seconds <= expected.duration()
        }
}

/// Opening deliveries can share the first simulation tick. The absolute
/// deadline prevents the recorded 300 s and 480 s controllers from surviving
/// one tick past the rejoin and simulation clocks.
pub(crate) fn controller_deadline(prefix: BuffPrefix) -> Option<u64> {
    match BuffDefinition::from_raw(prefix.definition)? {
        BuffDefinition::TurretDamageReduction5v5
            if prefix.duration() > 0. && recordable_reduction(prefix) =>
        {
            Some(SIDE_REDUCTION_TICKS)
        }
        BuffDefinition::TurretGainPowerOverTime5v5 if super::rise_map::power_controller(prefix) => {
            Some(halcyon_sim::map_5v5::OuterTurretPower::DURATION)
        }
        _ => None,
    }
}

pub(crate) fn recordable(message: &Message) -> bool {
    if message.is(Opcode::ApplyBuffCompact) {
        return matches!(message.fields(), Ok(Fields::BuffApplication(effect))
            if effect.extras.is_none() && matches!(effect.suffix, [] | [0,0,0,0,0,0])
            && (crystal_start_prefixes().any(|prefix| prefix == effect.prefix)
                || recordable_reduction(effect.prefix)));
    }
    if !message.is(Opcode::ApplyBuffExtended) {
        return false;
    }
    let Ok(Fields::BuffApplication(effect)) = message.fields() else {
        return false;
    };
    let p = effect.prefix;
    if effect.extras
        == Some(BuffExtras {
            stacks: 3,
            ..EXTRAS
        })
    {
        return matches!(effect.suffix, [] | [0, 0, 0, 0])
            && crystal_start_prefixes()
                .filter(|row| row.target == p.target)
                .take(2)
                .any(|row| row == p);
    }
    if p.duration_bits != DURATION
        || effect.extras != Some(EXTRAS)
        || !matches!(effect.suffix, [] | [0, 0, 0, 0])
    {
        return false;
    }
    let aral = p
        .target
        .checked_sub(2000)
        .and_then(|s| u8::try_from(s).ok())
        .and_then(|slot| Opening::fold_blitz(slot, true));
    aral.into_iter()
        .chain(SoloStructure::at_actor(p.target).and_then(|s| Opening::solo(s.slot())))
        .any(|group| group.actor == p.target && group.prefixes().any(|row| row == p))
}

#[cfg(test)]
mod tests {
    use halcyon_sim::LifecycleEvent;

    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn intact_solo_restore_matches_the_thirteen_late_sections_and_stops_after_loss() {
        let declarations: Vec<_> = (0..36)
            .rev()
            .filter_map(SoloStructure::at_slot)
            .map(|s| s.message(s.actor()))
            .collect();
        let mut current = SoloSnapshot::default();
        let mut b = declarations.clone();
        current.append(&mut b);
        assert_eq!(b, declarations);
        current.start();
        current.observe(&[halcyon_sim::Event::Lifecycle(LifecycleEvent::Death {
            id: 1,
            killer: 2,
        })]);
        current.append(&mut b);
        let effects = &b[declarations.len()..];
        assert_eq!(effects.len(), 98);
        let mut digest = Sha256::new();
        for m in effects {
            assert!(recordable(m));
            digest.update(&m.body);
        }
        assert_eq!(
            format!("{:x}", digest.finalize()),
            "4760604432928414b12617ade328441d2631620326f06d4adfb5359cac0603e3"
        );
        for actor in [2005_u32, 2008] {
            let mut after_loss = current;
            after_loss.observe(&[halcyon_sim::Event::Lifecycle(LifecycleEvent::Death {
                id: actor - 1499,
                killer: 1,
            })]);
            after_loss.observe(&[]);
            // Even a later declaration for a rebuilt node cannot revive its old instances.
            let mut b = declarations.clone();
            after_loss.append(&mut b);
            let effects = &b[declarations.len()..];
            assert_eq!(effects.len(), 73);
            for effect in effects {
                let Fields::BuffApplication(effect) = effect.fields().unwrap() else {
                    panic!()
                };
                assert_eq!(effect.prefix.target, effect.prefix.source);
                assert_ne!(effect.prefix.target, actor);
            }
        }
    }

    #[test]
    fn crystal_start_only_addresses_newly_declared_crystals_in_capture_order() {
        for slots in [vec![], vec![6], vec![7], vec![6, 7]] {
            let mut batch = Vec::new();
            let declared: Vec<_> = slots
                .iter()
                .map(|&slot| Opening::solo(slot).unwrap())
                .collect();
            append_crystal_start(&mut batch, &declared);
            let expected: Vec<_> = [(7, 2007_u32, 2170_u32), (6, 2006, 2176)]
                .into_iter()
                .filter(|(slot, _, _)| slots.contains(slot))
                .flat_map(|(_, actor, first)| {
                    (0..6).map(move |i| (actor, first + i, [205, 180][i as usize % 2]))
                })
                .collect();
            assert_eq!(batch.len(), expected.len());
            for (mut m, (actor, instance, definition)) in batch.into_iter().zip(expected) {
                assert!(m.is(Opcode::ApplyBuffCompact));
                assert_eq!(
                    m.body,
                    [
                        actor.to_be_bytes().as_slice(),
                        &[255; 4],
                        &[0xbc, 0],
                        &instance.to_be_bytes(),
                        &u16::to_be_bytes(definition)
                    ]
                    .concat()
                );
                assert!(recordable(&m));
                m.body[3] ^= 1;
                assert!(!recordable(&m));
            }
        }
    }

    #[test]
    fn solo_opening_reproduces_all_initial_structure_prefixes() {
        let mut groups: Vec<_> = (0..36).filter_map(Opening::solo).collect();
        let mut messages = Vec::new();
        append_solo(&mut messages, &mut groups);
        assert_eq!(groups.len(), 26);
        assert_eq!(messages.len(), 94);
        let mut digest = Sha256::new();
        for mut m in messages {
            assert!(recordable(&m));
            digest.update(&m.body);
            m.body[9] ^= 1;
            assert!(!recordable(&m));
        }
        assert_eq!(
            format!("{:x}", digest.finalize()),
            "bf7618cbe20157483de2b0ad6978cd534ffff64514c710aa604981dbbbf3e350"
        );
    }
}
#[cfg(test)]
mod reduction_tests {
    use super::*;

    #[test]
    fn records_turret_reductions_and_fold_protection_with_their_authored_parameters() {
        let frame = damage_reduction(13, 2013, 10 * halcyon_sim::TICK_HZ).unwrap();
        assert!(recordable(&frame));
        let Fields::BuffApplication(mut buff) = frame.fields().unwrap() else {
            panic!("expected application");
        };
        buff.prefix.set_duration(301.0);
        assert!(!recordable(&buff.to_message().unwrap()));
        buff.prefix.set_duration(290.0);
        buff.prefix.instance += 1;
        assert!(!recordable(&buff.to_message().unwrap()));

        let frame = Opening::fold_blitz(3, true)
            .unwrap()
            .messages()
            .last()
            .unwrap();
        assert!(recordable(&frame));
        let Fields::BuffApplication(mut buff) = frame.fields().unwrap() else {
            panic!("expected application");
        };
        buff.prefix.source = buff.prefix.target;
        assert!(!recordable(&buff.to_message().unwrap()));
    }

    #[test]
    fn c65272bb_outer_lane_reduction_matches_record_and_expires() {
        let frame = damage_reduction(13, 2013, 0).unwrap();
        let Fields::BuffApplication(buff) = frame.fields().unwrap() else {
            panic!()
        };
        assert_eq!(frame.opcode, Opcode::ApplyBuffCompact.raw());
        assert_eq!(
            (
                buff.prefix.source,
                buff.prefix.instance,
                buff.prefix.definition,
                buff.prefix.duration_bits
            ),
            (u32::MAX, 6542, 200, 0x5cb0)
        );
        assert!(damage_reduction(13, 2013, 300 * halcyon_sim::TICK_HZ).is_none());
        let middle = damage_reduction(12, 2012, 400 * halcyon_sim::TICK_HZ).unwrap();
        assert!(
            matches!(middle.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance==6546 && b.prefix.duration()==-1.)
        );
    }
}
