//! Warrior & brawler hero kit specifications (15 heroes).

use super::strike_damage::{Base, Weapon};
#[allow(unused_imports)]
use super::{
    S, T, clamp_pos, has_nearby_active_zone, lerp_pos, move_toward_or_dash, native_cd, native_cost,
    native_range, native_startup, slot, sub, unit_dir, variant,
};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
use crate::heroes::engine::over_time::{Damage, Repeating, Tail};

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
// 2. Alpha (tid=268)
// ============================================================================

/// c65272bb: the health cost is paid before the thruster and dash. Only
/// the negative half of Core Overload increases this cost.
fn alpha_start_core_charge(ctx: &mut HeroKitContext<'_, '_>, cast: crate::CastPreview) {
    let rank = cast.rank;
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD_COST);
    let v = ctx.vars("Ability__Alpha__B", rank);
    let pct = v.var("Health Cost", [0.02; 5])
        + v.var("Health Cost Pct Inc Per Stack", [0.02; 5]) * f32::from(stacks);
    let hp = ctx.room.entities.hp(ctx.caster);
    let health_cost = (hp * pct).min((hp - 1.).max(0.));
    ctx.room.entities.set_hp_accounted(
        ctx.caster,
        hp - health_cost,
        crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
    );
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
        ctx.reduce_slot_cd_for_event(AbilitySlot::B, seconds);
        ctx.after_impact(crate::HeroAbilityEvent::AlphaCoreChargeReduction {
            source: ctx.caster_id(),
            seconds,
        });
        if !ctx.room.is_aral_lane() {
            alpha_refresh_overload(ctx, target_idx, rank, None);
        }
    }
    (0.0, DamageSchool::Weapon)
}

pub(crate) fn aral_alpha_overload(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    bonus_weapon: f32,
) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    if rank > 0 {
        alpha_refresh_overload(ctx, target_idx, rank, Some(bonus_weapon));
    }
}

/// One mark owns the full attack speed grant. A default attack renews its
/// deadline without adding a stack. Reboot and expiry revoke the grant.
fn alpha_overload_mark(ctx: &mut HeroKitContext<'_, '_>, mark: u8, add: u8, rank: u8) {
    let vars = ctx.vars("Ability__Alpha__B", rank);
    let duration = vars.var("Stacks Duration", [8.; 5]);
    let limit = vars.var("Max Stacks", [4.; 5]) as u8;
    let aral = ctx.room.is_aral_lane();
    let previous = ctx.mark_stacks(ctx.caster, mark);
    let stacks = if aral && add > 0 {
        ctx.grant_mark_stack(mark, limit, duration)
    } else {
        ctx.add_mark(ctx.caster, mark, add, limit, duration)
    };
    if mark == marks::CORE_OVERLOAD
        && stacks > 0
        && (aral || add > 0)
        && ctx.has_talent("Talent_Alpha_CoreOverclock")
    {
        let per_stack = ctx.talent_mod("ATTACK_SPEED_PER_STACK").unwrap_or(0.15);
        let amount = per_stack * f32::from(stacks);
        if aral {
            if stacks > previous {
                super::alpha::grant_speed(ctx, previous, per_stack);
            }
            ctx.bind_mark_stats(mark, &[(BuffStatKind::AttackSpeed, amount)]);
        } else {
            ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, amount, duration);
        }
    }
}

#[test]
fn both_core_overload_marks_use_the_loaded_stack_cap() {
    let mut book = crate::heroes::engine::HeroKitBook::load(halcyon_data::GameData::builtin())
        .unwrap()
        .unwrap();
    let vars = &mut book
        .heroes
        .get_mut("Alpha")
        .unwrap()
        .abilities
        .get_mut(ALPHA.b.ability_id)
        .unwrap()
        .vars;
    assert_eq!(vars["Max Stacks"].ranks, [4.; 5]);
    vars.get_mut("Max Stacks").unwrap().ranks[2] = 2.;
    let (mut w, ..) = super::tests::prepare_hero_matchup(&ALPHA, 7);
    std::sync::Arc::make_mut(&mut w.abilities).hero_kits = Some(book);
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    for mark in [marks::CORE_OVERLOAD, marks::CORE_OVERLOAD_COST] {
        for _ in 0..4 {
            alpha_overload_mark(&mut ctx, mark, 1, 3);
        }
        alpha_overload_mark(&mut ctx, mark, 0, 3);
        assert_eq!(ctx.mark_stacks(0, mark), 2);
    }
}

fn alpha_refresh_overload(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    r: u8,
    opening_bonus_weapon: Option<f32>,
) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    if stacks > 0 {
        // 00 #74242..45 and #88170..73 include pre-existing Breaking Point
        // stacks but exclude this hit's grant and Core Overclock's multiplier.
        let mut inputs = ctx.eval_inputs();
        if let Some(bonus) = opening_bonus_weapon {
            inputs.bonus_wp = bonus;
        }
        // Solo Rise c65272bb #10516, #11334, #13249: no bonus weapon
        // gives exactly 7 * 0.25 HP per stack against a lane minion.
        let heal_per = ctx.eval_with_inputs(
            "Ability__Alpha__B",
            r,
            ValueSpec::var_scaled(
                "Heal Bonus per stack",
                [7.0, 8.0, 9.0, 10.0, 12.0],
                0.0,
                0.0,
                0.03,
                0.0,
            ),
            inputs,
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
        // 00 #88531..34: Termination suppresses Core Overload healing.
        // Both timers still refresh and equipment lifesteal still lands.
        let amount = heal_per * f32::from(stacks) * mult;
        if !ctx.room.is_aral_lane() {
            ctx.heal_unit(ctx.caster, amount);
        } else if ctx
            .room
            .alpha_detonation_deadline(ctx.caster_id())
            .is_none()
        {
            // #9000 is 2.6624999 before rounding the recipient's HP.
            ctx.heal_unit_with_kind(ctx.caster, amount, crate::HealKind::AbilityImpact);
        }
        alpha_overload_mark(ctx, marks::CORE_OVERLOAD, 0, r);
        if ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD_COST) > 0 {
            alpha_overload_mark(ctx, marks::CORE_OVERLOAD_COST, 0, r);
        }
    }
}

fn alpha_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        super::alpha::prime_directive(ctx, rank, target);
        return Ok(true);
    }
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    let (range, base_dmg, per_stack, slow, radius, slow_duration) = {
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
            v.var("AOE Radius", [4.5; 5]),
            v.var("Slow Duration", [1.5; 5]),
        )
    };
    // Other modes retain the immediate ray and leap.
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
    for j in ctx.enemies_in_radius(ctx.caster_pos(), radius, false) {
        let m = if ctx.room.entities[j].kind == Kind::Hero {
            1.0
        } else {
            0.5
        };
        ctx.deal_damage(j, total * m, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, slow_duration);
    }
    prime_fortification(ctx, stacks);
    Ok(true)
}

pub(super) fn prime_fortification(ctx: &mut HeroKitContext<'_, '_>, stacks: u8) {
    if stacks > 0 && ctx.talent_special() == TalentSpecial::AlphaPrimeTimeFortified {
        let fort_pct = ctx.talent_mod("HEALTH_FORT_PER_STACK").unwrap_or(0.15);
        let fort_dur = ctx.talent_mod("FORTIFIED_HEALTH_DURATION").unwrap_or(3.0);
        let fort = ctx.room.entities.max_hp(ctx.caster) * fort_pct * f32::from(stacks);
        ctx.grant_fortified(ctx.caster, fort, fort_dur);
    }
}

fn alpha_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let CastTarget::Entity(target) = target else {
        return Err("missing Core Charge target");
    };
    super::alpha::core_charge(ctx, rank, target);
    Ok(true)
}

pub(crate) fn land_core_charge(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: u32) {
    // Two native camp captures independently show splash at a 2.389 m target distance.
    // The full radius is unknown; this bound covers that observed placement.
    const WITNESSED_SPLASH_RADIUS: f32 = 2.4;
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    if let Some(j) = ctx.resolve_target_idx(CastTarget::Entity(target))
        && ctx.room.entities.hp(j) > 0.
        && ctx.room.entities[j].team != ctx.caster_team()
        && !ctx.room.is_untargetable(j)
        && !ctx.room.entities.is_rebooting(ctx.caster)
        && !ctx.room.entities.status(ctx.caster).stun.active(ctx.tick)
    {
        let goal = ctx.room.entities.position(j);
        let base_dmg = ctx.dmg(
            "Ability__Alpha__B",
            rank,
            1,
            [20.0, 35.0, 50.0, 65.0, 80.0],
            (1.0, 0.0, 0.0),
        );
        let per_stack = ctx
            .vars("Ability__Alpha__B", rank)
            .var("Bonus Damage Per Stack", [0.11, 0.11, 0.11, 0.11, 0.15]);
        let stack_mult = 1.0 + f32::from(stacks) * per_stack;
        let crystal = base_dmg * stack_mult * ctx.talent_dmg_mult(AbilitySlot::B);
        // The primary strike uses the weapon coefficient from the first native
        // damage block. The second block supplies the independent crystal term.
        let weapon = 1.1 * ctx.eval_inputs().wp * stack_mult;
        ctx.committed_strike(j, crate::ImpactEffect::AlphaCoreBlast, |ctx| {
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
            if !ctx.room.is_aral_lane() {
                alpha_refresh_overload(ctx, j, rank, None);
            }
            ctx.deal_damage_with_effect(
                j,
                crystal,
                DamageSchool::Crystal,
                0.0,
                false,
                crate::ImpactEffect::AlphaCoreBlast,
            );
            alpha_overload_mark(ctx, marks::CORE_OVERLOAD, 1, rank);
            alpha_overload_mark(ctx, marks::CORE_OVERLOAD_COST, 1, rank);
            for nearby in ctx.enemies_in_radius(goal, WITNESSED_SPLASH_RADIUS, false) {
                if nearby != j {
                    // c65272bb 51.951 s: both adjacent lane units receive
                    // 12.2 while the primary lane unit takes the full 24.4.
                    let splash = if (ctx.room.is_5v5_enabled() || ctx.room.is_aral_lane())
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
        });
        // Every landed Core Charge in Solo c65272bb sets the shared
        // attack timer to 0.35 s, even when no dash was needed.
        if ctx.room.is_aral_lane() {
            super::alpha::charge_recovery(ctx, rank);
        } else if ctx.room.is_5v5_enabled() {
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
}

fn alpha_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let level = ctx.room.entities.level(ctx.caster).clamp(6, 12);
    let lvl = f32::from(level - 6) / 6.0;
    let (barrier, delay, radius, speed, midpoint, slow, startup) = {
        let vars = ctx.vars("Ability__Alpha__C", rank);
        let base = vars.var3("Barrier Amount Level06", [400.; 3]);
        let max = vars.var3("Barrier Amount Level12", [1000.; 3]);
        (
            (base + (max - base) * lvl) * ctx.talent_barrier_mult(AbilitySlot::C),
            vars.var3("Explosion Delay", [3.; 3]),
            vars.var3("Explosion Radius", [4.5; 3]),
            vars.var3("Self Speed Boost Amount", [2.; 3]),
            vars.var3("Speed/Slow Duration Middle Point", [0.5; 3]),
            vars.var3("Self Slow Amount", [0.5; 3]),
            vars.var3("Explosion Startup", [0.5; 3]),
        )
    };
    let spd = if ctx.talent_special() == TalentSpecial::AlphaAccelerationMoveSpeed {
        ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(speed)
    } else {
        speed
    };
    let boost = delay * midpoint;
    let aral = if ctx.room.is_aral_lane() {
        // 687 and 688 each last half the charge. The boost uses the
        // movement component and leaves flat speed equipment unchanged.
        let speed_mark = marks::ALPHA_TERMINATION_SPEED;
        ctx.add_mark(ctx.caster, speed_mark, 1, 1, boost);
        ctx.bind_mark_stats(speed_mark, &[(BuffStatKind::ActionSpeed, spd)]);
        Some(crate::heroes::native::reboot::Termination {
            midpoint: Some(ctx.tick + seconds_to_ticks(boost)),
            slow,
            startup: seconds_to_ticks(startup),
        })
    } else {
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, boost);
        None
    };
    let dmg = ctx.dmg3_cp("Ability__Alpha__C", rank, 0, [529.0, 933.0, 1337.0], 2.5)
        * ctx.talent_dmg_mult(AbilitySlot::C);
    let release_tick = ctx.tick + seconds_to_ticks(delay);
    ctx.room.entities.status_mut(ctx.caster).alpha_detonation =
        Some(crate::heroes::native::reboot::Detonation {
            release_tick,
            barrier,
            radius,
            damage: dmg,
            aral,
        });
    ctx.room.entities.sync_shield_state(ctx.caster, ctx.tick);
    // ARAL 00 #88295. The next two Core Charges spend zero and
    // 10% of (1 + 27.168827), independently confirming live HP.
    if aral.is_some() {
        let hp = 1.;
        ctx.room.entities.set_hp_accounted(
            ctx.caster,
            hp,
            crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
        );
        ctx.events.push(
            crate::HeroAbilityEvent::AlphaTerminationStarted {
                source: ctx.caster_id(),
                hp,
                amount: barrier,
                after: ctx.room.entities.shield_state(ctx.caster).barrier,
                release_tick,
            }
            .into(),
        );
    }
    Ok(true)
}

pub(super) static ALPHA: HeroKitSpec = HeroKitSpec::new(
    T::Alpha,
    HeroicPerkSpec::new("Infinite Reboot").on_attack(alpha_on_basic_attack),
    slot(T::Alpha, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_exec(alpha_a_cast),
    slot(T::Alpha, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(5.0))
        .with_start(alpha_start_core_charge)
        .with_exec(alpha_b_cast),
    slot(T::Alpha, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var3("Explosion Radius", [4.5; 3]))
        .with_gate(CastGate::RequiresRebootReady)
        .with_exec(alpha_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0);

// ============================================================================
// 5. Baptiste (tid=399)
// ============================================================================

fn bad_mojo(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    const ABILITY: &str = "Ability__Baptiste__A";
    let reduction = ctx.var(ABILITY, rank, "MINION_DAMAGE_REDUCTION", [0.5; 5]);
    let shot = PrimitiveEffect::skillshot(
        ValueSpec::var_scaled(
            "Damage",
            [80.0, 120.0, 160.0, 200.0, 280.0],
            1.2,
            0.0,
            0.0,
            0.0,
        ),
        DamageKind::Crystal,
        native_range(ABILITY),
        ValueSpec::var("PROJECTILE_SPEED", [17.0; 5]),
        // The 1.0 contact radius on a standard hero includes its 0.7 body.
        // At #17346 the bottle is still 2.19 units from the turret center.
        ValueSpec::constant(0.3),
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
    .with_minion_mult(1. - reduction);
    ctx.exec_primitives(ABILITY, slot, rank, target, &[shot]);
    Ok(true)
}

pub(super) static BAPTISTE: HeroKitSpec = HeroKitSpec::new(
    T::Baptiste,
    HeroicPerkSpec::new("Reap")
        .on_attack(super::baptiste::basic)
        .on_ability_dmg(super::baptiste::spell),
    slot(T::Baptiste, S::A, CastTargeting::Directional).with_exec(bad_mojo),
    slot(T::Baptiste, S::B, CastTargeting::TargetEnemy).with_exec(super::baptiste::ordained),
    slot(T::Baptiste, S::C, CastTargeting::Directional).with_exec(super::baptiste::shade),
);

// ============================================================================
// 7. Blackfeather (tid=280)
// ============================================================================

fn heartthrob_seconds(ctx: &HeroKitContext<'_, '_>) -> f32 {
    // ARAL 04 #7172 (Feint), #7309 (single stack), 08 #12458.
    let base = if ctx.room.is_aral_lane() { 7. } else { 4. };
    base + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.)
}

fn heartthrob_damage(ctx: &HeroKitContext<'_, '_>, stacks: u8) -> f32 {
    // 8454884c #8491, #16382, #17253. Interpolate the level 1..12
    // endpoints with one division. Rounding the increment before adding
    // five loses one ULP on both the level-six impact and its vamp.
    let level = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    let per_stack = (5. * 11. + 5. * level) / 11. + ctx.eval_inputs().cp * 0.18;
    f32::from(stacks) * per_stack
}

// A marked lane minion takes the existing stacks before either an ordinary
// weapon (#17253, #17724), Feint (#9147) or Rose Offensive (#17591).
pub(crate) fn open_heartthrob(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    weapon: crate::combat::shot::Weapon,
) -> bool {
    let stacks = ctx.mark_stacks(target, marks::HEARTTHROB).min(2);
    if stacks > 0 {
        let bonus = crate::combat::shot::Boost {
            scale: 1.,
            crystal: heartthrob_damage(ctx, stacks),
            effect: crate::ImpactEffect::Standard,
        };
        ctx.deal_attack_bonus(target, bonus, weapon);
    }
    stacks > 0
}

fn bf_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let dur = heartthrob_seconds(ctx);
    let kind = ctx.room.entities[target_idx].kind;
    let cap = if matches!(kind, Kind::Minion | Kind::Neutral) {
        2
    } else {
        5
    };
    // 8454884c, lead 5002: #17402 weapon only, #17591 one stack,
    // #17724 two. Minions pay for existing stacks even on a refresh.
    // The hero contact includes the newly applied stack (lethal_heartthrob).
    let prior = (kind == Kind::Minion).then(|| ctx.mark_stacks(target_idx, marks::HEARTTHROB));
    let applied = ctx.add_mark(target_idx, marks::HEARTTHROB, 1, cap, dur);
    let stacks = prior.unwrap_or(applied).min(cap);
    ctx.add_resource(10.0);
    let bonus = if kind == Kind::Minion && ctx.room.is_aral_lane() {
        // The opening component already paid. Only refresh the mark here.
        0.
    } else {
        heartthrob_damage(ctx, stacks)
    };
    (bonus, DamageSchool::Crystal)
}

fn bf_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let origin = ctx.caster_pos();
        let lunge_speed = ctx
            .vars("Ability__Blackfeather__A", rank)
            .var("LungeSpeed", [30.; 5]);
        if ctx.room.is_aral_lane() {
            super::TargetedStrike::FeintOfHeart {
                rank,
                target: ctx.room.entities[j].id,
                origin,
            }
            .lunge(ctx, lunge_speed);
        } else {
            let dest = ctx.room.entities.position(j);
            ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, lunge_speed, 0.0);
            land_feint(ctx, rank, j, origin);
        }
    }
    Ok(true)
}

pub(super) fn land_feint(ctx: &mut HeroKitContext<'_, '_>, rank: u8, j: usize, origin: Position) {
    let vars = ctx.vars("Ability__Blackfeather__A", rank);
    let speed = vars.var("MoveSpeed", [2.2; 5]);
    let duration = vars.var("SpeedDuration", [3.0; 5]);
    let aral = ctx.room.is_aral_lane();
    let apply = vars
        .var("NumHeartThrobStacksApplied", [1., 2., 3., 4., 5.])
        .round()
        .clamp(1., 5.) as u8;
    let dur = heartthrob_seconds(ctx);
    let stacks = if aral {
        ctx.mark_stacks(j, marks::HEARTTHROB)
    } else {
        ctx.add_mark(j, marks::HEARTTHROB, apply, 5, dur)
    };
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    let dmg = ctx.dmg(
        "Ability__Blackfeather__A",
        rank,
        0,
        [60.0, 105.0, 150.0, 195.0, 240.0],
        (0.5, 1.0, 0.0),
    ) * d_mult;
    if aral {
        ctx.feint_strike(j, dmg);
    } else {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
    }
    if stacks >= 5 {
        let pct = if rank >= 5 { 0.25 } else { 0.15 };
        let tv = ctx.room.entities.vitals(j);
        let exec = (tv.max_hp - tv.hp).max(0.0) * pct * d_mult;
        ctx.deal_damage(j, exec, DamageSchool::Weapon, 0.0, false);
    }
    if aral {
        ctx.add_mark(j, marks::HEARTTHROB, apply, 5, dur);
        ctx.strike_recovery_on_grant(0.7, crate::SimBuffKind::MoveSpeedBoost);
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

fn bf_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    // 2f7085e8 #9218..21 and #39298..39301. On Point exposes its
    // caster even on a miss. Damage shares this tick's sight grant.
    if ctx.room.is_aral_lane() {
        let opponent = ctx.caster_team() ^ 1;
        ctx.room.reveal_attacker_to_team(ctx.caster, opponent);
    }
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    let b_mult = ctx.talent_barrier_mult(AbilitySlot::B);
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
    let (range, dmg, bar, focus, duration) = {
        let v = ctx.vars("Ability__Blackfeather__B", rank);
        (
            v.var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]),
            v.dmg(0, [80.0, 120.0, 160.0, 200.0, 240.0], 1.8, 0.0, 1.2) * d_mult,
            (v.var("BarrierGainOnHitHero", [125.0, 200.0, 275.0, 350.0, 425.0])
                + bonus_hp * v.var("BarrierHealthRatio", [0.05; 5]))
                * b_mult,
            v.var("FocusGainOnHitHero", [40.; 5]),
            v.var("BARRIER_DURATION", [2.; 5]),
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    let dur = heartthrob_seconds(ctx);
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
        ctx.add_resource(focus);
        ctx.grant_barrier(ctx.caster, bar, duration, None);
        if ctx.talent_special() == TalentSpecial::BlackfeatherPointGuardAllies {
            let rad = ctx.talent_mod("RADIUS").unwrap_or(9.0);
            for aj in ctx.allies_in_radius(ctx.caster_pos(), rad, false, true) {
                ctx.grant_barrier(aj, bar, duration, None);
            }
        }
    }
    Ok(true)
}

// 8454884c #17591..99 (marked) and #17620..26 (unmarked). The
// weapon carries the full-WP term, the crystal the rank and CP terms.
// Both are halved against minions. Only the weapon grants Focus.
pub(crate) fn rose_minion_contact(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    weapon: f32,
    crystal: f32,
    mult: f32,
) {
    let scale = mult * 0.5;
    ctx.committed_strike(target, crate::ImpactEffect::Standard, |ctx| {
        ctx.rose_strike(target, weapon * scale);
        ctx.deal_damage(target, crystal * scale, DamageSchool::Crystal, 0., false);
        ctx.add_mark(target, marks::HEARTTHROB, 1, 2, heartthrob_seconds(ctx));
    });
}

static BF_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::dash(
    ValueSpec::constant(6.),
    ValueSpec::var3("DashDuration", [0.7; 3]),
    false,
)
.with_unstoppable()
.with_path(
    1.8,
    ValueSpec::dmg3(0, [120.0, 170.0, 220.0], 0.6, 1.25, 0.0),
)
.with_arrival(2.0, ValueSpec::zero())];

pub(super) static BLACKFEATHER: HeroKitSpec = HeroKitSpec::new(
    T::Blackfeather,
    HeroicPerkSpec::new("Heartthrob").on_attack(bf_on_basic_attack),
    slot(T::Blackfeather, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::var("PreparationDuration", [0.2; 5]))
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var("ALT_ENERGY_COST", [60.0; 5]))
        .with_exec(bf_a_cast),
    slot(T::Blackfeather, S::B, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Blackfeather__B"))
        .with_cost(ValueSpec::var(
            "Alt Energy Cost",
            [60.0, 60.0, 60.0, 60.0, 40.0],
        ))
        .with_exec(bf_b_cast),
    slot(T::Blackfeather, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(6.))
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

static GLAIVE_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::dash(
    native_range("Ability__Glaive__A"),
    ValueSpec::zero(), // Duration follows the ranked DashSpeed and range.
    false,
)
.with_school(DamageKind::Crystal)
.with_path(
    1.8,
    ValueSpec::dmg(0, [100.0, 150.0, 200.0, 250.0, 300.0], 1.3, 0.0, 0.0),
)
.with_arrival(2.0, ValueSpec::zero())];

fn glaive_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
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
    if let Some(victim) = ctx.resolve_target_idx(target) {
        super::glaive::wind_up(ctx, rank, victim);
    }
    Ok(true)
}

fn glaive_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    super::glaive::cast(ctx, rank);
    Ok(true)
}

pub(super) static GLAIVE: HeroKitSpec = HeroKitSpec::new(
    T::Glaive,
    HeroicPerkSpec::new("Hunt The Weak"),
    slot(T::Glaive, S::A, CastTargeting::Directional).with_effects(GLAIVE_A_EFFS),
    slot(T::Glaive, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_passive(
            BuffStatKind::CritChance,
            ValueSpec::var("BonusCritRate", [0.1, 0.15, 0.2, 0.25, 0.3]),
        )
        .with_exec(glaive_b_cast),
    slot(T::Glaive, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var3("FirstSwingDelay", [0.2; 3]))
        .with_range(ValueSpec::var3("Damage_Radius", [5.4; 3]))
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
    let reach = ctx.var("Ability__Grumpjaw__A", rank, "Range", [8.; 5]);
    let goal = ctx.resolve_target_pos(target, reach);
    let speed = ctx.var("Ability__Grumpjaw__A", rank, "Dash Speed", [14.; 5]);
    super::dash_at_speed(ctx, goal, speed);
    let end = ctx.caster_pos();
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, slow_dur, slow, radius, minion_mult) = {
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
            v.var("Victim Slow Amount", [0.65; 5]),
            v.var("Damage Radius", [3.5; 5]),
            v.var("Minion Damage Multiplier", [0.5; 5]),
        )
    };
    let damage_for = |kind| {
        if kind == Kind::Minion {
            dmg * minion_mult
        } else {
            dmg
        }
    };
    let hits = ctx.enemies_in_radius(end, radius, false);
    for &j in &hits {
        let amount = damage_for(ctx.room.entities[j].kind);
        ctx.deal_damage(j, amount, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, slow_dur);
    }
    if ctx.talent_special() == TalentSpecial::GrumpjawGrumpyPathDamage {
        let ratio = ctx.talent_mod("SWIPE_TO_CHARGE_DAMAGE").unwrap_or(0.9);
        let rad = ctx.talent_mod("RADIUS").unwrap_or(1.2) + 1.0;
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
            let path_dmg = damage_for(ctx.room.entities[pj].kind) * ratio;
            ctx.deal_damage(pj, path_dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(pj, slow, slow_dur);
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
        let speed = ctx.var("Ability__Grumpjaw__B", rank, "Dash Speed", [16.; 5]);
        super::dash_at_speed(ctx, dest, speed);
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
    let dur = ctx.var3("Ability__Grumpjaw__C", rank, "Eating Duration", [3.; 3])
        + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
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
        let range = ctx.var3("Ability__Grumpjaw__C", rank, "Range", [4.; 3]);
        ctx.enemies_in_radius(ctx.resolve_target_pos(target, range), 2.5, true)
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
        .with_startup(native_startup("Ability__Grumpjaw__A"))
        .with_exec(grumpjaw_a_cast),
    slot(T::Grumpjaw, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(5.0))
        .with_exec(grumpjaw_b_cast),
    slot(T::Grumpjaw, S::C, CastTargeting::TargetEnemy)
        .with_startup(native_startup("Ability__Grumpjaw__C"))
        .with_exec(grumpjaw_c_cast),
)
.with_variants(&[variant(
    HeroSlot::C2,
    sub("Ability__Grumpjaw__C_SpitOut", CastTargeting::Directional)
        .with_max_rank(3)
        .with_range(ValueSpec::constant(5.0))
        .with_cd(native_cd("Ability__Grumpjaw__C"))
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
    let (dmg, stun, slow, outer, inner, knock_damage, knock_speed) = {
        let v = ctx.vars("Ability__Joule__A", rank);
        (
            v.dmg_cp(0, [150.0, 200.0, 250.0, 300.0, 350.0], 1.0) * d_mult,
            v.var("Stun Duration", [0.7, 0.8, 0.9, 1.0, 1.5]),
            v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.6]),
            v.var("KNOCK_AWAY_RANGE", [3.9; 5]),
            v.var("Pop Up Range", [2.3; 5]),
            v.var("KNOCK_AWAY_DAMAGE", [0.5; 5]),
            v.var("Knockaway Speed", [8.; 5]),
        )
    };
    let no_stun = ctx.talent_special() == TalentSpecial::JouleLeapResetNoStun;
    let mut hit_hero = false;
    for j in ctx.enemies_in_radius(goal, outer, false) {
        let d = ctx.room.entities.position(j).dist(goal);
        if ctx.room.entities[j].kind == Kind::Hero {
            hit_hero = true;
        }
        if d <= inner {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            if !no_stun {
                ctx.apply_stun(j, stun);
            }
        } else {
            ctx.deal_damage(j, dmg * knock_damage, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(j, slow, 1.5);
            ctx.knockback_with_speed(j, goal, 3.0, 0.0, Some(knock_speed));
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
    native_range("Ability__Joule__B"),
    ValueSpec::constant(35.0),
    ValueSpec::constant(1.2),
)
.with_piercing()
.with_minion_mult(0.6)];

static JOULE_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::channel_beam(
    ValueSpec::var3("CHANNEL_TIME", [1.5; 3]),
    ValueSpec::var3("TICKS_PER_SECOND", [6.; 3]),
    ValueSpec::constant(14.0),
    1.8,
    ValueSpec::var3_scaled("DAMAGE_PER_SEC", [600.0, 900.0, 1200.0], 2.2),
    DamageKind::Crystal,
)
.with_beam_opts(
    true,
    false,
    false,
    ValueSpec::zero(),
    crate::heroes::engine::BeamStructureDamage::Reduction(ValueSpec::var3(
        "STRUCTURE_DAMAGE_REDUCTION",
        [0.5; 3],
    )),
)];

pub(super) static JOULE: HeroKitSpec = HeroKitSpec::new(
    T::Joule,
    HeroicPerkSpec::new("Heavy Plating").on_damaged(joule_on_take_damage),
    slot(T::Joule, S::A, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(10.0))
        .with_exec(joule_a_cast),
    slot(T::Joule, S::B, CastTargeting::Directional).with_effects(JOULE_B_EFFS),
    slot(T::Joule, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::constant(14.0))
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
    let v = ctx.vars("Ability__Kensei__A", rank);
    let range = if kensho {
        v.var("EMPOWERED_DASH_RANGE", [5.5; 5])
    } else {
        v.var("RANGE", [3.1; 5])
    };
    let slow_duration = v.var("SLOW_DURATION", [1.2; 5]);
    let timeout = v.var("ABILITY_TIMEOUT", [7.5; 5]);
    let delay = v.var("COOLDOWN_OVERRIDE", [0.1; 5]);
    let goal = ctx.resolve_target_pos(target, range);
    let travel = if kensho {
        v.var("EMPOWERED_DASH_DURATION", [0.1; 5])
    } else {
        v.var("DASH_DURATION", [0.1; 5])
    };
    super::dash_over_time(ctx, goal, travel);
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
            ctx.apply_slow(j, slow, slow_duration);
        }
    }
    let stage = ctx.kit().map_or(0, |k| k.step_stage[0]);
    if stage < 2 {
        ctx.open_recast_with_delay(
            AbilitySlot::A,
            stage + 1,
            0,
            timeout,
            seconds_to_ticks(delay),
        );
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
    let v = ctx.vars("Ability__Kensei__B", rank);
    let duration = v.var("FORT_HEALTH_GEN_DURATION", [4.; 5]);
    let empower = v.var("ABIL_EMP_DURATION", [2.5; 5]);
    let aim = ctx.resolve_target_pos(target, v.var("RANGE", [3.5; 5]));
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, fort, decay_spd, decay_dur) = {
        (
            v.dmg_wp(0, [20.0, 35.0, 50.0, 65.0, 110.0], 1.0) * d_mult,
            v.var_wp(
                "FORT_HEALTH_PER_SECOND",
                [30.0, 50.0, 70.0, 90.0, 110.0],
                0.5,
            ) * duration,
            v.var("DECAYING_SPEED_AFTER_CAST", [1.0; 5]),
            v.var("DECAYING_SPEED_DURATION", [2.5; 5]),
        )
    };
    for j in ctx.enemies_in_radius(aim, 2.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
    }
    ctx.grant_fortified(ctx.caster, fort, duration);
    ctx.add_decaying_buff(
        ctx.caster,
        BuffStatKind::MoveSpeedFlat,
        decay_spd,
        decay_dur,
    );
    ctx.add_mark(ctx.caster, marks::KENSHO_STANCE, 1, 1, empower);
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
    let range = super::eval_native_range(ctx, "Ability__Kensei__C", rank);
    let goal = ctx.resolve_target_pos(target, range);
    let travel = ctx.var3("Ability__Kensei__C", rank, "DASH_DURATION", [0.2; 3]);
    super::dash_over_time(ctx, goal, travel);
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

const KENSEI_A: AbilityKitSpec =
    slot(T::Kensei, S::A, CastTargeting::Directional).with_exec(kensei_a_cast);

static KENSEI_VARIANTS: &[AbilityVariantSpec] = &[variant(HeroSlot::A2, KENSEI_A)];

pub(super) static KENSEI: HeroKitSpec = HeroKitSpec::new(
    T::Kensei,
    HeroicPerkSpec::new("Immovable Mind").on_attack(kensei_on_basic_attack),
    KENSEI_A,
    slot(T::Kensei, S::B, CastTargeting::Directional).with_exec(kensei_b_cast),
    slot(T::Kensei, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("DELAY_PREDASH", [0.7; 3]))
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

// Basic hits, Dead Man's Rush and Hellrazor all apply Spectral Smite's mark.
pub(crate) fn apply_weakness(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    count: u8,
) -> (u8, f32) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::B.idx()].max(1);
    let vars = ctx.vars("Ability__Krul__B", rank);
    let cap = vars
        .var("MAX_STACKS", [8.; 5])
        .round()
        .clamp(1., u8::MAX as f32) as u8;
    let duration = vars.var_cp("DURATION", [4.; 5], 0.005);
    (
        ctx.add_mark(target, marks::WEAKNESS, count, cap, duration),
        duration,
    )
}

fn krul_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let (stacks, duration) = apply_weakness(ctx, target_idx, 1);
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::B.idx()].max(1);
    let vars = ctx.vars("Ability__Krul__B", rank);
    let ls_per = vars.var("LIFESTEAL_PER_STACK", [0.05, 0.05, 0.05, 0.05, 0.075]);
    ctx.add_represented_buff(
        ctx.caster,
        BuffStatKind::Lifesteal,
        ls_per * f32::from(stacks),
        duration,
        crate::SimBuffKind::KrulSpectralSmiteDebuff,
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
        let speed = ctx.var("Ability__Krul__A", rank, "Travel Speed", [8.; 5]);
        super::dash_at_speed(ctx, dest, speed);
        let dmg = ctx.dmg("Ability__Krul__A", rank, 0, [0.0; 5], (0.7, 1.4, 0.0))
            * ctx.talent_dmg_mult(slot);
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        apply_weakness(ctx, j, 1);
    }
    let bar = ctx.var_cp(
        "Ability__Krul__A",
        rank,
        "Barrier",
        [80.0, 200.0, 320.0, 440.0, 560.0],
        1.25,
    ) * ctx.talent_barrier_mult(slot);
    let duration = ctx.var("Ability__Krul__A", rank, "BARRIER_TIME", [2.; 5]);
    ctx.grant_barrier(ctx.caster, bar, duration, None);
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
        ctx.vars("Ability__Krul__C", rank)
            .var3("Stacks Applied", [2., 3., 4.])
            .round() as u8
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
            slow_magnitude: ctx.var3("Ability__Krul__C", rank, "Slow Magnitude", [0.45; 3]),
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
        .with_exec(krul_a_cast),
    slot(T::Hero009, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(3.2))
        .with_exec(krul_b_cast),
    slot(T::Hero009, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(12.0))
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

// Both empowered attacks use Lion's Might's rank, not the follow-up's.
fn leo_consume_empowered(ctx: &mut HeroKitContext<'_, '_>) -> Option<(f32, f32)> {
    let empowered = if ctx.talent_special() == TalentSpecial::LeoUltEmpowersBoth {
        ctx.mark_stacks(ctx.caster, marks::LEO_EMPOWERED) > 0
    } else {
        ctx.consume_mark(ctx.caster, marks::LEO_EMPOWERED) > 0
    };
    empowered.then(|| {
        let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::C.idx()].max(1);
        let v = ctx.vars("Ability__Leo__C", rank);
        (
            1. + v.var3("EMPOWERED_BOOST", [0.1, 0.15, 0.2]),
            v.var3("A_BLEED_DURATION", [3.; 3]),
        )
    })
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
        * emp.map_or(1., |(scale, _)| scale);
    let aim = ctx.resolve_target_pos(target, 3.8);
    for j in ctx.enemies_in_radius(aim, 2.8, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if let Some((_, bleed)) = emp {
            Repeating::damage(
                slot,
                dmg * 0.15,
                Damage::new(DamageSchool::Weapon).non_hero(0.7),
                Tail::BeforeExpiry,
            )
            .attach(ctx, j, bleed);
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
    let range = ctx.var("Ability__Leo__B", rank, "RANGE", [8.; 5]);
    let goal = ctx.resolve_target_pos(target, range);
    let speed = ctx.var("Ability__Leo__B", rank, "DASH_SPEED", [25.; 5]);
    super::dash_at_speed(ctx, goal, speed);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, slow, slow_dur) = {
        let v = ctx.vars("Ability__Leo__B", rank);
        (
            v.dmg_wp(0, [60.0, 100.0, 140.0, 180.0, 220.0], 2.0)
                * d_mult
                * emp.map_or(1., |(scale, _)| scale),
            v.var_scaled("SLOW_STRENGTH", [0.1; 5], 0.0, 0.003, 0.0, 0.0)
                .min(0.75),
            v.var("SLOW_DURATION", [1.5, 1.5, 1.5, 1.5, 2.0]),
        )
    };
    let taunt = ctx.talent_special() == TalentSpecial::LeoCycloneTaunt;
    for j in ctx.enemies_in_radius(goal, 3.2, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        if emp.is_some() {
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
        let range = super::eval_native_range(ctx, "Ability__Leo__C", rank);
        let goal = ctx.resolve_target_pos(target, range);
        let speed = ctx.var3("Ability__Leo__C", rank, "DASH_SPEED", [30.; 3]);
        super::dash_at_speed(ctx, goal, speed);
        let dmg = ctx.dmg3_wp("Ability__Leo__C", rank, 0, [150.0, 225.0, 300.0], 1.5) * d_mult;
        for j in ctx.enemies_in_radius(goal, 3.2, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        }
    }
    let dur = ctx
        .talent_mod("BUFF_DURATION")
        .unwrap_or_else(|| ctx.var3("Ability__Leo__C", rank, "EMPOWER_DURATION", [6.; 3]));
    ctx.add_mark(ctx.caster, marks::LEO_EMPOWERED, 1, 1, dur);
    Ok(true)
}

pub(super) static LEO: HeroKitSpec = HeroKitSpec::new(
    T::Leo,
    HeroicPerkSpec::new("Turbo Blade")
        .with_cleave(2.2, 0.75)
        .on_cast(leo_on_ability_cast),
    slot(T::Leo, S::A, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Leo__A"))
        .with_range(ValueSpec::constant(3.8))
        .with_exec(leo_a_cast),
    slot(T::Leo, S::B, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Leo__B"))
        .with_exec(leo_b_cast),
    slot(T::Leo, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("JUMP_DELAY", [0.4; 3]))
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
    let (win, dmg, heal_per_hit, nonhero_ratio) = {
        let v = ctx.vars("Ability__Ozo__A1", rank);
        (
            v.var("ComboWindowDuration", [5.0; 5]),
            v.dmg(0, [25.0, 35.0, 45.0, 55.0, 65.0], 0.75, 0.2, 1.0) * d_mult,
            v.var_cp("HealPerHeroHit", [20.0, 40.0, 60.0, 80.0, 100.0], 0.15) * h_mult,
            v.var("HERO_VS_NON_HEROES", [0.3; 5]),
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
            heal_per_hit * nonhero_ratio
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
    let (fort, fort_dur, dmg, rad, slow, slow_dur, fdmg, frad, spd, sdur) = {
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
            v.var("SlowDuration", [1.; 5]),
            v.var_cp("FinalDamage", [80.0, 160.0, 240.0, 320.0, 400.0], 0.7) * mult,
            v.var("FinalRadius", [3.9; 5]),
            v.var("FinalBounceSpeedBoost", [3.0; 5])
                .min(v.var("Speed_Boost_Cap", [4.5; 5])),
            v.var("SpeedBoostDuration", [2.0; 5])
                .min(v.var("SpeedBoostDurationCap", [2.5; 5])),
        )
    };
    let fort_mult = ctx.talent_mod("FORTIFIED_HEALTH_MODIFIER").unwrap_or(1.0);
    ctx.grant_fortified(ctx.caster, fort * fort_mult, fort_dur);

    if stage < 2 {
        for j in ctx.enemies_in_radius(dest, rad.max(0.), false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_slow(j, slow, slow_dur);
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
        .with_exec(ozo_a_step),
    slot(T::Ozo, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(7.0))
        .with_exec(ozo_b_bounce_hop),
    slot(T::Ozo, S::C, CastTargeting::TargetEnemyHero)
        .with_startup(ValueSpec::var3("ChargeDuration", [0.8; 3]))
        .with_range(ValueSpec::constant(OZO_BANGARANG_RANGE))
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
    if ctx.room.is_aral_lane() {
        crate::heroes::native::reim::frost(ctx, target_idx);
        return (0., DamageSchool::Crystal);
    }
    let cp = ctx.eval_inputs().cp;
    let lvl = f32::from(ctx.room.entities.level(ctx.caster));
    ctx.apply_slow(target_idx, 0.35, 2.0);
    let tick_dmg = 12.0 + lvl * 3.0 + cp * 0.3;
    Repeating::damage(
        AbilitySlot::A,
        tick_dmg,
        Damage::new(DamageSchool::Crystal),
        Tail::BeforeExpiry,
    )
    .attach(ctx, target_idx, 2.);
    reim_grant_chill_fortified(ctx, tick_dmg);
    (12.0 + lvl * 2.0 + cp * 0.25, DamageSchool::Crystal)
}

fn reim_perk_ability_hit(ctx: &mut HeroKitContext<'_, '_>, _target_idx: usize, dealt: f32) {
    if !ctx.room.is_aral_lane() {
        reim_grant_chill_fortified(ctx, dealt);
    }
}

// ARAL 01 #33379..33530. The 0416 is emitted on release, 400 ms
// before the warning spawns. Its eighth 100 ms frame is the impact.
const VALKYRIE_STARTUP: f32 = 0.2;

fn reim_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 14.);
    let v = ctx.vars("Ability__Reim__C", rank);
    let spawn =
        ctx.tick + seconds_to_ticks(v.var3("Delay Before Spawn", [0.6; 3]) - VALKYRIE_STARTUP);
    let impact_tick = spawn + seconds_to_ticks(v.var3("Spawn Warning Delay", [0.8; 3]) - 0.1);
    ctx.spawn_child_effect(
        KitEffectKind::Valkyrie { rank, impact_tick },
        center,
        center,
        halcyon_data::CombatChildTemplate::ReimC,
        spawn,
        impact_tick,
    );
    if ctx.talent_special() == TalentSpecial::None
        && let Some(pct) = ctx.talent_mod("MAX_HEALTH_TO_BARRIER")
    {
        let bar = ctx.room.entities.max_hp(ctx.caster) * pct * ctx.talent_barrier_mult(slot);
        let bdur = ctx.talent_mod("BARRIER_DURATION").unwrap_or(2.0);
        ctx.grant_barrier(ctx.caster, bar, bdur, None);
    }
    Ok(true)
}

pub(crate) fn valkyrie_impact(ctx: &mut HeroKitContext<'_, '_>, center: Position, rank: u8) {
    let v = ctx.vars("Ability__Reim__C", rank);
    let damage = v.dmg3_cp(0, [300., 450., 600.], 1.8) * ctx.talent_dmg_mult(AbilitySlot::C);
    let edge = v.var3("Damage at Edge", [0.5; 3]);
    let inner = v.var3("Stun Radius", [2.; 3]);
    let outer = v.var3("AOE Radius", [3.5; 3]);
    let stun = v.var3("Stun Duration", [0.9, 1.2, 1.5]);
    let slow = v.var3("Slow Magnitude", [0.8; 3]);
    let max_duration = v.var3("Max Slow Duration", [4., 5., 6.]);
    let min_duration = v.var3("Min Slow Duration", [2., 3., 4.]);
    for j in ctx.enemies_in_radius(center, outer, false) {
        let dist = ctx.room.entities.position(j).dist(center);
        let fraction = (dist / outer).clamp(0., 1.);
        let amount = damage * (1. - fraction * (1. - edge));
        let duration = max_duration - (max_duration - min_duration) * fraction;
        let effect = if ctx.room.is_aral_lane() {
            // 01 #33524 gives 56.1375 for a rank-one cast with 41.25 CP,
            // even though the victim is off-center (2.963 s slow).
            ctx.room
                .reim_spell(ctx.caster_id(), j, damage, AbilitySlot::C, ctx.events)
        } else {
            crate::ImpactEffect::Standard
        };
        ctx.deal_damage_with_effect(j, amount, DamageSchool::Crystal, 0., false, effect);
        if ctx.room.entities.hp(j) <= 0. {
            continue;
        }
        if ctx.try_slow_ticks(j, slow, seconds_to_ticks(duration)) {
            let target = ctx.room.entities[j].id;
            ctx.events.push(
                crate::HeroAbilityEvent::ReimValkyrieSlow {
                    source: ctx.caster_id(),
                    target,
                    duration,
                    movement_instance: crate::ecs::world::sim_buff_instance(
                        target,
                        crate::SimBuffKind::Slow,
                    ),
                }
                .into(),
            );
        }
        if dist <= inner {
            ctx.apply_stun(j, stun);
        }
    }
}

const REIM_B_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::zero(),
    native_range("Ability__Reim__B"),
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
    use halcyon_data::ability_profiles::WINTER_SPIRE_STARTUP;
    let v = ctx.vars("Ability__Reim__A", rank);
    let radius = v.var("Radius", [2.; 5]);
    let impact =
        ctx.tick + seconds_to_ticks(v.var("First Hit Delay", [0.5; 5]) - WINTER_SPIRE_STARTUP);
    let shatter = impact + seconds_to_ticks(v.var("Second Hit Delay", [1.; 5]));
    let initial = v.dmg_cp(0, [60., 100., 140., 180., 220.], 0.8);
    let final_hit = v.dmg_cp(1, [80., 140., 200., 260., 320.], 1.6);
    let point = ctx.resolve_target_pos(
        target,
        v.var("Range", [6., 6., 6., 6., 8.]) + halcyon_data::ability_profiles::POINT_AIM_TOLERANCE,
    );
    let blast = |at, dmg, slow, duration| {
        KitEffectKind::delayed_blast(slot.idx() as u8, at, radius, dmg, DamageSchool::Crystal)
            .with_slow(slow, seconds_to_ticks(duration))
            .with_minion_mult(0.75)
    };
    ctx.spawn_effect(blast(impact, initial, 0.35, 1.5), point, point);
    ctx.spawn_child_effect(
        blast(shatter, final_hit, 0.45, 2.),
        point,
        point,
        halcyon_data::CombatChildTemplate::ReimA,
        impact,
        shatter,
    );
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
        .with_startup(ValueSpec::constant(
            halcyon_data::ability_profiles::WINTER_SPIRE_STARTUP,
        ))
        .with_exec(reim_a_cast),
    slot(T::Reim, S::B, CastTargeting::InstantSelf).with_effects(REIM_B_EFFECTS),
    slot(T::Reim, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(VALKYRIE_STARTUP))
        .with_range(ValueSpec::constant(14.0))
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
    if ctx.room.is_aral_lane() && amount > 0. {
        ctx.add_rona_bloodrage(amount * mult);
    } else {
        ctx.add_resource(amount * mult);
    }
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
    target_idx: usize,
    _base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    rona_attack_reward(ctx, target_idx);
    (0.0, DamageSchool::Weapon)
}

fn rona_attack_reward(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    // ARAL 04 #14319..14430 and #97603..97634: a wound from Rona
    // or an ally doubles the gain. A tower with the same visual does
    // not have the recovery penalty (#78453..78510).
    let wounded = ctx.room.is_aral_lane()
        && ctx.room.entities[victim].kind == Kind::Hero
        && ctx
            .room
            .entities
            .item_runtime(victim)
            .is_some_and(|rt| ctx.tick < rt.mortal_wounds_until);
    let basic_rage = if wounded {
        16.
    } else if ctx.talent_special() == TalentSpecial::RonaMaxBloodrage {
        10.0
    } else {
        8.0
    };
    ctx.add_rona_bloodrage(basic_rage);
    rona_refresh_bloodrage_decay(ctx);
    if ctx.talent_special() == TalentSpecial::RonaAttacksReduceA {
        ctx.reduce_slot_cd(AbilitySlot::A, 1.0);
    }
    // The 62 replacement attacks (0415/3) grant rage but never reduce
    // B. The actual second hit consumes the window before this reward.
    if ctx.room.is_aral_lane()
        && ctx
            .room
            .actor_ability_recast_stage(ctx.caster_id(), AbilitySlot::B)
            .is_some()
    {
        return;
    }
    // ARAL 04: 267 adjustments immediately follow the attack gain,
    // including #3350..51 before the first B and all 16 follow-ups.
    let slot = AbilitySlot::B;
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[slot.idx()];
    let seconds = ctx.var(FOESPLITTER, rank.max(1), "Cooldown_Drop_Per_Basic", [1.; 5]);
    if ctx.room.is_aral_lane() && rank > 0 {
        ctx.reduce_slot_cd_for_event(slot, seconds);
        ctx.after_impact(crate::HeroAbilityEvent::AbilityCooldownReduction {
            source: ctx.caster_id(),
            slot,
            seconds,
        });
    } else {
        ctx.reduce_slot_cd(slot, seconds);
    }
}

fn rona_perk_damaged(
    ctx: &mut HeroKitContext<'_, '_>,
    _source: Option<usize>,
    _amount: f32,
    _school: DamageSchool,
) -> f32 {
    if !ctx.room.is_aral_lane() {
        rona_gain_bloodrage(ctx, 5.0);
    }
    1.0
}

/// ARAL 04 #1976 adds 150 HP. At level four #3530 and #3532 grant
/// 35 * (116.5, 180) / 1414.84, before Knockout Punch's +10% or
/// Rona's defenses. The resource is granted after the corresponding hit.
pub(crate) fn aral_rona_damaged(ctx: &mut HeroKitContext<'_, '_>, nominal: f32) {
    const BLOODRAGE_PER_HEALTH_BAR: f32 = 35.;
    let max_hp = ctx.room.entities.max_hp(ctx.caster);
    if max_hp > 0. && nominal > 0. {
        rona_gain_bloodrage(ctx, BLOODRAGE_PER_HEALTH_BAR * nominal / max_hp);
    }
}

fn rona_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.end_rona_whirlwind();
    let v = ctx.vars("Ability__Rona__A", rank);
    let aim = ctx.resolve_target_pos(
        target,
        v.var("Range", [8.; 5]) + halcyon_data::ability_profiles::POINT_AIM_TOLERANCE,
    );
    let travel = v.var("DashDuration", [0.5; 5]);
    // 29/29 ARAL 04 0403 speeds use the actual planar distance
    // divided by one half second. A short leap stays short.
    super::fixed_dash(
        ctx,
        target,
        ctx.caster_pos().dist(aim),
        travel,
        super::FixedDashKind::IntoTheFray { rank },
    );
    Ok(true)
}

pub(crate) fn land_into_the_fray(ctx: &mut HeroKitContext<'_, '_>, origin: Position, rank: u8) {
    let center = ctx.caster_pos();
    let v = ctx.vars("Ability__Rona__A", rank);
    let radius = v.var("FirstImpactRadius", [1.9; 5]);
    let raw = v.dmg_cp(0, [60., 85., 110., 135., 185.], 1.) * ctx.talent_dmg_mult(AbilitySlot::A);
    let rage = v.var("RagePerHeroHit", [25., 25., 25., 25., 35.]);
    let rupture = ctx.tick + seconds_to_ticks(v.var("RupturedGroundDelay", [0.8; 5]));
    let end_tick = rupture + seconds_to_ticks(v.var("Ground_Rupture_Duration", [3.; 5]));
    let aral = ctx.room.is_aral_lane();
    let effect = crate::ImpactEffect::RonaIntoTheFray;
    for j in fray_targets(ctx, center, radius, effect) {
        let hero = ctx.room.entities[j].kind == Kind::Hero;
        if hero && !aral {
            rona_gain_bloodrage(ctx, rage);
        }
        fray_hit(ctx, j, raw, effect);
        // #3240..41, #6348..50 and #93434..37. A hero grants rage
        // after its own hit and Gift, even under a spell shield.
        if hero && aral {
            rona_gain_bloodrage(ctx, rage);
        }
    }
    ctx.spawn_child_effect(
        KitEffectKind::RupturedGround {
            rank,
            rupture,
            end_tick,
        },
        center,
        origin,
        halcyon_data::CombatChildTemplate::RonaRupturedGround,
        ctx.tick,
        end_tick,
    );
}

fn fray_targets(
    ctx: &HeroKitContext<'_, '_>,
    center: Position,
    radius: f32,
    effect: crate::ImpactEffect,
) -> Vec<usize> {
    let mut targets = ctx.enemies_in_radius(center, radius, false);
    if !ctx.room.is_aral_lane() {
        return targets;
    }
    // #6344..50 and #61524..31 resolve lane units before heroes.
    targets.sort_by_key(|&i| ctx.room.entities[i].kind == Kind::Hero);
    // #50666/50862 hit at 2.84, #61353/61524 only on landing at 3.21.
    // Neither hit reaches 4.19 (#57299/57458). The second limit is
    // inferred from tower centers, independently of the field's slow.
    const RUPTURE_TOWER_REACH: f32 = 3.;
    for (i, tower) in ctx.room.entities.iter().enumerate() {
        if tower.kind != Kind::Tower
            || tower.team == ctx.caster_team()
            || ctx.room.entities.hp(i) <= 0.
            || ctx.room.structure_protected(tower)
        {
            continue;
        }
        let reach = if effect == crate::ImpactEffect::RonaRupturedGround {
            RUPTURE_TOWER_REACH
        } else {
            radius + crate::ecs::world::basic_attack_collision_radius(tower)
        };
        if ctx.room.entities.position(i).dist(center) <= reach {
            targets.push(i);
        }
    }
    targets
}

fn fray_hit(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    damage: f32,
    effect: crate::ImpactEffect,
) {
    // #6344 and #6458 halve the minion hits. #50666/50862 apply
    // both full rank-three values against the tower's 45 shield.
    let damage = if matches!(ctx.room.entities[victim].kind, Kind::Minion | Kind::Neutral) {
        damage * 0.5
    } else {
        damage
    };
    ctx.deal_damage_with_effect(victim, damage, DamageSchool::Crystal, 0., false, effect);
}

pub(crate) fn rupture_ground(
    ctx: &mut HeroKitContext<'_, '_>,
    center: Position,
    rank: u8,
    initial: bool,
) {
    let v = ctx.vars("Ability__Rona__A", rank);
    let damage =
        v.dmg_cp(1, [100., 140., 180., 220., 300.], 2.) * ctx.talent_dmg_mult(AbilitySlot::A);
    let fort = v.var("Fortified_Health_Strength", [50., 70., 90., 110., 150.]);
    let duration = v.var("Fortified_Health_Duration", [4.; 5]);
    let slow = v.var("Ground_Rupture_Slow_Strength", [0.4; 5]);
    let mut heroes = 0;
    let source = ctx.caster_id();
    // #3352..3381: the second hit grants fortification, then the
    // ground refreshes a short slow every 100 ms without more damage.
    const RUPTURE_RADIUS: f32 = 2.5;
    const SLOW_SECONDS: f32 = 0.2;
    let effect = crate::ImpactEffect::RonaRupturedGround;
    let targets = if initial {
        fray_targets(ctx, center, RUPTURE_RADIUS, effect)
    } else {
        ctx.enemies_in_radius(center, RUPTURE_RADIUS, false)
    };
    for j in targets {
        if initial {
            if ctx.room.entities[j].kind == Kind::Hero {
                heroes += 1;
            }
            fray_hit(ctx, j, damage, effect);
        } else if ctx.try_slow_ticks(j, slow, seconds_to_ticks(SLOW_SECONDS)) {
            ctx.events.push(
                crate::HeroAbilityEvent::RonaGroundSlow {
                    source,
                    target: ctx.room.entities[j].id,
                    movement_instance: crate::ecs::world::sim_buff_instance(
                        ctx.room.entities[j].id,
                        crate::SimBuffKind::Slow,
                    ),
                    duration: SLOW_SECONDS,
                }
                .into(),
            );
        }
    }
    if heroes > 0 && ctx.room.entities.hp(ctx.caster) > 0. {
        ctx.grant_fortified(ctx.caster, fort * heroes as f32, duration);
        ctx.events.push(
            crate::HeroAbilityEvent::RonaFortified {
                source,
                heroes,
                duration,
            }
            .into(),
        );
    }
}

// ARAL 04: all 33 completed first strikes and 16 second hits use this
// half-period at current speed, including #5372 before the new boost.
const FOESPLITTER_RECOVERY: f32 = 0.5;
const FOESPLITTER: &str = "Ability__Rona__B";

fn rona_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let victim = ctx.resolve_target_idx(target).ok_or("target required")?;
    ctx.end_rona_whirlwind();
    if ctx.room.is_aral_lane() {
        let target = ctx.room.entities[victim].id;
        let duration = ctx.vars(FOESPLITTER, rank).var("DashDuration", [0.29; 5]);
        super::TargetedStrike::Foesplitter { rank, target }.launch(ctx, duration);
    } else {
        move_toward_or_dash(
            ctx,
            ctx.caster_pos()
                .advance(ctx.room.entities.position(victim), 2.5),
        );
        land_foesplitter(ctx, rank, victim);
    }
    Ok(true)
}

pub(super) fn land_foesplitter(ctx: &mut HeroKitContext<'_, '_>, rank: u8, victim: usize) {
    ctx.committed_strike(victim, crate::ImpactEffect::FoesplitterCrystal, |ctx| {
        resolve_foesplitter(ctx, rank, victim);
    });
}

fn resolve_foesplitter(ctx: &mut HeroKitContext<'_, '_>, rank: u8, victim: usize) {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    let v = ctx.vars(FOESPLITTER, rank);
    let rage = v.var("RageGainOnHit", [5., 10., 15., 20., 25.]);
    let window = v.var("SecondHitWindow", [3.; 5]);
    let speed = v.var("SpeedBoostStrength", [1.5; 5]);
    let target = ctx.room.entities[victim].id;
    let ranks = [10., 20., 30., 40., 70.];
    if ctx.room.is_aral_lane() {
        // #5015..16: 88.74 weapon, 20 crystal. The weapon term uses all
        // WP, including the level component even with no weapon items.
        let formula = ValueSpec::dmg(0, ranks, 1., 0.9, 0.);
        Base::Crystal.sample(ctx, FOESPLITTER, rank, formula).apply(
            ctx,
            victim,
            d_mult,
            Weapon::Empowered(crate::ImpactEffect::FoesplitterWeapon),
            crate::ImpactEffect::FoesplitterCrystal,
        );
    } else {
        let damage = v.dmg(0, ranks, 1., 0., 0.9) * d_mult;
        ctx.deal_damage(victim, damage, DamageSchool::Weapon, 0., true);
    }
    rona_gain_bloodrage(ctx, rage);
    ctx.add_named_speed(crate::SimBuffKind::RonaSecondHitAvailable, speed, window);
    if ctx.room.is_aral_lane() {
        ctx.strike_recovery_on_grant(
            FOESPLITTER_RECOVERY,
            crate::SimBuffKind::RonaSecondHitAvailable,
        );
    }
    ctx.add_mark(ctx.caster, marks::RONA_SECOND_HIT, 1, 1, window);
    ctx.open_recast(AbilitySlot::B, 1, target, window);
}

fn rona_b_followup(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let victim = ctx.resolve_target_idx(target).ok_or("target required")?;
    ctx.committed_strike(victim, crate::ImpactEffect::FoesplitterFollowup, |ctx| {
        resolve_foesplitter_followup(ctx, slot, rank, victim);
    });
    Ok(true)
}

fn resolve_foesplitter_followup(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    victim: usize,
) {
    ctx.end_rona_whirlwind();
    let aral = ctx.room.is_aral_lane();
    if !aral {
        ctx.consume_mark(ctx.caster, marks::RONA_SECOND_HIT);
    }
    ctx.clear_recast(AbilitySlot::B);
    // #5370..71, #9496..97, #23202..03 and #45378..79 select the
    // primary rank table. The child has different attack speed and duration.
    let (ability, speeds, durations) = if aral {
        (FOESPLITTER, [0.15, 0.2, 0.25, 0.3, 0.4], [4.; 5])
    } else {
        (
            "Ability__Rona__B_FollowUp",
            [0.25, 0.3, 0.35, 0.4, 0.5],
            [2., 2.5, 3., 3.5, 4.],
        )
    };
    let v = ctx.vars(ability, rank);
    let aspd = v.var("BonusASPDStrength", speeds);
    let adur = v.var("Bonus_ASPD_Duration", durations);
    let wound = v.var("MortalWoundDuration", [3.; 5]);
    let maximum = ValueSpec::var_scaled(
        "SecondHitMaxDamage",
        [20., 40., 60., 80., 140.],
        2.,
        1.8,
        0.,
        0.,
    );
    let d_mult = ctx.talent_dmg_mult(slot);
    if aral {
        // #9426..9486: 69.7436 at release, 72.0294 at contact. Both
        // components use the latter, before the weapon rewards another 8.
        let rate = v.var("Rage_Spent_Multiplier", [0.01; 5]);
        let scale = (1. + ctx.resource() * rate) * 0.5 * d_mult;
        Base::Crystal
            .sample(ctx, ability, rank, maximum)
            .rounded_attack(ctx, victim, scale, crate::ImpactEffect::FoesplitterFollowup);
    } else {
        let rage_frac = if ctx.talent_special() == TalentSpecial::RonaMaxBloodrage {
            (ctx.resource() / 100.0).clamp(0.25, 2.5)
        } else {
            (ctx.resource() / ctx.resource_max().max(1.0)).clamp(0.25, 1.0)
        };
        ctx.spend_resource(ctx.resource());
        let damage = ctx.eval_var(ability, rank, maximum) * d_mult * rage_frac;
        ctx.deal_damage(victim, damage, DamageSchool::Weapon, 0., false);
    }
    ctx.apply_mortal_wound(victim, wound);
    if aral {
        // #45373..77: the button is closed before the attack reward,
        // but its visible replacement ends between the wound and SET.
        ctx.consume_mark(ctx.caster, marks::RONA_SECOND_HIT);
        ctx.clear_rona_bloodrage();
        ctx.strike_recovery_on_grant(
            FOESPLITTER_RECOVERY,
            crate::SimBuffKind::RonaAttackFasterAfterSecondB,
        );
    } else {
        ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, adur);
    }
    ctx.add_mark(ctx.caster, marks::RONA_ATTACK_FASTER, 1, 1, adur);
    if aral {
        ctx.bind_mark_stats(
            marks::RONA_ATTACK_FASTER,
            &[(BuffStatKind::AttackSpeed, aspd)],
        );
    }
}

fn rona_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (period, cost) = super::red_mist::interval(ctx, rank);

    let aral = ctx.room.is_aral_lane();
    if aral && ctx.resource() < cost {
        return Err("insufficient bloodrage");
    }
    let (dps, fort, fort_duration, rad) = {
        let v = ctx.vars("Ability__Rona__C", rank);
        (
            if aral {
                // Red Mist samples bonus weapon power separately for each pulse.
                0.
            } else {
                v.dmg3(0, [250.0, 350.0, 450.0], 1.2, 1.7, 0.0) * ctx.talent_dmg_mult(slot)
            },
            v.var3("FortifiedHealthStrength", [50.0, 100.0, 150.0]),
            v.var3("FortifiedHealthDuration", [1.0; 3]),
            v.var3("DamageRadius", [1.9; 3]),
        )
    };
    ctx.start_rona_fortification(rank, fort, fort_duration);
    if aral {
        ctx.spend_resource(cost);
        ctx.reset_slot_cd_for_event(slot);
    }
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
            rad,
            period,
            if aral { ctx.tick + period } else { ctx.tick },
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
        .with_minion_mult(if aral { 0.5 } else { 0.8 }),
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
        sub("Ability__Rona__B_FollowUp", CastTargeting::TargetEnemy)
            // The attack advances the primary cooldown. A follow-up does
            // not start a new timer or overwrite a prior attack reduction.
            .with_cd(ValueSpec::zero())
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
        .with_exec(rona_a_cast),
    slot(T::Rona, S::B, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.1))
        .with_exec(rona_b_cast),
    slot(T::Rona, S::C, CastTargeting::InstantSelf)
        .with_gate(CastGate::RequiresMinimumResource("Minimum_Rage_Needed", 50))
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
                v.dmg(0, [35.0, 80.0, 125.0, 170.0, 260.0], 0.8, 0.0, 1.0)
                    * d_mult
                    * v.var("COUNTER_BONUS", [1.5; 5]),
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
    let v = ctx.vars("Ability__Sanfeng__A", rank);
    let stance = v.var("STANCE_DURATION", [0.9; 5]);
    if rank >= 5 {
        ctx.set_unstoppable(ctx.caster, v.var("OVERDRIVE_DURATION", [2.; 5]));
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
    let recast = slot == AbilitySlot::B
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[1] == 1 && ctx.tick < k.recast_until[1]);
    let ability = if recast {
        "Ability__Shin__B1"
    } else {
        "Ability__Shin__B"
    };
    let range =
        ctx.var(ability, rank, "Range", [6.; 5]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let pos = ctx.resolve_target_pos(target, range);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    if recast {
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
    let range = ctx.var3("Ability__Shin__C", rank, "RANGE", [7.; 3]);
    let pos = ctx.resolve_target_pos(target, range);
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
            .with_cost(native_cost("Ability__Shin__A1"))
            .with_range(native_range("Ability__Shin__A1"))
            .with_cd(native_cd("Ability__Shin__A1"))
            .with_exec(shin_a_cast),
    ),
    variant(
        HeroSlot::B2,
        sub("Ability__Shin__B1", CastTargeting::GroundPoint)
            .with_cost(native_cost("Ability__Shin__B1"))
            .with_range(native_range("Ability__Shin__B1"))
            .with_cd(native_cd("Ability__Shin__B1"))
            .with_exec(shin_b_cast),
    ),
    variant(
        HeroSlot::C2,
        sub("Ability__Shin__C2", CastTargeting::GroundPoint)
            .with_max_rank(3)
            .with_cost(native_cost("Ability__Shin__C2"))
            .with_range(native_range("Ability__Shin__C2"))
            .with_cd(native_cd("Ability__Shin__C2"))
            .with_exec(shin_c_cast),
    ),
];

pub(super) static SHIN: HeroKitSpec = HeroKitSpec::new(
    T::Shin,
    HeroicPerkSpec::new("Perk__Shin").on_attack(shin_perk_attack),
    slot(T::Shin, S::A, CastTargeting::Directional).with_exec(shin_a_cast),
    slot(T::Shin, S::B, CastTargeting::GroundPoint).with_exec(shin_b_cast),
    slot(T::Shin, S::C, CastTargeting::GroundPoint).with_exec(shin_c_cast),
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
    if travel > 0.01 && !status.root.active(ctx.tick) && !status.stun.active(ctx.tick) {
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
    let v = ctx.vars("Ability__Tony__B", rank);
    let dr = v.var("DAMAGE_REDUCTION", [0.25; 5]);
    let startup = v.var("STARTUP_DELAY", [0.8; 5]);
    let dmg = v.dmg_cp(0, [50.0, 90.0, 130.0, 170.0, 210.0], 1.25) * d_mult;
    let base_taunt = v.var("TAUNT_DURATION", [1.2, 1.2, 1.2, 1.2, 1.6]);
    let bonus = ctx
        .eval_inputs()
        .bonus_wp
        .min(v.var("DURATION_WEAPONRATIO_CAP", [200.; 5]))
        * v.var("DURATION_WEAPONRATIO", [0.004; 5]);
    let bonus_dur = (bonus + base_taunt).min(v.var("DURATION_CAP", [2.; 5]));
    ctx.add_buff(ctx.caster, BuffStatKind::DamageReduction, dr, startup);
    ctx.consume_mark(ctx.caster, marks::TONY_PERK_CONTROL);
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
    let (dmg, rad, dist, stun, ms, aspd, bdur, speed) = {
        let v = ctx.vars("Ability__Tony__C", rank);
        (
            v.dmg3(0, [300.0, 450.0, 600.0], 1.0, 1.5, 0.0) * d_mult,
            v.var3("KNOCKAWAY_RADIUS", [3.5; 3]),
            v.var3("KNOCKAWAY_DISTANCE", [8.0, 13.0, 18.0]).min(12.0),
            v.var3("KNOCKAWAY_STUN_DURATION", [0.3; 3]),
            v.var3("MOVEMENTSPEED_AMOUNT", [2.0, 2.25, 2.5]),
            v.var3("ATTACKSPEED_AMOUNT", [0.5, 0.6, 0.7]),
            v.var3("SELFBUFF_DURATION", [4.0; 3]),
            v.var3("KNOCKAWAY_SPEED", [15.; 3]),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, bdur);
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, bdur);
    for j in ctx.enemies_in_radius(dest, rad, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.apply_stun(j, stun);
        ctx.knockback_with_speed(j, dest, dist, stun, Some(speed));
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
        .with_range(ValueSpec::var("DASH_DISTANCE", [3.5; 5]))
        .with_exec(tony_a_cast),
    slot(T::Tony, S::B, CastTargeting::GroundPoint)
        .with_startup(native_startup("Ability__Tony__B"))
        .with_exec(tony_b_cast),
    slot(T::Tony, S::C, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Tony__C"))
        .with_range(ValueSpec::constant(9.0))
        .with_exec(tony_c_cast),
);
