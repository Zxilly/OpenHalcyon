use crate::AbilitySlot;
use crate::Actors;
use crate::Command;
use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::TICK_HZ;
use halcyon_data::EntityTemplate;
use serde::Serialize;

const DURATION: u64 = 7 * TICK_HZ / 2;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Detonation {
    pub release_tick: u64,
    pub barrier: f32,
    pub radius: f32,
    pub damage: f32,
}

impl crate::Room<'_> {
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

    pub(crate) fn detonate_alpha(
        &mut self,
        index: usize,
        source: u32,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(detonation) = self.entities.status(index).alpha_detonation else {
            return false;
        };
        if self.tick < detonation.release_tick && detonation.barrier > 0. {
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
        {
            let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, index);
            for target in ctx.enemies_in_radius(ctx.caster_pos(), detonation.radius, false) {
                ctx.deal_damage(
                    target,
                    detonation.damage,
                    crate::DamageSchool::Crystal,
                    0.,
                    false,
                );
            }
        }
        let rebooting = on_lethal(
            &mut self.entities,
            index,
            source,
            self.state.tick,
            &mut self.state.next_id,
            events,
        );
        self.entities.sync_shield_state(index, self.tick);
        rebooting
    }
}

// Alpha's native perk parameters are separate from her A/B/C ability tables.
fn cooldown(actors: &Actors<'_>, index: usize) -> f32 {
    let base = match actors.ability_ranks(index)[AbilitySlot::C.idx()] {
        0 | 1 => 85.,
        2 => 75.,
        _ => 65.,
    };
    crate::combat::apply_linear_cdr(base, actors[index].item_stats.cooldown)
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum Phase {
    Rebooting { until: u64, instance: u32 },
    Recharging { until: u64 },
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

pub(crate) fn on_lethal(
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
        Some(Phase::Rebooting { .. }) => {
            actors.set_reboot(
                index,
                Some(Phase::Recharging {
                    until: tick + cooldown_seconds as u64 * TICK_HZ,
                }),
            );
            return false;
        }
        Some(Phase::Recharging { until }) if tick < until => return false,
        _ => {}
    }
    let actor_id = actors[index].id;
    actors.set_hp(index, max_reboot_hp(actors, index));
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
            actors.set_hp(index, hp);
            actors.set_reboot(
                index,
                Some(Phase::Recharging {
                    until: tick + cooldown_seconds as u64 * TICK_HZ,
                }),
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
        Some(Phase::Recharging { until }) if tick >= until => {
            actors.set_reboot(index, None);
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::{HeroAbilityEvent, LifecycleEvent};

    use super::*;

    use crate::World;
    use crate::ecs::score::DamageSchool;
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
                until: 141 * TICK_HZ,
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
