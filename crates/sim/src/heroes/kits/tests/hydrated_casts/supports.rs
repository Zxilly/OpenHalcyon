use super::*;

curves! { ADAGIO, A,
    adagio_a_burst_heal_health_ratio, "Burst_Heal_Health_Ratio", [0.09; 5];
    adagio_a_heal_duration, "HealDuration", [3.; 5];
}

curves! { ADAGIO, C,
    adagio_c_stun_duration, "Stun_Duration", [1.6, 2.3, 3.];
}

curves! { AMAEL, A,
    amael_a_chargetime, "Chargetime", [1.4; 5];
    amael_a_duration, "Duration", [5.; 5];
    amael_a_forward_dash_distance, "FORWARD_DASH_DISTANCE", [10., 10., 10., 10., 11.];
    amael_a_forward_dash_time, "FORWARD_DASH_TIME", [0.3; 5];
    amael_a_knockaway_distance, "KNOCKAWAY_DISTANCE", [8.; 5];
    amael_a_knockaway_speed, "KNOCKAWAY_SPEED", [24.; 5];
}

curves! { AMAEL, B,
    amael_b_backwards_dash_time, "BACKWARDS_DASH_TIME", [0.1; 5];
    amael_b_forward_dash_distance, "FORWARD_DASH_DISTANCE", [9.; 5];
    amael_b_forward_dash_time, "FORWARD_DASH_TIME", [0.2; 5];
}

curves! { AMAEL, C,
    amael_c_range, "Range", [7.; 3];
}

curves! { CATHERINE, C,
    catherine_c_range, "Range", [11.; 3];
    catherine_c_silence_duration, "SilenceDuration", [1.5, 2., 2.5];
}

curves! { CHURNWALKER, B,
    churnwalker_b_pull_in_distance, "PullInDistance", [4., 4., 4., 4., 5.];
    churnwalker_b_pull_in_speed, "PullInSpeed", [12.; 5];
}

curves! { CHURNWALKER, C,
    churnwalker_c_stun_duration, "Stun Duration", [1.2, 1.4, 1.6];
    churnwalker_c_travel_time, "TravelTime", [0.3; 3];
}

curves! { FORTRESS, B,
    fortress_b_bleed_duration, "BLEED_DURATION", [5.; 5];
    fortress_b_bleed_slow_at_max_stacks, "BLEED_SLOW_AT_MAX_STACKS", [0.4; 5];
    fortress_b_mortal_wound_duration, "MORTAL_WOUND_DURATION", [5.; 5];
    fortress_b_number_of_attacks_to_proc, "NUMBER_OF_ATTACKS_TO_PROC", [6.; 5];
    fortress_b_slow_duration, "SLOW_DURATION", [2.5; 5];
}

curves! { GLAIVE, A,
    glaive_a_afterburn_buff_duration, "AfterburnBuffDuration", [5.; 5];
    glaive_a_knockback_distance, "Knockback_Distance", [5.5; 5];
    glaive_a_stun_duration, "StunDuration", [0.8; 5];
}

curves! { GRACE, A,
    grace_a_nearby_ally_radius, "NEARBY_ALLY_RADIUS", [12.; 5];
    grace_a_self_duration, "SELF_DURATION", [3.; 5];
}

curves! { GRACE, C,
    grace_c_channel_duration, "CHANNEL_DURATION", [1.8; 3];
}

curves! { HERO057, A,
    hero057_a_range, "RANGE", [9.5; 5];
    hero057_a_shot_speed, "SHOT_SPEED", [24.; 5];
}

curves! { LANCEBALL_LANCE, A,
    lanceball_lance_a_range, "RANGE", [4.5; 5];
    lanceball_lance_a_travel_time, "TRAVEL_TIME", [0.7; 5];
}

curves! { LANCEBALL_LANCE, B,
    lanceball_lance_b_knockback_distance, "KNOCKBACK_DISTANCE", [10.; 5];
    lanceball_lance_b_knockback_speed, "KNOCKBACK_SPEED", [28.; 5];
    lanceball_lance_b_range, "RANGE", [4.5; 5];
}

curves! { LANCEBALL_LANCE, C,
    lanceball_lance_c_range, "RANGE", [5.; 3];
    lanceball_lance_c_travel_time, "TRAVEL_TIME", [0.6; 3];
}

curves! { LANCE, A,
    lance_a_immobilize_duration_cap, "Immobilize Duration Cap", [1.6; 5];
    lance_a_recovery_time_hit, "Recovery Time (Hit)", [0.1; 5];
    lance_a_recovery_time_whiff, "Recovery Time (Whiff)", [0.7; 5];
}

curves! { LANCE, B,
    lance_b_active_damage_reduction_cap, "Active Damage Reduction Cap", [0.9; 5];
    lance_b_guard_time, "GuardTime", [2.; 5];
    lance_b_knockback_distance, "KnockbackDistance", [4.2; 5];
    lance_b_knockback_speed, "KnockbackSpeed", [15.; 5];
    lance_b_wall_stun_duration_cap, "WallStunDurationCap", [1.6; 5];
}

curves! { LANCE, C,
    lance_c_empowered_attack_window, "Empowered Attack Window", [2.; 3];
}

curves! { LORELAI, A,
    lorelai_a_emp_stun_multiplier, "EMP_STUN_MULTIPLIER", [2.; 5];
}

curves! { LORELAI, B,
    lorelai_b_shot_speed, "SHOT_SPEED", [0.8; 5];
    lorelai_b_shot_speed_empowered, "SHOT_SPEED_EMPOWERED", [0.2; 5];
    lorelai_b_slow, "SLOW", [0.2; 5];
    lorelai_b_slow_cap, "SLOW_CAP", [0.5; 5];
    lorelai_b_slow_ratio, "SLOW_RATIO", [0.0002; 5];
    lorelai_b_speed_boost, "SPEED_BOOST", [1., 1.2, 1.4, 1.6, 2.];
}

curves! { LORELAI, C,
    lorelai_c_barrier_ratio, "BARRIER_RATIO", [0.15; 3];
    lorelai_c_duration, "DURATION", [4.; 3];
    lorelai_c_e_duration, "E_DURATION", [6.; 3];
}

curves! { YATES, C,
    yates_c_barrier_healthratio, "BARRIER_HEALTHRATIO", [0.08; 3];
}
