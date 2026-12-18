use crate::AbilitySlot;
use crate::CastTarget;
use crate::CombatEvent;
use crate::Command;
use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{HeroKitContext, marks};
use halcyon_data::AbilityParameter as P;
use halcyon_data::GameData;
use halcyon_data::ability_profiles::{FIELD_LAUNCH_DELAY_SECONDS, LYRA_SIGIL_TRAVEL_SPEED};
use serde::Serialize;

const SIGIL_SAMPLE_TICKS: u64 = TICK_HZ / 10;
const SIGIL_SAMPLE_SECONDS: f32 = SIGIL_SAMPLE_TICKS as f32 / TICK_HZ as f32;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Rules {
    startup: [f32; 5],
    duration: [f32; 5],
    radius: [f32; 5],
    passive_decay: [f32; 5],
    active_decay: [f32; 5],
    dps: Damage<5>,
    heal: [f32; 5],
    hp_ratio: [f32; 5],
    detonate: Damage<5>,
    ratio: [f32; 5],
    speed: [f32; 5],
    speed_time: [f32; 5],
    minion_reduction: [f32; 5],
}
impl Rules {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Lyra", "Ability__Lyra__A") else {
            return Ok(None);
        };
        Ok(Some(Self {
            startup: ranks(a, P::Startup)?,
            duration: ranks(a, P::Duration)?,
            radius: ranks(a, P::Radius)?,
            passive_decay: ranks(a, P::PassiveDecay)?,
            active_decay: ranks(a, P::ActiveDecay)?,
            dps: Damage::variable(a, P::SigilDamagePerSecond)?,
            heal: ranks(a, P::HealPerSecond)?,
            hp_ratio: ranks(a, P::HealPerSecondHealthRatio)?,
            detonate: Damage::variable(a, P::DetonateDamageHeroes)?,
            ratio: ranks(a, P::DetonationEffectRatio)?,
            speed: ranks(a, P::DecayingSpeedBoost)?,
            speed_time: ranks(a, P::SpeedBoostDuration)?,
            minion_reduction: ranks(a, P::MinionDamageReduction)?,
        }))
    }
    pub fn startup(&self, r: usize) -> u64 {
        (self.startup[r] * TICK_HZ as f32).round() as u64
    }
}
#[derive(bevy_ecs::prelude::Component, Clone, Copy, Debug, Serialize)]
pub(crate) struct Field {
    pub source: u32,
    team: u8,
    origin: Position,
    center: Position,
    arrives_at: u64,
    detached: bool,
    radius: f32,
    charge: f32,
    passive: f32,
    active: f32,
    heal: f32,
    damage: f32,
    pierce: f32,
    burst: f32,
    ratio: f32,
    speed: f32,
    speed_ticks: u64,
    minion_factor: f32,
    next: u64,
}
impl Field {
    pub(crate) fn active(&self, tick: u64) -> bool {
        tick >= self.arrives_at
    }

    pub(crate) fn can_detonate(&self, tick: u64) -> bool {
        self.active(tick) && !self.detached
    }

    pub(crate) fn hazard_circle(&self) -> (u8, Position, f32) {
        (self.team, self.center, self.radius)
    }

    fn contains(&self, w: &Room<'_>, p: Position) -> bool {
        self.active(w.tick) && p.dist(self.center) <= self.radius && w.layout.clear(self.center, p)
    }
}
impl Room<'_> {
    pub(crate) fn active_sigils(&self) -> impl Iterator<Item = crate::ActiveCombatChild> + '_ {
        self.entities
            .spells_with_handles::<Field>()
            .filter(|(_, field)| field.active(self.tick))
            .map(|(id, field)| crate::ActiveCombatChild {
                id: id.to_bits(),
                owner: field.source,
                template: halcyon_data::CombatChildTemplate::LyraSigil,
                armed_at: None,
                portal_exit: None,
                cast_origin: Some(field.origin),
                motion_heading: None,
                position: field.center,
                remaining_seconds: field.charge / TICK_HZ as f32,
                active_phase: false,
            })
    }

    pub(crate) fn start_sigil(&mut self, i: usize, r: usize, center: Position) {
        let state = &mut *self.state;
        static BUILTIN: std::sync::LazyLock<Rules> = std::sync::LazyLock::new(|| {
            Rules::load(GameData::builtin())
                .expect("builtin Lyra A")
                .expect("Imperial Sigil")
        });
        let a = state.abilities.sigil.as_ref().unwrap_or_else(|| &BUILTIN);
        let e = &self.entities[i];
        let cp = e.item_stats.crystal;
        // ARAL 00 #6022..6137 and #71839: 040E follows the play and
        // arrival is sampled at 10 Hz. The 9 m shot needs five flight samples.
        let origin = self.entities.position(i);
        let flight = origin.dist(center) / LYRA_SIGIL_TRAVEL_SPEED;
        let samples = (flight / SIGIL_SAMPLE_SECONDS).ceil().max(1.) as u64;
        let delay = (FIELD_LAUNCH_DELAY_SECONDS * TICK_HZ as f32).round() as u64
            + samples * SIGIL_SAMPLE_TICKS;
        let arrives_at = state.tick + delay;
        self.entities.spawn_spell(Field {
            source: e.id,
            team: e.team,
            origin,
            center,
            arrives_at,
            detached: false,
            radius: a.radius[r],
            charge: a.duration[r] * TICK_HZ as f32,
            passive: a.passive_decay[r],
            active: a.active_decay[r],
            heal: a.heal[r] + a.hp_ratio[r] * self.entities.bonus_hp(i),
            damage: a.dps.at(r, cp, 0.),
            pierce: e.item_stats.shield_pierce,
            burst: a.detonate.at(r, cp, 0.),
            ratio: a.ratio[r],
            speed: a.speed[r],
            speed_ticks: (a.speed_time[r] * TICK_HZ as f32).round() as u64,
            minion_factor: 1. - a.minion_reduction[r],
            next: arrives_at,
        });
    }
    pub(crate) fn sigil_pending(&self, source: u32) -> bool {
        self.entities
            .spells::<Field>()
            .any(|field| field.source == source && !field.detached)
    }

    fn start_sigil_cooldown(&mut self, i: usize, on_death: bool, events: &mut Vec<Event>) {
        // ARAL 00: #77104 learns A4 while the A3 field is in play.
        // #77819 sets 11 * 0.825 = 9.075, before rounding to server ticks.
        let slot = AbilitySlot::A;
        let rank = self.entities.ability_ranks(i)[slot.idx()].max(1);
        let hero = &self.entities[i];
        let source = hero.id;
        let base = self.kit_wire_cooldowns(hero.type_id, slot, 0)[usize::from(rank - 1)];
        let cdr = hero.item_stats.cooldown + self.kit_bonus_stats(i).cooldown_accel;
        let inputs = HeroKitContext::new(self, events, i).eval_inputs();
        let seconds = self.adjusted_cooldown_seconds(i, slot, base, inputs, cdr);
        let ready = self.tick + (seconds * TICK_HZ as f32).ceil() as u64;
        self.entities.cooldown_mut(i)[slot.idx()] = ready;
        events.push(
            HeroAbilityEvent::LyraSigilCooldown {
                source,
                seconds,
                on_death,
            }
            .into(),
        );
    }

    pub(crate) fn detach_sigil(&mut self, i: usize, events: &mut Vec<Event>) {
        let source = self.entities[i].id;
        let handle = self
            .entities
            .spells_with_handles::<Field>()
            .find(|(_, field)| field.source == source && !field.detached)
            .map(|(id, _)| id);
        if let Some(handle) = handle
            && let Some(mut field) = self.entities.ecs.get_mut::<Field>(handle)
        {
            // #55185..56397: death only removes the caster's recast.
            // Preserve the live field and its identity through the final drain.
            field.detached = true;
            HeroKitContext::new(self, events, i).clear_recast(AbilitySlot::A);
            self.start_sigil_cooldown(i, true, events);
        }
    }

    pub(crate) fn sigil_sight(&self, team: u8, p: Position) -> bool {
        self.entities.spells::<Field>().any(|f| {
            f.team == team
                && f.contains(self, p)
                && self
                    .native_navigation
                    .as_ref()
                    .is_none_or(|map| map.can_see(f.center, p))
        })
    }
    pub(crate) fn active_sigil_area(&self, source: u32) -> Option<(Position, f32, u64)> {
        self.entities
            .spells::<Field>()
            .find(|f| f.source == source && f.can_detonate(self.tick))
            .map(|f| (f.center, f.radius, self.tick + f.charge.ceil() as u64))
    }
    pub(crate) fn sigil_order(&self, i: usize, enemy_idx: usize) -> Option<Command> {
        let e = &self.entities[i];
        self.abilities.sigil.as_ref()?;
        let enemy_pos = self.entities.position(enemy_idx);
        let enemy_hp = self.entities.hp(enemy_idx);
        let target = if let Some(f) = self.entities.spells::<Field>().find(|f| f.source == e.id) {
            if !f.contains(self, enemy_pos) || enemy_hp > f.burst && f.charge > 3. * TICK_HZ as f32
            {
                return None;
            }
            CastTarget::SelfCast
        } else {
            CastTarget::Point(enemy_pos)
        };
        self.can_cast(i, AbilitySlot::A, target)
            .then_some(Command::Cast {
                slot: AbilitySlot::A,
                target,
            })
    }
    pub(crate) fn detonate_sigil(&mut self, i: usize, events: &mut Vec<Event>) {
        events.push(
            CombatEvent::Cast {
                projectiles: Vec::new(),
                source: self.entities[i].id,
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            }
            .into(),
        );
        self.release_sigil(i, events);
    }

    pub(crate) fn release_sigil(&mut self, i: usize, events: &mut Vec<Event>) {
        let source = self.entities[i].id;
        let tick = self.tick;
        if let Some(f) = self
            .entities
            .remove_spell::<Field>(|f| f.source == source && f.can_detonate(tick))
        {
            f.detonate(self, i, events);
        }
    }
}

impl Field {
    fn detonate(&self, world: &mut Room<'_>, caster: usize, events: &mut Vec<Event>) {
        if !self.detached {
            world.start_sigil_cooldown(caster, false, events);
        }
        // The 4761 field healed six times for 2.5, drained 400 of 1000,
        // then healed 13.5 on recast: 25 * 7.2 / 4 * 0.3.
        let healing = self.heal * (self.charge / TICK_HZ as f32 / self.active) * self.ratio;
        for i in 0..world.entities.len() {
            let actor = &world.entities[i];
            if world.entities.hp(i) <= 0. || !self.contains(world, world.entities.position(i)) {
                continue;
            }
            if actor.team == self.team && actor.kind == Kind::Hero {
                world.heal(self.source, i, healing, events);
                if world.hero_kit_enabled() {
                    HeroKitContext::new(world, events, caster).add_decaying_speed_mark(
                        i,
                        marks::LYRA_SIGIL_SPEED,
                        self.speed,
                        self.speed_ticks as f32 / TICK_HZ as f32,
                    );
                } else {
                    let until = world.tick + self.speed_ticks;
                    let status = world.entities.status_mut(i);
                    status.sigil_speed = self.speed;
                    status.sigil_speed_until = until;
                    status.sigil_speed_duration = self.speed_ticks;
                }
            } else if actor.team != self.team && matches!(actor.kind, Kind::Hero | Kind::Minion) {
                let amount = crate::items::shop::mitigated(
                    if actor.kind == Kind::Minion {
                        self.burst * self.minion_factor
                    } else {
                        self.burst
                    },
                    actor.stats.shield,
                    self.pierce,
                );
                world.hurt(
                    self.source,
                    self.team,
                    i,
                    amount,
                    DamageSchool::Crystal,
                    events,
                );
            }
        }
    }
}

impl crate::combat::persistent_spells::TimedSpell for Field {
    fn expired_before_step(&self, _: u64) -> bool {
        false
    }
    fn begin_impact(&mut self) -> Self {
        *self
    }
    fn advance(&mut self, world: &mut Room<'_>, events: &mut Vec<Event>) -> bool {
        if world.tick < self.next {
            return true;
        }
        let landing = self.next == self.arrives_at;
        self.next += SIGIL_SAMPLE_TICKS;
        if landing {
            if !self.detached
                && let Some(i) = world.index(self.source)
                && world.entities.hp(i) > 0.
                && !world.has_modeled_skill(world.entities[i].type_id, AbilitySlot::A)
            {
                HeroKitContext::new(world, events, i).open_recast(
                    AbilitySlot::A,
                    1,
                    0,
                    self.charge / TICK_HZ as f32,
                );
            }
            return true;
        }
        let mut count = 0;
        for i in 0..world.entities.len() {
            let actor = &world.entities[i];
            let target = actor.id;
            let vitals = world.entities.vitals(i);
            if actor.kind != Kind::Hero
                || vitals.hp <= 0.
                || !self.contains(world, world.entities.position(i))
            {
                continue;
            }
            if self.team == actor.team {
                if vitals.hp >= vitals.max_hp {
                    continue;
                }
                world.heal(self.source, i, self.heal * SIGIL_SAMPLE_SECONDS, events);
                events.push(
                    HeroAbilityEvent::LyraSigilHeal {
                        source: self.source,
                        target,
                    }
                    .into(),
                );
            } else {
                let damage = crate::items::shop::mitigated(
                    self.damage * SIGIL_SAMPLE_SECONDS,
                    actor.stats.shield,
                    self.pierce,
                );
                world.hurt(
                    self.source,
                    self.team,
                    i,
                    damage,
                    DamageSchool::Crystal,
                    events,
                );
                events.push(
                    HeroAbilityEvent::LyraSigilHarm {
                        source: self.source,
                        target,
                    }
                    .into(),
                );
            }
            count += 1;
        }
        let rate = if count == 0 {
            self.passive
        } else {
            self.active * count as f32
        };
        let spent_ticks = SIGIL_SAMPLE_TICKS as f32 * rate;
        events.push(
            HeroAbilityEvent::LyraSigilDrain {
                source: self.source,
                spent_ticks,
            }
            .into(),
        );
        if spent_ticks < self.charge {
            self.charge -= spent_ticks;
            return true;
        }
        // At depletion the last pulse still detonates using the charge
        // available immediately before that sample (e.g. 5534, 7642).
        if let Some(caster) = world.index(self.source) {
            if !self.detached {
                HeroKitContext::new(world, events, caster).clear_recast(AbilitySlot::A);
            }
            self.detonate(world, caster, events);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;
    #[test]
    fn sigil_death_closes_only_the_recast_and_continues_sampling_until_depletion() {
        let data = GameData::builtin();
        let mut w = World::from_data(87, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Lyra", data).unwrap();
        w.use_aral_lane().unwrap();
        let center = Position { x: 4., y: 4. };
        for i in 0..6 {
            w.entities.set_position(
                i,
                if i < 3 {
                    center
                } else {
                    Position { x: 40., y: 4. }
                },
            );
            w.entities.set_hp(i, 500.);
        }
        w.entities.set_ability_ranks(0, [2, 0, 0]);
        w.entities[0].item_stats.cooldown = 0.075;
        w.start_sigil(0, 1, center);
        let mut events = vec![];
        w.tick = 4;
        w.advance_spell_family::<Field>(&mut events);
        let id = w.active_sigils().next().unwrap().id;
        w.hurt(2, 1, 0, 2000., DamageSchool::True, &mut events);
        assert_eq!(w.entities.hp(0), 0.);
        let ready = w.tick + 241;
        assert_eq!(w.entities.cooldown(0)[0], ready);
        assert!(!w.sigil_pending(1));
        assert!(w.active_sigil_area(1).is_none());
        assert_eq!(w.active_sigils().next().unwrap().id, id);
        let hp = [w.entities.hp(1), w.entities.hp(2)];
        for tick in 5..=6 {
            w.tick = tick;
            w.advance_spell_family::<Field>(&mut events);
        }
        assert!(w.entities.hp(1) < hp[0]);
        assert!(w.entities.hp(2) > hp[1]);
        assert!(w.sigil_sight(0, center));
        for tick in 7..=250 {
            w.tick = tick;
            w.advance_spell_family::<Field>(&mut events);
        }
        assert_eq!(w.entities.cooldown(0)[0], ready);
        assert_eq!(w.active_sigils().count(), 0);
        assert_eq!(
            events
                .iter()
                .filter_map(|e| match *e {
                    Event::HeroAbility(HeroAbilityEvent::LyraSigilCooldown {
                        source,
                        seconds,
                        on_death,
                    }) => Some((source, seconds, on_death)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(1, 12.025, true)]
        );
    }

    #[test]
    fn sigil_charges_deplete_by_hero_exposure_and_reactivation_consumes_only_its_remaining_healing()
    {
        let d = GameData::builtin();
        let mut w = World::from_data(12, 6, d).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Lyra", d).unwrap();
        w.use_aral_lane().unwrap();
        for idx in 0..w.entities.len().min(6) {
            w.entities.set_position(
                idx,
                Position {
                    x: 35. + idx as f32,
                    y: 0.,
                },
            );
            let mut vitals = w.entities.vitals(idx);
            vitals.hp = 1000.;
            vitals.max_hp = 1000.;
            w.entities.set_vitals(idx, vitals);
            w.entities[idx].stats.shield = 0.;
        }
        w.entities.set_position(0, Position::default());
        w.entities.set_skill_points(0, 1);
        w.entities.set_energy(0, 200.);
        w.entities[0].item_stats.crystal = 20.;
        w.entities.set_position(1, Position { x: 9., y: 0. });
        w.entities.set_position(2, Position { x: 8., y: 0. });
        w.entities.set_hp(2, 500.);
        let point = w.entities.position(1);
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(point),
        };
        let again = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::SelfCast,
        };
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        assert!(w.command(1, again).is_err());
        assert_eq!(w.decide(0), cast);
        w.command(1, cast).unwrap();
        w.tick = 4;
        let mut events = vec![];
        w.advance_cast(0, &mut events);
        for tick in 4..16 {
            w.tick = tick;
            w.advance_spell_family::<Field>(&mut events);
            assert!(!w.sigil_sight(0, point));
            assert!(w.active_sigils().next().is_none());
            assert!(w.active_sigil_area(1).is_none());
            assert!(w.command(1, again).is_err());
            assert_eq!(w.entities.hp(1), 1000.);
            assert_eq!(w.entities.hp(2), 500.);
        }
        w.tick = 16;
        w.advance_spell_family::<Field>(&mut events);
        assert_eq!(w.active_sigils().count(), 1);
        assert!(w.sigil_sight(0, point));
        assert!(!w.sigil_sight(1, point));
        assert_eq!(w.entities.energy(0), 120.);
        assert!(w.command(1, cast).is_err());
        assert!(w.entities.cooldown(0)[0] <= w.tick);
        for t in 17..=36 {
            w.tick = t;
            w.advance_spell_family::<Field>(&mut events);
        }
        assert_eq!(w.entities.hp(1), 925.);
        assert_eq!(w.entities.hp(2), 525.);
        assert_eq!(w.entities.spells::<Field>().next().unwrap().charge, 80.);
        let minion = w.spawn(1, Kind::Minion, 4, point, false);
        let mi = w.index(minion).unwrap();
        w.entities[mi].stats.shield = 0.;
        let hp = w.entities.hp(mi);
        w.command(1, again).unwrap();
        w.tick = 37;
        w.advance_cast(0, &mut events);
        assert_eq!(w.entities.hp(1), 833.);
        assert_eq!(w.entities.hp(2), 532.5);
        assert_eq!(w.entities.hp(mi), hp - 46.);
        assert_eq!(w.entities.cooldown(0)[0], w.tick + 14 * TICK_HZ);
        assert_eq!(w.entities.energy(0), 120.);
        assert!(w.entities.spells::<Field>().next().is_none());
        assert!(!w.sigil_sight(0, point));
        assert!(w.command(1, again).is_err());
    }
}
