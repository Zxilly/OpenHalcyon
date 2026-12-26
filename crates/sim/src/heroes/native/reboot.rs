use crate::AbilitySlot;
use crate::Actors;
use crate::Command;
use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::ProgressionEvent;
use crate::TICK_HZ;
use crate::heroes::engine::{
    HeroKitContext, KitEffectKind, marks, seconds_to_ticks, slows::AbilitySlow,
};
use halcyon_data::EntityTemplate;
use serde::Serialize;

const DURATION: u64 = 7 * TICK_HZ / 2;
const PULSE: u64 = TICK_HZ / 10;
pub(crate) const FULL: f32 = 100.;
const DRAIN: f32 = FULL / (DURATION / PULSE) as f32;

/// The one native effect still running when a view is rebuilt. A recharge
/// outlives death and keeps its original duration across rank and item changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaRebootTimer {
    Rebooting { instance: u32, remaining: f32 },
    Recharging { instance: u32, remaining: f32 },
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Detonation {
    pub release_tick: u64,
    pub barrier: f32,
    pub radius: f32,
    pub damage: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aral: Option<Termination>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Termination {
    pub midpoint: Option<u64>,
    pub slow: f32,
    pub startup: u64,
}

/// A committed blast has its own lifetime. Reboot clears the caster's
/// statuses, including the charging barrier, while this effect survives.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Explosion {
    source: u32,
    impact: u64,
    radius: f32,
    damage: f32,
}

impl Explosion {
    pub(crate) fn advance(self, ctx: &mut HeroKitContext<'_, '_>, center: crate::Position) -> bool {
        if ctx.tick < self.impact {
            return true;
        }
        self.resolve(ctx, center);
        false
    }

    fn resolve(self, ctx: &mut HeroKitContext<'_, '_>, center: crate::Position) -> bool {
        for target in ctx.enemies_in_radius(center, self.radius, false) {
            ctx.deal_damage(target, self.damage, crate::DamageSchool::Crystal, 0., false);
        }
        // 00 #88965..89005. A lethal hit during startup already consumed
        // the passive. The delayed blast must not destroy that reboot.
        if ctx.room.is_aral_lane() {
            ctx.events.push(
                HeroAbilityEvent::AlphaExplosionResolved {
                    source: ctx.caster_id(),
                }
                .into(),
            );
            if !ctx.room.alpha_reboot_ready(ctx.caster_id()) {
                return false;
            }
        }
        ctx.room
            .try_alpha_reboot(ctx.caster, self.source, ctx.events)
    }
}

impl crate::Room<'_> {
    /// The passive and Termination Protocol share the same transition.
    /// Both Core Overload instances end at reboot (c65272bb 53.826 and
    /// ARAL 00 #88967..69), even though the actor still has positive HP.
    pub(crate) fn try_alpha_reboot(
        &mut self,
        index: usize,
        source: u32,
        events: &mut Vec<Event>,
    ) -> bool {
        let tick = self.tick;
        if !on_lethal(
            &mut self.entities,
            index,
            source,
            tick,
            &mut self.state.next_id,
            events,
        ) {
            return false;
        }
        self.flush_pending_energy_and_clear_regen(index, events);
        let mut ctx = HeroKitContext::new(self, events, index);
        ctx.consume_mark(index, marks::CORE_OVERLOAD);
        ctx.consume_mark(index, marks::CORE_OVERLOAD_COST);
        ctx.consume_mark(index, marks::ALPHA_TERMINATION_SPEED);
        self.entities.sync_shield_state(index, tick);
        true
    }

    /// (Change in base capacity, new full pool) for one Alpha level event.
    /// One XP award can cross several levels before events are published.
    pub fn alpha_reboot_level(&self, actor_id: u32, level: u8) -> Option<(f32, f32)> {
        let index = self.index(actor_id)?;
        let actor = &self.entities[index];
        if actor.kind != Kind::Hero
            || actor.type_id != EntityTemplate::Alpha.as_raw()
            || !(2..=12).contains(&level)
        {
            return None;
        }
        let base = base_reboot_hp(level);
        Some((
            base - base_reboot_hp(level - 1),
            base + bonus_reboot_hp(&self.entities, index),
        ))
    }

    /// The active Termination Protocol barrier has its own lifetime, independent
    /// of any other barrier or the passive reboot that can follow it.
    pub fn alpha_detonation_deadline(&self, actor_id: u32) -> Option<u64> {
        let index = self.index(actor_id)?;
        Some(self.entities.status(index).alpha_detonation?.release_tick)
    }

    pub fn alpha_reboot_timer(&self, actor_id: u32) -> Option<AlphaRebootTimer> {
        let phase = self.entities.reboot(self.index(actor_id)?)?;
        let remaining =
            |until: u64| (until > self.tick).then(|| (until - self.tick) as f32 / TICK_HZ as f32);
        Some(match phase {
            Phase::Rebooting { instance, until } => AlphaRebootTimer::Rebooting {
                instance,
                remaining: remaining(until)?,
            },
            Phase::Recharging { reason, until, .. } => AlphaRebootTimer::Recharging {
                instance: match reason {
                    Recharge::Destroyed(id) | Recharge::Recovered(id) => id,
                },
                remaining: remaining(until)?,
            },
        })
    }

    /// The failed reboot starts its own timed effect immediately after
    /// the kill. A later death while recharging must not restart it.
    pub fn alpha_failed_reboot(&self, actor_id: u32) -> Option<(u32, f32)> {
        let i = self.index(actor_id)?;
        let Phase::Recharging {
            started,
            until,
            reason: Recharge::Destroyed(instance),
        } = self.entities.reboot(i)?
        else {
            return None;
        };
        (started == self.tick).then(|| (instance, (until - started) as f32 / TICK_HZ as f32))
    }

    pub(crate) fn detonate_alpha(
        &mut self,
        index: usize,
        source: u32,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(mut detonation) = self.entities.status(index).alpha_detonation else {
            return false;
        };
        if self.tick < detonation.release_tick && detonation.barrier > 0. {
            if let Some(aral) = &mut detonation.aral
                && aral.midpoint.is_some_and(|tick| self.tick >= tick)
            {
                aral.midpoint = None;
                let slow = aral.slow;
                let duration = (detonation.release_tick - self.tick) as f32 / TICK_HZ as f32;
                self.entities.status_mut(index).alpha_detonation = Some(detonation);
                AbilitySlow::Termination.apply(
                    &mut HeroKitContext::new(self, events, index),
                    index,
                    slow,
                    duration,
                );
            }
            return false;
        }
        self.entities.status_mut(index).alpha_detonation = None;
        self.entities.sync_shield_state(index, self.tick);
        events.push(
            HeroAbilityEvent::AlphaSelfDestruct {
                source: self.entities[index].id,
            }
            .into(),
        );
        let mut ctx = HeroKitContext::new(self, events, index);
        let center = ctx.caster_pos();
        let blast = Explosion {
            source,
            impact: ctx.tick + detonation.aral.map_or(0, |aral| aral.startup),
            radius: detonation.radius,
            damage: detonation.damage,
        };
        if blast.impact > ctx.tick {
            // ARAL 00 #88857 plays the explosion. #88997 damages its
            // victim 503 ms later, matching the native Explosion Startup.
            ctx.spawn_effect(KitEffectKind::AlphaExplosion(blast), center, center);
            false
        } else {
            blast.resolve(&mut ctx, center)
        }
    }
}

// The perk recharges on C's native curve even before the first point in C.
fn cooldown(actors: &Actors<'_>, index: usize) -> f32 {
    const RECHARGE: [f32; 5] = crate::heroes::kits::native_cd("Ability__Alpha__C").ranks;
    let rank = actors.ability_ranks(index)[AbilitySlot::C.idx()];
    let base = RECHARGE[usize::from(rank.clamp(1, 3) - 1)];
    crate::combat::apply_linear_cdr(base, actors[index].item_stats.cooldown)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Recharge {
    Recovered(u32),
    Destroyed(u32),
}

impl Recharge {
    // Keep historical simulation digests. A successful recovery's reserved
    // instance is only used by presentation after the recovery event.
    fn serialize_digest<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Recovered(_) => serializer.serialize_none(),
            Self::Destroyed(instance) => serializer.serialize_some(instance),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum Phase {
    Rebooting {
        until: u64,
        instance: u32,
    },
    Recharging {
        started: u64,
        until: u64,
        #[serde(
            rename = "failed_instance",
            serialize_with = "Recharge::serialize_digest"
        )]
        reason: Recharge,
    },
}

impl Phase {
    fn recharge(tick: u64, seconds: f32, reason: Recharge) -> Self {
        Self::Recharging {
            started: tick,
            until: tick + seconds_to_ticks(seconds),
            reason,
        }
    }

    /// Resource 3 is distinct from the reboot body's life. Keep the
    /// original deadline even if equipment or C rank changes mid-charge.
    pub(crate) fn meter(self, tick: u64) -> f32 {
        match self {
            Self::Rebooting { until, .. } => {
                let elapsed = DURATION.saturating_sub(until.saturating_sub(tick));
                (FULL - DRAIN * (elapsed / PULSE) as f32).max(0.)
            }
            Self::Recharging { started, until, .. } => {
                if tick >= until {
                    return FULL;
                }
                let elapsed = tick.saturating_sub(started) / PULSE * PULSE;
                FULL * elapsed as f32 / (until - started) as f32
            }
        }
    }

    /// ff8a37e1 #11807..12550 and #12592..31400. The recovery event
    /// owns the zero SET between the debit series and the recharge series.
    pub(crate) fn pulse(self, id: u32, tick: u64, events: &mut Vec<Event>) {
        let current = self.meter(tick);
        let previous = self.meter(tick.saturating_sub(1));
        if current == previous {
            return;
        }
        let delta = match self {
            Self::Rebooting { until, .. } if tick >= until => return,
            Self::Rebooting { .. } => -DRAIN,
            Self::Recharging { .. } => current - previous,
        };
        events.push(
            ProgressionEvent::SecondaryResource {
                origin: crate::SecondaryOrigin::Effect,
                id,
                current,
                max: FULL,
                delta,
            }
            .into(),
        );
    }
}

pub(crate) fn max_reboot_hp(actors: &Actors<'_>, index: usize) -> f32 {
    base_reboot_hp(actors.level(index)) + bonus_reboot_hp(actors, index)
}

fn base_reboot_hp(level: u8) -> f32 {
    // Round the whole interpolation once. Rounding the growth term first
    // changes the observed 041D at levels 6, 10 and 11 (ff8a37e1).
    (600. + 2000. * f64::from(level.clamp(1, 12) - 1) / 11.) as f32
}

fn bonus_reboot_hp(actors: &Actors<'_>, index: usize) -> f32 {
    let level = f32::from(actors.level(index).clamp(1, 12) - 1);
    let max_energy = actors.max_energy(index);
    let actor = &actors[index];
    let base_energy = actor.stats.energy + level * actor.stats.growth.energy;
    0.65 * (max_energy - base_energy).max(0.)
}

fn on_lethal(
    actors: &mut Actors<'_>,
    index: usize,
    source: u32,
    tick: u64,
    next_id: &mut u32,
    events: &mut Vec<Event>,
) -> bool {
    let actor = &actors[index];
    if actor.type_id != EntityTemplate::Alpha.as_raw() || actor.kind != Kind::Hero {
        return false;
    }
    let cooldown_seconds = cooldown(actors, index);
    match actors.reboot(index) {
        Some(Phase::Rebooting { instance, .. }) => {
            actors.set_reboot(
                index,
                Some(Phase::recharge(
                    tick,
                    cooldown_seconds,
                    Recharge::Destroyed(instance + 1),
                )),
            );
            return false;
        }
        Some(Phase::Recharging { until, .. }) if tick < until => return false,
        _ => {}
    }
    let actor_id = actors[index].id;
    actors.set_hp_accounted(
        index,
        max_reboot_hp(actors, index),
        crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
    );
    actors.set_order(index, Command::Stop);
    {
        let ability = actors.ability_runtime_mut(index);
        ability.cast = None;
        ability.status = Default::default();
    }
    actors.combat_clock_mut(index).winding = None;
    let instance = *next_id;
    // The reboot and its following cooldown are separate native instances.
    *next_id += 2;
    actors.set_reboot(
        index,
        Some(Phase::Rebooting {
            until: tick + DURATION,
            instance,
        }),
    );
    events.push(
        HeroAbilityEvent::RebootStarted {
            actor: actor_id,
            source,
            instance,
            cooldown_seconds,
        }
        .into(),
    );
    true
}

pub(crate) fn advance(
    actors: &mut Actors<'_>,
    index: usize,
    tick: u64,
    events: &mut Vec<Event>,
) -> bool {
    match actors.reboot(index) {
        Some(Phase::Rebooting { until, instance }) if tick >= until => {
            let cooldown_seconds = cooldown(actors, index);
            let hp = actors.max_hp(index) * 0.4;
            let actor_id = actors[index].id;
            actors.set_hp_accounted(
                index,
                hp,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
            actors.set_reboot(
                index,
                Some(Phase::recharge(
                    tick,
                    cooldown_seconds,
                    Recharge::Recovered(instance + 1),
                )),
            );
            let cd = actors.cooldown_mut(index);
            cd[AbilitySlot::A.idx()] = tick;
            cd[AbilitySlot::B.idx()] = tick;
            events.push(
                HeroAbilityEvent::RebootRecovered {
                    actor: actor_id,
                    instance: instance + 1,
                    cooldown_seconds,
                    hp,
                }
                .into(),
            );
            true
        }
        Some(Phase::Rebooting { .. }) => true,
        Some(Phase::Recharging { until, .. }) if tick >= until => {
            actors.set_reboot(index, None);
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod termination_tests;

#[cfg(test)]
mod tests {
    use crate::{HeroAbilityEvent, LifecycleEvent};

    use super::*;

    use crate::World;
    use crate::ecs::score::DamageSchool;
    #[test]
    fn recharge_uses_the_last_learned_c_rank_or_rank_one() {
        let mut world = World::new(11, 6);
        for (rank, seconds) in [(0, 85.), (1, 85.), (2, 75.), (3, 65.)] {
            world.entities.set_ability_ranks(0, [1, 1, rank]);
            assert_eq!(cooldown(&world.entities, 0), seconds);
        }
    }

    #[test]
    fn aral_reboot_drains_and_recharges_against_a_frozen_deadline() {
        let mut world = World::new(11, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = EntityTemplate::Alpha.as_raw();
        world.entities.set_level(0, 6);
        world.entities.set_ability_ranks(0, [1, 3, 1]);
        world.tick = 11;
        let mut events = Vec::new();
        assert_eq!(world.actor_secondary_resource(1), Some((100., 100.)));
        let mut next_id = 2000;
        assert!(on_lethal(
            &mut world.entities,
            0,
            4,
            11,
            &mut next_id,
            &mut events
        ));
        let mut debits = 0;
        let mut sets = 0;
        for elapsed in 1..=DURATION + 85 * TICK_HZ {
            let tick = 11 + elapsed;
            world.tick = tick;
            if elapsed == DURATION + 7 {
                world.entities.set_ability_ranks(0, [1, 3, 2]);
                world.entities[0].item_stats.cooldown = 0.2;
                world.entities.set_hp(0, 0.);
            }
            if elapsed == DURATION + 205 {
                world.entities.set_hp(0, 400.);
            }
            let phase = world.entities.reboot(0).unwrap();
            events.clear();
            phase.pulse(1, tick, &mut events);
            advance(&mut world.entities, 0, tick, &mut events);
            let (snapshot, cap) = world.actor_secondary_resource(1).unwrap();
            assert_eq!(cap, 100.);
            for event in &events {
                match *event {
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        current,
                        delta,
                        ..
                    }) => {
                        assert!(elapsed.is_multiple_of(2));
                        assert_eq!(current, snapshot);
                        if elapsed < DURATION {
                            assert_eq!(delta.to_bits(), 0xc036_db6e);
                            debits += 1;
                        } else {
                            assert!(delta > 0.);
                            sets += 1;
                            assert!((current - 100. * sets as f32 / 850.).abs() < 0.0001);
                        }
                    }
                    Event::HeroAbility(HeroAbilityEvent::RebootRecovered {
                        cooldown_seconds: 85.,
                        ..
                    }) => {
                        assert_eq!((elapsed, snapshot), (DURATION, 0.));
                    }
                    _ => panic!("unexpected event {event:?}"),
                }
            }
        }
        assert_eq!((debits, sets), (34, 850));
        assert!(world.entities.reboot(0).is_none());
        assert_eq!(world.actor_secondary_resource(1), Some((100., 100.)));
        // Level two + 10% CDR = 67.5 seconds, not 67.
        let phase = Phase::recharge(90, 67.5, Recharge::Recovered(2001));
        assert!(phase.meter(1439) < FULL);
        assert_eq!(phase.meter(1440), FULL);
    }

    #[test]
    fn termination_protocol_detonates_at_current_position_on_timer_or_broken_shield() {
        use crate::{CastTarget, CombatEvent, Position};

        let data = halcyon_data::GameData::builtin();
        for early in [false, true] {
            let mut world = World::from_data(137, 2, data).unwrap();
            world.assign_teams(&[0, 1]).unwrap();
            world.enable_builtin_hero_kits();
            world.select_hero(0, "Alpha", data).unwrap();
            let actor = world.entities[0].id;
            let enemy = world.entities[1].id;
            for i in 0..2 {
                world.entities[i].bot = false;
            }
            world.entities.set_level(0, 6);
            world.entities.set_skill_points(0, 1);
            world.entities.set_position(0, Position { x: 24., y: 0. });
            world.entities.set_position(1, Position { x: 31., y: 0. });
            world.entities.status_mut(0).barrier = 50.;
            world.entities.status_mut(0).barrier_until = 100;
            world
                .command(actor, Command::Learn(AbilitySlot::C))
                .unwrap();
            world
                .command(
                    actor,
                    Command::Cast {
                        slot: AbilitySlot::C,
                        target: CastTarget::SelfCast,
                    },
                )
                .unwrap();
            for _ in 0..10 {
                world.step();
                if world.entities.status(0).alpha_detonation.is_some() {
                    break;
                }
            }
            let pending = world.entities.status(0).alpha_detonation.unwrap();
            assert_eq!(pending.barrier, 400.);
            assert_eq!(pending.release_tick, world.tick + 60);
            assert_eq!(world.entities.shield_state(0).barrier, 450.);
            world.entities.set_position(0, Position { x: 30., y: 0. });
            let mut events = Vec::new();
            if early {
                world.hurt(enemy, 1, 0, 449., DamageSchool::True, &mut events);
                assert!(world.entities.hp(0) > 0.);
                assert_eq!(world.entities.shield_state(0).barrier, 1.);
                assert!(!world.entities.is_rebooting(0));
                world.hurt(enemy, 1, 0, 1., DamageSchool::True, &mut events);
                assert!(world.tick < pending.release_tick);
            } else {
                while world.tick + 1 < pending.release_tick {
                    world.step();
                    assert!(!world.entities.is_rebooting(0));
                }
                events = world.step();
                assert_eq!(world.tick, pending.release_tick);
            }
            let blast = events.iter().position(|e| matches!(e,
                Event::Combat(CombatEvent::Damage { source, target, amount, .. }) if *source == actor && *target == enemy && *amount > 0.)).unwrap();
            let reboot = events.iter().position(|e| matches!(e,
                Event::HeroAbility(HeroAbilityEvent::RebootStarted { actor: owner, .. }) if *owner == actor)).unwrap();
            assert!(blast < reboot);
            assert!(world.entities.is_rebooting(0));
            assert!(world.entities.status(0).alpha_detonation.is_none());
            assert_eq!(world.entities.shield_state(0).barrier, 0.);
        }
    }

    #[test]
    fn rise_level_gain_fills_the_alternate_pool_during_recharge() {
        let mut world = World::new(11, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities[0].type_id = EntityTemplate::Alpha.as_raw();
        world.entities.set_reboot(
            0,
            Some(Phase::Recharging {
                started: 56 * TICK_HZ,
                until: 141 * TICK_HZ,
                reason: Recharge::Recovered(2001),
            }),
        );
        world.tick = 100 * TICK_HZ;
        assert_eq!(world.actor_alt_hp(1), Some((0., 600.)));
        world.entities.set_level(0, 2);
        let second = f32::from_bits(0x4443_745d);
        for seconds in [110, 120, 130] {
            world.tick = seconds * TICK_HZ;
            assert_eq!(world.actor_alt_hp(1), Some((second, second)));
        }
    }

    #[test]
    fn lethal_hit_opens_a_targetable_reboot_then_recovers_or_dies_once() {
        for (aral, destroyed) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut world = if aral {
                World::new(42, 6)
            } else {
                World::from_data(42, 10, halcyon_data::GameData::builtin()).unwrap()
            };
            if aral {
                world.use_six_human_roster().unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
                world.enable_builtin_hero_kits();
            }
            let enemy = world
                .entities
                .iter()
                .find(|actor| actor.kind == Kind::Hero && actor.team == 1)
                .unwrap()
                .id;
            world.entities[0].type_id = EntityTemplate::Alpha.as_raw();
            world.entities.set_level(0, 12);
            let max_energy =
                world.entities[0].stats.energy + 11. * world.entities[0].stats.growth.energy + 100.;
            let mut vitals = world.entities.vitals(0);
            vitals.max_energy = max_energy;
            vitals.hp = 1.;
            world.entities.set_vitals(0, vitals);
            let mut ranks = world.entities.ability_ranks(0);
            ranks[2] = 2;
            world.entities.set_ability_ranks(0, ranks);
            let hp = vitals.max_hp;
            let mut events = Vec::new();
            world.hurt(enemy, 1, 0, 20., DamageSchool::True, &mut events);
            assert!(matches!(
                events.last(),
                Some(Event::HeroAbility(HeroAbilityEvent::RebootStarted {
                    actor: 1,
                    cooldown_seconds: 75.,
                    ..
                }))
            ));
            assert_eq!(world.entities.hp(0), 2665.);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { .. })))
            );
            assert!(world.command(1, Command::Attack(enemy)).is_err());
            if destroyed {
                world.hurt(enemy, 1, 0, 3000., DamageSchool::True, &mut events);
                assert_eq!(world.entities.hp(0), 0.);
                let Some((_, 75.)) = world.alpha_failed_reboot(1) else {
                    panic!("second lethal hit did not start the cooldown");
                };
                world.tick += 1;
                assert_eq!(world.alpha_failed_reboot(1), None);
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(
                            e,
                            Event::Lifecycle(LifecycleEvent::Death { id: 1, .. })
                        ))
                        .count(),
                    1
                );
                assert!(!advance(&mut world.entities, 0, DURATION, &mut events));
            } else {
                assert!(advance(&mut world.entities, 0, DURATION - 1, &mut events));
                assert!(world.entities.is_rebooting(0));
                assert!(advance(&mut world.entities, 0, DURATION, &mut events));
                assert!(matches!(
                    events.last(),
                    Some(Event::HeroAbility(HeroAbilityEvent::RebootRecovered {
                        actor: 1,
                        cooldown_seconds: 75.,
                        ..
                    }))
                ));
                assert_eq!(world.entities.hp(0), hp * 0.4);
                world.tick = DURATION + 1;
                world.hurt(enemy, 1, 0, hp, DamageSchool::True, &mut events);
                assert_eq!(world.entities.hp(0), 0.);
            }
        }
    }
}
