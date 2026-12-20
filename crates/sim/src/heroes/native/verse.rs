use crate::AbilitySlot;
use crate::CastTarget;
use crate::CombatEvent;
use crate::Event;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::HeroKitContext;
use crate::heroes::talents::TalentSpecial;
use halcyon_data::GameData;
use halcyon_data::{AbilityParameter as P, DamageOperand};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Rules {
    damage: Damage<3>,
    radius: [f32; 3],
    stun: [f32; 3],
    channel: [f32; 3],
    pub fortified: [f32; 3],
    cooldown: [f32; 3],
    cost: [f32; 3],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Channel {
    pub rank: usize,
    pub fortified: f32,
}

impl Rules {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Adagio", "Ability__Adagio__C") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::Damage)?,
            radius: ranks(a, P::EffectRadius)?,
            stun: ranks(a, P::VerseStunDuration)?,
            channel: ranks(a, P::ChannelDuration)?,
            fortified: ranks(a, P::FortifiedHealthStrength)?,
            cooldown: ranks(a, P::Cooldown)?,
            cost: ranks(a, P::EnergyCost)?,
        }))
    }

    pub fn cast(&self, rank: usize) -> (f32, f32, u64, f32) {
        (
            0.,
            self.cost[rank],
            ticks(self.channel[rank]),
            self.cooldown[rank],
        )
    }
}

fn ticks(seconds: f32) -> u64 {
    (seconds * TICK_HZ as f32).round() as u64
}

impl Room<'_> {
    pub(crate) fn verse_reaches(&self, i: usize, p: Position) -> bool {
        let pos = self.entities.position(i);
        self.abilities
            .verse
            .as_ref()
            .zip(self.entities.ability_ranks(i)[2].checked_sub(1))
            .is_some_and(|(rules, rank)| pos.dist(p) <= rules.radius[usize::from(rank)])
    }

    pub(crate) fn release_verse(&mut self, i: usize, rank: usize, events: &mut Vec<Event>) {
        let e = &self.entities[i];
        let rules = self.abilities.verse.as_ref().unwrap();
        let damage = rules.damage.at(rank, e.item_stats.crystal, e.stats.weapon);
        let radius = rules.radius[rank];
        let stun_end = self.tick + ticks(rules.stun[rank]);
        let (source, team, origin, pierce) = (
            e.id,
            e.team,
            self.entities.position(i),
            e.item_stats.shield_pierce,
        );
        events.push(
            CombatEvent::Cast {
                projectiles: Vec::new(),
                source,
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            }
            .into(),
        );
        for j in 0..self.entities.len() {
            let t = &self.entities[j];
            let t_pos = self.entities.position(j);
            if self.entities.hp(j) <= 0.
                || t.team == team
                || !matches!(t.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || t_pos.dist(origin) > radius
            {
                continue;
            }
            let amount = crate::items::shop::mitigated(damage, t.stats.shield, pierce);
            if self.has_arcane_fire(t.id, source) {
                self.apply_interrupting_stun(j, source, team, stun_end, events);
            }
            self.hurt(source, team, j, amount, DamageSchool::Crystal, events);
        }
        if self.hero_kit_enabled() {
            HeroKitContext::new(self, events, i).heal_verse_allies(origin, radius);
        }
    }
}

impl HeroKitContext<'_, '_> {
    pub(crate) fn heal_verse_allies(&mut self, origin: Position, radius: f32) {
        if self.talent_special() != TalentSpecial::AdagioHealingVerseAllies {
            return;
        }
        let ratio = self.talent_mod("HEAL_MAX_HEALTH_RATIO").unwrap_or(0.65);
        let heal_mult = self.talent_heal_mult(AbilitySlot::C);
        for ally in self.allies_in_radius(origin, radius, true, true) {
            self.heal_unit(ally, self.room.entities.max_hp(ally) * ratio * heal_mult);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::CombatEvent;

    use super::*;

    use crate::Command;
    use crate::World;
    #[test]
    fn original_verse_channels_fortifies_and_stuns_only_burning_targets() {
        let data = GameData::builtin();
        let rules = Rules::load(data).unwrap().unwrap();
        for (rank, (cost, cooldown, damage, fortified, stun)) in [
            (140., 100., 820., 300., 32),
            (190., 80., 1020., 550., 46),
            (240., 60., 1220., 800., 60),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(rules.cast(rank), (0., cost, 40, cooldown));
            assert_eq!(rules.damage.at(rank, 20., 1000.), damage);
            assert_eq!(rules.fortified[rank], fortified);
            assert_eq!(ticks(rules.stun[rank]), stun);
        }
        let mut w = World::from_data(12, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Adagio", data).unwrap();
        w.use_aral_lane().unwrap();
        for (i, x) in [0., 1., -1., 9., -12., 9.01].into_iter().enumerate() {
            w.entities.set_position(i, Position { x, y: 0. });
            let mut vitals = w.entities.vitals(i);
            vitals.hp = 5000.;
            vitals.max_hp = 5000.;
            w.entities.set_vitals(i, vitals);
            w.entities[i].stats.shield = 0.;
        }
        w.entities.set_level(0, 12);
        w.entities.set_skill_points(0, 5);
        let mut v0 = w.entities.vitals(0);
        v0.energy = 1000.;
        v0.max_energy = 1000.;
        w.entities.set_vitals(0, v0);
        w.entities[0].item_stats.crystal = 20.;
        let cast = |slot| Command::Cast {
            slot,
            target: CastTarget::SelfCast,
        };
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Entity(2)
                }
            )
            .is_err()
        );
        w.command(1, cast(AbilitySlot::A)).unwrap();
        for _ in 0..4 {
            w.step();
        }
        assert!(w.has_arcane_fire(2, 1));
        assert_eq!(w.decide(0), cast(AbilitySlot::C));
        let energy = w.entities.energy(0);
        w.command(1, cast(AbilitySlot::C)).unwrap();
        assert_eq!(w.entities.shield_state(0).fortified_health, 300.);
        assert_eq!(w.entities.energy(0), energy - 140.);
        assert_eq!(w.entities.cooldown(0)[2], 2004);
        let mut events = vec![];
        w.hurt(2, 1, 0, 100., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(0), 4950.);
        assert_eq!(w.entities.shield_state(0).fortified_health, 250.);
        w.hurt(2, 1, 0, 550., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(0), 4650.);
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        for _ in 0..39 {
            assert!(!w.step().iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Cast {
                    source: 1,
                    slot: AbilitySlot::C,
                    ..
                })
            )));
        }
        let events = w.step();
        let impacts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    amount,
                    ..
                }) if *amount == 820. => Some(*target),
                _ => None,
            })
            .collect();
        assert_eq!(impacts, [2, 4]);
        assert_eq!(w.entities.status(1).stun.until(), 76);
        assert_eq!(w.entities.status(3).stun.until(), 0);
        assert!(w.command(1, cast(AbilitySlot::C)).is_err());

        w.entities.cooldown_mut(0)[2] = 0;
        w.entities.set_energy(0, 1000.);
        w.command(1, cast(AbilitySlot::C)).unwrap();
        assert_eq!(w.entities.energy(0), 810.);
        assert_eq!(w.entities.shield_state(0).fortified_health, 550.);
        w.command(1, Command::Stop).unwrap();
        assert_eq!(w.entities.shield_state(0).fortified_health, 0.);
        let hp = w.entities.hp(0);
        w.hurt(2, 1, 0, 100., DamageSchool::Crystal, &mut vec![]);
        assert_eq!(w.entities.hp(0), hp - 100.);
        for _ in 0..42 {
            assert!(!w.step().iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Cast {
                    source: 1,
                    slot: AbilitySlot::C,
                    ..
                })
            )));
        }
        assert!(w.command(1, cast(AbilitySlot::C)).is_err());
    }
}
