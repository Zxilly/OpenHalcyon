use super::*;
use crate::{DamageSchool, World, ecs::progression::AttackDamage};

fn roster() -> World {
    let mut world = World::new(8, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    assert!(!world.hero_kit_enabled());
    world
}

fn changes(events: &[Event]) -> Vec<f32> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Progression(ProgressionEvent::TravelSpeedChanged { id: 1, delta }) => {
                Some(*delta)
            }
            _ => None,
        })
        .collect()
}

fn airborne(world: &mut World, shooter: Kind, events: &mut Vec<Event>) {
    // The source actor left the scene while its shot was in flight.
    let attack = AttackDamage {
        npc_source_kind: Some(shooter),
        ..(DamageSchool::Weapon, false).into()
    };
    world.hurt_basic_with_critical(u32::MAX, 1, 0, 10., attack, events);
}

#[test]
fn aral_travel_ignores_allies_and_minions_even_during_the_recovery_delay() {
    let mut world = roster();
    world.use_aral_lane().unwrap();
    let mut events = Vec::new();
    world.hurt(1, 0, 0, 5., DamageSchool::True, &mut events);
    world.hurt(3, 0, 0, 5., DamageSchool::Weapon, &mut events);
    airborne(&mut world, Kind::Minion, &mut events);
    assert!(changes(&events).is_empty());
    world.hurt(2, 1, 0, 5., DamageSchool::Weapon, &mut events);
    assert_eq!(changes(&events), [-0.5]);
    world.tick = TRAVEL_RECOVERY_DELAY - TICK_HZ / 2;
    airborne(&mut world, Kind::Minion, &mut events);
    world.advance_travel(&mut events);
    assert_eq!(changes(&events), [-0.5]);
    world.tick += TICK_HZ;
    world.advance_travel(&mut events);
    airborne(&mut world, Kind::Tower, &mut events);
    assert_eq!(changes(&events), [-0.5, 1. / 6., -1. / 6.]);
}

#[test]
fn only_aral_recovers_three_steps_during_respawn() {
    for aral in [false, true] {
        let mut world = roster();
        if aral {
            world.use_aral_lane().unwrap();
        } else {
            world.use_blitz().unwrap();
        }
        let mut events = Vec::new();
        world.hurt(2, 1, 0, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(changes(&events), [if aral { -0.5 } else { -1. / 6. }]);
        events.clear();
        world.entities.set_hp(0, 0.);
        world.entities.set_respawn(0, 12 * TICK_HZ);
        for second in 0..10 {
            world.tick = second * TICK_HZ + TICK_HZ / 2;
            world.advance_travel(&mut events);
        }
        let gains = changes(&events);
        if aral {
            assert_eq!(gains, [1. / 6.; 3]);
        } else {
            assert!(gains.is_empty());
        }
    }
}
