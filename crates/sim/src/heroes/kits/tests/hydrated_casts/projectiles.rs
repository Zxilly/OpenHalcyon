//! Compare the actual projectile (including queued volleys) with an
//! independently edited rank two and the unmodified embedded curve.
use super::*;
use crate::heroes::kits::{CAINE, KARAS, KINETIC, MAGNUS, MALENE, MIHO};

fn shots(world: &World) -> impl Iterator<Item = &KitEffectKind> {
    world
        .entities
        .spells::<KitEffect>()
        .map(|effect| match &effect.kind {
            KitEffectKind::ScheduledProjectile { shot, .. } => shot.as_ref(),
            kind => kind,
        })
}

fn speed(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: f32, count: usize) {
    for embedded in [false, true] {
        let (mut w, _, enemy) = matchup(hero, slot, &[(key, native, 10.)]);
        if embedded {
            std::sync::Arc::make_mut(&mut w.abilities).hero_kits = Some(HeroKitBook::builtin());
        }
        let target = if hero.hero_id == KINETIC.hero_id && slot == C {
            CastTarget::Entity(enemy)
        } else {
            CastTarget::Point(EAST)
        };
        w.kit_execute_release(0, slot, 2, target, &mut vec![])
            .unwrap();
        let expected = if embedded { native } else { 10. } / crate::TICK_HZ as f32;
        let speeds: Vec<_> = shots(&w)
            .map(|shot| match shot {
                KitEffectKind::Projectile { speed_per_tick, .. }
                | KitEffectKind::Homing { speed_per_tick, .. } => *speed_per_tick,
                _ => panic!("unexpected shot {shot:?}"),
            })
            .collect();
        assert_eq!(speeds, vec![expected; count]);
    }
}

#[test]
fn shimmer_blade_flight_speed() {
    speed(&ANKA, A, "Shot Speed", 25., 1);
}

#[test]
fn knife_fan_flight_speed() {
    speed(&ANKA, B, "Shot Speed", 35., 5);
}

#[test]
fn plasma_driver_flight_speed() {
    speed(&KINETIC, A, "SHOT_SPEED", 24., 1);
}

#[test]
fn charged_blast_flight_speed() {
    speed(&KINETIC, C, "SHOT_SPEED", 35., 1);
}

#[test]
fn tsukuyomi_flight_speed() {
    speed(&MIHO, C, "PROJECTILE_SPEED", 18., 1);
}

#[test]
fn rebuke_flight_speed() {
    speed(&SILVERNAIL, C, "SHOT_SPEED", 22., 1);
}

#[test]
fn aces_high_flight_speed() {
    speed(&GWEN, C, "Shot Speed", 18., 1);
}

#[test]
fn gust_flight_speed() {
    speed(&KARAS, A, "A_BladeSpeed", 22., 1);
}

#[test]
fn devils_dust_flight_speed() {
    speed(&KARAS, C, "SpeedBlade", 32., 10);
}

#[test]
fn mystic_missile_flight_speed() {
    speed(&MAGNUS, A, "MAIN_SHOTSPEED", 20., 1);
}

#[test]
fn light_ribbon_flight_speed() {
    speed(&MALENE, A, "Shot Speed", 12., 1);
}

#[test]
fn spitfire_flight_speed() {
    speed(&SKAARF, A, "SHOT_SPEED", 14.5, 1);
}

fn volley(
    hero: &HeroKitSpec,
    slot: AbilitySlot,
    key: &str,
    native: &[f32],
    value: f32,
    count: usize,
    check: fn(&KitEffectKind) -> bool,
) {
    let w = measured_cast(hero, slot, key, native, value);
    assert_eq!(shots(&w).count(), count);
    for shot in shots(&w) {
        assert!(check(shot), "{shot:?}");
    }
}

#[test]
fn knife_fan_repeated_hit() {
    volley(&ANKA, B, "ExtraHitModifier", &[0.4; 5], 0.25, 5, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                impact: ProjectileImpact::AnkaKnife { extra_hit: 0.25 },
                ..
            }
        )
    });
}

#[test]
fn triple_tap_slow() {
    volley(
        &CAINE,
        A,
        "SLOW_STRENGTH",
        &[0.3, 0.35, 0.4, 0.45, 0.6],
        0.125,
        3,
        |shot| {
            matches!(
                shot,
                KitEffectKind::Projectile {
                    slow_pct: 0.125,
                    slow_ticks: 40,
                    ..
                }
            )
        },
    );
}

#[test]
fn triple_tap_slow_lifetime() {
    volley(&CAINE, A, "SLOW_DURATION", &[2.; 5], 0.25, 3, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                slow_ticks: 5,
                slow_pct: 0.35,
                ..
            }
        )
    });
}

#[test]
fn rebuke_wall_stun() {
    volley(
        &SILVERNAIL,
        C,
        "STUN_DURATION",
        &[0.6, 0.8, 1.],
        0.25,
        1,
        |shot| {
            matches!(
                shot,
                KitEffectKind::Projectile {
                    impact: ProjectileImpact::SilvernailBolt { stun: 0.25, .. },
                    ..
                }
            )
        },
    );
}

#[test]
fn aces_high_stun() {
    volley(
        &GWEN,
        C,
        "Stun Duration",
        &[0.9, 1.2, 1.5],
        0.25,
        1,
        |shot| matches!(shot, KitEffectKind::Projectile { stun_ticks: 5, .. }),
    );
}

#[test]
fn gust_slow() {
    volley(&KARAS, A, "A_Slow", &[0.12; 5], 0.25, 1, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                slow_pct: 0.25,
                slow_ticks: 35,
                ..
            }
        )
    });
}

#[test]
fn gust_slow_lifetime() {
    volley(
        &KARAS,
        A,
        "A_Slow_Duration",
        &[1.5, 1.75, 2., 2.25, 2.5],
        0.25,
        1,
        |shot| {
            matches!(
                shot,
                KitEffectKind::Projectile {
                    slow_ticks: 5,
                    slow_pct: 0.12,
                    ..
                }
            )
        },
    );
}

#[test]
fn devils_dust_slow() {
    volley(&KARAS, C, "C_Slow", &[0.12; 3], 0.25, 10, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                slow_pct: 0.25,
                slow_ticks: 24,
                ..
            }
        )
    });
}

#[test]
fn devils_dust_slow_lifetime() {
    volley(&KARAS, C, "C_Slow_Duration", &[1.2; 3], 0.25, 10, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                slow_ticks: 5,
                slow_pct: 0.12,
                ..
            }
        )
    });
}

#[test]
fn light_ribbon_root() {
    volley(
        &MALENE,
        A,
        "Root Duration",
        &[1., 1., 1., 1., 1.5],
        0.25,
        1,
        |shot| matches!(shot, KitEffectKind::Projectile { root_ticks: 5, .. }),
    );
}

#[test]
fn spitfire_repeat_damage() {
    volley(&SKAARF, A, "DECAY", &[0.85; 5], 0.25, 1, |shot| {
        matches!(
            shot,
            KitEffectKind::Projectile {
                repeat_mult: 0.25,
                minion_mult: 0.5,
                ..
            }
        )
    });
}

#[test]
fn spitfire_minion_damage() {
    volley(
        &SKAARF,
        A,
        "MINION_DAMAGE_REDUCTION",
        &[0.5; 5],
        0.25,
        1,
        |shot| {
            matches!(
                shot,
                KitEffectKind::Projectile {
                    minion_mult: 0.25,
                    repeat_mult: 0.85,
                    ..
                }
            )
        },
    );
}

#[test]
fn glimmershot_splash_radius() {
    volley(&KESTREL, A, "SplashRadius", &[1.; 5], 0.25, 1, |shot| {
        matches!(
            shot,
            KitEffectKind::KestrelGlimmerArrow {
                splash_radius: 0.25,
                splash_distance: 3.,
                ..
            }
        )
    });
}

#[test]
fn glimmershot_splash_distance() {
    volley(&KESTREL, A, "SplashDistance", &[3.; 5], 0.25, 1, |shot| {
        matches!(
            shot,
            KitEffectKind::KestrelGlimmerArrow {
                splash_radius: 1.,
                splash_distance: 0.25,
                ..
            }
        )
    });
}

#[test]
fn devils_dust_only_every_fourth_blade_bursts() {
    let w = measured_cast(&KARAS, C, "AreaOfEffect", &[2.5; 3], 0.5);
    let mut radii = shots(&w)
        .map(|shot| match shot {
            KitEffectKind::Projectile { splash_radius, .. } => *splash_radius,
            _ => panic!("unexpected shot {shot:?}"),
        })
        .collect::<Vec<_>>();
    radii.sort_by(f32::total_cmp);
    assert_eq!(radii, [0., 0., 0., 0., 0., 0., 0., 0., 0.5, 0.5]);
}

#[test]
fn glimmershot_scales_the_impact_without_scaling_splash() {
    let w = measured_cast(
        &KESTREL,
        A,
        "ImpactDamage",
        &[1.05, 1.1, 1.15, 1.2, 1.3],
        0.5,
    );
    let expected = w.entities[0].weapon_power() * 0.5;
    assert!(
        matches!(shots(&w).next(), Some(KitEffectKind::KestrelGlimmerArrow {
            impact_dmg, ..
        }) if *impact_dmg == expected)
    );
}

#[test]
fn ylva_charge_slow_falls_back_to_the_shipped_row() {
    for embedded in [false, true] {
        let (mut w, ..) = matchup(&YLVA, A, &[("SelfSlowPercent", 0.3, 0.125)]);
        if embedded {
            std::sync::Arc::make_mut(&mut w.abilities).hero_kits = Some(HeroKitBook::builtin());
        }
        w.kit_execute_release(0, A, 2, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        assert_eq!(
            w.entities.hero_kit(0).unwrap().values[2],
            if embedded { 0.3 } else { 0.125 }
        );
    }
}

#[test]
fn ylva_missing_slow_preserves_a_custom_charge_duration() {
    let (mut w, ..) = matchup(&YLVA, A, &[("Duration", 6., 2.)]);
    let book = std::sync::Arc::make_mut(&mut w.abilities)
        .hero_kits
        .as_mut()
        .unwrap();
    let hero = book.heroes.get_mut(YLVA.hero_id).unwrap();
    let charge = hero.abilities.get_mut(YLVA.a.ability_id).unwrap();
    charge.vars.remove("SelfSlowPercent").unwrap();
    w.kit_execute_release(0, A, 2, CastTarget::SelfCast, &mut vec![])
        .unwrap();
    let kit = w.entities.hero_kit(0).unwrap();
    assert_eq!(kit.values[2], 0.3);
    assert_eq!(kit.marks[&marks::YLVA_CHARGING].until, w.tick + 40);
}

#[test]
fn ylva_without_a_book_uses_the_embedded_overdrive_windup() {
    let (mut w, ..) = matchup(&YLVA, A, &[]);
    std::sync::Arc::make_mut(&mut w.abilities).hero_kits = None;
    let mut events = vec![];
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    YLVA.a.custom_exec.unwrap()(&mut ctx, A, 5, CastTarget::SelfCast).unwrap();
    let kit = w.entities.hero_kit(0).unwrap();
    assert_eq!(kit.values[2], 0.3);
    assert_eq!(kit.marks[&marks::YLVA_WINDUP].until, w.tick + 24);
}

#[test]
fn ylva_charge_windup_and_cancel_window_use_separate_deadlines() {
    let (mut w, ..) = matchup(&YLVA, A, &[("Duration", 6., 2.)]);
    change_curve(
        &mut w,
        &YLVA,
        A,
        "FullChargeTime",
        &[1.6, 1.6, 1.6, 1.6, 1.2],
        0.25,
    );
    w.kit_execute_release(0, A, 2, CastTarget::SelfCast, &mut vec![])
        .unwrap();
    let kit = w.entities.hero_kit(0).unwrap();
    assert_eq!(kit.marks[&marks::YLVA_WINDUP].until, w.tick + 5);
    assert_eq!(kit.marks[&marks::YLVA_CHARGING].until, w.tick + 40);
    assert_eq!(kit.recast_until[0], w.tick + 40);
}

#[test]
fn charged_plasma_uses_driver_flight_and_dash_control_rows() {
    let (mut w, ..) = matchup(
        &KINETIC,
        A,
        &[("EMP_SHOT_SPEED", 24., 10.), ("EMP_BONUS_RANGE", 3., 2.)],
    );
    change_curve(&mut w, &KINETIC, B, "EMP_SLOW_DURATION", &[1.; 5], 0.25);
    for (key, value) in [("EMP_SLOW_STRENGTH", 0.125), ("EMP_DAMAGE_AMP", 0.5)] {
        change_curve(
            &mut w,
            &KINETIC,
            B,
            key,
            &[0.3, 0.35, 0.4, 0.45, 0.5],
            value,
        );
    }
    let mut events = vec![];
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    ctx.add_mark(0, marks::CHARGED_KINETIC, 1, 1, 3.);
    let base =
        ctx.vars("Ability__Kinetic__A", 2)
            .dmg(0, [60., 100., 140., 180., 260.], 1.4, 0.8, 0.);
    KINETIC.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Point(EAST)).unwrap();
    let shot = w.entities.spells::<KitEffect>().next().unwrap();
    assert_eq!(shot.position.dist(shot.goal), 13.);
    assert!(matches!(shot.kind, KitEffectKind::Projectile {
        speed_per_tick: 0.5, slow_ticks: 5, slow_pct: 0.125, damage, ..
    } if damage == base * 1.5));
}

#[test]
fn charged_blast_multiplies_each_consumed_tracer_once() {
    let damage = |stacks| {
        let (mut w, _, enemy) = matchup(&KINETIC, C, &[("DAMAGE_MULTIPLIER_PER_STACK", 0.25, 0.5)]);
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        ctx.add_mark(0, marks::TRACER_SHOTS, stacks, 4, 3.);
        KINETIC.c.custom_exec.unwrap()(&mut ctx, C, 2, CastTarget::Entity(enemy)).unwrap();
        assert_eq!(ctx.mark_stacks(0, marks::TRACER_SHOTS), 0);
        match shots(&w).next().unwrap() {
            KitEffectKind::Homing {
                impact: HomingImpact::KineticChargedBlast { damage },
                ..
            } => *damage,
            other => panic!("unexpected shot {other:?}"),
        }
    };
    assert_eq!(damage(4), 2. * damage(1));
}

#[test]
fn ylva_fully_charged_shot_keeps_the_ranked_stun() {
    let (mut w, ..) = release(&YLVA, A, &[("StunDuration", 1., 0.25)]);
    w.tick += 32;
    let shot = crate::heroes::kits::ylva_release_charge(
        &mut HeroKitContext::new(&mut w, &mut vec![], 0),
        crate::ProjectileId::Hero(1),
        0.,
    )
    .unwrap();
    assert_eq!(shot.stun, 0.25);
}

#[test]
fn ylva_lunge_binds_both_speed_bonuses_to_one_timer() {
    let (mut w, _, enemy) = matchup(&YLVA, B, &[("SpeedBuffDuration", 3., 0.25)]);
    change_curve(
        &mut w,
        &YLVA,
        B,
        "BonusAttackSpeed",
        &[0.4, 0.45, 0.5, 0.55, 0.6],
        0.125,
    );
    change_curve(
        &mut w,
        &YLVA,
        B,
        "BonusMoveSpeed",
        &[1.5, 1.5, 1.5, 1.5, 2.],
        0.75,
    );
    w.kit_execute_release(0, B, 2, CastTarget::Entity(enemy), &mut vec![])
        .unwrap();
    let buffs = &w.entities.hero_kit(0).unwrap().buffs;
    for (stat, amount) in [
        (BuffStatKind::AttackSpeed, 0.125),
        (BuffStatKind::MoveSpeedFlat, 0.75),
    ] {
        assert!(
            buffs
                .iter()
                .any(|b| b.stat == stat && b.amount == amount && b.until == w.tick + 5)
        );
    }
}

#[test]
fn ylva_lunge_only_multiplies_damage_against_immobilized_targets() {
    let hit = |locked, bonus| {
        let (mut w, _, enemy) = matchup(&YLVA, B, &[("DamageMultiplier", 0.75, bonus)]);
        let victim = w.index(enemy).unwrap();
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        if locked {
            ctx.apply_stun(victim, 1.);
        }
        YLVA.b.custom_exec.unwrap()(&mut ctx, B, 2, CastTarget::Entity(enemy)).unwrap();
        events
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::Damage { target, amount, .. }) if *target == enemy => {
                    Some(*amount)
                }
                _ => None,
            })
            .unwrap()
    };
    let base = hit(false, 1.);
    assert_eq!(hit(false, 0.), base);
    assert_eq!(hit(true, 1.), base * 2.);
}
