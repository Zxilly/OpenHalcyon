//! Unscaled cast, impact and stance parameters from the shipped CE ability rows.
use super::super::super::{BAPTISTE, CAINE, KARAS, KINETIC, LYRA, MAGNUS, MIHO, SKYE, VARYA, VOX};
use super::*;

curves! { ALPHA, B,
    alpha_b_health_cost, "Health Cost", [0.02; 5];
    alpha_b_health_cost_pct_inc_per_stack, "Health Cost Pct Inc Per Stack", [0.02; 5];
    alpha_b_stacks_duration, "Stacks Duration", [8.; 5];
    alpha_b_max_stacks, "Max Stacks", [4.; 5];
}

curves! { ANKA, A,
    anka_a_speed_amount, "Speed Amount", [3.; 5];
    anka_a_speed_duration, "Speed Duration", [2.; 5];
    anka_a_target_mark_dur, "TARGET_MARK_DUR", [2.8; 5];
    anka_a_blink_avail_dur, "BLINK_AVAIL_DUR", [2.5; 5];
}

curves! { BAPTISTE, B,
    baptiste_b_tether_duration, "TETHER_DURATION", [2.5; 5];
    baptiste_b_tether_radius, "TETHER_RADIUS", [4.; 5];
    baptiste_b_stun_duration, "StunDuration", [1.2, 1.2, 1.2, 1.2, 1.5];
}

curves! { BAPTISTE, C,
    baptiste_c_debuff_duration, "DEBUFF_DURATION", [1., 1.3, 1.6];
}

curves! { CAINE, A,
    caine_a_range, "RANGE", [8.0, 8.0, 8.0, 8.0, 9.5];
}

curves! { GRUMPJAW, A,
    grumpjaw_a_minion_damage_multiplier, "Minion Damage Multiplier", [0.5; 5];
}

curves! { GWEN, B,
    gwen_b_no_travel_duration, "No Travel Duration", [5.; 5];
    gwen_b_passive_speed_boost, "Passive Speed Boost", [0.6; 5];
}

curves! { IDRIS, A,
    idris_a_barrier_duration, "Barrier Duration", [2.; 5];
}

curves! { INARA, C,
    inara_c_range, "RANGE", [14.0; 3];
    inara_c_decaying_mspd_strength, "DECAYING_MSPD_STRENGTH", [2.5; 3];
    inara_c_mspd_duration, "MSPD_DURATION", [7.0, 8.0, 9.0];
    inara_c_dash_available_duration, "DASH_AVAILABLE_DURATION", [10.0; 3];
}

curves! { ISHTAR, B,
    ishtar_b_damage_reduction, "DAMAGE_REDUCTION", [0.25; 5];
}

curves! { KARAS, B,
    karas_b_forward_dash_distance, "FORWARD_DASH_DISTANCE", [7.0; 5];
    karas_b_forward_dash_time, "FORWARD_DASH_TIME", [0.32; 5];
}

curves! { KINETIC, B,
    kinetic_b_emp_stun_duration, "EMP_STUN_DURATION", [0.2; 5];
}

curves! { KINETIC, C,
    kinetic_c_range, "RANGE", [20.0; 3];
}

curves! { KOSHKA, B,
    koshka_b_barrier_duration, "BARRIER_DURATION", [2.0; 5];
}

curves! { KRUL, B,
    krul_b_lifesteal_per_stack, "LIFESTEAL_PER_STACK", [0.05, 0.05, 0.05, 0.05, 0.075];
}

curves! { LANCE, B,
    lance_b_guard_arc_degrees, "Guard Arc Degrees", [120.; 5];
    lance_b_passive_damage_reduction_cap, "Passive Damage Reduction Cap", [0.5; 5];
    lance_b_turret_mitigation, "Turret Mitigation", [0.5; 5];
}

curves! { LYRA, A,
    lyra_a_range, "Range", [10.0, 10.0, 10.0, 10.0, 12.0];
}

curves! { MAGNUS, A,
    magnus_a_spread_shotspeed, "SPREAD_SHOTSPEED", [12.; 5];
}

curves! { MAGNUS, C,
    magnus_c_marked_multiplier, "MARKED_MULTIPLIER", [0.5; 3];
}

curves! { MIHO, A,
    miho_a_range, "Range", [9.0; 5];
}

curves! { MIHO, B,
    miho_b_timeout_window, "TIMEOUT_WINDOW", [1.5; 5];
    miho_b_range, "RANGE", [9.0; 5];
}

curves! { MIHO, C,
    miho_c_range, "RANGE", [25.0; 3];
}

curves! { PETAL, A,
    petal_a_land_mine_radius, "LandMine Radius", [1.9; 5];
    petal_a_explosion_radius, "Explosion Radius", [1.9; 5];
    petal_a_knock_back_range, "KnockBackRange", [1.0; 5];
}

curves! { PETAL, C,
    petal_c_explode_radius, "Explode Radius", [5.0; 3];
    petal_c_slow, "Slow", [0.3; 3];
}

curves! { RINGO, B,
    ringo_b_speed_buff_duration, "SpeedBuffDuration", [4.; 5];
    ringo_b_bonus_aspdstrength, "BonusASPDStrength", [0.3, 0.4, 0.5, 0.6, 0.8];
    ringo_b_bonus_mspdstrength, "BonusMSPDStrength", [0.5, 0.5, 0.5, 0.5, 0.8];
}

curves! { RINGO, C,
    ringo_c_impact_splash_radius, "ImpactSplashRadius", [3.5; 3];
    ringo_c_burn_duration, "Burn_Duration", [4.0; 3];
}

curves! { RONA, A,
    rona_a_range, "Range", [8.; 5];
    rona_a_dash_duration, "DashDuration", [0.5; 5];
    rona_a_first_impact_radius, "FirstImpactRadius", [1.9; 5];
    rona_a_rage_per_hero_hit, "RagePerHeroHit", [25., 25., 25., 25., 35.];
    rona_a_ruptured_ground_delay, "RupturedGroundDelay", [0.8; 5];
    rona_a_ground_rupture_duration, "Ground_Rupture_Duration", [3.; 5];
    rona_a_fortified_health_strength, "Fortified_Health_Strength", [50., 70., 90., 110., 150.];
    rona_a_fortified_health_duration, "Fortified_Health_Duration", [4.; 5];
    rona_a_ground_rupture_slow_strength, "Ground_Rupture_Slow_Strength", [0.4; 5];
}

curves! { RONA, C,
    rona_c_fortified_health_strength, "FortifiedHealthStrength", [50.0, 100.0, 150.0];
    rona_c_fortified_health_duration, "FortifiedHealthDuration", [1.0; 3];
    rona_c_damage_radius, "DamageRadius", [1.9; 3];
}

curves! { SAMUEL, A,
    samuel_a_range, "Range", [10.; 5];
    samuel_a_delay_before_second_shot, "Delay Before Second Shot", [1.; 5];
    samuel_a_speed_boost_while_firing, "Speed Boost While Firing", [1.2; 5];
    samuel_a_empowered_splash_radius, "Empowered Splash Radius", [3.; 5];
}

curves! { SAMUEL, B,
    samuel_b_range, "Range", [14.0, 18.0, 22.0, 26.0, 30.0];
}

curves! { SANFENG, A,
    sanfeng_a_counter_bonus, "COUNTER_BONUS", [1.5; 5];
    sanfeng_a_stun_duration, "STUN_DURATION", [0.6, 0.7, 0.8, 0.9, 1.0];
    sanfeng_a_stance_duration, "STANCE_DURATION", [0.9; 5];
    sanfeng_a_overdrive_duration, "OVERDRIVE_DURATION", [2.; 5];
}

curves! { SANFENG, B,
    sanfeng_b_range, "RANGE", [9.0; 5];
}

curves! { SANFENG, C,
    sanfeng_c_damage_radius, "DAMAGE_RADIUS", [6.5; 3];
    sanfeng_c_stun_duration, "STUN_DURATION", [1.6; 3];
}

curves! { SAW, A,
    saw_a_leapback_speed, "LeapbackSpeed", [18.0; 5];
    saw_a_leapback_distance, "LeapbackDistance", [6.8; 5];
    saw_a_attack_override_duration, "AttackOverrideDuration", [2.2; 5];
    saw_a_speed_boost_cap, "Speed_Boost_Cap", [3.0; 5];
}

curves! { SAW, C,
    saw_c_splash_radius, "SPLASH_RADIUS", [3.0; 3];
}

curves! { SILVERNAIL, A,
    silvernail_a_tripwire_max_allowed, "TRIPWIRE_MAX_ALLOWED", [3.; 5];
}

curves! { SILVERNAIL, C,
    silvernail_c_range, "RANGE", [9.0; 3];
    silvernail_c_minimum_knockback, "MINIMUM_KNOCKBACK", [2.2; 3];
}

curves! { SKAARF, B,
    skaarf_b_duration_on_fire, "DurationOnFire", [5., 5., 5., 5., 7.];
    skaarf_b_duration, "Duration", [8., 8., 8., 8., 10.];
    skaarf_b_slow, "Slow", [0.4; 5];
    skaarf_b_slow_on_fire, "SlowOnFire", [0.2; 5];
    skaarf_b_minion_dmg_reduce, "MinionDmgReduce", [0.5; 5];
}

curves! { SKAARF, C,
    skaarf_c_speed_boost, "SPEED_BOOST", [1.0; 3];
    skaarf_c_ticks_per_second, "TICKS_PER_SECOND", [6.; 3];
    skaarf_c_nonhero_damage_reduction, "Nonhero_Damage_Reduction", [0.5; 3];
}

curves! { SKYE, A,
    skye_a_max_duration, "MAX_DURATION", [3.; 5];
    skye_a_maximum_slow_strength, "Maximum_Slow_Strength", [0.6; 5];
}

curves! { VARYA, B,
    varya_b_redash_window, "REDASH_WINDOW", [1.8; 5];
    varya_b_quick_spear_window, "QUICK_SPEAR_WINDOW", [2.5; 5];
}

curves! { VOX, A,
    vox_a_dash_shot_additional_range, "Dash Shot Additional Range", [2.0; 5];
}

curves! { VOX, B,
    vox_b_bounce_bonus_damage, "BounceBonusDamage", [15.0, 30.0, 45.0, 60.0, 90.0];
    vox_b_bonus_resonance_range, "BONUS_RESONANCE_RANGE", [0.0, 0.0, 0.0, 0.0, 2.0];
}

curves! { YLVA, B,
    ylva_b_range, "Range", [5.5, 5.5, 5.5, 5.5, 7.5];
}
