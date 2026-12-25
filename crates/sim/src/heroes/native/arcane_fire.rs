use crate::AbilitySlot;
use crate::CastTarget;
use crate::Command;
use crate::Event;
use crate::Kind;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use halcyon_data::{AbilityParameter as P, DamageOperand};
use halcyon_data::{EntityTemplate, GameData};
use serde::Serialize;
/// Share of the damage dealt to a burning target that Adagio regains as energy.
const ARCANE_RENEWAL_ENERGY_FRACTION: f32 = 0.25;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Rules {
    heal: Damage<5>,
    burst: Damage<5>,
    burn: Damage<5>,
    pub agent: Damage<5>,
    bonus_hp: [f32; 5],
    radius: [f32; 5],
    duration: [f32; 5],
    heal_duration: [f32; 5],
    hz: [f32; 5],
    slow: [f32; 5],
    slow_time: [f32; 5],
}
impl Rules {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Adagio", "Ability__Adagio__A") else {
            return Ok(None);
        };
        let b = d
            .ability("Adagio", "Ability__Adagio__B")
            .ok_or("missing Adagio B")?;
        Ok(Some(Self {
            heal: Damage::variable(a, P::HealPerSecond)?,
            burst: Damage::variable(a, P::BurstHealStrength)?,
            burn: Damage::named(a, DamageOperand::BurnDamagePerSecond)?,
            agent: Damage::variable(b, P::BurnBonusDamage)?,
            bonus_hp: ranks(a, P::BurstHealHealthRatio)?,
            radius: ranks(a, P::BurnRadius)?,
            duration: ranks(a, P::ArcaneFireDuration)?,
            heal_duration: ranks(a, P::HealDuration)?,
            hz: ranks(a, P::TicksPerSecond)?,
            slow: ranks(a, P::ArcaneSlowStrength)?,
            slow_time: ranks(a, P::ArcaneSlowDuration)?,
        }))
    }
}
#[derive(bevy_ecs::prelude::Component, Clone, Copy, Debug, Serialize)]
pub(crate) struct Pulse {
    src: u32,
    team: u8,
    target: u32,
    heal: bool,
    amount: f32,
    pierce: f32,
    period: u64,
    next: u64,
    end: u64,
}
impl Room<'_> {
    pub(crate) fn adagio_heal_order(&self, i: usize) -> Option<Command> {
        self.abilities.fire.as_ref()?;
        let hero_team = self.entities[i].team;
        (0..self.entities.len())
            .filter(|&j| {
                let t = &self.entities[j];
                let v = self.entities.vitals(j);
                t.kind == Kind::Hero && t.team == hero_team && v.hp > 0. && v.hp < v.max_hp * 0.8
            })
            .filter_map(|j| {
                let target = CastTarget::Entity(self.entities[j].id);
                let v = self.entities.vitals(j);
                self.can_cast(i, AbilitySlot::A, target)
                    .then_some((v.hp / v.max_hp, target))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, target)| Command::Cast {
                slot: AbilitySlot::A,
                target,
            })
    }
    pub(crate) fn has_arcane_fire(&self, target: u32, caster: u32) -> bool {
        self.entities
            .spells::<Pulse>()
            .any(|p| !p.heal && p.target == target && p.src == caster && self.tick < p.end)
    }
    pub(crate) fn restore_arcane_renewal(
        &mut self,
        target: usize,
        damage: f32,
        events: &mut Vec<Event>,
    ) {
        let target_id = self.entities[target].id;
        let tick = self.tick;
        let mut sources: Vec<_> = self
            .entities
            .spells::<Pulse>()
            .filter_map(|pulse| {
                (!pulse.heal && pulse.target == target_id && tick <= pulse.end).then_some(pulse.src)
            })
            .collect();
        if let Some(mark) = self
            .entities
            .hero_kit(target)
            .and_then(|kit| kit.marks.get(&crate::heroes::engine::marks::ARCANE_FIRE))
            && tick < mark.until
            && !sources.contains(&mark.source_id)
        {
            sources.push(mark.source_id);
        }
        for source in sources {
            if let Some(caster) = self.index(source)
                && self.entities[caster].type_id == EntityTemplate::Adagio.as_raw()
                && self.entities.hp(caster) > 0.
            {
                events.extend(self.restore_energy(caster, damage * ARCANE_RENEWAL_ENERGY_FRACTION));
            }
        }
    }

    pub(crate) fn gift_of_fire(&mut self, i: usize, j: usize, r: usize, events: &mut Vec<Event>) {
        let a = self.abilities.fire.as_ref().unwrap();
        let bonus_hp = self.entities.bonus_hp(i);
        let caster = &self.entities[i];
        let (src, team, cp, pierce) = (
            caster.id,
            caster.team,
            caster.item_stats.crystal,
            caster.item_stats.shield_pierce,
        );
        let burst = a.burst.at(r, cp, 0.) + bonus_hp * a.bonus_hp[r];
        let pos = self.entities.position(j);
        let period = (TICK_HZ as f32 / a.hz[r]).round().max(1.) as u64;
        let heal = Pulse {
            src,
            team,
            target: self.entities[j].id,
            heal: true,
            amount: a.heal.at(r, cp, 0.) * period as f32 / TICK_HZ as f32,
            pierce,
            period,
            next: self.tick + period,
            end: self.tick + (a.heal_duration[r] * TICK_HZ as f32).round() as u64,
        };
        let burn = Pulse {
            heal: false,
            amount: a.burn.at(r, cp, 0.),
            period: TICK_HZ,
            next: self.tick + TICK_HZ,
            end: self.tick + (a.duration[r] * TICK_HZ as f32).round() as u64,
            ..heal
        };
        let radius = a.radius[r];
        let slow = 1. - a.slow[r];
        let slow_end = self.tick + (a.slow_time[r] * TICK_HZ as f32).round() as u64;
        let tick = self.tick;
        self.entities.combat_clock_mut(i).force_ready(tick);
        self.heal(src, j, burst, events);
        self.entities.refresh_fire(heal);
        for idx in 0..self.entities.len() {
            let (target, hp, t_team, kind, t_pos) = {
                let t = &self.entities[idx];
                (
                    t.id,
                    self.entities.hp(idx),
                    t.team,
                    t.kind,
                    self.entities.position(idx),
                )
            };
            if hp <= 0.
                || t_team == team
                || !matches!(kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || t_pos.dist(pos) > radius
                || !self.state.layout.clear(pos, t_pos)
            {
                continue;
            }
            let status = self.entities.status(idx);
            if status.blocks_debuffs(self.tick) {
                self.blocked_debuff(idx, team, events);
                continue;
            }
            if i == j && status.blocks_movement_impairment(self.tick) {
                self.blocked_debuff(idx, team, events);
            } else if i == j {
                let tick = self.tick;
                self.entities
                    .status_mut(idx)
                    .slow_from(src, slow, slow_end, tick);
            }
            self.entities.refresh_fire(Pulse { target, ..burn });
        }
    }
}
impl Pulse {
    pub(crate) fn same_application(&self, other: &Self) -> bool {
        self.heal == other.heal && self.src == other.src && self.target == other.target
    }
}
impl crate::combat::persistent_spells::TimedSpell for Pulse {
    fn expired_before_step(&self, tick: u64) -> bool {
        tick > self.end
    }
    fn begin_impact(&mut self) -> Self {
        *self
    }
    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(j) = world.index(self.target) else {
            return false;
        };
        if world.entities.hp(j) <= 0. {
            return false;
        }
        if world.tick >= self.next {
            if self.heal {
                world.heal(self.src, j, self.amount, events)
            } else {
                let dmg = crate::items::shop::mitigated(
                    self.amount,
                    world.entities[j].stats.shield,
                    self.pierce,
                );
                world.hurt(self.src, self.team, j, dmg, DamageSchool::Crystal, events)
            }
            self.next += self.period;
        }
        world.tick < self.end
    }
}
#[cfg(test)]
mod tests {
    use crate::CombatEvent;

    use super::*;
    use crate::Position;
    use crate::World;
    #[test]
    fn arcane_renewal_restores_a_quarter_of_damage_once() {
        use crate::heroes::engine::{HeroKitContext, MarkInstance, marks};

        let data = GameData::builtin();
        for native in [false, true] {
            let mut world = World::from_data(12, 2, data).unwrap();
            world.assign_teams(&[0, 1]).unwrap();
            world.enable_builtin_hero_kits();
            world.select_hero(0, "Adagio", data).unwrap();
            world.entities.set_energy(0, 50.);
            world.entities[1].stats.shield = 0.;
            let source = world.entities[0].id;
            let target = world.entities[1].id;
            if native {
                world.entities.refresh_fire(Pulse {
                    src: source,
                    team: 0,
                    target,
                    heal: false,
                    amount: 2.,
                    pierce: 0.,
                    period: TICK_HZ,
                    next: TICK_HZ,
                    end: TICK_HZ * 2,
                });
            } else {
                world.entities.hero_kit_or_insert(1).marks.insert(
                    marks::ARCANE_FIRE,
                    MarkInstance {
                        stacks: 1,
                        until: TICK_HZ * 2,
                        source_id: source,
                    },
                );
            }
            let mut events = Vec::new();
            HeroKitContext::new(&mut world, &mut events, 0).deal_damage(
                1,
                40.,
                DamageSchool::Crystal,
                0.,
                false,
            );
            assert_eq!(world.entities.energy(0), 60.);
            world.hurt(3, 0, 1, 20., DamageSchool::True, &mut events);
            assert_eq!(world.entities.energy(0), 65.);
            world.tick = TICK_HZ * 2 + 1;
            world.hurt(3, 0, 1, 20., DamageSchool::True, &mut events);
            assert_eq!(world.entities.energy(0), 65.);
            let restored: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Progression(crate::ProgressionEvent::EnergyRestored {
                        id,
                        amount,
                        energy,
                    }) => Some((*id, *amount, *energy)),
                    _ => None,
                })
                .collect();
            assert_eq!(restored, [(source, 10., 60.), (source, 5., 65.)]);
        }
    }

    #[test]
    fn refreshed_application_runs_last_and_final_pulses_expire_in_order() {
        let mut world = World::new(29, 10);
        let pulse = Pulse {
            src: 1,
            team: 0,
            target: 2,
            heal: false,
            amount: 2.,
            pierce: 0.,
            period: 2,
            next: 2,
            end: 4,
        };
        world.entities.refresh_fire(pulse);
        world.entities.refresh_fire(Pulse { src: 3, ..pulse });
        world.entities.refresh_fire(Pulse {
            amount: 4.,
            ..pulse
        });
        world.entities[1].stats.shield = 0.;
        for tick in [2, 4] {
            world.tick = tick;
            let mut events = Vec::new();
            world.advance_spell_family::<Pulse>(&mut events);
            let impacts: Vec<_> = events
                .into_iter()
                .filter_map(|e| match e {
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target: 2,
                        amount,
                        ..
                    }) => Some((source, amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(impacts, [(3, 2.), (1, 4.)]);
        }
        assert!(world.entities.spells::<Pulse>().next().is_none());
        world.entities.refresh_fire(Pulse {
            next: 6,
            end: 8,
            ..pulse
        });
        world.entities.set_hp(1, 0.);
        world.tick = 6;
        let mut events = Vec::new();
        world.advance_spell_family::<Pulse>(&mut events);
        assert!(events.is_empty());
        assert!(world.entities.spells::<Pulse>().next().is_none());
    }

    #[test]
    fn gift_resets_attacks_burns_and_heals_and_empowered_hits_use_the_casters_fire() {
        let d = GameData::builtin();
        let mut w = World::from_data(12, 6, d).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Adagio", d).unwrap();
        w.use_aral_lane().unwrap();
        for idx in 0..w.entities.len().min(6) {
            w.entities.set_position(
                idx,
                Position {
                    x: idx as f32 * 2.,
                    y: 0.,
                },
            );
            w.entities[idx].stats.shield = 0.;
            let mut vitals = w.entities.vitals(idx);
            vitals.hp = 2000.;
            vitals.max_hp = 2000.;
            w.entities.set_vitals(idx, vitals);
        }
        w.entities.set_hp(0, 800.);
        w.entities.set_energy(0, 500.);
        w.entities.set_skill_points(0, 2);
        w.entities[0].item_stats.crystal = 20.;
        w.entities.combat_clock_mut(0).next_attack = 90;
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        let gift = w.decide(0);
        assert_eq!(
            gift,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(1)
            }
        );
        w.command(1, gift).unwrap();
        w.tick = 4;
        let mut events = vec![];
        w.advance_cast(0, &mut events);
        assert_eq!(w.entities.hp(0), 846.);
        assert_eq!(w.entities.combat_clock(0).next_attack, 4);
        assert!(w.has_arcane_fire(2, 1));
        assert!(!w.has_arcane_fire(2, 3));
        assert_eq!(w.entities.status(1).generic_slow_until(), 22);
        assert!(!w.has_arcane_fire(4, 1));
        for t in 5..=64 {
            w.tick = t;
            w.advance_spell_family::<Pulse>(&mut events);
        }
        assert_eq!(w.entities.hp(0), 882.);
        assert_eq!(w.entities.hp(1), 1952.);
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        w.tick = 67;
        w.advance_cast(0, &mut events);
        w.command(1, Command::Attack(2)).unwrap();
        let more: Vec<_> = (0..14).flat_map(|_| w.step()).collect();
        assert!(more.iter().any(
            |e| matches!(e,Event::Combat(CombatEvent::Damage{source:1,target:2,amount,..}) if (*amount-70.).abs()<0.01)
        ));
    }
}
