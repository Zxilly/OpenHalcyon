//! Assassin & sniper hero kit specifications (17 heroes).

#[allow(unused_imports)]
use super::{S, T, clamp_pos, slot, spawn_single_hit_dot, sub, unit_dir, variant};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, KitEffect, KitEffectKind, MarkKind,
    PrimitiveEffect, ResourceKind, ValueSpec, marks, seconds_to_ticks,
};
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, TICK_HZ};

// ============================================================================
// 3. Anka (tid=429)
// ============================================================================

fn anka_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.entities[target_idx].kind != Kind::Hero {
        return (0.0, DamageSchool::Weapon);
    }
    let ready_at = ctx.kit().map_or(0, |k| k.timers[0]);
    if ctx.tick >= ready_at {
        ctx.kit_or_insert().timers[0] = ctx.tick + seconds_to_ticks(8.0);
        let tv = ctx.room.entities.vitals(target_idx);
        return ((tv.max_hp - tv.hp).max(0.0) * 0.20, DamageSchool::Crystal);
    }
    (0.0, DamageSchool::Weapon)
}

fn anka_on_kill_assist(ctx: &mut HeroKitContext<'_, '_>, _v: usize, _k: bool, is_hero: bool) {
    if !is_hero {
        return;
    }
    if let Some(k) = ctx.kit_mut() {
        k.timers[0] = 0;
    }
    ctx.reset_slot_cd(AbilitySlot::A);
}

fn anka_a_recast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let tid = ctx.kit().map_or(0, |k| k.recast_target[0]);
    ctx.clear_recast(AbilitySlot::A);
    if let Some(j) = ctx
        .room
        .index(tid)
        .or_else(|| ctx.resolve_target_idx(target))
    {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        let dmg = ctx.vars("Ability__Anka__A2", rank).var_cp(
            "Damage",
            [50.0, 85.0, 120.0, 155.0, 225.0],
            0.6,
        ) * ctx.talent_dmg_mult(AbilitySlot::A);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        let spd = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(3.0);
        let dur = ctx.talent_mod("BONUS_MOVESPEED_DURATION").unwrap_or(2.0);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, dur);
    }
    Ok(true)
}

fn anka_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Anka__A", rank);
    let r = v.var("Range", [10.0, 10.0, 10.0, 10.0, 12.0])
        + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let aim = ctx.resolve_target_pos(target, r);
    if let Some(&j) = ctx.enemies_in_radius(aim, 2.5, false).first() {
        let eid = ctx.room.entities[j].id;
        let dmg =
            v.dmg(0, [25.0, 50.0, 75.0, 100.0, 150.0], 0.4, 0.0, 0.0) * ctx.talent_dmg_mult(slot);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.add_mark(j, marks::ANKA_MARKED, 1, 1, 2.8);
        ctx.open_recast(AbilitySlot::A, 1, eid, 2.5);
        return Ok(true);
    }
    Ok(false)
}

static ANKA_B_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::cone_wave(
    ValueSpec::var("Range", [8.0; 5]),
    35.0,
    ValueSpec::dmg_cp(0, [50.0, 80.0, 110.0, 140.0, 200.0], 0.45),
    DamageKind::Crystal,
)
.with_multi_bolts(5, 0.4)];

static ANKA_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::cleanse(
        false,
        ValueSpec::zero(),
        ValueSpec::var3("DashDuration", [0.6; 3]),
    ),
    PrimitiveEffect::dash(
        ValueSpec::var3("Range", [6.0; 3]),
        ValueSpec::var3("DashDuration", [0.6; 3]),
        false,
    )
    .with_invuln()
    .with_unstoppable()
    .with_school(DamageKind::Crystal)
    .with_path(2.2, ValueSpec::dmg3_cp(0, [100.0, 140.0, 180.0], 0.4))
    .with_arrival(3.0, ValueSpec::dmg3_cp(1, [200.0, 280.0, 360.0], 0.8)),
];

pub(super) static ANKA: HeroKitSpec = HeroKitSpec::new(
    T::Anka,
    HeroicPerkSpec::new("Gythian Promise")
        .on_attack(anka_on_basic_attack)
        .on_kill(anka_on_kill_assist),
    slot(T::Anka, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(&[PrimitiveEffect::skillshot(
            ValueSpec::dmg_cp(0, [25.0, 50.0, 75.0, 100.0, 150.0], 0.4),
            DamageKind::Crystal,
            ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 12.0]),
            ValueSpec::constant(25.0),
            ValueSpec::constant(1.0),
        )
        .with_mark(MarkKind::Custom(marks::ANKA_MARKED), 1, 2.8)])
        .with_exec(anka_a_cast),
    slot(T::Anka, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 40.0, 50.0, 60.0, 70.0],
        ))
        .with_effects(ANKA_B_EFFS),
    slot(T::Anka, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("Range", [6.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [70.0, 80.0, 90.0]))
        .with_effects(ANKA_C_EFFS),
)
.with_variants(&[variant(
    HeroSlot::A2,
    sub("Ability__Anka__A2", CastTargeting::Directional)
        .with_range(ValueSpec::constant(60.0))
        .with_cd(ValueSpec::var("Cooldown", [12.0, 12.0, 12.0, 12.0, 8.0]))
        .with_exec(anka_a_recast),
)]);

// ============================================================================
// 6. Baron (tid=261)
// ============================================================================

fn baron_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.reduce_slot_cd(AbilitySlot::B, 1.5);
    let now_tick = ctx.tick;
    let already_splashed = ctx.kit_mut().is_some_and(|k| {
        if k.timers[3] == now_tick && now_tick > 0 {
            k.timers[3] = 0;
            true
        } else {
            false
        }
    });
    if !ctx.room.uses_baron_rocket_impact() && !already_splashed {
        let splash = ctx.eval_inputs().wp * 0.9;
        baron_rocket_splash(ctx, target_idx, splash);
    }
    (0.0, DamageSchool::Weapon)
}

pub(crate) fn baron_rocket_splash(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    splash: f32,
) {
    let tpos = ctx.room.entities.position(target_idx);
    let standard_blitz = ctx.room.uses_standard_blitz_basic_attack_phases();
    let enemies = ctx.enemies_in_range_of(tpos, false, |enemy| {
        const SPLASH_RADIUS: f32 = 2.2;
        if standard_blitz && enemy.kind == Kind::Minion {
            // The native first rocket hits a tank centered 2.50 units from
            // Catherine and misses the adjacent tank centered 3.50 units away.
            SPLASH_RADIUS + crate::ecs::world::basic_attack_collision_radius(enemy)
        } else {
            SPLASH_RADIUS
        }
    });
    for j in enemies {
        if j != target_idx {
            let m = if ctx.room.entities[j].kind == Kind::Hero {
                1.0
            } else {
                0.5
            };
            ctx.deal_damage_with_effect(
                j,
                splash * m,
                DamageSchool::Weapon,
                0.0,
                false,
                crate::ImpactEffect::BaronRocketSplash,
            );
        }
    }
}

fn baron_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let goal = ctx.resolve_target_pos(target, 10.0);
    if rank >= 5 {
        ctx.set_unstoppable(ctx.caster, 1.0);
    }
    if let Some(landing) = ctx.room.project_spell_landing(goal) {
        ctx.room.place_spell_actor(ctx.caster, landing, ctx.events);
        if landing != origin {
            let dist = origin.dist(landing);
            let speed = 20.0;
            ctx.emit_forced_move(
                ctx.caster_id(),
                crate::ForcedMoveKind::Bounce,
                origin,
                landing,
                speed,
                3.5,
                (dist / speed).max(0.25),
            );
        }
    }
    let v = ctx.vars("Ability__Baron__B", rank);
    let spd = v.var_wp("Quick Attack Speed", [0.5, 0.6, 0.7, 0.8, 1.0], 0.003);
    let dur = v.var("Quick Attack Duration", [2.1; 5]);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, dur);
    // Landing from Jump Jets immediately reloads Baron's rocket launcher so his
    // next basic attack fires a rapid 2-rocket volley (3 rockets with Talent_Baron_TurboJets).
    ctx.reset_attack_cd();
    let is_turbo_jets = ctx.talent_special() == TalentSpecial::BaronTurboJetsTripleShot;
    let total_rockets: u8 = if is_turbo_jets { 3 } else { 2 };
    let shot_mult = if is_turbo_jets {
        ctx.talent_mod("TRIPLE_SHOT_DAMAGE").unwrap_or(0.70)
    } else {
        1.0
    };
    ctx.empower_next_attacks(total_rockets, 0.0, false, 0.0, 0.0, 0.0, 0.0, dur);
    let kit = ctx.kit_or_insert();
    kit.counters[0] = 0;
    kit.counters[1] = 0;
    kit.timers[0] = 0;
    kit.values[0] = shot_mult;
    Ok(true)
}

static BARON_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::var("Projectile Travel Time", [1.2; 5]),
    ValueSpec::var("AOE Radius", [3.0; 5]),
    ValueSpec::dmg(0, [40.0, 120.0, 200.0, 280.0, 360.0], 1.3, 0.0, 0.7),
    DamageKind::Crystal,
)
.with_slow(
    ValueSpec::var_wp("Decaying Slow Amount", [0.1; 5], 0.001),
    ValueSpec::var("Decaying Slow Duration", [2.2; 5]),
)
.with_minion_mult(0.5)];

static BARON_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::var3("Delay Before Impact", [3.0; 3]),
    ValueSpec::var3("Damage Radius", [5.0; 3]),
    ValueSpec::dmg3(0, [500.0, 750.0, 1000.0], 1.5, 0.0, 1.2),
    DamageKind::Crystal,
)
.with_inner(2.8, 0.65)
.with_reveal(3.0)
.with_minion_mult(0.5)];

pub(super) static BARON: HeroKitSpec = HeroKitSpec::new(
    T::Baron,
    HeroicPerkSpec::new("Rocket Launcher")
        .on_attack(baron_on_basic_attack)
        .with_aa_mult(1.25),
    slot(T::Baron, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::var_cp("Range", [8.0; 5], 0.015))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [20.0, 30.0, 40.0, 50.0, 60.0],
        ))
        .with_charges(ValueSpec::var("Charges", [2.0; 5]), ValueSpec::zero())
        .castable_during_movement()
        .with_effects(BARON_A_EFFS),
    slot(T::Baron, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::var("Range", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [130.0, 140.0, 150.0, 160.0, 170.0],
        ))
        .with_exec(baron_b_cast),
    slot(T::Baron, S::C, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var3("Range", [200.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 125.0, 150.0]))
        .with_passive(
            BuffStatKind::AttackRange,
            ValueSpec::var3("Passive Attack Range Bonus", [0.6, 1.2, 1.8]),
        )
        .with_effects(BARON_C_EFFS),
);

// ============================================================================
// 8. Caine (tid=915)
// ============================================================================

fn caine_ammo_cap(ctx: &HeroKitContext<'_, '_>) -> u32 {
    if ctx.talent_special() == TalentSpecial::CaineDoubleBullets {
        12
    } else {
        6
    }
}

fn caine_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let cap = caine_ammo_cap(ctx);
    let tick = ctx.tick;
    let empty_and_cooling = {
        let st = ctx.kit_or_insert();
        if st.counters[0] == 0 && st.timers[0] == 0 {
            st.counters[0] = cap;
            st.timers[0] = 1;
        }
        if st.counters[0] == 0 && tick >= st.timers[1] {
            st.counters[0] = cap;
        }
        st.counters[0] == 0
    };
    if empty_and_cooling {
        ctx.add_buff_ticks(ctx.caster, BuffStatKind::MoveSpeedFlat, 0.5, 3);
    }
}

fn caine_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.reduce_slot_cd(AbilitySlot::B, 1.0);
    let cap = caine_ammo_cap(ctx);
    let tick = ctx.tick;
    let st = ctx.kit_or_insert();
    if st.timers[0] == 0 {
        st.counters[0] = cap;
        st.timers[0] = 1;
    }
    st.counters[0] = st.counters[0].saturating_sub(1);
    if st.counters[0] == 0 {
        st.timers[1] = tick + seconds_to_ticks(2.0);
    }
    (0.0, DamageSchool::Weapon)
}

fn caine_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let cap = caine_ammo_cap(ctx);
    let tick = ctx.tick;
    let bullets = {
        let st = ctx.kit_or_insert();
        if st.timers[0] == 0 {
            st.counters[0] = cap;
            st.timers[0] = 1;
        }
        let shots = st.counters[0].min(3);
        st.counters[0] = st.counters[0].saturating_sub(shots);
        if st.counters[0] == 0 {
            st.timers[1] = tick + seconds_to_ticks(2.0);
        }
        shots.max(1)
    };
    let v = ctx.vars("Ability__Caine__A", rank);
    let range =
        v.var("RANGE", [8.0, 8.0, 8.0, 8.0, 9.5]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let dmg =
        v.dmg(0, [35.0, 70.0, 105.0, 140.0, 175.0], 0.6, 1.15, 0.0) * ctx.talent_dmg_mult(slot);
    let slow = v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.6]);
    let aim = ctx.resolve_target_pos(target, range);
    if let Some(&j) = ctx.enemies_in_radius(aim, 3.0, false).first() {
        ctx.deal_damage(j, dmg * bullets as f32, DamageSchool::Weapon, 0.0, false);
        ctx.apply_slow(j, slow, 2.0);
    }
    Ok(true)
}

fn caine_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::CaineOnceMoreInvuln {
        ctx.set_untargetable(ctx.caster, 0.4);
    }
    let goal = ctx.resolve_target_pos(target, 3.9);
    ctx.move_self(goal);
    let cap = caine_ammo_cap(ctx);
    let double = ctx.talent_special() == TalentSpecial::CaineDoubleBullets;
    let loaded = ctx.var(
        "Ability__Caine__B",
        rank,
        if double {
            "AMMOLOADEDTALENT"
        } else {
            "AMMOLOADED"
        },
        if double {
            [4.0, 6.0, 8.0, 10.0, 12.0]
        } else {
            [2.0, 3.0, 4.0, 5.0, 6.0]
        },
    ) as u32;
    let st = ctx.kit_or_insert();
    st.timers[0] = 1;
    st.counters[0] = (st.counters[0] + loaded).min(cap);
    ctx.reset_slot_cd(AbilitySlot::A);
    if ctx.talent_special() != TalentSpecial::CaineHigherExecuteNoRefresh {
        ctx.reset_slot_cd(AbilitySlot::C);
    }
    Ok(true)
}

fn caine_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Caine__C", rank);
    let dmg = v.dmg3(0, [50.0, 75.0, 100.0], 1.0, 1.35, 0.0) * ctx.talent_dmg_mult(slot);
    let blast = v.dmg3(1, [125.0, 200.0, 275.0], 1.2, 0.0, 0.0) * ctx.talent_dmg_mult(slot);
    let exec_thr = v.var3("EXECUTE_THRESHOLD", [0.15, 0.175, 0.20])
        + ctx.talent_mod("EXECUTE_MODIFIER").unwrap_or(0.0);
    let aim = ctx.resolve_target_pos(target, 10.0);
    for j in ctx.enemies_in_radius(aim, 3.0, false) {
        ctx.deal_damage(j, dmg + blast, DamageSchool::Weapon, 0.0, false);
        let tv = ctx.room.entities.vitals(j);
        if tv.hp > 0.0 && tv.max_hp > 0.0 && (tv.hp / tv.max_hp) <= exec_thr {
            ctx.deal_damage(j, tv.hp + 9999.0, DamageSchool::True, 1.0, false);
        }
    }
    Ok(true)
}

pub(super) static CAINE: HeroKitSpec = HeroKitSpec::new(
    T::Caine,
    HeroicPerkSpec::new("Peacemaker")
        .on_tick(caine_on_tick)
        .on_attack(caine_on_basic_attack),
    slot(T::Caine, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [8.0, 8.0, 8.0, 8.0, 9.5]))
        .with_exec(caine_a_cast),
    slot(T::Caine, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [3.9; 5]))
        .with_exec(caine_b_cast),
    slot(T::Caine, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("RANGE", [10.0; 3]))
        .with_exec(caine_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0);

// ============================================================================
// 17. Gwen (tid=395)
// ============================================================================

fn gwen_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if ctx.room.entities.ability_ranks(ctx.caster)[1] > 0 {
        let last_dmg = ctx.kit().map_or(0, |k| k.last_damaged_tick);
        if last_dmg == 0 || ctx.tick >= last_dmg + TICK_HZ * 5 {
            ctx.add_buff_ticks(ctx.caster, BuffStatKind::MoveSpeedFlat, 0.6, 3);
        }
    }
}

// Preserve the existing perk projection in modes without the native Standard
// Blitz witness. Standard applies Boomstick at its single projectile impact.
fn gwen_legacy_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx
        .room
        .blitz_state()
        .is_some_and(|blitz| blitz.variant == crate::maps::blitz::BlitzVariant::Standard)
    {
        return (0., DamageSchool::Weapon);
    }
    let last_boom = ctx.kit().map_or(0, |k| k.timers[0]);
    if ctx.tick >= last_boom {
        let stats = ctx.room.entities[ctx.caster].item_stats;
        let aspd = 1. + stats.attack_speed.max(0.);
        ctx.kit_or_insert().timers[0] = ctx.tick + seconds_to_ticks(1.6 / aspd);
        let lvl = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
        return (
            25. + 8. * lvl + 0.35 * stats.bonus_weapon,
            DamageSchool::Weapon,
        );
    }
    (0., DamageSchool::Weapon)
}

static GWEN_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::cone_wave(
    ValueSpec::var("Range", [10.0; 5]),
    28.0,
    ValueSpec::dmg(0, [60.0, 105.0, 150.0, 195.0, 240.0], 2.0, 0.65, 0.0),
    DamageKind::Weapon,
)
.with_slow(
    ValueSpec::var_wp("Slow Amount", [0.3; 5], 0.002),
    ValueSpec::var("Slow_Duration", [2.0; 5]),
)
.with_reveal(2.0)
.with_minion_mult(0.5)];

fn gwen_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.cleanse_cc(ctx.caster);
    let v = ctx.vars("Ability__Gwen__B", rank);
    let imm = v.var("CC Immunity Duration", [0.5; 5]);
    let ms = v.var("Speed Boost Amount", [2.5, 2.8, 3.1, 3.4, 4.0]);
    let dur = v.var("Speed Boost Duration", [2.2; 5]);
    ctx.set_unstoppable(ctx.caster, imm);
    ctx.add_action_speed_boost(ctx.caster, ms, dur);
    let talent_reset = ctx.room.entities.speed_loader(ctx.caster).is_some();
    if talent_reset {
        ctx.reset_slot_cd(AbilitySlot::A);
    }
    ctx.room
        .emit_skedaddle(ctx.caster_id(), imm, dur, talent_reset, ctx.events);
    Ok(true)
}

fn rotate_dir(dx: f32, dy: f32, deg: f32) -> (f32, f32) {
    let (s, c) = deg.to_radians().sin_cos();
    (dx * c - dy * s, dx * s + dy * c)
}

fn gwen_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Gwen__C", rank);
    let range = v.var3("Range", [14.0; 3]);
    let speed = v.var3("Shot Speed", [18.0; 3]);
    let dmg = v.dmg3(0, [300.0, 400.0, 500.0], 2.5, 1.0, 0.0);
    let stun = v.var3("Stun Duration", [0.9, 1.2, 1.5]);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    let angles: &[f32] = if ctx.talent_special() == TalentSpecial::GwenThreeCards {
        &[-15.0, 0.0, 15.0]
    } else {
        &[0.0]
    };
    for &deg in angles {
        let (rx, ry) = rotate_dir(dx, dy, deg);
        let end = clamp_pos(Position {
            x: origin.x + rx * range,
            y: origin.y + ry * range,
        });
        ctx.spawn_effect(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                speed / TICK_HZ as f32,
                0.9,
                dmg,
                DamageSchool::Weapon,
            )
            .with_piercing()
            .with_cc(seconds_to_ticks(stun), 0, 0)
            .with_minion_mult(0.5),
            origin,
            end,
        );
    }
    Ok(true)
}

pub(super) static GWEN: HeroKitSpec = HeroKitSpec::new(
    T::Gwen,
    HeroicPerkSpec::new("Boomstick")
        .on_tick(gwen_on_tick)
        .on_attack(gwen_legacy_basic_attack),
    slot(T::Gwen, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::var("Range", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [50.0, 55.0, 60.0, 65.0, 70.0],
        ))
        .with_effects(GWEN_A_EFFS),
    slot(T::Gwen, S::B, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(gwen_b_cast),
    slot(T::Gwen, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::var3("Range", [14.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 85.0, 70.0]))
        .with_exec(gwen_c_cast),
);

// ============================================================================
// 18. Idris (tid=273)
// ============================================================================

pub(crate) fn idris_unlocked_paths_for_room(
    room: &crate::ecs::world::Room<'_>,
    index: usize,
) -> (bool, bool) {
    let Some(e) = room.entities.get(index) else {
        return (false, false);
    };
    if e.type_id != T::Idris.as_raw() {
        return (false, false);
    }
    use crate::heroes::talents::TalentSpecial;
    let both = room
        .entities
        .hero_kit(index)
        .and_then(|k| k.talent.as_ref())
        .and_then(|t| crate::heroes::talents::find_talent(&t.id))
        .is_some_and(|spec| matches!(spec.special, TalentSpecial::IdrisBothPaths));
    let bonus_wp = e.item_stats.bonus_weapon;
    let cp = e.item_stats.crystal;
    (both || bonus_wp >= 100.0, both || cp >= 100.0)
}

fn idris_paths(ctx: &HeroKitContext<'_, '_>) -> (bool, bool) {
    idris_unlocked_paths_for_room(ctx.room, ctx.caster)
}

fn idris_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let (wp_path, cp_path) = idris_paths(ctx);
    if wp_path {
        ctx.add_resource(10.0);
        ctx.reduce_slot_cd(AbilitySlot::A, 1.0);
        ctx.reduce_slot_cd(AbilitySlot::C, 1.0);
    }
    if cp_path {
        return (
            ctx.room.entities[ctx.caster].item_stats.crystal * 0.8,
            DamageSchool::Crystal,
        );
    }
    (0.0, DamageSchool::Weapon)
}

fn idris_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (wp_path, _cp_path) = idris_paths(ctx);
    let goal = ctx.resolve_target_pos(target, 5.5);
    if wp_path {
        ctx.move_self_forced(goal, crate::ForcedMoveKind::Blink, 80.0, 0.0);
    } else {
        ctx.move_self(goal);
    }
    let last_dmg = ctx.kit().map_or(0, |k| k.last_damaged_tick);
    let lockout = (7.0 - ctx.room.entities[ctx.caster].item_stats.bonus_weapon * 0.03).max(1.5);
    if last_dmg == 0 || ctx.tick >= last_dmg + seconds_to_ticks(lockout) {
        let bar = ctx.vars("Ability__Idris__A", rank).var_wp(
            "Barrier Strength",
            [90.0, 130.0, 170.0, 210.0, 250.0],
            1.2,
        ) * ctx.talent_barrier_mult(AbilitySlot::A);
        ctx.grant_barrier(ctx.caster, bar, 2.0, None);
    }
    let emp_amp = if rank >= 5 { 0.5 } else { 0.3 };
    let bonus_wp = ctx.room.entities[ctx.caster].weapon_power() * emp_amp;
    ctx.empower_next_attacks(1, bonus_wp, false, 0.0, 0.0, 0.0, 0.0, 4.0);
    Ok(true)
}

fn idris_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let tj = ctx.resolve_target_idx(target).ok_or("target required")?;
    let host_id = ctx.room.entities[tj].id;
    let is_enemy = ctx.room.entities[tj].team != ctx.caster_team();
    let window = if is_enemy { 1.2 } else { 2.8 };
    let v = ctx.vars("Ability__Idris__C", rank);
    let dot = if is_enemy {
        v.var3_cp("Damage Over Time", [250.0, 425.0, 600.0], 1.5) / window
    } else {
        0.0
    };
    let sweep = v.dmg3(0, [150.0, 250.0, 350.0], 0.0, 1.25, 0.0);
    ctx.cleanse_cc(ctx.caster);
    ctx.set_untargetable(ctx.caster, window);
    let host_pos = ctx.room.entities.position(tj);
    ctx.spawn_effect(
        KitEffectKind::attachment(
            2,
            host_id,
            dot,
            (sweep, 4.0),
            DamageSchool::Weapon,
            (ctx.tick + TICK_HZ / 4, ctx.tick + seconds_to_ticks(window)),
        ),
        host_pos,
        host_pos,
    );
    ctx.open_recast(AbilitySlot::C, 1, host_id, window);
    if ctx.talent_special() == TalentSpecial::IdrisShimmerHeal {
        let pct = ctx.talent_mod("HEAL_PERCENT_MAX_HEALTH").unwrap_or(0.4);
        ctx.heal_unit(ctx.caster, ctx.room.entities.max_hp(ctx.caster) * pct);
        if !is_enemy {
            ctx.heal_unit(tj, ctx.room.entities.max_hp(tj) * pct);
        }
    }
    Ok(true)
}

fn idris_c_leap(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.clear_recast(AbilitySlot::C);
    ctx.remove_owned_effects(|eff| {
        matches!(
            eff.kind,
            KitEffectKind::Attachment {
                is_devour: false,
                ..
            }
        )
    });
    let (_, cp_path) = idris_paths(ctx);
    let dest = ctx.resolve_target_pos(target, if cp_path { 6.0 } else { 3.5 });
    ctx.move_self(dest);
    let sweep = ctx.dmg3(
        "Ability__Idris__C",
        rank,
        0,
        [150.0, 250.0, 350.0],
        (0.0, 1.25, 0.0),
    ) * ctx.talent_dmg_mult(AbilitySlot::C);
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 4.0, false) {
        ctx.deal_damage(j, sweep, DamageSchool::Weapon, 0.0, false);
    }
    Ok(true)
}

fn idris_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = 11.0;
    let dmg = ctx.dmg(
        "Ability__Idris__B",
        rank,
        0,
        [60.0, 110.0, 160.0, 210.0, 260.0],
        (1.0, 0.8, 0.0),
    );
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    let (angles, single) = if ctx.talent_special() == TalentSpecial::IdrisTripleChakram {
        let ang = ctx.talent_mod("ANGLE_MODIFIER").unwrap_or(25.0);
        ([-ang, 0.0, ang], false)
    } else {
        ([0.0, 0.0, 0.0], true)
    };
    let slice = if single { &angles[..1] } else { &angles[..] };
    for &deg in slice {
        let (rx, ry) = rotate_dir(dx, dy, deg);
        let end = clamp_pos(Position {
            x: origin.x + rx * range,
            y: origin.y + ry * range,
        });
        ctx.spawn_effect(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                16.0 / TICK_HZ as f32,
                1.0,
                dmg,
                DamageSchool::Crystal,
            )
            .with_piercing()
            .with_return_to_caster(0.5)
            .with_minion_mult(0.7),
            origin,
            end,
        );
    }
    Ok(true)
}

pub(super) static IDRIS: HeroKitSpec = HeroKitSpec::new(
    T::Idris,
    HeroicPerkSpec::new("Divergent Paths").on_attack(idris_on_basic_attack),
    slot(T::Idris, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::constant(5.5))
        .with_cost(ValueSpec::var("Alt Energy Cost", [70.0; 5]))
        .with_exec(idris_a_cast),
    slot(T::Idris, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::constant(11.0))
        .with_cost(ValueSpec::var("Alt Energy Cost", [30.0; 5]))
        .with_exec(idris_b_cast),
    slot(T::Idris, S::C, CastTargeting::TargetAnyHero)
        .with_range(ValueSpec::constant(6.0))
        .with_exec(idris_c_cast),
)
.with_resource(ResourceKind::Stamina, 100.0, 100.0, 10.0)
.with_energy_conversion(0.5, 0.5)
.with_variants(&[variant(
    HeroSlot::C2,
    sub("Ability__Idris__C_LeapOff", CastTargeting::Directional)
        .with_max_rank(3)
        .with_range(ValueSpec::constant(6.0))
        .with_cd(ValueSpec::var3("Cooldown", [110.0, 90.0, 70.0]))
        .with_exec(idris_c_leap),
)]);

// ============================================================================
// 19. Inara (tid=440)
// ============================================================================

fn inara_on_kill_assist(ctx: &mut HeroKitContext<'_, '_>, _v: usize, _k: bool, _h: bool) {
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.5, 4.0);
}

fn inara_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::InaraDanceHealAllies {
        let h = ctx.talent_mod("HEAL_AMOUNT").unwrap_or(125.0);
        for aj in ctx.allies_in_radius(ctx.caster_pos(), 5.0, true, true) {
            ctx.heal_unit(aj, h);
        }
    }
    let v = ctx.vars("Ability__Inara__A", rank);
    let dmg =
        v.dmg(0, [80.0, 140.0, 200.0, 260.0, 440.0], 1.4, 1.2, 0.0) * ctx.talent_dmg_mult(slot);
    let slow = v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5]);
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 5.0, false) {
        let m = if ctx.room.entities[j].kind == Kind::Hero {
            1.0
        } else {
            0.6
        };
        ctx.deal_damage(j, dmg * m, DamageSchool::Weapon, 0.0, false);
        ctx.apply_slow(j, slow, 1.5);
    }
    Ok(true)
}

fn inara_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::InaraInvulnOnDash {
        ctx.set_untargetable(ctx.caster, ctx.talent_mod("INVULN_DURATION").unwrap_or(1.0));
    }
    let kb = 6.0 + ctx.talent_mod("BONUS_DISTANCE").unwrap_or(0.0);
    let dmg = ctx.dmg(
        "Ability__Inara__B",
        rank,
        0,
        [60.0, 120.0, 180.0, 240.0, 360.0],
        (1.25, 1.0, 0.0),
    ) * ctx.talent_dmg_mult(slot);
    let aim = ctx.resolve_target_pos(target, 5.0);
    let origin = ctx.caster_pos();
    for j in ctx.enemies_in_radius(aim, 3.0, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.knockback(j, origin, kb, 0.5);
        ctx.add_mark(j, marks::BANISHING_MARK, 1, 1, 3.0);
    }
    Ok(true)
}

pub(super) static INARA: HeroKitSpec = HeroKitSpec::new(
    T::Inara,
    HeroicPerkSpec::new("Sacred Grove").on_kill(inara_on_kill_assist),
    slot(T::Inara, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("RANGE", [5.0; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [30.0, 35.0, 40.0, 45.0, 0.0]))
        .with_exec(inara_a_cast),
    slot(T::Inara, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [5.0; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [60.0; 5]))
        .with_exec(inara_b_cast),
    slot(T::Inara, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var3("RANGE", [14.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0; 3]))
        .with_effects(&[
            PrimitiveEffect::self_buff(
                BuffStatKind::MoveSpeedFlat,
                ValueSpec::var3("DECAYING_MSPD_STRENGTH", [2.5; 3]),
                ValueSpec::var3("MSPD_DURATION", [7.0, 8.0, 9.0]),
            )
            .with_decay(),
            PrimitiveEffect::open_recast(
                HeroSlot::C,
                ValueSpec::var3("DASH_AVAILABLE_DURATION", [10.0; 3]),
                1,
            ),
        ]),
)
.with_variants(&[variant(
    HeroSlot::C2,
    sub("Ability__Inara__C2", CastTargeting::Directional)
        .with_range(ValueSpec::constant(8.0))
        .with_cd(ValueSpec::var3("COOLDOWN", [90.0, 75.0, 60.0]))
        .with_effects(&[PrimitiveEffect::dash(
            ValueSpec::constant(8.0),
            ValueSpec::constant(0.25),
            false,
        )
        .with_path(
            2.2,
            ValueSpec::dmg3(0, [200.0, 300.0, 400.0], 1.5, 1.2, 0.0),
        )
        .with_arrival(2.5, ValueSpec::zero())]),
)]);

// ============================================================================
// 24. Kestrel (tid=267)
// ============================================================================

fn kestrel_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.add_mark(ctx.caster, marks::ADRENALINE, 1, 5, 6.0);
    (0.0, DamageSchool::Weapon)
}

fn kestrel_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Kestrel__A", rank);
    let impact_dmg = ctx.room.entities[ctx.caster].weapon_power()
        * v.var("ImpactDamage", [1.05, 1.1, 1.15, 1.2, 1.3])
        * ctx.talent_dmg_mult(slot);
    let splash_dmg =
        v.dmg_cp(0, [40.0, 80.0, 120.0, 160.0, 200.0], 1.0) * ctx.talent_dmg_mult(slot);
    let range = 10.0 + ctx.talent_mod("RANGE").unwrap_or(0.0);
    let origin = ctx.caster_pos();
    let aim = ctx.resolve_target_pos(target, range);
    if origin.dist(aim) <= f32::EPSILON {
        return Ok(true);
    }
    let (dx, dy) = unit_dir(origin, aim);
    let splash_radius = v.var("SplashRadius", [1.0; 5]);
    let splash_distance = v.var("SplashDistance", [3.0; 5]);
    let arrows = if ctx.talent_special() == TalentSpecial::KestrelDoubleArrow {
        2
    } else {
        1
    };
    let end = clamp_pos(Position {
        x: origin.x + dx * range,
        y: origin.y + dy * range,
    });
    ctx.spawn_effect(
        KitEffectKind::KestrelGlimmerArrow {
            speed_per_tick: 30.0 / crate::TICK_HZ as f32,
            radius: 0.6,
            impact_dmg,
            splash_dmg,
            splash_radius,
            splash_distance,
            arrows,
            origin,
            dir: [dx, dy],
        },
        origin,
        end,
    );
    Ok(true)
}

fn kestrel_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::KestrelCamoRefillsGlimmershot {
        let max_c = ctx.room.kit_max_charges(ctx.caster, AbilitySlot::A);
        let st = ctx.kit_or_insert();
        st.charges[0] = max_c;
        st.charges_initialized[0] = true;
    }
    let (dur, spd, trap_dmg) = {
        let v = ctx.vars("Ability__Kestrel__B", rank);
        (
            v.var_cp("StealthDuration", [1.2, 1.2, 1.2, 1.2, 1.7], 0.03),
            v.var_wp("MoveSpeedBonus", [1.0; 5], 0.005),
            v.dmg_cp(0, [140.0, 230.0, 320.0, 410.0, 500.0], 1.2) * ctx.talent_dmg_mult(slot),
        )
    };
    ctx.set_stealth(
        ctx.caster,
        crate::StealthKind::KestrelCamouflage,
        dur,
        spd,
        0.7,
    );
    let pos = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::trap_zone(
            1,
            ctx.tick + seconds_to_ticks(1.2),
            ctx.tick + seconds_to_ticks(5.2 + f32::from(rank)),
            3.0,
            3.0,
            trap_dmg,
            DamageSchool::Crystal,
        )
        .with_cc(seconds_to_ticks(0.8), 0, 0)
        .with_reveal(1)
        .with_detonate_on_damage(),
        pos,
        pos,
    );
    Ok(true)
}

fn kestrel_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let mut p = PrimitiveEffect::skillshot(
        ValueSpec::var_scaled(
            "Damage",
            [600.0, 800.0, 1000.0, 1000.0, 1000.0],
            1.8,
            0.0,
            1.4,
            0.0,
        ),
        DamageKind::Weapon,
        ValueSpec::constant(200.0),
        ValueSpec::constant(45.0),
        ValueSpec::constant(1.2),
    )
    .with_minion_mult(0.5);
    if ctx.talent_special() == TalentSpecial::KestrelUltPierces {
        p = p.with_piercing();
    }
    ctx.exec_primitives("Ability__Kestrel__C", slot, rank, target, &[p]);
    Ok(true)
}

pub(super) static KESTREL: HeroKitSpec = HeroKitSpec::new(
    T::Kestrel,
    HeroicPerkSpec::new("Adrenaline").on_attack(kestrel_on_basic_attack),
    slot(T::Kestrel, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::constant(10.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_charges(ValueSpec::var("Charges", [4.0; 5]), ValueSpec::zero())
        .with_exec(kestrel_a_cast),
    slot(T::Kestrel, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(3.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [100.0, 110.0, 120.0, 130.0, 140.0],
        ))
        .with_gate(CastGate::RequiresNotRecentlyDamaged)
        .with_exec(kestrel_b_cast),
    slot(T::Kestrel, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.866))
        .with_range(ValueSpec::constant(200.0))
        .with_cost(ValueSpec::var3("Energy Cost", [140.0, 155.0, 170.0]))
        .with_exec(kestrel_c_cast),
);

// ============================================================================
// 25. Kinetic (tid=420)
// ============================================================================

fn kinetic_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::TRACER_SHOTS);
    if stacks > 0 {
        return (f32::from(stacks) * 18.0, DamageSchool::Crystal);
    }
    (0.0, DamageSchool::Weapon)
}

fn kinetic_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let charged = ctx.consume_mark(ctx.caster, marks::CHARGED_KINETIC) > 0;
    let range = 11.0 + if charged { 3.0 } else { 0.0 } + ctx.talent_mod("RANGE").unwrap_or(0.0);
    let mut dmg = ctx.dmg(
        "Ability__Kinetic__A",
        rank,
        0,
        [60.0, 100.0, 140.0, 180.0, 260.0],
        (1.4, 0.8, 0.0),
    ) * ctx.talent_dmg_mult(slot);
    if charged {
        dmg *= 1.3 + 0.05 * f32::from(rank.saturating_sub(1));
    }
    let bolts = if ctx.talent_special() == TalentSpecial::KineticTripleBurstA {
        3
    } else {
        1
    };
    let aim = ctx.resolve_target_pos(target, range);
    if let Some(&j) = ctx.enemies_in_radius(aim, 2.5, false).first() {
        for _ in 0..bolts {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        }
        ctx.add_mark(ctx.caster, marks::TRACER_SHOTS, 1, 4, 6.0);
        if charged {
            ctx.apply_slow(j, 0.3 + 0.05 * f32::from(rank.saturating_sub(1)), 1.0);
            if rank >= 5 {
                ctx.apply_stun(j, 0.2);
            }
        }
        if ctx.talent_special() == TalentSpecial::KineticHitAReducesB {
            ctx.reduce_slot_cd(AbilitySlot::B, 2.0);
        }
    }
    Ok(true)
}

fn kinetic_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dest = ctx.resolve_target_pos(target, 4.5);
    ctx.move_self(dest);
    ctx.add_mark(ctx.caster, marks::CHARGED_KINETIC, 1, 1, 3.0);
    ctx.reset_slot_cd(AbilitySlot::A);
    Ok(true)
}

fn kinetic_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let stacks = ctx.consume_mark(ctx.caster, marks::TRACER_SHOTS);
    let base = ctx.eval_var(
        "Ability__Kinetic__C",
        rank,
        ValueSpec::var3_scaled("DAMAGE", [250.0, 400.0, 550.0], 1.2).with_wp(1.2),
    );
    let total = base * (1.0 + 0.25 * f32::from(stacks)) * ctx.talent_dmg_mult(slot);
    let aim = ctx.resolve_target_pos(target, 20.0);
    if let Some(&j) = ctx.enemies_in_radius(aim, 3.0, false).first() {
        ctx.deal_damage(j, total, DamageSchool::Crystal, 0.0, false);
    }
    Ok(true)
}

pub(super) static KINETIC: HeroKitSpec = HeroKitSpec::new(
    T::Kinetic,
    HeroicPerkSpec::new("Tracer Shots").on_attack(kinetic_on_basic_attack),
    slot(T::Kinetic, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [11.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [15.0, 20.0, 25.0, 30.0, 35.0],
        ))
        .with_exec(kinetic_a_cast),
    slot(T::Kinetic, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [4.5; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [50.0, 55.0, 60.0, 65.0, 70.0],
        ))
        .with_exec(kinetic_b_cast),
    slot(T::Kinetic, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(1.0))
        .with_range(ValueSpec::var3("RANGE", [20.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0; 3]))
        .with_exec(kinetic_c_cast),
);

// ============================================================================
// 26. Koshka (tid=245)
// ============================================================================

fn koshka_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.talent_special() == TalentSpecial::KoshkaAttacksReduceCdr {
        let ra = ctx.talent_mod("COOLDOWN_REDUCTION_A").unwrap_or(0.1);
        let rb = ctx.talent_mod("COOLDOWN_REDUCTION_B").unwrap_or(0.15);
        let rc = ctx.talent_mod("COOLDOWN_REDUCTION_C").unwrap_or(0.05);
        ctx.reduce_slot_cd(AbilitySlot::A, ra * 6.0);
        ctx.reduce_slot_cd(AbilitySlot::B, rb * 6.0);
        ctx.reduce_slot_cd(AbilitySlot::C, rc * 60.0);
    }
    (0.0, DamageSchool::Weapon)
}

fn koshka_on_ability_damage(ctx: &mut HeroKitContext<'_, '_>, _target: usize, _dmg: f32) {
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 0.75, 3.0);
}

fn koshka_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.reset_attack_cd();
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        let dmg = ctx.dmg(
            "Ability__Koshka__A",
            rank,
            0,
            [10.0, 40.0, 70.0, 100.0, 160.0],
            (0.8, 1.0, 0.0),
        ) * ctx.talent_dmg_mult(slot);
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    Ok(true)
}

fn koshka_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.reset_attack_cd();
    let (dmg, per_hit, emp_dmg) = {
        let v = ctx.vars("Ability__Koshka__B", rank);
        (
            v.dmg_cp(0, [60.0, 100.0, 140.0, 180.0, 260.0], 0.8) * ctx.talent_dmg_mult(slot),
            v.var_cp("BARRIER_PER_HIT", [25.0, 45.0, 65.0, 85.0, 125.0], 0.3),
            v.dmg(1, [40.0, 70.0, 100.0, 130.0, 190.0], 1.5, 0.3, 0.0) * ctx.talent_dmg_mult(slot),
        )
    };
    let mut hero_hits = 0u8;
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 3.9, false) {
        if ctx.room.entities[j].kind == Kind::Hero {
            hero_hits += 1;
        }
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    if hero_hits > 0 {
        let max_hp_bar = ctx
            .talent_mod("MAX_HEALTH_TO_BARRIER")
            .map_or(0.0, |p| ctx.room.entities.max_hp(ctx.caster) * p);
        ctx.grant_barrier(
            ctx.caster,
            per_hit * f32::from(hero_hits) + max_hp_bar,
            2.0,
            None,
        );
    }
    ctx.empower_next_attacks(2, emp_dmg, true, 0.0, 0.0, 0.0, 0.0, 4.0);
    Ok(true)
}

fn koshka_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let tj = ctx.resolve_target_idx(target).ok_or("target required")?;
    let dest = ctx.room.entities.position(tj);
    ctx.move_self(dest);
    let tid = ctx.room.entities[tj].id;
    let total_dmg = ctx.dmg3_cp("Ability__Koshka__C", rank, 0, [350.0, 575.0, 800.0], 1.2)
        * ctx.talent_dmg_mult(slot);
    let dur = 2.2;
    if ctx.talent_special() == TalentSpecial::KoshkaUltAoEStun {
        let rad = ctx.talent_mod("RADIUS").unwrap_or(3.0);
        for ej in ctx.enemies_in_radius(dest, rad, true) {
            ctx.apply_stun(ej, dur);
        }
    } else {
        ctx.apply_stun(tj, dur);
    }
    ctx.room
        .entities
        .set_order(ctx.caster, crate::Command::Stop);
    ctx.spawn_effect(
        KitEffectKind::channel_beam(
            2,
            tid,
            (4, ctx.tick, ctx.tick + seconds_to_ticks(dur)),
            (6.0, 1.5),
            total_dmg / dur,
            DamageSchool::Crystal,
        )
        .with_beam_opts(0.0, true, true, false, 0.0, 1.0),
        dest,
        dest,
    );
    Ok(true)
}

pub(super) static KOSHKA: HeroKitSpec = HeroKitSpec::new(
    T::Koshka,
    HeroicPerkSpec::new("Bloodrush")
        .on_attack(koshka_on_basic_attack)
        .on_ability_dmg(koshka_on_ability_damage),
    slot(T::Koshka, S::A, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_exec(koshka_a_cast),
    slot(T::Koshka, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(3.9))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 40.0, 50.0, 60.0, 70.0],
        ))
        .with_exec(koshka_b_cast),
    slot(T::Koshka, S::C, CastTargeting::TargetEnemy)
        .with_range(ValueSpec::var3("Range", [6.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [120.0, 150.0, 180.0]))
        .with_exec(koshka_c_cast),
);

// ============================================================================
// 34. Miho (tid=919)
// ============================================================================

fn miho_apply_keen_eye(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize, stacks: u8) {
    if target_idx >= ctx.room.entities.len() || ctx.room.entities.hp(target_idx) <= 0.0 {
        return;
    }
    let total = ctx.add_mark(target_idx, marks::KEEN_EYE, stacks, 3, 5.0);
    if total >= 3 {
        ctx.consume_mark(target_idx, marks::KEEN_EYE);
        let lvl = f32::from(ctx.room.entities.level(ctx.caster));
        if ctx.talent_special() != TalentSpecial::MihoTrueBurstNoUnguarded {
            ctx.apply_stun(target_idx, 0.6);
            ctx.add_mark(target_idx, marks::UNGUARDED, 1, 1, 2.5);
        }
        ctx.deal_damage(
            target_idx,
            45.0 + lvl * 12.0,
            DamageSchool::True,
            0.0,
            false,
        );
        ctx.grant_barrier(ctx.caster, 70.0 + lvl * 15.0, 2.5, None);
        if ctx.room.entities.ability_ranks(ctx.caster)[0] >= 5 {
            ctx.reset_slot_cd(AbilitySlot::A);
        }
    }
}

fn miho_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.add_resource(5.0);
    miho_apply_keen_eye(ctx, target_idx, 1);
    (0.0, DamageSchool::Weapon)
}

fn miho_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (range, dmg) = {
        let v = ctx.vars("Ability__Miho__A", rank);
        (
            v.var("Range", [9.0; 5]),
            v.dmg(0, [30.0, 50.0, 70.0, 90.0, 130.0], 0.0, 0.0, 1.0) * ctx.talent_dmg_mult(slot),
        )
    };
    let origin = ctx.caster_pos();
    let goal = ctx.resolve_target_pos(target, range);
    ctx.move_self(goal);
    for j in ctx.enemies_in_radius(super::lerp_pos(origin, goal, 0.5), 5.0, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, true);
        miho_apply_keen_eye(ctx, j, 1);
    }
    Ok(true)
}

fn miho_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (dur, range, dmg) = {
        let v = ctx.vars("Ability__Miho__B", rank);
        (
            v.var("TIMEOUT_WINDOW", [1.5; 5]),
            v.var("RANGE", [9.0; 5]),
            v.dmg(0, [35.0, 70.0, 105.0, 140.0, 210.0], 0.9, 0.45, 0.0) * ctx.talent_dmg_mult(slot),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::DamageReduction, 0.25, dur);
    ctx.open_recast(AbilitySlot::B, 1, 0, dur);
    let goal = ctx.resolve_target_pos(target, range);
    for j in ctx.enemies_in_radius(goal, 2.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        miho_apply_keen_eye(ctx, j, 1);
    }
    Ok(true)
}

fn miho_b_slash(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.clear_recast(AbilitySlot::B);
    let v = ctx.vars("Ability__Miho__B_Slash", rank);
    let range = v.var("RANGE", [9.0; 5]);
    let dmg =
        v.dmg(0, [100.0, 145.0, 190.0, 235.0, 325.0], 0.85, 0.5, 0.0) * ctx.talent_dmg_mult(slot);
    let goal = ctx.resolve_target_pos(target, range);
    ctx.move_self(goal);
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 3.0, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        miho_apply_keen_eye(ctx, j, 1);
    }
    Ok(true)
}

fn miho_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Miho__C", rank);
    let range = v.var3("RANGE", [25.0; 3]);
    let spd = v.var3("PROJECTILE_SPEED", [18.0; 3]);
    let dmg = v.dmg3_cp(0, [300.0, 450.0, 600.0], 1.1);
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            spd / TICK_HZ as f32,
            1.8,
            dmg,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_minion_mult(0.65)
        .with_mark(marks::KEEN_EYE, 3, TICK_HZ * 5)
        .with_destroys_projectiles(),
        origin,
        end,
    );
    if ctx.talent_special() == TalentSpecial::MihoUltHealsAllies {
        let pct = ctx.talent_mod("HEAL_PERCENT_MAX_HEALTH").unwrap_or(0.2);
        for a in ctx.allies_in_radius(origin, 8.0, true, true) {
            let amt = ctx.room.entities.max_hp(a) * pct * ctx.talent_heal_mult(slot);
            ctx.heal_unit(a, amt);
        }
    }
    Ok(true)
}

static MIHO_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::B2,
    sub("Ability__Miho__B_Slash", CastTargeting::Directional)
        .with_cd(ValueSpec::zero())
        .with_exec(miho_b_slash),
)];

pub(super) static MIHO: HeroKitSpec = HeroKitSpec::new(
    T::Miho,
    HeroicPerkSpec::new("Perk__Miho").on_attack(miho_perk_attack),
    slot(T::Miho, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::var("Range", [9.0; 5]))
        .with_exec(miho_a_cast),
    slot(T::Miho, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var("RANGE", [9.0; 5]))
        .with_cost(ValueSpec::var("FOCUS_COST", [25.0; 5]))
        .with_exec(miho_b_cast),
    slot(T::Miho, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.25))
        .with_range(ValueSpec::var3("RANGE", [25.0; 3]))
        .with_cost(ValueSpec::var3("FOCUS_COST", [35.0; 3]))
        .with_exec(miho_c_cast),
)
.with_resource(ResourceKind::Focus, 100.0, 100.0, 8.0)
.with_variants(MIHO_VARIANTS);

// ============================================================================
// 39. Reza (tid=403)
// ============================================================================

fn reza_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let mut bonus = 0.0;
    if ctx.consume_mark(target_idx, marks::FIRESTARTER) > 0 {
        let lvl = f32::from(ctx.room.entities.level(ctx.caster));
        bonus += 40.0 + lvl * 8.0 + ctx.eval_inputs().cp * 0.7;
    }
    if ctx.kit().is_some_and(|k| ctx.tick < k.timers[1]) {
        ctx.add_mark(target_idx, marks::FIRESTARTER, 1, 1, 5.0);
        bonus += 30.0 + ctx.eval_inputs().cp * 0.35;
    }
    (bonus, DamageSchool::Crystal)
}

fn reza_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let origin = ctx.caster_pos();
    let dest = ctx.resolve_target_pos(target, 6.0);
    ctx.move_self(dest);
    let (dmg, emp, emp_dur) = {
        let v = ctx.vars("Ability__Reza__B", rank);
        (
            v.dmg_cp(0, [80.0, 110.0, 140.0, 170.0, 200.0], 0.4) * ctx.talent_dmg_mult(slot),
            v.var_cp("EMPOWERED_DAMAGE", [20.0, 40.0, 60.0, 80.0, 100.0], 0.2),
            v.var("EMPOWERED_DURATION", [3.0; 5]),
        )
    };
    let apply_fs = ctx.talent_special() == TalentSpecial::RezaDashAppliesFirestarter;
    for j in ctx.enemies_in_radius(super::lerp_pos(origin, dest, 0.5), 3.0, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        if apply_fs {
            ctx.add_mark(j, marks::FIRESTARTER, 1, 1, 5.0);
        }
    }
    ctx.empower_next_attacks(1, emp, true, 0.0, 0.0, 0.0, 0.0, emp_dur);
    if ctx.talent_special() == TalentSpecial::RezaDashBarrier {
        let b = ctx.room.entities.max_hp(ctx.caster)
            * ctx.talent_mod("BARRIER_MODIFIER").unwrap_or(0.08)
            * ctx.talent_barrier_mult(slot);
        ctx.grant_barrier(ctx.caster, b, 2.5, None);
    }
    Ok(true)
}

fn reza_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dest = ctx.resolve_target_pos(target, 7.5);
    ctx.set_untargetable(ctx.caster, 0.6);
    ctx.move_self(dest);
    let v = ctx.vars("Ability__Reza__C", rank);
    let rad = v.var3("RADIUS", [5.0; 3]);
    let dmg = v.dmg3_cp(0, [200.0, 300.0, 400.0], 0.8) * ctx.talent_dmg_mult(slot);
    let fort = v.var_cp("FORTIFIED_HEALTH", [50.0, 100.0, 150.0, 150.0, 150.0], 1.5);
    let mut dur = v.var3("DURATION", [6.0; 3]);
    if ctx.talent_special() == TalentSpecial::RezaUltAttackSpeedDuration {
        dur += ctx.talent_mod("BONUS_DURATION").unwrap_or(2.0);
        if let Some(aspd) = ctx.talent_mod("PASSIVE_ATTACK_SPEED") {
            ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, dur);
        }
    }
    ctx.grant_fortified(ctx.caster, fort, dur);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.0, dur);
    ctx.kit_or_insert().timers[1] = ctx.tick + seconds_to_ticks(dur);
    for j in ctx.enemies_in_radius(ctx.caster_pos(), rad, false) {
        let bonus = if ctx.consume_mark(j, marks::FIRESTARTER) > 0 {
            60.0 + ctx.eval_inputs().cp * 0.4
        } else {
            0.0
        };
        ctx.deal_damage(j, dmg + bonus, DamageSchool::Crystal, 0.0, false);
        ctx.add_mark(j, marks::FIRESTARTER, 1, 1, 5.0);
    }
    Ok(true)
}

const REZA_A_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::dmg_cp(0, [60.0, 95.0, 130.0, 165.0, 200.0], 0.5),
    DamageKind::Crystal,
    ValueSpec::var("RANGE", [7.5, 7.5, 7.5, 7.5, 9.5]),
    ValueSpec::var("SHOT_SPEED", [15.0; 5]),
    ValueSpec::var("SHOT_RADIUS", [1.0; 5]),
)
.with_minion_mult(0.75)
.with_mark(MarkKind::Custom(marks::FIRESTARTER), 1, 5.0)];

pub(super) static REZA: HeroKitSpec = HeroKitSpec::new(
    T::Reza,
    HeroicPerkSpec::new("Perk__Reza").on_attack(reza_perk_attack),
    slot(T::Reza, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("STARTUP_DELAY", [0.2; 5]))
        .with_range(ValueSpec::var("RANGE", [7.5, 7.5, 7.5, 7.5, 9.5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(REZA_A_EFFECTS),
    slot(T::Reza, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::var("DASH_STARTUP_DELAY", [0.1; 5]))
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 75.0, 90.0, 105.0, 120.0],
        ))
        .with_charges(
            ValueSpec::constant(2.0),
            ValueSpec::var("COOLDOWN2", [0.5, 0.5, 0.5, 0.5, 0.2]),
        )
        .with_exec(reza_b_cast),
    slot(T::Reza, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var3("TELEPORT_START_DELAY", [0.2; 3]))
        .with_range(ValueSpec::constant(7.5))
        .with_cost(ValueSpec::var3("ENERGY COST", [150.0, 175.0, 200.0]))
        .with_exec(reza_c_cast),
);

// ============================================================================
// 40. Ringo (tid=243)
// ============================================================================

fn ringo_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    if ctx.talent_special() == TalentSpecial::RingoSplitShotB {
        let b_active = ctx.room.entities.status(ctx.caster).haste_until > ctx.tick
            || ctx.kit().is_some_and(|k| {
                k.buffs
                    .iter()
                    .any(|b| b.stat == BuffStatKind::AttackSpeed && ctx.tick < b.until)
            });
        if b_active {
            let search_r = ctx.talent_mod("SEARCH_RANGE").unwrap_or(4.0);
            let mult = ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.875);
            let tpos = ctx.room.entities.position(target_idx);
            if let Some(sec) = ctx
                .enemies_in_radius(tpos, search_r, false)
                .into_iter()
                .find(|&j| j != target_idx)
            {
                ctx.deal_damage(sec, base_damage * mult, DamageSchool::Weapon, 0.0, false);
            }
        }
    }
    (0.0, DamageSchool::Weapon)
}

fn ringo_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let Some(tj) = ctx.resolve_target_idx(target) else {
        return Err("target required");
    };
    let mult = ctx.talent_dmg_mult(slot);
    let v = ctx.vars("Ability__Ringo__C", rank);
    let impact = v.dmg3_cp(0, [250.0, 400.0, 550.0], 0.75) * mult;
    let burn_tick = v.dmg3_cp(1, [55.0, 90.0, 125.0], 0.4) * mult;
    let splash_r = v.var3("ImpactSplashRadius", [3.5; 3]);
    let burn_dur = v.var3("Burn_Duration", [4.0; 3]);
    let pos = ctx.room.entities.position(tj);
    // Official Hellfire Brew: 100% shield-piercing impact + 100% splash + unmitigated burn.
    ctx.deal_damage(tj, impact, DamageSchool::Crystal, 1.0, false);
    spawn_single_hit_dot(ctx, slot, tj, burn_tick, DamageSchool::True, burn_dur, 1.0);
    for oj in ctx.enemies_in_radius(pos, splash_r, false) {
        if oj != tj {
            ctx.deal_damage(oj, impact, DamageSchool::Crystal, 1.0, false);
            spawn_single_hit_dot(ctx, slot, oj, burn_tick, DamageSchool::True, burn_dur, 1.0);
        }
    }
    if ctx.talent_special() == TalentSpecial::RingoSpikedBrewBounce {
        let bounce_r = ctx.talent_mod("BOUNCE_RANGE").unwrap_or(8.0);
        if let Some(next_j) = ctx
            .enemies_in_radius(pos, bounce_r, true)
            .into_iter()
            .find(|&x| x != tj)
        {
            ctx.deal_damage(next_j, impact * 0.7, DamageSchool::Crystal, 0.0, false);
        }
    }
    Ok(true)
}

const RINGO_A_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::targeted_strike(
    ValueSpec::dmg_cp(0, [80.0, 125.0, 170.0, 215.0, 350.0], 1.25),
    DamageKind::Crystal,
)
.with_slow(
    ValueSpec::var("SlowStrength", [0.3, 0.35, 0.4, 0.45, 0.5]),
    ValueSpec::var("SlowDuration", [1.5, 1.5, 1.5, 1.5, 2.5]),
)];

const RINGO_B_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::self_buff(
        BuffStatKind::AttackSpeed,
        ValueSpec::var("BonusASPDStrength", [0.3, 0.4, 0.5, 0.6, 0.8]),
        ValueSpec::var("SpeedBuffDuration", [4.0; 5]),
    )
    .with_resets_attack(),
    PrimitiveEffect::self_buff(
        BuffStatKind::MoveSpeedFlat,
        ValueSpec::var("BonusMSPDStrength", [0.5, 0.5, 0.5, 0.5, 0.8]),
        ValueSpec::var("SpeedBuffDuration", [4.0; 5]),
    ),
];

pub(super) static RINGO: HeroKitSpec = HeroKitSpec::new(
    T::Ringo,
    HeroicPerkSpec::new("Perk__Ringo").on_attack(ringo_perk_attack),
    slot(T::Ringo, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(RINGO_A_EFFECTS),
    slot(T::Ringo, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.05))
        .with_range(ValueSpec::constant(1.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(RINGO_B_EFFECTS),
    slot(T::Ringo, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(1.1))
        .with_range(ValueSpec::var3("Range", [13.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 115.0, 130.0]))
        .with_exec(ringo_c_cast),
);

// ============================================================================
// 44. SAW (tid=250)
// ============================================================================

fn saw_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    let stacks = ctx.add_mark(ctx.caster, marks::SPIN_UP, 1, 12, 3.5);
    ctx.add_buff(
        ctx.caster,
        BuffStatKind::AttackSpeed,
        0.08 * f32::from(stacks),
        3.5,
    );
    let ms_delta = if ctx.talent_special() == TalentSpecial::SawSpinUpSpeedNotSlow {
        ctx.talent_mod("SPEED_BOOST_PER_STACK").unwrap_or(0.05) * f32::from(stacks)
    } else {
        -0.05 * f32::from(stacks)
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms_delta, 3.5);

    if ctx.talent_special() == TalentSpecial::SawPiercingBasics {
        let dmg_mod = ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.9);
        let origin = ctx.caster_pos();
        let (dx, dy) = unit_dir(origin, ctx.room.entities.position(target_idx));
        let pierce_range = ctx.room.entities[ctx.caster].stats.range
            + ctx.room.kit_bonus_stats(ctx.caster).attack_range
            + 2.0;
        let ray_end = clamp_pos(Position {
            x: origin.x + dx * pierce_range,
            y: origin.y + dy * pierce_range,
        });
        let caster_team = ctx.caster_team();
        let pierced: Vec<usize> = (0..ctx.room.entities.len())
            .filter(|&j| {
                let e = &ctx.room.entities[j];
                j != target_idx
                    && e.team != caster_team
                    && ctx.room.entities.hp(j) > 0.0
                    && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                    && crate::combat::line_distance(ctx.room.entities.position(j), origin, ray_end)
                        <= 1.2
            })
            .collect();
        for pj in pierced {
            ctx.deal_damage(pj, base_damage * dmg_mod, DamageSchool::Weapon, 0.0, false);
        }
    }
    let mut bonus = 0.0;
    let mut school = DamageSchool::Weapon;
    if ctx.kit().is_some_and(|k| k.counters[2] > 0) {
        if let Some(k) = ctx.kit_mut() {
            k.counters[2] -= 1;
        }
        let rank_c = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
        bonus += ctx.dmg3(
            "Ability__SAW__C",
            rank_c,
            0,
            [250.0, 275.0, 300.0],
            (1.5, 1.0, 0.0),
        ) * ctx.talent_dmg_mult(AbilitySlot::C);
        school = DamageSchool::Crystal;
        let tpos = ctx.room.entities.position(target_idx);
        for oj in ctx.enemies_in_radius(tpos, 3.0, false) {
            if oj != target_idx {
                ctx.deal_damage(oj, bonus * 0.6, DamageSchool::Crystal, 0.0, false);
            }
        }
    }
    (bonus, school)
}

fn saw_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (dur, ms, shank_dmg) = {
        let v = ctx.vars("Ability__SAW__A", rank);
        (
            v.var("AttackOverrideDuration", [2.2; 5]),
            v.var("SpeedBoostStrength", [2.0; 5]),
            v.dmg(0, [80.0, 135.0, 190.0, 245.0, 300.0], 2.8, 0.0, 1.0) * ctx.talent_dmg_mult(slot),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur);
    ctx.empower_next_attacks(1, shank_dmg, false, 0.0, 0.0, 0.0, 0.0, dur);
    if ctx.talent_special() == TalentSpecial::SawRoadieGrantsSpinUpAndCdr {
        let stacks = ctx
            .talent_mod("STACKS")
            .unwrap_or(6.0)
            .round()
            .clamp(1.0, 12.0) as u8;
        ctx.add_mark(ctx.caster, marks::SPIN_UP, stacks, 12, 4.0);
    } else {
        ctx.consume_mark(ctx.caster, marks::SPIN_UP);
    }
    Ok(true)
}

fn saw_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let shells = ctx
        .var3("Ability__SAW__C", rank, "CHARGES", [3.0, 4.0, 5.0])
        .round()
        .max(1.0) as u32;
    ctx.kit_or_insert().counters[2] = shells;
    ctx.reset_attack_cd();
    Ok(true)
}

const SAW_B_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::channel_beam(
        ValueSpec::var("Channel_Duration", [2.0; 5]),
        3.0,
        ValueSpec::constant(10.5),
        1.8,
        ValueSpec::var_cp(
            "DAMAGE_PER_SECOND",
            [140.0, 175.0, 210.0, 245.0, 315.0],
            2.2,
        ),
        DamageKind::Crystal,
    )
    .with_slow(
        ValueSpec::var("SlowStrength", [0.25, 0.3, 0.35, 0.4, 0.6]),
        ValueSpec::zero(),
    )
    .with_beam_opts(true, false, false, ValueSpec::zero(), 0.25)
    .with_minion_mult(0.5),
    PrimitiveEffect::mark(MarkKind::Custom(marks::SPIN_UP), true, 12, 12, 4.5),
];

pub(super) static SAW: HeroKitSpec = HeroKitSpec::new(
    T::Saw,
    HeroicPerkSpec::new("Perk__SAW").on_attack(saw_perk_attack),
    slot(T::Saw, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(2.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(saw_a_cast),
    slot(T::Saw, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::constant(10.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_effects(SAW_B_EFFECTS),
    slot(T::Saw, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var3("RANGE", [9.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [40.0; 3]))
        .with_exec(saw_c_cast),
);

// ============================================================================
// 46. Silvernail (tid=432)
// ============================================================================

fn point_to_seg_distance(p: Position, a: Position, b: Position) -> f32 {
    let (abx, aby) = (b.x - a.x, b.y - a.y);
    let len2 = abx * abx + aby * aby;
    if len2 <= 0.0001 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    p.dist(Position {
        x: a.x + abx * t,
        y: a.y + aby * t,
    })
}

fn silvernail_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let cd_sec = (3.5 / (1.0 + ctx.eval_inputs().bonus_as.max(0.0))).max(1.1);
    let ready = ctx.mark_stacks(ctx.caster, marks::DOUBLE_SHOT_READY) > 0;
    let trigger = {
        let k = ctx.kit_or_insert();
        if k.counters[0] == 0 {
            k.counters[0] = seconds_to_ticks(cd_sec) as u32;
            true
        } else {
            if !ready {
                k.counters[0] = k.counters[0].saturating_sub(1);
            }
            false
        }
    };
    if trigger {
        ctx.add_mark(ctx.caster, marks::DOUBLE_SHOT_READY, 1, 1, 8.0);
    }
}

fn silvernail_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.consume_mark(ctx.caster, marks::DOUBLE_SHOT_READY) > 0 {
        let cd_sec = (3.5 / (1.0 + ctx.eval_inputs().bonus_as.max(0.0))).max(1.1);
        ctx.kit_or_insert().counters[0] = seconds_to_ticks(cd_sec) as u32;
        let c_rank = ctx.room.entities.ability_ranks(ctx.caster)[2];
        let c_mult = if c_rank > 0 {
            ctx.var3(
                "Ability__Silvernail__C",
                c_rank,
                "PERK_ATTACK_DAMAGE_BONUS",
                [0.2, 0.3, 0.4],
            )
        } else {
            0.0
        };
        let extra = if ctx.talent_special() == TalentSpecial::SilvernailExtraBoltAndCRange {
            0.4
        } else {
            0.0
        };
        (
            ctx.eval_inputs().wp * (0.65 + c_mult + extra),
            DamageSchool::Weapon,
        )
    } else {
        (0.0, DamageSchool::Weapon)
    }
}

fn silvernail_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Silvernail__A", rank);
    let range = v.var("RANGE", [8.5; 5]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let span = v.var("TRIPWIRE_ACTIVE_RANGE", [8.0; 5]);
    let dur = v.var("TRIPWIRE_DURATION", [4.0, 4.5, 5.0, 5.5, 7.0])
        * (1.0 + ctx.talent_mod("DURATION_MODIFIER").unwrap_or(0.0));
    let arm = v.var("TRIPWIRE_ARM_TIME", [0.4; 5]);
    let dmg = v.dmg_cp(0, [80.0, 120.0, 160.0, 200.0, 240.0], 1.2) * ctx.talent_dmg_mult(slot);
    let slow = v.var("TRIPWIRE_SLOW_STRENGTH", [0.4; 5]);
    let triangle = ctx.talent_special() == TalentSpecial::SilvernailTripwireTriangle;
    let max_barriers = if triangle { 4 } else { 3 };

    let existing_handles = ctx.owned_effect_handles(|eff| {
        matches!(
            eff.kind,
            KitEffectKind::SegmentBarrier {
                is_ring_arena: false,
                ..
            }
        )
    });
    if existing_handles.len() >= max_barriers {
        let excess = existing_handles.len() + 1 - max_barriers;
        for eh in existing_handles.iter().take(excess) {
            ctx.room.entities.remove_spell_handle::<KitEffect>(*eh);
        }
    }
    let existing_count = ctx
        .owned_effect_handles(|eff| {
            matches!(
                eff.kind,
                KitEffectKind::SegmentBarrier {
                    is_ring_arena: false,
                    ..
                }
            )
        })
        .len();
    let owner_id = ctx.caster_id();
    let center = ctx.resolve_target_pos(target, range);
    let first_stake = ctx
        .room
        .entities
        .spells::<KitEffect>()
        .find(|eff| {
            eff.owner_id == owner_id
                && matches!(
                    eff.kind,
                    KitEffectKind::SegmentBarrier {
                        is_ring_arena: false,
                        ..
                    }
                )
        })
        .map(|eff| eff.position)
        .filter(|p| p.dist(center) <= span * 2.0);

    let eff = PrimitiveEffect::segment_barrier(
        ValueSpec::constant(span),
        ValueSpec::constant(dur),
        ValueSpec::constant(arm),
        ValueSpec::constant(dmg),
        DamageKind::Crystal,
    )
    .with_cc(
        ValueSpec::zero(),
        ValueSpec::zero(),
        ValueSpec::constant(1.5),
    )
    .with_slow(ValueSpec::constant(slow), ValueSpec::zero())
    .with_barrier_opts(max_barriers as u8, false);
    ctx.exec_primitives("Ability__Silvernail__A", slot, rank, target, &[eff]);

    if triangle
        && existing_count >= 2
        && let Some(closing_start) = first_stake
    {
        ctx.spawn_effect(
            KitEffectKind::segment_barrier(
                slot.idx() as u8,
                closing_start,
                span,
                dmg,
                DamageSchool::Crystal,
                (
                    ctx.tick + seconds_to_ticks(arm),
                    ctx.tick,
                    ctx.tick + seconds_to_ticks(dur),
                ),
            )
            .with_cc(0, 0, seconds_to_ticks(1.5))
            .with_slow(slow, 0),
            center,
            closing_start,
        );
    }
    Ok(true)
}

fn silvernail_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Silvernail__B", rank);
    let range = v.var("RANGE", [9.0, 9.0, 9.0, 9.0, 11.0]);
    let radius = v.var("IMPACT_RADIUS", [3.0; 5]);
    let dur = v.var("DAMAGE_DURATION", [4.0; 5]);
    let burst = v.dmg_cp(0, [50.0, 90.0, 130.0, 170.0, 250.0], 1.0) * ctx.talent_dmg_mult(slot);
    let dot_tick = v.dmg_cp(1, [5.0, 10.0, 15.0, 20.0, 30.0], 0.2) * ctx.talent_dmg_mult(slot);
    ctx.add_buff(
        ctx.caster,
        BuffStatKind::MoveSpeedFlat,
        v.var("BONUS_MSPD_STRENGTH", [1.0; 5]),
        v.var("BONUS_MSPD_DURATION", [1.2; 5]),
    );

    let center = ctx.resolve_target_pos(target, range);
    let (dx, dy) = unit_dir(ctx.caster_pos(), center);
    let (px, py) = (-dy, dx);
    let centers = if ctx.talent_special() == TalentSpecial::SilvernailThreeFlasks {
        vec![
            center,
            clamp_pos(Position {
                x: center.x + px * 2.4,
                y: center.y + py * 2.4,
            }),
            clamp_pos(Position {
                x: center.x - px * 2.4,
                y: center.y - py * 2.4,
            }),
        ]
    } else {
        vec![center]
    };
    for c in centers {
        for j in ctx.enemies_in_radius(c, radius, false) {
            ctx.deal_damage(j, burst, DamageSchool::Crystal, 0.0, false);
        }
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                radius,
                TICK_HZ / 2,
                ctx.tick + TICK_HZ / 2,
                ctx.tick + seconds_to_ticks(dur),
                dot_tick * 0.5,
                DamageSchool::Crystal,
            )
            .with_zone_opts(46, 0.0, 0.0, false, (0.0, 0.0))
            .with_minion_mult(0.7),
            c,
            c,
        );
    }
    Ok(true)
}

fn silvernail_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Silvernail__C", rank);
    let range = v.var3("RANGE", [9.0; 3]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let origin = ctx.caster_pos();
    let (dx, dy) = unit_dir(origin, ctx.resolve_target_pos(target, range));
    let dmg = v.dmg3(0, [120.0, 180.0, 240.0], 1.2, 0.75, 0.0) * ctx.talent_dmg_mult(slot);
    let wall_dmg = v.dmg3_cp(1, [60.0, 90.0, 120.0], 1.2) * ctx.talent_dmg_mult(slot);
    let stun = v.var3("STUN_DURATION", [0.6, 0.8, 1.0]);
    let kb_dist = v.var3("MINIMUM_KNOCKBACK", [2.2; 3]).max(3.5);

    let caster_team = ctx.caster_team();
    let best_target = (0..ctx.room.entities.len())
        .filter(|&j| ctx.room.entities[j].team != caster_team && ctx.room.entities.hp(j) > 0.0)
        .filter_map(|j| {
            let pos = ctx.room.entities.position(j);
            let (vx, vy) = (pos.x - origin.x, pos.y - origin.y);
            let proj = vx * dx + vy * dy;
            ((0.0..=range).contains(&proj) && (vx * dy - vy * dx).abs() <= 1.2).then_some((j, proj))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(j, _)| j);

    if let Some(j) = best_target {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        let hit_wall = ctx.knockback(j, origin, kb_dist, stun);
        let new_pos = ctx.room.entities.position(j);
        let owner_id = ctx.caster_id();
        let hit_tripwire = ctx.room.entities.spells::<KitEffect>().any(|eff| {
            eff.owner_id == owner_id
                && matches!(
                    eff.kind,
                    KitEffectKind::SegmentBarrier { end_pos, is_ring_arena: false, .. }
                        if point_to_seg_distance(new_pos, eff.position, end_pos) <= 1.35
                )
        });
        if hit_wall || hit_tripwire {
            ctx.deal_damage(j, wall_dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_stun(j, stun);
        }
    }
    Ok(true)
}

pub(super) static SILVERNAIL: HeroKitSpec = HeroKitSpec::new(
    T::Silvernail,
    HeroicPerkSpec::new("Perk__Silvernail")
        .on_tick(silvernail_perk_tick)
        .on_attack(silvernail_perk_attack),
    slot(T::Silvernail, S::A, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("RANGE", [8.5; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_charges(
            ValueSpec::var("CHARGES", [2.0; 5]),
            ValueSpec::constant(0.5),
        )
        .with_exec(silvernail_a_cast),
    slot(T::Silvernail, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var("RANGE", [9.0, 9.0, 9.0, 9.0, 11.0]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(silvernail_b_cast),
    slot(T::Silvernail, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::var3("RANGE", [9.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [60.0, 70.0, 80.0]))
        .with_exec(silvernail_c_cast),
);

// ============================================================================
// 49. Sayoc / Taka (tid=256)
// ============================================================================

fn taka_add_ki(ctx: &mut HeroKitContext<'_, '_>, amount: u8) {
    let stacks = ctx.add_mark(ctx.caster, marks::KI, amount, 5, 6.0);
    if stacks > 0 {
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::MoveSpeedFlat,
            0.35 * f32::from(stacks),
            4.0,
        );
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::CooldownReduction,
            0.08 * f32::from(stacks),
            4.0,
        );
    }
}

fn taka_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let cd = (5.0 - f32::from(ctx.mark_stacks(ctx.caster, marks::KI)) * 0.6).max(1.4);
    let k = ctx.kit_or_insert();
    if k.counters[0] > 0 {
        k.counters[0] = k.counters[0].saturating_sub(1);
    } else if k.counters[1] == 0 {
        k.counters[1] = 1;
        k.counters[0] = seconds_to_ticks(cd) as u32;
    }
}

fn taka_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _t: usize,
    _r: f32,
    _c: bool,
) -> (f32, DamageSchool) {
    taka_add_ki(ctx, 1);
    if ctx.kit().is_some_and(|k| k.counters[1] > 0) {
        if let Some(k) = ctx.kit_mut() {
            k.counters[1] = 0;
        }
        let bonus = ctx.eval_inputs().wp * 0.45 + 18.0;
        ctx.heal_unit(ctx.caster, (ctx.eval_inputs().wp + bonus) * 0.35);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.5, 1.5);
        (bonus, DamageSchool::Weapon)
    } else {
        (0.0, DamageSchool::Weapon)
    }
}

fn taka_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (dodge, range, dmg) = {
        let v = ctx.vars("Ability__Taka__A", rank);
        (
            v.var("DodgeDuration", [0.6; 5]),
            v.var("Range", [3.5; 5]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0),
            v.dmg_cp(0, [80.0, 120.0, 160.0, 200.0, 240.0], 1.4) * ctx.talent_dmg_mult(slot),
        )
    };
    ctx.set_untargetable(ctx.caster, dodge);
    if let Some(j) = ctx.resolve_target_idx(target) {
        let tpos = ctx.room.entities.position(j);
        if tpos.dist(ctx.caster_pos()) <= range + 1.5 {
            let (dx, dy) = unit_dir(ctx.caster_pos(), tpos);
            ctx.move_self_forced(
                clamp_pos(Position {
                    x: tpos.x + dx * 1.5,
                    y: tpos.y + dy * 1.5,
                }),
                crate::ForcedMoveKind::Dash,
                20.0,
                1.5,
            );
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        }
    }
    taka_add_ki(ctx, 1);
    Ok(true)
}

fn taka_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let (dur, spd, grace) = {
        let v = ctx.vars("Ability__Taka__B", rank);
        (
            v.var("KakuDuration", [4.0, 4.5, 5.0, 5.5, 6.0])
                + if ctx.talent_special() == TalentSpecial::TakaKakuHealInvuln {
                    ctx.talent_mod("DURATION").unwrap_or(0.8)
                } else {
                    0.0
                },
            v.var("SpeedBoostStrength", [1.7, 1.8, 1.9, 2.0, 2.6]),
            v.var("Grace Period Duration", [0.7; 5]),
        )
    };
    ctx.set_stealth(
        ctx.caster,
        crate::StealthKind::TakaSmokeBomb,
        dur,
        spd,
        grace,
    );
    if ctx.talent_special() == TalentSpecial::TakaKakuHealInvuln {
        let heal =
            ctx.talent_mod("HEALING").unwrap_or(100.0) * ctx.talent_heal_mult(AbilitySlot::B);
        ctx.heal_unit(ctx.caster, heal);
        ctx.set_untargetable(ctx.caster, 0.8);
    }
    Ok(true)
}

fn taka_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Taka__C", rank);
    let stacks = v
        .var3("PerkStacksGranted", [1.0, 2.0, 3.0])
        .round()
        .max(1.0) as u8;
    let wound = v.var3("WOUND_DURATION", [3.0; 3]);
    let burst = v.dmg3(0, [250.0, 300.0, 350.0], 1.8, 1.0, 0.0) * ctx.talent_dmg_mult(slot);
    let dot_tick = ctx.dmg3_cp("Ability__Taka__C", rank, 1, [30.0, 35.0, 40.0], 0.85)
        * ctx.talent_dmg_mult(slot);
    if let Some(j) = ctx.resolve_target_idx(target) {
        let tpos = ctx.room.entities.position(j);
        ctx.move_self_forced(tpos, crate::ForcedMoveKind::Dash, 80.0, 0.0);
        ctx.deal_damage(j, burst, DamageSchool::Crystal, 0.0, true);
        ctx.apply_mortal_wound(j, wound);
        ctx.add_mark(j, marks::BLEED, 1, 1, 3.0);
        spawn_single_hit_dot(ctx, slot, j, dot_tick, DamageSchool::Crystal, 3.0, 1.0);
        if ctx.talent_special() == TalentSpecial::TakaUltChainsTargets {
            let max_extra = ctx.talent_mod("DASH_TARGETS").unwrap_or(3.0).round() as usize;
            let extras: Vec<usize> = ctx
                .enemies_in_radius(tpos, 6.0, false)
                .into_iter()
                .filter(|&k| k != j)
                .take(max_extra)
                .collect();
            for k_idx in extras {
                ctx.deal_damage(k_idx, burst * 0.65, DamageSchool::Crystal, 0.0, false);
                ctx.apply_mortal_wound(k_idx, wound);
                ctx.add_mark(k_idx, marks::BLEED, 1, 1, 3.0);
            }
        }
    }
    taka_add_ki(ctx, stacks);
    Ok(true)
}

pub(super) static TAKA: HeroKitSpec = HeroKitSpec::new(
    T::Sayoc,
    HeroicPerkSpec::new("Perk__Sayoc")
        .on_tick(taka_perk_tick)
        .on_attack(taka_perk_attack),
    slot(T::Sayoc, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.4))
        .with_range(ValueSpec::var("Range", [3.5; 5]))
        .with_cost(ValueSpec::var("Energy Cost", [55.0, 55.0, 55.0, 55.0, 0.0]))
        .with_exec(taka_a_cast),
    slot(T::Sayoc, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(4.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_exec(taka_b_cast),
    slot(T::Sayoc, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.5))
        .with_range(ValueSpec::var3("Range", [8.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [80.0, 100.0, 120.0]))
        .with_exec(taka_c_cast),
);

// ============================================================================
// 53. Vox (tid=258)
// ============================================================================

fn vox_resonance_bounce(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize) {
    if ctx.mark_stacks(target_idx, marks::RESONANCE) == 0 {
        return;
    }
    let b_rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    let bonus = if b_rank > 0 {
        ctx.var(
            "Ability__Vox__B",
            b_rank,
            "BounceBonusDamage",
            [15.0, 30.0, 45.0, 60.0, 90.0],
        )
    } else {
        0.0
    };
    let mult = if ctx.talent_special() == TalentSpecial::VoxExtraBounce {
        ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(1.0)
    } else {
        1.0
    };
    let bounce_dmg = (30.0 + ctx.eval_inputs().cp * 0.35 + bonus) * mult;
    let max_bounces = if ctx.talent_special() == TalentSpecial::VoxExtraBounce {
        3
    } else {
        2
    };
    let tpos = ctx.room.entities.position(target_idx);
    let others: Vec<usize> = ctx
        .enemies_in_radius(tpos, 5.5, false)
        .into_iter()
        .filter(|&j| j != target_idx)
        .take(max_bounces)
        .collect();
    for j in others {
        ctx.deal_damage(j, bounce_dmg, DamageSchool::Crystal, 0.0, false);
    }
}

fn vox_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    vox_resonance_bounce(ctx, target_idx);
    if ctx.talent_special() == TalentSpecial::VoxBasicAttackBarrier {
        let ratio = ctx.talent_mod("MAX_HEALTH_TO_BARRIER").unwrap_or(0.05);
        let dur = ctx.talent_mod("BARRIER_DURATION").unwrap_or(4.0);
        let bar = ctx.room.entities.max_hp(ctx.caster) * ratio;
        ctx.grant_barrier(ctx.caster, bar, dur, Some((bar * 2.0, 2)));
    }
    (10.0 + ctx.eval_inputs().cp * 0.25, DamageSchool::Crystal)
}

fn vox_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (dist, scale) = {
        let v = ctx.vars("Ability__Vox__A", rank);
        (
            v.var("Dash Distance", [3.8; 5]) + ctx.talent_mod("BONUS_DISTANCE").unwrap_or(0.0),
            v.var("Damage Scaling", [0.5, 0.6, 0.7, 0.8, 1.0]),
        )
    };
    let dest = ctx.resolve_target_pos(target, dist);
    ctx.move_self(dest);
    let shot_dmg = (ctx.eval_inputs().wp * scale + ctx.eval_inputs().cp * 0.35 + 15.0)
        * ctx.talent_dmg_mult(slot);
    let nearest = ctx
        .enemies_in_radius(dest, 7.0, false)
        .into_iter()
        .min_by(|&a, &b| {
            let ra = ctx.mark_stacks(a, marks::RESONANCE) > 0;
            let rb = ctx.mark_stacks(b, marks::RESONANCE) > 0;
            rb.cmp(&ra).then_with(|| {
                ctx.room
                    .entities
                    .position(a)
                    .dist(dest)
                    .total_cmp(&ctx.room.entities.position(b).dist(dest))
            })
        });
    if let Some(j) = nearest {
        for _ in 0..2 {
            ctx.deal_damage(j, shot_dmg, DamageSchool::Weapon, 0.0, true);
            vox_resonance_bounce(ctx, j);
        }
    }
    Ok(true)
}

fn vox_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Vox__B", rank);
    let rad = v.var("Pulse Max Range Radius", [10.0; 5]);
    let slow = v.var("SlowAtCenter", [0.15, 0.17, 0.19, 0.21, 0.25]);
    let sdur = v.var("Slow Duration", [1.2; 5]);
    for j in ctx.enemies_in_radius(ctx.caster_pos(), rad, false) {
        ctx.add_mark(j, marks::RESONANCE, 1, 1, 6.0);
        ctx.apply_slow(j, slow, sdur);
    }
    Ok(true)
}

fn vox_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (origin, (dx, dy), end) = ctx.aim_ray(target, 12.0);
    let v = ctx.vars("Ability__Vox__C", rank);
    let initial = v.dmg3_cp(0, [100.0, 175.0, 250.0], 0.6) * ctx.talent_dmg_mult(slot);
    let shockwave = v.var_cp("ShockwaveDamage", [200.0, 350.0, 500.0, 500.0, 500.0], 1.2)
        * ctx.talent_dmg_mult(slot);
    let silence = v.var3("Silence Duration", [0.6, 0.8, 1.0]);
    let delay = v.var3("Delay", [1.0; 3]);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            20.0 / TICK_HZ as f32,
            1.6,
            initial,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_cc(0, 0, seconds_to_ticks(silence))
        .with_minion_mult(0.7)
        .with_mark(marks::RESONANCE, 1, seconds_to_ticks(6.0)),
        origin,
        end,
    );
    let mid = clamp_pos(Position {
        x: origin.x + dx * 6.0,
        y: origin.y + dy * 6.0,
    });
    ctx.spawn_effect(
        KitEffectKind::delayed_blast(
            slot.idx() as u8,
            ctx.tick + seconds_to_ticks(delay),
            7.0,
            shockwave,
            DamageSchool::Crystal,
        )
        .with_minion_mult(0.7),
        mid,
        mid,
    );
    Ok(true)
}

pub(super) static VOX: HeroKitSpec = HeroKitSpec::new(
    T::Vox,
    HeroicPerkSpec::new("Perk__Vox").on_attack(vox_perk_attack),
    slot(T::Vox, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::var("Dash Distance", [3.8; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(vox_a_cast),
    slot(T::Vox, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("Pulse Max Range Radius", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(vox_b_cast),
    slot(T::Vox, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0; 3]))
        .with_exec(vox_c_cast),
);

// ============================================================================
// 56. Ylva (tid=436)
// ============================================================================

fn ylva_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if !ctx.tick.is_multiple_of(5) {
        return;
    }
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 12.0, true) {
        ctx.apply_reveal(j, 0.6);
    }
}

fn ylva_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Ylva__A", rank);
    let bonus = v.var_cp("BonusDamage", [80.0, 120.0, 160.0, 200.0, 240.0], 1.0)
        * ctx.talent_dmg_mult(slot);
    let stun = v.var("StunDuration", [1.0; 5]);
    if let Some(j) = ctx.resolve_target_idx(target) {
        let dest = ctx.room.entities.position(j);
        ctx.move_self(dest);
        ctx.deal_damage(
            j,
            bonus + ctx.eval_inputs().wp * 0.9,
            DamageSchool::Weapon,
            0.0,
            true,
        );
        ctx.apply_stun(j, stun);
    }
    Ok(true)
}

fn ylva_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (range, dmg, bdur, aspd, ms) = {
        let v = ctx.vars("Ability__Ylva__B", rank);
        (
            v.var("Range", [5.5, 5.5, 5.5, 5.5, 7.5]),
            v.dmg(0, [140.0, 190.0, 240.0, 290.0, 390.0], 1.75, 1.4, 0.0)
                * 0.75
                * ctx.talent_dmg_mult(slot),
            v.var("SpeedBuffDuration", [3.0; 5]),
            v.var("BonusAttackSpeed", [0.4, 0.45, 0.5, 0.55, 0.6]),
            v.var("BonusMoveSpeed", [1.5, 1.5, 1.5, 1.5, 2.0]),
        )
    };
    let origin = ctx.caster_pos();
    let dest = ctx.resolve_target_pos(target, range);
    if ctx.talent_special() == TalentSpecial::YlvaDropMineOnB {
        let c_rank = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
        let c_dmg = ctx.dmg3_cp("Ability__Ylva__C", c_rank, 0, [300.0, 450.0, 600.0], 1.5);
        ctx.spawn_effect(
            KitEffectKind::trap_zone(
                2,
                ctx.tick + seconds_to_ticks(1.2),
                ctx.tick + seconds_to_ticks(45.0),
                2.5,
                6.0,
                c_dmg,
                DamageSchool::Crystal,
            )
            .with_cc(0, seconds_to_ticks(1.6), 0)
            .with_reveal(1),
            origin,
            origin,
        );
    }
    ctx.move_self(dest);
    for j in ctx.enemies_in_radius(dest, 2.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
    }
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, bdur);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, bdur);
    Ok(true)
}

fn ylva_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let max_traps = if ctx.talent_special() == TalentSpecial::YlvaThreeBindingMines {
        ctx.talent_mod("TRAP_LIMIT").unwrap_or(3.0).round().max(1.0) as u8
    } else {
        1
    };
    let eff = PrimitiveEffect::trap_zone(
        ValueSpec::var3("ArmDuration", [2.0; 3]),
        ValueSpec::var3("TrapDuration", [60.0; 3]),
        ValueSpec::var3("TrapTriggerRadius", [2.5; 3]),
        ValueSpec::var3("ExplosionRadius", [6.0; 3]),
        ValueSpec::dmg3_cp(0, [300.0, 450.0, 600.0], 1.5),
        DamageKind::Crystal,
    )
    .with_cc(
        ValueSpec::zero(),
        ValueSpec::var3("RootDuration", [1.6, 1.8, 2.0]),
        ValueSpec::zero(),
    )
    .with_max_traps(max_traps)
    .with_reveal(1.0);
    ctx.exec_primitives("Ability__Ylva__C", slot, rank, target, &[eff]);
    Ok(true)
}

pub(super) static YLVA: HeroKitSpec = HeroKitSpec::new(
    T::Ylva,
    HeroicPerkSpec::new("Perk__Ylva").on_tick(ylva_perk_tick),
    slot(T::Ylva, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::constant(5.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [25.0, 30.0, 35.0, 40.0, 45.0],
        ))
        .with_exec(ylva_a_cast),
    slot(T::Ylva, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [5.5, 5.5, 5.5, 5.5, 7.5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [25.0, 30.0, 35.0, 40.0, 45.0],
        ))
        .with_exec(ylva_b_cast),
    slot(T::Ylva, S::C, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var3("Energy Cost", [50.0, 60.0, 70.0]))
        .with_charges(ValueSpec::constant(1.0), ValueSpec::constant(1.0))
        .with_exec(ylva_c_cast),
);
