//! Unscaled movement, timing, control and resource curves from CE abilities.json.
use super::super::super::{ARDAN, CAINE, VOX};
use super::*;

curves! { ALPHA, A,
    alpha_a_shot_speed, "Shot Speed", [30.0; 5];
    alpha_a_movement_animation_delay, "Movement Animation Delay", [0.2; 5];
    alpha_a_recovery_animation_delay, "Recovery Animation Delay", [0.4; 5];
}

curves! { ALPHA, B,
    alpha_b_post_damage_delay, "Post Damage Delay", [0.2; 5];
    alpha_b_dash_speed, "Dash Speed", [16.0; 5];
    alpha_b_bcooldown_per_default_attack, "-BCooldown per Default Attack", [1.0, 1.0, 1.0, 1.0, 1.2];
    alpha_b_bonus_damage_per_stack, "Bonus Damage Per Stack", [0.11, 0.11, 0.11, 0.11, 0.15];
}

curves! { AMAEL, B,
    amael_b_backwards_dash_distance, "BACKWARDS_DASH_DISTANCE", [-2.0; 5];
}

curves! { ARDAN, A,
    ardan_a_dash_speed, "DashSpeed", [16.0; 5];
    ardan_a_barrier_strength_on_self, "BarrierStrengthOnSelf", [0.5; 5];
    ardan_a_speed_boost_on_self, "SpeedBoostOnSelf", [1.0; 5];
    ardan_a_speed_boost_on_ally, "SpeedBoostOnAlly", [2.0; 5];
    ardan_a_barrier_strength, "BarrierStrength", [80.0, 120.0, 160.0, 200.0, 240.0];
    ardan_a_barrier_health_ratio, "Barrier_Health_Ratio", [0.35; 5];
    ardan_a_barrier_duration, "Barrier_Duration", [2.0; 5];
    ardan_a_speed_boost_duration, "SpeedBoostDuration", [2.0; 5];
    ardan_a_damage_radius, "DamageRadius", [5.0; 5];
    ardan_a_slow_strength, "SlowStrength", [0.25; 5];
    ardan_a_slow_duration, "SlowDuration", [2.0; 5];
    ardan_a_overdrive_vengeance_gain, "Overdrive_Vengeance_Gain", [0.5; 5];
    ardan_a_vengence_gain_when_hit, "VengenceGainWhenHit", [-0.05, -0.1, -0.15, -0.2, -0.3];
}

curves! { ARDAN, B,
    ardan_b_dash_speed, "DashSpeed", [18.0; 5];
    ardan_b_overdrive_bonus_damage_percent, "Overdrive_Bonus_Damage_Percent", [0.15; 5];
    ardan_b_post_travel_lock, "PostTravelLock", [0.2; 5];
    ardan_b_cooldown_reduc_per_basic_attack_crit, "CooldownReducPerBasicAttackCrit", [0.075; 5];
    ardan_b_cooldown_reduc_per_basic_attack, "CooldownReducPerBasicAttack", [0.05; 5];
}

curves! { ARDAN, C,
    ardan_c_arena_spawn_delay, "ArenaSpawnDelay", [1.0; 3];
    ardan_c_arena_duration, "ArenaDuration", [6.0; 3];
    ardan_c_post_travel_lock, "PostTravelLock", [0.2; 3];
    ardan_c_bcooldown_set_to, "BCooldownSetTo", [0.0; 3];
    ardan_c_arena_radius, "ArenaRadius", [7.0; 3];
    ardan_c_arena_wall_thickness, "ArenaWallThickness", [1.0; 3];
    ardan_c_stun_duration, "StunDuration", [0.6, 0.9, 1.2];
    ardan_c_stun_immunity_duration, "StunImmunityDuration", [2.2; 3];
}

curves! { BARON, B,
    baron_b_jump_speed, "Jump Speed", [13.0; 5];
    baron_b_quick_attack_duration, "Quick Attack Duration", [2.1; 5];
}

curves! { CAINE, B,
    caine_b_attack_cooldown_reduction, "ATTACK_COOLDOWN_REDUCTION", [1.0; 5];
}

curves! { CAINE, C,
    caine_c_execute_threshold, "EXECUTE_THRESHOLD", [0.15, 0.175, 0.2];
}

curves! { GLAIVE, B,
    glaive_b_cleave_damage, "CleaveDamage", [0.3, 0.35, 0.4, 0.45, 0.65];
}

curves! { GLAIVE, C,
    glaive_c_damage_radius, "Damage_Radius", [5.4; 3];
    glaive_c_first_swing_damage_mult, "FirstSwingDamageMult", [0.7; 3];
    glaive_c_second_swing_damage_mult, "SecondSwingDamageMult", [0.2; 3];
    glaive_c_third_swing_damage_mult, "ThirdSwingDamageMult", [0.1; 3];
    glaive_c_second_swing_delay, "SecondSwingDelay", [0.2; 3];
    glaive_c_third_swing_delay, "ThirdSwingDelay", [0.1; 3];
    glaive_c_number_of_swings, "NumberOfSwings", [3.0; 3];
    glaive_c_post_cast_lock, "PostCastLock", [0.2; 3];
}

curves! { GWEN, A,
    gwen_a_slow_duration, "Slow_Duration", [2.0; 5];
    gwen_a_slow_cap, "Slow Cap", [0.65; 5];
}

curves! { IDRIS, B,
    idris_b_stamina_from_hero_impacts, "Stamina From Hero Impacts", [10.0; 5];
}

curves! { IDRIS, C,
    idris_c_leap_off_enemy_time_window, "Leap Off Enemy Time Window", [1.2; 3];
    idris_c_leap_off_ally_time_window, "Leap Off Ally Time Window", [2.8; 3];
    idris_c_sweep_radius, "Sweep Radius", [4.0; 3];
    idris_c_crystal_path_leap_off_distance, "Crystal Path Leap Off Distance", [6.0; 3];
    idris_c_crystal_path_leap_off_duration, "Crystal Path Leap Off Duration", [0.5; 3];
    idris_c_weapon_path_leap_off_distance, "Weapon Path Leap Off Distance", [3.5; 3];
    idris_c_weapon_path_leap_off_duration, "Weapon Path Leap Off Duration", [0.4; 3];
}

curves! { INARA, A,
    inara_a_range, "RANGE", [5.0; 5];
    inara_a_slow_duration, "SLOW_DURATION", [1.5; 5];
    inara_a_slow_strength, "SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5];
}

curves! { INARA, B,
    inara_b_range, "RANGE", [5.0; 5];
    inara_b_knockback_distance, "KNOCKBACK_DISTANCE", [6.0; 5];
    inara_b_stun_duration, "STUN_DURATION", [0.5; 5];
    inara_b_enemy_mark_duration, "ENEMY_MARK_DURATION", [3.0; 5];
    inara_b_dash_distance, "DASH_DISTANCE", [-4.5; 5];
    inara_b_dash_time, "DASH_TIME", [0.2; 5];
}

curves! { KRUL, B,
    krul_b_max_stacks, "MAX_STACKS", [8.0; 5];
}

curves! { OZO, A,
    ozo_a_combo_window_duration, "ComboWindowDuration", [5.0; 5];
    ozo_a_hero_vs_non_heroes, "HERO_VS_NON_HEROES", [0.3; 5];
}

curves! { RINGO, C,
    ringo_c_burn_radius, "BurnRadius", [3.0; 3];
}

curves! { RONA, B,
    rona_b_rage_gain_on_hit, "RageGainOnHit", [5.0, 10.0, 15.0, 20.0, 25.0];
    rona_b_second_hit_window, "SecondHitWindow", [3.0; 5];
    rona_b_speed_boost_strength, "SpeedBoostStrength", [1.5; 5];
    rona_b_rage_spent_multiplier, "Rage_Spent_Multiplier", [0.01; 5];
}

curves! { SAW, B,
    saw_b_ticks_during_channel, "TicksDuringChannel", [6.0; 5];
    saw_b_minion_damage_reduction, "MINION_DAMAGE_REDUCTION", [0.5; 5];
}

// The C slot owns admission and billing. All songs read their effects
// from C0, including the chords dispatched through C2, C3 and C4.
static VIOLA_SONG: HeroKitSpec = {
    let mut song = VIOLA;
    song.c.ability_id = "Ability__Viola__C0";
    song
};

curves! { VIOLA_SONG, C,
    viola_c_cleanse_duration, "CLEANSE_DURATION", [0.5; 3];
    viola_c_move_speed_duration, "MOVE_SPEED_DURATION", [3.0; 3];
    viola_c_atk_cdr_duration, "ATK_CDR_DURATION", [5.0; 3];
    viola_c_drowsy_duration, "DROWSY_DURATION", [3.0; 3];
    viola_c_sleep_duration, "SLEEP_DURATION", [3.0; 3];
    viola_c_song_down_time, "SONG_DOWN_TIME", [45.0; 3];
}

curves! { VOX, A,
    vox_a_damage_scaling, "Damage Scaling", [0.5, 0.6, 0.7, 0.8, 1.0];
}

curves! { YLVA, B,
    ylva_b_dash_travel_time, "DashTravelTime", [0.3; 5];
}

curves! { YLVA, C,
    ylva_c_arm_duration, "ArmDuration", [2.0; 3];
    ylva_c_root_duration, "RootDuration", [1.6, 1.8, 2.0];
}
