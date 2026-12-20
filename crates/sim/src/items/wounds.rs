//! ARAL Spellfire, Poisoned Shiv and kit wounds share one recovery penalty.
//! Every application has a new instance, even when it refreshes that penalty.
#[cfg(test)]
use crate::CombatEvent;
use crate::{ActiveSimBuff, Event, ItemEvent, Kind, Room, SimBuffKind, TICK_HZ};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    Spellfire,
    PoisonedShiv,
    Ability,
}

impl super::actives::ItemRuntimeState {
    pub(super) fn wound_from(&mut self, source: u32, until: u64) {
        if until >= self.mortal_wounds_until {
            self.mortal_wounds_until = until;
            self.mortal_wounds_source = Some(source);
        }
    }
}

impl Room<'_> {
    pub fn aral_mortal_wounds(&self) -> impl Iterator<Item = ActiveSimBuff> + '_ {
        self.state
            .active_buff_cache
            .values()
            .filter(|b| b.kind == SimBuffKind::MortalWound)
            .copied()
    }

    pub(crate) fn apply_aral_wound(
        &mut self,
        source: u32,
        victim: usize,
        duration: u64,
        cause: Cause,
        events: &mut Vec<Event>,
    ) {
        if let Some(wound) = self.aral_wound(source, victim, duration, cause) {
            events.push(wound.into());
        }
    }

    pub(super) fn aral_wound(
        &mut self,
        source: u32,
        victim: usize,
        duration: u64,
        cause: Cause,
    ) -> Option<ItemEvent> {
        if !self.is_aral_lane() || duration == 0 {
            return None;
        }
        let target = self.entities[victim].id;
        let spellfire = (cause == Cause::Spellfire).then_some(self.state.next_id);
        let next = self
            .state
            .next_id
            .checked_add(if spellfire.is_some() { 2 } else { 1 })?;
        self.state.next_id = next;
        let buff = ActiveSimBuff {
            target,
            source,
            instance: next - 1,
            kind: SimBuffKind::MortalWound,
            remaining_seconds: duration as f32 / TICK_HZ as f32,
            stacks: 1,
        };
        // Six towers and eight crystals have no recovery modifiers.
        let penalized = matches!(
            self.entities[victim].kind,
            Kind::Hero | Kind::Neutral | Kind::Minion
        );
        if penalized {
            let tick = self.state.tick;
            let until = tick.saturating_add(duration);
            let alive = self.entities.hp(victim) > 0.;
            let rt = self.entities.item_runtime_or_insert(victim);
            if until >= rt.mortal_wounds_until {
                if alive {
                    if rt.mortal_wounds_until < tick || rt.mortal_wounds_since.is_none() {
                        rt.mortal_wounds_since = Some(tick);
                    }
                    rt.wound_from(source, until);
                }
                self.state.active_buff_cache.announced(buff, tick);
            }
        }
        Some(ItemEvent::MortalWoundApplied {
            buff,
            spellfire,
            penalized,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::engine::HeroKitContext;
    use crate::{BasicItem, DamageSchool, World};

    fn shop() -> World {
        let mut world = World::new(42, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_aral_lane().unwrap();
        world.shop.enable_all_store_for_test();
        world.entities.set_gold(0, 20_000);
        world.tick = 50 * TICK_HZ;
        world
    }

    #[test]
    fn wounds_from_an_ability_spellfire_and_shiv_share_one_reduction_and_last_deadline() {
        let mut w = shop();
        w.purchase(1, BasicItem::Spellfire).unwrap();
        w.purchase(1, BasicItem::PoisonedShiv).unwrap();
        let mut events = vec![];
        HeroKitContext::new(&mut w, &mut events, 2).apply_mortal_wound(1, 3.);
        w.tick += TICK_HZ;
        w.hurt(1, 0, 1, 50., DamageSchool::Crystal, &mut events);
        let hit = events
            .iter()
            .position(|e| matches!(e, Event::Combat(CombatEvent::Damage { target: 2, .. })))
            .unwrap();
        assert!(
            matches!(events[hit - 1], Event::Item(ItemEvent::MortalWoundApplied {
            buff, spellfire: Some(burn), penalized: true
        }) if buff.source == 1 && buff.target == 2 && buff.instance == burn + 1 && buff.remaining_seconds == 3.)
        );
        w.entities.set_hp(1, 100.);
        HeroKitContext::new(&mut w, &mut events, 3).heal_unit(1, 100.);
        assert_eq!(w.entities.hp(1), 167.);
        w.tick += TICK_HZ / 2;
        for _ in 0..2 {
            w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        }
        assert!(events.windows(2).any(|pair| matches!(pair,
            [Event::Combat(CombatEvent::Damage { source: 1, target: 2, .. }),
            Event::Item(ItemEvent::MortalWoundApplied { buff, spellfire: None, .. })] if buff.remaining_seconds == 2.)));
        w.tick = 54 * TICK_HZ - 1;
        w.reconcile_sim_buffs(&mut events);
        let active = w.aral_mortal_wounds().collect::<Vec<_>>();
        assert_eq!(active.len(), 1);
        assert_eq!(
            (active[0].source, active[0].remaining_seconds),
            (1, 1. / TICK_HZ as f32)
        );
        assert!(!events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffApplied { buff, .. }) if buff.kind == SimBuffKind::MortalWound)));
        w.tick += 1;
        w.reconcile_sim_buffs(&mut events);
        w.reconcile_sim_buffs(&mut events);
        assert_eq!(w.aral_mortal_wounds().count(), 0);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Item(ItemEvent::MortalWoundExpired { target: 2 })))
                .count(),
            1
        );
        w.entities.set_hp(1, 100.);
        HeroKitContext::new(&mut w, &mut events, 3).heal_unit(1, 100.);
        assert_eq!(w.entities.hp(1), 200.);
    }

    #[test]
    fn spellfire_on_the_crystal_burns_six_times_and_refresh_keeps_the_next_pulse() {
        let mut w = shop();
        w.purchase(1, BasicItem::Spellfire).unwrap();
        w.entities[0].item_stats.crystal = 170.;
        w.entities.set_level(0, 9);
        w.entities[1].kind = Kind::Crystal;
        w.entities[1].stats.shield = 0.;
        let mut events = vec![];
        w.hurt(1, 0, 1, 10., DamageSchool::Crystal, &mut events);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Item(ItemEvent::MortalWoundApplied {
                spellfire: Some(_),
                penalized: false,
                ..
            })
        )));
        assert_eq!(w.aral_mortal_wounds().count(), 0);
        let mut hits = Vec::new();
        for offset in 1..=3 * TICK_HZ + 2 {
            w.tick += 1;
            events.clear();
            crate::items::passives::advance_passives(&mut w, &mut events);
            for event in &events {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount,
                    effect: crate::ImpactEffect::SpellfireBurn,
                    ..
                }) = *event
                {
                    // ARAL 07 #51272..51699. 31 + 0.5 * 170 over six ticks.
                    assert!((amount - 19.333334).abs() < 0.001);
                    hits.push(offset);
                }
            }
        }
        assert_eq!(hits, [10, 20, 30, 40, 50, 60]);
        assert!(w.entities.item_runtime(1).unwrap().spellfire_burn.is_none());
        w.hurt(1, 0, 1, 10., DamageSchool::Crystal, &mut events);
        let opening = w.tick;
        w.tick += TICK_HZ / 2;
        crate::items::passives::advance_passives(&mut w, &mut events);
        w.tick += 8;
        w.hurt(1, 0, 1, 10., DamageSchool::Crystal, &mut events);
        let active = w.entities.item_runtime(1).unwrap().spellfire_burn.unwrap();
        assert_eq!(
            active.cadence.next_due(crate::periodic::Tail::Prorate),
            Some(opening + TICK_HZ)
        );
        assert_eq!(active.cadence.end(), w.tick + 3 * TICK_HZ);
        // The last partial payment closes the refreshed window. Polling
        // late must neither lose a payment nor delay the next deadline.
        w.tick = active.cadence.end();
        events.clear();
        crate::items::passives::advance_passives(&mut w, &mut events);
        let payments = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    effect: crate::ImpactEffect::SpellfireBurn,
                    amount,
                    ..
                }) => Some(*amount),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(payments.len(), 7);
        assert!(payments[..6].iter().all(|v| (*v - 19.333334).abs() < 0.001));
        assert!((payments[6] - 0.8 * 19.333334).abs() < 0.001);
        assert!(w.entities.item_runtime(1).unwrap().spellfire_burn.is_none());
    }

    #[test]
    fn shiv_counts_lane_last_hits_and_structures_without_penalizing_structure_recovery() {
        let mut w = shop();
        w.purchase(1, BasicItem::PoisonedShiv).unwrap();
        w.entities[1].kind = Kind::Minion;
        let mut events = vec![];
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        w.basic_hit(1, 0, 1, 50_000., DamageSchool::Weapon, &mut events);
        w.reconcile_sim_buffs(&mut events);
        assert!(events.windows(2).any(|pair| matches!(
            pair,
            [
                Event::Combat(CombatEvent::Damage { target: 2, .. }),
                Event::Item(ItemEvent::MortalWoundApplied {
                    penalized: true,
                    ..
                })
            ]
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Item(ItemEvent::MortalWoundExpired { target: 2 })))
        );
        for kind in [Kind::Tower, Kind::Crystal] {
            events.clear();
            w.entities[3].kind = kind;
            for _ in 0..2 {
                crate::items::basic::resolve(
                    &mut w,
                    0,
                    3,
                    10.,
                    &mut crate::ecs::progression::ImpactSpan::new(&mut events),
                );
            }
            assert!(events.iter().any(|e| matches!(e, Event::Item(ItemEvent::MortalWoundApplied { buff, penalized: false, .. }) if buff.target == 4)));
            assert_eq!(w.aral_mortal_wounds().count(), 0);
        }
    }
}
