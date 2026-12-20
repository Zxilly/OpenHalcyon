//! Controlled variations of ARAL 08. The recording does not vary bonus
//! weapon power or change the defender's immunity during card flight.
use super::*;
use crate::{CombatEvent, Event, Position, ProjectileId, SimBuffKind, World};
use halcyon_data::GameData;

fn lane() -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(8, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Gwen", data).unwrap();
    world.select_hero(1, "Idris", data).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.tick = 30 * TICK_HZ;
    world.entities.set_position(0, Position { x: 0., y: 4. });
    world.entities.set_position(1, Position { x: 8., y: 4. });
    world.entities[1].stats.armor = 0.;
    world.entities[1].stats.shield = 0.;
    world.entities[0].item_stats.bonus_weapon = 100.;
    world.entities[0].stats.weapon += 100.;
    world.entities[0].item_stats.crystal = 80.;
    world
}

fn release(world: &mut World, slot: AbilitySlot) -> Vec<Event> {
    let mut events = Vec::new();
    let target = CastTarget::Point(world.entities.position(1));
    world
        .kit_execute_release(0, slot, 1, target, &mut events)
        .unwrap();
    events
}

fn hits(events: &[Event], expected: Option<ProjectileId>) -> Vec<(ImpactEffect, f32)> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 2,
                effect,
                amount,
                projectile,
                ..
            }) => {
                assert_eq!(projectile, expected);
                Some((effect, amount))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn skedaddle_retains_the_timed_boost_in_scenes_without_the_controller() {
    let data = GameData::builtin();
    let mut world = World::from_data(8, 2, data).unwrap();
    world.select_hero(0, "Gwen", data).unwrap();
    world.enable_builtin_hero_kits();
    world.entities.set_ability_ranks(0, [1, 1, 0]);
    world.tick_hero_kits(&mut Vec::new());
    assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 0.6);
    assert!(
        world
            .active_actor_buffs(1)
            .iter()
            .any(|buff| buff.kind == SimBuffKind::MoveSpeedBoost
                && buff.remaining_seconds == 3. / TICK_HZ as f32)
    );
}

#[test]
fn skedaddle_travel_only_projects_independent_speed_grants() {
    use crate::heroes::engine::BuffStatKind;

    let mut world = lane();
    let initial = world.actor_move_speed_snapshot(0).flat_bonus;
    world.learn(0, AbilitySlot::B).unwrap();
    let speed = |world: &World| {
        world
            .active_actor_buffs(1)
            .into_iter()
            .find(|buff| buff.kind == SimBuffKind::MoveSpeedBoost)
            .map(|buff| buff.remaining_seconds)
    };
    for tick in 0..3 * TICK_HZ {
        let expected = 0.2 * (1 + tick / TICK_HZ) as f32;
        assert_eq!(world.aral_gwen_travel_speed(1), Some(expected));
        assert_eq!(
            world.actor_move_speed_snapshot(0).flat_bonus,
            initial + expected
        );
        assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 0.);
        assert_eq!(speed(&world), None);
        if tick == 7 {
            world.learn(0, AbilitySlot::B).unwrap();
        }
        world.step();
    }
    // Even an external boost with the same three-tick lifetime gets
    // its own visible timer, independent of the passive's refresh.
    HeroKitContext::new(&mut world, &mut Vec::new(), 2).add_buff_ticks(
        0,
        BuffStatKind::MoveSpeedFlat,
        1.25,
        3,
    );
    for remaining in (1..=3).rev() {
        assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 1.25);
        assert_eq!(
            world.actor_move_speed_snapshot(0).flat_bonus,
            initial + 0.6 + 1.25
        );
        assert_eq!(speed(&world), Some(remaining as f32 / TICK_HZ as f32));
        world.step();
    }
    assert_eq!(speed(&world), None);
    assert_eq!(world.actor_move_speed_snapshot(0).flat_bonus, initial + 0.6);
}

fn changes(events: &[Event]) -> Vec<f32> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Progression(crate::ProgressionEvent::TravelSpeedChanged { id: 1, delta }) => {
                Some(*delta)
            }
            _ => None,
        })
        .collect()
}

fn incoming(world: &mut World, src: u32, amount: f32) -> Vec<f32> {
    let mut events = Vec::new();
    world.hurt(src, 1, 0, amount, DamageSchool::True, &mut events);
    let at = events
        .iter()
        .position(|event| matches!(event, Event::Combat(CombatEvent::Damage { target: 1, .. })))
        .unwrap();
    assert!(changes(&events[at..]).is_empty());
    changes(&events[..at])
}

#[test]
fn skedaddle_recovery_tracks_hero_hits_and_its_original_second_phase_while_dead() {
    let mut world = lane();
    world.tick += 4;
    world.learn(0, AbilitySlot::B).unwrap();
    let start = world.tick;
    for _ in 0..2 * TICK_HZ + 2 {
        world.step();
    }
    assert_eq!(incoming(&mut world, 2, 10.), [-0.5, -0.6]);
    for _ in 0..TICK_HZ {
        world.step();
    }
    // The lethal follow-up extends the delay without another removal.
    assert!(incoming(&mut world, 2, 10_000.).is_empty());
    assert_eq!(world.entities.hp(0), 0.);
    let mut gains = Vec::new();
    while world.tick < start + 12 * TICK_HZ {
        let events = world.step();
        assert_eq!(world.entities.hp(0), 0.);
        for delta in changes(&events) {
            if delta == 0.2 {
                gains.push(world.tick - start);
            }
        }
    }
    assert_eq!(gains, [9 * TICK_HZ, 10 * TICK_HZ, 11 * TICK_HZ]);
    assert_eq!(world.aral_gwen_travel_speed(1), Some(0.6));
}

#[test]
fn a_tower_hit_while_both_bonuses_are_zero_delays_only_item_travel() {
    // ARAL 08 #7436..9618. The last hero hit and the tower hit are
    // about 0.65 and 3.13 seconds after the first hero hit. Choose the
    // quarter-second phase separation seen in the recovery packets.
    let mut world = lane();
    let tower = world
        .entities
        .iter()
        .find(|e| e.kind == Kind::Tower && e.team == 1)
        .unwrap()
        .id;
    world.tick += 3 * TICK_HZ / 4;
    world.learn(0, AbilitySlot::B).unwrap();
    for _ in 0..2 * TICK_HZ {
        world.step();
    }
    assert_eq!(incoming(&mut world, 2, 10.), [-0.5, -0.6]);
    let mut recovered = Vec::new();
    for elapsed in 1..=11 * TICK_HZ {
        for gain in changes(&world.step()) {
            recovered.push((elapsed, gain));
        }
        match elapsed {
            13 => assert!(incoming(&mut world, 2, 10.).is_empty()), // #7734
            63 => assert!(incoming(&mut world, tower, 10.).is_empty()), // #8366
            _ => {}
        }
    }
    assert_eq!(
        recovered,
        [
            (6 * TICK_HZ, 0.2),
            (7 * TICK_HZ, 0.2),
            (8 * TICK_HZ, 0.2),
            (9 * TICK_HZ - TICK_HZ / 4, 1. / 6.),
            (10 * TICK_HZ - TICK_HZ / 4, 1. / 6.),
            (11 * TICK_HZ - TICK_HZ / 4, 1. / 6.),
        ]
    );
}

#[test]
fn skedaddle_tower_and_partial_recoveries_use_independent_counters() {
    let mut world = lane();
    let tower = world
        .entities
        .iter()
        .find(|e| e.kind == Kind::Tower && e.team == 1)
        .unwrap()
        .id;
    world.tick += 15;
    world.learn(0, AbilitySlot::B).unwrap();
    let start = world.tick;
    while world.tick < start + 2 * TICK_HZ {
        world.step();
    }
    assert_eq!(incoming(&mut world, tower, 10.), [-0.5]);
    assert_eq!(world.aral_gwen_travel_speed(1), Some(0.6));
    while world.tick < start + 8 * TICK_HZ + 1 {
        world.step();
    }
    assert_eq!(incoming(&mut world, 2, 10.), [-1. / 6., -0.6]);
    let mut recovery = Vec::new();
    while world.tick < start + 15 * TICK_HZ + 1 {
        recovery.extend(changes(&world.step()));
    }
    assert_eq!(recovery, [1. / 6., 0.2, 1. / 6., 0.2]);
    assert_eq!(incoming(&mut world, 2, 10.), [-1. / 3., -0.4]);
}

#[test]
fn buckshot_scales_only_the_weapon_component_with_bonus_weapon_power() {
    let mut world = lane();
    let events = release(&mut world, AbilitySlot::A);
    assert_eq!(
        hits(&events, None),
        [
            (ImpactEffect::GwenWeapon, 125.),
            (ImpactEffect::GwenCrystal, 160.)
        ]
    );
    assert!(
        world
            .active_actor_buffs(2)
            .iter()
            .any(|b| b.kind == SimBuffKind::GwenBuckshotSlow)
    );
}

#[test]
fn aces_high_keeps_release_damage_and_checks_control_immunity_on_arrival() {
    for immune in [false, true] {
        let mut world = lane();
        let release = release(&mut world, AbilitySlot::C);
        let id = release
            .iter()
            .find_map(|ev| match ev {
                Event::Combat(CombatEvent::ProjectileSpawned {
                    projectile,
                    def_override: Some(ProjectileDefinition::GwenAcesHigh),
                    ..
                }) => Some(*projectile),
                _ => None,
            })
            .unwrap();
        world.entities[0].item_stats.crystal = 0.;
        world.entities[0].item_stats.bonus_weapon = 0.;
        world.entities[0].stats.weapon -= 100.;
        if immune {
            HeroKitContext::new(&mut world, &mut Vec::new(), 1).set_unstoppable(1, 1.);
        }
        let events = (0..TICK_HZ).flat_map(|_| world.step()).collect::<Vec<_>>();
        assert_eq!(
            hits(&events, Some(id)),
            [
                (ImpactEffect::GwenWeapon, 400.),
                (ImpactEffect::GwenCrystal, 200.)
            ]
        );
        let stuns = events
            .iter()
            .enumerate()
            .filter_map(|(n, event)| match event {
                Event::Combat(CombatEvent::BuffApplied { buff, projectile })
                    if buff.kind == SimBuffKind::Stun && buff.target == 2 =>
                {
                    assert_eq!(*projectile, Some(id));
                    assert_eq!(buff.source, 1);
                    Some(n)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let end = events.iter().position(|ev| matches!(ev, Event::Combat(CombatEvent::ProjectileEnded { projectile, target:Some(2), .. }) if *projectile == id)).unwrap();
        if immune {
            assert!(stuns.is_empty());
        } else {
            let damage = events
                .iter()
                .position(|ev| {
                    matches!(
                        ev,
                        Event::Combat(CombatEvent::Damage {
                            effect: ImpactEffect::GwenCrystal,
                            ..
                        })
                    )
                })
                .unwrap();
            assert_eq!(stuns.len(), 1);
            assert!(damage < stuns[0] && stuns[0] < end);
        }
    }
}
