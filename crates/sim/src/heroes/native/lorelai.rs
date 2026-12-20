//! Lorelai's native point and allied-hero casts. See lorelai.md for evidence and tuning.

use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{BuffStatKind, HeroKitContext, marks};
use crate::{AbilitySlot, CastTarget, Command, Event, Kind, Position, Room, TICK_HZ};
use crate::{HeroAbilityEvent, ImpactEffect};
use halcyon_data::EntityTemplate;
use serde::Serialize;

pub(crate) const HERO: u16 = EntityTemplate::Lorelai.as_raw();
const DURATION: u64 = 8 * TICK_HZ;
// ARAL 04 #24806..24840 and #33983..34084. Contacts grant a fresh
// 200 ms instance every 100 ms. The damage field has its own 200 ms clock.
const CONTACT_INTERVAL: u64 = TICK_HZ / 10;
const CONTACT_DURATION: u64 = TICK_HZ / 5;
const FISH_INTERVAL: u64 = TICK_HZ / 5;
const FISH_MINION_MULTIPLIER: f32 = 0.5;

pub(crate) fn refresh_water_source(ctx: &mut HeroKitContext<'_, '_>) {
    let source = ctx.caster_id();
    let pos = ctx.caster_pos();
    let tick = ctx.tick;
    let pool = ctx
        .room
        .entities
        .spells_with_handles::<Water>()
        .find_map(|(id, water)| {
            (water.owner == source
                && water.follows.is_none()
                && tick > water.start
                && tick < water.start + DURATION
                && pos.dist(water.position) <= water.pool.radius()
                && ctx.room.layout.clear(pos, water.position))
            .then_some((id.to_bits(), water.start))
        });
    let Some((pool, start)) = pool else { return };
    if !(tick - start).is_multiple_of(CONTACT_INTERVAL) {
        return;
    }
    let crystal = 10. * f32::from(ctx.room.entities.level(ctx.caster).max(1));
    ctx.add_mark_ticks(ctx.caster, marks::LORELAI_IN_POOL, 1, 1, CONTACT_DURATION);
    ctx.bind_mark_stats(
        marks::LORELAI_IN_POOL,
        &[(BuffStatKind::CrystalPowerFlat, crystal)],
    );
    ctx.events.push(
        HeroAbilityEvent::LorelaiWaterSource {
            source,
            pool,
            crystal,
            duration: CONTACT_DURATION as f32 / TICK_HZ as f32,
        }
        .into(),
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
enum Pool {
    Fish {
        rank: usize,
        stun: u64,
    },
    Splash {
        slow_factor: f32,
        speed: Option<f32>,
    },
}

impl Pool {
    fn radius(self) -> f32 {
        match self {
            Self::Fish { .. } => 2.,
            Self::Splash { .. } => 3.,
        }
    }
}

#[derive(bevy_ecs::prelude::Component, Clone, Copy, Debug, Serialize)]
pub(crate) struct Water {
    origin: Position,
    owner: u32,
    team: u8,
    position: Position,
    // Waterwall follows its recipient until the protective veil drops.
    follows: Option<u32>,
    start: u64,
    pool: Pool,
}

impl Water {
    pub(crate) fn hazard_circle(&self) -> Option<(u8, Position, f32)> {
        self.follows
            .is_none()
            .then_some((self.team, self.position, self.pool.radius()))
    }

    #[cfg(test)]
    pub(crate) fn test_hazard_at(team: u8, position: Position) -> Self {
        Self {
            origin: position,
            owner: 0,
            team,
            position,
            follows: None,
            start: 0,
            pool: Pool::Splash {
                slow_factor: 0.7,
                speed: None,
            },
        }
    }
}

impl Room<'_> {
    pub(crate) fn active_water(&self) -> impl Iterator<Item = crate::ActiveCombatChild> + '_ {
        use halcyon_data::CombatChildTemplate;
        self.entities
            .spells_with_handles::<Water>()
            .filter_map(move |(id, water)| {
                if water.follows.is_some() || self.tick >= water.start + DURATION {
                    return None;
                }
                let (template, armed_at) = match water.pool {
                    Pool::Fish { .. } => (CombatChildTemplate::LorelaiFishFood, Some(water.start)),
                    Pool::Splash { .. } if self.tick >= water.start => {
                        (CombatChildTemplate::LorelaiSplashdown, None)
                    }
                    Pool::Splash { .. } => return None,
                };
                Some(crate::ActiveCombatChild {
                    id: id.to_bits(),
                    owner: water.owner,
                    template,
                    armed_at,
                    portal_exit: None,
                    cast_origin: Some(water.origin),
                    motion_heading: None,
                    position: water.position,
                    remaining_seconds: (water.start + DURATION - self.tick) as f32 / TICK_HZ as f32,
                    active_phase: self.tick >= water.start,
                })
            })
    }

    pub(crate) fn lorelai_action(&self, i: usize, enemy: Position) -> Option<Command> {
        let hero_team = self.entities[i].team;
        let ally = (0..self.entities.len())
            .filter(|&j| {
                let a = &self.entities[j];
                let v = self.entities.vitals(j);
                a.kind == Kind::Hero
                    && a.team == hero_team
                    && v.hp > 0.
                    && v.hp < 0.45 * v.max_hp
                    && self.can_cast(i, AbilitySlot::C, CastTarget::Entity(a.id))
            })
            .min_by(|&ja, &jb| {
                let va = self.entities.vitals(ja);
                let vb = self.entities.vitals(jb);
                (va.hp / va.max_hp).total_cmp(&(vb.hp / vb.max_hp))
            });
        if let Some(aj) = ally {
            return Some(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(self.entities[aj].id),
            });
        }
        [AbilitySlot::A, AbilitySlot::B]
            .into_iter()
            .find(|&slot| self.can_cast(i, slot, CastTarget::Point(enemy)))
            .map(|slot| Command::Cast {
                slot,
                target: CastTarget::Point(enemy),
            })
    }

    pub(crate) fn cast_water(
        &mut self,
        caster: usize,
        slot: AbilitySlot,
        target: CastTarget,
        rank: usize,
        events: &mut Vec<Event>,
    ) {
        let e = &self.entities[caster];
        let owner = e.id;
        let team = e.team;
        let bonus_hp = self.entities.bonus_hp(caster).max(0.);
        let center = self.entities.position(caster);
        let tick = self.tick;
        let empowered = self
            .entities
            .remove_spell::<Water>(|w| {
                w.owner == owner
                    && w.follows.is_none()
                    && w.start <= tick
                    && tick < w.start + DURATION
                    && center.dist(w.position) <= w.pool.radius()
            })
            .is_some();
        let ranks = self.entities.ability_ranks(caster);
        let rules = self.state.abilities.lorelai.as_ref();
        let splash_rank = if slot == AbilitySlot::B {
            rank
        } else {
            ranks[1].saturating_sub(1) as usize
        };
        let skip_pool = rules.is_some() && slot == AbilitySlot::C && ranks[1] == 0;
        let crystal = self.native_crystal(caster);
        let splash = Pool::Splash {
            speed: rules.map(|r| r.speed[splash_rank]),
            slow_factor: 1.
                - rules.map_or_else(
                    || (0.25 + 0.00017 * bonus_hp).min(0.5),
                    |r| {
                        (r.slow[splash_rank] + r.hp_to_slow[splash_rank] * bonus_hp)
                            .min(r.slow_cap[splash_rank])
                    },
                ),
        };
        let (position, follows, delay, pool) = match (slot, target) {
            (AbilitySlot::A, CastTarget::Point(p)) => {
                let stun_seconds = rules.map_or_else(
                    || (0.5 + 0.0003 * bonus_hp).min(0.95) + if empowered { 0.35 } else { 0. },
                    |r| {
                        (r.stun[rank] + r.hp_to_stun[rank] * bonus_hp).min(r.stun_cap[rank])
                            * if empowered {
                                r.empowered_stun[rank]
                            } else {
                                1.
                            }
                    },
                );
                (
                    p,
                    None,
                    rules.map_or(14, |r| (r.snap_delay[rank] * TICK_HZ as f32).round() as u64),
                    Pool::Fish {
                        rank,
                        stun: (stun_seconds * TICK_HZ as f32).round() as u64,
                    },
                )
            }
            (AbilitySlot::B, CastTarget::Point(p)) => (
                p,
                None,
                {
                    let flight = rules.map_or(if empowered { 0.2 } else { 0.8 }, |r| {
                        if empowered {
                            r.empowered_delay[rank]
                        } else {
                            r.splash_delay[rank]
                        }
                    });
                    let seconds =
                        halcyon_data::ability_profiles::FIELD_LAUNCH_DELAY_SECONDS + flight;
                    (seconds * TICK_HZ as f32).round() as u64
                },
                splash,
            ),
            (AbilitySlot::C, CastTarget::Entity(id)) => {
                let i = self.index(id).expect("validated Waterwall target");
                let tick = self.state.tick;
                let s = self.entities.status_mut(i);
                s.cleanse_controls();
                let strength = rules.map_or_else(
                    || {
                        (500. + rank as f32 * 250. + 0.15 * bonus_hp)
                            * if empowered { 1.25 } else { 1. }
                    },
                    |r| {
                        let (base, ratio) = if empowered {
                            (r.empowered_barrier[rank], r.crystal_to_empowered_barrier)
                        } else {
                            (r.barrier[rank], r.crystal_to_barrier)
                        };
                        base + ratio * crystal + r.hp_to_barrier[rank] * bonus_hp
                    },
                );
                let duration = rules.map_or_else(
                    || if empowered { 6. } else { 4. },
                    |r| {
                        if empowered {
                            r.empowered_duration[rank]
                        } else {
                            r.duration[rank]
                        }
                    },
                );
                let duration = (duration * TICK_HZ as f32).round() as u64;
                // Concurrent veils refresh duration and preserve the larger remaining barrier.
                if self.entities.status(i).barrier_until <= tick {
                    self.entities.status_mut(i).barrier = 0.;
                }
                if !empowered && id != owner && self.entities.status(i).barrier <= 0. {
                    let instance = self.state.next_id;
                    self.state.next_id += 1;
                    if self.is_aral_lane() {
                        self.entities.status_mut(i).waterwall_until = Some(tick + duration);
                    }
                    events.push(
                        HeroAbilityEvent::WaterwallApplied {
                            source: owner,
                            target: id,
                            id: instance,
                        }
                        .into(),
                    );
                }
                {
                    let strength = self.aral_ability_barrier(caster, i, strength)
                        * self.entities.recovery_multiplier(i);
                    let s = self.entities.status_mut(i);
                    s.barrier = s.barrier.max(strength);
                    s.barrier_until = tick + duration;
                }
                self.entities.sync_shield_state(i, tick);
                (self.entities.position(i), Some(id), duration, splash)
            }
            _ => unreachable!("validated Lorelai cast"),
        };
        if skip_pool {
            return;
        }
        self.entities.spawn_spell(Water {
            origin: center,
            owner,
            team,
            position,
            follows,
            start: tick + delay,
            pool,
        });
    }
}

impl crate::combat::persistent_spells::TimedSpell for Water {
    fn expired_before_step(&self, tick: u64) -> bool {
        tick >= self.start + DURATION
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
        if world.winner.is_some() {
            return false;
        }
        if let Some(id) = self.follows {
            if let Some(i) = world.index(id) {
                self.position = world.entities.position(i);
            }
            if world.state.tick >= self.start {
                self.follows = None;
            }
        }
        if world.state.tick < self.start {
            return true;
        }
        let elapsed = world.state.tick - self.start;
        let aral = world.is_aral_lane();
        let contact_time = if aral { CONTACT_DURATION } else { 1 };
        if let Pool::Fish { rank, stun } = self.pool {
            let interval = if aral { FISH_INTERVAL } else { TICK_HZ };
            if elapsed.is_multiple_of(interval) {
                self.fish_food(world, rank, stun, elapsed == 0, events);
            }
            return true;
        }
        if aral && (elapsed == 0 || !elapsed.is_multiple_of(CONTACT_INTERVAL)) {
            return true;
        }
        let Pool::Splash { speed, slow_factor } = self.pool else {
            unreachable!()
        };
        for i in 0..world.entities.len() {
            if !self.contains(world, i) {
                continue;
            }
            let tick = world.state.tick;
            let target = world.entities[i].id;
            let ally = world.entities[i].team == self.team;
            if ally {
                let s = world.entities.status_mut(i);
                s.water_speed_bonus = if s.water_speed_until > tick {
                    match (s.water_speed_bonus, speed) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    }
                } else {
                    speed
                };
                s.water_speed_until = tick + contact_time;
            } else if !world.entities.status(i).blocks_movement_impairment(tick) {
                let s = world.entities.status_mut(i);
                s.slow_from(self.owner, slow_factor, tick + contact_time, tick);
            } else {
                continue;
            }
            if aral {
                events.push(
                    HeroAbilityEvent::LorelaiSplashdownContact {
                        source: self.owner,
                        target,
                        slow_instance: (!ally).then(|| {
                            crate::ecs::world::sim_buff_instance(target, crate::SimBuffKind::Slow)
                        }),
                        duration: contact_time as f32 / TICK_HZ as f32,
                    }
                    .into(),
                );
            }
        }
        true
    }
}

impl Water {
    fn contains(&self, world: &Room<'_>, i: usize) -> bool {
        let position = world.entities.position(i);
        world.entities.hp(i) > 0.
            && matches!(world.entities[i].kind, Kind::Hero | Kind::Minion)
            && (position.x - self.position.x).abs() <= self.pool.radius()
            && position.dist(self.position) <= self.pool.radius()
            && world.layout.clear(self.position, position)
    }

    fn fish_food(
        &self,
        world: &mut Room<'_>,
        rank: usize,
        stun: u64,
        snap: bool,
        events: &mut Vec<Event>,
    ) {
        let aral = world.is_aral_lane();
        let (cp, pierce) = world.index(self.owner).map_or((0., 0.), |i| {
            (
                world.native_crystal(i),
                world.entities[i].item_stats.shield_pierce,
            )
        });
        let tick = world.tick;
        let targets = (0..world.entities.len())
            .filter(|&i| world.entities[i].team != self.team && self.contains(world, i))
            .collect::<Vec<_>>();
        if snap {
            for &i in &targets {
                world.apply_interrupting_stun(i, self.owner, self.team, tick + stun, events);
            }
        }
        // #70700..70733: all four stuns precede the four snap hits, then
        // 950 arms the same child before the first four periodic hits.
        let rules = world.state.abilities.lorelai.as_ref();
        let impact = rules.map_or_else(|| 80. + 35. * rank as f32, |r| r.impact.at(rank, cp, 0.));
        let per_second = rules.map_or_else(
            || [55., 95., 135., 175., 255.][rank],
            |r| r.per_second.at(rank, cp, 0.),
        );
        let mut damage = |raw: f32, snap| {
            for &i in &targets {
                if world.entities.hp(i) <= 0. {
                    continue;
                }
                let target = &world.entities[i];
                let factor = if aral && target.kind == Kind::Minion {
                    FISH_MINION_MULTIPLIER
                } else {
                    1.
                };
                let amount =
                    crate::items::shop::mitigated(raw * factor, target.stats.shield, pierce);
                let effect = if aral {
                    // All 23 recorded hero hits gain both directions of 62,
                    // even the initial pulse on the same tick as the snap.
                    let reveal = (target.kind == Kind::Hero).then(|| {
                        let id = world.state.next_id;
                        world.state.next_id += 2;
                        id
                    });
                    ImpactEffect::LorelaiFishFood { snap, reveal }
                } else {
                    ImpactEffect::Standard
                };
                world.hurt_with_effect(
                    self.owner,
                    self.team,
                    i,
                    amount,
                    (DamageSchool::Crystal, effect),
                    events,
                );
            }
        };
        if snap {
            damage(impact, true);
        }
        if aral || !snap {
            let interval = if aral { FISH_INTERVAL } else { TICK_HZ };
            damage(per_second * interval as f32 / TICK_HZ as f32, false);
        }
    }
}

#[cfg(test)]
mod aral_tests;

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, HeroAbilityEvent};

    use super::*;
    use crate::World;
    fn setup() -> World {
        let mut w = World::new(1, 10);
        w.entities[0].type_id = HERO;
        let mut v0 = w.entities.vitals(0);
        v0.energy = 360.;
        v0.max_energy = 360.;
        w.entities.set_vitals(0, v0);
        let mut p0 = w.entities.progression(0);
        p0.level = 7;
        p0.skill_points = 3;
        w.entities.set_progression(0, p0);
        w.entities.set_position(0, Position { x: 26., y: 0. });
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w.entities.set_position(2, Position { x: 26., y: 0. });
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            w.command(1, Command::Learn(slot)).unwrap();
        }
        w
    }
    fn cast(w: &mut World, slot: AbilitySlot, target: CastTarget) {
        w.command(1, Command::Cast { slot, target }).unwrap();
        assert!(
            w.step()
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::Cast { source: 1, .. })))
        );
    }
    #[test]
    fn delayed_fish_stuns_and_pulses_only_living_enemies_in_the_pool() {
        let mut w = setup();
        let point = w.entities.position(1);
        let starting = w.entities.hp(1);
        cast(&mut w, AbilitySlot::A, CastTarget::Point(point));
        for _ in 0..13 {
            w.step();
        }
        assert_eq!(starting, w.entities.hp(1));
        let events = w.step();
        let stuns = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == crate::SimBuffKind::Stun =>
                {
                    Some((buff.source, buff.target))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(stuns, [(1, 2)]);
        assert!(
            w.active_actor_buffs(2)
                .iter()
                .any(|buff| { buff.kind == crate::SimBuffKind::Stun && buff.source == 1 })
        );
        let snapped = w.entities.hp(1);
        assert!(snapped < starting);
        assert!(w.command(2, Command::Attack(1)).is_err());
        w.entities.set_position(1, Position { x: 36., y: 0. });
        for _ in 0..TICK_HZ {
            w.step();
        }
        assert_eq!(w.entities.hp(1), snapped);
        w.entities.set_position(1, point);
        for _ in 0..TICK_HZ {
            w.step();
        }
        assert!(w.entities.hp(1) < snapped);
        assert_eq!(w.entities.hp(0), w.entities.max_hp(0));
        while w.tick < 177 {
            w.step();
        }
        assert!(w.entities.spells::<Water>().next().is_none());
    }
    #[test]
    fn splash_affects_movement_and_its_owner_can_consume_it() {
        let mut w = setup();
        let p = Position { x: 27., y: 0. };
        cast(&mut w, AbilitySlot::B, CastTarget::Point(p));
        for _ in 0..17 {
            assert!(w.active_water().next().is_none());
            w.step();
        }
        assert!(w.active_water().next().is_none());
        w.step();
        assert!(w.active_water().next().is_some());
        assert!(w.entities.status(2).water_speed_until > w.tick);
        assert!(w.entities.status(1).generic_slow_until() > w.tick);
        assert_eq!(w.entities.status(2).haste_until, 0);
        cast(&mut w, AbilitySlot::A, CastTarget::Point(p));
        assert_eq!(w.entities.spells::<Water>().count(), 1);
        assert_eq!(
            w.entities.spells::<Water>().next().unwrap().start,
            w.tick + 14
        );
        assert!(
            matches!(w.entities.spells::<Water>().next().unwrap().pool,Pool::Fish {stun,..} if stun>10)
        );
    }
    #[test]
    fn only_a_fresh_normal_allied_wall_acquires_a_buff_instance_after_release() {
        for (target, existing, empowered, expected) in [
            (3, false, false, true),
            (1, false, false, false),
            (3, true, false, false),
            (3, false, true, false),
        ] {
            let mut w = setup();
            if existing {
                {
                    let s = w.entities.status_mut(2);
                    s.barrier = 35.;
                    s.barrier_until = 80;
                }
                w.entities.sync_shield_state(2, w.tick);
            }
            if empowered {
                let p = w.entities.position(0);
                cast(&mut w, AbilitySlot::B, CastTarget::Point(p));
                for _ in 0..18 {
                    w.step();
                }
            }
            let before = w.next_id;
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Entity(target),
                },
            )
            .unwrap();
            let events = w.step();
            let release = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::Cast {
                            slot: AbilitySlot::C,
                            ..
                        })
                    )
                })
                .unwrap();
            let applied=events.iter().position(|e|matches!(e,Event::HeroAbility(HeroAbilityEvent::WaterwallApplied{source:1,target:t,id}) if *t==target && *id==before));
            assert_eq!(applied.is_some(), expected);
            assert!(applied.is_none_or(|i| i > release));
            assert_eq!(w.next_id, before + u32::from(expected));
        }
    }

    #[test]
    fn waterwall_cleanses_absorbs_then_drops_at_the_recipients_new_position() {
        let mut w = setup();
        let slot = AbilitySlot::C;
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot,
                    target: CastTarget::Entity(2)
                }
            )
            .is_err()
        );
        let starting = w.entities.hp(2);
        let s = w.entities.status_mut(2);
        s.stun.set_unattributed(40);
        s.silence.set_unattributed(40);
        s.slow_from(2, 0.85, 40, 0);
        s.slow_from(2, 0.65, 20, 0);
        cast(&mut w, slot, CastTarget::Entity(3));
        assert_eq!(w.entities.status(2).stun.until(), 0);
        assert_eq!(w.entities.status(2).silence.until(), 0);
        assert_eq!(w.entities.status(2).active_slow_remaining(w.tick), 0);
        let mut events = vec![];
        w.hurt(2, 1, 2, 490., DamageSchool::Weapon, &mut events);
        assert!(events.is_empty());
        w.hurt(2, 1, 2, 24., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(2), starting - 14.);
        let p = Position { x: 35., y: 0. };
        w.entities.set_position(2, p);
        while w.tick < 81 {
            w.step();
        }
        assert_eq!(w.entities.spells::<Water>().next().unwrap().position, p);
        assert!(
            w.entities
                .spells::<Water>()
                .next()
                .unwrap()
                .follows
                .is_none()
        );
        assert!(w.entities.status(2).water_speed_until > w.tick);
    }
}
