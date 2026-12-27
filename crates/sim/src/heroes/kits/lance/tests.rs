use super::*;
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::KitEffect;
use crate::{AbilitySlot, CastTarget, CombatEvent, Command, ImpactEffect, Position, World};
use halcyon_data::GameData;

fn aral() -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(830, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.enable_builtin_hero_kits();
    w.use_aral_lane().unwrap();
    w.select_hero(0, "Lance", data).unwrap();
    w.select_hero(1, "Ringo", data).unwrap();
    w.entities.set_position(0, Position { x: 0., y: 4. });
    w.entities.set_position(1, Position { x: 2., y: 4. });
    w.entities.set_ability_ranks(0, [1; 3]);
    w.entities.set_max_hp(0, 5000.);
    w.entities.set_hp(0, 5000.);
    w.entities[0].bot = false;
    w
}

#[test]
fn lance_strafing_guard_follows_the_lock_and_reduces_only_frontal_hits() {
    let mut w = aral();
    let mut events = Vec::new();
    let other = w.entities[3].id;
    w.kit_on_basic_attack_started(0, 2);
    assert_eq!(w.entities.hero_kit(0).unwrap().lock_target_until, 88);
    for (enemy, time, expected) in [
        (Position { x: 2., y: 5. }, 1, 80.0),
        (Position { x: 0., y: 6. }, 2, 100.0),
        (Position { x: -1., y: 4. }, 3, 100.0),
        (Position { x: 3., y: 4. }, 87, 80.0),
        (Position { x: 3., y: 4. }, 88, 100.0),
    ] {
        w.tick = time;
        w.entities.set_position(3, enemy);
        let before = w.entities.hp(0);
        events.clear();
        w.apply_damage(
            other,
            1,
            0,
            100.,
            (DamageSchool::Weapon, ImpactEffect::Standard),
            &mut events,
        );
        assert!(
            (before - w.entities.hp(0) - expected).abs() < 0.001,
            "{events:?}"
        );
        let angle = events.iter().find_map(|e| match e {
            Event::HeroAbility(HeroAbilityEvent::LanceGuardImpact {
                source: 1,
                attacker,
                angle,
            }) if *attacker == other => Some(*angle),
            _ => None,
        });
        assert_eq!(angle.is_some(), expected < 100.);
        if let Some(angle) = angle {
            let expected = (4. - enemy.y).atan2(0. - enemy.x);
            assert!((angle - expected).abs() < 0.0001);
        }
    }
    w.kit_on_basic_attack_started(0, 2);
    w.entities.set_position(1, Position { x: 0., y: 10. });
    w.entities.set_position(3, Position { x: 0., y: 6. });
    assert_eq!(w.lance_guard_multiplier(0, other, &mut events), 0.8);
    w.entities.set_position(1, Position { x: 0., y: 11.01 });
    assert_eq!(w.lance_guard_multiplier(0, other, &mut events), 1.);
}

#[test]
fn lance_guard_mitigates_before_barriers_and_tower_mitigation_is_halved() {
    let mut w = aral();
    let mut events = Vec::new();
    {
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        raise_guard(&mut ctx, 1., 0., 2.);
        ctx.grant_barrier(0, 50., 2., None);
    }
    let before = w.entities.hp(0);
    w.apply_damage(
        2,
        1,
        0,
        100.,
        (DamageSchool::Crystal, ImpactEffect::Standard),
        &mut events,
    );
    assert_eq!(w.entities.hp(0), before);
    assert!((w.entities.shield_state(0).barrier - 10.).abs() < 0.001);
    w.apply_damage(
        2,
        1,
        0,
        100.,
        (DamageSchool::Weapon, ImpactEffect::Standard),
        &mut events,
    );
    assert!((before - w.entities.hp(0) - 30.).abs() < 0.001);
    w.entities[1].kind = Kind::Tower;
    assert!((w.lance_guard_multiplier(0, 2, &mut events) - 0.7).abs() < 0.001);
    w.entities[1].kind = Kind::Hero;
    w.entities[0].item_stats.crystal = 300.;
    assert!((w.lance_guard_multiplier(0, 2, &mut events) - 0.1).abs() < 0.001);
    w.entities.set_position(1, Position { x: -2., y: 4. });
    assert_eq!(w.lance_guard_multiplier(0, 2, &mut events), 1.);
    w.command(1, Command::MoveTo(Position { x: 1., y: 4. }))
        .unwrap();
    w.entities.set_position(1, Position { x: 2., y: 4. });
    assert_eq!(w.lance_guard_multiplier(0, 2, &mut events), 1.);
}

#[test]
fn lance_roll_splits_weapon_and_crystal_after_all_spear_hits() {
    for bonus in [0., 55., 125.90909] {
        let mut w = aral();
        let mut events = Vec::new();
        w.entities.set_position(1, Position { x: 6., y: 4. });
        w.entities[0].item_stats.bonus_weapon = bonus;
        w.kit_execute_release(
            0,
            AbilitySlot::C,
            1,
            CastTarget::Point(Position { x: 5., y: 4. }),
            &mut events,
        )
        .unwrap();
        for t in 1..=12 {
            w.tick = t;
            w.tick_hero_kits(&mut events);
            w.advance_spell_family::<KitEffect>(&mut events);
        }
        let id = w.spawn(1, Kind::Minion, 1, Position { x: 6.5, y: 4. }, false);
        for index in [w.index(id).unwrap(), 1] {
            w.entities.set_max_hp(index, 2000.);
            w.entities.set_hp(index, 2000.);
            w.entities[index].stats.armor = 0.;
            w.entities[index].stats.shield = 0.;
        }
        events.clear();
        w.kit_on_basic_attack(0, 1, 200., false, &mut events);
        let damage = events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    effect,
                    presentation: Some(p),
                    ..
                }) => Some((target, effect, p.school, p.unclamped_hp_damage)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut expected = vec![(
            id,
            ImpactEffect::LanceStrike {
                secondary: true,
                empowered: true,
            },
            DamageSchool::Weapon,
            100.,
        )];
        for target in [id, 2] {
            if bonus > 0. {
                expected.push((
                    target,
                    ImpactEffect::LanceRollBonus {
                        follows_weapon: false,
                    },
                    DamageSchool::Weapon,
                    bonus * 0.3,
                ));
            }
            expected.push((
                target,
                ImpactEffect::LanceRollBonus {
                    follows_weapon: bonus > 0.,
                },
                DamageSchool::Crystal,
                100.,
            ));
        }
        assert_eq!(damage.len(), expected.len(), "{damage:?}");
        for ((target, effect, school, n), (t, e, s, amount)) in damage.into_iter().zip(expected) {
            assert_eq!((target, effect, school), (t, e, s));
            assert!((n - amount).abs() < 0.001, "{n} vs {amount}");
        }
    }
}

/// ARAL 02 #27860. A bare minion takes 1.56 times the 261.90909 basic at
/// Rollout level 10. The path hit does not spend the empowered strike.
#[test]
fn lance_rollout_path_hit_has_its_own_effect_and_keeps_the_empowered_strike() {
    let mut w = aral();
    let mut events = Vec::new();
    w.set_named_talent(
        1,
        Some((
            "Talent_Lance_Rollout",
            std::num::NonZeroU8::new(10).unwrap(),
        )),
        GameData::builtin(),
    )
    .unwrap();
    let id = w.spawn(1, Kind::Minion, 1, Position { x: 2.5, y: 4. }, false);
    for index in [w.index(id).unwrap(), 1] {
        w.entities.set_max_hp(index, 2000.);
        w.entities.set_hp(index, 2000.);
        w.entities[index].stats.armor = 0.;
    }
    w.entities[0].stats.weapon = 261.909_1;
    w.kit_execute_release(
        0,
        AbilitySlot::C,
        1,
        CastTarget::Point(Position { x: 5., y: 4. }),
        &mut events,
    )
    .unwrap();
    for t in 1..=12 {
        w.tick = t;
        w.tick_hero_kits(&mut events);
        w.advance_spell_family::<KitEffect>(&mut events);
    }
    let mut hits = events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                effect,
                presentation: Some(p),
                ..
            }) => Some((target, effect, p.school, p.critical, p.unclamped_hp_damage)),
            _ => None,
        })
        .collect::<Vec<_>>();
    hits.sort_by_key(|hit| hit.0);
    assert_eq!(hits.len(), 2, "{hits:?}");
    for (hit, target) in hits.into_iter().zip([2, id]) {
        assert_eq!(
            (hit.0, hit.1, hit.2, hit.3),
            (
                target,
                ImpactEffect::LanceRollout,
                DamageSchool::Weapon,
                false
            )
        );
        assert!((hit.4 - 408.578_2).abs() < 0.001, "{hit:?}");
    }
    assert_eq!(w.entities.hero_kit(0).unwrap().empowered_attacks, 1);
    assert_eq!(
        w.impact_sight(ImpactEffect::LanceRollout),
        crate::ImpactSight::Mutual
    );
}
