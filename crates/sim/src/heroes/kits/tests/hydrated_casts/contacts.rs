//! Mutate one native rank and inspect a live cast. With the row absent,
//! the same cast must recover its original result from the embedded table.
use super::*;
use crate::heroes::kits::VOX;

struct Cast {
    w: World,
    victim: usize,
    events: Vec<Event>,
}

impl Cast {
    fn kit(&self) -> &crate::heroes::engine::HeroKitState {
        self.w.entities.hero_kit(0).unwrap()
    }
    fn buff(&self, stat: BuffStatKind) -> (f32, u64) {
        let b = self.kit().buffs.iter().find(|b| b.stat == stat).unwrap();
        (b.amount, b.until - self.w.tick)
    }
    fn slow(&self) -> f32 {
        self.w
            .entities
            .status(self.victim)
            .active_slow_factor(self.w.tick)
    }
    fn slow_ticks(&self) -> u64 {
        self.w.entities.status(self.victim).generic_slow_until() - self.w.tick
    }
    fn stun_ticks(&self) -> u64 {
        self.w.entities.status(self.victim).stun.until() - self.w.tick
    }
    fn hit(&self) -> bool {
        self.w.entities.hp(self.victim) < 4000.
    }
    fn speed(&self, actor: usize) -> f32 {
        self.events
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: id, speed, ..
                }) if *id == self.w.entities[actor].id => Some(*speed),
                _ => None,
            })
            .unwrap()
    }
    fn blast(&self) -> &crate::heroes::native::reboot::Detonation {
        self.w.entities.status(0).alpha_detonation.as_ref().unwrap()
    }
    fn hellrazor(&self) -> (u8, f32, f32, f32) {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::Projectile {
                    impact:
                        ProjectileImpact::KrulHellrazor {
                            apply_stacks,
                            base_stun,
                            slow_duration,
                            slow_magnitude,
                            ..
                        },
                    ..
                } => Some((apply_stacks, base_stun, slow_duration, slow_magnitude)),
                _ => None,
            })
            .unwrap()
    }
    fn wave(&self) -> (u64, u64) {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match &e.kind {
                KitEffectKind::ScheduledProjectile {
                    release_tick, shot, ..
                } => match **shot {
                    KitEffectKind::Projectile { silence_ticks, .. } => {
                        Some((*release_tick - self.w.tick, silence_ticks))
                    }
                    _ => None,
                },
                _ => None,
            })
            .unwrap()
    }
    fn wire(&self) -> (u64, f32, u64, f32, f32) {
        self.w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::SegmentBarrier {
                    armed_at,
                    slow_pct,
                    end_tick,
                    radius,
                    ..
                } => Some((
                    armed_at - self.w.tick,
                    slow_pct,
                    end_tick - self.w.tick,
                    radius,
                    e.position.dist(self.w.entities.position(0)),
                )),
                _ => None,
            })
            .unwrap()
    }
}

#[derive(Clone, Copy)]
enum Aim {
    Origin,
    Far,
    Enemy,
    Empowered,
    EmpoweredFar,
    Center,
    Edge,
    Splash,
    LowLevel,
    Lane,
}

fn run(
    hero: &HeroKitSpec,
    slot: AbilitySlot,
    aim: Aim,
    key: &str,
    ranks: &[f32],
    value: Option<f32>,
) -> Cast {
    let (mut w, _, enemy) = matchup(hero, slot, &[]);
    let ab = match slot {
        A => &hero.a,
        B => &hero.b,
        C => &hero.c,
    };
    if let Some(v) = value {
        change_curve(&mut w, hero, slot, key, ranks, v);
    } else {
        let book = std::sync::Arc::make_mut(&mut w.abilities)
            .hero_kits
            .as_mut()
            .unwrap();
        let row = book
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(ab.ability_id)
            .unwrap()
            .vars
            .remove(key)
            .unwrap();
        assert_eq!(row.ranks, ranks);
    }
    let mut victim = w.entities.gameplay_index(enemy).unwrap();
    if matches!(aim, Aim::Lane) {
        let data = GameData::builtin();
        let mut lane = World::from_data(117, 6, data).unwrap();
        lane.use_six_human_roster().unwrap();
        lane.select_hero(0, hero.hero_id, data).unwrap();
        lane.use_aral_lane().unwrap();
        lane.abilities = w.abilities.clone();
        w = lane;
        victim = 1;
    }
    let origin = w.entities.position(0);
    let mut events = Vec::new();
    let target = match aim {
        Aim::Enemy => CastTarget::Entity(enemy),
        Aim::Far | Aim::EmpoweredFar => CastTarget::Point(EAST),
        Aim::Center | Aim::Edge => {
            let dx = if matches!(aim, Aim::Center) { 0. } else { 10. };
            w.entities.set_position(
                victim,
                Position {
                    x: origin.x + dx,
                    ..origin
                },
            );
            CastTarget::SelfCast
        }
        Aim::Splash => {
            let second = (1..w.entities.len())
                .find(|&i| i != victim && w.entities[i].team != w.entities[0].team)
                .unwrap();
            w.entities.set_position(second, Position { x: 26.5, y: 2. });
            w.entities.set_vitals(second, w.entities.vitals(victim));
            victim = second;
            CastTarget::Point(EAST)
        }
        Aim::LowLevel => {
            let mut prog = w.entities.progression(0);
            prog.level = 6;
            w.entities.set_progression(0, prog);
            CastTarget::SelfCast
        }
        _ => CastTarget::Point(origin),
    };
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    if matches!(aim, Aim::Empowered | Aim::EmpoweredFar) {
        ctx.add_mark(0, marks::KENSHO_STANCE, 1, 1, 3.);
    }
    assert!(ab.custom_exec.unwrap()(&mut ctx, slot, 2, target).unwrap());
    Cast { w, victim, events }
}

macro_rules! curves {
    ($hero:ident, $slot:ident, $($name:ident($aim:ident, $key:literal, $ranks:expr, $new:expr)
        => $observe:expr, $expected:expr;)+) => {
        $(
            #[test]
            fn $name() {
                let cast = |v| run(&$hero, $slot, Aim::$aim, $key, &$ranks, v);
                let observe = $observe;
                let baseline = observe(&cast(Some(($ranks)[1])));
                assert_eq!(observe(&cast(None)), baseline, "missing row");
                let result = observe(&cast(Some($new)));
                assert_ne!(result, baseline, "rank two had no effect");
                assert_eq!(result, $expected);
            }
        )+
    };
}

curves! { ALPHA, C,
    detonation_clock(Origin, "Explosion Delay", [3.0; 3], 1.25)
        => |c: &Cast| c.blast().release_tick - c.w.tick, 25;
    detonation_radius(Origin, "Explosion Radius", [4.5; 3], 1.25)
        => |c: &Cast| c.blast().radius, 1.25;
    termination_haste(Origin, "Self Speed Boost Amount", [2.0; 3], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
    termination_halfway(Origin, "Speed/Slow Duration Middle Point", [0.5; 3], 0.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 15;
    termination_max(Origin, "Barrier Amount Level12", [1000.0; 3], 600.)
        => |c: &Cast| c.blast().barrier, 600.;
    termination_min(LowLevel, "Barrier Amount Level06", [400.0; 3], 600.)
        => |c: &Cast| c.blast().barrier, 600.;
    termination_slow(Lane, "Self Slow Amount", [0.5; 3], 0.25)
        => |c: &Cast| c.blast().aral.unwrap().slow, 0.25;
    termination_startup(Lane, "Explosion Startup", [0.5; 3], 0.25)
        => |c: &Cast| c.blast().aral.unwrap().startup, 5;
}

curves! { ALPHA, A,
    prime_slow(Far, "Slow", [0.4, 0.5, 0.6, 0.7, 0.8], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    prime_duration(Far, "Slow Duration", [1.5; 5], 0.75)
        => |c: &Cast| c.slow_ticks(), 15;
    prime_range(Far, "Range", [10.0, 10.0, 10.0, 10.0, 12.0], 0.25)
        => |c: &Cast| c.hit(), false;
    prime_splash(Splash, "AOE Radius", [4.5; 5], 0.75)
        => |c: &Cast| c.hit(), false;
}

curves! { BLACKFEATHER, A,
    feint_speed(Enemy, "LungeSpeed", [30.0; 5], 12.)
        => |c: &Cast| c.speed(0), 12.;
}

curves! { BLACKFEATHER, A,
    feint_haste(Enemy, "MoveSpeed", [2.2; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
    feint_expiry(Enemy, "SpeedDuration", [3.0; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 25;
    feint_stacks(Enemy, "NumHeartThrobStacksApplied", [1.0, 2.0, 3.0, 4.0, 5.0], 4.)
        => |c: &Cast| c.w.entities.hero_kit(c.victim).unwrap().marks[&marks::HEARTTHROB].stacks, 4;
}

curves! { GRUMPJAW, A,
    swipe_duration(Origin, "Victim Slow Duration", [1.0, 1.3, 1.6, 1.9, 2.5], 0.75)
        => |c: &Cast| c.slow_ticks(), 15;
    swipe_strength(Origin, "Victim Slow Amount", [0.65; 5], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    swipe_radius(Origin, "Damage Radius", [3.5; 5], 1.25)
        => |c: &Cast| c.hit(), false;
    swipe_range(Far, "Range", [8.0; 5], 2.)
        => |c: &Cast| c.w.entities.position(0).x, 26.;
    swipe_speed(Far, "Dash Speed", [14.0; 5], 4.)
        => |c: &Cast| c.kit().forced_move_lock_until - c.w.tick, 40;
}

curves! { GRUMPJAW, B,
    hangry_expiry(Enemy, "Buff Duration", [5.0, 5.0, 5.0, 5.0, 6.0], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::AttackSpeed).1, 25;
    hangry_speed(Enemy, "Attack Speed Bonus", [0.25, 0.3, 0.35, 0.4, 0.45], 0.625)
        => |c: &Cast| c.buff(BuffStatKind::AttackSpeed).0, 0.625;
    hangry_travel(Enemy, "Dash Speed", [16.0; 5], 2.5)
        => |c: &Cast| c.kit().forced_move_lock_until - c.w.tick, 20;
}

curves! { JOULE, A,
    leap_stun(Enemy, "Stun Duration", [0.7, 0.8, 0.9, 1.0, 1.5], 1.25)
        => |c: &Cast| c.stun_ticks(), 25;
    leap_slow(Origin, "SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.6], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    leap_outer(Origin, "KNOCK_AWAY_RANGE", [3.9; 5], 2.)
        => |c: &Cast| c.hit(), false;
    leap_inner(Origin, "Pop Up Range", [2.3; 5], 3.)
        => |c: &Cast| c.stun_ticks(), 16;
    leap_damage(Origin, "KNOCK_AWAY_DAMAGE", [0.5; 5], 0.)
        => |c: &Cast| c.hit(), false;
    leap_speed(Origin, "Knockaway Speed", [8.0; 5], 17.)
        => |c: &Cast| c.speed(c.victim), 17.;
}

curves! { KENSEI, A,
    lotus_range(Far, "RANGE", [3.1; 5], 2.)
        => |c: &Cast| c.w.entities.position(0).x, 26.;
    lotus_travel(Far, "DASH_DURATION", [0.1; 5], 0.75)
        => |c: &Cast| c.kit().forced_move_lock_until - c.w.tick, 15;
    kensho_range(EmpoweredFar, "EMPOWERED_DASH_RANGE", [5.5; 5], 2.)
        => |c: &Cast| c.w.entities.position(0).x, 26.;
    kensho_travel(EmpoweredFar, "EMPOWERED_DASH_DURATION", [0.1; 5], 0.75)
        => |c: &Cast| c.kit().forced_move_lock_until - c.w.tick, 15;
    kensho_slow_time(Empowered, "SLOW_DURATION", [1.2; 5], 0.75)
        => |c: &Cast| c.slow_ticks(), 15;
    kensho_slow_strength(Empowered, "SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    lotus_chain(Origin, "ABILITY_TIMEOUT", [7.5; 5], 1.25)
        => |c: &Cast| c.kit().recast_until[0] - c.w.tick, 25;
    lotus_delay(Origin, "COOLDOWN_OVERRIDE", [0.1; 5], 0.25)
        => |c: &Cast| c.kit().recast_ready_at[0] - c.w.tick, 5;
}

curves! { KENSEI, B,
    guard_fortification(Origin, "FORT_HEALTH_GEN_DURATION", [4.0; 5], 1.25)
        => |c: &Cast| c.kit().fortified_until - c.w.tick, 25;
    guard_stance(Origin, "ABIL_EMP_DURATION", [2.5; 5], 1.25)
        => |c: &Cast| c.kit().marks[&marks::KENSHO_STANCE].until - c.w.tick, 25;
    guard_speed(Origin, "DECAYING_SPEED_AFTER_CAST", [1.0; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
    guard_expiry(Origin, "DECAYING_SPEED_DURATION", [2.5; 5], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 25;
    guard_range(Far, "RANGE", [3.5; 5], 6.)
        => |c: &Cast| c.hit(), false;
}

curves! { KENSEI, C,
    path_travel(Far, "DASH_DURATION", [0.2; 3], 0.75)
        => |c: &Cast| c.kit().forced_move_lock_until - c.w.tick, 15;
    path_stun(Empowered, "STUN_DURATION", [0.6, 0.8, 1.0], 1.25)
        => |c: &Cast| c.stun_ticks(), 25;
}

curves! { KRUL, C,
    hellrazor_stacks(Far, "Stacks Applied", [2.0, 3.0, 4.0], 5.)
        => |c: &Cast| c.hellrazor().0, 5;
    hellrazor_stun(Far, "Stun Duration", [1.6, 1.8, 2.0], 1.25)
        => |c: &Cast| c.hellrazor().1, 1.25;
    hellrazor_time(Far, "Slow Duration", [2.6, 3.3, 4.0], 1.25)
        => |c: &Cast| c.hellrazor().2, 1.25;
    hellrazor_strength(Far, "Slow Magnitude", [0.45; 3], 0.125)
        => |c: &Cast| c.hellrazor().3, 0.125;
}

curves! { REZA, C,
    nether_radius(Origin, "RADIUS", [5.0; 3], 1.25)
        => |c: &Cast| c.hit(), false;
    nether_fortification(Origin, "DURATION", [6.0; 3], 1.25)
        => |c: &Cast| c.kit().fortified_until - c.w.tick, 25;
    nether_haste(Origin, "DECAYING_SPEED_AFTER_CAST", [1.0; 3], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).0, 1.25;
    nether_speed_expiry(Origin, "DECAYING_SPEED_DURATION", [6.0; 3], 1.25)
        => |c: &Cast| c.buff(BuffStatKind::MoveSpeedFlat).1, 25;
    nether_hidden(Origin, "TELEPORT_HIDDEN_TIME", [0.6; 3], 1.25)
        => |c: &Cast| c.kit().untargetable_until - c.w.tick, 25;
}

curves! { TAKA, A,
    kaiten_dodge(Enemy, "DodgeDuration", [0.6; 5], 1.25)
        => |c: &Cast| c.kit().untargetable_until - c.w.tick, 25;
    kaiten_reach(Enemy, "Range", [3.5; 5], 0.25)
        => |c: &Cast| c.hit(), false;
}

curves! { TAKA, B,
    kaku_stealth(Origin, "KakuDuration", [4.0, 4.5, 5.0, 5.5, 6.0], 1.25)
        => |c: &Cast| c.kit().stealth_until - c.w.tick, 25;
    kaku_speed(Origin, "SpeedBoostStrength", [1.7, 1.8, 1.9, 2.0, 2.6], 1.25)
        => |c: &Cast| c.kit().stealth_speed, 1.25;
    kaku_grace(Origin, "Grace Period Duration", [0.7; 5], 0.25)
        => |c: &Cast| c.kit().stealth_grace_until - c.w.tick, 5;
}

curves! { TAKA, C,
    xretsu_ki(Enemy, "PerkStacksGranted", [1.0, 2.0, 3.0], 4.)
        => |c: &Cast| c.kit().marks[&marks::KI].stacks, 4;
    xretsu_wound(Enemy, "WOUND_DURATION", [3.0; 3], 1.25)
        => |c: &Cast| c.w.entities.hero_kit(c.victim).unwrap().marks[&marks::TAKA_WOUND].until - c.w.tick, 25;
    xretsu_speed(Enemy, "DashSpeed", [80.0; 3], 18.)
        => |c: &Cast| c.speed(0), 18.;
}

curves! { VOX, B,
    pulse_radius(Origin, "Pulse Max Range Radius", [10.0; 5], 1.25)
        => |c: &Cast| c.slow(), 1.;
    pulse_center(Center, "SlowAtCenter", [0.15, 0.17, 0.19, 0.21, 0.25], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    pulse_edge(Edge, "SlowAtEdge", [0.1, 0.12, 0.14, 0.16, 0.2], 0.25)
        => |c: &Cast| c.slow(), 0.75;
    pulse_duration(Origin, "Slow Duration", [1.2; 5], 0.75)
        => |c: &Cast| c.slow_ticks(), 15;
}

curves! { VOX, C,
    wave_silence(Far, "Silence Duration", [0.6, 0.8, 1.0], 1.25)
        => |c: &Cast| c.wave().1, 25;
    wave_delay(Far, "Delay", [1.0; 3], 1.25)
        => |c: &Cast| c.wave().0, 25;
}

curves! { SILVERNAIL, A,
    tripwire_arming(Far, "TRIPWIRE_ARM_TIME", [0.4; 5], 1.25)
        => |c: &Cast| c.wire().0, 25;
    tripwire_slow(Far, "TRIPWIRE_SLOW_STRENGTH", [0.4; 5], 0.25)
        => |c: &Cast| c.wire().1, 0.25;
    tripwire_expiry(Far, "TRIPWIRE_DURATION", [4.0, 4.5, 5.0, 5.5, 7.0], 1.25)
        => |c: &Cast| c.wire().2, 25;
    tripwire_span(Far, "TRIPWIRE_ACTIVE_RANGE", [8.0; 5], 1.25)
        => |c: &Cast| c.wire().3, 1.25;
    tripwire_placement(Far, "RANGE", [8.5; 5], 2.)
        => |c: &Cast| c.wire().4, 2.;
}

mod control;
