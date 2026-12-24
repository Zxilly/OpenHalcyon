use super::*;
use crate::{ProjectileEnd, World};

fn setup() -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(132, 2, data).unwrap();
    world.assign_teams(&[0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Lyra", data).unwrap();
    world.entities.set_level(0, 4);
    world.entities[0].item_stats.crystal = 39.;
    world.entities[1].stats.shield = 29.546;
    world.entities[0].bot = false;
    world.entities[1].bot = false;
    world.entities.set_position(0, Position { x: 24., y: 0. });
    world.entities.set_position(1, Position { x: 29., y: 0. });
    world.command(1, Command::Attack(2)).unwrap();
    world
}

fn start(w: &mut World) -> ProjectileId {
    for _ in 0..10 {
        for e in w.step() {
            if let Event::Combat(CombatEvent::Attack {
                source: 1,
                target: 2,
                projectile: Some(id),
            }) = e
            {
                return id;
            }
        }
    }
    panic!("Lyra never started a basic")
}

// Advance just the pending fires, independent of passive regeneration or new orders.
fn step_effects(w: &mut World, ticks: u64) -> Vec<Event> {
    let mut events = Vec::new();
    for _ in 0..ticks {
        w.tick += 1;
        w.advance_spell_family::<SpellEffect>(&mut events);
    }
    events
}

fn launch(e: &Event) -> Option<(ProjectileId, Option<LyraHeavyRelease>)> {
    match *e {
        Event::Combat(CombatEvent::LyraProjectile {
            source: 1,
            target: 2,
            projectile,
            heavy,
        }) => Some((projectile, heavy)),
        _ => None,
    }
}

fn has_slow(events: &[Event]) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            Event::HeroAbility(HeroAbilityEvent::LyraHeavySlow {
                source: 1,
                target: 2,
                seconds: 1.,
                ..
            })
        )
    })
}

#[test]
fn heavy_missile_does_not_share_the_tripwire_movement_instance() {
    let mut w = setup();
    *w.entities.bonus_hp_mut(0) = 1800.;
    start(&mut w);
    let tick = w.tick;
    w.entities.status_mut(1).slow_from(3, 0.6, tick + 40, tick);
    let events = step_effects(&mut w, 24);
    let heavy = events
        .iter()
        .find_map(|event| match event {
            Event::HeroAbility(HeroAbilityEvent::LyraHeavySlow {
                movement_instance, ..
            }) => *movement_instance,
            _ => None,
        })
        .unwrap();
    let active = w.active_actor_buffs(2);
    assert!(
        active
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::Slow && b.instance != heavy)
    );
    assert!(
        active
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::LyraHeavySlow && b.instance == heavy)
    );
    assert!((w.entities.status(1).active_slow_factor(w.tick) - 0.15).abs() < 1e-5);
}

#[test]
fn lyra_twin_missiles_retains_bonus_damage_on_each_hit_and_disables_slow() {
    for twin in [false, true] {
        let mut w = setup();
        *w.entities.bonus_hp_mut(0) = 400.;
        if twin {
            w.entities.hero_kit_or_insert(0).talent =
                Some(crate::heroes::talents::ActiveTalentState {
                    id: "Talent_Lyra_TwinMissiles".into(),
                    level: std::num::NonZeroU8::MIN,
                });
        }
        start(&mut w);
        let events = step_effects(&mut w, 24);
        let launches: Vec<_> = events.iter().filter_map(launch).collect();
        assert_eq!(launches.len(), 2);
        for (id, _) in launches {
            let count = events
                .iter()
                .filter(|e| {
                    matches!(e,
                        Event::Combat(CombatEvent::Damage {
                            source: 1, target: 2, projectile: Some(p), amount, ..
                        }) if *p == id && *amount > 0.
                    )
                })
                .count();
            assert_eq!(count, if twin { 2 } else { 1 }, "{events:?}");
        }
        assert_eq!(has_slow(&events), !twin);
        assert_eq!(
            w.entities.status(1).active_slow_factor(w.tick),
            if twin { 1. } else { 0.8 }
        );
    }
}

#[test]
fn lyra_cast_after_light_cancels_channel_even_if_previous_attack_order_remains() {
    // ff8a37e1: play 12653, light 12707, point cast 12739, no heavy.
    let mut w = setup();
    w.entities.set_ability_ranks(0, [1, 1, 1]);
    start(&mut w);
    let light = step_effects(&mut w, 2);
    assert_eq!(light.iter().filter_map(launch).count(), 1);
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 28., y: 0. }),
        },
    )
    .unwrap();
    let after = step_effects(&mut w, 24);
    assert!(after.iter().all(|e| launch(e).is_none()));
    assert!(!has_slow(&after));
}

#[test]
fn lyra_aral_pair_uses_distinct_projectiles_crystal_damage_and_a_single_reset() {
    let mut w = setup();
    // ff8a37e1: 041C at 3530 grants 30% CP and at 4606 adds 30 CP.
    w.entities[0].item_stats.crystal = 30.;
    w.entities.hero_kit_or_insert(0).talent = Some(crate::heroes::talents::ActiveTalentState {
        id: "Talent_Lyra_MobileBulwark".into(),
        level: std::num::NonZeroU8::new(10).unwrap(),
    });
    *w.entities.bonus_hp_mut(0) = 400.;
    let first = start(&mut w);
    w.entities.set_energy(0, 200.);
    let light = step_effects(&mut w, 2);
    assert_eq!(
        light.iter().filter_map(launch).collect::<Vec<_>>(),
        [(first, None)]
    );
    assert_eq!(w.entities.energy(0), 200.);
    let before_heavy = step_effects(&mut w, 15);
    assert!(before_heavy.iter().all(|e| launch(e).is_none()));
    assert_eq!(w.entities.energy(0), 200.);
    let fire = step_effects(&mut w, 1);
    let (second, release) = fire.iter().find_map(launch).unwrap();
    assert_ne!(first, second);
    let release = release.unwrap();
    assert_eq!(release.energy_before, 200.);
    assert_eq!(release.energy_spent, 16.35);
    assert!((release.cooldown_seconds - f32::from_bits(0x3f8b_c370)).abs() < 0.00001);
    assert!((w.entities.energy(0) - 183.65).abs() < 0.0001);
    assert_eq!(w.entities.combat_clock(0).next_attack, w.tick + 22);
    assert!(!has_slow(&fire));

    // A move after the second muzzle cannot recall either projectile.
    w.command(1, Command::MoveTo(Position { x: 12., y: 0. }))
        .unwrap();
    let after = step_effects(&mut w, 4);
    let hits: Vec<_> = before_heavy
        .iter()
        .chain(&after)
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 2,
                amount,
                projectile,
                presentation: Some(p),
                ..
            }) => Some((projectile, amount, p.school)),
            _ => None,
        })
        .collect();
    assert_eq!(hits.len(), 2, "{hits:?}");
    // ff8a37e1 at 7945/8009, independent of packet IDs.
    for (hit, id, bits) in [
        (hits[0], first, 0x4283_72c3),
        (hits[1], second, 0x42e2_a33d),
    ] {
        assert_eq!(hit.0, Some(id));
        assert!((hit.1 - f32::from_bits(bits)).abs() < 0.002, "{hit:?}");
        assert_eq!(hit.2, DamageSchool::Crystal);
    }
    assert!(has_slow(&after));
    assert_eq!(w.entities.status(1).active_slow_remaining(w.tick), TICK_HZ);
    assert_eq!(w.entities.status(1).active_slow_factor(w.tick), 0.8);
    assert!(step_effects(&mut w, 25).iter().all(|e| launch(e).is_none()));
}

#[test]
fn lyra_cancelled_followup_does_not_pay_or_revoke_the_light_hit() {
    for interrupt in 0..6 {
        let mut w = setup();
        let id = start(&mut w);
        let events = step_effects(&mut w, 2);
        assert_eq!(events.iter().find_map(launch), Some((id, None)));
        let energy = w.entities.energy(0);
        let ready = w.entities.combat_clock(0).next_attack;
        match interrupt {
            0 => w
                .command(1, Command::MoveTo(Position { x: 22., y: 0. }))
                .unwrap(),
            1 => {
                w.entities.set_order(0, Command::Attack(3));
            }
            2 => {
                w.entities.status_mut(0).stun.set_unattributed(99);
            }
            3 => {
                w.entities.set_hp(0, 0.);
            }
            4 => {
                w.entities.set_hp(1, 0.);
            }
            _ => {
                w.entities.set_position(0, Position { x: 23., y: 0. });
            }
        }
        let after = step_effects(&mut w, 30);
        assert!(after.iter().all(|e| launch(e).is_none()), "{interrupt}");
        assert_eq!(w.entities.energy(0), energy);
        assert_eq!(w.entities.combat_clock(0).next_attack, ready);
        assert!(!has_slow(&after));
        let reason = if interrupt == 4 {
            ProjectileEnd::TargetLost
        } else {
            ProjectileEnd::Arrived
        };
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileEnded {
            projectile, reason: result, ..
        }) if *projectile == id && *result == reason)),
            "{interrupt}: {after:?}"
        );
    }
}

#[test]
fn lyra_can_cancel_before_either_muzzle_and_low_energy_never_blocks_the_heavy() {
    let mut w = setup();
    let id = start(&mut w);
    w.command(1, Command::Stop).unwrap();
    let events = step_effects(&mut w, 25);
    assert!(events.iter().all(|e| launch(e).is_none()));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileEnded {
        projectile, reason: ProjectileEnd::CancelledBeforeLaunch, ..
    }) if *projectile == id))
    );

    for energy in [0., 7.] {
        let mut w = setup();
        start(&mut w);
        w.entities.set_energy(0, energy);
        w.entities.status_mut(1).spell_shield_up = true;
        let events = step_effects(&mut w, 25);
        assert_eq!(
            events
                .iter()
                .filter_map(launch)
                .filter_map(|(_, h)| h)
                .map(|h| (h.energy_before, h.energy_spent))
                .collect::<Vec<_>>(),
            [(energy, energy)]
        );
        assert_eq!(w.entities.energy(0), 0.);
        assert!(!has_slow(&events));
    }
}

#[test]
fn lyra_releases_against_a_fleeing_target_and_scales_with_attack_speed() {
    for (level, bonus_as, windup) in [
        (4, 0., 18),
        (7, 0., 18),
        (8, 0.4, 12),
        (10, 0.4, 12),
        (11, 0.4, 10),
        (12, 0.4, 10),
    ] {
        let mut w = setup();
        w.entities.set_level(0, level);
        w.entities[0].item_stats.attack_speed = bonus_as;
        start(&mut w);
        let release = w.tick + windup;
        let start_pos = w.entities.position(0);
        w.entities.set_position(1, Position { x: 33., y: 0. });
        while w.tick < release {
            let events = w.step();
            let heavy = events
                .iter()
                .filter_map(launch)
                .filter_map(|(_, h)| h)
                .count();
            assert_eq!(
                heavy,
                usize::from(w.tick == release),
                "level {level} tick {}",
                w.tick
            );
            if w.tick < release {
                assert_eq!(w.entities.position(0), start_pos);
            }
        }
    }
}
