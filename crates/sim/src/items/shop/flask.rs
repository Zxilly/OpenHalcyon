//! ARAL and Rise Healing Flask use separate energy and health pulses. The barrier
//! and energy amount are fixed on activation, but each heal samples the
//! current level and recovery modifiers.
use super::{BasicItem, FlaskRule, Room, TICK_HZ};
use crate::{ActorVitals, CombatEvent, Event, HealKind, ItemEvent, ProgressionEvent, RewardSource};

const PULSE_TICKS: u64 = TICK_HZ * 3 / 10;
const PULSE_SECONDS: f32 = PULSE_TICKS as f32 / TICK_HZ as f32;

// 08 #18630..39. Natural regeneration tests the deficit before the
// flask fills the pool, even though 136 of 138 coincident flask writes
// appear ahead of the recipient's HP, gold, XP and energy on the wire.
fn income_start(events: &[Event], actor: u32) -> Option<usize> {
    let gold = events.iter().position(|event| {
        matches!(event, Event::Progression(
            ProgressionEvent::GoldAward { id, reward: RewardSource::PeriodicIncome, .. }
            | ProgressionEvent::PassiveIncomePulse { id, .. }
        ) if *id == actor)
    })?;
    match gold.checked_sub(1) {
        Some(hp)
            if matches!(events[hp], Event::Progression(
            ProgressionEvent::HealthRegenerated { id, .. }) if id == actor) =>
        {
            Some(hp)
        }
        _ => Some(gold),
    }
}

impl FlaskRule {
    fn energy_pulse(self, maximum: f32) -> f32 {
        // 01 #9921..10922. Keep the item and time coefficients at their
        // native f32 precision, rounding only the final energy operand.
        (f64::from(maximum) * f64::from(self.energy_fraction) * f64::from(PULSE_SECONDS)
            / (self.duration as f64 / TICK_HZ as f64)) as f32
    }

    fn heal(self, level: u8) -> f32 {
        self.heal + self.heal_per_level * f32::from(level.clamp(1, 12) - 1)
    }
}

impl Room<'_> {
    pub(super) fn uses_flask_pulses(&self) -> bool {
        self.is_aral_lane() || self.is_5v5_enabled()
    }

    fn flask_recovery(&self, i: usize, base: f32, plate_bonus: f32) -> f32 {
        let mut amount = base * self.entities.recovery_multiplier(i);
        if self.entities[i].has_item(BasicItem::CapacitorPlate) {
            amount = amount.mul_add(plate_bonus, amount);
        }
        if self
            .entities
            .item_runtime(i)
            .is_some_and(|rt| self.tick < rt.mortal_wounds_until)
        {
            // ARAL 04 #14460 and #14513 use the additive -0.33 layer.
            // Multiplying by a rounded 0.67 changes both wire operands.
            amount = amount.mul_add(-crate::items::actives::MORTAL_WOUNDS_REDUCTION, amount);
        }
        amount
    }

    pub(super) fn start_flask(&mut self, i: usize, rule: FlaskRule) {
        let tick = self.state.tick;
        let max_energy = self.entities.max_energy(i);
        let level = self.entities.level(i);
        let barrier = rule.barrier + rule.barrier_per_level * f32::from(level.clamp(1, 12) - 1);
        let (barrier, heal, energy) = if self.uses_flask_pulses() {
            let plate = self.shop.effect_rules.active.capacitor_barrier_amp;
            (
                self.flask_recovery(i, barrier, plate),
                0.,
                rule.energy_pulse(max_energy),
            )
        } else {
            let recovery = self.entities.recovery_multiplier(i);
            (
                barrier * recovery,
                rule.heal(level) * recovery / rule.duration as f32,
                max_energy * rule.energy_fraction / rule.duration as f32,
            )
        };
        let status = self.entities.status_mut(i);
        status.flask_until = tick.saturating_add(rule.duration);
        status.flask_barrier = barrier;
        status.flask_heal_per_tick = heal;
        status.flask_energy_per_tick = energy;
        self.entities.sync_shield_state(i, tick);
    }

    pub(crate) fn advance_flask(
        &mut self,
        i: usize,
        vitals: &mut ActorVitals,
        events: &mut Vec<Event>,
    ) {
        let status = self.entities.status(i);
        let actor = self.entities[i].id;
        let (energy, heal, kind) = if self.uses_flask_pulses() {
            let Some(rule) = self.shop.flask else { return };
            let until = status.flask_until;
            let age = rule.duration.saturating_sub(until - self.state.tick);
            let expires = self.state.tick == until;
            let pulse = age > 0 && age.is_multiple_of(PULSE_TICKS);
            // 01 #31260..31298 dies before the first energy update. A
            // living actor gets energy on its first turn and through 4.8 s.
            if age != 1 && !pulse && !expires {
                return;
            }
            let energy = if expires {
                0.
            } else {
                status.flask_energy_per_tick
            };
            let heal = if pulse || expires {
                let total = rule.heal(self.entities.level(i));
                let base = total / (rule.duration as f32 / TICK_HZ as f32) * PULSE_SECONDS;
                self.flask_recovery(i, base, self.shop.effect_rules.active.capacitor_heal_amp)
            } else {
                0.
            };
            let shields = expires.then(|| {
                self.entities.sync_shield_state(i, self.state.tick);
                self.entities.shield_state(i)
            });
            if energy > 0. || heal > 0. || expires {
                let pulse = ItemEvent::FlaskPulse {
                    actor,
                    energy,
                    heal,
                    shields,
                }
                .into();
                if energy > 0.
                    && self.uses_aral_regen()
                    && let Some(first) = income_start(events, actor)
                    && !events[first..].iter().any(|event| {
                        matches!(
                            event,
                            Event::Progression(ProgressionEvent::Level { id, .. }) if *id == actor
                        )
                    })
                {
                    events.insert(first, pulse);
                } else {
                    events.push(pulse);
                }
            }
            (energy, heal, HealKind::FlaskPulse)
        } else {
            (
                status.flask_energy_per_tick,
                status.flask_heal_per_tick,
                HealKind::ItemOverTime,
            )
        };
        let energy_before = vitals.energy;
        vitals.energy = (energy_before + energy).min(vitals.max_energy);
        // A pulsed flask already reports its energy with the pulse.
        if !self.uses_flask_pulses() && vitals.energy > energy_before {
            events.push(
                ProgressionEvent::EnergyRestored {
                    id: actor,
                    amount: vitals.energy - energy_before,
                    energy: vitals.energy,
                }
                .into(),
            );
        }
        let before = vitals.hp;
        vitals.hp = (before + heal).min(vitals.max_hp);
        if vitals.hp > before {
            events.push(
                CombatEvent::Heal {
                    source: actor,
                    target: actor,
                    amount: vitals.hp - before,
                    hp: vitals.hp,
                    kind,
                }
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, World};

    fn hero(level: u8, max_energy: f32) -> World {
        let mut world = World::new(42, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.truncate(1);
        world.entities.set_level(0, level);
        world.entities.set_max_energy(0, max_energy);
        world.entities.set_energy(0, 0.);
        world.entities.set_position(0, Position { x: 60., y: 20. });
        world
    }

    #[test]
    fn each_activation_has_a_fresh_effect_and_rejoining_preserves_its_identity() {
        let mut w = hero(5, 325.);
        let effect = |w: &World| {
            w.active_actor_buffs(1)
                .into_iter()
                .find(|b| b.kind == crate::SimBuffKind::HealingFlask)
        };
        w.activate_healing_flask(1, 2000).unwrap();
        let first = effect(&w).unwrap().instance;
        for _ in 0..TICK_HZ {
            w.step();
        }
        let joined = effect(&w).unwrap();
        assert_eq!((joined.instance, joined.remaining_seconds), (first, 4.));
        w.tick = 5 * TICK_HZ - 1;
        w.step();
        assert!(effect(&w).is_none());
        w.tick = w.flask_cooldown_ticks().unwrap();
        w.activate_healing_flask(1, 2000).unwrap();
        assert_ne!(effect(&w).unwrap().instance, first);
    }

    #[test]
    fn level_up_changes_future_heals_only_and_overheal_does_not_count_as_recovery() {
        // 01 #9916..10959. #10246 is between heals four and five.
        let mut w = hero(4, 350.);
        let max_hp = w.entities.max_hp(0);
        w.entities.set_hp(0, max_hp - 5.);
        w.activate_healing_flask(1, 2000).unwrap();
        let mut heals = vec![];
        let mut energy = vec![];
        let mut recovered = vec![];
        for age in 1..=6 * TICK_HZ {
            if age == 25 {
                w.entities.set_level(0, 5);
                w.entities.set_max_energy(0, 375.);
                assert_eq!(w.entities.shield_state(0).barrier, 220.);
            }
            for event in w.step() {
                match event {
                    Event::Item(ItemEvent::FlaskPulse {
                        energy: e, heal, ..
                    }) => {
                        if e > 0. {
                            assert_eq!(e.to_bits(), 0x40c9_999b);
                            energy.push(age);
                        }
                        if heal > 0. {
                            assert_eq!(heal, if age <= 24 { 16.5 } else { 18. });
                            heals.push(age);
                        }
                    }
                    Event::Combat(CombatEvent::Heal {
                        kind: HealKind::FlaskPulse,
                        amount,
                        ..
                    }) => recovered.push(amount),
                    _ => {}
                }
            }
        }
        assert_eq!(recovered, [5.]);
        assert_eq!(heals, (6..=96).step_by(6).chain([100]).collect::<Vec<_>>());
        assert_eq!(
            energy,
            std::iter::once(1)
                .chain((6..=96).step_by(6))
                .collect::<Vec<_>>()
        );
        assert_eq!(w.entities.shield_state(0).barrier, 0.);
    }

    fn heals(w: &mut World, turns: u64) -> Vec<f32> {
        (0..turns)
            .flat_map(|_| w.step())
            .filter_map(|event| match event {
                Event::Item(ItemEvent::FlaskPulse { heal, .. }) if heal > 0. => Some(heal),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn flask_without_pulses_reports_its_energy() {
        let mut w = World::new(42, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_halcyon_fold().unwrap();
        assert!(!w.uses_flask_pulses());
        for maximum in [400., 1.] {
            w.entities.set_max_energy(0, maximum);
            w.entities.set_energy(0, 0.);
            let rule = w.shop.flask.unwrap();
            w.start_flask(0, rule);
            let mut vitals = w.entities.vitals(0);
            let mut events = Vec::new();
            w.advance_flask(0, &mut vitals, &mut events);
            assert!(vitals.energy > 0.);
            let actor = w.entities[0].id;
            assert!(events.iter().any(|event| matches!(
                event,
                Event::Progression(ProgressionEvent::EnergyRestored { id, amount, energy })
                    if *id == actor && *amount == vitals.energy && *energy == vitals.energy
            )));
        }
    }

    #[test]
    fn wounds_change_during_the_flask_without_rescaling_the_barrier() {
        // 04 #6847..7676. A 041C -0.33 after the second heal lasts three
        // seconds, and the last five heals return to the original amount.
        let mut w = hero(4, 395.);
        w.activate_healing_flask(1, 2000).unwrap();
        assert_eq!(heals(&mut w, 15), [16.5; 2]);
        w.entities.item_runtime_or_insert(0).mortal_wounds_until = 75;
        assert_eq!(heals(&mut w, 60), [f32::from_bits(0x4130_e147); 10]);
        assert_eq!(w.entities.shield_state(0).barrier, 220.);
        assert_eq!(heals(&mut w, 30), [16.5; 5]);

        // 04 #14460..15320. The wound is already active on the first frame.
        let mut w = hero(5, 0.);
        w.entities.item_runtime_or_insert(0).mortal_wounds_until = 38;
        w.activate_healing_flask(1, 2000).unwrap();
        assert_eq!(w.entities.shield_state(0).barrier.to_bits(), 0x432a_d999);
        assert_eq!(heals(&mut w, 38), [f32::from_bits(0x4140_f5c2); 6]);
        assert_eq!(heals(&mut w, 62), [18.; 11]);
    }

    #[test]
    fn capacitor_plate_amplifies_the_flask_once_and_no_energy_pulse_is_synthesized() {
        // 00 #13064..14078. The owner has no energy bar.
        let mut w = hero(5, 0.);
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 20_000);
        let pad = w.aral_hero_pad(1).unwrap();
        w.entities.set_position(0, pad);
        w.purchase(1, BasicItem::CapacitorPlate).unwrap();
        w.activate_healing_flask(1, 2000).unwrap();
        assert_eq!(w.entities.shield_state(0).barrier, 293.25);
        let mut pulses = vec![];
        for event in (0..6 * TICK_HZ).flat_map(|_| w.step()) {
            if let Event::Item(ItemEvent::FlaskPulse { energy, heal, .. }) = event {
                assert_eq!(energy, 0.);
                if heal > 0. {
                    pulses.push(heal.to_bits());
                }
            }
        }
        assert_eq!(pulses, [0x41a5_999a; 17]);
    }

    #[test]
    fn death_before_the_first_turn_keeps_the_activation_but_stops_all_pulses() {
        // 01 #31260..31298. Death in the same received segment.
        let mut w = hero(7, 425.);
        w.activate_healing_flask(1, 2000).unwrap();
        w.apply_true_damage(1, 1_000_000.);
        assert_eq!(w.entities.hp(0), 0.);
        w.entities.set_respawn(0, 20);
        let pulses: Vec<_> = (0..6 * TICK_HZ)
            .flat_map(|_| w.step())
            .filter_map(|event| match event {
                Event::Item(ItemEvent::FlaskPulse {
                    energy,
                    heal,
                    shields,
                    ..
                }) => Some((energy, heal, shields.map(|s| s.barrier))),
                _ => None,
            })
            .collect();
        assert_eq!(pulses, [(0., 0., Some(325.))]);
        assert!(w.entities.hp(0) > 0.);
        assert_eq!(w.entities.shield_state(0).barrier, 0.);
        assert!(!w.flask_available(0));
    }

    #[test]
    fn aral_flask_energy_is_not_hoisted_ahead_of_same_tick_level_up() {
        let mut w = hero(4, 350.);
        w.entities.set_energy(0, 100.);
        w.activate_healing_flask(1, 2000).unwrap();
        let mut vitals = w.entities.vitals(0);
        let mut events = vec![
            ProgressionEvent::GoldAward {
                id: 1,
                amount: 15,
                reward: RewardSource::PeriodicIncome,
            }
            .into(),
            ProgressionEvent::Level { id: 1, level: 5 }.into(),
        ];
        w.state.tick += 1;
        w.advance_flask(0, &mut vitals, &mut events);
        let level_idx = events
            .iter()
            .position(|e| matches!(e, Event::Progression(ProgressionEvent::Level { id: 1, .. })))
            .unwrap();
        let pulse_idx = events
            .iter()
            .position(|e| matches!(e, Event::Item(ItemEvent::FlaskPulse { actor: 1, .. })))
            .unwrap();
        assert!(
            pulse_idx > level_idx,
            "FlaskPulse applied after Level must not be hoisted ahead of Level on the wire"
        );
    }
}
