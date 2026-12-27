//! Native control, travel and defense rows. The parent harness repeats
//! each release with the hydrated row removed and with only rank two edited.
use super::*;
use crate::heroes::kits::{KINETIC, MALENE};

impl Cast {
    fn hook(&self) -> (f32, f32) {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::Projectile { speed_per_tick, .. } => {
                    Some((e.goal.x, speed_per_tick))
                }
                _ => None,
            })
            .unwrap()
    }

    fn fish(&self) -> (f32, u64, u64) {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::DelayedBlast {
                    stun_ticks,
                    release_tick,
                    ..
                } => Some((e.position.x, stun_ticks, release_tick - self.w.tick)),
                _ => None,
            })
            .unwrap()
    }

    fn pull_duration(&self) -> f32 {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::PhinnHook { pull_duration, .. } => Some(pull_duration),
                _ => None,
            })
            .unwrap()
    }

    fn wolf_pull_speed(&self) -> f32 {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::Projectile {
                    impact: ProjectileImpact::YatesHook { pull_speed, .. },
                    ..
                } => Some(pull_speed),
                _ => None,
            })
            .unwrap()
    }

    fn beam_range(&self) -> f32 {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::ChannelBeam { range, .. } => Some(range),
                _ => None,
            })
            .unwrap()
    }

    fn fortified(&self, base: f32, health: f32, defense: f32) -> bool {
        let stats = &self.w.entities[0].stats;
        self.kit().fortified_health
            == base + self.w.entities.max_hp(0) * health + (stats.armor + stats.shield) * defense
    }
}

curves! { ADAGIO, A,
    gift_burn_radius(Origin, "BurnRadius", [5.0; 5], 1.)
        => |c: &Cast| c.slow(), 1.;
    gift_burn_duration(Origin, "BurnDuration", [5.0, 5.5, 6.0, 6.5, 7.0], 4.)
        => |c: &Cast| c.w.entities.hero_kit(c.victim).unwrap().marks[&marks::ARCANE_FIRE].until - c.w.tick, 80;
    gift_slow(Origin, "Slow_Strength", [0.7; 5], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    gift_slow_time(Origin, "Slow_Duration", [0.9; 5], 1.25)
        => |c: &Cast| c.slow_ticks(), 25;
}

curves! { ADAGIO, C,
    verse_health(Origin, "FortifiedHealthStrength", [300.0, 550.0, 800.0], 250.)
        => |c: &Cast| c.kit().fortified_health, 250.;
    verse_radius(Origin, "EffectRadius", [9.0; 3], 1.)
        => |c: &Cast| c.hit(), false;
}

curves! { CHURNWALKER, A,
    chain_velocity(Far, "Shot Speed", [22.; 5], 10.)
        => |c: &Cast| c.hook().1, 0.5;
    chain_distance(Far, "Range", [8.5, 8.5, 8.5, 8.5, 9.5], 4.)
        => |c: &Cast| c.hook().0, 28.;
}

curves! { PHINN, A,
    quibble_time(Origin, "CCDuration", [1.1; 5], 1.25)
        => |c: &Cast| c.slow_ticks(), 25;
    quibble_slow(Origin, "SlowAmount", [0.55, 0.6, 0.65, 0.7, 0.0], 0.25)
        => |c: &Cast| c.slow(), 0.75;
}

curves! { PHINN, B,
    polite_pull(Origin, "PullInSpeed", [12.; 5], 10.)
        => |c: &Cast| c.speed(c.victim), 10.;
    polite_radius(Origin, "Range", [8.0; 5], 1.)
        => |c: &Cast| c.hit(), false;
    polite_base(Origin, "Fortified Health Base", [100.0, 125.0, 150.0, 175.0, 225.0], 200.)
        => |c: &Cast| c.fortified(200.,0.05,0.18), true;
    polite_health(Origin, "MaxHealthScaling", [0.05; 5], 0.1)
        => |c: &Cast| c.fortified(125.,0.1,0.18), true;
    polite_defense(Origin, "DefenseFinnStatScaling", [0.18; 5], 0.25)
        => |c: &Cast| c.fortified(125.,0.05,0.25), true;
    polite_duration(Origin, "Duration", [2.0, 2.0, 2.0, 2.0, 3.0], 1.25)
        => |c: &Cast| c.kit().fortified_until - c.w.tick, 25;
}

curves! { PHINN, C,
    forced_accord_pull(Far, "PullDuration", [0.41; 3], 0.75)
        => |c: &Cast| c.pull_duration(), 0.75;
}

curves! { YATES, A,
    wolf_velocity(Far, "SHOT_SPEED", [28.; 5], 10.)
        => |c: &Cast| c.hook().1, 0.5;
    wolf_distance(Far, "RANGE", [9.5; 5], 4.)
        => |c: &Cast| c.hook().0, 28.;
    wolf_pull(Far, "PULL_SPEED", [35.; 5], 11.)
        => |c: &Cast| c.wolf_pull_speed(), 11.;
}

curves! { YATES, C,
    landing_range(Far, "RANGE", [180.; 3], 4.)
        => |c: &Cast| c.w.entities.position(0).x, 28.;
    landing_barrier(Origin, "BARRIER_DURATION", [3.; 3], 1.25)
        => |c: &Cast| c.kit().marks[&marks::YATES_LANDING_BARRIER].until - c.w.tick, 25;
    landing_radius(Origin, "IMPACT_RADIUS", [6.0; 3], 1.)
        => |c: &Cast| c.hit(), false;
    landing_slow(Origin, "SLOW_STRENGTH", [0.3, 0.4, 0.5], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    landing_slow_time(Origin, "SLOW_DURATION", [3.; 3], 1.25)
        => |c: &Cast| c.slow_ticks(), 25;
}

curves! { LORELAI, A,
    fish_range(Far, "RANGE", [8.0, 8.0, 8.0, 8.0, 9.5], 4.)
        => |c: &Cast| c.fish().0, 28.;
    fish_stun(Origin, "STUN_DURATION", [0.5; 5], 0.75)
        => |c: &Cast| c.fish().1, 16;
    fish_scaling(Origin, "STUN_DURATION_RATIO", [0.0002; 5], 0.002)
        => |c: &Cast| c.fish().1, 16;
    fish_cap(Origin, "STUN_DURATION_CAP", [1.; 5], 0.25)
        => |c: &Cast| c.fish().1, 5;
    fish_delay(Origin, "REG_DELAY_TIME", [0.8; 5], 1.25)
        => |c: &Cast| c.fish().2, 25;
}

curves! { ISHTAR, B,
    whirl_slow(Origin, "SLOW_STRENGTH", [0.45, 0.45, 0.45, 0.45, 0.6], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    whirl_slow_time(Origin, "SLOW_DURATION", [2.; 5], 1.25)
        => |c: &Cast| c.slow_ticks(), 25;
    whirl_radius(Origin, "DAMAGE_RADIUS", [3.5; 5], 1.)
        => |c: &Cast| c.hit(), false;
    whirl_boost(Origin, "SPEEDBOOST", [2.; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
    whirl_boost_time(Origin, "SPEEDBOOST_DURATION", [2.; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 25;
}

curves! { MALENE, B,
    light_duration(Origin, "Duration", [3.0; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 25;
    light_speed(Origin, "Movespeed Boost", [0.8, 1.0, 1.2, 1.4, 1.8], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
}

curves! { PETAL, B,
    trampoline_reach(Far, "MOVE_DISTANCE", [6.5; 5], 3.5)
        => |c: &Cast| c.speed(0), 5.;
    trampoline_travel(Far, "Dash Duration", [0.7; 5], 0.5)
        => |c: &Cast| c.speed(0), 13.;
}

curves! { KINETIC, B,
    plasma_distance(Far, "RANGE", [4.5; 5], 3.)
        => |c: &Cast| c.w.entities.position(0).x, 27.;
    plasma_time(Far, "DASH_DURATION", [0.2; 5], 0.5)
        => |c: &Cast| c.speed(0), 9.;
    plasma_swap(Far, "ABILITY_SWAP_DURATION", [3.0; 5], 1.25)
        => |c: &Cast| c.kit().marks[&marks::CHARGED_KINETIC].until - c.w.tick, 25;
}

curves! { KOSHKA, C,
    frenzy_stun(Enemy, "Stun_Duration", [2.2; 3], 1.25)
        => |c: &Cast| c.stun_ticks(), 25;
    frenzy_range(Enemy, "Range", [6.; 3], 4.)
        => |c: &Cast| c.beam_range(), 4.;
}

curves! { REZA, B,
    trouble_time(Far, "DASH_DURATION", [0.2; 5], 0.5)
        => |c: &Cast| c.speed(0), 12.;
    trouble_window(Far, "EMPOWERED_DURATION", [3.0; 5], 1.25)
        => |c: &Cast| c.kit().empowered_until - c.w.tick, 25;
}

curves! { VOX, A,
    zoom_distance(Far, "Dash Distance", [3.8; 5], 3.)
        => |c: &Cast| c.w.entities.position(0).x, 27.;
    zoom_time(Far, "Dash Duration", [0.4; 5], 0.5)
        => |c: &Cast| c.speed(0), 7.6;
}
