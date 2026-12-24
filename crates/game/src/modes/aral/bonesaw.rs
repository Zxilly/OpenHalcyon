//! Casual ARAL ff8a37e1, effect 265. Each hit gets a new application,
//! but all attribute changes reference the first witnessed instance.
use super::item_debuffs::death_reveal;
use crate::Message;
use crate::replication::{Batch, messages::wire_id, slots::tower_aggro::View};
use halcyon_protocol::{AttributeChange, BuffApplication, BuffDefinition, BuffPrefix};
use halcyon_sim::{ItemEvent, NativeItemStat, TICK_HZ};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct State {
    active: BTreeMap<u32, Witness>,
    deferred: BTreeMap<u32, Batch>,
}

struct Witness {
    anchor: u32,
    instances: Vec<u32>,
}

impl State {
    /// A delayed reversal still names the original armor modifier, even
    /// when the first stack expired minutes ago.
    pub(crate) fn anchors(&self) -> impl Iterator<Item = (u32, u32)> {
        self.active
            .iter()
            .map(|(&target, witness)| (u32::from(wire_id(target)), witness.anchor))
            .chain(
                self.deferred
                    .values()
                    .flatten()
                    .filter_map(AttributeChange::read)
                    .map(|change| (change.actor, change.source)),
            )
    }

    pub(crate) fn forget(&mut self, target: u32) {
        self.active.remove(&target);
        self.deferred.remove(&target);
    }
}

fn armor(target: u32, anchor: u32, value: f32) -> Message {
    AttributeChange {
        actor: u32::from(wire_id(target)),
        source: anchor,
        value,
        index: NativeItemStat::Armor.wire_index(),
        layer: 2,
        set_mode: 0,
    }
    .message()
}

pub(crate) fn resume(view: &mut View, visible: impl Fn(u32) -> bool, out: &mut Batch) {
    if view.bonesaw.deferred.is_empty() {
        return;
    }
    for (target, pending) in std::mem::take(&mut view.bonesaw.deferred) {
        if view.knows(target) {
            if visible(target) {
                out.extend(pending);
            } else {
                view.bonesaw.deferred.insert(target, pending);
            }
        }
    }
}

pub(crate) fn append(
    view: &mut View,
    visible: impl Fn(u32) -> bool,
    item: &ItemEvent,
    out: &mut Batch,
) {
    match *item {
        ItemEvent::BonesawApplied {
            source,
            target,
            instance,
            replaced,
            duration_ticks,
            per_stack,
        } => {
            // An unseen replacement at the cap only shifts the expiration
            // of a known layer. Never send an unknown caster or its effect.
            let replaced_layer = replaced.and_then(|old| {
                view.bonesaw
                    .active
                    .get(&target)?
                    .instances
                    .iter()
                    .position(|id| *id == old)
            });
            if let Some(index) = replaced_layer
                && let Some(active) = view.bonesaw.active.get_mut(&target)
            {
                active.instances[index] = instance;
            }
            if ![source, target]
                .into_iter()
                .all(|actor| view.knows(actor) && visible(actor) && wire_id(actor) != u16::MAX)
            {
                return;
            }
            let Some(effect) = instance.checked_add(u32::from(wire_id(0))) else {
                return;
            };
            let mut prefix = BuffPrefix::timed_self(
                u32::from(wire_id(target)),
                effect,
                BuffDefinition::ItemBonesawArmorShred,
                duration_ticks as f32 / TICK_HZ as f32,
            );
            prefix.source = u32::from(wire_id(source));
            out.push(
                BuffApplication {
                    prefix,
                    extras: None,
                    suffix: &[0; 6],
                }
                .to_message()
                .expect("Bonesaw application"),
            );
            if replaced_layer.is_none() {
                let active = view
                    .bonesaw
                    .active
                    .entry(target)
                    .or_insert_with(|| Witness {
                        anchor: effect,
                        instances: Vec::new(),
                    });
                active.instances.push(instance);
                out.push(armor(target, active.anchor, -per_stack));
            }
        }
        ItemEvent::BonesawExpired {
            target,
            ref instances,
            per_stack,
        } => {
            let Some(active) = view.bonesaw.active.get_mut(&target) else {
                return;
            };
            let before = active.instances.len();
            active.instances.retain(|id| !instances.contains(id));
            let removed = before - active.instances.len();
            if removed == 0 {
                return;
            }
            let change = armor(target, active.anchor, removed as f32 * per_stack);
            if active.instances.is_empty() {
                view.bonesaw.active.remove(&target);
            }
            if !view.knows(target) {
                view.bonesaw.forget(target);
            } else if let Some(at) = death_reveal(out, target) {
                // A witnessed death remains public even as vision is lost.
                out.insert(at, change);
            } else if visible(target) {
                out.push(change);
            } else {
                view.bonesaw
                    .deferred
                    .entry(target)
                    .or_default()
                    .push(change);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::item_debuffs::observer_batch;
    use super::*;
    use crate::Opcode;
    use halcyon_protocol::HeroSpawnBody;

    fn view() -> View {
        let mut view = View::default();
        view.declarations(&[
            HeroSpawnBody::new(268, 0, 1501, 1, 17).encode(),
            HeroSpawnBody::new(413, 0, 1504, 2, 20).encode(),
        ]);
        view
    }

    fn apply(instance: u32, replaced: Option<u32>) -> ItemEvent {
        ItemEvent::BonesawApplied {
            source: 2,
            target: 5,
            instance: instance - 1499,
            replaced: replaced.map(|id| id - 1499),
            duration_ticks: 3 * TICK_HZ,
            per_stack: 0.1,
        }
    }

    fn expire(effects: &[u32]) -> ItemEvent {
        ItemEvent::BonesawExpired {
            target: 5,
            instances: effects.iter().map(|id| id - 1499).collect(),
            per_stack: 0.1,
        }
    }

    #[test]
    fn armor_anchor_survives_sweeps_while_active_and_then_deferred() {
        use crate::replication::wire_buffs::SharedWireBuffInstances;
        let table = SharedWireBuffInstances::default();
        let mut view = view();
        let mut out = Vec::new();
        let anchor = 0x50_0001;
        append(&mut view, |_| true, &apply(anchor, None), &mut out);
        let wire = table.reserve(&out).rewritten(&out).unwrap();
        let source = AttributeChange::read(&wire[1]).unwrap().source;
        assert_ne!(source, anchor);
        out.clear();
        for minute in 1..=3 {
            table.advance(minute * 60 * TICK_HZ, view.bonesaw.anchors());
        }
        append(&mut view, |_| false, &expire(&[anchor]), &mut out);
        assert!(out.is_empty());
        for minute in 4..=6 {
            table.advance(minute * 60 * TICK_HZ, view.bonesaw.anchors());
        }
        resume(&mut view, |_| true, &mut out);
        table.reserve(&out).rewrite(&mut out).unwrap();
        let reversal = AttributeChange::read(&out[0]).unwrap();
        assert_eq!((reversal.source, reversal.value), (source, 0.1));
        assert_eq!(view.bonesaw.anchors().count(), 0);
    }

    #[test]
    fn ff8a37e1_bonesaw_varya_uses_the_first_instance_through_all_three_restorations() {
        let mut view = view();
        let mut out = Vec::new();
        for id in [0x3aa5, 0x3adf, 0x3b01] {
            append(&mut view, |_| true, &apply(id, None), &mut out);
        }
        // i=88167/88168, 88527/88528, 88817/88818. Every new 043E
        // references Alpha, but the attribute key remains 0x3aa5.
        assert_eq!(out.len(), 6);
        assert_eq!(
            out[0].body,
            [
                0, 0, 5, 0xe0, 0, 0, 5, 0xdd, 0x42, 0, 0, 0, 0x3a, 0xa5, 1, 9, 0, 0, 0, 0, 0, 0
            ]
        );
        let mut expected = [
            0, 0, 5, 0xe0, 0, 0, 0x3a, 0xa5, 0xbd, 0xcc, 0xcc, 0xcd, 7, 2, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        for pair in out.as_chunks::<2>().0 {
            assert!(pair[0].is(Opcode::ApplyBuffCompact));
            assert!(pair[1].is(Opcode::ModifyActorAttribute));
            assert_eq!(pair[1].body, expected);
        }
        expected[8] = 0x3d;
        // i=89850, 90012, 90153. No 0445 on natural decay.
        for id in [0x3aa5, 0x3adf, 0x3b01] {
            out.clear();
            append(&mut view, |_| true, &expire(&[id]), &mut out);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].body, expected);
        }
        assert!(view.bonesaw.active.is_empty());
    }

    #[test]
    fn bonesaw_observers_preserve_damage_order_cap_and_combined_death_reversal() {
        let mut observer = view();
        let mut player = view();
        let damage = Message::health_impact(1504, 1501, -152., 5, 0, 0);
        let death = Message::actor_death(1504, 1501);
        let common = vec![damage.clone(), death.clone()];
        let hits = (0..6)
            .map(|n| apply(2000 + n, (n == 5).then_some(2000)))
            .collect::<Vec<_>>();
        let cleanup = expire(&[2001, 2002, 2003, 2004, 2005]);
        let mut updates = hits.iter().map(|hit| (1, hit)).collect::<Vec<_>>();
        updates.push((2, &cleanup));
        let observed = observer_batch(&mut observer, &common, &updates);
        let mut delivered = vec![damage];
        for hit in &hits {
            append(&mut player, |_| true, hit, &mut delivered);
        }
        assert_eq!(delivered.len(), 12);
        assert!(delivered.last().unwrap().is(Opcode::ApplyBuffCompact));
        delivered.push(death);
        append(&mut player, |_| true, &cleanup, &mut delivered);
        assert_eq!(observed, delivered);
        let restored = AttributeChange::read(observed.last().unwrap()).unwrap();
        assert_eq!((restored.source, restored.value), (2000, 0.5));
    }

    #[test]
    fn restoration_precedes_the_victims_reveal_even_when_a_second_hero_dies() {
        let mut observer = view();
        let mut player = view();
        // ARAL 04 #99381. The recipient loses sight of actor 1504.
        // Add a second death with 1504 as the *source* in the same batch.
        let mut common = Vec::new();
        for (victim, source, id, instance) in [(1504, 1501, 5, 0x3789), (1501, 1504, 2, 0x378a)] {
            common.push(Message::actor_death(victim, source));
            common.push(
                crate::replication::attack_reveal_buff_message(
                    id,
                    instance,
                    BuffDefinition::Revealed,
                )
                .unwrap(),
            );
            common.push(Message::actor_respawn_timer(victim, 50.));
        }
        let effects = [0x375f, 0x376a, 0x3777, 0x3785];
        let mut seat_out = Vec::new();
        for id in effects {
            append(&mut player, |_| true, &apply(id, None), &mut seat_out);
            append(&mut observer, |_| true, &apply(id, None), &mut Vec::new());
        }
        let cleanup = expire(&effects);
        let observed = observer_batch(&mut observer, &common, &[(common.len(), &cleanup)]);
        seat_out.clone_from(&common);
        append(&mut player, |_| false, &cleanup, &mut seat_out);
        assert_eq!(seat_out, observed);
        assert_eq!(seat_out[0], common[0]);
        assert_eq!(seat_out[2..], common[1..]);
        assert!(seat_out[1].is(Opcode::ModifyActorAttribute));
        assert_eq!(
            seat_out[1].body,
            [
                0, 0, 5, 0xe0, 0, 0, 0x37, 0x5f, 0x3e, 0xcc, 0xcc, 0xcd, 7, 2, 0, 0, 0, 0, 0, 0, 0,
                0
            ]
        );
        let mut later = Vec::new();
        resume(&mut player, |_| true, &mut later);
        assert!(later.is_empty());
    }

    #[test]
    fn bonesaw_never_sends_unknown_sources_or_restores_unseen_stacks() {
        let mut seat = view();
        let mut out = vec![];
        append(&mut seat, |actor| actor != 2, &apply(2000, None), &mut out);
        append(&mut seat, |actor| actor != 5, &apply(2001, None), &mut out);
        append(&mut seat, |_| true, &expire(&[2000, 2001]), &mut out);
        assert!(out.is_empty());
        append(&mut seat, |_| true, &apply(2002, None), &mut out);
        assert_eq!(out.len(), 2);
        out.clear();
        append(&mut seat, |actor| actor != 5, &expire(&[2002]), &mut out);
        resume(&mut seat, |_| false, &mut out);
        assert!(out.is_empty());
        resume(&mut seat, |_| true, &mut out);
        resume(&mut seat, |_| true, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(AttributeChange::read(&out[0]).unwrap().source, 2002);
        out.clear();
        assert!(seat.release_effect(2));
        append(&mut seat, |_| true, &apply(2003, None), &mut out);
        assert!(out.is_empty());
    }
}
