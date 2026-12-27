//! Each unscaled CE parameter must follow the loaded rank (including
//! overdrive), and recover the same curve if a partial book omits the row.
use super::*;

fn check(hero: &HeroKitSpec, slot: AbilitySlot, key: &'static str, ranks: &[f32]) {
    let (mut world, ..) = matchup(hero, slot, &[]);
    let ability = match slot {
        A => hero.a.ability_id,
        B => hero.b.ability_id,
        C => hero.c.ability_id,
    };
    let read = |world: &mut World, expected: &[f32]| {
        let mut events = Vec::new();
        let ctx = HeroKitContext::new(world, &mut events, 0);
        for (i, &value) in expected.iter().enumerate() {
            let rank = u8::try_from(i + 1).unwrap();
            assert_eq!(
                ctx.vars(ability, rank).ranked(key),
                value,
                "{ability} {key} rank {rank}"
            );
        }
    };
    read(&mut world, ranks);
    let mut edited = ranks.to_vec();
    edited[1] += 0.125;
    change_curve(&mut world, hero, slot, key, ranks, edited[1]);
    read(&mut world, &edited);
    std::sync::Arc::make_mut(&mut world.abilities)
        .hero_kits
        .as_mut()
        .unwrap()
        .heroes
        .get_mut(hero.hero_id)
        .unwrap()
        .abilities
        .get_mut(ability)
        .unwrap()
        .vars
        .remove(key)
        .unwrap();
    read(&mut world, ranks);
}

macro_rules! curves {
    ($hero:ident, $slot:ident, $($test:ident, $key:literal, $ranks:expr;)+) => {
        $(
            #[test]
            fn $test() {
                check(&$hero, $slot, $key, &$ranks);
            }
        )+
    };
}

curves! { LEO, B,
    leo_b_range, "RANGE", [8.; 5];
    leo_b_dash_speed, "DASH_SPEED", [25.; 5];
    leo_b_slow_duration, "SLOW_DURATION", [1.5, 1.5, 1.5, 1.5, 2.0];
}

curves! { LEO, C,
    leo_c_empowered_boost, "EMPOWERED_BOOST", [0.1, 0.15, 0.2];
    leo_c_a_bleed_duration, "A_BLEED_DURATION", [3.; 3];
    leo_c_dash_speed, "DASH_SPEED", [30.; 3];
    leo_c_empower_duration, "EMPOWER_DURATION", [6.; 3];
}

curves! { OZO, B,
    ozo_b_fortified_health_duration, "FortifiedHealthDuration", [1.5; 5];
    ozo_b_bounce_radius, "BounceRadius", [2.0; 5];
    ozo_b_intermediate_bounce_slow, "IntermediateBounceSlow", [0.6; 5];
    ozo_b_slow_duration, "SlowDuration", [1.; 5];
    ozo_b_final_radius, "FinalRadius", [3.9; 5];
    ozo_b_speed_boost_cap, "Speed_Boost_Cap", [4.5; 5];
    ozo_b_speed_boost_duration_cap, "SpeedBoostDurationCap", [2.5; 5];
}

curves! { OZO, C,
    ozo_c_stun_duration, "StunDuration", [0.8; 3];
    ozo_c_roll_speed, "RollSpeed", [20.0; 3];
    ozo_c_roll_duration, "RollDuration", [1.0; 3];
    ozo_c_primary_target_fling_distance, "PrimaryTargetFlingDistance", [2.5; 3];
    ozo_c_secondary_target_fling_distance, "SecondaryTargetFlingDistance", [2.5; 3];
}

curves! { REIM, A,
    reim_a_radius, "Radius", [2.; 5];
    reim_a_first_hit_delay, "First Hit Delay", [0.5; 5];
    reim_a_second_hit_delay, "Second Hit Delay", [1.; 5];
    reim_a_range, "Range", [6.0, 6.0, 6.0, 6.0, 8.0];
}

curves! { REIM, C,
    reim_c_delay_before_spawn, "Delay Before Spawn", [0.6; 3];
    reim_c_spawn_warning_delay, "Spawn Warning Delay", [0.8; 3];
    reim_c_damage_at_edge, "Damage at Edge", [0.5; 3];
    reim_c_stun_radius, "Stun Radius", [2.; 3];
    reim_c_aoe_radius, "AOE Radius", [3.5; 3];
    reim_c_stun_duration, "Stun Duration", [0.9, 1.2, 1.5];
    reim_c_slow_magnitude, "Slow Magnitude", [0.8; 3];
    reim_c_max_slow_duration, "Max Slow Duration", [4., 5., 6.];
    reim_c_min_slow_duration, "Min Slow Duration", [2., 3., 4.];
}

curves! { SHIN, A,
    shin_a_bonus_range, "BonusRange", [8.0, 8.0, 8.0, 8.0, 9.0];
    shin_a_range, "Range", [7.0, 7.0, 7.0, 7.0, 8.0];
}

curves! { SHIN, B,
    shin_b_b_slow, "B_Slow", [0.3, 0.325, 0.35, 0.375, 0.4];
    shin_b_b_slow_duration, "B_Slow_Durartion", [3.0, 3.0, 3.0, 3.0, 3.5];
    shin_b_root_duration, "Root_Duration", [0.7, 0.7, 0.7, 0.7, 1.0];
}

curves! { SHIN, C,
    shin_c_range, "RANGE", [7.; 3];
}

curves! { TONY, A,
    tony_a_stun_duration, "STUN_DURATION", [0.8, 0.8, 0.8, 0.8, 1.2];
    tony_a_dash_distance, "DASH_DISTANCE", [3.5; 5];
    tony_a_dash_speed, "DASH_SPEED", [20.; 5];
    tony_a_empower_duration, "EMPOWER_DURATION", [4.0; 5];
    tony_a_bonus_attack_speed, "BONUS_ATTACK_SPEED", [0.4, 0.5, 0.6, 0.7, 0.8];
    tony_a_movementspeed_amount, "MOVEMENTSPEED_AMOUNT", [2.0, 2.25, 2.5, 2.75, 3.0];
}

curves! { TONY, B,
    tony_b_damage_reduction, "DAMAGE_REDUCTION", [0.25; 5];
    tony_b_startup_delay, "STARTUP_DELAY", [0.8; 5];
    tony_b_taunt_duration, "TAUNT_DURATION", [1.2, 1.2, 1.2, 1.2, 1.6];
    tony_b_duration_weaponratio_cap, "DURATION_WEAPONRATIO_CAP", [200.; 5];
    tony_b_duration_weaponratio, "DURATION_WEAPONRATIO", [0.004; 5];
    tony_b_duration_cap, "DURATION_CAP", [2.; 5];
}

curves! { TONY, C,
    tony_c_knockaway_radius, "KNOCKAWAY_RADIUS", [3.5; 3];
    tony_c_knockaway_distance, "KNOCKAWAY_DISTANCE", [8.0, 13.0, 18.0];
    tony_c_knockaway_stun_duration, "KNOCKAWAY_STUN_DURATION", [0.3; 3];
    tony_c_movementspeed_amount, "MOVEMENTSPEED_AMOUNT", [2.0, 2.25, 2.5];
    tony_c_attackspeed_amount, "ATTACKSPEED_AMOUNT", [0.5, 0.6, 0.7];
    tony_c_selfbuff_duration, "SELFBUFF_DURATION", [4.0; 3];
    tony_c_knockaway_speed, "KNOCKAWAY_SPEED", [15.; 3];
}
