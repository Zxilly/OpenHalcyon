use super::super::{
    kit_spec_by_hero_id,
    tests::{prepare_hero_matchup, step_ticks},
};
use crate::combat::{AbilitySlot, CastTarget};
use crate::heroes::engine::HeroKitContext;
use crate::{CombatEvent, Event, Kind, Position, World};
use halcyon_data::GameData;

mod rally;

fn inara_aral_world() -> crate::World {
    let data = GameData::builtin();
    let mut world = World::from_data(440, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Inara", data).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world
}

#[test]
fn dance_talent_sends_the_heal_before_the_kill_even_at_full_health() {
    use crate::{HeroAbilityEvent, ImpactEffect, LifecycleEvent, SimBuffKind, TICK_HZ};
    use halcyon_data::EntityTemplate;
    use std::num::NonZeroU8;
    let mut w = inara_aral_world();
    w.tick = 30 * TICK_HZ;
    let level = NonZeroU8::new(20).unwrap();
    w.set_named_talent(
        1,
        Some(("Talent_Inara_TalentA", level)),
        GameData::builtin(),
    )
    .unwrap();
    w.entities[0].item_stats.crystal = 30.;
    let pos = Position { x: -5.78, y: 5.56 };
    w.entities.set_position(0, pos);
    w.entities.set_position(1, pos);
    let lane = crate::ecs::world::Stats::new(EntityTemplate::TankMinion, 1000., 0., 0., 0., 0.);
    let enemy = w.spawn_with_stats(1, Kind::Minion, lane, pos, false);
    let ally = w.spawn_with_stats(0, Kind::Minion, lane, pos, false);
    let out = w.spawn_with_stats(
        0,
        Kind::Minion,
        lane,
        Position {
            x: pos.x + 8.,
            ..pos
        },
        false,
    );
    let index = w.index(enemy).unwrap();
    w.entities.set_hp(index, 1.);
    let mut events = vec![];
    w.kit_execute_release(0, AbilitySlot::A, 3, CastTarget::SelfCast, &mut events)
        .unwrap();
    let mut contacts = Vec::new();
    let mut slows = Vec::new();
    let mut heals = Vec::new();
    let mut deaths = Vec::new();
    for (n, event) in events.iter().enumerate() {
        match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                effect: ImpactEffect::InaraDanceOfLeaves,
                ..
            }) => contacts.push((target, n)),
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == SimBuffKind::InaraDanceSlow =>
            {
                slows.push((buff.target, n))
            }
            Event::HeroAbility(HeroAbilityEvent::AbilityHeal {
                source: 1,
                target,
                amount,
            }) => {
                assert_eq!(amount, 600.);
                heals.push((target, n));
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => deaths.push((id, n)),
            _ => {}
        }
    }
    let ids = |xs: &[(u32, usize)]| xs.iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(ids(&contacts), [enemy, 2]);
    assert_eq!(ids(&slows), [enemy, 2]);
    assert_eq!(ids(&heals), [1, ally]);
    assert_eq!(ids(&deaths), [enemy]);
    assert!(contacts[1].1 < slows[0].1 && slows[1].1 < heals[0].1 && heals[1].1 < deaths[0].1);
    assert!(!events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Heal { target, .. }) if *target==ally || *target==out)));
}

#[test]
fn kick_marks_a_surviving_immune_contact_before_settling_the_lane() {
    use crate::{HeroAbilityEvent, LifecycleEvent, SimBuffKind};
    use halcyon_data::EntityTemplate;

    let mut w = inara_aral_world();
    let origin = Position { x: 0., y: 5. };
    let near = Position { x: 2., ..origin };
    w.entities.set_position(0, origin);
    w.entities.set_position(1, near);
    w.entities[1].type_id = EntityTemplate::Phinn.as_raw();
    let lane = crate::ecs::world::Stats::new(EntityTemplate::TankMinion, 100., 0., 0., 0., 0.);
    let fallen = w.spawn_with_stats(1, Kind::Minion, lane, near, false);
    let i = w.index(fallen).unwrap();
    w.entities.set_hp(i, 1.);
    let mut events = Vec::new();
    HeroKitContext::new(&mut w, &mut events, 0).grant_barrier(1, 200., 1., None);
    w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(near), &mut events)
        .unwrap();
    assert!(w.entities.status(1).barrier < 200.);
    assert_eq!(w.entities.position(1), near);
    assert!(
        !events.iter().any(
            |e| matches!(e, Event::Combat(CombatEvent::ForcedMove {actor, ..}) if *actor != 1)
        )
    );
    let mut phases = Vec::new();
    for e in events {
        match e {
            Event::HeroAbility(HeroAbilityEvent::BanishingKickSight { target, .. }) => {
                assert_eq!(target, 2);
                phases.push("sight");
            }
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == SimBuffKind::InaraBanishMark =>
            {
                assert_eq!(buff.target, 2);
                phases.push("mark");
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                assert_eq!(id, fallen);
                phases.push("death");
            }
            _ => {}
        }
    }
    assert_eq!(phases, ["sight", "mark", "death"]);
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 1);
}

#[test]
fn inara_aral_kick_uses_lane_minion_travel_speed() {
    let mut world = inara_aral_world();
    world
        .entities
        .set_position(0, Position { x: -42.48, y: 5.1 });
    let victim = Position { x: -39.5, y: 4.5 };
    world.entities.set_position(1, victim);
    world.entities[1].kind = Kind::Minion;
    world.entities[1].type_id = halcyon_data::EntityTemplate::RangedMinion.as_raw();
    let mut events = Vec::new();
    world
        .kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(victim), &mut events)
        .unwrap();
    assert!(
        events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::ForcedMove {
                actor: 2, source: 1, kind: crate::ForcedMoveKind::Knockback, speed: 30.,
                destination, duration_seconds, ..
            }) if (victim.dist(*destination) / 30. - duration_seconds).abs() < 1e-5
        )),
        "{events:?}"
    );
}

#[test]
fn inara_sweep_skips_untargetable_units_and_honors_movement_immunity() {
    let mut world = inara_aral_world();
    let origin = Position { x: 0., y: 4. };
    let aim = Position { x: 4., y: 4. };
    world.entities.set_position(0, origin);
    for index in [1, 3, 5] {
        world
            .entities
            .set_position(index, Position { x: 1., ..origin });
    }
    let mut events = vec![];
    HeroKitContext::new(&mut world, &mut events, 0).set_untargetable(1, 1.);
    world.entities.status_mut(3).spell_shield_up = true;
    events.clear();
    world
        .kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(aim), &mut events)
        .unwrap();
    assert!(events.iter().all(|event| !matches!(
        event,
        Event::Combat(
            CombatEvent::ForcedMove { actor: 2, .. } | CombatEvent::Damage { target: 2, .. }
        ) | Event::HeroAbility(crate::HeroAbilityEvent::BanishingKickSight { target: 2, .. })
    )));
    assert!(
        !world
            .active_actor_buffs(2)
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::InaraBanishMark)
    );
    assert!(world.displacement(4).is_none());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                Event::Combat(CombatEvent::Feedback {
                    actor: 4,
                    feedback: crate::CombatFeedback::DebuffBlocked
                })
            ))
            .count(),
        1
    );
    assert!(world.displacement(6).is_some());
}

#[test]
fn a_hero_can_own_a_landing_control_without_a_minion_march_or_hero_dash() {
    use crate::heroes::engine::context::{Knockback, Reach, Wall};
    let mut world = inara_aral_world();
    world.install_map_data(GameData::builtin()).unwrap();
    world.tick = 80;
    let origin = Position {
        x: -40.58981,
        y: 4.85055,
    };
    world.entities.set_position(0, origin);
    world
        .entities
        .set_position(1, Position { x: -39.5, y: 4.5 });
    let mut events = Vec::new();
    assert!(
        Knockback::locked(
            Reach::Radius {
                range: 6.,
                edge_snap: 1.
            },
            30.,
            10.,
            Wall::StunOnLanding(0.5)
        )
        .apply(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            1,
            origin
        )
    );
    let actor = world.entities[1].id;
    let initial = world.displacement(actor).unwrap();
    let pending = initial.lock.stun.unwrap();
    let arrival = world.entities.combat_clock(1).displaced_until;
    assert_eq!(arrival, 84);
    assert!(world.forced_motion_active(1));
    let digest = world.state_digest();
    world.entities.combat_clock_mut(1).displaced_until += 1;
    assert_ne!(world.state_digest(), digest);
    world.entities.combat_clock_mut(1).displaced_until = arrival;
    assert_eq!(world.state_digest(), digest);
    for _ in 1..4 {
        world.step();
        assert!(!world.entities.status(1).stun.active(world.tick));
        assert!(world.forced_motion_active(1));
    }
    world.step();
    assert!(world.displacement(actor).is_none());
    assert!(!world.forced_motion_active(1));
    assert!(
        world
            .active_actor_buffs(actor)
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::Stun
                && b.instance != pending.instance
                && b.remaining_seconds == 0.5)
    );
}

#[test]
fn inara_landing_control_uses_the_full_hold_on_the_original_live_target() {
    use crate::{ForcedMoveKind, SimBuffKind, TICK_HZ};
    use halcyon_data::EntityTemplate;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum BeforeLanding {
        Nothing,
        Cleanse,
        NewRoute,
        Death,
        CasterDeath,
    }
    for change in [
        BeforeLanding::Nothing,
        BeforeLanding::Cleanse,
        BeforeLanding::NewRoute,
        BeforeLanding::Death,
        BeforeLanding::CasterDeath,
    ] {
        let mut world = inara_aral_world();
        world.install_map_data(GameData::builtin()).unwrap();
        world.tick = 15 * TICK_HZ - 1;
        step_ticks(&mut world, 3 * TICK_HZ as usize + 1);
        let i = world
            .entities
            .iter()
            .position(|e| e.team == 1 && e.type_id == EntityTemplate::RangedMinion.as_raw())
            .unwrap();
        let actor = world.entities[i].id;
        world.entities.set_position(
            0,
            Position {
                x: -40.58981,
                y: 4.85055,
            },
        );
        world
            .entities
            .set_position(i, Position { x: -39.5, y: 4.5 });
        world.entities.set_max_hp(i, 2000.);
        world.entities.set_hp(i, 2000.);
        let mut events = vec![];
        world
            .kit_execute_release(
                0,
                AbilitySlot::B,
                1,
                CastTarget::Point(Position {
                    x: -36.0735,
                    y: 6.26522,
                }),
                &mut events,
            )
            .unwrap();
        let start = world.tick;
        // ARAL 02 #27468..70. The lock and pending arrival share a delay.
        // #27516 applies a *new* half-second stun at the destination.
        let arrival = world.entities.combat_clock(i).displaced_until;
        let flight = events
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: target,
                    duration_seconds,
                    ..
                }) if *target == actor => Some(*duration_seconds),
                _ => None,
            })
            .unwrap();
        assert_eq!(arrival, start + (flight * TICK_HZ as f32).ceil() as u64);
        assert_eq!(arrival, start + 4);
        let active = world.displacement(actor).unwrap();
        let pending = active.lock.stun.unwrap();
        assert_eq!(
            (
                active.source,
                active.remaining_seconds,
                pending.hold_seconds
            ),
            (1, flight, 0.5)
        );
        assert_ne!(active.lock.instance, pending.instance);
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::ForcedMove { actor: target, lock: Some(lock), .. })
            if *target == actor && *lock == active.lock)));
        let applied = |events: &[Event]| {
            events
                .iter()
                .filter_map(|e| match e {
                    Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if buff.target == actor && buff.kind == SimBuffKind::Stun =>
                    {
                        Some(*buff)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(applied(&events).is_empty(), "{change:?}");
        assert!(!world.entities.status(i).stun.active(start));
        let goal = world.entities.position(i);
        assert!(applied(&world.step()).is_empty());
        assert_eq!(world.displacement(actor).unwrap().remaining_seconds, 0.15);
        match change {
            BeforeLanding::Nothing => {}
            BeforeLanding::Cleanse => world.entities.status_mut(i).cleanse_controls(),
            BeforeLanding::Death => {
                world.entities.set_hp(i, 0.);
            }
            BeforeLanding::CasterDeath => {
                world.entities.set_hp(0, 0.);
            }
            BeforeLanding::NewRoute => {
                let from = Position {
                    x: goal.x - 3.,
                    ..goal
                };
                let seconds = (arrival - world.tick) as f32 / TICK_HZ as f32;
                HeroKitContext::new(&mut world, &mut events, 0).emit_forced_move(
                    actor,
                    ForcedMoveKind::Knockback,
                    from,
                    goal,
                    30.,
                    0.,
                    seconds,
                );
                assert_eq!(world.entities.combat_clock(i).displaced_until, arrival);
            }
        }
        while world.tick + 1 < arrival {
            assert!(applied(&world.step()).is_empty());
        }
        let opened = applied(&world.step());
        let expected = matches!(change, BeforeLanding::Nothing | BeforeLanding::CasterDeath);
        assert_eq!(opened.len(), usize::from(expected), "{change:?}");
        assert!(world.displacement(actor).is_none());
        if expected {
            assert_eq!((opened[0].source, opened[0].remaining_seconds), (1, 0.5));
            assert_ne!(opened[0].instance, pending.instance);
            assert_eq!(world.entities.position(i), goal);
            assert_eq!(world.entities.status(i).stun.until(), arrival + TICK_HZ / 2);
            assert!(applied(&world.step()).is_empty());
            assert!(
                world
                    .active_actor_buffs(actor)
                    .iter()
                    .any(|b| b.instance == opened[0].instance && b.remaining_seconds == 0.45)
            );
        }
    }
}

#[test]
fn inara_kick_origin_includes_the_close_wave_and_excludes_targets_outside_the_cone() {
    use halcyon_data::EntityTemplate;

    let mut world = inara_aral_world();
    world.install_map_data(GameData::builtin()).unwrap();
    // b98d3255 #27454..#27486. The aim point was more than three
    // units from both the ranged minion and the enemy hero.
    let origin = Position {
        x: -40.58981,
        y: 4.85055,
    };
    let aim = Position {
        x: -36.0735,
        y: 6.26522,
    };
    world.entities.set_position(0, origin);
    for (i, template, x) in [
        (1, EntityTemplate::RangedMinion, -39.5),
        (3, EntityTemplate::TankMinion, -38.5),
    ] {
        world.entities[i].kind = Kind::Minion;
        world.entities[i].type_id = template.as_raw();
        world.entities.set_position(i, Position { x, y: 4.5 });
    }
    world.entities.set_position(
        5,
        Position {
            x: -39.84557,
            y: 5.64526,
        },
    );
    let mut events = vec![];
    world
        .kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(aim), &mut events)
        .unwrap();
    // ARAL 02 #27464, #27471, #27476. The two unobstructed targets
    // stop six units from Inara. Only the ranged minion hits the wall.
    for (index, x, y) in [
        (1, -34.93401, 3.581076),
        (3, -34.672_48, 3.85797),
        (5, -36.48853, 9.229985),
    ] {
        let start = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::ForcedMove { actor, origin, .. })
                    if *actor == world.entities[index].id =>
                {
                    Some(*origin)
                }
                _ => None,
            })
            .unwrap();
        let scale = 6. / origin.dist(start);
        let point = Position {
            x: origin.x + (start.x - origin.x) * scale,
            y: origin.y + (start.y - origin.y) * scale,
        };
        let projected = world.project_lane_endpoint(point, 1.).unwrap();
        let expected = Position { x, y };
        let landed = world.entities.position(index);
        assert!(landed.dist(projected) < 0.0001);
        let control = world.displacement(world.entities[index].id).unwrap();
        assert_eq!(control.lock.stun.is_some(), index == 1);
        assert!(world.forced_motion_active(index));
        if index == 1 {
            // Both points lie on the same lane edge. The sample's
            // horizontal offset along that edge is unresolved (~0.056).
            assert!((landed.y - expected.y).abs() < 0.00001);
            assert!((landed.x - expected.x).abs() < 0.06);
        } else {
            assert!(
                landed.dist(expected) < 0.0001,
                "{index}: {landed:?} vs {expected:?}"
            );
        }
    }
    for actor in [2, 4, 6] {
        assert!(
            events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: target, source: 1, kind: crate::ForcedMoveKind::Knockback, speed: 30., ..
                }) if *target == actor
            )),
            "missed actor {actor}: {events:?}"
        );
    }
    assert!(events.iter().any(|e| matches!(e,
        Event::Combat(CombatEvent::ForcedMove {
            actor: 1, kind: crate::ForcedMoveKind::Dash, speed, ..
        }) if (*speed - 22.50078).abs() < 0.001
    )));

    assert!(!world.entities.status(1).stun.active(world.tick));
    assert!(world.entities.combat_clock(1).displaced_until > world.tick);
    // A short point command still specifies a direction. Do not kick
    // actors behind the caster, off to one side, or beyond the five-unit tip.
    let mut miss = inara_aral_world();
    miss.entities.set_position(0, origin);
    for (i, x, y) in [(1, -1., 0.), (3, 0., 1.), (5, 5.1, 0.)] {
        miss.entities.set_position(
            i,
            Position {
                x: origin.x + x,
                y: origin.y + y,
            },
        );
    }
    events.clear();
    let aim = Position {
        x: origin.x + 1.,
        y: origin.y,
    };
    miss.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(aim), &mut events)
        .unwrap();
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::ForcedMove {
            kind: crate::ForcedMoveKind::Knockback,
            ..
        })
    )));
}

#[test]
fn inara_dance_on_rise_splits_bonus_weapon_and_crystal_before_mitigation() {
    use crate::DamageSchool::{Crystal, Weapon};
    use halcyon_data::EntityTemplate;

    let cast = |rise: bool, kind, rank, base: f32, bonus: f32, crystal: f32| {
        let (mut world, source, _, target) =
            prepare_hero_matchup(kit_spec_by_hero_id("Inara").unwrap(), 440);
        if rise {
            world.use_sovereigns_rise_5v5(None).unwrap();
        }
        let victim = world.index(target).unwrap();
        world.entities.set_position(0, Position { x: 10., y: 0. });
        world
            .entities
            .set_position(victim, Position { x: 13., y: 0. });
        world.entities[0].stats.weapon = base + bonus;
        world.entities[0].item_stats.bonus_weapon = bonus;
        world.entities[0].item_stats.crystal = crystal;
        world.entities[victim].kind = kind;
        world.entities[victim].type_id = EntityTemplate::Idris.as_raw();
        world.entities[victim].stats.armor = if kind == Kind::Hero { 30. } else { 0. };
        world.entities[victim].stats.shield = if kind == Kind::Hero { 20. } else { 0. };
        let before = world.entities.hp(victim);
        let mut events = Vec::new();
        world
            .kit_execute_release(0, AbilitySlot::A, rank, CastTarget::SelfCast, &mut events)
            .unwrap();
        let hits: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(crate::CombatEvent::Damage {
                    source: attacker,
                    target: hit,
                    effect: crate::ImpactEffect::InaraDanceOfLeaves,
                    amount,
                    presentation: Some(p),
                    ..
                }) if (source, target) == (attacker, hit) => Some((p.school, amount)),
                _ => None,
            })
            .collect();
        let total: f32 = hits.iter().map(|(_, amount)| amount).sum();
        assert!((before - world.entities.hp(victim) - total).abs() < 0.001);
        hits
    };
    // The recorded 10% weapon layer yields 7.8 bonus on Inara's 78 base.
    let hero = cast(true, Kind::Hero, 1, 78., 7.8, 0.);
    assert_eq!(hero, cast(true, Kind::Hero, 1, 200., 7.8, 0.));
    assert!(matches!(hero.as_slice(), [(Weapon, _), (Crystal, _)]));
    assert!((hero[0].1 - 7.2).abs() < 0.001);
    assert!((hero[1].1 - 80. / 1.2).abs() < 0.001);
    let lane = cast(true, Kind::Minion, 2, 84.6, 8.46, 30.);
    assert!(matches!(lane.as_slice(), [(Weapon, _), (Crystal, _)]));
    assert!((lane[0].1 - 5.076).abs() < 0.001);
    assert!((lane[1].1 - 91.).abs() < 0.001);
    assert_eq!(cast(true, Kind::Minion, 1, 78., 0., 0.), [(Crystal, 40.)]);
    let other = cast(false, Kind::Minion, 1, 78., 0., 0.);
    assert!(matches!(other.as_slice(), [(Weapon, _)]));
    assert!((other[0].1 - (80. + 78. * 1.2) * 0.6).abs() < 0.001);
}

#[test]
fn inara_dance_reaches_the_observed_rise_outer_turret_edge() {
    let data = GameData::builtin();
    let mut world = World::from_data(440, 10, data).unwrap();
    world.use_sovereigns_rise_5v5(Some(data)).unwrap();
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = halcyon_data::EntityTemplate::Inara.as_raw();
    world.entities[0].item_stats.bonus_weapon = 7.8;
    // c65272bb, 75.526s, near the enemy outer turret at (21.3, 57.5).
    let tower = world.index(2013 - 1499).unwrap();
    let pos = world.entities.position(tower);
    let before = world.entities.hp(tower);
    for (x, y, expected) in [(pos.x - 10., pos.y, 0), (15.201544, 58.39054, 2)] {
        world.entities.set_position(0, Position { x, y });
        let mut events = Vec::new();
        world
            .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        let hits = events
            .iter()
            .filter(|event| {
                matches!(event, Event::Combat(crate::CombatEvent::Damage {
                    target,
                    effect: crate::ImpactEffect::InaraDanceOfLeaves,
                    ..
                }) if *target == world.entities[tower].id)
            })
            .count();
        assert_eq!(hits, expected);
    }
    assert!(world.entities.hp(tower) < before);
}

// Regression for the local medium match at 1205.9, 1434.15 and 1519.65.
// The reference Solo game has no overlapping crystal hit and Dance.

#[test]
fn rise_crystal_and_dance_share_the_movement_minimum_but_keep_both_timers() {
    use crate::{SimBuffKind, TICK_HZ};
    use halcyon_data::EntityTemplate;
    for crystal_first in [true, false] {
        let data = GameData::builtin();
        let mut w = World::from_data(440, 10, data).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        w.enable_builtin_hero_kits();
        let crystal = w
            .entities
            .iter()
            .find(|e| e.type_id == EntityTemplate::VainCrystalHome5v5.as_raw())
            .unwrap();
        let (crystal, team) = (crystal.id, crystal.team);
        let find = |ally: bool| {
            w.entities
                .iter()
                .position(|e| e.kind == Kind::Hero && (e.team == team) == ally)
                .unwrap()
        };
        let (i, j) = (find(true), find(false));
        let (inara, target) = (w.entities[i].id, w.entities[j].id);
        w.entities[i].type_id = EntityTemplate::Inara.as_raw();
        w.entities[j].type_id = EntityTemplate::Idris.as_raw();
        w.entities.set_position(i, Position { x: 10., y: 0. });
        w.entities.set_position(j, Position { x: 13., y: 0. });
        let start = 30 * TICK_HZ;
        w.tick = start;
        let (first, second) = if crystal_first { (0, 7) } else { (3, 0) };
        let mut grants = Vec::new();
        let mut hits = [(first, crystal), (second, inara)];
        hits.sort_unstable();
        for (offset, origin) in hits {
            w.tick = start + offset;
            let mut events = vec![];
            if origin == crystal {
                w.entities
                    .status_mut(j)
                    .slow_from_crystal(crystal, start + offset);
            } else {
                w.kit_execute_release(i, AbilitySlot::A, 3, CastTarget::SelfCast, &mut events)
                    .unwrap();
            }
            w.reconcile_sim_buffs(&mut events);
            grants.extend(events.iter().filter_map(|e| match e {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.target == target
                        && matches!(buff.kind, SimBuffKind::Slow | SimBuffKind::InaraDanceSlow) =>
                {
                    Some(*buff)
                }
                _ => None,
            }));
        }
        assert_eq!(grants.len(), 2);
        assert_ne!(grants[0].instance, grants[1].instance);
        let from = |src| grants.iter().find(|b| b.source == src).unwrap().instance;
        let crystal_instance = from(crystal);
        let dance_instance = from(inara);
        let inspect = |w: &World| {
            w.active_actor_buffs(target)
                .into_iter()
                .filter(|b| matches!(b.kind, SimBuffKind::Slow | SimBuffKind::InaraDanceSlow))
                .map(|b| (b.source, b.instance, b.remaining_seconds))
                .collect::<Vec<_>>()
        };
        w.tick = start + 14;
        assert_eq!(
            inspect(&w),
            [
                (crystal, crystal_instance, (first + 6) as f32 / 20.),
                (inara, dance_instance, (second + 16) as f32 / 20.)
            ]
        );
        assert_eq!(w.entities.status(j).active_slow_factor(w.tick), 0.4);
        let missing = w.actor_unrepresented_pace(j, |source, _| source == inara);
        assert!((missing * 0.6 - 0.4).abs() < 1e-6);
        assert_eq!(w.actor_unrepresented_pace(j, |_, _| false), 0.4);
        w.tick = start + first + TICK_HZ;
        let mut events = vec![];
        w.reconcile_sim_buffs(&mut events);
        assert_eq!(
            inspect(&w),
            [(inara, dance_instance, (second + 10 - first) as f32 / 20.)]
        );
        assert!((w.entities.status(j).active_slow_factor(w.tick) - 0.6).abs() < 1e-6);
        assert!(events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffRemoved{instance,timed_out:true,..}) if *instance==crystal_instance)));
        assert!(!events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffApplied{buff,..}) if buff.target==target && buff.instance==dance_instance)));
        w.entities.status_mut(j).cleanse_controls();
        w.reconcile_sim_buffs(&mut events);
        assert!(inspect(&w).is_empty());
        assert_eq!(w.entities.status(j).active_slow_factor(w.tick), 1.);
        assert!(events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffRemoved{instance,timed_out:false,..}) if *instance==dance_instance)));
    }
}
