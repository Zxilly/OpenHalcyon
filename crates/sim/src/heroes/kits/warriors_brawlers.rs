//! Warrior & brawler hero kit specifications (16 heroes).

#[allow(unused_imports)]
use super::{
    S, T, clamp_pos, has_nearby_active_zone, lerp_pos, move_toward_or_dash, slot,
    spawn_single_hit_dot, sub, unit_dir, variant,
};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, KitEffectKind, MarkKind,
    PrimitiveEffect, ResourceKind, ValueSpec, marks, seconds_to_ticks,
};
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, TICK_HZ};

// ============================================================================
// 0. Amael (tid=925)
// ============================================================================

fn amael_bump_pump(ctx: &mut HeroKitContext<'_, '_>, hit_hero: bool) {
    if !hit_hero {
        return;
    }
    let st = ctx.kit_or_insert();
    st.counters[0] += 1;
    if st.counters[0] >= 2 {
        st.counters[0] = 0;
        ctx.add_mark(ctx.caster, marks::PUMP_IT_UP, 1, 1, 6.0);
        ctx.add_buff(ctx.caster, BuffStatKind::WeaponPowerFlat, 30.0, 6.0);
    }
}

fn amael_consume_pump_stun(ctx: &mut HeroKitContext<'_, '_>, targets: &[usize]) {
    if ctx.consume_mark(ctx.caster, marks::PUMP_IT_UP) > 0 {
        for &j in targets {
            if ctx.room.entities[j].kind == Kind::Hero {
                ctx.apply_stun(j, 1.5);
            }
        }
    }
}

fn amael_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let chg_mult = ctx.talent_mod("CHARGE_TIME").unwrap_or(1.0);
    let (chg, dur) = {
        let v = ctx.vars("Ability__Amael__A", rank);
        (
            v.var("Chargetime", [1.4; 5]) * chg_mult,
            v.var("Duration", [5.0; 5]),
        )
    };
    let until = ctx.tick + seconds_to_ticks(chg);
    ctx.kit_or_insert().timers[0] = until;
    ctx.open_recast(AbilitySlot::A, 1, 0, dur.max(1.5));
    Ok(true)
}

fn amael_a_release(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let charge_ready = ctx.kit().is_some_and(|k| ctx.tick >= k.timers[0]);
    ctx.clear_recast(AbilitySlot::A);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    let (max_range, dash_time, dmg) = {
        let v = ctx.vars("Ability__Amael__A", rank);
        (
            v.var("FORWARD_DASH_DISTANCE", [10.0, 10.0, 10.0, 10.0, 11.0]),
            v.var("FORWARD_DASH_TIME", [0.3; 5]),
            v.dmg(0, [100.0, 170.0, 240.0, 310.0, 450.0], 1.0, 1.5, 0.0) * d_mult,
        )
    };
    let dash_dist = if charge_ready {
        max_range
    } else {
        max_range * 0.55
    };
    let goal = ctx.resolve_target_pos(target, dash_dist);
    amael_dash(ctx, goal, dash_time);
    let hits = ctx.enemies_in_radius(ctx.caster_pos(), 3.5, false);
    let mut hit_hero = false;
    for &j in &hits {
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
        }
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.knockback(j, ctx.caster_pos(), 8.0, 0.0);
    }
    amael_consume_pump_stun(ctx, &hits);
    amael_bump_pump(ctx, hit_hero);
    Ok(true)
}

// ARAL 8033dd36 and b98d3255 retain the movement duration on short
// paths. The adjacent 042E gives the start point for each 0403.
fn amael_dash(ctx: &mut HeroKitContext<'_, '_>, goal: Position, duration: f32) {
    let start = ctx.caster_pos();
    let mut end = goal;
    if !ctx.room.spell_motion_clear(start, goal) {
        let (mut lo, mut hi) = (0., 1.);
        end = start;
        for _ in 0..10 {
            let mid = (lo + hi) * 0.5;
            let candidate = lerp_pos(start, goal, mid);
            if ctx.room.spell_motion_clear(start, candidate) {
                lo = mid;
                end = candidate;
            } else {
                hi = mid;
            }
        }
    }
    let speed = start.dist(end) / duration;
    ctx.move_self_forced(end, crate::ForcedMoveKind::Dash, speed, 0.);
}

const AMAEL_B_FORWARD_TICK: usize = 1;

fn amael_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let extra_dist = if ctx.talent_special() == TalentSpecial::None {
        ctx.talent_mod("DISTANCE").unwrap_or(0.0)
    } else {
        0.0
    };
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    let (back, back_time, forward, forward_time, dmg) = {
        let v = ctx.vars("Ability__Amael__B", rank);
        (
            v.var("BACKWARDS_DASH_DISTANCE", [-2.; 5]),
            v.var("BACKWARDS_DASH_TIME", [0.1; 5]),
            v.var("FORWARD_DASH_DISTANCE", [9.0; 5]) + extra_dist,
            v.var("FORWARD_DASH_TIME", [0.2; 5]),
            v.dmg(0, [125.0, 160.0, 195.0, 230.0, 300.0], 0.6, 0.8, 0.0) * d_mult,
        )
    };
    // The aim gives direction only. In all 13 observed casts, the second
    // dash starts from the endpoint of the backstep without a second cast.
    let origin = ctx.caster_pos();
    let (dx, dy) = unit_dir(origin, ctx.resolve_target_pos(target, forward));
    let retreat = clamp_pos(Position {
        x: origin.x + dx * back,
        y: origin.y + dy * back,
    });
    amael_dash(ctx, retreat, back_time);
    let release_at = ctx.tick + seconds_to_ticks(back_time);
    let kit = ctx.kit_or_insert();
    kit.timers[AMAEL_B_FORWARD_TICK] = release_at;
    kit.values = [dx * forward, dy * forward, forward_time, dmg];
    Ok(true)
}

fn amael_b_forward(ctx: &mut HeroKitContext<'_, '_>) {
    let Some(kit) = ctx.kit().filter(|k| {
        k.timers[AMAEL_B_FORWARD_TICK] != 0 && k.timers[AMAEL_B_FORWARD_TICK] == ctx.tick
    }) else {
        return;
    };
    let [dx, dy, duration, dmg] = kit.values;
    ctx.kit_or_insert().timers[AMAEL_B_FORWARD_TICK] = 0;
    const PATH_HIT_RADIUS: f32 = 3.2;
    let origin = ctx.caster_pos();
    let goal = clamp_pos(Position {
        x: origin.x + dx,
        y: origin.y + dy,
    });
    amael_dash(ctx, goal, duration);
    let landing = ctx.caster_pos();
    let hits: Vec<_> = ctx
        .enemies_in_radius(landing, origin.dist(landing) + PATH_HIT_RADIUS, false)
        .into_iter()
        .filter(|&j| {
            crate::combat::line_distance(ctx.room.entities.position(j), origin, landing)
                <= PATH_HIT_RADIUS
        })
        .collect();
    let mut hit_hero = false;
    for &j in &hits {
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
        }
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
    }
    amael_consume_pump_stun(ctx, &hits);
    amael_bump_pump(ctx, hit_hero);
}

fn amael_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let goal = ctx.resolve_target_pos(target, 7.0);
    ctx.move_self(goal);
    let tj = ctx.resolve_target_idx(target).or_else(|| {
        ctx.enemies_in_radius(ctx.caster_pos(), 3.0, true)
            .into_iter()
            .next()
    });
    let Some(j) = tj else {
        return Ok(true);
    };
    let rt = ctx.room.entities.status(j);
    let was_cc = rt.stun_until > ctx.tick || rt.root_until > ctx.tick;
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::C);
    if was_cc {
        let aoe = ctx.dmg3(
            "Ability__Amael__C",
            rank,
            1,
            [400.0, 525.0, 650.0],
            (1.8, 1.5, 0.0),
        ) * d_mult;
        let hits = ctx.enemies_in_radius(ctx.caster_pos(), 4.5, false);
        for &k in &hits {
            ctx.deal_damage(k, aoe, DamageSchool::Weapon, 0.0, false);
            ctx.apply_stun(k, 0.8);
        }
        amael_consume_pump_stun(ctx, &hits);
        let hit_hero = hits
            .iter()
            .any(|&k| ctx.room.entities[k].kind == Kind::Hero);
        amael_bump_pump(ctx, hit_hero);
    } else {
        let dmg = ctx.dmg3(
            "Ability__Amael__C",
            rank,
            0,
            [300.0, 400.0, 500.0],
            (1.8, 1.5, 0.0),
        ) * d_mult;
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.apply_stun(j, 0.8);
        amael_consume_pump_stun(ctx, &[j]);
        amael_bump_pump(ctx, ctx.room.entities[j].kind == Kind::Hero);
    }
    Ok(true)
}

static AMAEL_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::A2,
    sub("Ability__Amael__A_Cancel", CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 11.0]))
        .with_cd(ValueSpec::var("Cooldown", [14.0, 13.0, 12.0, 11.0, 8.0]))
        .with_exec(amael_a_release),
)];

pub(super) static AMAEL: HeroKitSpec = HeroKitSpec::new(
    T::Amael,
    HeroicPerkSpec::new("Pump It Up").on_tick(amael_b_forward),
    slot(T::Amael, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 11.0]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(amael_a_cast),
    slot(T::Amael, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [50.0, 60.0, 70.0, 80.0, 90.0],
        ))
        .with_exec(amael_b_cast),
    slot(T::Amael, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("Range", [7.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [80.0, 95.0, 110.0]))
        .with_exec(amael_c_cast),
)
.with_variants(AMAEL_VARIANTS);

// ============================================================================
// 2. Alpha (tid=268)
// ============================================================================

const ALPHA_OVERLOAD_LIMIT: u8 = 4;

/// c65272bb: the health cost is paid before the thruster and dash. Only
/// the negative half of Core Overload increases this cost.
pub(crate) fn alpha_start_core_charge(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD_COST);
    let v = ctx.vars("Ability__Alpha__B", rank);
    let pct = v.var("Health Cost", [0.02; 5])
        + v.var("Health Cost Pct Inc Per Stack", [0.02; 5]) * f32::from(stacks);
    let hp = ctx.room.entities.hp(ctx.caster);
    let health_cost = (hp * pct).min((hp - 1.).max(0.));
    ctx.room.entities.set_hp(ctx.caster, hp - health_cost);
    ctx.events.push(
        crate::HeroAbilityEvent::AlphaCoreChargeStarted {
            source: ctx.caster_id(),
            health_cost,
        }
        .into(),
    );
}

fn alpha_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    if rank > 0 {
        let seconds = ctx
            .vars("Ability__Alpha__B", rank)
            .var("-BCooldown per Default Attack", [1., 1., 1., 1., 1.2]);
        ctx.reduce_slot_cd(AbilitySlot::B, seconds);
        ctx.events.push(
            crate::HeroAbilityEvent::AlphaCoreChargeReduction {
                source: ctx.caster_id(),
                seconds,
            }
            .into(),
        );
        alpha_refresh_overload(ctx, target_idx, rank);
    }
    (0.0, DamageSchool::Weapon)
}

fn alpha_refresh_overload(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize, r: u8) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    if stacks > 0 {
        let heal_per = ctx.eval_var(
            "Ability__Alpha__B",
            r,
            ValueSpec::var_scaled(
                "Heal Bonus per stack",
                [7.0, 8.0, 9.0, 10.0, 12.0],
                0.0,
                0.03,
                0.0,
                0.0,
            ),
        );
        let mult = if ctx.room.entities[target_idx].kind == Kind::Minion {
            ctx.eval_var(
                "Ability__Alpha__B",
                r,
                ValueSpec::var("Minion Heal Reduction", [0.25; 5]),
            )
        } else {
            1.0
        };
        let duration = ctx.eval_var(
            "Ability__Alpha__B",
            r,
            ValueSpec::var("Stacks Duration", [8.0; 5]),
        );
        ctx.heal_unit(ctx.caster, heal_per * f32::from(stacks) * mult);
        ctx.add_mark(
            ctx.caster,
            marks::CORE_OVERLOAD,
            0,
            ALPHA_OVERLOAD_LIMIT,
            duration,
        );
        if ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD_COST) > 0 {
            ctx.add_mark(
                ctx.caster,
                marks::CORE_OVERLOAD_COST,
                0,
                ALPHA_OVERLOAD_LIMIT,
                duration,
            );
        }
    }
}

fn alpha_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    let (range, base_dmg, per_stack, slow) = {
        let v = ctx.vars("Ability__Alpha__A", rank);
        (
            v.var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]),
            v.dmg(0, [80.0, 100.0, 120.0, 140.0, 160.0], 1.8, 0.6, 0.0),
            v.var_scaled(
                "Damage Per Stack",
                [40.0, 60.0, 80.0, 100.0, 120.0],
                0.3,
                0.4,
                0.0,
                0.0,
            ),
            v.var("Slow", [0.4, 0.5, 0.6, 0.7, 0.8]),
        )
    };
    // Prime Directive scans for the nearest enemy along the ray. ARAL-01
    // includes a turret (2015) among the nine hits and one scan with no dash.
    let (origin, (dx, dy), end) = ctx.aim_ray(target, range);
    let victim = ctx
        .room
        .entities
        .iter()
        .enumerate()
        .filter_map(|(j, unit)| {
            if unit.team == ctx.caster_team()
                || !matches!(
                    unit.kind,
                    Kind::Hero | Kind::Minion | Kind::Neutral | Kind::Tower
                )
                || ctx.room.entities.hp(j) <= 0.0
                || ctx.room.is_untargetable(j)
            {
                return None;
            }
            let pos = ctx.room.entities.position(j);
            let along = (pos.x - origin.x) * dx + (pos.y - origin.y) * dy;
            let radius = crate::ecs::world::basic_attack_collision_radius(unit);
            (along >= 0.0
                && crate::heroes::engine::point_to_segment_dist(pos, origin, end) <= radius)
                .then_some((origin.dist(pos), unit.id, pos))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let Some((_, target, goal)) = victim else {
        return Ok(true);
    };
    let move_event = ctx.events.len();
    if !ctx.move_self(goal) {
        return Ok(true);
    }
    // A blocked leap must not advertise a dash. Queue a successful play
    // immediately before the movement it produced.
    ctx.events.insert(
        move_event,
        crate::HeroAbilityEvent::AlphaDash {
            source: ctx.caster_id(),
            target,
        }
        .into(),
    );
    // Prime Directive clears only the negative effect. The damage and
    // on-hit healing stacks remain active and can still be refreshed.
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    ctx.consume_mark(ctx.caster, marks::CORE_OVERLOAD_COST);
    let total = (base_dmg + per_stack * f32::from(stacks)) * d_mult;
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 4.5, false) {
        let m = if ctx.room.entities[j].kind == Kind::Hero {
            1.0
        } else {
            0.5
        };
        ctx.deal_damage(j, total * m, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, 1.5);
    }
    if stacks > 0 && ctx.talent_special() == TalentSpecial::AlphaPrimeTimeFortified {
        let fort_pct = ctx.talent_mod("HEALTH_FORT_PER_STACK").unwrap_or(0.15);
        let fort_dur = ctx.talent_mod("FORTIFIED_HEALTH_DURATION").unwrap_or(3.0);
        let fort = ctx.room.entities.max_hp(ctx.caster) * fort_pct * f32::from(stacks);
        ctx.grant_fortified(ctx.caster, fort, fort_dur);
    }
    Ok(true)
}

fn alpha_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    // Two native camp captures independently show splash at a 2.389 m target distance.
    // The full radius is unknown; this bound covers that observed placement.
    const WITNESSED_SPLASH_RADIUS: f32 = 2.4;
    // Native Core Charge dashes in both recorded rooms stop 1.9 units before
    // a stationary target, including camp units of different templates.
    const TARGET_STANDOFF: f32 = 1.9;
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    if let Some(j) = ctx.resolve_target_idx(target)
        && ctx.room.entities.hp(j) > 0.
        && !ctx.room.is_untargetable(j)
    {
        let goal = ctx.room.entities.position(j);
        let start = ctx.caster_pos();
        let travel = start.dist(goal) - TARGET_STANDOFF;
        if travel > 0. {
            ctx.move_self(start.advance(goal, travel));
        }
        let base_dmg = ctx.dmg(
            "Ability__Alpha__B",
            rank,
            1,
            [20.0, 35.0, 50.0, 65.0, 80.0],
            (1.0, 0.0, 0.0),
        );
        let stack_mult = 1.0 + f32::from(stacks) * if rank >= 5 { 0.15 } else { 0.11 };
        let crystal = base_dmg * stack_mult * ctx.talent_dmg_mult(AbilitySlot::B);
        // The primary strike uses the weapon coefficient from the first native
        // damage block. The second block supplies the independent crystal term.
        let weapon = 1.1 * ctx.eval_inputs().wp * stack_mult;
        ctx.deal_damage_with_effect(
            j,
            weapon,
            DamageSchool::Weapon,
            0.0,
            true,
            crate::ImpactEffect::AlphaCoreStrike,
        );
        // On a repeat charge the primary strike heals and refreshes the
        // existing stacks before the crystal hit. It is not a default attack.
        alpha_refresh_overload(ctx, j, rank);
        ctx.deal_damage_with_effect(
            j,
            crystal,
            DamageSchool::Crystal,
            0.0,
            false,
            crate::ImpactEffect::AlphaCoreBlast,
        );
        let duration = ctx
            .vars("Ability__Alpha__B", rank)
            .var("Stacks Duration", [8.; 5]);
        let new_stacks = ctx.add_mark(
            ctx.caster,
            marks::CORE_OVERLOAD,
            1,
            ALPHA_OVERLOAD_LIMIT,
            duration,
        );
        ctx.add_mark(
            ctx.caster,
            marks::CORE_OVERLOAD_COST,
            1,
            ALPHA_OVERLOAD_LIMIT,
            duration,
        );
        if ctx.talent_special() == TalentSpecial::None
            && ctx.has_talent("Talent_Alpha_CoreOverclock")
        {
            let as_per_stack = ctx.talent_mod("ATTACK_SPEED_PER_STACK").unwrap_or(0.15);
            ctx.add_buff(
                ctx.caster,
                BuffStatKind::AttackSpeed,
                as_per_stack * f32::from(new_stacks),
                duration,
            );
        }
        for nearby in ctx.enemies_in_radius(goal, WITNESSED_SPLASH_RADIUS, false) {
            if nearby != j {
                // c65272bb 51.951 s: both adjacent lane units receive
                // 12.2 while the primary lane unit takes the full 24.4.
                let splash = if ctx.room.is_5v5_enabled()
                    && ctx.room.entities[nearby].kind == crate::Kind::Minion
                {
                    crystal * 0.5
                } else {
                    crystal
                };
                ctx.deal_damage_with_effect(
                    nearby,
                    splash,
                    DamageSchool::Crystal,
                    0.0,
                    false,
                    crate::ImpactEffect::AlphaCoreSplash,
                );
            }
        }
        // Every landed Core Charge in Solo c65272bb sets the shared
        // attack timer to 0.35 s, even when no dash was needed.
        if ctx.room.is_5v5_enabled() {
            const RECOVERY_SECONDS: f32 = 0.35;
            ctx.room.entities.combat_clock_mut(ctx.caster).next_attack =
                ctx.tick + seconds_to_ticks(RECOVERY_SECONDS);
            ctx.events.push(
                crate::HeroAbilityEvent::AlphaCoreRecovery {
                    source: ctx.caster_id(),
                    seconds: RECOVERY_SECONDS,
                }
                .into(),
            );
        }
    }
    Ok(true)
}

fn alpha_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let level = ctx.room.entities.level(ctx.caster).clamp(6, 12);
    let lvl = f32::from(level - 6) / 6.0;
    let (barrier, delay, radius) = {
        let vars = ctx.vars("Ability__Alpha__C", rank);
        let base = vars.var3("Barrier Amount Level06", [400.; 3]);
        let max = vars.var3("Barrier Amount Level12", [1000.; 3]);
        (
            (base + (max - base) * lvl) * ctx.talent_barrier_mult(AbilitySlot::C),
            vars.var3("Explosion Delay", [3.; 3]),
            vars.var3("Explosion Radius", [4.5; 3]),
        )
    };
    let spd = if ctx.talent_special() == TalentSpecial::AlphaAccelerationMoveSpeed {
        ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(2.0)
    } else {
        2.0
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, 1.5);
    let dmg = ctx.dmg3_cp("Ability__Alpha__C", rank, 0, [529.0, 933.0, 1337.0], 2.5)
        * ctx.talent_dmg_mult(AbilitySlot::C);
    ctx.room.entities.status_mut(ctx.caster).alpha_detonation =
        Some(crate::heroes::native::reboot::Detonation {
            release_tick: ctx.tick + seconds_to_ticks(delay),
            barrier,
            radius,
            damage: dmg,
        });
    ctx.room.entities.sync_shield_state(ctx.caster, ctx.tick);
    Ok(true)
}

pub(super) static ALPHA: HeroKitSpec = HeroKitSpec::new(
    T::Alpha,
    HeroicPerkSpec::new("Infinite Reboot").on_attack(alpha_on_basic_attack),
    slot(T::Alpha, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]))
        .with_exec(alpha_a_cast),
    slot(T::Alpha, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::constant(5.0))
        .with_exec(alpha_b_cast),
    slot(T::Alpha, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(4.5))
        .with_gate(CastGate::RequiresRebootReady)
        .with_exec(alpha_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0);

// ============================================================================
// 5. Baptiste (tid=399)
// ============================================================================

fn baptiste_collect_soul(ctx: &mut HeroKitContext<'_, '_>, victim_idx: Option<usize>) {
    if ctx.mark_stacks(ctx.caster, marks::BAPTISTE_EMPOWERED) > 0
        && ctx.talent_special() != TalentSpecial::BaptisteReaperOverflowSouls
    {
        return;
    }
    if let Some(vj) = victim_idx {
        ctx.launch_homing(
            ctx.caster,
            Some(vj),
            None,
            crate::ProjectileDefinition::BaptisteSoulFragment,
            6.0,
            crate::heroes::engine::HomingImpact::VisualOnly,
        );
    }
    let lvl = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    let cp = ctx.eval_inputs().cp;
    let heal =
        (20.0 + 6.0 * lvl + 0.30 * cp) * ctx.talent_mod("HEAL_MODIFIER").map_or(1.0, |m| 1.0 + m);
    ctx.heal_unit(ctx.caster, heal);
    let stacks = ctx.add_mark(ctx.caster, marks::SOUL_FRAGMENT, 1, 4, 15.0);
    if stacks >= 4 {
        ctx.consume_mark(ctx.caster, marks::SOUL_FRAGMENT);
        ctx.add_mark(ctx.caster, marks::BAPTISTE_EMPOWERED, 1, 1, 4.0);
    }
}

fn baptiste_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    baptiste_collect_soul(ctx, Some(target));
    (0.0, DamageSchool::Weapon)
}

fn baptiste_on_ability_hit(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize, _dmg: f32) {
    if ctx.room.entities[target_idx].kind == Kind::Hero {
        baptiste_collect_soul(ctx, Some(target_idx));
    }
}

fn baptiste_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let bonus_range = ctx.talent_mod("RANGE").unwrap_or(0.0);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, dmg, fear) = {
        let v = ctx.vars("Ability__Baptiste__C", rank);
        (
            v.var3("Range", [22.0; 3]) + bonus_range,
            v.var3("DAMAGE_PER_SECOND", [120.0, 160.0, 200.0]) * d_mult,
            v.var3("DEBUFF_DURATION", [1.0, 1.3, 1.6]),
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    let wave = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        10.0 / TICK_HZ as f32,
        2.8,
        dmg,
        DamageSchool::Crystal,
    )
    .with_piercing()
    .with_impact(crate::heroes::engine::ProjectileImpact::BaptisteShade {
        fear,
        knockback: 2.5,
    });
    ctx.spawn_effect_with_projectile(
        wave.clone(),
        origin,
        end,
        Some(crate::ProjectileDefinition::BaptisteFearsomeShade),
    );
    if ctx.talent_special() == TalentSpecial::BaptisteArmyDualWave {
        ctx.spawn_effect(
            KitEffectKind::ScheduledProjectile {
                release_tick: ctx.tick + TICK_HZ / 2,
                shot: Box::new(wave),
                definition: crate::ProjectileDefinition::BaptisteFearsomeShade,
            },
            origin,
            end,
        );
    }
    Ok(true)
}

static BAPTISTE_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::var_scaled(
        "Damage",
        [80.0, 120.0, 160.0, 200.0, 280.0],
        1.2,
        0.0,
        0.0,
        0.0,
    ),
    DamageKind::Crystal,
    ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 8.0]),
    ValueSpec::var("PROJECTILE_SPEED", [17.0; 5]),
    ValueSpec::constant(1.0),
)
.with_splash(
    ValueSpec::var_scaled(
        "AreaDamage",
        [40.0, 60.0, 80.0, 100.0, 140.0],
        0.62,
        0.0,
        0.0,
        0.0,
    ),
    2.5,
)
.with_slow(
    ValueSpec::var("SLOW_STRENGTH", [0.6; 5]),
    ValueSpec::var("SLOW_DURATION", [0.8, 0.8, 0.8, 0.8, 1.2]),
)
.with_minion_mult(0.5)];

static BAPTISTE_B_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::lunge_hook(
    ValueSpec::var("Range", [6.0; 5]),
    ValueSpec::var_scaled(
        "Damage",
        [45.0, 75.0, 105.0, 135.0, 195.0],
        0.45,
        0.0,
        0.0,
        0.0,
    ),
    DamageKind::Crystal,
)
.with_lunge_knockback(
    ValueSpec::zero(),
    ValueSpec::var("StunDuration", [1.2, 1.2, 1.2, 1.2, 1.5]),
)
.with_lunge_tether(
    ValueSpec::var("TETHER_DURATION", [2.5; 5]),
    ValueSpec::var("TETHER_RADIUS", [4.0; 5]),
    ValueSpec::zero(),
)];

pub(super) static BAPTISTE: HeroKitSpec = HeroKitSpec::new(
    T::Baptiste,
    HeroicPerkSpec::new("Reap")
        .on_attack(baptiste_on_basic_attack)
        .on_ability_dmg(baptiste_on_ability_hit),
    slot(T::Baptiste, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 8.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(BAPTISTE_A_EFFS),
    slot(T::Baptiste, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var("Range", [6.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_effects(BAPTISTE_B_EFFS),
    slot(T::Baptiste, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("CAST_DELAY", [0.7; 3]))
        .with_range(ValueSpec::var3("Range", [22.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [60.0, 80.0, 100.0]))
        .with_exec(baptiste_c_cast),
);

// ============================================================================
// 7. Blackfeather (tid=280)
// ============================================================================

fn bf_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let dur = 4.0 + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
    let cap = if matches!(
        ctx.room.entities[target_idx].kind,
        Kind::Minion | Kind::Neutral
    ) {
        2
    } else {
        5
    };
    let stacks = ctx.add_mark(target_idx, marks::HEARTTHROB, 1, cap, dur);
    ctx.add_resource(10.0);
    let level = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    let per_stack = 5.0 + 5.0 * level / 11.0 + ctx.eval_inputs().cp * 0.18;
    (f32::from(stacks) * per_stack, DamageSchool::Crystal)
}

fn bf_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let origin = ctx.caster_pos();
        let dest = ctx.room.entities.position(j);
        let vars = ctx.vars("Ability__Blackfeather__A", rank);
        let speed = vars.var("MoveSpeed", [2.2; 5]);
        let duration = vars.var("SpeedDuration", [3.0; 5]);
        let lunge_speed = vars.var("LungeSpeed", [30.0; 5]);
        ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, lunge_speed, 0.0);
        let apply = rank.clamp(1, 5);
        let dur = 4.0 + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
        let stacks = ctx.add_mark(j, marks::HEARTTHROB, apply, 5, dur);
        let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
        let dmg = ctx.dmg(
            "Ability__Blackfeather__A",
            rank,
            0,
            [60.0, 105.0, 150.0, 195.0, 240.0],
            (0.5, 1.0, 0.0),
        ) * d_mult;
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        if stacks >= 5 {
            let pct = if rank >= 5 { 0.25 } else { 0.15 };
            let tv = ctx.room.entities.vitals(j);
            let exec = (tv.max_hp - tv.hp).max(0.0) * pct * d_mult;
            ctx.deal_damage(j, exec, DamageSchool::Weapon, 0.0, false);
        }
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, speed, duration);
        if stacks >= 5 {
            ctx.spawn_effect(
                KitEffectKind::RoseTrail {
                    end_tick: ctx.tick + seconds_to_ticks(duration),
                    speed,
                },
                origin,
                ctx.caster_pos(),
            );
        }
        if rank >= 5 && ctx.room.entities.hp(j) <= 0.0 {
            ctx.reset_slot_cd(AbilitySlot::A);
        }
    }
    Ok(true)
}

fn bf_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    let b_mult = ctx.talent_barrier_mult(AbilitySlot::B);
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
    let (range, dmg, bar) = {
        let v = ctx.vars("Ability__Blackfeather__B", rank);
        (
            v.var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]),
            v.dmg(0, [80.0, 120.0, 160.0, 200.0, 240.0], 1.8, 0.0, 1.2) * d_mult,
            (v.var("BarrierGainOnHitHero", [125.0, 200.0, 275.0, 350.0, 425.0]) + bonus_hp * 0.05)
                * b_mult,
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    let dur = 4.0 + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
    let mut hit_hero = false;
    for j in ctx.enemies_in_radius(origin, range + 1.0, false) {
        if crate::heroes::engine::point_to_segment_dist(ctx.room.entities.position(j), origin, end)
            > 1.2
        {
            continue;
        }
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
            ctx.add_mark(j, marks::HEARTTHROB, 1, 5, dur);
        }
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    if hit_hero {
        ctx.add_resource(40.0);
        ctx.grant_barrier(ctx.caster, bar, 2.0, None);
        if ctx.talent_special() == TalentSpecial::BlackfeatherPointGuardAllies {
            let rad = ctx.talent_mod("RADIUS").unwrap_or(9.0);
            for aj in ctx.allies_in_radius(ctx.caster_pos(), rad, false, true) {
                ctx.grant_barrier(aj, bar, 2.0, None);
            }
        }
    }
    Ok(true)
}

static BF_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::cleanse(true, ValueSpec::constant(0.7), ValueSpec::zero()),
    PrimitiveEffect::dash(ValueSpec::constant(6.5), ValueSpec::constant(0.5), false)
        .with_unstoppable()
        .with_path(
            1.8,
            ValueSpec::dmg3(0, [120.0, 170.0, 220.0], 0.6, 1.25, 0.0),
        )
        .with_arrival(2.0, ValueSpec::zero()),
];

pub(super) static BLACKFEATHER: HeroKitSpec = HeroKitSpec::new(
    T::Blackfeather,
    HeroicPerkSpec::new("Heartthrob").on_attack(bf_on_basic_attack),
    slot(T::Blackfeather, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var("ALT_ENERGY_COST", [60.0; 5]))
        .with_exec(bf_a_cast),
    slot(T::Blackfeather, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]))
        .with_cost(ValueSpec::var(
            "Alt Energy Cost",
            [60.0, 60.0, 60.0, 60.0, 40.0],
        ))
        .with_exec(bf_b_cast),
    slot(T::Blackfeather, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(6.5))
        .with_cost(ValueSpec::var3("Alt Energy Cost", [45.0, 30.0, 15.0]))
        .with_charges(
            ValueSpec::constant(2.0),
            ValueSpec::var3("Cooldown2", [0.2; 3]),
        )
        .with_effects(BF_C_EFFS),
)
.with_resource(ResourceKind::Focus, 100.0, 100.0, 10.0);

// ============================================================================
// 14. Glaive (tid=249)
// ============================================================================

fn glaive_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    base: f32,
    crit: bool,
) -> (f32, DamageSchool) {
    let stacks = ctx.add_mark(ctx.caster, marks::BLOODSONG, 1, 20, 12.0);
    ctx.add_buff(
        ctx.caster,
        BuffStatKind::Lifesteal,
        0.012 * f32::from(stacks),
        12.0,
    );
    if crit {
        let cleave_frac = 0.5;
        let center = ctx.room.entities.position(target_idx);
        for j in ctx.enemies_in_radius(center, 3.0, false) {
            if j != target_idx {
                let m = if ctx.room.entities[j].kind == Kind::Hero {
                    1.0
                } else {
                    0.5
                };
                ctx.deal_damage(j, base * cleave_frac * m, DamageSchool::Weapon, 0.0, false);
            }
        }
    }
    (0.0, DamageSchool::Weapon)
}

fn glaive_on_take_damage(
    ctx: &mut HeroKitContext<'_, '_>,
    _src: Option<usize>,
    _dmg: f32,
    _school: DamageSchool,
) -> f32 {
    ctx.add_mark(ctx.caster, marks::BLOODSONG, 1, 20, 12.0);
    1.0
}

static GLAIVE_A_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::dash(
        ValueSpec::var("Range", [8.0; 5]),
        ValueSpec::constant(0.25),
        false,
    )
    .with_school(DamageKind::Crystal)
    .with_path(
        1.8,
        ValueSpec::dmg(0, [100.0, 150.0, 200.0, 250.0, 300.0], 1.3, 0.0, 0.0),
    )
    .with_arrival(2.0, ValueSpec::zero()),
    PrimitiveEffect::self_buff(
        BuffStatKind::MoveSpeedFlat,
        ValueSpec::var("SpeedBoostStrength", [0.55; 5]),
        ValueSpec::var("AfterburnBuffDuration", [5.0; 5]),
    )
    .with_empowered(1, ValueSpec::zero())
    .with_empowered_cc(0.8, 0.0, 0.0, 5.5),
];

fn glaive_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::GlaiveTwistedDash {
        let origin = ctx.caster_pos();
        let dest = ctx.resolve_target_pos(target, 8.0);
        let dash_speed = ctx.talent_mod("DASH_SPEED").unwrap_or(14.0).max(1.0);
        ctx.move_self(dest);
        let moved = origin.dist(ctx.caster_pos());
        if moved > 0.05 {
            let landed = ctx.caster_pos();
            ctx.emit_forced_move(
                ctx.caster_id(),
                crate::ForcedMoveKind::Dash,
                origin,
                landed,
                dash_speed,
                0.0,
                (moved / dash_speed).max(0.1),
            );
        }
    }
    ctx.reset_attack_cd();
    let dmg = (ctx.dmg(
        "Ability__Glaive__B",
        rank,
        0,
        [10.0, 20.0, 30.0, 40.0, 50.0],
        (1.2, 1.0, 0.0),
    ) * 1.5)
        * ctx.talent_dmg_mult(slot);
    if let Some(j) = ctx.resolve_target_idx(target) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        // Twisted Stroke is a guaranteed critical strike triggering Hunt The Weak cleave + Bloodsong.
        let _ = glaive_on_basic_attack(ctx, j, dmg, true);
    }
    Ok(true)
}

fn glaive_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let stacks = ctx.consume_mark(ctx.caster, marks::BLOODSONG);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (base, per_stack) = {
        let v = ctx.vars("Ability__Glaive__C", rank);
        (
            v.var3("Damage", [100.0, 200.0, 300.0]),
            v.var3("DamagePerStack", [15.0, 20.0, 25.0]),
        )
    };
    let total = (base + per_stack * f32::from(stacks)) * d_mult;
    let stun = if ctx.talent_special() == TalentSpecial::GlaiveBloodsongStun {
        ctx.talent_mod("STUN_DURATION").unwrap_or(0.75)
    } else {
        0.0
    };
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 5.4, false) {
        ctx.deal_damage(j, total, DamageSchool::Crystal, 0.0, false);
        if stun > 0.0 {
            ctx.apply_stun(j, stun);
        }
    }
    Ok(true)
}

pub(super) static GLAIVE: HeroKitSpec = HeroKitSpec::new(
    T::Glaive,
    HeroicPerkSpec::new("Hunt The Weak")
        .on_attack(glaive_on_basic_attack)
        .on_damaged(glaive_on_take_damage),
    slot(T::Glaive, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [110.0, 120.0, 130.0, 140.0, 150.0],
        ))
        .with_effects(GLAIVE_A_EFFS),
    slot(T::Glaive, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::var("Range", [3.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [20.0, 25.0, 30.0, 35.0, 40.0],
        ))
        .with_passive(
            BuffStatKind::CritChance,
            ValueSpec::var("BonusCritRate", [0.1, 0.15, 0.2, 0.25, 0.3]),
        )
        .with_exec(glaive_b_cast),
    slot(T::Glaive, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(5.4))
        .with_cost(ValueSpec::var3("Energy Cost", [20.0, 25.0, 30.0]))
        .with_exec(glaive_c_cast),
);

// ============================================================================
// 16. Grumpjaw (tid=396)
// ============================================================================

fn grumpjaw_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let last_gain = ctx.kit().map_or(0, |k| k.timers[0]);
    if ctx.tick >= last_gain {
        let tick = ctx.tick;
        if let Some(k) = ctx.kit_mut() {
            k.timers[0] = tick + TICK_HZ * 3;
        }
        ctx.add_mark(ctx.caster, marks::LIVING_ARMOR, 1, 5, 10.0);
    }
}

fn grumpjaw_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.add_mark(ctx.caster, marks::LIVING_ARMOR, 1, 5, 10.0);
    (0.0, DamageSchool::Weapon)
}

fn grumpjaw_on_take_damage(
    ctx: &mut HeroKitContext<'_, '_>,
    src: Option<usize>,
    _dmg: f32,
    _school: DamageSchool,
) -> f32 {
    let stacks = ctx.mark_stacks(ctx.caster, marks::LIVING_ARMOR);
    let from_hero = src.is_some_and(|si| ctx.room.entities[si].kind == Kind::Hero);
    if stacks > 0 && from_hero && ctx.kit().is_none_or(|k| ctx.tick >= k.timers[1]) {
        let tick = ctx.tick;
        if let Some(k) = ctx.kit_mut() {
            k.timers[1] = tick + TICK_HZ;
            if let Some(m) = k.marks.get_mut(&marks::LIVING_ARMOR) {
                m.stacks = m.stacks.saturating_sub(1);
                if m.stacks == 0 {
                    k.marks.remove(&marks::LIVING_ARMOR);
                }
            }
        }
    }
    (1.0 - 0.06 * f32::from(stacks)).max(0.6)
}

fn grumpjaw_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let stacks = ctx.mark_stacks(ctx.caster, marks::LIVING_ARMOR);
    let start = ctx.caster_pos();
    let goal = ctx.resolve_target_pos(target, 8.0);
    ctx.move_self(goal);
    let end = ctx.caster_pos();
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, slow_dur) = {
        let v = ctx.vars("Ability__Grumpjaw__A", rank);
        let base = v.var_cp("Damage", [75.0, 110.0, 145.0, 180.0, 250.0], 0.75);
        let per = v.var_cp(
            "Bonus Damage Per Perk Stack",
            [10.0, 15.0, 20.0, 25.0, 35.0],
            0.4,
        );
        (
            (base + per * f32::from(stacks)) * d_mult,
            v.var("Victim Slow Duration", [1.0, 1.3, 1.6, 1.9, 2.5]),
        )
    };
    let hits = ctx.enemies_in_radius(end, 3.5, false);
    for &j in &hits {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, 0.65, slow_dur);
    }
    if ctx.talent_special() == TalentSpecial::GrumpjawGrumpyPathDamage {
        let ratio = ctx.talent_mod("SWIPE_TO_CHARGE_DAMAGE").unwrap_or(0.9);
        let rad = ctx.talent_mod("RADIUS").unwrap_or(1.2) + 1.0;
        let path_dmg = dmg * ratio;
        let caster_team = ctx.caster_team();
        let path_hits: Vec<usize> = (0..ctx.room.entities.len())
            .filter(|&j| {
                let e = &ctx.room.entities[j];
                !hits.contains(&j)
                    && e.team != caster_team
                    && ctx.room.entities.hp(j) > 0.0
                    && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                    && crate::combat::line_distance(ctx.room.entities.position(j), start, end)
                        <= rad
            })
            .collect();
        for pj in path_hits {
            ctx.deal_damage(pj, path_dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(pj, 0.65, slow_dur);
        }
    }
    Ok(true)
}

fn grumpjaw_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
    }
    let (dur, aspd, bonus) = {
        let v = ctx.vars("Ability__Grumpjaw__B", rank);
        (
            v.var("Buff Duration", [5.0, 5.0, 5.0, 5.0, 6.0]),
            v.var("Attack Speed Bonus", [0.25, 0.3, 0.35, 0.4, 0.45]),
            v.dmg(0, [40.0, 60.0, 80.0, 100.0, 120.0], 0.9, 1.0, 0.0),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, dur);
    if ctx.talent_special() == TalentSpecial::GrumpjawHangryLifesteal {
        let ls = ctx.talent_mod("BONUS_LIFESTEAL").unwrap_or(0.25);
        ctx.add_buff(ctx.caster, BuffStatKind::Lifesteal, ls, dur);
    }
    ctx.empower_next_attacks(5, bonus, true, 0.0, 0.0, 0.0, 0.0, dur);
    Ok(true)
}

fn grumpjaw_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dmg = ctx.dmg3_cp("Ability__Grumpjaw__C", rank, 0, [400.0, 550.0, 700.0], 1.5)
        * ctx.talent_dmg_mult(AbilitySlot::C);
    let dur = 3.0 + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
    if ctx.talent_special() == TalentSpecial::GrumpjawEatMultiple {
        let start = ctx.caster_pos();
        let dest = ctx.resolve_target_pos(target, 7.0);
        ctx.move_self(dest);
        let end = ctx.caster_pos();
        let caster_team = ctx.caster_team();
        let eaten: Vec<usize> = (0..ctx.room.entities.len())
            .filter(|&j| {
                let e = &ctx.room.entities[j];
                e.team != caster_team
                    && ctx.room.entities.hp(j) > 0.0
                    && e.kind == Kind::Hero
                    && crate::combat::line_distance(ctx.room.entities.position(j), start, end)
                        <= 2.4
            })
            .collect();
        let mut first_host = None;
        for j in eaten {
            let host_id = ctx.room.entities[j].id;
            first_host.get_or_insert(host_id);
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.add_mark(j, marks::GRUMPJAW_EATEN, 1, 1, dur);
            ctx.spawn_effect(
                KitEffectKind::attachment(
                    2,
                    host_id,
                    0.0,
                    (0.0, 1.5),
                    DamageSchool::Crystal,
                    (ctx.tick + TICK_HZ, ctx.tick + seconds_to_ticks(dur)),
                )
                .with_devour(),
                end,
                end,
            );
        }
        if let Some(hid) = first_host {
            ctx.add_mark(ctx.caster, marks::GRUMPJAW_EATING, 1, 1, dur);
            ctx.open_recast(AbilitySlot::C, 1, hid, dur);
        }
        return Ok(true);
    }

    let tj = ctx.resolve_target_idx(target).or_else(|| {
        ctx.enemies_in_radius(ctx.resolve_target_pos(target, 4.0), 2.5, true)
            .into_iter()
            .next()
    });
    let Some(j) = tj else {
        return Ok(true);
    };
    let host_id = ctx.room.entities[j].id;
    ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    ctx.add_mark(ctx.caster, marks::GRUMPJAW_EATING, 1, 1, dur);
    ctx.add_mark(j, marks::GRUMPJAW_EATEN, 1, 1, dur);
    ctx.spawn_effect(
        KitEffectKind::attachment(
            2,
            host_id,
            0.0,
            (0.0, 1.5),
            DamageSchool::Crystal,
            (ctx.tick + TICK_HZ, ctx.tick + seconds_to_ticks(dur)),
        )
        .with_devour(),
        ctx.caster_pos(),
        ctx.caster_pos(),
    );
    ctx.open_recast(AbilitySlot::C, 1, host_id, dur);
    Ok(true)
}

fn grumpjaw_c_spit(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let tid = ctx.kit().map_or(0, |k| k.recast_target[2]);
    ctx.clear_recast(AbilitySlot::C);
    ctx.consume_mark(ctx.caster, marks::GRUMPJAW_EATING);
    let eaten = ctx.pop_all_owned_effects(|eff| {
        matches!(
            eff.kind,
            KitEffectKind::Attachment {
                is_devour: true,
                ..
            }
        )
    });
    let dest = ctx.resolve_target_pos(target, 4.0);
    let mut spat = false;
    for eff in eaten {
        if let KitEffectKind::Attachment { host_id, .. } = eff.kind
            && let Some(j) = ctx.room.index(host_id)
        {
            ctx.consume_mark(j, marks::GRUMPJAW_EATEN);
            let from = ctx.room.entities.position(j);
            if ctx.move_actor(j, dest) {
                spat = true;
                let dist = from.dist(dest);
                if dist > 0.01 {
                    ctx.emit_forced_move(
                        host_id,
                        crate::ForcedMoveKind::Knockback,
                        from,
                        dest,
                        (dist / 0.25).max(14.0),
                        1.5,
                        0.25,
                    );
                }
            }
        }
    }
    if !spat && let Some(j) = ctx.room.index(tid) {
        ctx.consume_mark(j, marks::GRUMPJAW_EATEN);
        let from = ctx.room.entities.position(j);
        if ctx.move_actor(j, dest) {
            let dist = from.dist(dest);
            if dist > 0.01 {
                ctx.emit_forced_move(
                    tid,
                    crate::ForcedMoveKind::Knockback,
                    from,
                    dest,
                    (dist / 0.25).max(14.0),
                    1.5,
                    0.25,
                );
            }
        }
    }
    Ok(true)
}

pub(super) static GRUMPJAW: HeroKitSpec = HeroKitSpec::new(
    T::Grumpjaw,
    HeroicPerkSpec::new("Living Armor")
        .on_tick(grumpjaw_on_tick)
        .on_attack(grumpjaw_on_basic_attack)
        .on_damaged(grumpjaw_on_take_damage),
    slot(T::Grumpjaw, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [50.0, 60.0, 70.0, 80.0, 90.0],
        ))
        .with_exec(grumpjaw_a_cast),
    slot(T::Grumpjaw, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(5.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 40.0, 50.0, 60.0, 70.0],
        ))
        .with_exec(grumpjaw_b_cast),
    slot(T::Grumpjaw, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::var3("Range", [4.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [50.0, 60.0, 70.0]))
        .with_exec(grumpjaw_c_cast),
)
.with_variants(&[variant(
    HeroSlot::C2,
    sub("Ability__Grumpjaw__C_SpitOut", CastTargeting::Directional)
        .with_max_rank(3)
        .with_range(ValueSpec::constant(5.0))
        .with_cd(ValueSpec::var3("Cooldown", [70.0, 60.0, 50.0]))
        .with_exec(grumpjaw_c_spit),
)]);

// ============================================================================
// 21. Joule (tid=253)
// ============================================================================

fn joule_on_take_damage(
    ctx: &mut HeroKitContext<'_, '_>,
    source: Option<usize>,
    _damage: f32,
    _school: DamageSchool,
) -> f32 {
    const LEGACY_MULTIPLIER: f32 = 0.75;
    let (Some(source), Some(heading)) =
        (source, ctx.room.entities.status(ctx.caster).motion_heading)
    else {
        return LEGACY_MULTIPLIER;
    };
    let origin = ctx.caster_pos();
    let attacker = ctx.room.entities.position(source);
    let distance = origin.dist(attacker);
    if distance <= f32::EPSILON {
        return LEGACY_MULTIPLIER;
    }
    let forward = ((attacker.x - origin.x) * heading.cos()
        + (attacker.y - origin.y) * heading.sin())
        / distance;
    // The panel confirms front and directly lateral coverage. The boundary between
    // rear-side hits and a directly rear hit is not established.
    if forward >= -f32::EPSILON {
        0.70
    } else if forward <= -1.0 + f32::EPSILON {
        1.0
    } else {
        LEGACY_MULTIPLIER
    }
}

fn joule_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let goal = ctx.resolve_target_pos(target, 10.0);
    ctx.move_self_forced(goal, crate::ForcedMoveKind::Bounce, 18.0, 3.0);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, stun, slow) = {
        let v = ctx.vars("Ability__Joule__A", rank);
        (
            v.dmg_cp(0, [150.0, 200.0, 250.0, 300.0, 350.0], 1.0) * d_mult,
            v.var("Stun Duration", [0.7, 0.8, 0.9, 1.0, 1.5]),
            v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.6]),
        )
    };
    let no_stun = ctx.talent_special() == TalentSpecial::JouleLeapResetNoStun;
    let mut hit_hero = false;
    for j in ctx.enemies_in_radius(goal, 3.9, false) {
        let d = ctx.room.entities.position(j).dist(goal);
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
        }
        if d <= 2.3 {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            if !no_stun {
                ctx.apply_stun(j, stun);
            }
        } else {
            ctx.deal_damage(j, dmg * 0.5, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(j, slow, 1.5);
            ctx.knockback(j, goal, 3.0, 0.0);
        }
    }
    if no_stun && hit_hero {
        ctx.reset_slot_cd(AbilitySlot::A);
    }
    Ok(true)
}

static JOULE_B_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::dmg(0, [80.0, 110.0, 140.0, 170.0, 260.0], 1.4, 1.7, 0.0),
    DamageKind::Weapon,
    ValueSpec::var("RANGE", [7.0; 5]),
    ValueSpec::constant(35.0),
    ValueSpec::constant(1.2),
)
.with_piercing()
.with_minion_mult(0.6)];

static JOULE_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::channel_beam(
    ValueSpec::var3("CHANNEL_TIME", [1.5; 3]),
    6.0,
    ValueSpec::constant(14.0),
    1.8,
    ValueSpec::var3_scaled("DAMAGE_PER_SEC", [600.0, 900.0, 1200.0], 2.2),
    DamageKind::Crystal,
)
.with_beam_opts(true, false, false, ValueSpec::zero(), 0.5)];

pub(super) static JOULE: HeroKitSpec = HeroKitSpec::new(
    T::Joule,
    HeroicPerkSpec::new("Heavy Plating").on_damaged(joule_on_take_damage),
    slot(T::Joule, S::A, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(10.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [100.0, 115.0, 130.0, 145.0, 160.0],
        ))
        .with_exec(joule_a_cast),
    slot(T::Joule, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [7.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [50.0, 55.0, 60.0, 65.0, 35.0],
        ))
        .with_effects(JOULE_B_EFFS),
    slot(T::Joule, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::constant(14.0))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 125.0, 150.0]))
        .with_charges(ValueSpec::constant(1.0), ValueSpec::zero())
        .with_effects(JOULE_C_EFFS),
);

// ============================================================================
// 23. Kensei (tid=412)
// ============================================================================

fn kensei_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let add = if ctx.talent_special() == TalentSpecial::KenseiMaxStacksOnHit {
        4
    } else {
        1
    };
    let stacks = ctx.add_mark(ctx.caster, marks::STANCE_COUNTER, add, 4, 8.0);
    if stacks >= 4 {
        ctx.consume_mark(ctx.caster, marks::STANCE_COUNTER);
        let lvl = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
        let bar = (60.0 + 12.0 * lvl + ctx.room.entities[ctx.caster].weapon_power() * 0.5)
            * ctx.talent_barrier_mult(AbilitySlot::A);
        ctx.grant_barrier(ctx.caster, bar, 3.0, None);
    }
    let my_max = ctx.room.entities.max_hp(ctx.caster);
    let tgt_max = ctx.room.entities.max_hp(target_idx);
    if tgt_max > my_max {
        return (base * 0.15, DamageSchool::Weapon);
    }
    (0.0, DamageSchool::Weapon)
}

fn kensei_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let kensho = ctx.consume_mark(ctx.caster, marks::KENSHO_STANCE) > 0;
    if kensho {
        ctx.clear_buff_stat(ctx.caster, BuffStatKind::MoveSpeedFlat);
    }
    let range = if kensho { 5.5 } else { 3.1 };
    let goal = ctx.resolve_target_pos(target, range);
    ctx.move_self(goal);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, slow) = {
        let v = ctx.vars("Ability__Kensei__A", rank);
        (
            v.dmg_wp(0, [20.0, 40.0, 60.0, 80.0, 100.0], 0.65) * d_mult,
            v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5]),
        )
    };
    for j in ctx.enemies_in_radius(goal, 2.8, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if kensho {
            ctx.apply_slow(j, slow, 1.2);
        }
    }
    let stage = ctx.kit().map_or(0, |k| k.step_stage[0]);
    if stage < 2 {
        // Official COOLDOWN_OVERRIDE = 0.10s (2 ticks); identical rule for humans and AI
        // (AI controller paces bot recasts to 0.35s in `plan_virtual_player_commands`).
        ctx.open_recast_with_delay(AbilitySlot::A, stage + 1, 0, 7.5, seconds_to_ticks(0.10));
    } else {
        ctx.clear_recast(AbilitySlot::A);
    }
    Ok(true)
}

fn kensei_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let aim = ctx.resolve_target_pos(target, 3.5);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, fort, decay_spd, decay_dur) = {
        let v = ctx.vars("Ability__Kensei__B", rank);
        (
            v.dmg_wp(0, [20.0, 35.0, 50.0, 65.0, 110.0], 1.0) * d_mult,
            v.var_wp(
                "FORT_HEALTH_PER_SECOND",
                [30.0, 50.0, 70.0, 90.0, 110.0],
                0.5,
            ) * 4.0,
            v.var("DECAYING_SPEED_AFTER_CAST", [1.0; 5]),
            v.var("DECAYING_SPEED_DURATION", [2.5; 5]),
        )
    };
    for j in ctx.enemies_in_radius(aim, 2.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
    }
    ctx.grant_fortified(ctx.caster, fort, 4.0);
    ctx.add_decaying_buff(
        ctx.caster,
        BuffStatKind::MoveSpeedFlat,
        decay_spd,
        decay_dur,
    );
    ctx.add_mark(ctx.caster, marks::KENSHO_STANCE, 1, 1, decay_dur);
    if ctx.talent_special() == TalentSpecial::KenseiEmpoweredInvuln {
        let inv = ctx.talent_mod("DURATION").unwrap_or(1.1);
        ctx.set_untargetable(ctx.caster, inv);
    }
    Ok(true)
}

fn kensei_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let kensho = ctx.consume_mark(ctx.caster, marks::KENSHO_STANCE) > 0;
    if kensho {
        ctx.clear_buff_stat(ctx.caster, BuffStatKind::MoveSpeedFlat);
    }
    let goal = ctx.resolve_target_pos(target, 10.0);
    ctx.move_self(goal);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, stun) = {
        let v = ctx.vars("Ability__Kensei__C", rank);
        (
            v.dmg3_wp(0, [200.0, 300.0, 400.0], 1.0) * d_mult,
            v.var3("STUN_DURATION", [0.6, 0.8, 1.0]),
        )
    };
    let mut hit_hero = false;
    for j in ctx.enemies_in_radius(goal, 3.0, false) {
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
            if kensho {
                ctx.apply_stun(j, stun);
            }
        }
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
    }
    if hit_hero && ctx.talent_special() == TalentSpecial::KenseiResetOnUltHit {
        ctx.reset_slot_cd(AbilitySlot::C);
    }
    Ok(true)
}

const KENSEI_A: AbilityKitSpec = slot(T::Kensei, S::A, CastTargeting::Directional)
    .with_range(ValueSpec::var("RANGE", [3.1; 5]))
    .with_cost(ValueSpec::var("ENERGY COST", [25.0; 5]))
    .with_exec(kensei_a_cast);

static KENSEI_VARIANTS: &[AbilityVariantSpec] = &[variant(HeroSlot::A2, KENSEI_A)];

pub(super) static KENSEI: HeroKitSpec = HeroKitSpec::new(
    T::Kensei,
    HeroicPerkSpec::new("Immovable Mind").on_attack(kensei_on_basic_attack),
    KENSEI_A,
    slot(T::Kensei, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [3.5; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(kensei_b_cast),
    slot(T::Kensei, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.7))
        .with_range(ValueSpec::var3("RANGE", [10.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 120.0, 140.0]))
        .with_exec(kensei_c_cast),
)
.with_variants(KENSEI_VARIANTS);

// ============================================================================
// 27. Hero009 / Krul (tid=254)
// ============================================================================

fn krul_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let stat = ctx.kit().map_or(0, |k| k.stationary_ticks);
    if u64::from(stat) == TICK_HZ + 10 && ctx.room.in_brush(ctx.caster_pos()) {
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.8, 2.5);
        ctx.add_mark(ctx.caster, marks::KRUL_SHADOWS, 1, 1, 2.5);
        ctx.empower_next_attacks(1, 0.0, false, 0.0, 0.4, 1.5, 0.0, 3.0);
    }
}

fn krul_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let stacks = ctx.add_mark(target_idx, marks::WEAKNESS, 1, 8, 4.0);
    let ls_per = if ctx.room.entities.ability_ranks(ctx.caster)[1] >= 5 {
        0.075
    } else {
        0.05
    };
    ctx.add_buff(
        ctx.caster,
        BuffStatKind::Lifesteal,
        ls_per * f32::from(stacks),
        4.0,
    );
    (0.0, DamageSchool::Weapon)
}

fn krul_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        let dmg = ctx.dmg("Ability__Krul__A", rank, 0, [0.0; 5], (0.7, 1.4, 0.0))
            * ctx.talent_dmg_mult(slot);
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        ctx.add_mark(j, marks::WEAKNESS, 1, 8, 4.0);
    }
    let bar = ctx.var_cp(
        "Ability__Krul__A",
        rank,
        "Barrier",
        [80.0, 200.0, 320.0, 440.0, 560.0],
        1.25,
    ) * ctx.talent_barrier_mult(slot);
    ctx.grant_barrier(ctx.caster, bar, 2.0, None);
    Ok(true)
}

fn krul_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let stacks = ctx.consume_mark(j, marks::WEAKNESS);
        let d_mult = ctx.talent_dmg_mult(slot);
        let h_mult = ctx.talent_heal_mult(slot);
        let (dmg, heal) = {
            let v = ctx.vars("Ability__Krul__B", rank);
            let base_dmg = v.var_cp("Damage", [60.0, 120.0, 180.0, 240.0, 360.0], 0.9);
            let stack_dmg = v.var_cp("DAMAGE_PER_STACK", [30.0, 45.0, 60.0, 75.0, 100.0], 0.3);
            let base_heal = v.var_cp("Heal", [40.0, 60.0, 80.0, 100.0, 140.0], 0.4);
            let stack_heal = v.var_cp("HEAL_PER_STACK", [30.0, 35.0, 40.0, 45.0, 60.0], 0.2);
            (
                (base_dmg + stack_dmg * f32::from(stacks)) * d_mult,
                (base_heal + stack_heal * f32::from(stacks)) * h_mult,
            )
        };
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.heal_unit(ctx.caster, heal);
        if ctx.talent_special() == TalentSpecial::KrulSmiteHealsAllies {
            let rad = ctx.talent_mod("RADIUS").unwrap_or(9.0);
            for aj in ctx.allies_in_radius(ctx.caster_pos(), rad, false, true) {
                ctx.heal_unit(aj, heal);
            }
        }
    }
    Ok(true)
}

fn krul_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let apply_stacks = if ctx.talent_special() == TalentSpecial::KrulUltMaxWeakness {
        ctx.talent_mod("STACKS")
            .unwrap_or(8.0)
            .round()
            .clamp(1.0, 12.0) as u8
    } else {
        match rank {
            1 => 2,
            2 => 3,
            _ => 4,
        }
    };
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, stun, slow_dur) = {
        let v = ctx.vars("Ability__Krul__C", rank);
        (
            v.var3_cp("Damage", [250.0, 450.0, 650.0], 1.2) * d_mult,
            v.var3("Stun Duration", [1.6, 1.8, 2.0]),
            v.var3("Slow Duration", [2.6, 3.3, 4.0]),
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, 12.0);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            18.0 / TICK_HZ as f32,
            1.4,
            0.0,
            DamageSchool::Crystal,
        )
        .with_return_to_caster(1.0)
        .with_impact(crate::heroes::engine::ProjectileImpact::KrulHellrazor {
            base_damage: dmg,
            base_stun: stun,
            slow_duration: slow_dur,
            apply_stacks,
            traveled: 0.0,
        }),
        origin,
        end,
        Some(crate::ProjectileDefinition::KrulHellrazor),
    );
    Ok(true)
}

pub(super) static KRUL: HeroKitSpec = HeroKitSpec::new(
    T::Hero009,
    HeroicPerkSpec::new("Shadows Empower Me")
        .on_tick(krul_on_tick)
        .on_attack(krul_on_basic_attack),
    slot(T::Hero009, S::A, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [45.0, 50.0, 55.0, 60.0, 65.0],
        ))
        .with_exec(krul_a_cast),
    slot(T::Hero009, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(3.2))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [45.0, 50.0, 55.0, 60.0, 65.0],
        ))
        .with_exec(krul_b_cast),
    slot(T::Hero009, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("Energy Cost", [55.0, 70.0, 85.0]))
        .with_exec(krul_c_cast),
);

// ============================================================================
// 29. Leo (tid=913)
// ============================================================================

fn leo_on_ability_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) {
    let mut bonus = 0.5;
    if ctx.talent_special() == TalentSpecial::LeoTurboMoveSpeed {
        bonus += ctx.talent_mod("PASSIVE_MOVEMENT").unwrap_or(0.05) * 3.0;
    }
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, bonus, 3.0);
    ctx.add_mark(ctx.caster, marks::LEO_PERK_SPEED, 1, 1, 3.0);
}

fn leo_consume_empowered(ctx: &mut HeroKitContext<'_, '_>) -> bool {
    if ctx.talent_special() == TalentSpecial::LeoUltEmpowersBoth {
        ctx.mark_stacks(ctx.caster, marks::LEO_EMPOWERED) > 0
    } else {
        ctx.consume_mark(ctx.caster, marks::LEO_EMPOWERED) > 0
    }
}

fn leo_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let emp = leo_consume_empowered(ctx);
    let dmg = ctx.dmg_wp(
        "Ability__Leo__A",
        rank,
        0,
        [80.0, 160.0, 240.0, 320.0, 480.0],
        2.8,
    ) * ctx.talent_dmg_mult(slot)
        * if emp { 1.2 } else { 1.0 };
    let aim = ctx.resolve_target_pos(target, 3.8);
    for j in ctx.enemies_in_radius(aim, 2.8, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if emp {
            let tid = ctx.room.entities[j].id;
            let pos = ctx.room.entities.position(j);
            ctx.spawn_effect(
                KitEffectKind::dot(
                    0,
                    tid,
                    dmg * 0.15,
                    DamageSchool::Weapon,
                    0.7,
                    (TICK_HZ, ctx.tick + TICK_HZ, ctx.tick + TICK_HZ * 3),
                ),
                pos,
                pos,
            );
        }
    }
    Ok(true)
}

fn leo_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let emp = leo_consume_empowered(ctx);
    let goal = ctx.resolve_target_pos(target, 8.0);
    ctx.move_self(goal);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, slow, slow_dur) = {
        let v = ctx.vars("Ability__Leo__B", rank);
        (
            v.dmg_wp(0, [60.0, 100.0, 140.0, 180.0, 220.0], 2.0)
                * d_mult
                * if emp { 1.2 } else { 1.0 },
            v.var_scaled("SLOW_STRENGTH", [0.1; 5], 0.0, 0.003, 0.0, 0.0)
                .min(0.75),
            v.var("SLOW_DURATION", [1.5, 1.5, 1.5, 1.5, 2.0]),
        )
    };
    let taunt = ctx.talent_special() == TalentSpecial::LeoCycloneTaunt;
    for j in ctx.enemies_in_radius(goal, 3.2, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if emp {
            ctx.apply_root(j, slow_dur);
        } else {
            ctx.apply_slow(j, slow, slow_dur);
        }
        if taunt && ctx.room.entities[j].kind == Kind::Hero {
            ctx.apply_taunt(j, 1.2);
        }
    }
    Ok(true)
}

fn leo_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(slot);
    let nearby_heroes = ctx.enemies_in_radius(ctx.caster_pos(), 3.5, true);
    if !nearby_heroes.is_empty() {
        let total = ctx.eval_var(
            "Ability__Leo__C",
            rank,
            ValueSpec::var3_scaled("TOTAL_DAMAGE", [250.0, 375.0, 500.0], 0.0).with_wp(1.5),
        ) * d_mult;
        let origin = ctx.caster_pos();
        for j in nearby_heroes {
            ctx.knockback(j, origin, 3.5, 0.0);
            ctx.apply_stun(j, 0.8);
            ctx.deal_damage(j, total, DamageSchool::Weapon, 0.0, false);
        }
    } else {
        let goal = ctx.resolve_target_pos(target, 6.0);
        ctx.move_self(goal);
        let dmg = ctx.dmg3_wp("Ability__Leo__C", rank, 0, [150.0, 225.0, 300.0], 1.5) * d_mult;
        for j in ctx.enemies_in_radius(goal, 3.2, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        }
    }
    let dur = ctx.talent_mod("BUFF_DURATION").unwrap_or(6.0);
    ctx.add_mark(ctx.caster, marks::LEO_EMPOWERED, 1, 1, dur);
    Ok(true)
}

pub(super) static LEO: HeroKitSpec = HeroKitSpec::new(
    T::Leo,
    HeroicPerkSpec::new("Turbo Blade")
        .with_cleave(2.2, 0.75)
        .on_cast(leo_on_ability_cast),
    slot(T::Leo, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::constant(3.8))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(leo_a_cast),
    slot(T::Leo, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::var("RANGE", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_exec(leo_b_cast),
    slot(T::Leo, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var3("RANGE", [6.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_exec(leo_c_cast),
);

// ============================================================================
// 35. Ozo (tid=274) — 3-step A combo, 3-hop targeted B bounce, C Bangarang
// ============================================================================

fn ozo_a_step(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let stage = ctx.kit().map_or(0, |k| k.step_stage[slot.idx()]);
    let next_stage = if stage >= 2 { 0 } else { stage + 1 };
    let d_mult = ctx.talent_dmg_mult(slot);
    let h_mult = ctx.talent_heal_mult(slot);
    let (win, dmg, heal_per_hit) = {
        let v = ctx.vars("Ability__Ozo__A1", rank);
        (
            v.var("ComboWindowDuration", [5.0; 5]),
            v.dmg(0, [25.0, 35.0, 45.0, 55.0, 65.0], 0.75, 0.2, 1.0) * d_mult,
            v.var_cp("HealPerHeroHit", [20.0, 40.0, 60.0, 80.0, 100.0], 0.15) * h_mult,
        )
    };
    let pos = ctx.resolve_target_pos(target, 4.5);
    move_toward_or_dash(ctx, ctx.caster_pos().advance(pos, 1.5));
    let rad = if ctx.talent_special() == TalentSpecial::OzoCircusHealsAllies {
        ctx.talent_mod("RADIUS").unwrap_or(4.0)
    } else {
        2.8
    };
    let hits = ctx.enemies_in_radius(ctx.caster_pos(), rad, false);
    let mut total_heal = 0.0;
    for j in hits {
        let is_hero = ctx.room.entities[j].kind == Kind::Hero;
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        total_heal += if is_hero {
            heal_per_hit
        } else {
            heal_per_hit * 0.3
        };
    }
    if total_heal > 0.0 {
        if ctx.talent_special() == TalentSpecial::OzoCircusHealsAllies {
            for a in ctx.allies_in_radius(ctx.caster_pos(), rad, true, true) {
                ctx.heal_unit(a, total_heal);
            }
        } else {
            ctx.heal_unit(ctx.caster, total_heal);
        }
    }
    if next_stage > 0 {
        ctx.open_recast(AbilitySlot::A, next_stage, 0, win);
    } else {
        ctx.clear_recast(AbilitySlot::A);
    }
    Ok(true)
}

fn ozo_b_bounce_hop(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let stage = ctx.kit().map_or(0, |k| k.step_stage[slot.idx()]);
    let tj = ctx.resolve_target_idx(target).or_else(|| {
        let pos = ctx.resolve_target_pos(target, 7.0);
        ctx.enemies_in_radius(pos, 5.0, false).into_iter().next()
    });
    let dest = tj
        .map(|j| ctx.room.entities.position(j))
        .unwrap_or_else(|| ctx.resolve_target_pos(target, 7.0));
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Bounce, 16.0, 2.2);
    let mult = ctx.talent_dmg_mult(slot);
    let (fort, fort_dur, dmg, rad, slow, fdmg, frad, spd, sdur) = {
        let v = ctx.vars("Ability__Ozo__B", rank);
        (
            v.var_cp(
                "FortifiedHealthStrength",
                [25.0, 50.0, 75.0, 100.0, 125.0],
                0.15,
            ),
            v.var("FortifiedHealthDuration", [1.5; 5]),
            v.var_cp("BounceDamage", [60.0, 120.0, 180.0, 240.0, 300.0], 0.7) * mult,
            v.var("BounceRadius", [2.0; 5]),
            v.var("IntermediateBounceSlow", [0.6; 5]),
            v.var_cp("FinalDamage", [80.0, 160.0, 240.0, 320.0, 400.0], 0.7) * mult,
            v.var("FinalRadius", [3.9; 5]),
            v.var("FinalBounceSpeedBoost", [3.0; 5]),
            v.var("SpeedBoostDuration", [2.0; 5]),
        )
    };
    let fort_mult = ctx.talent_mod("FORTIFIED_HEALTH_MODIFIER").unwrap_or(1.0);
    ctx.grant_fortified(ctx.caster, fort * fort_mult, fort_dur);

    if stage < 2 {
        for j in ctx.enemies_in_radius(dest, rad.max(2.0), false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(j, slow, 1.0);
        }
        let target_id = tj.map_or(0, |j| ctx.room.entities[j].id);
        ctx.open_recast(AbilitySlot::B, stage + 1, target_id, 2.5);
    } else {
        // 3rd hop: FinalBounce AoE + MS boost.
        ctx.clear_recast(AbilitySlot::B);
        for j in ctx.enemies_in_radius(dest, frad, false) {
            ctx.deal_damage(j, fdmg, DamageSchool::Crystal, 0.0, false);
        }
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, sdur);
        ctx.add_mark(ctx.caster, marks::OZO_BOUNCE_SPEED, 1, 1, sdur);
        if ctx.talent_special() == TalentSpecial::OzoThirdBounceReset {
            ctx.reset_slot_cd(AbilitySlot::B);
        }
    }
    Ok(true)
}

const OZO_BANGARANG_RANGE: f32 = 10.0;

fn ozo_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    // A locked target may die or disappear during ChargeDuration.
    let Some(primary) = ctx.resolve_target_idx(target) else {
        return Ok(true);
    };
    let victim = &ctx.room.entities[primary];
    if victim.kind != Kind::Hero
        || victim.team == ctx.caster_team()
        || ctx.room.entities.hp(primary) <= 0.0
        || ctx.room.is_untargetable(primary)
    {
        return Ok(true);
    }
    let d_mult = ctx.talent_dmg_mult(slot);
    let (secondary, primary_dmg, stun, speed, duration, flip, push) = {
        let v = ctx.vars("Ability__Ozo__C", rank);
        (
            v.dmg3_cp(1, [125.0, 200.0, 275.0], 0.75) * d_mult,
            v.dmg3_cp(0, [250.0, 400.0, 550.0], 1.5) * d_mult,
            v.var3("StunDuration", [0.8; 3]),
            v.var3("RollSpeed", [20.0; 3]),
            v.var3("RollDuration", [1.0; 3]),
            v.var3("PrimaryTargetFlingDistance", [2.5; 3]),
            v.var3("SecondaryTargetFlingDistance", [2.5; 3]),
        )
    };
    let origin = ctx.caster_pos();
    let goal = ctx.resolve_target_pos(target, OZO_BANGARANG_RANGE.min(speed * duration));
    if !ctx.move_self_forced(goal, crate::ForcedMoveKind::Dash, speed, 0.) {
        return Ok(true);
    }
    let dest = ctx.caster_pos();
    let distance = origin.dist(dest);
    ctx.add_mark(
        ctx.caster,
        marks::OZO_ROLLING,
        1,
        1,
        (distance / speed).max(0.05),
    );
    let (dx, dy) = unit_dir(origin, dest);
    // Sweep Ozo's body along the roll and deflect bystanders to their own
    // side of the path. The locked hero never takes this secondary hit.
    let radius = crate::ecs::world::basic_attack_collision_radius(&ctx.room.entities[ctx.caster]);
    for j in ctx.enemies_in_range_of(origin, false, |unit| {
        distance + radius + crate::ecs::world::basic_attack_collision_radius(unit)
    }) {
        let pos = ctx.room.entities.position(j);
        if j == primary
            || ctx.room.is_untargetable(j)
            || crate::heroes::engine::point_to_segment_dist(pos, origin, dest)
                > radius + crate::ecs::world::basic_attack_collision_radius(&ctx.room.entities[j])
        {
            continue;
        }
        let side = if dx * (pos.y - origin.y) < dy * (pos.x - origin.x) {
            -1.
        } else {
            1.
        };
        let from = Position {
            x: pos.x + dy * side,
            y: pos.y - dx * side,
        };
        ctx.deal_damage(j, secondary, DamageSchool::Crystal, 0.0, false);
        if ctx.room.entities.hp(j) > 0. {
            ctx.knockback(j, from, push, 0.0);
        }
    }

    // C_Finisher is automatic only on arrival. A clamped roll can fall short
    // if the hero escaped during the wind-up.
    if dest == ctx.room.entities.position(primary) && ctx.room.entities.hp(primary) > 0. {
        ctx.deal_damage(primary, primary_dmg, DamageSchool::Crystal, 0.0, false);
        if ctx.room.entities.hp(primary) > 0. {
            ctx.apply_stun(primary, stun);
            let ahead = Position {
                x: dest.x + dx,
                y: dest.y + dy,
            };
            ctx.knockback(primary, ahead, flip, 0.0);
        }
    }
    Ok(true)
}

static OZO_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::A2,
        sub("Ability__Ozo__A2", CastTargeting::TargetLocationOrEntity).with_exec(ozo_a_step),
    ),
    variant(
        HeroSlot::B2,
        sub(
            "Ability__Ozo__B_QueueBounce",
            CastTargeting::TargetLocationOrEntity,
        )
        .with_exec(ozo_b_bounce_hop),
    ),
];

pub(super) static OZO: HeroKitSpec = HeroKitSpec::new(
    T::Ozo,
    HeroicPerkSpec::new("Perk__Ozo").with_heal_received(1.17, 0.13 / 11.0),
    slot(T::Ozo, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(4.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [50.0, 55.0, 60.0, 65.0, 75.0],
        ))
        .with_exec(ozo_a_step),
    slot(T::Ozo, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(7.0))
        .with_cost(ValueSpec::var("Energy Cost", [100.0; 5]))
        .with_exec(ozo_b_bounce_hop),
    slot(T::Ozo, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::var3("ChargeDuration", [0.8; 3]))
        .with_range(ValueSpec::constant(OZO_BANGARANG_RANGE))
        .with_cost(ValueSpec::var3("Energy Cost", [120.0; 3]))
        .with_exec(ozo_c_cast),
)
.with_variants(OZO_VARIANTS);

// ============================================================================
// 38. Reim (tid=266) — Frostguard + Winter Spire + Chill Winds + Valkyrie
// ============================================================================

fn reim_grant_chill_fortified(ctx: &mut HeroKitContext<'_, '_>, dealt: f32) {
    if dealt <= 0.0 {
        return;
    }
    let mut dur = 2.5;
    if ctx.talent_special() == TalentSpecial::ReimLongFortified {
        dur += 2.0;
    }
    ctx.grant_fortified(ctx.caster, dealt * 0.3, dur);
    if ctx.talent_special() == TalentSpecial::ReimChillBarrierSlowImmune {
        ctx.set_unstoppable(ctx.caster, 1.0);
    }
}

fn reim_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    let cp = ctx.eval_inputs().cp;
    let lvl = f32::from(ctx.room.entities.level(ctx.caster));
    ctx.apply_slow(target_idx, 0.35, 2.0);
    let tick_dmg = 12.0 + lvl * 3.0 + cp * 0.3;
    spawn_single_hit_dot(
        ctx,
        AbilitySlot::A,
        target_idx,
        tick_dmg,
        DamageSchool::Crystal,
        2.0,
        1.0,
    );
    reim_grant_chill_fortified(ctx, tick_dmg);
    (12.0 + lvl * 2.0 + cp * 0.25, DamageSchool::Crystal)
}

fn reim_perk_ability_hit(ctx: &mut HeroKitContext<'_, '_>, _target_idx: usize, dealt: f32) {
    reim_grant_chill_fortified(ctx, dealt);
}

fn reim_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 14.0);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, inner, outer, stun, slow, slow_dur) = {
        let v = ctx.vars("Ability__Reim__C", rank);
        (
            v.dmg3_cp(0, [300.0, 450.0, 600.0], 1.8) * d_mult,
            v.var3("Stun Radius", [2.0; 3]),
            v.var3("AOE Radius", [3.5; 3]),
            v.var3("Stun Duration", [0.9, 1.2, 1.5]),
            v.var3("Slow Magnitude", [0.8; 3]),
            v.var3("Max Slow Duration", [4.0, 5.0, 6.0]),
        )
    };
    for j in ctx.enemies_in_radius(center, outer, false) {
        let dist = ctx.room.entities.position(j).dist(center);
        let mult = if dist <= inner { 1.0 } else { 0.5 };
        ctx.deal_damage(j, dmg * mult, DamageSchool::Crystal, 0.0, false);
        if dist <= inner {
            ctx.apply_stun(j, stun);
        }
        ctx.apply_slow(j, slow, slow_dur);
    }
    if ctx.talent_special() == TalentSpecial::None
        && let Some(pct) = ctx.talent_mod("MAX_HEALTH_TO_BARRIER")
    {
        let bar = ctx.room.entities.max_hp(ctx.caster) * pct * ctx.talent_barrier_mult(slot);
        let bdur = ctx.talent_mod("BARRIER_DURATION").unwrap_or(2.0);
        ctx.grant_barrier(ctx.caster, bar, bdur, None);
    }
    Ok(true)
}

const REIM_A_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::delayed_blast(
        ValueSpec::var("First Hit Delay", [0.5; 5]),
        ValueSpec::var("Radius", [2.0; 5]),
        ValueSpec::dmg(0, [60.0, 100.0, 140.0, 180.0, 220.0], 0.8, 0.0, 0.0),
        DamageKind::Crystal,
    )
    .with_slow(ValueSpec::constant(0.35), ValueSpec::constant(1.5))
    .with_minion_mult(0.75),
    PrimitiveEffect::delayed_blast(
        ValueSpec::var("Second Hit Delay", [1.0; 5]),
        ValueSpec::var("Radius", [2.0; 5]),
        ValueSpec::dmg(1, [80.0, 140.0, 200.0, 260.0, 320.0], 1.6, 0.0, 0.0),
        DamageKind::Crystal,
    )
    .with_slow(ValueSpec::constant(0.45), ValueSpec::constant(2.0))
    .with_minion_mult(0.75),
];

const REIM_B_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::zero(),
    ValueSpec::var("Range", [4.5; 5]),
    ValueSpec::dmg(0, [60.0, 100.0, 140.0, 180.0, 220.0], 0.6, 0.0, 0.0),
    DamageKind::Crystal,
)
.with_cc(
    ValueSpec::zero(),
    ValueSpec::var("B_RootDuration", [1.0, 1.0, 1.0, 1.0, 1.5]),
    ValueSpec::zero(),
)
.with_minion_mult(0.7)];

fn reim_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.exec_primitives("Ability__Reim__A", slot, rank, target, REIM_A_EFFECTS);
    if ctx.talent_special() == TalentSpecial::ReimSpirePathDamage {
        let origin = ctx.caster_pos();
        let d_mult = ctx.talent_dmg_mult(slot);
        let (range, impact_dmg) = {
            let v = ctx.vars("Ability__Reim__A", rank);
            (
                v.var("Range", [6.0, 6.0, 6.0, 6.0, 8.0]),
                v.dmg_cp(1, [80.0, 140.0, 200.0, 260.0, 320.0], 1.6) * d_mult,
            )
        };
        let goal = ctx.resolve_target_pos(target, range);
        let travel_ratio = ctx.talent_mod("IMPACT_TO_TRAVEL_DAMAGE").unwrap_or(0.35);
        let travel_dmg = impact_dmg * travel_ratio;
        let caster_team = ctx.caster_team();
        let path_hits: Vec<usize> = (0..ctx.room.entities.len())
            .filter(|&j| {
                let e = &ctx.room.entities[j];
                e.team != caster_team
                    && ctx.room.entities.hp(j) > 0.0
                    && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                    && crate::combat::line_distance(ctx.room.entities.position(j), origin, goal)
                        <= 1.8
            })
            .collect();
        for pj in path_hits {
            ctx.deal_damage(pj, travel_dmg, DamageSchool::Crystal, 0.0, false);
        }
    }
    Ok(true)
}

pub(super) static REIM: HeroKitSpec = HeroKitSpec::new(
    T::Reim,
    HeroicPerkSpec::new("Perk__Reim")
        .on_attack(reim_perk_attack)
        .on_ability_dmg(reim_perk_ability_hit),
    slot(T::Reim, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var("Lock Time", [0.3; 5]))
        .with_range(ValueSpec::var("Range", [6.0, 6.0, 6.0, 6.0, 8.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_exec(reim_a_cast),
    slot(T::Reim, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("Range", [4.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_effects(REIM_B_EFFECTS),
    slot(T::Reim, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var3("Delay Before Spawn", [0.6; 3]))
        .with_range(ValueSpec::constant(14.0))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 125.0, 150.0]))
        .with_exec(reim_c_cast),
);

// ============================================================================
// 41. Hero016 / Rona (tid=260) — Bloodrage resource + Red Mist
// ============================================================================

const BLOODRAGE_COMBAT_DELAY: u64 = 5 * TICK_HZ;
const BLOODRAGE_DECAY_INTERVAL: u64 = TICK_HZ / 10;
const BLOODRAGE_DECAY: f32 = 1.2;

fn rona_gain_bloodrage(ctx: &mut HeroKitContext<'_, '_>, amount: f32) {
    let mult = if ctx.talent_special() == TalentSpecial::RonaMaxBloodrage {
        1.25
    } else {
        1.0
    };
    ctx.add_resource(amount * mult);
    if amount > 0.0 {
        rona_refresh_bloodrage_decay(ctx);
    }
}

fn rona_refresh_bloodrage_decay(ctx: &mut HeroKitContext<'_, '_>) {
    let decay_at = ctx.tick + BLOODRAGE_COMBAT_DELAY + BLOODRAGE_DECAY_INTERVAL;
    ctx.kit_or_insert().bloodrage_decay_at = Some(decay_at);
}

fn rona_decay_bloodrage(ctx: &mut HeroKitContext<'_, '_>) {
    if let Some(decay_at) = ctx.kit().and_then(|kit| kit.bloodrage_decay_at)
        && ctx.tick >= decay_at
    {
        ctx.add_resource(-BLOODRAGE_DECAY);
        let next = (ctx.resource() > 0.0).then_some(ctx.tick + BLOODRAGE_DECAY_INTERVAL);
        ctx.kit_or_insert().bloodrage_decay_at = next;
    }
}

fn rona_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target_idx: usize,
    _base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    let basic_rage = if ctx.talent_special() == TalentSpecial::RonaMaxBloodrage {
        10.0
    } else {
        8.0
    };
    ctx.add_rona_basic_bloodrage(basic_rage);
    rona_refresh_bloodrage_decay(ctx);
    if ctx.talent_special() == TalentSpecial::RonaAttacksReduceA {
        ctx.reduce_slot_cd(AbilitySlot::A, 1.0);
    }
    ctx.reduce_slot_cd(AbilitySlot::B, 1.0);
    (0.0, DamageSchool::Weapon)
}

fn rona_perk_damaged(
    ctx: &mut HeroKitContext<'_, '_>,
    _source: Option<usize>,
    _amount: f32,
    _school: DamageSchool,
) -> f32 {
    rona_gain_bloodrage(ctx, 5.0);
    1.0
}

fn rona_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.end_rona_whirlwind();
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, impact_dmg, rage_hit, fort, rup_dmg) = {
        let v = ctx.vars("Ability__Rona__A", rank);
        (
            v.var("Range", [8.0; 5]),
            v.dmg_cp(0, [60.0, 85.0, 110.0, 135.0, 185.0], 1.0) * d_mult,
            v.var("RagePerHeroHit", [25.0, 25.0, 25.0, 25.0, 35.0]),
            v.var(
                "Fortified_Health_Strength",
                [50.0, 70.0, 90.0, 110.0, 150.0],
            ),
            v.dmg_cp(1, [100.0, 140.0, 180.0, 220.0, 300.0], 2.0),
        )
    };
    let dest = ctx.resolve_target_pos(target, range);
    move_toward_or_dash(ctx, dest);
    let mut hero_hits = 0u32;
    for j in ctx.enemies_in_radius(dest, 2.2, false) {
        if ctx.room.entities[j].kind == Kind::Hero {
            hero_hits += 1;
        }
        ctx.deal_damage(j, impact_dmg, DamageSchool::Weapon, 0.0, false);
    }
    if hero_hits > 0 {
        rona_gain_bloodrage(ctx, rage_hit * hero_hits as f32);
        ctx.grant_fortified(ctx.caster, fort * hero_hits as f32, 4.0);
    }
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            2.5,
            TICK_HZ / 2,
            ctx.tick + seconds_to_ticks(0.8),
            ctx.tick + seconds_to_ticks(3.8),
            rup_dmg / 3.0,
            DamageSchool::Weapon,
        )
        .with_zone_opts(41, 0.0, 0.0, false, (0.0, 0.0))
        .with_slow(0.4, 0)
        .with_minion_mult(0.65),
        dest,
        dest,
    );
    Ok(true)
}

fn rona_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.end_rona_whirlwind();
    let tj = ctx.resolve_target_idx(target);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, rage, win) = {
        let v = ctx.vars("Ability__Rona__B", rank);
        (
            v.dmg(0, [10.0, 20.0, 30.0, 40.0, 70.0], 1.0, 0.0, 0.9) * d_mult,
            v.var("RageGainOnHit", [5.0, 10.0, 15.0, 20.0, 25.0]),
            v.var("SecondHitWindow", [3.0; 5]),
        )
    };
    if let Some(j) = tj {
        move_toward_or_dash(
            ctx,
            ctx.caster_pos().advance(ctx.room.entities.position(j), 2.5),
        );
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        rona_gain_bloodrage(ctx, rage);
    }
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.5, 3.0);
    let target_id = tj.map_or(0, |j| ctx.room.entities[j].id);
    ctx.add_mark(ctx.caster, marks::RONA_SECOND_HIT, 1, 1, win);
    ctx.open_recast(AbilitySlot::B, 1, target_id, win);
    Ok(true)
}

fn rona_b_followup(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.end_rona_whirlwind();
    ctx.consume_mark(ctx.caster, marks::RONA_SECOND_HIT);
    ctx.clear_recast(AbilitySlot::B);
    let rage_frac = if ctx.talent_special() == TalentSpecial::RonaMaxBloodrage {
        (ctx.resource() / 100.0).clamp(0.25, 2.5)
    } else {
        (ctx.resource() / ctx.resource_max().max(1.0)).clamp(0.25, 1.0)
    };
    let spent = ctx.resource();
    ctx.spend_resource(spent);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (max_dmg, aspd, adur) = {
        let v = ctx.vars("Ability__Rona__B_FollowUp", rank);
        (
            v.var_scaled(
                "SecondHitMaxDamage",
                [20.0, 40.0, 60.0, 80.0, 140.0],
                2.0,
                1.8,
                0.0,
                0.0,
            ) * d_mult,
            v.var("BonusASPDStrength", [0.25, 0.3, 0.35, 0.4, 0.5]),
            v.var("Bonus_ASPD_Duration", [2.0, 2.5, 3.0, 3.5, 4.0]),
        )
    };
    if let Some(tj) = ctx.resolve_target_idx(target).or_else(|| {
        ctx.enemies_in_radius(ctx.caster_pos(), 4.5, false)
            .into_iter()
            .next()
    }) {
        ctx.deal_damage(tj, max_dmg * rage_frac, DamageSchool::Weapon, 0.0, false);
        ctx.apply_mortal_wound(tj, 3.0);
    }
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, adur);
    ctx.add_mark(ctx.caster, marks::RONA_ATTACK_FASTER, 1, 1, adur);
    Ok(true)
}

fn rona_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dps, fort, fort_duration, rad) = {
        let v = ctx.vars("Ability__Rona__C", rank);
        (
            v.dmg3(0, [250.0, 350.0, 450.0], 1.2, 1.7, 0.0) * d_mult,
            v.var3("FortifiedHealthStrength", [50.0, 100.0, 150.0]),
            v.var3("FortifiedHealthDuration", [1.0; 3]),
            v.var3("DamageRadius", [1.9; 3]),
        )
    };
    ctx.start_rona_fortification(fort, fort_duration);
    ctx.set_unstoppable(ctx.caster, 3.0);
    if ctx.talent_special() == TalentSpecial::RonaWhirlwindMoveSpeed {
        let ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.2);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, 3.5);
    }
    ctx.kit_or_insert().recast_until[AbilitySlot::C.idx()] = u64::MAX;
    let pos = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad.max(2.3),
            crate::heroes::engine::RONA_WHIRLWIND_PULSE_TICKS,
            ctx.tick,
            u64::MAX,
            dps,
            DamageSchool::Weapon,
        )
        .with_zone_opts(
            crate::heroes::engine::RONA_WHIRLWIND_ZONE,
            0.0,
            0.0,
            true,
            (0.0, 0.0),
        )
        .with_minion_mult(0.8),
        pos,
        pos,
    );
    Ok(true)
}

fn rona_cancel_whirlwind(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    Ok(ctx.end_rona_whirlwind())
}

static RONA_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::B2,
        sub(
            "Ability__Rona__B_FollowUp",
            CastTargeting::TargetLocationOrEntity,
        )
        .with_exec(rona_b_followup),
    ),
    variant(
        HeroSlot::C2,
        sub("Ability__Rona__CancelWhirlwind", CastTargeting::InstantSelf)
            .with_cd(ValueSpec::constant(10.0))
            .with_exec(rona_cancel_whirlwind),
    ),
];

pub(super) static RONA: HeroKitSpec = HeroKitSpec::new(
    T::Rona,
    HeroicPerkSpec::new("Perk__Rona")
        .with_aa_mult(0.9)
        .on_tick(rona_decay_bloodrage)
        .on_attack(rona_perk_attack)
        .on_damaged(rona_perk_damaged),
    slot(T::Rona, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_exec(rona_a_cast),
    slot(T::Rona, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::var("Range", [5.0; 5]))
        .with_exec(rona_b_cast),
    slot(T::Rona, S::C, CastTargeting::InstantSelf)
        .with_gate(CastGate::RequiresMinimumResource(50))
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::var3("DamageRadius", [1.9; 3]))
        .with_exec(rona_c_cast),
)
.with_resource(ResourceKind::Bloodrage, 100.0, 0.0, 0.0)
.with_variants(RONA_VARIANTS);

// ============================================================================
// 43. Sanfeng (tid=446)
// ============================================================================

fn sanfeng_perk_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) {
    let lvl = f32::from(ctx.room.entities.level(ctx.caster));
    ctx.grant_fortified(ctx.caster, 50.0 + lvl * 25.0, 3.0);
}

fn sanfeng_perk_damaged(
    ctx: &mut HeroKitContext<'_, '_>,
    src: Option<usize>,
    _amount: f32,
    _school: DamageSchool,
) -> f32 {
    let in_stance = ctx.kit().is_some_and(|k| ctx.tick < k.timers[0]);
    if in_stance {
        if let Some(k) = ctx.kit_mut() {
            k.timers[0] = 0;
        }
        let rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
        let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
        let (dmg, stun) = {
            let v = ctx.vars("Ability__Sanfeng__A", rank);
            (
                v.dmg(0, [35.0, 80.0, 125.0, 170.0, 260.0], 0.8, 0.0, 1.0) * d_mult * 1.5,
                v.var("STUN_DURATION", [0.6, 0.7, 0.8, 0.9, 1.0]),
            )
        };
        ctx.add_mark(ctx.caster, marks::SANFENG_COUNTER_SUCCESS, 1, 1, 2.0);
        let mut victims = ctx.enemies_in_radius(ctx.caster_pos(), 3.5, false);
        if let Some(si) = src
            && ctx.room.entities[si].team != ctx.caster_team()
            && ctx.room.entities.hp(si) > 0.0
            && ctx.caster_pos().dist(ctx.room.entities.position(si)) <= 5.0
            && !victims.contains(&si)
        {
            victims.push(si);
        }
        for j in victims {
            ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
            ctx.apply_stun(j, stun);
        }
        if ctx.talent_special() == TalentSpecial::SanfengCounterRefreshesA {
            ctx.reset_slot_cd(AbilitySlot::A);
        }
        0.5
    } else {
        1.0
    }
}

fn sanfeng_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let stance = ctx.var("Ability__Sanfeng__A", rank, "STANCE_DURATION", [0.9; 5]);
    if rank >= 5 {
        ctx.set_unstoppable(ctx.caster, 2.0);
    }
    let until = ctx.tick + seconds_to_ticks(stance);
    ctx.kit_or_insert().timers[0] = until;
    Ok(true)
}

fn sanfeng_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, range) = {
        let v = ctx.vars("Ability__Sanfeng__B", rank);
        (
            v.dmg(0, [200.0, 350.0, 500.0, 650.0, 800.0], 0.6, 0.4, 0.0) * d_mult,
            v.var("RANGE", [9.0; 5]),
        )
    };
    let aim = ctx.resolve_target_pos(target, range);
    let slow_dur = if ctx.talent_special() == TalentSpecial::SanfengDivineFistSlow {
        ctx.talent_mod("SLOW_DURATION").unwrap_or(1.4)
    } else {
        0.0
    };
    for j in ctx.enemies_in_radius(aim, 3.2, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if slow_dur > 0.0 {
            ctx.apply_slow(j, 0.45, slow_dur);
        }
    }
    Ok(true)
}

const SANFENG_C_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::cone_wave(
    ValueSpec::var3("DAMAGE_RADIUS", [6.5; 3]),
    180.0,
    ValueSpec::dmg3(0, [400.0, 600.0, 800.0], 0.6, 0.4, 0.0),
    DamageKind::Weapon,
)
.with_cc(
    ValueSpec::var3("STUN_DURATION", [1.6; 3]),
    ValueSpec::zero(),
    ValueSpec::zero(),
)
.with_knockback(3.0)
.with_minion_mult(0.75)];

fn sanfeng_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() != TalentSpecial::SanfengReverseFling {
        ctx.exec_primitives("Ability__Sanfeng__C", slot, rank, target, SANFENG_C_EFFECTS);
        return Ok(true);
    }
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, dmg, stun) = {
        let v = ctx.vars("Ability__Sanfeng__C", rank);
        (
            v.var3("DAMAGE_RADIUS", [6.5; 3]),
            v.dmg3(0, [400.0, 600.0, 800.0], 0.6, 0.4, 0.0) * d_mult,
            v.var3("STUN_DURATION", [1.6; 3]),
        )
    };
    let fling = ctx.talent_mod("DISTANCE_THROWN").unwrap_or(10.0);
    let origin = ctx.caster_pos();
    for j in ctx.enemies_in_radius(origin, range, false) {
        let is_hero = ctx.room.entities[j].kind == Kind::Hero;
        let mult = if is_hero { 1.0 } else { 0.75 };
        ctx.deal_damage(j, dmg * mult, DamageSchool::Weapon, 0.0, false);
        if is_hero {
            ctx.apply_stun(j, stun);
            let epos = ctx.room.entities.position(j);
            let (dx, dy) = unit_dir(origin, epos);
            let far_side = Position {
                x: epos.x + dx,
                y: epos.y + dy,
            };
            ctx.knockback(j, far_side, fling, 0.0);
        }
    }
    Ok(true)
}

pub(super) static SANFENG: HeroKitSpec = HeroKitSpec::new(
    T::Sanfeng,
    HeroicPerkSpec::new("Perk__Sanfeng")
        .on_cast(sanfeng_perk_cast)
        .on_damaged(sanfeng_perk_damaged),
    slot(T::Sanfeng, S::A, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::constant(3.2))
        .with_exec(sanfeng_a_cast),
    slot(T::Sanfeng, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var("RANGE", [9.0; 5]))
        .with_exec(sanfeng_b_cast),
    slot(T::Sanfeng, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::var3("DAMAGE_RADIUS", [6.5; 3]))
        .with_exec(sanfeng_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0);

// ============================================================================
// 45. Shin (tid=927)
// ============================================================================

fn shin_add_heat(ctx: &mut HeroKitContext<'_, '_>, amount: u8) {
    let stacks = ctx.add_mark(ctx.caster, marks::HEAT, amount, 4, 6.0);
    if stacks > 0 {
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::MoveSpeedFlat,
            0.35 * f32::from(stacks),
            4.0,
        );
    }
}

fn shin_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    if slot == AbilitySlot::A
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[0] == 1 && ctx.tick < k.recast_until[0])
    {
        ctx.clear_recast(AbilitySlot::A);
        let range = ctx.var(
            "Ability__Shin__A1",
            rank,
            "Range",
            [8.0, 8.0, 8.0, 8.0, 9.0],
        );
        let dmg = ctx.var_cp(
            "Ability__Shin__A",
            rank,
            "EmpDamage",
            [150.0, 192.0, 234.0, 276.0, 360.0],
            1.5,
        ) * 0.65
            * d_mult;
        let (origin, _, end) = ctx.aim_ray(target, range);
        ctx.spawn_effect(
            KitEffectKind::projectile(
                0,
                rank,
                22.0 / TICK_HZ as f32,
                1.4,
                dmg,
                DamageSchool::Crystal,
            )
            .with_piercing()
            .with_minion_mult(0.7),
            origin,
            end,
        );
        return Ok(true);
    }

    let empowered = ctx.mark_stacks(ctx.caster, marks::HEAT) >= 4;
    if empowered {
        ctx.consume_mark(ctx.caster, marks::HEAT);
    }
    let bonus_range = ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let (range, dmg) = {
        let v = ctx.vars("Ability__Shin__A", rank);
        (
            if empowered {
                v.var("BonusRange", [8.0, 8.0, 8.0, 8.0, 9.0])
            } else {
                v.var("Range", [7.0, 7.0, 7.0, 7.0, 8.0])
            } + bonus_range,
            if empowered {
                v.var_cp("EmpDamage", [150.0, 192.0, 234.0, 276.0, 360.0], 1.5)
            } else {
                v.dmg_cp(0, [110.0, 150.0, 190.0, 230.0, 300.0], 1.23)
            } * d_mult,
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            0,
            rank,
            20.0 / TICK_HZ as f32,
            1.5,
            dmg,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_minion_mult(0.7),
        origin,
        end,
    );
    if empowered {
        ctx.open_recast(AbilitySlot::A, 1, 0, 3.5);
    } else {
        shin_add_heat(ctx, 1);
    }
    Ok(true)
}

fn shin_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = 6.0 + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let pos = ctx.resolve_target_pos(target, range);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    if slot == AbilitySlot::B
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[1] == 1 && ctx.tick < k.recast_until[1])
    {
        ctx.clear_recast(AbilitySlot::B);
        let root_dur = ctx.var(
            "Ability__Shin__B1",
            rank,
            "Root_Duration",
            [0.7, 0.7, 0.7, 0.7, 1.0],
        );
        let dmg = ctx.var_cp(
            "Ability__Shin__B",
            rank,
            "EmpDamage",
            [100.0, 133.0, 166.0, 199.0, 232.0],
            1.5,
        ) * 0.55
            * d_mult;
        let hits = ctx.enemies_in_radius(pos, 2.8, false);
        if let Some(&first) = hits.first() {
            ctx.launch_homing(
                first,
                None,
                Some(AbilitySlot::B),
                crate::ProjectileDefinition::ShinFireShotEmpowered,
                15.0,
                crate::heroes::engine::HomingImpact::VisualOnly,
            );
        }
        for j in hits {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_root(j, root_dur);
        }
        return Ok(true);
    }

    let empowered = ctx.mark_stacks(ctx.caster, marks::HEAT) >= 4;
    if empowered {
        ctx.consume_mark(ctx.caster, marks::HEAT);
    }
    let (dmg, slow, slow_dur, root_dur) = {
        let v = ctx.vars("Ability__Shin__B", rank);
        (
            if empowered {
                v.var_cp("EmpDamage", [100.0, 133.0, 166.0, 199.0, 232.0], 1.5)
            } else {
                v.dmg_cp(0, [80.0, 110.0, 140.0, 170.0, 200.0], 1.0)
            } * d_mult,
            v.var("B_Slow", [0.3, 0.325, 0.35, 0.375, 0.4]),
            v.var("B_Slow_Durartion", [3.0, 3.0, 3.0, 3.0, 3.5]),
            v.var("Root_Duration", [0.7, 0.7, 0.7, 0.7, 1.0]),
        )
    };
    let hits = ctx.enemies_in_radius(pos, 2.8, false);
    if let Some(&first) = hits.first() {
        let def = if empowered {
            crate::ProjectileDefinition::ShinFireShotEmpowered
        } else {
            crate::ProjectileDefinition::ShinFireShot
        };
        ctx.launch_homing(
            first,
            None,
            Some(AbilitySlot::B),
            def,
            15.0,
            crate::heroes::engine::HomingImpact::VisualOnly,
        );
    }
    for j in hits {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, slow_dur);
        if empowered {
            ctx.apply_root(j, root_dur);
        }
    }
    if empowered {
        ctx.open_recast(AbilitySlot::B, 1, 0, 3.0);
    } else {
        shin_add_heat(ctx, 1);
    }
    Ok(true)
}

fn shin_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::C);
    if slot == AbilitySlot::C
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[2] == 1 && ctx.tick < k.recast_until[2])
    {
        ctx.clear_recast(AbilitySlot::C);
        let pos = ctx.resolve_target_pos(target, 7.5);
        move_toward_or_dash(ctx, pos);
        let dmg = ctx.var_cp(
            "Ability__Shin__C",
            rank,
            "DisplayDamage",
            [200.0, 250.0, 300.0, 300.0, 300.0],
            1.0,
        ) * d_mult;
        for j in ctx.enemies_in_radius(pos, 3.2, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        }
        return Ok(true);
    }

    let empowered = ctx.mark_stacks(ctx.caster, marks::HEAT) >= 4;
    if empowered {
        ctx.consume_mark(ctx.caster, marks::HEAT);
    }
    let pos = ctx.resolve_target_pos(target, 7.0);
    move_toward_or_dash(ctx, pos);
    let dmg = if empowered {
        ctx.var_cp(
            "Ability__Shin__C",
            rank,
            "EmpDamage",
            [900.0, 1050.0, 1200.0, 1200.0, 1200.0],
            1.2,
        )
    } else {
        ctx.var_cp(
            "Ability__Shin__C",
            rank,
            "DisplayDamage",
            [200.0, 250.0, 300.0, 300.0, 300.0],
            1.0,
        )
    } * d_mult;
    for j in ctx.enemies_in_radius(pos, 3.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        if empowered {
            ctx.apply_stun(j, 0.8);
        }
    }
    if empowered {
        ctx.open_recast(AbilitySlot::C, 1, 0, 3.5);
    } else {
        shin_add_heat(ctx, 2);
    }
    Ok(true)
}

fn shin_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target_idx: usize,
    _raw_dmg: f32,
    _is_crit: bool,
) -> (f32, DamageSchool) {
    let pct = ctx.talent_mod("PASSIVE_CRYSTAL").unwrap_or(0.0);
    let bonus = if pct > 0.0 {
        ctx.eval_inputs().cp * pct
    } else {
        0.0
    };
    (bonus, DamageSchool::Crystal)
}

static SHIN_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::A2,
        sub("Ability__Shin__A1", CastTargeting::Directional)
            .with_range(ValueSpec::var("Range", [8.0, 8.0, 8.0, 8.0, 9.0]))
            .with_cd(ValueSpec::var("Cooldown", [6.0, 5.5, 5.0, 4.5, 3.0]))
            .with_exec(shin_a_cast),
    ),
    variant(
        HeroSlot::B2,
        sub("Ability__Shin__B1", CastTargeting::GroundPoint)
            .with_range(ValueSpec::var("Range", [6.0; 5]))
            .with_cd(ValueSpec::var("Cooldown", [8.0, 7.5, 7.0, 6.5, 6.0]))
            .with_exec(shin_b_cast),
    ),
    variant(
        HeroSlot::C2,
        sub("Ability__Shin__C2", CastTargeting::GroundPoint)
            .with_max_rank(3)
            .with_range(ValueSpec::constant(7.5))
            .with_cd(ValueSpec::var3("COOLDOWN", [60.0, 50.0, 40.0]))
            .with_exec(shin_c_cast),
    ),
];

pub(super) static SHIN: HeroKitSpec = HeroKitSpec::new(
    T::Shin,
    HeroicPerkSpec::new("Perk__Shin").on_attack(shin_perk_attack),
    slot(T::Shin, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 8.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(shin_a_cast),
    slot(T::Shin, S::B, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("Range", [6.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(shin_b_cast),
    slot(T::Shin, S::C, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var3("RANGE", [7.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 120.0, 140.0]))
        .with_exec(shin_c_cast),
)
.with_variants(SHIN_VARIANTS);

// ============================================================================
// 50. Tony (tid=397)
// ============================================================================

fn tony_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if ctx.talent_special() == TalentSpecial::TonyPerkAspdBarrier {
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::AttackSpeed,
            ctx.talent_mod("BONUS_ATTACKSPEED").unwrap_or(0.0),
            0.25,
        );
    }
}

fn tony_perk_take_damage(
    ctx: &mut HeroKitContext<'_, '_>,
    _source_idx: Option<usize>,
    _amount: f32,
    _school: DamageSchool,
) -> f32 {
    if ctx.mark_stacks(ctx.caster, marks::TONY_PERK_CONTROL) == 0 {
        let mult = if ctx.talent_special() == TalentSpecial::TonyPerkAspdBarrier {
            1.0 + ctx.talent_mod("BARRIER_MODIFIER").unwrap_or(0.0)
        } else {
            1.0
        };
        // Solo c65272bb: actors 1517 and 1521 gain 90/60 at level one,
        // then 112/82 at level two. Only the former has +150 bonus health.
        let level = ctx.room.entities.level(ctx.caster).clamp(1, 12);
        let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
        let barrier = (60.0 + 22.0 * f32::from(level - 1) + 0.2 * bonus_hp) * mult;
        let cooldown = halcyon_data::ability_profiles::tony_barrier_cooldown(level);
        ctx.add_mark(ctx.caster, marks::TONY_PERK_BARRIER, 1, 1, 2.0);
        ctx.grant_barrier(ctx.caster, barrier, 2.0, None);
        ctx.add_mark(ctx.caster, marks::TONY_PERK_CONTROL, 1, 1, cooldown);
    }
    1.0
}

fn tony_punch_bonus(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    let v = ctx.vars("Ability__Tony__A", rank);
    let damage = [10., 20., 30., 40., 50.];
    let bonus = if ctx.room.is_5v5_enabled() {
        // The Rise tooltip specifies BWR. In c65272bb a rank-one
        // punch with 83 weapon into 100 armor deals (83 + 10) / 2.
        v.var_scaled("BONUS_WEAPON_DAMAGE", damage, 0., 0., 0.7, 0.)
    } else {
        v.var_wp("BONUS_WEAPON_DAMAGE", damage, 0.7)
    };
    bonus * ctx.talent_dmg_mult(AbilitySlot::A)
}

/// Resolve the bonus at contact. The boost can expire during the swing,
/// and the post-hit perk advances the punch only after damage is dealt.
pub(crate) fn tony_rise_punch(
    ctx: &HeroKitContext<'_, '_>,
    target_idx: usize,
) -> Option<(f32, crate::ImpactEffect)> {
    let active = |mark| ctx.mark_stacks(ctx.caster, mark) != 0;
    if !active(marks::TONY_A_BOOST) {
        return None;
    }
    let effect = if active(marks::TONY_A_FIRST) || active(marks::TONY_A_SECOND) {
        crate::ImpactEffect::Standard
    } else if active(marks::TONY_A_THIRD) {
        crate::ImpactEffect::TonyFinalPunch
    } else {
        return None;
    };
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    let target = &ctx.room.entities[target_idx];
    let atk = ctx.room.kit_bonus_stats(ctx.caster);
    let def = ctx.room.kit_bonus_stats(target_idx);
    let armor = crate::items::actives::armor_with_shred(
        target,
        ctx.room.entities.item_runtime(target_idx),
        ctx.tick,
    );
    let raw = tony_punch_bonus(ctx, rank)
        * (1. + atk.damage_amp)
        * ctx
            .room
            .hero_5v5_weapon_multiplier(ctx.caster_id(), target.kind);
    let damage = crate::items::shop::mitigated(
        raw,
        (armor + def.armor_flat) * (1. + def.armor_pct),
        ctx.room.entities[ctx.caster].item_stats.armor_pierce + atk.armor_pierce,
    );
    Some((damage, effect))
}

fn tony_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw_dmg: f32,
    _is_crit: bool,
) -> (f32, DamageSchool) {
    let Some(remaining) = ctx
        .kit()
        .and_then(|k| k.marks.get(&marks::TONY_A_BOOST))
        .map(|m| m.until.saturating_sub(ctx.tick))
        .filter(|&ticks| ticks != 0)
    else {
        return (0.0, DamageSchool::Weapon);
    };
    // In c65272bb each hit replaces only the next punch. The three
    // replacements share the original speed/damage buff's deadline.
    let final_hit = if ctx.consume_mark(ctx.caster, marks::TONY_A_FIRST) != 0 {
        ctx.add_mark_ticks(ctx.caster, marks::TONY_A_SECOND, 1, 1, remaining);
        false
    } else if ctx.consume_mark(ctx.caster, marks::TONY_A_SECOND) != 0 {
        ctx.add_mark_ticks(ctx.caster, marks::TONY_A_THIRD, 1, 1, remaining);
        false
    } else if ctx.consume_mark(ctx.caster, marks::TONY_A_THIRD) != 0 {
        ctx.consume_mark(ctx.caster, marks::TONY_A_BOOST);
        true
    } else {
        return (0.0, DamageSchool::Weapon);
    };
    let a_rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    let (stun, dash_distance, dash_speed) = {
        let v = ctx.vars("Ability__Tony__A", a_rank);
        (
            v.var("STUN_DURATION", [0.8, 0.8, 0.8, 0.8, 1.2]),
            v.var("DASH_DISTANCE", [3.5; 5]),
            v.var("DASH_SPEED", [20.; 5]),
        )
    };
    // c65272bb: all eight 0x0403 punches toward stationary jungle
    // targets land between 1.843 and 1.850 units from the target.
    const TARGET_STANDOFF: f32 = 1.85;
    let start = ctx.caster_pos();
    let goal = ctx.room.entities.position(target_idx);
    let travel = (start.dist(goal) - TARGET_STANDOFF).min(dash_distance);
    let status = ctx.room.entities.status(ctx.caster);
    if travel > 0.01 && status.root_until <= ctx.tick && status.stun_until <= ctx.tick {
        ctx.move_self_forced(
            start.advance(goal, travel),
            crate::ForcedMoveKind::Dash,
            dash_speed,
            0.,
        );
    }
    if final_hit {
        ctx.apply_stun(target_idx, stun);
        if ctx.talent_special() == TalentSpecial::TonyJawbreakerAoE {
            let bonus = tony_punch_bonus(ctx, a_rank);
            let center = ctx.room.entities.position(target_idx);
            for j in ctx.enemies_in_radius(center, 3.0, false) {
                if j != target_idx {
                    ctx.deal_damage(j, bonus * 0.75, DamageSchool::Weapon, 0.0, false);
                    ctx.apply_stun(j, stun * 0.65);
                }
            }
        }
    }
    // Rise already included this bonus in the single weapon impact.
    let extra = if ctx.room.is_5v5_enabled() {
        0.
    } else {
        tony_punch_bonus(ctx, a_rank)
    };
    (extra, DamageSchool::Weapon)
}

fn tony_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (dur, aspd, ms) = {
        let v = ctx.vars("Ability__Tony__A", rank);
        (
            v.var("EMPOWER_DURATION", [4.0; 5]),
            v.var("BONUS_ATTACK_SPEED", [0.4, 0.5, 0.6, 0.7, 0.8]),
            v.var("MOVEMENTSPEED_AMOUNT", [2.0, 2.25, 2.5, 2.75, 3.0]),
        )
    };
    ctx.consume_mark(ctx.caster, marks::TONY_A_SECOND);
    ctx.consume_mark(ctx.caster, marks::TONY_A_THIRD);
    ctx.add_mark(ctx.caster, marks::TONY_A_FIRST, 1, 1, dur);
    ctx.add_mark(ctx.caster, marks::TONY_A_BOOST, 1, 1, dur);
    // c65272bb, 50.042s and 120.038s. Elapsed play time plus shared
    // recovery gives 0.832 and 0.814 s at 1 and 1.033 AS respectively.
    // Both fit 1 / (AS + 0.2) without a 03F3 or 041C attack speed bonus.
    let speed = if ctx.room.is_5v5_enabled() && matches!(rank, 1 | 2) {
        (BuffStatKind::AttackRecoverySpeed, 0.2)
    } else {
        (BuffStatKind::AttackSpeed, aspd)
    };
    ctx.bind_mark_stats(
        marks::TONY_A_BOOST,
        &[
            (
                BuffStatKind::AttackRange,
                halcyon_data::ability_profiles::TONY_JAWBREAKER_RANGE_BONUS,
            ),
            speed,
            (BuffStatKind::MoveSpeedFlat, ms),
        ],
    );
    ctx.reset_attack_cd();
    Ok(true)
}

fn tony_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dest = ctx.resolve_target_pos(target, 5.0);
    move_toward_or_dash(ctx, dest);
    let d_mult = ctx.talent_dmg_mult(slot);
    let b_wp = ctx.eval_inputs().bonus_wp.min(200.0) * 0.004;
    let (dr, dmg, base_taunt) = {
        let v = ctx.vars("Ability__Tony__B", rank);
        (
            v.var("DAMAGE_REDUCTION", [0.25; 5]),
            v.dmg_cp(0, [50.0, 90.0, 130.0, 170.0, 210.0], 1.25) * d_mult,
            v.var("TAUNT_DURATION", [1.2, 1.2, 1.2, 1.2, 1.6]),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::DamageReduction, dr, 0.8);
    ctx.consume_mark(ctx.caster, marks::TONY_PERK_CONTROL);
    let bonus_dur = (b_wp + base_taunt).min(2.0);
    for j in ctx.enemies_in_radius(dest, 3.8, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_taunt(j, bonus_dur);
    }
    Ok(true)
}

fn tony_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dest = ctx.resolve_target_pos(target, 7.5);
    move_toward_or_dash(ctx, dest);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, rad, dist, stun, ms, aspd, bdur) = {
        let v = ctx.vars("Ability__Tony__C", rank);
        (
            v.dmg3(0, [300.0, 450.0, 600.0], 1.0, 1.5, 0.0) * d_mult,
            v.var3("KNOCKAWAY_RADIUS", [3.5; 3]),
            v.var3("KNOCKAWAY_DISTANCE", [8.0, 13.0, 18.0]).min(12.0),
            v.var3("KNOCKAWAY_STUN_DURATION", [0.3; 3]),
            v.var3("MOVEMENTSPEED_AMOUNT", [2.0, 2.25, 2.5]),
            v.var3("ATTACKSPEED_AMOUNT", [0.5, 0.6, 0.7]),
            v.var3("SELFBUFF_DURATION", [4.0; 3]),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, bdur);
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, bdur);
    for j in ctx.enemies_in_radius(dest, rad, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.apply_stun(j, stun);
        ctx.knockback(j, dest, dist, stun);
    }
    Ok(true)
}

pub(super) static TONY: HeroKitSpec = HeroKitSpec::new(
    T::Tony,
    HeroicPerkSpec::new("Perk__Tony")
        .on_tick(tony_perk_tick)
        .on_attack(tony_perk_attack)
        .on_damaged(tony_perk_take_damage),
    slot(T::Tony, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(3.5))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(tony_a_cast),
    slot(T::Tony, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.35))
        .with_range(ValueSpec::var("RANGE", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [80.0, 90.0, 100.0, 110.0, 120.0],
        ))
        .with_exec(tony_b_cast),
    slot(T::Tony, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.35))
        .with_range(ValueSpec::constant(9.0))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0; 3]))
        .with_exec(tony_c_cast),
);
