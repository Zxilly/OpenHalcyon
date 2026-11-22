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

// Alpha's native perk parameters are separate from her A/B/C ability tables.
fn cooldown(actors: &Actors<'_>, index: usize) -> f32 {
    match actors.ability_ranks(index)[AbilitySlot::C.idx()] {
        0 | 1 => 85.,
        2 => 75.,
        _ => 65.,
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum Phase {
    Rebooting { until: u64, instance: u32 },
    Recharging { until: u64 },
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
    let actor_id = {
        let level = f32::from(actors.level(index).clamp(1, 12) - 1);
        let max_energy = actors.max_energy(index);
        let actor = &actors[index];
        let base_energy = actor.stats.energy + level * actor.stats.growth.energy;
        let id = actor.id;
        let hp = 600. + 2000. * level / 11. + 0.65 * (max_energy - base_energy).max(0.);
        actors.set_hp(index, hp);
        actors.set_order(index, Command::Stop);
        id
    };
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
