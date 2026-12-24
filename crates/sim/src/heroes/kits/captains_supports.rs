//! Captain, support & event hero kit specifications (17 heroes).

use super::{
    S, T, clamp_pos, has_nearby_active_zone, move_toward_or_dash, slot, sub, unit_dir, variant,
};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
use crate::heroes::engine::over_time::{Damage, Repeating, Tail};

#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::summon::{Formation, Group, Spec as Summon, Species};
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, KitEffect, KitEffectKind, MarkKind,
    PrimitiveEffect, ResourceKind, ValueSpec, marks, seconds_to_ticks,
};
use crate::heroes::engine::{LanceLanding, ProjectileImpact};
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, TICK_HZ};
#[allow(unused_imports)]
use halcyon_data::CombatChildTemplate as Child;

// ============================================================================
// 1. Adagio (tid=244) - bespoke A/B/C; adds Arcane Renewal perk
// ============================================================================

fn adagio_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.reset_attack_cd();
    let tj = ctx.resolve_target_idx(target).unwrap_or(ctx.caster);
    let self_cast = tj == ctx.caster;
    let heal_mult = ctx.talent_heal_mult(slot);
    let dmg_mult = ctx.talent_dmg_mult(slot);
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster).max(0.0);
    let (burst, hot_per_sec, burn_dur, burn_rad, burn_tick, slow, slow_dur) = {
        let v = ctx.vars("Ability__Adagio__A", rank);
        let hp_ratio = v.var("Burst_Heal_Health_Ratio", [0.09; 5]);
        (
            (v.var_cp("BurstHealStrength", [40.0, 60.0, 80.0, 100.0, 140.0], 0.3)
                + bonus_hp * hp_ratio)
                * heal_mult,
            v.var_cp("HealPerSecond", [10.0, 20.0, 30.0, 40.0, 50.0], 0.1) * heal_mult,
            v.var("BurnDuration", [5.0, 5.5, 6.0, 6.5, 7.0]),
            v.var("BurnRadius", [5.0; 5]),
            v.dmg_cp(0, [5.0, 10.0, 15.0, 20.0, 30.0], 0.15) * dmg_mult,
            v.var("Slow_Strength", [0.7; 5]),
            v.var("Slow_Duration", [0.9; 5]),
        )
    };
    ctx.heal_unit(tj, burst);
    let tpos = ctx.room.entities.position(tj);
    Repeating::heal(slot, hot_per_sec * 0.5, Tail::BeforeExpiry)
        .every(TICK_HZ / 2)
        .attach(ctx, tj, 3.);
    if ctx.talent_special() == TalentSpecial::AdagioGiftFortified {
        let fort_ratio = ctx.talent_mod("HEAL_TO_FORTIFIED_RATIO").unwrap_or(0.8);
        ctx.grant_fortified(tj, burst * fort_ratio, 3.0);
    }
    for ej in ctx.enemies_in_radius(tpos, burn_rad, false) {
        ctx.add_mark(ej, marks::ARCANE_FIRE, 1, 1, burn_dur);
        if self_cast {
            ctx.apply_slow(ej, slow, slow_dur);
        }
        Repeating::damage(
            slot,
            burn_tick,
            Damage::new(DamageSchool::Crystal).non_hero(0.7),
            Tail::BeforeExpiry,
        )
        .every(TICK_HZ / 2)
        .attach(ctx, ej, burn_dur);
    }
    Ok(true)
}

fn adagio_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.reset_attack_cd();
    let tj = ctx.resolve_target_idx(target).unwrap_or(ctx.caster);
    let self_cast = tj == ctx.caster;
    let (stacks, dur, base, self_extra, burn_bonus) = {
        let v = ctx.vars("Ability__Adagio__B", rank);
        (
            v.var("EmpoweredAttackStacks", [5.0, 5.0, 5.0, 5.0, 7.0])
                .round()
                .max(1.0) as u8,
            v.var("Stack_Duration", [6.0; 5]),
            v.var_cp("BaseBonusDamage", [30.0, 50.0, 70.0, 90.0, 130.0], 0.6),
            if self_cast {
                v.var_cp("SelfBonusDamage", [5.0, 10.0, 15.0, 20.0, 30.0], 0.3)
            } else {
                0.0
            },
            v.var_cp("BurnBonusDamage", [5.0, 15.0, 25.0, 35.0, 55.0], 0.6),
        )
    };
    let d_mult = ctx.talent_dmg_mult(slot);
    let burn_mult = ctx.talent_mod("BONUS_BURN_DAMAGE").unwrap_or(1.0);
    let base_bonus = (base + self_extra) * d_mult;
    let per_hit_burn_bonus = burn_bonus * burn_mult * d_mult;
    ctx.add_buff(tj, BuffStatKind::WeaponPowerFlat, base_bonus * 0.5, dur);
    ctx.add_mark(tj, marks::ADAGIO_WRATH, stacks, stacks, dur);
    let until = ctx.tick + seconds_to_ticks(dur).max(1);
    let k = ctx.kit_or_insert_at(tj);
    k.empowered_attacks = stacks;
    k.empowered_bonus_damage = base_bonus;
    k.empowered_is_crystal = true;
    k.empowered_stun_sec = 0.0;
    k.empowered_slow_pct = 0.0;
    k.empowered_slow_sec = 0.0;
    k.empowered_knockback = 0.0;
    k.empowered_until = until;
    k.values[3] = per_hit_burn_bonus;
    Ok(true)
}

fn adagio_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let dmg_mult = ctx.talent_dmg_mult(slot);
    let (fort, rad, dmg, stun) = {
        let v = ctx.vars("Ability__Adagio__C", rank);
        (
            v.var3("FortifiedHealthStrength", [300.0, 550.0, 800.0]),
            v.var3("EffectRadius", [9.0; 3]),
            v.dmg3_cp(0, [800.0, 1000.0, 1200.0], 1.0) * dmg_mult,
            v.var3("Stun_Duration", [1.6, 2.3, 3.0]),
        )
    };
    ctx.grant_fortified(ctx.caster, fort, 2.5);
    let origin = ctx.caster_pos();
    for ej in ctx.enemies_in_radius(origin, rad, false) {
        let burning = ctx.mark_stacks(ej, marks::ARCANE_FIRE) > 0;
        ctx.deal_damage(ej, dmg, DamageSchool::Crystal, 0.0, false);
        if burning {
            ctx.apply_stun(ej, stun);
        }
    }
    ctx.heal_verse_allies(origin, rad);
    Ok(true)
}

pub(super) static ADAGIO: HeroKitSpec = HeroKitSpec::new(
    T::Adagio,
    HeroicPerkSpec::new("Arcane Renewal"),
    slot(T::Adagio, S::A, CastTargeting::TargetAllyOrSelf)
        .with_range(ValueSpec::var("Range", [7.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [120.0, 135.0, 150.0, 165.0, 180.0],
        ))
        .with_exec(adagio_a_cast),
    slot(T::Adagio, S::B, CastTargeting::TargetAllyOrSelf)
        .with_range(ValueSpec::var("Range", [7.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [105.0, 130.0, 155.0, 180.0, 205.0],
        ))
        .with_exec(adagio_b_cast),
    slot(T::Adagio, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var3("Channel_Duration", [2.0; 3]))
        .with_range(ValueSpec::var3("EffectRadius", [9.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [140.0, 190.0, 240.0]))
        .with_exec(adagio_c_cast),
);

// ============================================================================
// 4. Ardan (tid=257)
// ============================================================================

const JULIAS_GIFT_MISSING_HEALTH: f32 = 0.008;
const JULIAS_GIFT_DAMAGE_CAP: f32 = 0.75;

fn julias_gift_amount(missing: f32, damage: f32) -> f32 {
    (missing * JULIAS_GIFT_MISSING_HEALTH).min(damage * JULIAS_GIFT_DAMAGE_CAP)
}

impl crate::Room<'_> {
    pub(crate) fn julias_gift(
        &mut self,
        i: usize,
        impact: f32,
        effect: crate::ImpactEffect,
    ) -> f32 {
        use crate::heroes::engine::JuliasGiftSample;

        // ARAL 04 #3518..3521 share one deficit. In #64909..64921
        // the 950 activation separates the snap from the pool's damage.
        // The same split occurs on a rupture, burn and whirlwind pulse.
        let periodic = effect.periodic_gift_sample();
        let tick = self.tick;
        let vitals = self.entities.vitals(i);
        let kit = self.entities.hero_kit_or_insert(i);
        let missing = match kit.julias_gift {
            Some(sample) if sample.tick == tick && sample.periodic == periodic => sample.missing,
            _ => {
                let missing = (vitals.max_hp - vitals.hp).max(0.);
                kit.julias_gift = Some(JuliasGiftSample {
                    tick,
                    periodic,
                    missing,
                });
                missing
            }
        };
        julias_gift_amount(missing, impact)
    }
}

fn ardan_on_take_damage(
    ctx: &mut HeroKitContext<'_, '_>,
    _src: Option<usize>,
    dmg: f32,
    _school: DamageSchool,
) -> f32 {
    // ARAL's post-impact Julia's Gift includes absorbed damage and shares
    // the pre-hit health sample across components of a single attack.
    if ctx.room.is_aral_lane() {
        return 1.;
    }
    let v = ctx.room.entities.vitals(ctx.caster);
    let missing = (v.max_hp - v.hp).max(0.0);
    let heal = julias_gift_amount(missing, dmg);
    if heal > 0.0 {
        ctx.heal_unit(ctx.caster, heal);
    }
    ctx.add_resource(4.0);
    1.0
}

fn ardan_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.uses_blood_for_blood_meter(ctx.caster) {
        super::blood_for_blood::basic_attack(ctx, crit);
    } else {
        ctx.add_resource(if crit { 15.0 } else { 10.0 });
        ctx.reduce_slot_cd(AbilitySlot::B, if crit { 1.4 } else { 0.9 });
    }
    (0.0, DamageSchool::Weapon)
}

fn ardan_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() || ctx.room.is_5v5_enabled() {
        return super::ardan_vanguard::cast(ctx, rank, target);
    }
    let ally_idx = ctx.resolve_target_idx(target).unwrap_or(ctx.caster);
    if ally_idx != ctx.caster {
        let destination = ctx.room.entities.position(ally_idx);
        let speed = ctx
            .vars("Ability__Ardan__A", rank)
            .var("DashSpeed", [16.0; 5]);
        let origin = ctx.caster_pos();
        if ctx.move_self_forced(destination, crate::ForcedMoveKind::Dash, speed, 0.0)
            && ctx.caster_pos() != origin
        {
            let target_id = ctx.room.entities[ally_idx].id;
            let kit = ctx.kit_or_insert();
            kit.counters[0] = target_id;
            kit.counters[1] = u32::from(rank);
            kit.timers[0] = kit.forced_move_lock_until;
            return Ok(true);
        }
    }
    super::ardan_vanguard::apply(ctx, rank, ally_idx);
    Ok(true)
}

fn ardan_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let Some(kit) = ctx.kit() else { return };
    let due = kit.timers[0];
    if due == 0 || ctx.tick < due {
        return;
    }
    let target_id = kit.counters[0];
    let rank = kit.counters[1] as u8;
    let kit = ctx.kit_or_insert();
    kit.timers[0] = 0;
    kit.counters[..2].fill(0);
    if ctx.tick == due
        && let Some(ally) = ctx.resolve_target_idx(CastTarget::Entity(target_id))
        && ctx.room.entities[ally].team == ctx.room.entities[ctx.caster].team
        && ctx.room.entities.hp(ally) > 0.0
    {
        super::ardan_vanguard::apply(ctx, rank, ally);
    }
}

fn ardan_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        return super::ardan_strike::cast(ctx, rank, target);
    }
    ctx.spend_resource(100.0);
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        let mut dmg = ctx.dmg(
            "Ability__Ardan__B",
            rank,
            0,
            [60.0, 120.0, 180.0, 240.0, 360.0],
            (0.4, 1.0, 0.0),
        );
        if rank >= 5 {
            dmg *= 1.15;
        }
        dmg *= ctx.talent_dmg_mult(AbilitySlot::B);
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        if ctx.talent_special() == TalentSpecial::ArdanKnockoutPush {
            let dist = ctx.talent_mod("DISTANCE").unwrap_or(10.0);
            ctx.knockback(j, ctx.caster_pos(), dist, 0.0);
        }
    }
    if ctx.room.is_5v5_enabled() {
        super::blood_for_blood::start(ctx, rank, 0);
    }
    Ok(true)
}

fn ardan_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    super::gauntlet::cast(ctx, rank, target);
    Ok(true)
}

pub(super) static ARDAN: HeroKitSpec = HeroKitSpec::new(
    T::Ardan,
    HeroicPerkSpec::new("Julia's Gift")
        .on_tick(ardan_on_tick)
        .on_attack(ardan_on_basic_attack)
        .on_damaged(ardan_on_take_damage),
    slot(T::Ardan, S::A, CastTargeting::TargetAllyOrSelf)
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]))
        .with_target_check(super::ardan_vanguard::check_target)
        .with_exec(ardan_a_cast),
    slot(T::Ardan, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var("Range", [7.0; 5]))
        .with_gate(CastGate::RequiresFullResource)
        .with_exec(ardan_b_cast),
    slot(T::Ardan, S::C, CastTargeting::TargetLocationOrEntity)
        .with_range(ValueSpec::var3("Range", [8.0; 3]))
        .with_exec(ardan_c_cast),
)
.with_resource(ResourceKind::Vengeance, 100.0, 50.0, 4.0);

// ============================================================================
// 9. Catherine (tid=242) - bespoke A/B/C + Captain of the Guard perk
// ============================================================================

fn catherine_on_ability_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) {
    if matches!(slot, AbilitySlot::A | AbilitySlot::C) {
        let st = ctx.kit_or_insert();
        st.counters[0] += 1;
        let stacks = st.counters[0] as f32;
        ctx.add_buff(ctx.caster, BuffStatKind::Armor, stacks * 2.0, 3600.0);
        ctx.add_buff(ctx.caster, BuffStatKind::Shield, stacks * 2.0, 3600.0);
        let caster_id = ctx.caster_id();
        ctx.events.push(
            crate::CombatEvent::DynamicStatDelta {
                actor: caster_id,
                source: caster_id,
                stat: crate::NativeItemStat::Armor,
                delta: 2.0,
            }
            .into(),
        );
        ctx.events.push(
            crate::CombatEvent::DynamicStatDelta {
                actor: caster_id,
                source: caster_id,
                stat: crate::NativeItemStat::Shield,
                delta: 2.0,
            }
            .into(),
        );
        if ctx.talent_special() == TalentSpecial::CatherineAdvancingGuardPower {
            let dur = ctx.talent_mod("DURATION").unwrap_or(30.0);
            let wp = ctx.talent_mod("WEAPON_POWER_PER_STACK").unwrap_or(0.01);
            let cp = ctx.talent_mod("CRYSTAL_POWER_PER_STACK").unwrap_or(0.01);
            if dur > 0.0 && (wp > 0.0 || cp > 0.0) {
                ctx.add_buff(ctx.caster, BuffStatKind::WeaponPowerPct, wp * stacks, dur);
                ctx.add_buff(ctx.caster, BuffStatKind::CrystalPowerPct, cp * stacks, dur);
            }
        }
    }
}

fn catherine_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.reset_attack_cd();
    let d_mult = ctx.talent_dmg_mult(slot);
    let (ms, dur, win, stun, dmg) = {
        let v = ctx.vars("Ability__Catherine__A", rank);
        (
            v.var("SpeedBoostStrength", [2.75; 5]),
            v.var("SpeedBoostDuration", [1.5, 1.5, 1.5, 1.5, 2.0]),
            v.var("StunWindow", [1.5, 1.5, 1.5, 1.5, 2.0]),
            v.var("StunDuration", [0.7, 0.7, 0.7, 0.7, 0.8]),
            v.dmg_cp(0, [35.0, 60.0, 85.0, 110.0, 135.0], 1.0) * d_mult,
        )
    };
    ctx.add_action_speed_boost(ctx.caster, ms, dur);
    ctx.add_buff(ctx.caster, BuffStatKind::AttackRange, 1.0, win);
    ctx.empower_next_attacks(1, dmg, true, stun, 0.0, 0.0, 0.0, win);
    Ok(true)
}

fn catherine_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dur, rad, dps) = {
        let v = ctx.vars("Ability__Catherine__B", rank);
        (
            v.var("BubbleDuration", [4.0; 5]),
            v.var("BurnRange", [3.2; 5]),
            v.dmg_cp(0, [45.0, 65.0, 85.0, 105.0, 125.0], 0.5) * d_mult,
        )
    };
    let until = ctx.tick + seconds_to_ticks(dur).max(1);
    ctx.kit_or_insert().timers[0] = until;
    ctx.add_mark(ctx.caster, marks::CATHERINE_STORMGUARD, 1, 1, dur);
    let origin = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad,
            TICK_HZ / 2,
            ctx.tick + TICK_HZ / 2,
            until,
            dps,
            DamageSchool::Crystal,
        )
        .with_zone_opts(9, 0.0, 0.0, true, (0.0, 0.0))
        .with_minion_mult(0.7),
        origin,
        origin,
    );
    Ok(true)
}

fn catherine_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, dmg, sil) = {
        let v = ctx.vars("Ability__Catherine__C", rank);
        (
            v.var3("Range", [11.0; 3]),
            v.dmg3_cp(0, [400.0, 550.0, 700.0], 1.5) * d_mult,
            v.var3("SilenceDuration", [1.5, 2.0, 2.5]),
        )
    };
    let shockwave = ctx.talent_special() == TalentSpecial::CatherineShockwaveKnockbackStun;
    let kb_dist = ctx.talent_mod("BOUNCE_DISTANCE").unwrap_or(6.0);
    let kb_stun = ctx.talent_mod("BOUNCE_TIME").unwrap_or(0.5);
    use crate::heroes::engine::context::{Cone, Coverage};
    let origin = ctx.caster_pos();
    let aim = ctx.resolve_target_pos(target, range);
    let wave = Cone::wave(origin, aim, range, 45.);
    for j in wave.victims(ctx, Coverage::Units) {
        let is_hero = ctx.room.entities[j].kind == Kind::Hero;
        let mult = if is_hero { 1.0 } else { 0.7 };
        ctx.deal_damage(j, dmg * mult, DamageSchool::Crystal, 0.0, false);
        if shockwave {
            if is_hero {
                ctx.knockback(j, origin, kb_dist, 0.0);
                ctx.apply_stun(j, kb_stun);
            }
        } else {
            ctx.apply_silence(j, sil);
        }
    }
    Ok(true)
}

pub(super) static CATHERINE: HeroKitSpec = HeroKitSpec::new(
    T::Catherine,
    HeroicPerkSpec::new("Captain of the Guard").on_cast(catherine_on_ability_cast),
    slot(T::Catherine, S::A, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 40.0, 50.0, 60.0, 70.0],
        ))
        .with_exec(catherine_a_cast),
    slot(T::Catherine, S::B, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_exec(catherine_b_cast),
    slot(T::Catherine, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("PreCastLock", [0.966; 3]))
        .with_range(ValueSpec::var3("Range", [11.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [120.0, 140.0, 160.0]))
        .with_exec(catherine_c_cast),
);

// ============================================================================
// 11. Churnwalker (tid=408)
// ============================================================================

pub(crate) fn churnwalker_hook_impact(
    ctx: &mut HeroKitContext<'_, '_>,
    j: usize,
    dps_pct: f32,
    tether_r: f32,
) {
    let t_id = ctx.room.entities[j].id;
    ctx.add_mark(j, marks::CHURNWALKER_TETHER, 1, 1, 8.0);
    let anchor = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::marked_tether(
            marks::CHURNWALKER_TETHER,
            0,
            t_id,
            anchor,
            (tether_r, 0.0, 0),
            dps_pct,
            (ctx.tick + TICK_HZ / 2, ctx.tick + seconds_to_ticks(8.0)),
        )
        .with_anchor_follows(),
        anchor,
        anchor,
    );
    ctx.reset_slot_cd(AbilitySlot::A);
    if ctx.talent_special() == TalentSpecial::ChurnwalkerGrapplePull {
        let origin = ctx.caster_pos();
        let pull_pos = ctx.room.entities.position(j);
        let stop_range = ctx.talent_mod("PULL_TO_RANGE").unwrap_or(2.0).max(0.0);
        let pull_speed = ctx.talent_mod("PULL_TO_SPEED").unwrap_or(45.0).max(1.0);
        let dist = origin.dist(pull_pos);
        let dest = if dist > stop_range {
            origin.advance(pull_pos, dist - stop_range)
        } else {
            origin
        };
        if dest != origin {
            ctx.move_self(dest);
            let moved = origin.dist(dest);
            ctx.emit_forced_move(
                ctx.caster_id(),
                crate::ForcedMoveKind::Dash,
                origin,
                dest,
                pull_speed,
                0.0,
                (moved / pull_speed).max(0.05),
            );
        }
    }
}

fn churnwalker_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let bonus_range = ctx.talent_mod("BONUS_SHOT_RANGE").unwrap_or(0.0);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, dmg, dps_pct) = {
        let v = ctx.vars("Ability__Churnwalker__A", rank);
        (
            v.var("Range", [8.5, 8.5, 8.5, 8.5, 9.5]) + bonus_range,
            v.dmg_cp(0, [40.0, 80.0, 120.0, 160.0, 200.0], 0.5) * d_mult,
            v.dmg(1, [0.01, 0.01, 0.01, 0.01, 0.03], 0.0, 0.0, 0.0),
        )
    };
    let tether_r = 9.5 + ctx.talent_mod("BONUS_TETHER_RANGE").unwrap_or(0.0);
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            24.0 / TICK_HZ as f32,
            1.1,
            dmg,
            DamageSchool::Crystal,
        )
        .with_impact(crate::heroes::engine::ProjectileImpact::ChurnwalkerChain {
            dps_pct,
            tether_range: tether_r,
        }),
        origin,
        end,
        Some(crate::ProjectileDefinition::ChurnwalkerChainHook),
    );
    Ok(true)
}

/// Preserve actor order even when chains landed in a different order.
fn churnwalker_targets(ctx: &HeroKitContext<'_, '_>) -> std::collections::BTreeSet<usize> {
    ctx.room
        .tethered_targets(ctx.caster, marks::CHURNWALKER_TETHER)
        .collect()
}

fn churnwalker_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::B);
    let (dmg, pull) = {
        let v = ctx.vars("Ability__Churnwalker__B", rank);
        (
            v.dmg_cp(0, [80.0, 140.0, 200.0, 260.0, 380.0], 0.8) * d_mult,
            v.var("PullInDistance", [4.0, 4.0, 4.0, 4.0, 5.0]),
        )
    };
    let origin = ctx.caster_pos();
    for j in churnwalker_targets(ctx) {
        ctx.pull_toward(j, origin, pull);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    if ctx.talent_special() == TalentSpecial::ChurnwalkerTormentCloud {
        let dps = ctx.talent_mod("CLOUD_DAMAGE_PER_SECOND").unwrap_or(50.0);
        let dur = ctx.talent_mod("CLOUD_DURATION").unwrap_or(3.0);
        let rad = ctx.talent_mod("CLOUD_RADIUS").unwrap_or(4.0);
        let tps = ctx
            .talent_mod("CLOUD_DAMAGE_TICKS_PER_SECOND")
            .unwrap_or(2.0)
            .max(0.5);
        let interval = (TICK_HZ as f32 / tps).round().max(1.0) as u64;
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                1,
                rad,
                interval,
                ctx.tick,
                ctx.tick + seconds_to_ticks(dur),
                dps,
                DamageSchool::Crystal,
            )
            .with_zone_opts(6, 0.0, 0.0, true, (0.0, 0.0))
            .with_minion_mult(0.5),
            origin,
            origin,
        );
    }
    Ok(true)
}

fn churnwalker_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let owner_id = ctx.caster_id();
    // Bind the chains at departure. Teleporting can move the anchor
    // outside the leash before the pull is applied.
    let targets = churnwalker_targets(ctx);
    let goal = ctx.resolve_target_pos(target, 12.0);
    ctx.move_self(goal);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::C);
    let (dmg, stun) = {
        let v = ctx.vars("Ability__Churnwalker__C", rank);
        (
            v.dmg3_cp(0, [300.0, 400.0, 500.0], 1.0) * d_mult,
            v.var3("Stun Duration", [1.2, 1.4, 1.6]),
        )
    };
    while ctx
        .room
        .entities
        .remove_spell::<KitEffect>(|effect| {
            effect.owner_id == owner_id
                && matches!(
                    effect.kind,
                    KitEffectKind::Tether {
                        required_mark: Some(marks::CHURNWALKER_TETHER),
                        ..
                    }
                )
        })
        .is_some()
    {}
    for j in targets {
        ctx.consume_mark(j, marks::CHURNWALKER_TETHER);
        ctx.pull_toward(j, goal, 3.0);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_stun(j, stun);
    }
    Ok(true)
}

pub(super) static CHURNWALKER: HeroKitSpec = HeroKitSpec::new(
    T::Churnwalker,
    HeroicPerkSpec::new("Futility of Life"),
    slot(T::Churnwalker, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var("Range", [8.5, 8.5, 8.5, 8.5, 9.5]))
        .with_cost(ValueSpec::var("Energy Cost", [20.0; 5]))
        .with_exec(churnwalker_a_cast),
    slot(T::Churnwalker, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.4))
        .with_cost(ValueSpec::var("Energy Cost", [75.0; 5]))
        .with_gate(CastGate::RequiresTetheredTarget(marks::CHURNWALKER_TETHER))
        .with_exec(churnwalker_b_cast),
    slot(T::Churnwalker, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.7))
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("Energy Cost", [75.0; 3]))
        .with_gate(CastGate::RequiresTetheredTarget(marks::CHURNWALKER_TETHER))
        .with_exec(churnwalker_c_cast),
);

// ============================================================================
// 12. Flicker (tid=393)
// ============================================================================

fn flicker_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let stationary = ctx.kit().map_or(0, |k| k.stationary_ticks);
    if u64::from(stationary) >= TICK_HZ && ctx.room.in_brush(ctx.caster_pos()) {
        ctx.set_stealth(ctx.caster, crate::StealthKind::FlickerBrush, 1.5, 1.2, 0.7);
    }
}

static FLICKER_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::ground_aoe(
    ValueSpec::var("FieldRadius", [2.0; 5]),
    ValueSpec::var("FIELD_DURATION", [2.0; 5]),
    2.0,
    ValueSpec::dmg(0, [30.0, 60.0, 90.0, 120.0, 150.0], 0.25, 0.0, 0.0),
    DamageKind::Crystal,
)
.with_end_cc(
    ValueSpec::var("RootDuration", [1.0, 1.0, 1.0, 1.0, 1.5]),
    ValueSpec::zero(),
)
.with_minion_mult(0.5)
.with_zone_kind(4)];

fn flicker_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (rad, dur, dps, slow, end_dmg) = {
        let v = ctx.vars("Ability__Flicker__B", rank);
        (
            v.var("Range", [4.0; 5]),
            v.var("DUST_DURATION", [3.0; 5]),
            v.dmg_cp(0, [20.0, 40.0, 60.0, 80.0, 120.0], 0.5),
            v.var("SlowStrength", [0.4, 0.45, 0.5, 0.55, 0.65]),
            v.dmg_cp(1, [80.0, 140.0, 200.0, 260.0, 380.0], 1.0),
        )
    };
    let root_ticks = if ctx.talent_special() == TalentSpecial::FlickerDustRootAndSpeed {
        let bonus_ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.5);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, bonus_ms, dur);
        seconds_to_ticks(ctx.talent_mod("ROOT_DURATION").unwrap_or(1.2))
    } else {
        0
    };
    let center = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad,
            TICK_HZ / 2,
            ctx.tick + TICK_HZ / 2,
            ctx.tick + seconds_to_ticks(dur),
            dps,
            DamageSchool::Crystal,
        )
        .with_zone_opts(5, 0.0, 0.0, true, (0.0, 0.0))
        .with_slow(slow, 0)
        .with_zone_end(end_dmg, root_ticks, 0)
        .with_minion_mult(0.5),
        center,
        center,
    );
    Ok(true)
}

static FLICKER_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::stealth(
    ValueSpec::var3("StealthDuration", [8.0, 10.0, 12.0]),
    ValueSpec::var3("SpeedBoostStrength", [1.5; 3]),
)
.with_stealth_opts(
    ValueSpec::var3("PRE_CAST_DELAY", [1.0; 3]),
    true,
    true,
    true,
    1.0,
)];

pub(super) static FLICKER: HeroKitSpec = HeroKitSpec::new(
    T::Flicker,
    HeroicPerkSpec::new("Willow Whisper").on_tick(flicker_on_tick),
    slot(T::Flicker, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 40.0, 50.0, 60.0, 70.0],
        ))
        .with_effects(FLICKER_A_EFFS),
    slot(T::Flicker, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::var("Range", [4.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(flicker_b_cast),
    slot(T::Flicker, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var3("PRE_CAST_DELAY", [1.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0; 3]))
        .with_effects(FLICKER_C_EFFS),
);

// ============================================================================
// 13. Fortress (tid=259)
// ============================================================================

fn fortress_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    use crate::heroes::engine::Packmates;
    let tick = ctx.tick;
    let near = ctx.room.entities.iter_views().any(|ally| {
        ally.id != ctx.caster_id()
            && ally.kind == Kind::Hero
            && ally.team == ctx.caster_team()
            && ally.hp() > 0.
            && ally.position().dist(ctx.caster_pos()) <= Packmates::RADIUS
    });
    let state = &mut ctx.kit_or_insert().packmates;
    // Breaking contact resets a partial charge. Once active, any teammate
    // returning during the grace period sustains the existing bonus.
    *state = match (*state, near) {
        (Some(Packmates::Active { until }), false) if tick < until => *state,
        (_, false) => None,
        (Some(Packmates::Charging { ready_at }), true) if tick < ready_at => *state,
        (Some(Packmates::Active { until }), true) if tick < until => Some(Packmates::Active {
            until: tick + Packmates::EXPIRE_TICKS,
        }),
        (Some(Packmates::Charging { .. }), true) => Some(Packmates::Active {
            until: tick + Packmates::EXPIRE_TICKS,
        }),
        _ => Some(Packmates::Charging {
            ready_at: tick + Packmates::CHARGE_TICKS,
        }),
    };
}

pub(crate) fn fortress_apply_bleed_stack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
) -> f32 {
    let stacks = ctx.add_mark(target_idx, marks::FORTRESS_MARK, 1, 6, 5.0);
    if stacks >= 6 {
        ctx.consume_mark(target_idx, marks::FORTRESS_MARK);
        ctx.consume_mark(target_idx, marks::LAW_OF_THE_CLAW);
        let max_hp = ctx.room.entities.max_hp(target_idx);
        let r = ctx.room.entities.ability_ranks(ctx.caster)[1].max(1);
        let burst = max_hp * if r >= 5 { 0.20 } else { 0.10 };
        ctx.apply_mortal_wound(target_idx, 5.0);
        if r >= 5 {
            ctx.apply_slow(target_idx, 0.4, 2.5);
        }
        ctx.deal_damage(target_idx, burst, DamageSchool::Crystal, 0.0, false);
        burst
    } else {
        0.0
    }
}

fn fortress_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.mark_stacks(target_idx, marks::LAW_OF_THE_CLAW) > 0 {
        let _ = fortress_apply_bleed_stack(ctx, target_idx);
    }
    (0.0, DamageSchool::Weapon)
}

static FORTRESS_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::targeted_strike(
    ValueSpec::dmg(0, [30.0, 60.0, 90.0, 120.0, 180.0], 1.1, 1.0, 0.0),
    DamageKind::Crystal,
)
.with_triggers_basic()];

static FORTRESS_B_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::targeted_strike(
        ValueSpec::dmg(0, [70.0, 100.0, 130.0, 160.0, 190.0], 0.7, 0.0, 0.0),
        DamageKind::Crystal,
    )
    .with_slow(
        ValueSpec::var("SLOW_MAGNITUDE", [0.3; 5]),
        ValueSpec::var("SLOW_DURATION", [2.5; 5]),
    ),
    PrimitiveEffect::mark(MarkKind::Custom(marks::LAW_OF_THE_CLAW), false, 1, 1, 5.0),
];

static FORTRESS_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::ally_heal(
        ValueSpec::constant(1.0),
        ValueSpec::zero(),
        ValueSpec::zero(),
        ValueSpec::zero(),
    )
    .with_fortified(
        ValueSpec::var3("FortifiedHealthBonus", [300.0, 425.0, 550.0]),
        ValueSpec::var3("Duration", [10.0, 12.0, 14.0]),
    ),
    PrimitiveEffect::self_buff(
        BuffStatKind::AttackSpeed,
        ValueSpec::var3("AttackSpeedBonus", [0.3, 0.45, 0.6]),
        ValueSpec::var3("Duration", [10.0, 12.0, 14.0]),
    ),
    PrimitiveEffect::SummonPet(Summon {
        species: Species::Wolf,
        group: Group::Replace(3),
        formation: Formation::Line,
        duration: ValueSpec::var3("Duration", [10., 12., 14.]),
        health: ValueSpec::var3("Wolf Base Health", [300., 450., 600.]),
        damage: ValueSpec::var3("WolfDamage", [20., 40., 60.]),
        school: DamageKind::Weapon,
    }),
];

fn fortress_maybe_spawn_flank_wolf(ctx: &mut HeroKitContext<'_, '_>, slot: AbilitySlot) {
    if ctx.talent_special() != TalentSpecial::FortressSpawnWolvesOnAb {
        return;
    }
    let rank_c = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
    let bleed_scale = ctx.talent_mod("BLEED_DAMAGE").unwrap_or(0.6);
    let wolf_dmg = ctx.var3(
        "Ability__Fortress__C",
        rank_c,
        "WolfDamage",
        [20.0, 40.0, 60.0],
    ) * (1.0 + bleed_scale);
    let summon = [PrimitiveEffect::SummonPet(Summon {
        species: Species::Wolf,
        group: Group::Add { count: 1, limit: 3 },
        formation: Formation::Line,
        duration: ValueSpec::constant(8.),
        health: ValueSpec::var3("Wolf Base Health", [300., 450., 600.]),
        damage: ValueSpec::constant(wolf_dmg),
        school: DamageKind::Weapon,
    })];
    ctx.exec_primitives(
        "Ability__Fortress__C",
        slot,
        rank_c,
        CastTarget::SelfCast,
        &summon,
    );
}

fn fortress_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.exec_primitives("Ability__Fortress__A", slot, rank, target, FORTRESS_A_EFFS);
    if let Some(victim) = ctx.resolve_target_idx(target) {
        ctx.add_mark(victim, marks::FORTRESS_PREY, 1, 1, 4.0);
    }
    fortress_maybe_spawn_flank_wolf(ctx, slot);
    Ok(true)
}

fn fortress_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.exec_primitives("Ability__Fortress__B", slot, rank, target, FORTRESS_B_EFFS);
    fortress_maybe_spawn_flank_wolf(ctx, slot);
    Ok(true)
}

pub(super) static FORTRESS: HeroKitSpec = HeroKitSpec::new(
    T::Fortress,
    HeroicPerkSpec::new("Packmates")
        .on_tick(fortress_on_tick)
        .on_attack(fortress_on_basic_attack),
    slot(T::Fortress, S::A, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var("RANGE", [7.0, 7.0, 7.0, 7.0, 9.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(fortress_a_cast),
    slot(T::Fortress, S::B, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::constant(3.2))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [50.0, 55.0, 60.0, 65.0, 70.0],
        ))
        .with_exec(fortress_b_cast),
    slot(T::Fortress, S::C, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var3("Energy Cost", [120.0, 140.0, 160.0]))
        .with_effects(FORTRESS_C_EFFS),
);

// ============================================================================
// 15. Grace (tid=406)
// ============================================================================

fn grace_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let slam = {
        let st = ctx.kit_or_insert();
        st.counters[0] = (st.counters[0] + 1) % 2;
        st.counters[0] == 0
    };
    if slam {
        let bonus = ctx.room.entities[ctx.caster].weapon_power() * 0.3;
        let center = ctx.room.entities.position(target_idx);
        for j in ctx.enemies_in_radius(center, 2.8, false) {
            ctx.apply_slow(j, 0.35, 1.2);
        }
        ctx.reduce_slot_cd(AbilitySlot::A, 1.0);
        ctx.reduce_slot_cd(AbilitySlot::B, 1.0);
        ctx.reduce_slot_cd(AbilitySlot::C, 1.0);
        return (bonus, DamageSchool::Weapon);
    }
    (0.0, DamageSchool::Weapon)
}

fn grace_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        let dmg = ctx.eval_var(
            "Ability__Grace__A",
            rank,
            ValueSpec::var_scaled(
                "BONUS_DAMAGE",
                [20.0, 40.0, 60.0, 80.0, 120.0],
                1.0,
                0.15,
                0.0,
                0.0,
            ),
        ) * ctx.talent_dmg_mult(slot);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    let dr = (0.4 * ctx.talent_mod("DAMAGE_REDUCTION_MODIFIER").unwrap_or(1.0)).clamp(0.0, 0.9);
    ctx.add_buff(ctx.caster, BuffStatKind::DamageReduction, dr, 3.0);
    ctx.add_mark(ctx.caster, marks::GRACE_HOLY_SHIELD, 1, 1, 3.0);
    for aj in ctx.allies_in_radius(ctx.caster_pos(), 12.0, false, true) {
        ctx.add_buff(aj, BuffStatKind::DamageReduction, dr * 0.65, 2.0);
        ctx.add_mark(aj, marks::GRACE_HOLY_SHIELD, 1, 1, 2.0);
    }
    Ok(true)
}

fn grace_start_intervention(ctx: &mut HeroKitContext<'_, '_>, cast: crate::CastPreview) {
    let windup = cast.release_tick.saturating_sub(ctx.tick);
    if windup == 0 {
        return;
    }
    let ally = ctx.resolve_target_idx(cast.target).unwrap_or(ctx.caster);
    for (recipient, mark) in [
        (ctx.caster, marks::GRACE_ULT_CHANNEL),
        (ally, marks::GRACE_HOLY_SHIELD),
    ] {
        ctx.add_buff_ticks(recipient, BuffStatKind::DamageReduction, 0.4, windup);
        ctx.add_mark_ticks(recipient, mark, 1, 1, windup);
    }
}

fn grace_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let ally = ctx.resolve_target_idx(target).unwrap_or(ctx.caster);
    ctx.add_buff(ctx.caster, BuffStatKind::DamageReduction, 0.4, 1.8);
    ctx.add_buff(ally, BuffStatKind::DamageReduction, 0.4, 1.8);
    ctx.add_mark(ally, marks::GRACE_HOLY_SHIELD, 1, 1, 1.8);
    let heal = ctx.var3_cp(
        "Ability__Grace__C",
        rank,
        "HEAL_STRENGTH",
        [400.0, 700.0, 1000.0],
        2.0,
    ) * ctx.talent_heal_mult(slot);
    ctx.heal_unit(ally, heal);
    if ctx.talent_special() == TalentSpecial::GraceUnitedFrontSelfHeal && ally != ctx.caster {
        ctx.heal_unit(ctx.caster, heal * 0.75);
    }
    if ctx.room.entities.ability_ranks(ctx.caster)[0] >= 5 {
        ctx.reset_slot_cd(AbilitySlot::A);
    }
    Ok(true)
}

static GRACE_B_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::zero(),
    ValueSpec::var("IMPACT_RADIUS", [3.5; 5]),
    ValueSpec::dmg(0, [210.0, 290.0, 370.0, 450.0, 530.0], 2.0, 0.0, 0.0),
    DamageKind::Crystal,
)
.with_cc(
    ValueSpec::var("STUN_DURATION", [1.0; 5]),
    ValueSpec::zero(),
    ValueSpec::zero(),
)
.with_minion_mult(0.5)];

pub(super) static GRACE: HeroKitSpec = HeroKitSpec::new(
    T::Grace,
    HeroicPerkSpec::new("Retribution").on_attack(grace_on_basic_attack),
    slot(T::Grace, S::A, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]))
        .with_cost(ValueSpec::var("Energy Cost", [60.0; 5]))
        .with_passive(
            BuffStatKind::DamageReduction,
            ValueSpec::var("PASSIVE_DR", [0.08; 5]),
        )
        .with_charges(ValueSpec::constant(1.0), ValueSpec::zero())
        .with_exec(grace_a_cast),
    slot(T::Grace, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::constant(3.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [80.0, 90.0, 100.0, 110.0, 120.0],
        ))
        .with_effects(GRACE_B_EFFS),
    slot(T::Grace, S::C, CastTargeting::TargetAllyOrSelf)
        .with_startup(ValueSpec::var3("CHANNEL_DURATION", [1.8; 3]))
        .with_range(ValueSpec::constant(9.0))
        .with_start(grace_start_intervention)
        .with_exec(grace_c_cast),
);

// ============================================================================
// 28. Lance (tid=275)
// ============================================================================

fn lance_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.talent_special() == TalentSpecial::LanceBasicReducesAC {
        let ra = ctx.talent_mod("COOLDOWN_REDUCTION_A").unwrap_or(0.3);
        let rc = ctx.talent_mod("COOLDOWN_REDUCTION_C").unwrap_or(0.2);
        ctx.reduce_slot_cd(AbilitySlot::A, ra * 5.0);
        ctx.reduce_slot_cd(AbilitySlot::C, rc * 4.0);
    }
    (0.0, DamageSchool::Weapon)
}

/// Lance does not use the generic per-hero timers for marks or recasts.
pub(crate) const LANCE_STAMINA_PAUSE: usize = 0;

fn lance_dash(
    ctx: &mut HeroKitContext<'_, '_>,
    target: CastTarget,
    range: f32,
    travel: f32,
    landing: LanceLanding,
) {
    use halcyon_data::ability_profiles::{LANCE_IMPALE_STAMINA_PAUSE, LANCE_ROLL_STAMINA_PAUSE};
    let pause = match landing {
        LanceLanding::Impale { .. } => LANCE_IMPALE_STAMINA_PAUSE,
        LanceLanding::CombatRoll { .. } => LANCE_ROLL_STAMINA_PAUSE,
    };
    // A second dash within the first pause cancels 752 and grants a new
    // timed instance, rather than just extending the old countdown.
    ctx.room.emit_sim_buff_removed(
        ctx.caster_id(),
        crate::SimBuffKind::LanceStaminaPause,
        false,
        ctx.events,
    );
    ctx.kit_or_insert().timers[LANCE_STAMINA_PAUSE] = ctx.tick + seconds_to_ticks(pause);
    super::fixed_dash(
        ctx,
        target,
        range,
        travel,
        super::FixedDashKind::Lance(landing),
    );
}

fn lance_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    use halcyon_data::ability_profiles::{LANCE_IMPALE_RANGE, LANCE_IMPALE_SECONDS};
    let d_mult = ctx.talent_dmg_mult(slot);
    let imp = ctx.talent_mod("IMPALE_DAMAGE_MODIFIER").unwrap_or(1.0);
    let v = ctx.vars("Ability__Lance__A", rank);
    let damage = v.dmg(0, [220.0, 290.0, 360.0, 430.0, 500.0], 0.8, 0.8, 0.0) * d_mult * imp;
    let root = v
        .var_cp("Immobilize Duration", [1.0, 1.0, 1.0, 1.0, 1.2], 0.003)
        .min(v.var("Immobilize Duration Cap", [1.6; 5]));
    let travel = v.var("Travel Time", [LANCE_IMPALE_SECONDS; 5]);
    lance_dash(
        ctx,
        target,
        LANCE_IMPALE_RANGE,
        travel,
        LanceLanding::Impale {
            rank,
            damage,
            root_ticks: seconds_to_ticks(root),
        },
    );
    Ok(true)
}

pub(crate) fn land_lance_dash(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    landing: LanceLanding,
) {
    match landing {
        LanceLanding::Impale {
            rank,
            damage,
            root_ticks,
        } => {
            land_impale(ctx, origin, rank, damage, root_ticks);
        }
        LanceLanding::CombatRoll {
            bonus,
            window,
            path_damage,
        } => {
            if let Some(damage) = path_damage {
                let end = ctx.caster_pos();
                for j in ctx.enemies_in_radius(origin, origin.dist(end) + 2.5, false) {
                    if crate::heroes::engine::point_to_segment_dist(
                        ctx.room.entities.position(j),
                        origin,
                        end,
                    ) <= 2.5
                    {
                        ctx.deal_damage_with_effect(
                            j,
                            damage,
                            DamageSchool::Weapon,
                            0.,
                            false,
                            crate::ImpactEffect::LanceRollout,
                        );
                    }
                }
            }
            ctx.empower_next_attacks(1, bonus, true, 0., 0., 0., 0., window);
        }
    }
}

fn land_impale(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    rank: u8,
    damage: f32,
    root_ticks: u64,
) {
    // Re-evaluate the line at impact. The archived roots include lane units
    // and turrets as well as heroes. Radius is a host collision estimate.
    const HALF_WIDTH: f32 = 0.8;
    let dest = ctx.caster_pos();
    let mut hits = Vec::new();
    for (j, actor) in ctx.room.entities.iter().enumerate() {
        if actor.team == ctx.caster_team()
            || ctx.room.entities.hp(j) <= 0.
            || !matches!(
                actor.kind,
                Kind::Hero | Kind::Minion | Kind::Neutral | Kind::Tower
            )
            || ctx.room.is_untargetable(j)
        {
            continue;
        }
        let radius = crate::ecs::world::basic_attack_collision_radius(actor);
        if crate::heroes::engine::point_to_segment_dist(ctx.room.entities.position(j), origin, dest)
            <= HALF_WIDTH + radius
        {
            hits.push(j);
        }
    }
    let hit = !hits.is_empty();
    // All the damage rows precede the immobilizations for a multi-target hit.
    for &j in &hits {
        ctx.deal_damage_with_effect(
            j,
            damage,
            DamageSchool::Weapon,
            0.,
            false,
            crate::ImpactEffect::LanceImpale,
        );
    }
    for j in hits {
        if ctx.room.entities.hp(j) > 0. && !ctx.room.structure_protected(&ctx.room.entities[j]) {
            ctx.apply_root_ticks(j, root_ticks);
        }
    }
    let recovery = if hit {
        if rank >= 5 {
            ctx.reset_slot_cd(AbilitySlot::C);
            let reset = crate::HeroAbilityEvent::LanceCombatRollReset {
                source: ctx.caster_id(),
            };
            ctx.events.push(reset.into());
        }
        let v = ctx.vars("Ability__Lance__A", rank);
        seconds_to_ticks(v.var("Recovery Time (Hit)", [0.1; 5]))
    } else {
        let effect = crate::FeedbackEffect::LanceRecovery;
        ctx.room.feedback_effect(ctx.caster, effect, ctx.events);
        effect.duration_ticks()
    };
    ctx.kit_or_insert().forced_move_lock_until = ctx.tick + recovery;
}

fn lance_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if rank >= 5 {
        ctx.set_unstoppable(ctx.caster, 2.0);
    }
    ctx.room.emit_sim_buff_removed(
        ctx.caster_id(),
        crate::SimBuffKind::LanceStaminaPause,
        false,
        ctx.events,
    );
    ctx.kit_or_insert().timers[LANCE_STAMINA_PAUSE] = 0;
    let aral = ctx.room.is_aral_lane();
    let aim = ctx.resolve_target_pos(target, super::lance::WALL_REACH);
    let origin = ctx.caster_pos();
    let (dx, dy) = unit_dir(origin, aim);
    if aral {
        super::lance::raise_guard(ctx, dx, dy);
    } else {
        let dr = (0.6 + ctx.eval_inputs().cp * 0.0015).min(0.9);
        ctx.add_buff(ctx.caster, BuffStatKind::LanceGuard, dr, 2.0);
    }
    if ctx.talent_special() == TalentSpecial::LanceWallGrantsAllyBarrier {
        let pct = ctx.talent_mod("MAX_HEALTH_TO_BARRIER").unwrap_or(0.15);
        let duration = ctx.talent_mod("BARRIER_DURATION").unwrap_or(2.0);
        let bar = ctx.room.entities.max_hp(ctx.caster) * pct;
        let mut allies = ctx.allies_in_radius(ctx.caster_pos(), 8.0, true, true);
        if aral {
            allies.sort_unstable_by_key(|&i| (i != ctx.caster, std::cmp::Reverse(i)));
        }
        for aj in allies {
            if aral {
                ctx.add_mark(aj, marks::LANCE_REINFORCED_WALLS, 1, 1, duration);
            }
            ctx.grant_barrier(aj, bar, duration, None);
        }
    }
    let d_mult = ctx.talent_dmg_mult(slot);
    let v = ctx.vars("Ability__Lance__B", rank);
    let wall = super::lance::Wall {
        stun: v
            .var_cp("WallStunDuration", [0.6, 0.7, 0.8, 0.9, 1.2], 0.002)
            .min(v.var("WallStunDurationCap", [1.6; 5])),
        distance: v.var("KnockbackDistance", [4.2; 5]),
        speed: v.var("KnockbackSpeed", [15.0; 5]),
    };
    if aral {
        wall.sweep(ctx, rank, d_mult, (dx, dy));
    } else {
        let damage = v.var_scaled("Damage", super::lance::WALL_DAMAGE, 0.8, 0.6, 0., 0.) * d_mult;
        let effect = if ctx.room.is_5v5_enabled() {
            crate::ImpactEffect::LanceWall
        } else {
            crate::ImpactEffect::Standard
        };
        for j in ctx.enemies_in_radius(aim, 3.0, false) {
            ctx.deal_damage_with_effect(j, damage, DamageSchool::Weapon, 0., false, effect);
            ctx.knockback_with_speed(j, origin, wall.distance, wall.stun, Some(wall.speed));
        }
    }
    Ok(true)
}

fn lance_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    use halcyon_data::ability_profiles::{LANCE_ROLL_DISTANCE, LANCE_ROLL_SECONDS};
    let v = ctx.vars("Ability__Lance__C", rank);
    let dist = v.var3("Roll Distance", [LANCE_ROLL_DISTANCE; 3])
        + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let travel = v.var3("Roll Duration", [LANCE_ROLL_SECONDS; 3]);
    let window = v.var3("Empowered Attack Window", [2.; 3]);
    // CBASE, CR, BWR. In ARAL the bonus weapon portion is a separate
    // physical hit. In particular, a naked Lance never adds base WP.
    let mut inputs = ctx.eval_inputs();
    if ctx.room.is_aral_lane() {
        inputs.wp = 0.;
        inputs.bonus_wp = 0.;
    }
    let bonus = ctx.eval_with_inputs(
        "Ability__Lance__C",
        rank,
        ValueSpec::dmg3(0, [100., 175., 250.], 0.8, 0.3, 0.),
        inputs,
    ) * ctx.talent_dmg_mult(slot);
    let path_damage = (ctx.talent_special() == TalentSpecial::LanceRollDamagesPath).then(|| {
        let mult = ctx.talent_mod("BASIC_ATTACK_TO_ROLL_DAMAGE").unwrap_or(1.2);
        ctx.room.entities[ctx.caster].weapon_power() * mult
    });
    lance_dash(
        ctx,
        target,
        dist,
        travel,
        LanceLanding::CombatRoll {
            bonus,
            window,
            path_damage,
        },
    );
    Ok(true)
}

pub(super) static LANCE: HeroKitSpec = HeroKitSpec::new(
    T::Lance,
    HeroicPerkSpec::new("Partisan's Technique")
        .with_aspd_eff(0.75)
        .with_cleave(2.2, 1.0)
        .on_attack(lance_on_basic_attack),
    slot(T::Lance, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::constant(
            halcyon_data::ability_profiles::LANCE_IMPALE_RANGE,
        ))
        .with_cost(ValueSpec::var("Alt Energy Cost", [30.0; 5]))
        .with_exec(lance_a_cast),
    slot(T::Lance, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::constant(super::lance::WALL_REACH))
        .with_cost(ValueSpec::var("Alt Energy Cost", [30.0; 5]))
        .with_exec(lance_b_cast),
    slot(T::Lance, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("Roll Distance", [5.0; 3]))
        .with_cost(ValueSpec::var3("Alt Energy Cost", [25.0, 20.0, 15.0]))
        .with_exec(lance_c_cast),
)
.with_resource(ResourceKind::Stamina, 100.0, 100.0, 25.0)
.with_energy_conversion(
    halcyon_data::ability_profiles::LANCE_ENERGY_TO_STAMINA,
    halcyon_data::ability_profiles::ITEM_ENERGY_REGEN_TO_STAMINA,
);

// ============================================================================
// 30. Lorelai (tid=409)
// ============================================================================

pub(crate) const LORELAI_POOL_ZONE: u8 = 30;

fn lorelai_empowered(ctx: &HeroKitContext<'_, '_>) -> bool {
    has_nearby_active_zone(ctx, ctx.caster_pos(), LORELAI_POOL_ZONE, 0.0)
}

fn lorelai_consume_pool(ctx: &mut HeroKitContext<'_, '_>) -> bool {
    let position = ctx.caster_pos();
    let tick = ctx.tick;
    ctx.pop_owned_effect(|e| {
        matches!(
            e.kind, KitEffectKind::GroundZone { zone_kind: LORELAI_POOL_ZONE, radius, end_tick, .. }
                if tick < end_tick && e.position.dist(position) <= radius
                    && e.child.is_none_or(|child| tick >= child.visible_from)
        )
    })
    .is_some()
}

fn lorelai_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if ctx.room.is_aral_lane()
        && ctx
            .room
            .has_modeled_skill(crate::heroes::native::lorelai::HERO, AbilitySlot::A)
    {
        crate::heroes::native::lorelai::refresh_water_source(ctx);
        return;
    }
    if lorelai_empowered(ctx) {
        ctx.add_mark(ctx.caster, marks::LORELAI_IN_POOL, 1, 1, 0.15);
        let cp = 10.0 * f32::from(ctx.room.entities.level(ctx.caster).max(1));
        ctx.add_buff(ctx.caster, BuffStatKind::CrystalPowerFlat, cp, 0.15);
    } else {
        ctx.consume_mark(ctx.caster, marks::LORELAI_IN_POOL);
    }
}

fn lorelai_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target_idx: usize,
    _base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    let bonus = if lorelai_empowered(ctx) {
        15.0 + f32::from(ctx.room.entities.level(ctx.caster)) * 3.0 + ctx.eval_inputs().cp * 0.4
    } else {
        0.0
    };
    (bonus, DamageSchool::Crystal)
}

fn lorelai_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.var(
        "Ability__Lorelai__A",
        rank,
        "RANGE",
        [8.0, 8.0, 8.0, 8.0, 9.5],
    );
    let center = ctx.resolve_target_pos(target, range);
    let empowered = lorelai_consume_pool(ctx);
    let d_mult = ctx.talent_dmg_mult(slot);
    let cp = ctx.eval_inputs().cp;
    let extra_stun = if ctx.talent_special() == TalentSpecial::LorelaiStunExtended {
        ctx.talent_mod("STUN_DURATION").unwrap_or(0.0)
    } else {
        0.0
    };
    let (dmg, stun, delay) = {
        let v = ctx.vars("Ability__Lorelai__A", rank);
        let base_stun = (v.var("STUN_DURATION", [0.5; 5]) + cp * 0.0002).min(1.0);
        (
            v.dmg_cp(0, [40.0, 75.0, 110.0, 145.0, 215.0], 0.8) * d_mult,
            (if empowered {
                base_stun * 2.0
            } else {
                base_stun
            }) + extra_stun,
            v.var("REG_DELAY_TIME", [0.8; 5]),
        )
    };
    let impact_tick = ctx.tick + seconds_to_ticks(delay);
    ctx.spawn_effect(
        KitEffectKind::delayed_blast(
            slot.idx() as u8,
            impact_tick,
            2.0,
            dmg,
            DamageSchool::Crystal,
        )
        .with_cc(seconds_to_ticks(stun), 0, 0)
        .with_minion_mult(0.65),
        center,
        center,
    );
    let pool_expiry = impact_tick + seconds_to_ticks(8.0);
    let dps = ctx
        .vars("Ability__Lorelai__A", rank)
        .dmg_cp(1, [55., 95., 135., 175., 255.], 1.1);
    ctx.spawn_child_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            2.0,
            TICK_HZ / 2,
            impact_tick + TICK_HZ / 2,
            pool_expiry,
            dps,
            DamageSchool::Crystal,
        )
        .with_zone_opts(LORELAI_POOL_ZONE, 0.0, 0.0, false, (0.0, 0.0)),
        center,
        center,
        Child::LorelaiFishFood,
        impact_tick,
        pool_expiry,
    );
    Ok(true)
}

fn lorelai_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 9.0);
    let empowered = lorelai_consume_pool(ctx);
    let v = ctx.vars("Ability__Lorelai__B", rank);
    let delay = if empowered {
        v.var("SHOT_SPEED_EMPOWERED", [0.2; 5])
    } else {
        v.var("SHOT_SPEED", [0.8; 5])
    };
    lorelai_spawn_splash(
        ctx,
        center,
        rank,
        delay + halcyon_data::ability_profiles::FIELD_LAUNCH_DELAY_SECONDS,
        empowered,
    );
    Ok(true)
}

pub(crate) fn lorelai_spawn_splash(
    ctx: &mut HeroKitContext<'_, '_>,
    center: Position,
    rank: u8,
    delay: f32,
    empowered: bool,
) {
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
    let v = ctx.vars("Ability__Lorelai__B", rank);
    let speed = v.var("SPEED_BOOST", [1., 1.2, 1.4, 1.6, 2.]);
    let slow = (v.var("SLOW", [0.2; 5]) + bonus_hp * v.var("SLOW_RATIO", [0.0002; 5]))
        .min(v.var("SLOW_CAP", [0.5; 5]));
    let radius = if empowered { 4.2 } else { 3.2 };
    let starts = ctx.tick + seconds_to_ticks(delay);
    let expiry = starts + seconds_to_ticks(8.0);
    ctx.spawn_child_effect(
        KitEffectKind::ground_zone(
            AbilitySlot::B.idx() as u8,
            radius,
            TICK_HZ / 2,
            starts,
            expiry,
            0.0,
            DamageSchool::Crystal,
        )
        .with_zone_opts(LORELAI_POOL_ZONE, 0.0, speed, false, (0.0, 0.0))
        .with_slow(slow, 0),
        center,
        center,
        Child::LorelaiSplashdown,
        starts,
        expiry,
    );
}

fn lorelai_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let tj = ctx.resolve_target_idx(target).unwrap_or(ctx.caster);
    let empowered = lorelai_consume_pool(ctx);
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
    let b_mult = ctx.talent_barrier_mult(slot);
    let (hp_ratio, base_bar, dur) = {
        let v = ctx.vars("Ability__Lorelai__C", rank);
        (
            v.var3("BARRIER_RATIO", [0.15; 3]),
            if empowered {
                v.var_cp(
                    "E_BARRIER_AMOUNT",
                    [750.0, 1125.0, 1500.0, 1500.0, 1500.0],
                    1.5,
                )
            } else {
                v.var_cp(
                    "BARRIER_AMOUNT",
                    [500.0, 750.0, 1000.0, 1000.0, 1000.0],
                    1.0,
                )
            },
            if empowered {
                v.var3("E_DURATION", [6.0; 3])
            } else {
                v.var3("DURATION", [4.0; 3])
            },
        )
    };
    let bar = (base_bar + bonus_hp * hp_ratio) * b_mult;
    ctx.cleanse_cc(tj);
    ctx.grant_barrier(tj, bar, dur, None);
    let splash_rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    if splash_rank > 0 {
        let pos = ctx.room.entities.position(tj);
        ctx.spawn_effect(
            KitEffectKind::LorelaiWaterwall {
                target: ctx.room.entities[tj].id,
                rank: splash_rank,
                release_tick: ctx.tick + seconds_to_ticks(dur),
            },
            pos,
            pos,
        );
    }

    if ctx.talent_special() == TalentSpecial::LorelaiUltInvulnerability {
        let inv_dur = ctx.talent_mod("INVULN_DURATION").unwrap_or(3.0);
        ctx.set_untargetable(tj, inv_dur);
    }
    Ok(true)
}

pub(super) static LORELAI: HeroKitSpec = HeroKitSpec::new(
    T::Lorelai,
    HeroicPerkSpec::new("Perk__Lorelai")
        .on_tick(lorelai_perk_tick)
        .on_attack(lorelai_perk_attack),
    slot(T::Lorelai, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var("STARTUP_DELAY", [0.4; 5]))
        .with_range(ValueSpec::var("RANGE", [8.0, 8.0, 8.0, 8.0, 9.5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(lorelai_a_cast),
    slot(T::Lorelai, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var("STARTUP_DELAY", [0.3; 5]))
        .with_range(ValueSpec::constant(9.0))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [50.0, 60.0, 70.0, 80.0, 40.0],
        ))
        .with_charges(ValueSpec::constant(1.0), ValueSpec::constant(0.8))
        .with_exec(lorelai_b_cast),
    slot(T::Lorelai, S::C, CastTargeting::TargetAllyOrSelf)
        .with_startup(ValueSpec::var3("ANIMATION_DELAY", [0.3; 3]))
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_exec(lorelai_c_cast),
);

// ============================================================================
// 31. Lyra (tid=269)
// ============================================================================

fn check_sigil_launch(
    room: &crate::Room<'_>,
    caster: usize,
    _target: CastTarget,
) -> Result<(), &'static str> {
    if room.sigil_pending(room.entities[caster].id) {
        return Err("sigil already in play");
    }
    Ok(())
}

fn lyra_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Lyra__A", rank);
    let range = v.var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]);
    let center = ctx.resolve_target_pos(target, range);
    ctx.room
        .start_sigil(ctx.caster, usize::from(rank - 1), center);
    Ok(true)
}

fn lyra_a_detonate(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.clear_recast(AbilitySlot::A);
    ctx.room.release_sigil(ctx.caster, ctx.events);
    Ok(true)
}

fn lyra_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let rad = ctx.vars("Ability__Lyra__B", rank).var("Radius", [5.5; 5]);
    ctx.room
        .create_bulwark(ctx.caster, usize::from(rank - 1), ctx.events);
    if ctx.talent_special() == TalentSpecial::LyraGythianWardCleanseBarrier {
        let b_dur = ctx.talent_mod("BARRIER_DURATION").unwrap_or(2.0);
        let pct = ctx.talent_mod("MAX_HEALTH_TO_BARRIER").unwrap_or(0.1);
        for a in ctx.allies_in_radius(origin, rad, true, true) {
            ctx.cleanse_cc(a);
            let amt = ctx.room.entities.max_hp(a) * pct * ctx.talent_barrier_mult(slot);
            ctx.grant_barrier(a, amt, b_dur, None);
        }
    }
    Ok(true)
}

fn lyra_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let (range, portal_dur, portal_rad, speed, spd_dur) = {
        let v = ctx.vars("Ability__Lyra__C", rank);
        (
            v.var3("Range", [10.0, 20.0, 30.0]),
            v.var3("Portal Duration", [8.5; 3]),
            v.var3("Portal Radius", [1.2; 3]),
            v.var3("Decaying Speed Boost", [2.4; 3]),
            v.var3("Speed Boost Duration", [1.0; 3]),
        )
    };
    let enemy_delay = ctx
        .vars("Ability__Lyra__C", rank)
        .var3("Portal Enemy Use Delay", [1.; 3]);
    let aim = ctx.resolve_target_pos(target, range);
    let Some(dest) = ctx.room.project_spell_landing(aim) else {
        return Ok(true);
    };
    if dest.dist(origin) <= portal_rad {
        return Ok(true);
    }
    // Both recorded casts declare the pair first. Lyra moves four ticks
    // later, before either gate accepts ordinary traffic at eight ticks.
    let caster_tick = ctx.tick + seconds_to_ticks(0.2);
    let opens_at = ctx.tick + seconds_to_ticks(0.4);
    let end_tick = opens_at + seconds_to_ticks(portal_dur);
    let enemy_open_tick = opens_at + seconds_to_ticks(enemy_delay);
    let cooldown_ticks = seconds_to_ticks(
        ctx.vars("Ability__Lyra__C", rank)
            .var3("Portal Use Cooldown", [4.5; 3]),
    );
    for (position, goal, caster_transit) in
        [(origin, dest, Some(caster_tick)), (dest, origin, None)]
    {
        ctx.spawn_child_effect(
            KitEffectKind::LyraPortal {
                radius: portal_rad,
                caster_transit,
                initial_occupants: Vec::new(),
                opens_at,
                cooldown_ticks,
                enemy_open_tick,
                end_tick,
                speed,
                speed_duration: spd_dur,
            },
            position,
            goal,
            Child::LyraPortal,
            ctx.tick,
            end_tick,
        );
    }
    Ok(true)
}

static LYRA_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::A2,
    sub("Ability__Lyra__A_Detonate", CastTargeting::InstantSelf)
        .with_cd(ValueSpec::zero())
        .with_exec(lyra_a_detonate),
)];

pub(super) static LYRA: HeroKitSpec = HeroKitSpec::new(
    T::Lyra,
    HeroicPerkSpec::new("Perk__Lyra").crystal_aa(),
    slot(T::Lyra, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var("Startup", [0.2; 5]))
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [80.0, 100.0, 120.0, 140.0, 160.0],
        ))
        .with_target_check(check_sigil_launch)
        .with_exec(lyra_a_cast),
    slot(T::Lyra, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var("Startup", [0.4; 5]))
        .with_range(ValueSpec::var("Radius", [5.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(lyra_b_cast),
    slot(T::Lyra, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var3("Startup Delay", [0.3; 3]))
        .with_range(ValueSpec::var3("Range", [10.0, 20.0, 30.0]))
        .with_cost(ValueSpec::var3("Energy Cost", [150.0, 175.0, 200.0]))
        .with_passive(
            BuffStatKind::AttackRange,
            ValueSpec::var3("Passive Attack Range Bonus", [0.5, 1.0, 1.5]),
        )
        .with_exec(lyra_c_cast),
)
.with_variants(LYRA_VARIANTS);

// ============================================================================
// 37. Phinn (tid=279) — Unstoppable CC downgrade + armored guardian
// ============================================================================

fn phinn_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 6.5);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (dmg, cc_dur, slow) = {
        let v = ctx.vars("Ability__Phinn__A", rank);
        (
            v.dmg_cp(0, [200.0, 300.0, 400.0, 500.0, 600.0], 1.7) * d_mult,
            v.var("CCDuration", [1.1; 5]),
            v.var("SlowAmount", [0.55, 0.6, 0.65, 0.7, 0.0]),
        )
    };
    for j in ctx.enemies_in_radius(center, 2.8, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        if rank >= 5 {
            ctx.apply_stun(j, cc_dur);
        } else {
            ctx.apply_slow(j, slow, cc_dur);
        }
    }
    Ok(true)
}

fn phinn_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let d_mult = ctx.talent_dmg_mult(slot);
    let b_mult = ctx.talent_barrier_mult(slot);
    let e = &ctx.room.entities[ctx.caster];
    let hp_scale = ctx.room.entities.max_hp(ctx.caster) * 0.05;
    let res_scale = (e.stats.armor + e.stats.shield) * 0.18;
    let (rad, dmg, fort, dur) = {
        let v = ctx.vars("Ability__Phinn__B", rank);
        (
            v.var("Range", [8.0; 5]),
            v.dmg_cp(0, [75.0, 125.0, 175.0, 225.0, 275.0], 1.2) * d_mult,
            (v.var("Fortified Health Base", [100.0, 125.0, 150.0, 175.0, 225.0])
                + hp_scale
                + res_scale)
                * b_mult,
            v.var("Duration", [2.0, 2.0, 2.0, 2.0, 3.0]),
        )
    };
    for j in ctx.enemies_in_radius(origin, rad, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.pull_toward(j, origin, 3.0);
    }
    let grant_spd = ctx.talent_special() == TalentSpecial::PhinnBGrantsSpeed;
    let fort_mult = ctx.talent_mod("FORTIFIED_HEALTH_MODIFIER").unwrap_or(1.0);
    let ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.3);
    for a in ctx.allies_in_radius(origin, rad, true, true) {
        ctx.grant_fortified(a, fort * fort_mult, dur);
        if grant_spd {
            ctx.add_buff(a, BuffStatKind::MoveSpeedFlat, ms, dur);
        }
    }
    if ctx.talent_special() == TalentSpecial::PhinnBResetsAAndHalfCost {
        ctx.reset_slot_cd(AbilitySlot::A);
    }
    Ok(true)
}

fn phinn_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let goal = ctx.resolve_target_pos(target, 14.0);
    let dmg = ctx.dmg3_cp("Ability__Phinn__C", rank, 0, [100.0, 300.0, 500.0], 1.5)
        * ctx.talent_dmg_mult(slot);
    let (dx, dy) = unit_dir(origin, goal);
    let anchor = clamp_pos(Position {
        x: origin.x + dx * 14.0,
        y: origin.y + dy * 14.0,
    });
    ctx.spawn_effect(
        KitEffectKind::PhinnHook {
            speed_per_tick: 27.0 / crate::TICK_HZ as f32,
            radius: 1.5,
            damage: dmg,
            hit_actors: Vec::new(),
        },
        origin,
        anchor,
    );
    Ok(true)
}

pub(super) static PHINN: HeroKitSpec = HeroKitSpec::new(
    T::Phinn,
    HeroicPerkSpec::new("Perk__Phinn").unstoppable(),
    slot(T::Phinn, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.8))
        .with_range(ValueSpec::constant(6.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(phinn_a_cast),
    slot(T::Phinn, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var("StartupDelay", [0.8; 5]))
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(phinn_b_cast),
    slot(T::Phinn, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::constant(14.0))
        .with_cost(ValueSpec::var3("Energy Cost", [60.0; 3]))
        .with_exec(phinn_c_cast),
);

// ============================================================================
// 52. Viola (tid=924)
// ============================================================================

use crate::heroes::engine::MusicalNote;

fn viola_push_note(ctx: &mut HeroKitContext<'_, '_>, note: MusicalNote) {
    let k = ctx.kit_or_insert();
    if k.musical_note_count < 3 {
        let idx = usize::from(k.musical_note_count);
        k.musical_notes[idx] = Some(note);
        k.musical_note_count += 1;
    } else {
        k.musical_notes[0] = k.musical_notes[1];
        k.musical_notes[1] = k.musical_notes[2];
        k.musical_notes[2] = Some(note);
    }
    let stacks = ctx.add_mark(ctx.caster, marks::MELODIOUS_TUNE, 1, 7, 5.0);
    if stacks > 0 {
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::CooldownReduction,
            0.03 * f32::from(stacks),
            4.0,
        );
    }
}

fn viola_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target_idx: usize,
    _raw_dmg: f32,
    _is_crit: bool,
) -> (f32, DamageSchool) {
    if ctx.consume_mark(ctx.caster, marks::MELODIOUS_TUNE) > 0 {
        let cp = ctx.eval_inputs().cp;
        (12.0 + cp * 0.25, DamageSchool::Crystal)
    } else {
        (0.0, DamageSchool::Weapon)
    }
}

pub(crate) struct ViolaHarmony {
    amount: f32,
    stacks: u8,
    duration: f32,
}

impl ViolaHarmony {
    pub(crate) fn remaining_capacity(&self, room: &crate::Room<'_>, target: usize) -> f32 {
        let received = super::recovery_received_multiplier(
            room.entities[target].type_id,
            room.entities.level(target),
        );
        let limit = self.amount * received * f32::from(self.stacks);
        let status = room.entities.status(target);
        if status.barrier_until > room.tick {
            limit - status.barrier
        } else {
            limit
        }
    }
}

/// Use the same bonus-health scaling and Fortissimo stacks when choosing a
/// recipient and applying Harmony. Its base amount has no crystal ratio.
pub(crate) fn viola_harmony(room: &crate::Room<'_>, caster: usize, rank: u8) -> ViolaHarmony {
    use crate::heroes::engine::EvalInputs;
    use crate::heroes::talents::{eval_talent_mod, find_talent, talent_barrier_multiplier};
    let book = room.abilities.hero_kits.as_ref();
    let actor = &room.entities[caster];
    let var = |name, ranks| {
        let value = ValueSpec::var(name, ranks);
        let inputs = EvalInputs::default();
        match book {
            Some(book) => book.eval_value(actor.type_id, "Ability__Viola__A", rank, value, inputs),
            None => value.eval_fallback(rank, inputs),
        }
    };
    let base = var("BARRIER_AMOUNT", [50., 85., 120., 155., 225.]);
    let ratio = var("BARRIER_HEALTH_RATIO", [0.07; 5]);
    let mut amount = base + room.entities.bonus_hp(caster) * ratio;
    let mut stacks = var("BARRIER_STACKS", [2.; 5]).round() as u8;
    if let Some(talent) = room
        .entities
        .hero_kit(caster)
        .and_then(|k| k.talent.as_ref())
    {
        let loaded = book.map(|b| &b.talents);
        let cp = actor.item_stats.crystal;
        let wp = actor.stats.weapon;
        amount *= talent_barrier_multiplier(talent, AbilitySlot::A, cp, wp, loaded);
        if find_talent(&talent.id)
            .is_some_and(|t| t.special == TalentSpecial::ViolaDoubleHarmonyStacks)
            && let Some(extra) =
                eval_talent_mod(&talent.id, "BARRIER_STACKS", talent.level, cp, wp, loaded)
        {
            stacks = stacks.saturating_add(extra.round() as u8);
        }
    }
    ViolaHarmony {
        amount,
        stacks,
        duration: var("BARRIER_DURATION", [10.; 5]),
    }
}

fn viola_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    viola_push_note(ctx, MusicalNote::Harmony);
    let shield = viola_harmony(ctx.room, ctx.caster, rank);
    let origin = ctx.caster_pos();
    // A point sets the direction. A tracked ally can also move a little
    // beyond the normal range during a previously validated cast.
    let range = ctx
        .room
        .kit_effective_range(ctx.caster, slot)
        .unwrap_or(11.);
    let aim = match target {
        CastTarget::Point(p) => p,
        _ => ctx
            .resolve_target_idx(target)
            .map_or(origin, |i| ctx.room.entities.position(i)),
    };
    let end = if aim == origin || origin.dist(aim) > range {
        aim
    } else {
        ctx.aim_ray(target, range).2
    };
    for ally in ctx.allies_in_radius(origin, origin.dist(end) + 1.0, true, true) {
        if crate::heroes::engine::point_to_segment_dist(
            ctx.room.entities.position(ally),
            origin,
            end,
        ) <= 1.0
            // A stronger existing barrier must never be reduced by Harmony.
            && shield.remaining_capacity(ctx.room, ally) >= 0.
        {
            ctx.grant_barrier(
                ally,
                shield.amount,
                shield.duration,
                Some((f32::from(shield.stacks), shield.stacks)),
            );
        }
    }
    Ok(true)
}

fn viola_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    viola_push_note(ctx, MusicalNote::Discord);
    let dmg = ctx.dmg_cp(
        "Viola_B_Damage",
        rank,
        0,
        [60.0, 100.0, 140.0, 180.0, 260.0],
        1.15,
    ) * ctx.talent_dmg_mult(slot);
    let (slow, slow_dur) = {
        let v = ctx.vars("Ability__Viola__B", rank);
        (
            v.var("SLOW_STRENGTH", [0.25, 0.3, 0.35, 0.4, 0.45]),
            v.var("SLOW_DURATION", [1.0, 1.0, 1.0, 1.0, 1.5]),
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, 11.0);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            22.0 / TICK_HZ as f32,
            1.2,
            dmg,
            DamageSchool::Crystal,
        )
        .with_slow(slow, seconds_to_ticks(slow_dur))
        .with_minion_mult(0.7)
        .with_impact(ProjectileImpact::ViolaDiscord),
        origin,
        end,
    );
    Ok(true)
}

fn viola_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let b_notes = ctx
        .kit()
        .map(|k| k.count_notes(MusicalNote::Discord))
        .unwrap_or(0);
    if let Some(k) = ctx.kit_mut() {
        k.musical_notes = [None; 3];
        k.musical_note_count = 0;
    }
    let center = ctx.caster_pos();
    let (dr_bonus, amp_bonus) = if ctx.talent_special() == TalentSpecial::ViolaBalladAmpAndDr {
        (
            ctx.talent_mod("DAMAGE_REDUCTION").unwrap_or(0.05),
            ctx.talent_mod("DAMAGE_AMP").unwrap_or(0.1),
        )
    } else {
        (0.0, 0.0)
    };
    let v = ctx.vars("Ability__Viola__C0", rank);
    let cleanse_dur = v.var3("CLEANSE_DURATION", [0.5; 3]);
    let move_speed = v.var3("MOVE_SPEED_STRENGTH", [1., 1.5, 2.]);
    let move_dur = v.var3("MOVE_SPEED_DURATION", [3.; 3]);
    let attack_speed = v.var3("ATK_SPEED_BOOST", [0.15, 0.3, 0.45]);
    let cdr = v.var3("CDR_BOOST", [0.1, 0.15, 0.2]);
    let haste_dur = v.var3("ATK_CDR_DURATION", [5.; 3]);
    let drowsy_dur = v.var3("DROWSY_DURATION", [3.; 3]);
    let sleep_dur = v.var3("SLEEP_DURATION", [3.; 3]);
    let lullaby_slow = v.var3("SLOW_STRENGTH", [1.; 3]);
    let lullaby_immunity = v.var3("SONG_DOWN_TIME", [45.; 3]);
    match b_notes {
        0 => {
            // AAA: Tempesta — Cleanse + Move Speed
            for a in ctx.allies_in_radius(center, 6.5, true, true) {
                ctx.cleanse_cc(a);
                ctx.set_unstoppable(a, cleanse_dur);
                ctx.add_buff(a, BuffStatKind::MoveSpeedFlat, move_speed, move_dur);
                if dr_bonus > 0.0 {
                    ctx.add_buff(a, BuffStatKind::DamageReduction, dr_bonus, 4.0);
                }
                if amp_bonus > 0.0 {
                    ctx.add_buff(a, BuffStatKind::DamageAmp, amp_bonus, 4.0);
                }
            }
        }
        1 => {
            // AAB: Ballata — Attack Speed + Cooldown Reduction
            for a in ctx.allies_in_radius(center, 6.5, true, true) {
                ctx.add_buff(a, BuffStatKind::AttackSpeed, attack_speed, haste_dur);
                ctx.add_buff(a, BuffStatKind::CooldownReduction, cdr, haste_dur);
                if dr_bonus > 0.0 {
                    ctx.add_buff(a, BuffStatKind::DamageReduction, dr_bonus, 4.0);
                }
                if amp_bonus > 0.0 {
                    ctx.add_buff(a, BuffStatKind::DamageAmp, amp_bonus, 4.0);
                }
            }
        }
        2 => {
            // ABB: Dissonanza — Burst + DoT + Mortal Wound
            let d_mult = ctx.talent_dmg_mult(AbilitySlot::C);
            let (burst, dot_tick) = {
                let v = ctx.vars("Ability__Viola__C0", rank);
                (
                    v.dmg3_cp(0, [150.0, 250.0, 350.0], 0.7) * d_mult,
                    v.dmg3_cp(1, [30.0, 60.0, 90.0], 0.15),
                )
            };
            for j in ctx.enemies_in_radius(center, 6.5, false) {
                ctx.deal_damage(j, burst, DamageSchool::Crystal, 0.0, false);
                ctx.apply_mortal_wound(j, 3.0);
                Repeating::damage(
                    AbilitySlot::C,
                    dot_tick,
                    Damage::new(DamageSchool::Crystal),
                    Tail::BeforeExpiry,
                )
                .attach(ctx, j, 3.);
            }
        }
        _ => {
            for j in ctx.enemies_in_radius(center, 6.5, true) {
                if ctx.mark_stacks(j, marks::VIOLA_LULLABY_IMMUNITY) > 0
                    || ctx.reject_debuff(j, false)
                {
                    continue;
                }
                ctx.add_mark(j, marks::VIOLA_LULLABY_IMMUNITY, 1, 1, lullaby_immunity);
                ctx.spawn_effect(
                    KitEffectKind::ViolaDrowsy {
                        target: ctx.room.entities[j].id,
                        sleep_tick: ctx.tick + seconds_to_ticks(drowsy_dur),
                        sleep_ticks: seconds_to_ticks(sleep_dur),
                        slow: lullaby_slow,
                    },
                    center,
                    center,
                );
            }
        }
    }
    if ctx.talent_special() == TalentSpecial::ViolaChordChargesAndUltReset {
        ctx.reduce_slot_cd(AbilitySlot::C, 8.0);
    }
    Ok(true)
}

const fn viola_chord(ability_id: &'static str, cd: [f32; 3]) -> AbilityKitSpec {
    sub(ability_id, CastTargeting::InstantSelf)
        .with_max_rank(3)
        .with_range(ValueSpec::constant(6.5))
        .with_cd(ValueSpec::var3("Cooldown", cd))
        .with_cost(ValueSpec::var3("ENERGY COST", [40.0, 50.0, 60.0]))
        .with_gate(CastGate::RequiresMusicalChord3)
        .with_exec(viola_c_cast)
}

static VIOLA_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::C2,
        viola_chord("Ability__Viola__C2", [18.0, 15.0, 12.0]),
    ),
    variant(
        HeroSlot::C3,
        viola_chord("Ability__Viola__C3", [22.0, 18.0, 14.0]),
    ),
    variant(
        HeroSlot::C4,
        viola_chord("Ability__Viola__C4", [22.0, 18.0, 14.0]),
    ),
];

pub(super) static VIOLA: HeroKitSpec = HeroKitSpec::new(
    T::Viola,
    HeroicPerkSpec::new("Perk__Viola")
        .crystal_aa()
        .on_attack(viola_perk_attack),
    slot(T::Viola, S::A, CastTargeting::TargetAllyOrSelf)
        .with_range(ValueSpec::var("Range", [11.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [20.0, 25.0, 30.0, 35.0, 40.0],
        ))
        .with_charges(ValueSpec::constant(2.0), ValueSpec::constant(0.3))
        .with_exec(viola_a_cast),
    slot(T::Viola, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [11.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [20.0, 25.0, 30.0, 35.0, 40.0],
        ))
        .with_charges(ValueSpec::constant(2.0), ValueSpec::constant(0.3))
        .with_exec(viola_b_cast),
    slot(T::Viola, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(6.5))
        .with_cost(ValueSpec::var3("ENERGY COST", [40.0, 50.0, 60.0]))
        .with_gate(CastGate::RequiresMusicalChord3)
        // HERO_ABILITY_VIOLA_C0_DESC allows Fleeting Song during stun or silence.
        .castable_while_cc()
        .with_exec(viola_c_cast),
)
.with_variants(VIOLA_VARIANTS);

// ============================================================================
// 55. Yates (tid=439)
// ============================================================================

fn yates_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw_dmg: f32,
    _is_crit: bool,
) -> (f32, DamageSchool) {
    let next = ctx.kit().map(|k| (k.counters[0] + 1) % 3).unwrap_or(1);
    ctx.kit_or_insert().counters[0] = next;
    if next != 0 {
        return (0.0, DamageSchool::Weapon);
    }
    let lvl = f32::from(ctx.room.entities.level(ctx.caster).max(1));
    let mult = if ctx.talent_special() == TalentSpecial::YatesFlailHeavyThirdHit {
        ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(1.2)
    } else {
        1.0
    };
    let inputs = ctx.eval_inputs();
    let cleave = (25.0 + 6.0 * lvl + inputs.cp * 0.5 + inputs.wp * 0.25) * mult;
    let tpos = ctx.room.entities.position(target_idx);
    for j in ctx.enemies_in_radius(tpos, 3.2, false) {
        if j != target_idx {
            ctx.deal_damage(j, cleave * 0.75, DamageSchool::Crystal, 0.0, false);
        }
    }
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.0, 2.0);
    (cleave, DamageSchool::Crystal)
}

pub(crate) fn yates_hook_impact(ctx: &mut HeroKitContext<'_, '_>, j: usize, stun: f32) {
    let origin = ctx.caster_pos();
    let dist = origin.dist(ctx.room.entities.position(j));
    if dist > 1.5 {
        ctx.pull_toward(j, origin, dist - 1.5);
    }
    if stun > 0.0 {
        ctx.apply_stun(j, stun);
    }
    ctx.launch_homing(
        ctx.caster,
        Some(j),
        None,
        crate::ProjectileDefinition::YatesWolfHandsReturn,
        24.0,
        crate::heroes::engine::HomingImpact::VisualOnly,
    );
}

fn yates_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let bonus_range = ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let d_mult = ctx.talent_dmg_mult(slot);
    let (range, dmg) = {
        let v = ctx.vars("Ability__Yates__A", rank);
        (
            v.var("RANGE", [9.5; 5]) + bonus_range,
            v.dmg_cp(0, [165.0, 255.0, 345.0, 435.0, 525.0], 1.25) * d_mult,
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            24.0 / TICK_HZ as f32,
            1.1,
            dmg,
            DamageSchool::Crystal,
        )
        .with_impact(crate::heroes::engine::ProjectileImpact::YatesHook { stun: 0.4 }),
        origin,
        end,
        Some(crate::ProjectileDefinition::YatesWolfHands),
    );
    Ok(true)
}

const YATES_B_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::ground_aoe(
        ValueSpec::var("RADIUS", [3.5; 5]),
        ValueSpec::constant(0.1),
        1.0,
        ValueSpec::zero(),
        DamageKind::Crystal,
    )
    .with_end_blast(
        ValueSpec::dmg(0, [80.0, 160.0, 240.0, 320.0, 400.0], 0.75, 0.0, 0.0),
        ValueSpec::zero(),
        ValueSpec::var("STUN_DURATION", [0.8, 0.8, 0.8, 0.8, 1.0]),
    )
    .with_minion_mult(0.7)
    .with_zone_kind(55),
    PrimitiveEffect::self_buff(
        BuffStatKind::MoveSpeedFlat,
        ValueSpec::var("MSPD_STRENGTH", [1.2, 1.2, 1.2, 1.2, 1.8]),
        ValueSpec::var("EFFECT_DURATION", [1.5; 5]),
    ),
];

fn yates_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let target_ally = ctx
        .resolve_target_idx(target)
        .filter(|&idx| ctx.room.entities[idx].team == ctx.caster_team());
    let dest = target_ally
        .map(|idx| ctx.room.entities.position(idx))
        .unwrap_or_else(|| ctx.resolve_target_pos(target, 180.0));
    let d_mult = ctx.talent_dmg_mult(slot);
    let b_mult = ctx.talent_barrier_mult(slot);
    let max_hp = ctx.room.entities.max_hp(ctx.caster);
    let (dmg, rad, slow, bar) = {
        let v = ctx.vars("Ability__Yates__C", rank);
        let bbase = v.var_cp(
            "BARRIER_STRENGTH",
            [250.0, 375.0, 500.0, 500.0, 500.0],
            1.25,
        );
        let b_ratio = v.var3("BARRIER_HEALTHRATIO", [0.08; 3]);
        (
            v.dmg3_cp(0, [350.0, 525.0, 700.0], 1.5) * d_mult,
            v.var3("IMPACT_RADIUS", [6.0; 3]),
            v.var3("SLOW_STRENGTH", [0.3, 0.4, 0.5]),
            (bbase + max_hp * b_ratio) * b_mult,
        )
    };
    ctx.grant_barrier(ctx.caster, bar, 3.0, None);
    ctx.add_mark(ctx.caster, marks::YATES_LANDING_BARRIER, 1, 1, 3.0);
    if let Some(ally_idx) = target_ally {
        ctx.grant_barrier(ally_idx, bar, 3.0, None);
        ctx.add_mark(ally_idx, marks::YATES_LANDING_BARRIER, 1, 1, 3.0);
    }
    for a in ctx.allies_in_radius(dest, rad, true, false) {
        ctx.grant_barrier(a, bar, 3.0, None);
        if ctx.room.entities[a].kind == Kind::Hero {
            ctx.add_mark(a, marks::YATES_LANDING_BARRIER, 1, 1, 3.0);
        }
    }
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Bounce, 30.0, 5.0);
    for j in ctx.enemies_in_radius(dest, rad, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        if ctx.room.entities[j].kind == Kind::Hero {
            ctx.apply_stun(j, 0.8);
            ctx.knockback(j, dest, 3.0, 0.0);
        }
        ctx.apply_slow(j, slow, 3.0);
    }
    Ok(true)
}

pub(super) static YATES: HeroKitSpec = HeroKitSpec::new(
    T::Yates,
    HeroicPerkSpec::new("Perk__Yates").on_attack(yates_perk_attack),
    slot(T::Yates, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var("RANGE", [9.5; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [80.0; 5]))
        .with_exec(yates_a_cast),
    slot(T::Yates, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var("RADIUS", [3.5; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_effects(YATES_B_EFFECTS),
    slot(T::Yates, S::C, CastTargeting::TargetLocationOrEntity)
        .with_startup(ValueSpec::var3("CHANNEL_TIME", [1.0; 3]))
        .with_range(ValueSpec::var3("RANGE", [180.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0; 3]))
        .with_exec(yates_c_cast),
);

// ============================================================================
// 57. Hero057 (tid=435)
// ============================================================================

fn hero057_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (range, dmg, heal, speed) = {
        let v = ctx.vars("Ability__Hero057__A", rank);
        (
            v.var("RANGE", [9.5; 5]),
            v.var_scaled(
                "DAMAGE",
                [30.0, 50.0, 70.0, 90.0, 130.0],
                0.4,
                0.1,
                0.0,
                0.0,
            ),
            v.var_cp("Heal", [25.0, 50.0, 75.0, 100.0, 150.0], 0.4),
            v.var("SHOT_SPEED", [24.0; 5]),
        )
    };
    if let Some(j) = ctx.resolve_target_idx(target)
        && ctx.room.entities[j].team == ctx.caster_team()
    {
        ctx.heal_unit(j, heal);
        return Ok(true);
    }
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            1.1,
            dmg,
            DamageSchool::Crystal,
        )
        .with_minion_mult(0.8),
        origin,
        end,
    );
    Ok(true)
}

fn hero057_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let attached = ctx
        .kit()
        .is_some_and(|k| k.step_stage[1] == 1 && ctx.tick < k.recast_until[1]);
    if attached {
        ctx.clear_recast(AbilitySlot::B);
        ctx.remove_owned_effects(|eff| matches!(eff.kind, KitEffectKind::Attachment { .. }));
        let (range, rad, dmg, stun) = {
            let v = ctx.vars("Ability__Hero057__B_LeapOff", rank);
            (
                v.var("RANGE", [6.0; 5]),
                v.var("Radius", [4.0; 5]),
                v.var_cp("Damage", [100.0, 100.6, 101.2, 101.8, 102.4], 1.0),
                v.var("STUN_DURATION", [0.5, 0.5, 0.5, 0.5, 0.7]),
            )
        };
        let dest = ctx.resolve_target_pos(target, range);
        move_toward_or_dash(ctx, dest);
        for j in ctx.enemies_in_radius(dest, rad, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_stun(j, stun);
        }
        return Ok(true);
    }

    let ally_idx = ctx
        .resolve_target_idx(target)
        .filter(|&j| j != ctx.caster && ctx.room.entities[j].team == ctx.caster_team());
    let Some(hj) = ally_idx else {
        return Err("requires allied hero");
    };
    let host_id = ctx.room.entities[hj].id;
    let host_pos = ctx.room.entities.position(hj);
    ctx.spawn_effect(
        KitEffectKind::attachment(
            slot.idx() as u8,
            host_id,
            0.0,
            (0.0, 4.0),
            DamageSchool::Crystal,
            (ctx.tick + TICK_HZ, ctx.tick + seconds_to_ticks(8.0)),
        ),
        host_pos,
        host_pos,
    );
    ctx.open_recast(AbilitySlot::B, 1, host_id, 8.0);
    Ok(true)
}

fn hero057_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (dur, rad, dmg, aspd, ms) = {
        let v = ctx.vars("Ability__Hero057__C", rank);
        (
            v.var3("DURATION", [5.0; 3]),
            v.var3("Radius", [4.0; 3]),
            v.var_cp("DAMAGE", [50.0, 100.0, 150.0, 150.0, 150.0], 0.3),
            v.var3("ATTACKSPEED", [0.3, 0.4, 0.5]),
            v.var3("MOVESPEED_BONUS", [2.0; 3]),
        )
    };
    let center = ctx.caster_pos();
    for a in ctx.allies_in_radius(center, rad, true, true) {
        ctx.add_buff(a, BuffStatKind::AttackSpeed, aspd, dur);
        ctx.add_buff(a, BuffStatKind::MoveSpeedFlat, ms, dur);
    }
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad,
            TICK_HZ / 2,
            ctx.tick + TICK_HZ / 2,
            ctx.tick + seconds_to_ticks(dur),
            dmg,
            DamageSchool::Crystal,
        )
        .with_zone_opts(57, 0.0, ms, true, (0.0, 0.0))
        .with_minion_mult(0.8),
        center,
        center,
    );
    Ok(true)
}

static HERO057_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::B2,
    sub("Ability__Hero057__B_LeapOff", CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("RANGE", [6.0; 5]))
        .with_cd(ValueSpec::constant(1.0))
        .with_exec(hero057_b_cast),
)];

pub(super) static HERO057: HeroKitSpec = HeroKitSpec::new(
    T::Hero057,
    HeroicPerkSpec::new("Perk__Hero057"),
    slot(T::Hero057, S::A, CastTargeting::TargetLocationOrEntity)
        .with_range(ValueSpec::var("RANGE", [9.5; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [30.0; 5]))
        .with_exec(hero057_a_cast),
    slot(T::Hero057, S::B, CastTargeting::TargetAlly)
        .with_range(ValueSpec::var("RANGE", [6.0; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [30.0; 5]))
        .with_exec(hero057_b_cast),
    slot(T::Hero057, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var3("START_UP_DELAY", [0.3; 3]))
        .with_range(ValueSpec::var3("Radius", [4.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [1.0; 3]))
        .with_exec(hero057_c_cast),
)
.with_variants(HERO057_VARIANTS);

// ============================================================================
// 58. Hero062 (tid=912) & 59. Hero999 (tid=914)
// ============================================================================

const PROTO_A_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::ranks([80.0, 110.0, 140.0, 170.0, 200.0]),
    DamageKind::Crystal,
    ValueSpec::constant(8.0),
    ValueSpec::constant(20.0),
    ValueSpec::constant(1.1),
)
.with_minion_mult(0.8)];

const PROTO_B_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::dash(ValueSpec::constant(5.5), ValueSpec::constant(0.15), true)
        .with_path(1.0, ValueSpec::zero())
        .with_arrival(2.0, ValueSpec::zero()),
    PrimitiveEffect::self_buff(
        BuffStatKind::MoveSpeedFlat,
        ValueSpec::constant(1.2),
        ValueSpec::constant(2.0),
    ),
];

const PROTO_C_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::ground_aoe(
    ValueSpec::constant(3.5),
    ValueSpec::constant(0.1),
    1.0,
    ValueSpec::zero(),
    DamageKind::Crystal,
)
.with_end_blast(
    ValueSpec::ranks3([180.0, 260.0, 340.0]),
    ValueSpec::zero(),
    ValueSpec::constant(0.5),
)
.with_minion_mult(0.8)
.with_zone_kind(58)];

const fn proto_kit(tpl: T, perk_id: &'static str) -> HeroKitSpec {
    HeroKitSpec::new(
        tpl,
        HeroicPerkSpec::new(perk_id),
        slot(tpl, S::A, CastTargeting::Directional)
            .with_range(ValueSpec::constant(8.0))
            .with_effects(PROTO_A_EFFECTS),
        slot(tpl, S::B, CastTargeting::GroundPoint)
            .with_range(ValueSpec::constant(5.5))
            .with_effects(PROTO_B_EFFECTS),
        slot(tpl, S::C, CastTargeting::GroundPoint)
            .with_range(ValueSpec::constant(7.0))
            .with_effects(PROTO_C_EFFECTS),
    )
}

pub(super) static HERO062: HeroKitSpec = proto_kit(T::Hero062, "Perk__Hero062");
pub(super) static HERO999: HeroKitSpec = proto_kit(T::Hero999, "Perk__Hero999");

// ============================================================================
// 60. LanceBall_Lance (tid=443)
// ============================================================================

fn lanceball_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if slot == AbilitySlot::A
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[0] == 1 && ctx.tick < k.recast_until[0])
    {
        ctx.clear_recast(AbilitySlot::A);
        let (range, speed) = {
            let v = ctx.vars("Ability__LanceBall_Lance__ThrowBall", rank);
            (v.var("RANGE", [8.0; 5]), v.var("SHOT_SPEED", [24.0; 5]))
        };
        let (origin, _, end) = ctx.aim_ray(target, range);
        ctx.spawn_effect(
            KitEffectKind::projectile(
                0,
                rank,
                speed / TICK_HZ as f32,
                1.0,
                120.0,
                DamageSchool::Weapon,
            ),
            origin,
            end,
        );
        return Ok(true);
    }

    let range = ctx.var("Ability__LanceBall_Lance__A", rank, "RANGE", [4.5; 5]);
    let dest = ctx.resolve_target_pos(target, range);
    move_toward_or_dash(ctx, dest);
    for j in ctx.enemies_in_radius(dest, 2.0, false) {
        ctx.deal_damage(j, 250.0, DamageSchool::Weapon, 0.0, false);
        ctx.apply_stun(j, 0.5);
    }
    Ok(true)
}

fn lanceball_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (range, kb) = {
        let v = ctx.vars("Ability__LanceBall_Lance__B", rank);
        (
            v.var("RANGE", [4.5; 5]),
            v.var("KNOCKBACK_DISTANCE", [10.0; 5]),
        )
    };
    let pos = ctx.resolve_target_pos(target, range);
    for j in ctx.enemies_in_radius(pos, 3.0, false) {
        ctx.knockback(j, ctx.caster_pos(), kb, 0.5);
    }
    Ok(true)
}

fn lanceball_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.var3("Ability__LanceBall_Lance__C", rank, "RANGE", [5.0; 3]);
    let dest = ctx.resolve_target_pos(target, range);
    move_toward_or_dash(ctx, dest);
    Ok(true)
}

static LANCEBALL_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::A2,
    sub(
        "Ability__LanceBall_Lance__ThrowBall",
        CastTargeting::Directional,
    )
    .with_range(ValueSpec::var("RANGE", [8.0; 5]))
    .with_cd(ValueSpec::constant(0.5))
    .with_exec(lanceball_a_cast),
)];

pub(super) static LANCEBALL_LANCE: HeroKitSpec = HeroKitSpec::new(
    T::LanceBallLance,
    HeroicPerkSpec::new("Perk__LanceBall_Lance"),
    slot(T::LanceBallLance, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [4.5; 5]))
        .with_exec(lanceball_a_cast),
    slot(T::LanceBallLance, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [4.5; 5]))
        .with_exec(lanceball_b_cast),
    slot(T::LanceBallLance, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("RANGE", [5.0; 3]))
        .with_exec(lanceball_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0)
.with_variants(LANCEBALL_VARIANTS);
