//! Casual ARAL ff8a37e1. A second hit does not restart earlier stacks.
use crate::{Event, ItemEvent, Room};

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(super) struct Stack {
    instance: u32,
    expires: u64,
}

impl Room<'_> {
    /// ARAL 04 #51421 and #90483 use the remaining armor in the denominator.
    /// The first swing against Rona (#84236) is 331 / (1 + 85 * 0.8 / 100).
    pub(crate) fn weapon_after_armor(
        &self,
        actor: &crate::Entity,
        raw: f32,
        armor: f32,
        pierce: f32,
    ) -> f32 {
        // ARAL 00 #55872: the zero-armor lane unit takes the original
        // 28.3512. Multiplying and dividing by 100 adds one ULP.
        if armor == 0. && self.is_aral_lane() {
            return raw;
        }
        if self.state.independent_bonesaw_stacks
            && pierce > 0.
            && actor.has_item(crate::BasicItem::Bonesaw)
        {
            let remaining = armor * (1. - pierce.clamp(0., 1.));
            crate::items::shop::mitigated(raw, remaining, 0.)
        } else {
            crate::items::shop::mitigated(raw, armor, pierce)
        }
    }

    /// #97411..97769: another attacker benefits from the same target
    /// layers. Solo ARAL and other queues keep their prior skill defense.
    pub(crate) fn ability_armor(&self, target: usize) -> f32 {
        let victim = &self.entities[target];
        if self.state.independent_bonesaw_stacks {
            super::actives::armor_with_shred(victim, self.entities.item_runtime(target), self.tick)
        } else {
            victim.stats.armor
        }
    }

    /// #97545..97770. A stack gained during flight counts at arrival.
    /// A stack applied in the same update (#97640) counts from the next
    /// one. Keep the count before the first application, including at cap.
    pub(crate) fn shot_armor(&self, target: usize) -> f32 {
        let actor = &self.entities[target];
        let rt = self.entities.item_runtime(target);
        if let Some(rt) = rt
            && let Some((at, count)) = rt.bonesaw_opening
            && at == self.tick
        {
            return actor.stats.armor * (1. - f32::from(count) * rt.armor_shred_per_stack).max(0.);
        }
        super::actives::armor_with_shred(actor, rt, self.tick)
    }

    /// Only Casual ARAL has this observed staggered decay. The solo queue
    /// shares its map but retains the previous single expiration timer.
    pub fn enable_independent_bonesaw_stacks(&mut self) {
        self.state.independent_bonesaw_stacks = true;
    }
}

pub(super) fn on_hit(
    room: &mut Room<'_>,
    source: usize,
    hit: &super::basic::BasicHit,
    output: &mut crate::ecs::progression::ImpactSpan<'_>,
) {
    let target_idx = hit.target_idx;
    let src_id = room.entities[source].id;
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    // ARAL 04 #90485..86 grants 265 and its armor change on a living turret.
    if room.entities.hp(target_idx) <= 0.
        || !(matches!(
            hit.victim_kind,
            crate::Kind::Hero | crate::Kind::Neutral | crate::Kind::Minion
        ) || room.state.independent_bonesaw_stacks && hit.victim_kind == crate::Kind::Tower)
    {
        return;
    }
    if room.state.independent_bonesaw_stacks {
        apply(room, src_id, target_idx, output);
        return;
    }
    let target_id = room.entities[target_idx].id;
    let target_armor = room.entities[target_idx].stats.armor.max(0.);
    let t_rt = room.entities.item_runtime_or_insert(target_idx);
    if tick >= t_rt.armor_shred_until {
        t_rt.armor_shred_stacks = 1;
    } else {
        t_rt.armor_shred_stacks = (t_rt.armor_shred_stacks + 1).min(rules.bonesaw_max_stacks);
    }
    t_rt.armor_shred_per_stack = rules.bonesaw_shred;
    t_rt.armor_shred_until = tick + rules.bonesaw_duration;
    let shred_pct =
        (f32::from(t_rt.armor_shred_stacks) * t_rt.armor_shred_per_stack).clamp(0.0, 0.9);
    let target_applied = -(target_armor * shred_pct);
    let delta = target_applied - t_rt.armor_shred_applied;
    t_rt.armor_shred_applied = target_applied;
    if delta.abs() > 1e-4 {
        output.tail().push(
            crate::CombatEvent::DynamicStatDelta {
                actor: target_id,
                source: src_id,
                stat: crate::NativeItemStat::Armor,
                delta,
            }
            .into(),
        );
    }
}

fn apply(
    room: &mut Room<'_>,
    source: u32,
    index: usize,
    output: &mut crate::ecs::progression::ImpactSpan<'_>,
) {
    let rules = room.state.shop.effect_rules.passive;
    let tick = room.state.tick;
    expire(room, index, tick, output.tail());
    let instance = room.state.next_id;
    let Some(next) = instance.checked_add(1) else {
        return;
    };
    room.state.next_id = next;
    let target = room.entities[index].id;
    let runtime = room.entities.item_runtime_or_insert(index);
    if runtime.bonesaw_opening.is_none_or(|(at, _)| at != tick) {
        runtime.bonesaw_opening = Some((tick, runtime.armor_shred_stacks));
    }
    // Actor 1505 receives 15 applications, five negative changes, and
    // eventually five individual restorations after the final five hits.
    let replaced = (runtime.bonesaw_stacks.len() >= usize::from(rules.bonesaw_max_stacks))
        .then(|| runtime.bonesaw_stacks.remove(0).instance);
    let expires = tick.saturating_add(rules.bonesaw_duration);
    runtime.bonesaw_stacks.push(Stack { instance, expires });
    runtime.armor_shred_until = expires;
    runtime.armor_shred_stacks = runtime.bonesaw_stacks.len() as u8;
    runtime.armor_shred_per_stack = rules.bonesaw_shred;
    // #61545..48 and #84236..40 put the shred before Rona's
    // resource change, including when the attack is Blood for Blood.
    output.after(ItemEvent::BonesawApplied {
        source,
        target,
        instance,
        replaced,
        per_stack: rules.bonesaw_shred,
        duration_ticks: rules.bonesaw_duration,
    });
}

pub(crate) fn expire(room: &mut Room<'_>, index: usize, through: u64, events: &mut Vec<Event>) {
    let target = room.entities[index].id;
    let Some(runtime) = room.entities.item_runtime_mut(index) else {
        return;
    };
    let count = runtime
        .bonesaw_stacks
        .partition_point(|s| s.expires <= through);
    if count == 0 {
        return;
    }
    let instances = runtime
        .bonesaw_stacks
        .drain(..count)
        .map(|s| s.instance)
        .collect();
    runtime.armor_shred_stacks = runtime.bonesaw_stacks.len() as u8;
    runtime.armor_shred_until = runtime.bonesaw_stacks.last().map_or(0, |s| s.expires);
    events.push(
        ItemEvent::BonesawExpired {
            target,
            instances,
            per_stack: runtime.armor_shred_per_stack,
        }
        .into(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::{actives::armor_with_shred, passives};
    use crate::{
        BasicItem, CombatEvent, DamageSchool, Kind, LifecycleEvent, NativeItemStat, Position,
        TICK_HZ, World,
    };

    fn aral(casual: bool) -> World {
        let mut w = World::new(4, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        if casual {
            w.enable_independent_bonesaw_stacks();
        }
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 10_000);
        w.purchase(1, BasicItem::Bonesaw).unwrap();
        w.entities[1].stats.armor = 100.;
        w.tick = 20 * TICK_HZ;
        w
    }

    fn hit(w: &mut World, index: usize) -> Vec<Event> {
        let mut events = Vec::new();
        crate::items::basic::resolve(
            w,
            0,
            index,
            50.,
            &mut crate::ecs::progression::ImpactSpan::new(&mut events),
        );
        events
    }

    fn armor(w: &World) -> f32 {
        armor_with_shred(&w.entities[1], w.entities.item_runtime(1), w.tick)
    }

    #[test]
    fn casual_aral_bonesaw_expires_each_stack_and_refreshes_only_the_oldest_at_cap() {
        let mut w = aral(true);
        let start = w.tick;
        let mut ids = Vec::new();
        for i in 0..6 {
            w.tick = start + 4 * i;
            let events = hit(&mut w, 1);
            let [
                Event::Item(ItemEvent::BonesawApplied {
                    source: 1,
                    target: 2,
                    instance,
                    replaced,
                    per_stack,
                    duration_ticks,
                }),
            ] = events.as_slice()
            else {
                panic!("expected one Bonesaw event, got {events:?}")
            };
            assert_eq!((*per_stack, *duration_ticks), (0.1, 3 * TICK_HZ));
            assert_eq!(*replaced, (i == 5).then(|| ids[0]));
            ids.push(*instance);
        }
        assert_eq!(armor(&w), 50.);
        for (i, &instance) in ids.iter().enumerate() {
            w.tick = start + 3 * TICK_HZ + 4 * i as u64;
            let mut events = vec![];
            passives::advance_passives(&mut w, &mut events);
            let expired = events.iter().find_map(|event| match event {
                Event::Item(ItemEvent::BonesawExpired { instances, .. }) => {
                    Some(instances.as_slice())
                }
                _ => None,
            });
            assert_eq!(expired, (i != 0).then_some([instance].as_slice()));
            assert!((armor(&w) - 50. - 10. * i as f32).abs() < 1e-4);
        }
        assert!(
            w.entities
                .item_runtime(1)
                .unwrap()
                .bonesaw_stacks
                .is_empty()
        );
    }

    #[test]
    fn bonesaw_death_returns_all_remaining_layers_after_the_kill() {
        let mut w = aral(true);
        let id = w.spawn_with_stats(1, Kind::Minion, w.stats[5], Position::default(), false);
        let index = w.index(id).unwrap();
        hit(&mut w, index);
        hit(&mut w, index);
        let mut events = vec![];
        w.hurt(1, 0, index, 100_000., DamageSchool::True, &mut events);
        assert!(
            events.windows(2).any(|pair| matches!(pair, [
            Event::Lifecycle(LifecycleEvent::Death { id: victim, .. }),
            Event::Item(ItemEvent::BonesawExpired {target,instances,..}),
        ] if *victim == id && *target == id && instances.len()==2)),
            "{events:?}"
        );
        assert!(!events.iter().any(|ev| matches!(
            ev,
            Event::Combat(CombatEvent::DynamicStatDelta {
                stat: NativeItemStat::Armor,
                ..
            })
        )));
    }

    #[test]
    fn bonesaw_remaining_armor_and_tower_contact_are_scoped_to_casual_aral() {
        for casual in [false, true] {
            let mut w = aral(casual);
            let target = w
                .entities
                .iter()
                .position(|e| e.team == 1 && e.kind == Kind::Tower)
                .unwrap();
            let tower = hit(&mut w, target);
            assert_eq!(
                tower
                    .iter()
                    .any(|e| matches!(e, Event::Item(ItemEvent::BonesawApplied { .. }))),
                casual
            );
            assert!(casual || tower.is_empty());
            let native = w.weapon_after_armor(&w.entities[0], 331., 85., 0.2);
            let default = crate::items::shop::mitigated(331., 85., 0.2);
            // #84236 and #84301. Pierce without the matching equipment
            // keeps the old equation even in a Casual ARAL room.
            assert!((native - if casual { 197.0238 } else { default }).abs() < 0.001);
            assert_eq!(
                w.weapon_after_armor(&w.entities[2], 331., 85., 0.2),
                default
            );
            w.entities[1].stats.armor = 85.;
            hit(&mut w, 1);
            let armor = w.ability_armor(1);
            assert_eq!(armor, if casual { 76.5 } else { 85. });
            if casual {
                assert!(
                    (w.weapon_after_armor(&w.entities[0], 331., armor, 0.2) - 205.335).abs()
                        < 0.001
                );
            }
        }
    }

    #[test]
    fn solo_aral_bonesaw_keeps_the_existing_flat_modifier_and_shared_expiry() {
        let mut w = aral(false);
        for _ in 0..2 {
            assert!(matches!(hit(&mut w, 1).as_slice(), [
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 2, source: 1, stat: NativeItemStat::Armor, delta,
                })
            ] if *delta == -10.));
            w.tick += TICK_HZ;
        }
        w.tick += TICK_HZ;
        passives::advance_passives(&mut w, &mut vec![]);
        assert_eq!(armor(&w), 80.);
        w.tick += TICK_HZ;
        let mut events = vec![];
        passives::advance_passives(&mut w, &mut events);
        assert!(events.iter().any(|ev| matches!(
            ev, Event::Combat(CombatEvent::DynamicStatDelta {
                actor: 2, source: 2, stat: NativeItemStat::Armor, delta,
            }) if *delta == 20.
        )));
    }
}
