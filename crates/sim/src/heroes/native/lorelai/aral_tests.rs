use super::*;
use crate::{CombatEvent, World};
use halcyon_data::GameData;

fn aral() -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(830, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Lorelai", data).unwrap();
    world.select_hero(1, "Ringo", data).unwrap();
    world.enable_builtin_hero_kits();
    world.use_aral_lane().unwrap();
    world.tick = 30 * TICK_HZ;
    world.entities.set_level(0, 7);
    world.entities.set_ability_ranks(0, [2, 2, 1]);
    world.entities.set_position(0, Position { x: 0., y: 4. });
    world.entities.set_position(1, Position { x: 9., y: 4. });
    world
}

fn hits(events: &[Event]) -> Vec<(u32, ImpactEffect, f32)> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                effect,
                amount,
                ..
            }) => Some((target, effect, amount)),
            _ => None,
        })
        .collect()
}

#[test]
fn four_minions_all_snap_then_pulse_and_late_arrivals_do_not_stun() {
    // ARAL 04 #70517 and #70700..70733. Four real target positions
    // and the rank-two damage pair, including the same-tick periodic hit.
    let mut w = aral();
    let point = Position {
        x: 23.545307,
        y: 3.8432689,
    };
    let mut ids = vec![];
    for (x, y) in [(24.5, 3.5), (24.5, 4.5), (23.5, 3.5), (22.5, 4.5)] {
        let stats = w.stats[4];
        w.spawn_lane_minion(1, stats, Position { x, y }, &mut vec![]);
        ids.push(w.entities[w.entities.len() - 1].id);
    }
    w.cast_water(0, AbilitySlot::A, CastTarget::Point(point), 1, &mut vec![]);
    let armed = w.tick + 16;
    let mut events = vec![];
    w.clear_attack_reveal(1);
    for tick in armed - 1..=armed + 4 {
        w.tick = tick;
        events.clear();
        if tick == armed + 1 {
            w.entities.set_position(1, point);
            w.entities[1].stats.shield = 0.;
        }
        w.advance_spell_family::<Water>(&mut events);
        if tick == armed {
            let mut expected = ids
                .iter()
                .map(|&id| {
                    (
                        id,
                        ImpactEffect::LorelaiFishFood {
                            snap: true,
                            reveal: None,
                        },
                        37.5,
                    )
                })
                .collect::<Vec<_>>();
            expected.extend(ids.iter().map(|&id| {
                (
                    id,
                    ImpactEffect::LorelaiFishFood {
                        snap: false,
                        reveal: None,
                    },
                    9.5,
                )
            }));
            assert_eq!(hits(&events), expected);
            assert_eq!(w.entities.status(0).attack_reveal_until, [0, 0]);
            for &id in &ids {
                assert_eq!(
                    w.entities.status(w.index(id).unwrap()).stun.until(),
                    armed + 10
                );
            }
        } else if tick == armed + 4 {
            let pulse = hits(&events);
            assert_eq!(pulse.len(), 5);
            assert!(matches!(
                pulse[0],
                (
                    2,
                    ImpactEffect::LorelaiFishFood {
                        snap: false,
                        reveal: Some(_)
                    },
                    19.
                )
            ));
            assert_eq!(w.entities.status(1).stun.until(), 0);
            // 04 #65614..16, #65640..41. Both sides observe the
            // entrant's first pulse. Minions do not grant sight.
            let until = w.tick + crate::ImpactSight::SHORT_TICKS;
            assert_eq!(w.entities.status(0).attack_reveal_until, [0, until]);
            assert_eq!(w.entities.status(1).attack_reveal_until, [until, 0]);
            for &id in &ids {
                assert_eq!(
                    w.entities.status(w.index(id).unwrap()).attack_reveal_until,
                    [0, 0]
                );
            }
        } else {
            assert!(hits(&events).is_empty());
        }
    }
    w.tick = armed + DURATION;
    events.clear();
    w.advance_spell_family::<Water>(&mut events);
    assert!(hits(&events).is_empty());
    assert!(w.active_water().next().is_none());
}

#[test]
fn splash_contacts_start_after_100ms_and_outlive_the_last_sample_by_200ms() {
    let mut w = aral();
    let point = Position { x: 4., y: 4. };
    w.cast_water(0, AbilitySlot::B, CastTarget::Point(point), 1, &mut vec![]);
    let start = w.entities.spells::<Water>().next().unwrap().start;
    w.entities.set_position(1, point);
    w.entities.set_position(2, point);
    let mut events = vec![];
    for step in 0..=8 {
        w.tick = start + step;
        if step == 5 {
            w.entities.set_position(1, Position { x: 9., y: 4. });
            w.entities.set_position(2, Position { x: 9., y: 4. });
        }
        events.clear();
        w.advance_spell_family::<Water>(&mut events);
        let contacts = events
            .iter()
            .filter_map(|event| match *event {
                Event::HeroAbility(HeroAbilityEvent::LorelaiSplashdownContact {
                    source: 1,
                    target,
                    duration,
                    slow_instance,
                }) => Some((target, duration, slow_instance.is_some())),
                _ => None,
            })
            .collect::<Vec<_>>();
        if matches!(step, 2 | 4) {
            assert_eq!(contacts, [(2, 0.2, true), (3, 0.2, false)]);
            assert_eq!(w.entities.status(1).active_slow_factor(w.tick), 0.8);
            assert_eq!(w.entities.status(2).water_speed_bonus, Some(1.2));
        } else {
            assert!(contacts.is_empty());
        }
        assert_eq!(
            w.entities.status(1).generic_slow_until() > w.tick,
            (2..8).contains(&step)
        );
        assert_eq!(
            w.entities.status(2).water_speed_until > w.tick,
            (2..8).contains(&step)
        );
    }
}

#[test]
fn water_source_refreshes_without_stacking_and_only_changes_the_owners_crystal() {
    let mut w = aral();
    let point = Position { x: 4., y: 4. };
    w.cast_water(0, AbilitySlot::A, CastTarget::Point(point), 1, &mut vec![]);
    w.entities.set_position(0, point);
    w.tick += 16;
    let child = w.active_water().next().unwrap().id;
    for step in 1..=19 {
        if step == 8 {
            w.entities.set_position(0, Position { x: 0., y: 4. });
        }
        if step == 12 {
            w.entities.set_position(0, point);
        }
        if step == 15 {
            w.entities.set_position(0, Position { x: 0., y: 4. });
        }
        let events = w.step();
        let contacts = events
            .iter()
            .filter_map(|event| match *event {
                Event::HeroAbility(HeroAbilityEvent::LorelaiWaterSource {
                    source: 1,
                    pool,
                    crystal,
                    duration,
                }) => Some((pool, crystal, duration)),
                _ => None,
            })
            .collect::<Vec<_>>();
        if matches!(step, 2 | 4 | 6 | 12 | 14) {
            assert_eq!(contacts, [(child, 70., 0.2)]);
        } else {
            assert!(contacts.is_empty());
        }
        let active = (2..10).contains(&step) || (12..18).contains(&step);
        assert_eq!(
            w.native_crystal(0),
            if active { 70. } else { 0. },
            "step {step}"
        );
        assert_eq!(w.kit_bonus_stats(1).crystal_flat, 0.);
    }
}
