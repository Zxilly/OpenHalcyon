use crate::heroes::kits::{kit_spec_by_hero_id, tests::prepare_hero_matchup};
use crate::{AbilitySlot, CastTarget, CombatEvent, Command, Event, Position, TICK_HZ};

#[test]
fn baron_jump_jets_preview_caps_power_and_uses_only_meters_beyond_five() {
    let (mut world, hero, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 703);
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    let start = world.entities.position(0);
    for (wp, cp, distance, ticks) in [
        (0., 0., 2., 10),
        (0., 0., 5., 10),
        (0., 0., 10., 18),
        (60., 40., 5., 6),
        (60., 40., 10., 10),
        (100., 100., 10., 2),
        (200., 120., 10., 2),
    ] {
        world.entities[0].stats.weapon = wp;
        world.entities[0].item_stats.crystal = cp;
        let target = CastTarget::Point(Position {
            x: start.x + distance,
            y: start.y,
        });
        let before = world.entities.energy(0);
        let cast = world.preview_cast(hero, AbilitySlot::B, target).unwrap();
        assert_eq!(
            cast.release_tick,
            world.tick + ticks,
            "wp={wp} cp={cp} d={distance}"
        );
        assert_eq!(world.entities.energy(0), before);
        assert!(world.entities.cast(0).is_none());
    }
}

#[test]
fn baron_jump_jets_integrates_the_advertised_arc_then_arms_rockets() {
    let (mut world, hero, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 705);
    world.entities.set_ability_ranks(0, [1, 5, 1]);
    let start = world.entities.position(0);
    let goal = Position {
        x: start.x - 8.,
        y: start.y,
    };
    let slot = AbilitySlot::B;
    let target = CastTarget::Point(goal);
    let cast = world.preview_cast(hero, slot, target).unwrap();
    world.command(hero, Command::Cast { slot, target }).unwrap();
    let mut flight = None;
    for _ in 0..=cast.release_tick + 1 {
        for event in world.step() {
            if let Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: crate::ForcedMoveKind::Bounce,
                origin,
                destination,
                speed,
                duration_seconds,
                ..
            }) = event
                && actor == hero
            {
                flight = Some((world.tick, origin, destination, speed, duration_seconds));
            }
        }
        if flight.is_some() {
            break;
        }
    }
    let (launch, origin, destination, speed, duration) = flight.expect("B launched");
    assert_eq!(launch, cast.release_tick);
    assert_eq!(origin, start);
    assert_eq!(destination, goal);
    assert_eq!(speed, 13.);
    assert!((duration - 8. / 13.).abs() < 1e-6);
    let landing = launch + 13;
    assert_eq!(
        world.entities.hero_kit(0).unwrap().forced_move_lock_until,
        landing + 1
    );
    assert_eq!(
        world.entities.hero_kit(0).unwrap().unstoppable_until,
        landing
    );
    while world.tick < landing {
        let elapsed = (world.tick - launch) as f32 / crate::TICK_HZ as f32;
        let expected = origin.advance(goal, elapsed * 13.);
        assert!(
            world.entities.position(0).dist(expected) < 1e-4,
            "t={} actual={:?} expected={expected:?}",
            world.tick,
            world.entities.position(0)
        );
        assert!(!world.is_baron_quick_attack_active(hero));
        world.command(hero, Command::MoveTo(start)).unwrap();
        world.step();
    }
    assert!(world.entities.position(0).dist(goal) < 1e-4);
    assert_eq!(world.baron_quick_attack_charges(hero), 2);
    world.step();
    assert!(
        world.entities.position(0).x > goal.x,
        "the queued walk resumes after landing"
    );
}

#[test]
fn baron_jump_jets_cancel_releases_the_self_slow_without_a_timer() {
    let (mut world, hero, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 710);
    world.entities.set_ability_ranks(0, [1, 1, 0]);
    world.entities[0].stats.weapon = 0.;
    world.entities[0].item_stats.crystal = 0.;
    let start = world.entities.position(0);
    let target = CastTarget::Point(Position {
        x: start.x - 9.,
        y: start.y,
    });
    let speed = world.actor_move_speed_snapshot(0);
    world
        .command(
            hero,
            Command::Cast {
                slot: AbilitySlot::B,
                target,
            },
        )
        .unwrap();
    let pending = world.actor_move_speed_snapshot(0);
    assert_eq!(speed.flat_bonus, pending.flat_bonus);
    assert_eq!(speed.pct_amp, pending.pct_amp);
    assert!((pending.effective - speed.effective * 0.65).abs() < 1e-5);
    let due = world.entities.cast(0).unwrap().release;
    world.entities[0].item_stats.crystal = 250.;
    world.step();
    assert_eq!(world.entities.cast(0).unwrap().release, due);
    assert!(world.cancel_cast(hero, AbilitySlot::B, target));
    assert_eq!(
        speed.effective,
        world.actor_move_speed_snapshot(0).effective
    );
    assert!(!world.forced_motion_active(0));
    for _ in 0..2 * TICK_HZ {
        assert!(!world.step().iter().any(|ev| matches!(
            ev, Event::Combat(CombatEvent::ForcedMove { actor, .. }) if *actor == hero
        )));
    }
    assert_eq!(world.baron_quick_attack_charges(hero), 0);
}

#[test]
fn baron_jump_jets_allows_mortar_but_drops_the_landing_if_the_caster_dies() {
    for kill in [false, true] {
        let (mut world, hero, _, _) =
            prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 709);
        world.entities.set_ability_ranks(0, [1, 1, 0]);
        let start = world.entities.position(0);
        let goal = Position {
            x: start.x - 9.,
            y: start.y,
        };
        let target = CastTarget::Point(goal);
        let cast = world.preview_cast(hero, AbilitySlot::B, target).unwrap();
        world
            .command(
                hero,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target,
                },
            )
            .unwrap();
        for _ in 0..cast.release_tick {
            world.step();
        }
        assert!(world.forced_motion_active(0));
        assert_eq!(world.entities.hero_kit(0).unwrap().unstoppable_until, 0);
        world
            .command(
                hero,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target,
                },
            )
            .unwrap();
        let mut mortar = false;
        for _ in 0..5 {
            let events = world.step();
            mortar |= events.iter().any(|e| matches!(
                e, Event::Combat(CombatEvent::Cast { source, slot: AbilitySlot::A, .. }) if *source == hero
            ));
            assert!(world.forced_motion_active(0));
            assert!(!world.is_baron_quick_attack_active(hero));
        }
        assert!(mortar);
        if kill {
            world.entities.set_hp(0, 0.);
        }
        for _ in 0..TICK_HZ {
            world.step();
        }
        let kit = world.entities.hero_kit(0).unwrap();
        if kill {
            assert_eq!(kit.empowered_attacks, 0);
            assert!(world.entities.position(0).dist(goal) > 0.1);
        } else {
            assert_eq!(kit.empowered_attacks, 2);
            assert_eq!(world.entities.position(0), goal);
            // BWR is the bonus weapon, independent of Baron's base damage.
            assert!(
                (world.actor_move_speed_snapshot(0).flat_bonus - (0.5 + 120. * 0.003)).abs() < 1e-5
            );
        }
    }
}

#[test]
fn baron_jump_jets_on_the_spot_needs_no_zero_speed_slide() {
    let (mut world, hero, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 702);
    world.entities.set_ability_ranks(0, [1, 5, 0]);
    let point = world.entities.position(0);
    let target = CastTarget::Point(point);
    let due = world
        .preview_cast(hero, AbilitySlot::B, target)
        .unwrap()
        .release_tick;
    world
        .command(
            hero,
            Command::Cast {
                slot: AbilitySlot::B,
                target,
            },
        )
        .unwrap();
    for _ in 0..due {
        assert!(!world.step().iter().any(|ev| matches!(
            ev, Event::Combat(CombatEvent::ForcedMove { actor, .. }) if *actor == hero
        )));
    }
    assert_eq!(world.entities.position(0), point);
    assert_eq!(world.baron_quick_attack_charges(hero), 2);
    assert!(!world.forced_motion_active(0));
    assert_eq!(world.entities.hero_kit(0).unwrap().unstoppable_until, 0);
}
