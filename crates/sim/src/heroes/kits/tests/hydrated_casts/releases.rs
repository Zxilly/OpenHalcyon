//! Native abilities.json curves. Change rank two alone and observe the
//! released projectile, scheduled field, or caster's live state.
use super::*;
use crate::heroes::kits::{CELESTE, MAGNUS, SKYE, VARYA, WARHAWK};
use crate::heroes::native::celeste::Blast;
use KitEffectKind as Effect;

fn effects(w: &World) -> impl Iterator<Item = &KitEffect> {
    w.entities.spells::<KitEffect>()
}

fn release_point(w: &mut World, slot: AbilitySlot, x: f32) {
    let aim = CastTarget::Point(Position { x, y: 0. });
    w.kit_execute_release(0, slot, 2, aim, &mut vec![]).unwrap();
}

fn supernova(key: &str, native: f32) -> World {
    let mut w = measured_cast(&CELESTE, A, key, &[native; 5], 0.25);
    w.tick += 12;
    release_point(&mut w, A, EAST.x);
    w
}

fn locked_skye(slot: AbilitySlot, key: &str, ranks: &[f32], value: f32) -> World {
    let (mut w, _, enemy) = matchup(&SKYE, slot, &[]);
    change_curve(&mut w, &SKYE, slot, key, ranks, value);
    let tick = w.tick;
    let kit = w.entities.hero_kit_or_insert(0);
    kit.lock_target_id = enemy;
    kit.lock_target_until = tick + crate::TICK_HZ;
    release_point(&mut w, slot, 40.);
    w
}

fn barrage(key: &str, ranks: &[f32], value: f32) -> World {
    let mut w = measured_cast(&WARHAWK, C, key, ranks, value);
    release_point(&mut w, C, 30.);
    release_point(&mut w, C, 29.);
    w
}

#[test]
fn star_placement() {
    let w = measured_cast(&CELESTE, A, "Range", &[7., 7., 7., 7., 9.], 3.);
    assert_eq!(effects(&w).next().unwrap().position.x, 27.);
}

#[test]
fn star_blast_radius() {
    let w = measured_cast(&CELESTE, A, "Star AOE Range", &[2.1; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::CelesteBlast { radius: 0.25, .. })));
}

#[test]
fn star_minion_damage() {
    let w = measured_cast(&CELESTE, A, "MINION_DAMAGE_REDUCTION", &[0.5; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::CelesteBlast {
            blast: Blast::Star {
                minion_mult: 0.75,
                ..
            },
            ..
        }
    )));
}

#[test]
fn star_structure_reduction() {
    let w = measured_cast(
        &CELESTE,
        A,
        "OutOfRange Structure Reduction",
        &[0.33; 5],
        0.25,
    );
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::CelesteBlast {
            blast: Blast::Star {
                structure_reduction: 0.25,
                ..
            },
            ..
        }
    )));
}

#[test]
fn star_formation() {
    let w = measured_cast(&CELESTE, A, "Star Damage Delay", &[0.6; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::CelesteBlast { release_tick, .. }
            if *release_tick == w.tick + 5
    )));
}

#[test]
fn star_expiry() {
    let w = measured_cast(&CELESTE, A, "Celeste Star Duration", &[10.; 5], 2.);
    assert!(effects(&w).any(|e| e.child.is_some_and(|c| c.until == w.tick + 40)));
}

#[test]
fn nova_delay() {
    let w = supernova("Nova Damage Delay", 0.4);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::CelesteBlast { release_tick, blast: Blast::Star { nova: true, .. }, .. }
            if *release_tick == w.tick + 5
    )));
}

#[test]
fn nova_radius() {
    let w = supernova("Nova AOE Range", 3.5);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::CelesteBlast {
            radius: 0.25,
            blast: Blast::Star { nova: true, .. },
            ..
        }
    )));
}

#[test]
fn spear_reach() {
    let w = measured_cast(&VARYA, A, "Range", &[12., 12., 12., 12., 14.], 4.);
    assert_eq!(effects(&w).next().unwrap().goal.x, 28.);
}

#[test]
fn binding_stun() {
    let w = measured_cast(&MAGNUS, B, "STUN_DURATION", &[0.4, 0.5, 0.6, 0.7, 1.], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::Projectile { stun_ticks: 5, .. })));
}

#[test]
fn oblivion_release() {
    let w = measured_cast(&MAGNUS, C, "CAST_DELAY", &[1.; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::MagnusOblivion { release_tick, .. }
            if *release_tick == w.tick + 5
    )));
}

#[test]
fn camo_grace() {
    let w = measured_cast(&KESTREL, B, "GracePeriodAtStart", &[0.7; 5], 0.25);
    assert_eq!(
        w.entities.hero_kit(0).unwrap().stealth_grace_until,
        w.tick + 5
    );
}

#[test]
fn mist_stun() {
    let w = measured_cast(&KESTREL, B, "StunDuration", &[0.8; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::TrapZone { stun_ticks: 5, .. })));
}

#[test]
fn mist_arming() {
    let w = measured_cast(&KESTREL, B, "TrapArmDuration", &[1.2; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::TrapZone { armed_at, .. }
            if *armed_at == w.tick + 5
    )));
}

#[test]
fn mist_radii() {
    let w = measured_cast(&KESTREL, B, "TrapAOESize", &[3.; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::TrapZone {
            trigger_radius: 0.25,
            blast_radius: 0.25,
            ..
        }
    )));
}

#[test]
fn cannon_center() {
    let w = measured_cast(&BARON, C, "Center Radius", &[2.8; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::DelayedBlast {
            inner_radius: 0.25,
            ..
        }
    )));
}

#[test]
fn cannon_edge() {
    let w = measured_cast(&BARON, C, "Percent Damage At Edge", &[0.65; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::DelayedBlast {
            outer_mult: 0.25,
            ..
        }
    )));
}

#[test]
fn cannon_reveal() {
    let w = measured_cast(&BARON, C, "Reveal Duration", &[3.; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::DelayedBlast {
            reveal_ticks: 5,
            ..
        }
    )));
}

#[test]
fn rocket_reach() {
    let w = measured_cast(&WARHAWK, A, "RANGE", &[9.; 5], 4.);
    assert_eq!(effects(&w).next().unwrap().goal.x, 28.);
}

#[test]
fn rocket_recoil() {
    let w = measured_cast(&WARHAWK, A, "DASH_DISTANCE", &[-4.; 5], -2.);
    assert_eq!(w.entities.position(0).x, 22.);
}

#[test]
fn rocket_recoil_lock() {
    let w = measured_cast(&WARHAWK, A, "DASH_DURATION", &[0.2; 5], 0.5);
    assert_eq!(
        w.entities.hero_kit(0).unwrap().forced_move_lock_until,
        w.tick + 10
    );
}

#[test]
fn grenade_range() {
    let w = measured_cast(&WARHAWK, B, "RANGE", &[9.; 5], 3.);
    assert_eq!(effects(&w).next().unwrap().position.x, 27.);
}

#[test]
fn grenade_stun() {
    let w = measured_cast(
        &WARHAWK,
        B,
        "STUN_DURATION",
        &[0.5, 0.5, 0.5, 0.5, 1.],
        0.25,
    );
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::GroundZone {
            end_stun_ticks: 5,
            ..
        }
    )));
}

#[test]
fn grenade_fuse() {
    let w = measured_cast(&WARHAWK, B, "DURATION", &[5.; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::GroundZone { end_tick, next_tick, .. }
            if *end_tick == w.tick + 5 && end_tick == next_tick
    )));
}

#[test]
fn barrage_aim() {
    let w = measured_cast(&WARHAWK, C, "RANGE", &[18.; 3], 3.);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::WarhawkAim { targets, .. }
            if targets[0].x == 27.
    )));
}

#[test]
fn barrage_burn() {
    let w = barrage("DURATION", &[8.; 3], 2.);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::GroundZone { end_tick, .. }
            if *end_tick == w.tick + 16 + 40
    )));
}

#[test]
fn barrage_slow() {
    let w = barrage("SLOW_STRENGTH", &[0.25, 0.35, 0.45], 0.5);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::GroundZone { slow_pct: 0.5, .. })));
}

#[test]
fn barrage_repeat() {
    let w = barrage("DAMAGE_REDUCTION", &[0.33; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::DelayedBlast {
            bonus_mark: Some((_, -0.75)),
            ..
        }
    )));
}

#[test]
fn suri_missile_radius() {
    let w = locked_skye(B, "MissileAOERadius", &[2.2; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::DelayedBlast { radius: 0.25, .. })));
}

#[test]
fn suri_refund() {
    let w = locked_skye(B, "AbilityAreset", &[0.4, 0.55, 0.7, 0.85, 1.], 0.25);
    assert_eq!(
        w.entities
            .hero_kit(0)
            .unwrap()
            .skye_strike
            .unwrap()
            .refund_seconds,
        1.5
    );
}

#[test]
fn suri_landing() {
    let w = locked_skye(B, "DashSpeed", &[18.; 5], 10.);
    assert_eq!(
        w.entities.hero_kit(0).unwrap().skye_strike.unwrap().landing,
        Some(w.tick + 20)
    );
}

#[test]
fn suri_salvo() {
    let w = locked_skye(B, "NumberOfShots", &[4.; 5], 2.);
    assert_eq!(
        w.entities
            .hero_kit(0)
            .unwrap()
            .skye_strike
            .unwrap()
            .remaining,
        1
    );
}

#[test]
fn suri_first_contact() {
    let w = locked_skye(B, "ShotTravelTime", &[0.7; 5], 0.5);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::DelayedBlast { release_tick, .. }
            if *release_tick == w.tick + 8
    )));
}

#[test]
fn suri_lock_extension() {
    let w = locked_skye(B, "LockOnDurationBonus", &[1., 1.5, 2., 2.5, 4.], 0.5);
    assert_eq!(
        w.entities.hero_kit(0).unwrap().lock_target_until,
        w.tick + 70
    );
}

#[test]
fn volley_lock_range() {
    let w = locked_skye(C, "LockOnMaxDistanceBonus", &[2., 3., 4.], 1.);
    assert_eq!(effects(&w).next().unwrap().position.x, 35.);
}

#[test]
fn volley_first_pulse() {
    let w = locked_skye(C, "DELAY", &[1.3; 3], 0.5);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::SkyeVolley { active_tick, .. }
            if *active_tick == w.tick + 8
    )));
}

#[test]
fn volley_duration() {
    let w = locked_skye(C, "Duration", &[2., 3., 4.], 0.5);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::SkyeVolley { active_tick, end_tick, .. }
            if *end_tick == active_tick + 10
    )));
}

#[test]
fn volley_slow() {
    let w = locked_skye(C, "SlowMagnitude", &[0.55, 0.6, 0.65], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::SkyeVolley { slow: 0.25, .. })));
}

#[test]
fn volley_stun() {
    let w = locked_skye(C, "STUN_DURATION", &[0.5; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(&e.kind, Effect::SkyeVolley { stun_ticks: 5, .. })));
}

#[test]
fn volley_cluster() {
    let w = locked_skye(C, "Cluster Missile Range", &[2.; 3], 12.);
    assert!(effects(&w).any(|e| matches!(
        &e.kind,
        Effect::SkyeVolley {
            shape: crate::SkyeVolleyShape::Cluster,
            ..
        }
    )));
}
