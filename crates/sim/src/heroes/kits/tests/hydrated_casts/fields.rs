//! Check each unscaled release parameter against an independent native
//! curve, changing only rank two. Observe the scheduled effect or live
//! recipient so a fallback value cannot silently replace a loaded row.
use super::*;
use crate::heroes::kits::{CELESTE, LYRA, VARYA};
use crate::heroes::native::celeste::Blast;

fn buff(w: &World, stat: BuffStatKind) -> (f32, u64) {
    let b = w
        .entities
        .hero_kit(0)
        .unwrap()
        .buffs
        .iter()
        .find(|b| b.stat == stat)
        .unwrap();
    (b.amount, b.until - w.tick)
}

fn effects(w: &World) -> impl Iterator<Item = &KitEffect> {
    w.entities.spells::<KitEffect>()
}

#[test]
fn wrath_stacks_on_ally() {
    let (mut w, ally, _) = matchup(&ADAGIO, B, &[]);
    change_curve(
        &mut w,
        &ADAGIO,
        B,
        "EmpoweredAttackStacks",
        &[5.0, 5.0, 5.0, 5.0, 7.0],
        3.,
    );
    w.kit_execute_release(0, B, 2, CastTarget::Entity(ally), &mut vec![])
        .unwrap();
    let recipient = w
        .entities
        .hero_kit(w.entities.gameplay_index(ally).unwrap())
        .unwrap();
    assert_eq!(recipient.empowered_attacks, 3);
}

#[test]
fn wrath_expiry_on_ally() {
    let (mut w, ally, _) = matchup(&ADAGIO, B, &[]);
    change_curve(&mut w, &ADAGIO, B, "Stack_Duration", &[6.0; 5], 0.25);
    w.kit_execute_release(0, B, 2, CastTarget::Entity(ally), &mut vec![])
        .unwrap();
    let recipient = w
        .entities
        .hero_kit(w.entities.gameplay_index(ally).unwrap())
        .unwrap();
    assert_eq!(recipient.empowered_until, w.tick + 5);
}

#[test]
fn pursuit_speed() {
    let w = measured_cast(&CATHERINE, A, "SpeedBoostStrength", &[2.75; 5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::ActionSpeed), (0.25, 30));
}

#[test]
fn pursuit_speed_duration() {
    let w = measured_cast(
        &CATHERINE,
        A,
        "SpeedBoostDuration",
        &[1.5, 1.5, 1.5, 1.5, 2.0],
        0.25,
    );
    assert_eq!(buff(&w, BuffStatKind::ActionSpeed), (2.75, 5));
}

#[test]
fn pursuit_attack_window() {
    let w = measured_cast(
        &CATHERINE,
        A,
        "StunWindow",
        &[1.5, 1.5, 1.5, 1.5, 2.0],
        0.25,
    );
    assert_eq!(w.entities.hero_kit(0).unwrap().empowered_until, w.tick + 5);
}

#[test]
fn pursuit_attack_range() {
    let w = measured_cast(&CATHERINE, A, "BonusBasicAttackRange", &[1.0; 5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::AttackRange), (0.25, 30));
}

#[test]
fn pursuit_stun() {
    let w = measured_cast(
        &CATHERINE,
        A,
        "StunDuration",
        &[0.7, 0.7, 0.7, 0.7, 0.8],
        0.25,
    );
    assert_eq!(w.entities.hero_kit(0).unwrap().empowered_stun_sec, 0.25);
}

#[test]
fn stormguard_expiry() {
    let w = measured_cast(&CATHERINE, B, "BubbleDuration", &[4.0; 5], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::GroundZone {end_tick, ..} if end_tick == w.tick + 5)
    ));
}

#[test]
fn stormguard_burn_radius() {
    let w = measured_cast(&CATHERINE, B, "BurnRange", &[3.2; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.25, .. })));
}

#[test]
fn fairy_dust_radius() {
    let w = measured_cast(&FLICKER, B, "Range", &[4.0; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.25, .. })));
}

#[test]
fn fairy_dust_expiry() {
    let w = measured_cast(&FLICKER, B, "DUST_DURATION", &[3.0; 5], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::GroundZone {end_tick, ..} if end_tick == w.tick + 5)
    ));
}

#[test]
fn fairy_dust_slow() {
    let w = measured_cast(
        &FLICKER,
        B,
        "SlowStrength",
        &[0.4, 0.45, 0.5, 0.55, 0.65],
        0.25,
    );
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone { slow_pct: 0.25, .. }))
    );
}

#[test]
fn portal_exit_distance() {
    let w = measured_cast(&LYRA, C, "Range", &[10.0, 20.0, 30.0], 4.);
    assert_eq!(
        effects(&w)
            .filter(|e| matches!(e.kind, KitEffectKind::LyraPortal { .. })
                && e.goal.dist(e.position) == 4.)
            .count(),
        2
    );
}

#[test]
fn portal_expiry() {
    let w = measured_cast(&LYRA, C, "Portal Duration", &[8.5; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::LyraPortal {end_tick, opens_at, ..} if end_tick == opens_at + 5)));
}

#[test]
fn portal_radius() {
    let w = measured_cast(&LYRA, C, "Portal Radius", &[1.2; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::LyraPortal { radius: 0.25, .. })));
}

#[test]
fn portal_boost() {
    let w = measured_cast(&LYRA, C, "Decaying Speed Boost", &[2.4; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::LyraPortal { speed: 0.25, .. })));
}

#[test]
fn portal_boost_duration() {
    let w = measured_cast(&LYRA, C, "Speed Boost Duration", &[1.0; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::LyraPortal {
            speed_duration: 0.25,
            ..
        }
    )));
}

#[test]
fn portal_enemy_delay() {
    let w = measured_cast(&LYRA, C, "Portal Enemy Use Delay", &[1.0; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::LyraPortal {enemy_open_tick, opens_at, ..} if enemy_open_tick == opens_at + 5)));
}

#[test]
fn portal_use_cooldown() {
    let w = measured_cast(&LYRA, C, "Portal Use Cooldown", &[4.5; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::LyraPortal {
            cooldown_ticks: 5,
            ..
        }
    )));
}

#[test]
fn discord_flight_distance() {
    let w = measured_cast(&VIOLA, B, "Range", &[11.0; 5], 4.);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::Projectile {..} if e.goal.dist(e.position) == 4.)
    ));
}

#[test]
fn discord_slow_strength() {
    let w = measured_cast(
        &VIOLA,
        B,
        "SLOW_STRENGTH",
        &[0.25, 0.3, 0.35, 0.4, 0.45],
        0.25,
    );
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::Projectile { slow_pct: 0.25, .. }))
    );
}

#[test]
fn discord_slow_duration() {
    let w = measured_cast(&VIOLA, B, "SLOW_DURATION", &[1.0, 1.0, 1.0, 1.0, 1.5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::Projectile { slow_ticks: 5, .. })));
}

#[test]
fn cloud_haste_duration() {
    let w = measured_cast(&HERO057, C, "DURATION", &[5.0; 3], 0.25);
    assert_eq!(buff(&w, BuffStatKind::AttackSpeed), (0.4, 5));
}

#[test]
fn cloud_expiry() {
    let w = measured_cast(&HERO057, C, "CLOUD_DURATION", &[5.0; 3], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::GroundZone {end_tick, ..} if end_tick == w.tick + 5)
    ));
}

#[test]
fn cloud_radius() {
    let w = measured_cast(&HERO057, C, "Radius", &[4.0; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.25, .. })));
}

#[test]
fn cloud_attack_rate() {
    let w = measured_cast(&HERO057, C, "ATTACKSPEED", &[0.3, 0.4, 0.5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::AttackSpeed), (0.25, 100));
}

#[test]
fn cloud_movement_bonus() {
    let w = measured_cast(&HERO057, C, "MOVESPEED_BONUS", &[2.0; 3], 0.25);
    assert_eq!(buff(&w, BuffStatKind::MoveSpeedFlat), (0.25, 100));
}

#[test]
fn skedaddle_immunity() {
    let w = measured_cast(&GWEN, B, "CC Immunity Duration", &[0.5; 5], 0.25);
    assert_eq!(
        w.entities.hero_kit(0).unwrap().unstoppable_until,
        w.tick + 5
    );
}

#[test]
fn skedaddle_speed() {
    let w = measured_cast(
        &GWEN,
        B,
        "Speed Boost Amount",
        &[2.5, 2.8, 3.1, 3.4, 4.0],
        0.25,
    );
    assert_eq!(buff(&w, BuffStatKind::ActionSpeed), (0.25, 44));
}

#[test]
fn skedaddle_speed_duration() {
    let w = measured_cast(&GWEN, B, "Speed Boost Duration", &[2.2; 5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::ActionSpeed), (2.8, 5));
}

#[test]
fn twirly_death_attack_count() {
    let w = measured_cast(&KOSHKA, B, "Empowered_Attack_Stacks", &[2.0; 5], 4.);
    assert_eq!(w.entities.hero_kit(0).unwrap().empowered_attacks, 4);
}

#[test]
fn twirly_death_attack_window() {
    let w = measured_cast(&KOSHKA, B, "Stack_Duration", &[4.0; 5], 0.25);
    assert_eq!(w.entities.hero_kit(0).unwrap().empowered_until, w.tick + 5);
}

#[test]
fn twirly_death_short_radius_excludes_the_enemy() {
    let w = measured_cast(&KOSHKA, B, "DamageRadius", &[3.9; 5], 0.25);
    assert_eq!(w.entities.status(0).barrier, 0.);
}

#[test]
fn flask_range() {
    let w = measured_cast(&SILVERNAIL, B, "RANGE", &[9.0, 9.0, 9.0, 9.0, 11.0], 4.);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast {..} if e.position.dist(w.entities.position(0)) == 4.)));
}

#[test]
fn flask_radius() {
    let w = measured_cast(&SILVERNAIL, B, "IMPACT_RADIUS", &[3.0; 5], 0.25);
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast { radius: 0.25, .. }))
    );
}

#[test]
fn flask_flight() {
    let w = measured_cast(&SILVERNAIL, B, "SHOT_TRAVEL_TIME", &[0.6; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast {release_tick, ..} if release_tick == w.tick + 5)));
}

#[test]
fn flask_expiry_after_impact() {
    let w = measured_cast(&SILVERNAIL, B, "DAMAGE_DURATION", &[4.0; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone {end_tick, ..} if end_tick == w.tick + 12 + 5)));
}

#[test]
fn flask_haste() {
    let w = measured_cast(&SILVERNAIL, B, "BONUS_MSPD_STRENGTH", &[1.0; 5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::MoveSpeedFlat), (0.25, 24));
}

#[test]
fn flask_haste_duration() {
    let w = measured_cast(&SILVERNAIL, B, "BONUS_MSPD_DURATION", &[1.2; 5], 0.25);
    assert_eq!(buff(&w, BuffStatKind::MoveSpeedFlat), (1., 5));
}

#[test]
fn collapse_delay() {
    let w = measured_cast(&CELESTE, B, "Damage Delay", &[0.8; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::CelesteBlast {release_tick, ..} if release_tick == w.tick + 5)));
}

#[test]
fn collapse_radius() {
    let w = measured_cast(&CELESTE, B, "Damage Range", &[2.1; 5], 0.25);
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::CelesteBlast { radius: 0.25, .. }))
    );
}

#[test]
fn collapse_stun() {
    let w = measured_cast(
        &CELESTE,
        B,
        "StunDuration",
        &[1.0, 1.0, 1.0, 1.0, 1.5],
        0.25,
    );
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::CelesteBlast {
            blast: Blast::Collapse { stun_ticks: 5 },
            ..
        }
    )));
}

#[test]
fn seed_sprout_tick() {
    let w = measured_cast(&PETAL, A, "DelayBeforeSpawnMinion", &[1.0; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::PetalSeed {sprout_tick, ..} if sprout_tick == w.tick + 5)));
}

#[test]
fn seed_armed_tick() {
    let w = measured_cast(&PETAL, A, "DelayBeforeExplode", &[1.2; 5], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::PetalSeed {armed_tick, ..} if armed_tick == w.tick + 5)
    ));
}

#[test]
fn seed_end_tick() {
    let w = measured_cast(&PETAL, A, "Seed Lifetime", &[12.0; 5], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::PetalSeed {end_tick, ..} if end_tick == w.tick + 5)
    ));
}

#[test]
fn dark_field_radius() {
    let w = measured_cast(&SAMUEL, B, "Dark Field Radius", &[6.0; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.25, .. })));
}

#[test]
fn dark_field_drift() {
    let w = measured_cast(&SAMUEL, B, "Dark Field Speed", &[2.8; 5], 2.5);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::GroundZone {
            drift_dx: 0.125,
            drift_dy: 0.,
            ..
        }
    )));
}

#[test]
fn dark_field_formation() {
    let w = measured_cast(&SAMUEL, B, "Dark Field Formation Time", &[0.4; 5], 0.25);
    assert!(effects(&w).any(
        |e| matches!(e.kind, KitEffectKind::GroundZone {next_tick, ..} if next_tick == w.tick + 5)
    ));
}

#[test]
fn dark_field_minion_reduction() {
    let w = measured_cast(&SAMUEL, B, "MINION_DAMAGE_REDUCTION", &[0.5; 5], 0.25);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::GroundZone {
            minion_mult: 0.75,
            ..
        }
    )));
}

#[test]
fn oblivion_warning() {
    let w = measured_cast(&SAMUEL, C, "Warning Time", &[1.0; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast {release_tick, ..} if release_tick == w.tick + 5)));
}

#[test]
fn oblivion_radius() {
    let w = measured_cast(&SAMUEL, C, "Radius", &[4.0; 3], 0.25);
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast { radius: 0.25, .. }))
    );
}

#[test]
fn oblivion_sleep() {
    let w = measured_cast(&SAMUEL, C, "CC Duration", &[2.0, 2.5, 3.0], 0.25);
    assert!(
        effects(&w).any(|e| matches!(e.kind, KitEffectKind::DelayedBlast { sleep_ticks: 5, .. }))
    );
}

#[test]
fn recursion_full_charge() {
    let w = measured_cast(&VARYA, B, "TIME_TO_FULL_CHARGE", &[0.9; 5], 0.25);
    assert_eq!(w.entities.hero_kit(0).unwrap().timers[0], w.tick + 5);
}

#[test]
fn recursion_recast_window() {
    let w = measured_cast(&VARYA, B, "CHARGE_AND_DASH_WINDOW", &[3.0; 5], 0.25);
    assert_eq!(w.entities.hero_kit(0).unwrap().recast_until[1], w.tick + 5);
}

#[test]
fn anvil_strike_radius() {
    let w = measured_cast(&VARYA, C, "PER_STRIKE_RADIUS", &[1.6, 1.8, 2.0], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::VaryaStrike { radius: 0.25, .. })));
}

#[test]
fn anvil_windup_subtracted_from_delay() {
    let w = measured_cast(&VARYA, C, "CAST_DURATION", &[2.4; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::VaryaStrike {warning_tick, ..} if warning_tick == w.tick + 55)));
}

#[test]
fn anvil_first_warning() {
    let w = measured_cast(&VARYA, C, "FIRST_STRIKE_DELAY", &[3.0; 3], 4.);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::VaryaStrike {warning_tick, ..} if warning_tick == w.tick + 32)));
}

#[test]
fn anvil_second_warning() {
    let w = measured_cast(&VARYA, C, "STRIKE_AGAIN_DELAY", &[1.2; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::VaryaStrike {warning_tick, ..} if warning_tick == w.tick + 17)));
}

#[test]
fn anvil_warning_to_impact() {
    let w = measured_cast(&VARYA, C, "PER_STRIKE_WARNING", &[0.8; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(e.kind, KitEffectKind::VaryaStrike {impact_tick, warning_tick, ..} if impact_tick == warning_tick + 5)));
}

#[test]
fn anvil_repeat_damage() {
    let w = measured_cast(&VARYA, C, "REPEAT_DAMAGE_REDUCED", &[0.5; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::VaryaStrike {
            repeat_mult: 0.25,
            ..
        }
    )));
}

#[test]
fn anvil_minion_damage() {
    let w = measured_cast(&VARYA, C, "MINION_DAMAGE", &[0.5; 3], 0.25);
    assert!(effects(&w).any(|e| matches!(
        e.kind,
        KitEffectKind::VaryaStrike {
            minion_mult: 0.25,
            ..
        }
    )));
}

#[test]
fn on_point_short_reach_earns_no_focus() {
    let (mut w, _, enemy) = matchup(&BLACKFEATHER, B, &[]);
    change_curve(
        &mut w,
        &BLACKFEATHER,
        B,
        "Range",
        &[7.0, 7.0, 7.0, 7.0, 9.0],
        0.25,
    );
    w.set_kit_resource(0, 0., 0., &mut vec![]);
    let point = w
        .entities
        .position(w.entities.gameplay_index(enemy).unwrap());
    w.kit_execute_release(0, B, 2, CastTarget::Point(point), &mut vec![])
        .unwrap();
    assert_eq!(w.kit_resource(w.entities[0].id), 0.);
}

#[test]
fn on_point_barrier_flat() {
    let (mut w, _, enemy) = matchup(&BLACKFEATHER, B, &[]);
    change_curve(
        &mut w,
        &BLACKFEATHER,
        B,
        "BarrierGainOnHitHero",
        &[125.0, 200.0, 275.0, 350.0, 425.0],
        75.,
    );
    w.set_kit_resource(0, 0., 0., &mut vec![]);
    let point = w
        .entities
        .position(w.entities.gameplay_index(enemy).unwrap());
    w.kit_execute_release(0, B, 2, CastTarget::Point(point), &mut vec![])
        .unwrap();
    assert_eq!(w.entities.status(0).barrier, 95.);
}

#[test]
fn on_point_barrier_health_ratio() {
    let (mut w, _, enemy) = matchup(&BLACKFEATHER, B, &[]);
    change_curve(
        &mut w,
        &BLACKFEATHER,
        B,
        "BarrierHealthRatio",
        &[0.05; 5],
        0.25,
    );
    w.set_kit_resource(0, 0., 0., &mut vec![]);
    let point = w
        .entities
        .position(w.entities.gameplay_index(enemy).unwrap());
    w.kit_execute_release(0, B, 2, CastTarget::Point(point), &mut vec![])
        .unwrap();
    assert_eq!(w.entities.status(0).barrier, 300.);
}

#[test]
fn on_point_refund() {
    let (mut w, _, enemy) = matchup(&BLACKFEATHER, B, &[]);
    change_curve(
        &mut w,
        &BLACKFEATHER,
        B,
        "FocusGainOnHitHero",
        &[40.0; 5],
        13.,
    );
    w.set_kit_resource(0, 0., 0., &mut vec![]);
    let point = w
        .entities
        .position(w.entities.gameplay_index(enemy).unwrap());
    w.kit_execute_release(0, B, 2, CastTarget::Point(point), &mut vec![])
        .unwrap();
    assert_eq!(w.kit_resource(w.entities[0].id), 13.);
}

#[test]
fn on_point_barrier_lifetime() {
    let (mut w, _, enemy) = matchup(&BLACKFEATHER, B, &[]);
    change_curve(
        &mut w,
        &BLACKFEATHER,
        B,
        "BARRIER_DURATION",
        &[2.0; 5],
        0.25,
    );
    w.set_kit_resource(0, 0., 0., &mut vec![]);
    let point = w
        .entities
        .position(w.entities.gameplay_index(enemy).unwrap());
    w.kit_execute_release(0, B, 2, CastTarget::Point(point), &mut vec![])
        .unwrap();
    assert_eq!(w.entities.status(0).barrier_until, w.tick + 5);
}
