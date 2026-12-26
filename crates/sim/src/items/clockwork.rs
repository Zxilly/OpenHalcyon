//! ARAL 08 #38254..66. A single Gwen ability hit has two damage
//! components, one Clockwork timer and one series of adjustments.
use crate::ecs::progression::ImpactSpan;
use crate::{AbilitySlot, HeroAbilityEvent, ItemEvent, Room, TICK_HZ};
#[cfg(test)]
use crate::{CombatEvent, Event};

impl Room<'_> {
    pub fn aral_clockwork(&self, actor: u32) -> Option<ItemEvent> {
        let rt = self.entities.item_runtime(self.index(actor)?)?;
        let instance = rt.clockwork_effect?;
        (rt.clockwork_ready > self.state.tick).then(|| ItemEvent::ClockworkTriggered {
            actor,
            instance,
            cooldown_ticks: rt.clockwork_ready - self.state.tick,
            reductions: None,
        })
    }

    pub(super) fn trigger_clockwork(&mut self, index: usize, output: &mut ImpactSpan<'_>) {
        let tick = self.state.tick;
        let rules = self.state.shop.effect_rules.passive;
        let cds = self.entities.cooldown_mut(index);
        let reductions = std::array::from_fn(|slot| {
            let remaining = cds[slot].saturating_sub(tick);
            let cut = ((remaining as f32) * rules.clockwork_reduction).round() as u64;
            let cut = cut.min(rules.clockwork_cap_ticks).min(remaining);
            cds[slot] -= cut;
            cut
        });
        self.entities.item_runtime_or_insert(index).clockwork_ready =
            tick + rules.clockwork_lockout;
        let actor = self.entities[index].id;
        let instance = self.state.next_id;
        // Only ARAL has a native Clockwork grant carrying all three cuts.
        // Other modes still owe every timer adjustment to the owner.
        let Some(next) = instance.checked_add(1).filter(|_| self.is_aral_lane()) else {
            for (slot, cut) in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
                .into_iter()
                .zip(reductions)
            {
                if cut > 0 {
                    output.before(HeroAbilityEvent::AbilityCooldownReduction {
                        source: actor,
                        slot,
                        seconds: cut as f32 / TICK_HZ as f32,
                    });
                }
            }
            return;
        };
        self.state.next_id = next;
        self.entities.item_runtime_or_insert(index).clockwork_effect = Some(instance);
        output.before(ItemEvent::ClockworkTriggered {
            actor,
            instance,
            cooldown_ticks: rules.clockwork_lockout,
            reductions: Some(reductions),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BasicItem, DamageSchool, Kind, World};

    #[test]
    fn aral_clockwork_emits_actual_cuts_once_for_a_two_component_ability() {
        let mut w = World::new(395, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 50_000);
        let item = w.purchase(1, BasicItem::Clockwork).unwrap().granted;
        w.tick = 20 * TICK_HZ;
        let tick = w.tick;
        *w.entities.cooldown_mut(0) = [tick - 1, tick + 15 * TICK_HZ, tick + 60 * TICK_HZ];
        let mut out = Vec::new();
        w.entities[3].kind = Kind::Minion;
        w.hurt(1, 0, 3, 20., DamageSchool::Crystal, &mut out);
        w.basic_hit(1, 0, 1, 20., DamageSchool::Weapon, &mut out);
        assert_eq!(w.aral_clockwork(1), None);
        out.clear();
        w.hurt(1, 0, 1, 30., DamageSchool::Weapon, &mut out);
        w.hurt(1, 0, 1, 40., DamageSchool::Crystal, &mut out);
        let cuts = out
            .iter()
            .filter_map(|e| match *e {
                Event::Item(ItemEvent::ClockworkTriggered { reductions, .. }) => reductions,
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(cuts, [[0, 3 * TICK_HZ / 2, 3 * TICK_HZ]]);
        assert_eq!(
            *w.entities.cooldown(0),
            [tick - 1, tick + 27 * TICK_HZ / 2, tick + 57 * TICK_HZ]
        );
        assert!(out.windows(2).any(|events| matches!(
            events,
            [
                Event::Item(ItemEvent::ClockworkTriggered { actor: 1, .. }),
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount: 30.,
                    ..
                })
            ]
        )));
        w.tick += 3 * TICK_HZ - 1;
        assert!(matches!(
            w.aral_clockwork(1),
            Some(ItemEvent::ClockworkTriggered {
                cooldown_ticks: 1,
                reductions: None,
                ..
            })
        ));
        w.tick += 1;
        assert_eq!(w.aral_clockwork(1), None);
        *w.entities.cooldown_mut(0) = [0; 3];
        out.clear();
        w.hurt(1, 0, 1, 20., DamageSchool::Crystal, &mut out);
        assert!(out.iter().any(|e| matches!(
            e,
            Event::Item(ItemEvent::ClockworkTriggered {
                reductions: Some([0, 0, 0]),
                ..
            })
        )));
        w.sell_item(1, item.instance).unwrap();
        assert_eq!(w.aral_clockwork(1), None);
    }
}
