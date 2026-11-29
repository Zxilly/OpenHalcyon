//! Mage hero kit specifications (11 heroes).

#[allow(unused_imports)]
use super::{S, T, alt_slot, clamp_pos, has_nearby_active_zone, slot, sub, unit_dir, variant};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, KitEffect, KitEffectKind, MarkKind,
    PrimitiveEffect, ResourceKind, ValueSpec, clamp_map_pos, marks, seconds_to_ticks,
};
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, TICK_HZ};

// ============================================================================
// 10. Celeste (tid=285)
// ============================================================================

fn celeste_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.entities[target_idx].kind == Kind::Hero {
        ctx.apply_reveal(target_idx, 1.5);
    }
    (0.0, DamageSchool::Crystal)
}

fn celeste_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.var(
        "Ability__Celeste__A",
        rank,
        "Range",
        [7.0, 7.0, 7.0, 7.0, 9.0],
    );
    let pos = ctx.resolve_target_pos(target, range);
    if let Some(first) = ctx.pop_owned_effect(|eff| {
        matches!(eff.kind, KitEffectKind::GroundZone { zone_kind: 1, .. })
            && eff.position.dist(pos) <= 2.3
    }) {
        let mut stars = vec![first.position];
        if ctx.talent_special() == TalentSpecial::CelesteChainSupernova {
            stars.extend(
                ctx.pop_all_owned_effects(|eff| {
                    matches!(eff.kind, KitEffectKind::GroundZone { zone_kind: 1, .. })
                })
                .into_iter()
                .map(|e| e.position),
            );
        }
        let nova = ctx.var_cp(
            "Ability__Celeste__A",
            rank,
            "NovaDamage",
            [80.0, 145.0, 210.0, 275.0, 340.0],
            1.75,
        ) * ctx.talent_mod("NOVA_DAMAGE_MODIFIER").unwrap_or(1.0);
        for det_pos in stars {
            ctx.spawn_effect(
                KitEffectKind::delayed_blast(
                    0,
                    ctx.tick + seconds_to_ticks(0.4),
                    3.5,
                    nova,
                    DamageSchool::Crystal,
                )
                .with_reveal(seconds_to_ticks(2.0))
                .with_minion_mult(0.5),
                det_pos,
                det_pos,
            );
        }
    } else {
        let base_dmg = ctx.var_cp(
            "Ability__Celeste__A",
            rank,
            "Damage",
            [60.0, 110.0, 160.0, 210.0, 260.0],
            0.8,
        ) * ctx.talent_dmg_mult(slot);
        let impact_dmg = if ctx.talent_special() == TalentSpecial::CelesteYoungStarDoT {
            base_dmg * ctx.talent_mod("IMPACT_DAMAGE").unwrap_or(0.6)
        } else {
            base_dmg
        };
        let star_dur = 10.0 + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
        let (dot_dps, dot_interval) = if ctx.talent_special() == TalentSpecial::CelesteYoungStarDoT
        {
            let tps = ctx.talent_mod("TICKS_PER_SECOND").unwrap_or(2.0).max(0.5);
            (
                base_dmg * ctx.talent_mod("DAMAGE_PER_SECOND").unwrap_or(0.7),
                (TICK_HZ as f32 / tps).round().max(1.0) as u64,
            )
        } else {
            (0.0, TICK_HZ / 2)
        };
        ctx.spawn_effect(
            KitEffectKind::delayed_blast(
                0,
                ctx.tick + seconds_to_ticks(0.6),
                2.1,
                impact_dmg,
                DamageSchool::Crystal,
            )
            .with_reveal(seconds_to_ticks(2.0))
            .with_minion_mult(0.5),
            pos,
            pos,
        );
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                0,
                2.1,
                dot_interval,
                ctx.tick + TICK_HZ,
                ctx.tick + seconds_to_ticks(star_dur),
                dot_dps,
                DamageSchool::Crystal,
            )
            .with_zone_opts(1, 0.0, 0.0, false, (0.0, 0.0))
            .with_minion_mult(0.5),
            pos,
            pos,
        );
    }
    Ok(true)
}

fn celeste_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Celeste__B", rank);
    let delay = v.var("Damage Delay", [0.8; 5]);
    let rad = v.var("Damage Range", [2.1; 5]);
    let dmg =
        v.var_cp("Damage", [100.0, 175.0, 250.0, 325.0, 475.0], 0.4) * ctx.talent_dmg_mult(slot);
    let stun = v.var("StunDuration", [1.0, 1.0, 1.0, 1.0, 1.5]);
    let center = ctx.resolve_target_pos(target, 7.5);
    let offsets: &[(f32, f32)] = if ctx.talent_special() == TalentSpecial::CelesteFourCollapses {
        &[(1.6, 0.0), (-1.6, 0.0), (0.0, 1.6), (0.0, -1.6)]
    } else {
        &[(0.0, 0.0)]
    };
    for &(ox, oy) in offsets {
        let p = clamp_pos(Position {
            x: center.x + ox,
            y: center.y + oy,
        });
        ctx.spawn_effect(
            KitEffectKind::delayed_blast(
                slot.idx() as u8,
                ctx.tick + seconds_to_ticks(delay),
                rad,
                dmg,
                DamageSchool::Crystal,
            )
            .with_cc(seconds_to_ticks(stun), 0, 0)
            .with_reveal(seconds_to_ticks(1.5)),
            p,
            p,
        );
    }
    Ok(true)
}

static CELESTE_C_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::dmg3_cp(0, [300.0, 325.0, 350.0], 0.9),
    DamageKind::Crystal,
    ValueSpec::constant(150.0),
    ValueSpec::constant(24.0),
    ValueSpec::constant(2.2),
)
.with_splash(ValueSpec::dmg3_cp(1, [150.0, 160.0, 170.0], 0.2), 2.2)
.with_minion_mult(0.65)];

pub(super) static CELESTE: HeroKitSpec = HeroKitSpec::new(
    T::Celeste,
    HeroicPerkSpec::new("Julia's Light")
        .crystal_aa()
        .on_attack(celeste_on_basic_attack),
    slot(T::Celeste, S::A, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("Range", [7.0, 7.0, 7.0, 7.0, 9.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_exec(celeste_a_cast),
    slot(T::Celeste, S::B, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(7.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [100.0, 100.0, 100.0, 100.0, 0.0],
        ))
        .with_exec(celeste_b_cast),
    slot(T::Celeste, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(150.0))
        .with_cost(ValueSpec::var3("Energy Cost", [150.0, 175.0, 200.0]))
        .with_effects(CELESTE_C_EFFS),
);

// ============================================================================
// 20. Ishtar (tid=922)
// ============================================================================

const ISHTAR_BLADE_KIND: u8 = 2;

fn ishtar_on_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) {
    if slot != AbilitySlot::C {
        return;
    }
    let inputs = ctx.eval_inputs();
    let levels = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    let damage =
        (50.0 + 4.0 * levels + 0.20 * inputs.cp + 0.55 * inputs.wp) * ctx.talent_dmg_mult(slot);
    let duration = ctx.var(
        "Ability__Ishtar__C",
        rank,
        "C_DURATION",
        [8., 10., 12., 12., 12.],
    );
    ctx.empower_next_attacks(1, damage, false, 0., 0., 0., 0., duration);
}

fn ishtar_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Ishtar__B", rank);
    let dmg = v.dmg_cp(0, [40.0, 80.0, 120.0, 160.0, 240.0], 0.5) * ctx.talent_dmg_mult(slot);
    let slow = v.var("SLOW_STRENGTH", [0.45, 0.45, 0.45, 0.45, 0.6]);
    let slow_duration = v.var("SLOW_DURATION", [2.; 5]);
    let radius = v.var("DAMAGE_RADIUS", [3.5; 5]);
    let repeat_multiplier = 1.0 - v.var("DAMAGE_REDUCTION", [0.25; 5]);
    let speed = v.var("SPEEDBOOST", [2.; 5]);
    let speed_duration = v.var("SPEEDBOOST_DURATION", [2.; 5]);
    let root = if ctx.talent_special() == TalentSpecial::IshtarWhirlRoot {
        ctx.talent_mod("ROOT_DURATION").unwrap_or(1.0)
    } else {
        0.0
    };
    let owner = ctx.caster_id();
    let centers: Vec<_> = std::iter::once(ctx.caster_pos())
        .chain(ctx.room.entities.spells::<KitEffect>().filter_map(|blade| {
            if blade.owner_id == owner
                && matches!(blade.kind, KitEffectKind::SummonPet { pet_kind: ISHTAR_BLADE_KIND, hp, end_tick, .. } if hp > 0. && ctx.tick < end_tick)
            {
                Some(blade.position)
            } else {
                None
            }
        }))
        .collect();
    let mut hit_targets = std::collections::BTreeSet::new();
    for center in centers {
        for target in ctx.enemies_in_radius(center, radius, false) {
            let damage = if hit_targets.insert(target) {
                dmg
            } else {
                dmg * repeat_multiplier
            };
            ctx.deal_damage(target, damage, DamageSchool::Crystal, 0., false);
            ctx.apply_slow(target, slow, slow_duration);
            if root > 0. {
                ctx.apply_root(target, root);
            }
        }
    }
    if !hit_targets.is_empty() {
        ctx.add_buff(
            ctx.caster,
            BuffStatKind::MoveSpeedFlat,
            speed,
            speed_duration,
        );
    }
    Ok(true)
}

static ISHTAR_A_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::skillshot(
        ValueSpec::var_cp("DASH_DAMAGE", [30.0, 60.0, 90.0, 120.0, 150.0], 0.5),
        DamageKind::Crystal,
        ValueSpec::var("Range", [8.0; 5]),
        ValueSpec::constant(24.0),
        ValueSpec::constant(1.2),
    )
    .with_piercing()
    .with_repeat_mult(0.75)
    .with_minion_mult(0.5),
    PrimitiveEffect::summon_pet(
        1,
        4,
        ValueSpec::constant(15.0),
        ValueSpec::constant(300.0),
        ValueSpec::var_cp("PET_DAMAGE", [10.0; 5], 0.3),
        DamageKind::Crystal,
    )
    .with_pet_opts(4, false, ISHTAR_BLADE_KIND),
];

static ISHTAR_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::summon_pet(
        4,
        4,
        ValueSpec::var3("C_DURATION", [8.0, 10.0, 12.0]),
        ValueSpec::constant(400.0),
        ValueSpec::var_cp("PET_DAMAGE", [10.0; 5], 0.3),
        DamageKind::Crystal,
    )
    .with_pet_opts(4, true, ISHTAR_BLADE_KIND),
    PrimitiveEffect::self_buff(
        BuffStatKind::Lifesteal,
        ValueSpec::var3("BONUS_LIFESTEAL", [0.05, 0.1, 0.15]),
        ValueSpec::var3("C_DURATION", [8.0, 10.0, 12.0]),
    ),
    PrimitiveEffect::self_buff(
        BuffStatKind::MoveSpeedFlat,
        ValueSpec::var3("BONUS_MOVESPEED", [1.0; 3]),
        ValueSpec::var3("C_DURATION", [8.0, 10.0, 12.0]),
    ),
];

pub(super) static ISHTAR: HeroKitSpec = HeroKitSpec::new(
    T::Ishtar,
    HeroicPerkSpec::new("Demonic Decree")
        .crystal_aa()
        .on_cast(ishtar_on_cast),
    slot(T::Ishtar, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [8.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [20.0, 25.0, 30.0, 35.0, 40.0],
        ))
        .with_effects(ISHTAR_A_EFFS),
    slot(T::Ishtar, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(3.5))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_passive(
            BuffStatKind::AttackSpeed,
            ValueSpec::var("PASSIVE_ASPD_BONUS", [0.03, 0.06, 0.09, 0.12, 0.2]),
        )
        .with_exec(ishtar_b_cast),
    slot(T::Ishtar, S::C, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_effects(ISHTAR_C_EFFS),
);

// ============================================================================
// 22. Karas (tid=926)
// ============================================================================

fn karas_on_ability_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _s: AbilitySlot,
    _r: u8,
    _t: CastTarget,
) {
    let expires = ctx.tick + 5 * TICK_HZ;
    ctx.kit_or_insert().mistral_stacks_until.push(expires);
}

fn karas_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let shroud = ctx.kit().map_or(0, |k| k.counters[1]);
    if shroud > 0 {
        let r = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
        let every_hit = ctx.talent_special() == TalentSpecial::KarasDevilsDustAoE;
        let hits = {
            let st = ctx.kit_mut().unwrap();
            st.counters[1] -= 1;
            st.counters[2] = (st.counters[2] + 1) % 4;
            every_hit || st.counters[2] == 0
        };
        if hits {
            let aoe = ctx.dmg3_cp("Ability__Karas__C", r, 1, [225.0, 275.0, 325.0], 0.5)
                * ctx.talent_dmg_mult(AbilitySlot::C);
            let center = ctx.room.entities.position(target_idx);
            for j in ctx.enemies_in_radius(center, 2.5, false) {
                ctx.deal_damage(j, aoe, DamageSchool::Crystal, 0.0, false);
            }
        }
        let d = ctx.dmg3_cp("Ability__Karas__C", r, 0, [175.0, 200.0, 225.0], 0.5)
            * ctx.talent_dmg_mult(AbilitySlot::C);
        return (d, DamageSchool::Crystal);
    }
    (0.0, DamageSchool::Crystal)
}

fn karas_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Karas__A", rank);
    let range = v.var("Range", [7.0, 7.5, 8.0, 8.5, 10.0]);
    let speed = v.var("A_BladeSpeed", [22.0; 5]);
    let dmg = v.dmg_cp(0, [110.0, 140.0, 170.0, 200.0, 290.0], 1.2);
    let slow = v.var("A_Slow", [0.12; 5]);
    let slow_dur = v.var("A_Slow_Duration", [1.5, 1.75, 2.0, 2.25, 2.5]);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    let offsets: &[f32] = if ctx.talent_special() == TalentSpecial::KarasDoubleGust {
        &[-0.7, 0.7]
    } else {
        &[0.0]
    };
    let (px, py) = (-dy, dx);
    for &off in offsets {
        let start = clamp_pos(Position {
            x: origin.x + px * off,
            y: origin.y + py * off,
        });
        let end = clamp_pos(Position {
            x: start.x + dx * range,
            y: start.y + dy * range,
        });
        ctx.spawn_effect(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                speed / TICK_HZ as f32,
                1.2,
                dmg,
                DamageSchool::Crystal,
            )
            .with_piercing()
            .with_slow(slow, seconds_to_ticks(slow_dur))
            .with_minion_mult(0.7),
            start,
            end,
        );
    }
    Ok(true)
}

fn karas_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (range, dmg) = {
        let v = ctx.vars("Ability__Karas__B", rank);
        (
            v.var("Range", [7.0; 5]),
            v.dmg_cp(0, [100.0, 120.0, 140.0, 160.0, 200.0], 0.85) * ctx.talent_dmg_mult(slot),
        )
    };
    let origin = ctx.caster_pos();
    let dest = ctx.resolve_target_pos(target, range);
    ctx.move_self(dest);
    let caster_team = ctx.caster_team();
    let hits: Vec<usize> = (0..ctx.room.entities.len())
        .filter(|&j| {
            let e = &ctx.room.entities[j];
            e.team != caster_team
                && ctx.room.entities.hp(j) > 0.0
                && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                && crate::combat::line_distance(ctx.room.entities.position(j), origin, dest) <= 2.2
        })
        .collect();
    let mut heroes_hit = 0_u32;
    for j in hits {
        if ctx.room.entities[j].kind == Kind::Hero {
            heroes_hit += 1;
        }
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    if heroes_hit > 0 && ctx.talent_special() == TalentSpecial::KarasTwisterHeal {
        let per_hero = ctx.talent_mod("HEAL_ON_ATTACK").unwrap_or(125.0);
        ctx.heal_unit(
            ctx.caster,
            per_hero * (heroes_hit as f32) * ctx.talent_heal_mult(slot),
        );
    }
    Ok(true)
}

fn karas_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let st = ctx.kit_or_insert();
    st.counters[1] = match rank {
        1 => 8,
        2 => 10,
        _ => 12,
    };
    st.counters[2] = 0;
    Ok(true)
}

pub(super) static KARAS: HeroKitSpec = HeroKitSpec::new(
    T::Karas,
    HeroicPerkSpec::new("Mistral Blade")
        .on_attack(karas_on_basic_attack)
        .on_cast(karas_on_ability_cast),
    slot(T::Karas, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0, 7.5, 8.0, 8.5, 10.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(karas_a_cast),
    slot(T::Karas, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(karas_b_cast),
    slot(T::Karas, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var3("Range", [10.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [120.0, 140.0, 160.0]))
        .with_exec(karas_c_cast),
);

// ============================================================================
// 32. Magnus (tid=418)
// ============================================================================

fn magnus_mark_dur(ctx: &HeroKitContext<'_, '_>) -> f32 {
    let mut dur = 4.0;
    if ctx.talent_special() == TalentSpecial::None
        && let Some(extra) = ctx.talent_mod("MARK_BONUS_DURATION")
    {
        dur += extra;
    }
    dur
}

fn magnus_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let sp = ctx.talent_special();
    let stacks = if sp == TalentSpecial::MagnusMarkNotConsumed {
        ctx.mark_stacks(target_idx, marks::ARCANE_MARK)
    } else {
        ctx.consume_mark(target_idx, marks::ARCANE_MARK)
    };
    if stacks > 0 {
        let lvl = f32::from(ctx.room.entities.level(ctx.caster));
        if sp == TalentSpecial::MagnusHitReducesAllCdr {
            let cdr = ctx.talent_mod("COOLDOWN_ON_HIT").unwrap_or(0.15);
            for s in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                ctx.reduce_slot_cd(s, cdr * 5.0);
            }
        }
        (
            40.0 + lvl * 5.0 + ctx.eval_inputs().cp * 0.65,
            DamageSchool::Crystal,
        )
    } else {
        (0.0, DamageSchool::Crystal)
    }
}

fn magnus_perk_ability_hit(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize, _dealt: f32) {
    let dur = magnus_mark_dur(ctx);
    ctx.add_mark(target_idx, marks::ARCANE_MARK, 1, 1, dur);
    if ctx.talent_special() == TalentSpecial::MagnusMarkReveals {
        ctx.apply_reveal(target_idx, dur);
    }
}

fn magnus_perk_kill(ctx: &mut HeroKitContext<'_, '_>, victim_idx: usize, _k: bool, is_hero: bool) {
    if is_hero {
        let pos = ctx.room.entities.position(victim_idx);
        let chain_dmg = 120.0 + ctx.eval_inputs().cp * 0.6;
        for j in ctx.enemies_in_radius(pos, 5.0, false) {
            if j != victim_idx {
                ctx.deal_damage(j, chain_dmg, DamageSchool::Crystal, 0.0, false);
            }
        }
    }
}

fn magnus_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Magnus__B", rank);
    let range = v.var("RANGE", [10.0; 5]);
    let dmg = v.dmg_cp(0, [60.0, 100.0, 140.0, 180.0, 220.0], 0.5);
    let stun = v.var("STUN_DURATION", [0.4, 0.5, 0.6, 0.7, 1.0]);
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            16.0 / TICK_HZ as f32,
            1.4,
            dmg,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_return_to_caster(0.75)
        .with_cc(seconds_to_ticks(stun), 0, 0)
        .with_minion_mult(0.6)
        .with_mark(
            marks::ARCANE_MARK,
            1,
            seconds_to_ticks(magnus_mark_dur(ctx)),
        ),
        origin,
        end,
    );
    Ok(true)
}

const MAGNUS_A_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::dmg_cp(0, [80.0, 140.0, 200.0, 260.0, 320.0], 1.0),
    DamageKind::Crystal,
    ValueSpec::var("RANGE", [10.0, 10.0, 10.0, 10.0, 12.0]),
    ValueSpec::var("MAIN_SHOTSPEED", [20.0; 5]),
    ValueSpec::constant(0.9),
)
.with_splash(
    ValueSpec::dmg_cp(1, [60.0, 110.0, 160.0, 210.0, 260.0], 0.8),
    3.5,
)
.with_minion_mult(0.65)
.with_mark(MarkKind::Custom(marks::ARCANE_MARK), 1, 4.0)];

const MAGNUS_C_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::var3("CAST_DELAY", [1.0; 3]),
    ValueSpec::constant(4.0),
    ValueSpec::var_cp("DAMAGE", [250.0, 375.0, 500.0, 500.0, 500.0], 1.2),
    DamageKind::Crystal,
)
.with_bonus_if_marked_mult(MarkKind::Custom(marks::ARCANE_MARK), 0.5)
.with_minion_mult(0.5)];

pub(super) static MAGNUS: HeroKitSpec = HeroKitSpec::new(
    T::Magnus,
    HeroicPerkSpec::new("Perk__Magnus")
        .on_attack(magnus_perk_attack)
        .on_ability_dmg(magnus_perk_ability_hit)
        .on_kill(magnus_perk_kill),
    slot(T::Magnus, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("CAST_DELAY", [0.3; 5]))
        .with_range(ValueSpec::var("RANGE", [10.0, 10.0, 10.0, 10.0, 12.0]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_effects(MAGNUS_A_EFFECTS),
    slot(T::Magnus, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::var("CAST_DELAY", [0.3; 5]))
        .with_range(ValueSpec::var("RANGE", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(magnus_b_cast),
    slot(T::Magnus, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::var3("RANGE", [22.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_effects(MAGNUS_C_EFFECTS),
);

// ============================================================================
// 33. Malene (tid=281) — 6-slot Light / Shadow dual-form kit
// ============================================================================

fn malene_b1_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Malene__B1", rank);
    let dur = v.var("Duration", [3.0; 5]);
    let bar = v.var_cp("Malene Barrier", [75.0, 120.0, 165.0, 210.0, 300.0], 0.6)
        * ctx.talent_barrier_mult(slot);
    let ms = v.var("Movespeed Boost", [0.8, 1.0, 1.2, 1.4, 1.8]);
    if ctx.talent_special() == TalentSpecial::MaleneLightBAllyBarrierBoom {
        for a in ctx.allies_in_radius(ctx.caster_pos(), 6.0, true, true) {
            ctx.grant_barrier(a, bar, dur, None);
            ctx.add_buff(a, BuffStatKind::MoveSpeedFlat, ms, dur);
        }
        let dmg = bar * 0.75 * ctx.talent_dmg_mult(slot);
        for j in ctx.enemies_in_radius(ctx.caster_pos(), 3.5, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        }
    } else {
        ctx.grant_barrier(ctx.caster, bar, dur, None);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur);
    }
    Ok(true)
}

fn malene_c_talent_explosion(ctx: &mut HeroKitContext<'_, '_>, slot: AbilitySlot) {
    if ctx.talent_special() == TalentSpecial::None
        && let Some(boom_dmg) = ctx.talent_mod("EXPLOSION_DAMAGE")
    {
        let rad = ctx.talent_mod("BLESSING_RADIUS").unwrap_or(5.0).min(8.0);
        for j in ctx.enemies_in_radius(ctx.caster_pos(), rad, false) {
            ctx.deal_damage(j, boom_dmg, DamageSchool::Crystal, 0.0, false);
        }
        let bar = 100.0 * ctx.talent_barrier_mult(slot);
        for a in ctx.allies_in_radius(ctx.caster_pos(), rad, true, true) {
            ctx.grant_barrier(a, bar, 3.0, None);
        }
    }
}

fn malene_c1_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.swap_form(1);
    let (emp_dmg, dur) = {
        let v = ctx.vars("Ability__Malene__C1", rank);
        (
            v.var_cp("Emp Bonus Damage", [30.0, 60.0, 90.0, 120.0, 150.0], 0.5)
                * ctx.talent_dmg_mult(slot),
            v.var("Dark Emp Duration", [6.0; 5]),
        )
    };
    ctx.empower_next_attacks(1, emp_dmg, true, 0.0, 0.0, 0.0, 0.0, dur);
    malene_c_talent_explosion(ctx, slot);
    Ok(true)
}

fn malene_c2_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.swap_form(0);
    let (emp_dmg, slow, slow_dur, dur) = {
        let v = ctx.vars("Ability__Malene__C2", rank);
        (
            v.dmg(0, [70.0; 5], 0.5, 0.0, 1.0) * ctx.talent_dmg_mult(slot),
            v.var("Light Emp Slow", [0.25, 0.3, 0.35, 0.4, 0.45]),
            v.var("Light Slow Duration", [1.0; 5]),
            v.var("Light Emp Duration", [6.0; 5]),
        )
    };
    ctx.empower_next_attacks(1, emp_dmg, true, 0.0, slow, slow_dur, 0.0, dur);
    malene_c_talent_explosion(ctx, slot);
    Ok(true)
}

const MALENE_A1_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::skillshot(
    ValueSpec::dmg_cp(0, [60.0, 105.0, 150.0, 195.0, 240.0], 1.1),
    DamageKind::Crystal,
    ValueSpec::var("RANGE", [9.0; 5]),
    ValueSpec::var("Shot Speed", [12.0; 5]),
    ValueSpec::constant(0.9),
)
.with_cc(
    ValueSpec::zero(),
    ValueSpec::var("Root Duration", [1.0, 1.0, 1.0, 1.0, 1.5]),
    ValueSpec::zero(),
)
.with_minion_mult(0.7)];

fn malene_a2_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let fear = if ctx.talent_special() == TalentSpecial::MaleneShadowAFear {
        ctx.talent_mod("FEAR_DURATION").unwrap_or(0.6)
    } else {
        0.0
    };
    let eff = PrimitiveEffect::cone_wave(
        ValueSpec::var("RANGE", [8.5; 5]),
        28.0,
        ValueSpec::dmg_cp(0, [30.0, 60.0, 90.0, 120.0, 150.0], 0.65),
        DamageKind::Crystal,
    )
    .with_multi_bolts(3, 0.5)
    .with_cc(
        ValueSpec::zero(),
        ValueSpec::constant(fear),
        ValueSpec::zero(),
    )
    .with_minion_mult(0.7);
    ctx.exec_primitives("Ability__Malene__A2", slot, rank, target, &[eff]);
    Ok(true)
}

fn malene_b2_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (dmg, slow, slow_dur) = {
        let v = ctx.vars("Ability__Malene__B2", rank);
        (
            v.dmg_cp(0, [80.0, 160.0, 240.0, 320.0, 480.0], 0.7) * ctx.talent_dmg_mult(slot),
            v.var("Shadow Slow Amount", [0.3, 0.35, 0.4, 0.45, 0.5]),
            v.var("Shadow Slow Duration", [2.0; 5]),
        )
    };
    for j in ctx.enemies_in_radius(ctx.caster_pos(), 3.5, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, slow_dur);
    }
    let arrival_dmg = if ctx.talent_special() == TalentSpecial::MaleneShadowBExplosion {
        ValueSpec::constant(dmg)
    } else {
        ValueSpec::zero()
    };
    let eff = [
        PrimitiveEffect::cleanse(false, ValueSpec::zero(), ValueSpec::constant(1.5)),
        PrimitiveEffect::dash(
            ValueSpec::var("Range", [10.0; 5]),
            ValueSpec::var("Travel Time", [1.5; 5]),
            false,
        )
        .with_invuln()
        .with_unstoppable()
        .with_school(DamageKind::Crystal)
        .with_path(1.5, ValueSpec::zero())
        .with_arrival(3.5, arrival_dmg)
        .with_slow(ValueSpec::constant(slow), ValueSpec::constant(slow_dur)),
    ];
    ctx.exec_primitives("Ability__Malene__B2", slot, rank, target, &eff);
    Ok(true)
}

static MALENE_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::A2,
        alt_slot(T::Malene, S::A, CastTargeting::Directional)
            .with_startup(ValueSpec::var("Delay", [0.4; 5]))
            .with_range(ValueSpec::var("RANGE", [8.5; 5]))
            .with_cost(ValueSpec::var(
                "Energy Cost",
                [40.0, 50.0, 60.0, 70.0, 35.0],
            ))
            .with_exec(malene_a2_cast),
    ),
    variant(
        HeroSlot::B2,
        alt_slot(T::Malene, S::B, CastTargeting::GroundPoint)
            .with_startup(ValueSpec::constant(0.1))
            .with_range(ValueSpec::var("Range", [10.0; 5]))
            .with_cost(ValueSpec::var(
                "Energy Cost",
                [80.0, 90.0, 100.0, 110.0, 120.0],
            ))
            .with_exec(malene_b2_cast),
    ),
    variant(
        HeroSlot::C2,
        alt_slot(T::Malene, S::C, CastTargeting::InstantSelf)
            .with_max_rank(5)
            .with_range(ValueSpec::constant(1.5))
            .with_exec(malene_c2_cast),
    ),
];

pub(super) static MALENE: HeroKitSpec = HeroKitSpec::new(
    T::Malene,
    HeroicPerkSpec::new("Perk__Malene").crystal_aa(),
    slot(T::Malene, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("Delay", [0.3; 5]))
        .with_range(ValueSpec::var("RANGE", [9.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 35.0],
        ))
        .with_effects(MALENE_A1_EFFECTS),
    slot(T::Malene, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(1.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(malene_b1_cast),
    slot(T::Malene, S::C, CastTargeting::InstantSelf)
        .with_max_rank(5)
        .with_range(ValueSpec::constant(1.5))
        .with_exec(malene_c1_cast),
)
.with_ult_from_lvl1()
.with_ult_max_rank(5)
.with_variants(MALENE_VARIANTS);

// ============================================================================
// 36. Petal (tid=246)
// ============================================================================

const PETAL_MUNION_KIND: u8 = 1;

fn petal_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let popped = ctx.pop_owned_effect(|eff| {
        matches!(
            eff.kind,
            KitEffectKind::SummonPet {
                pet_kind: PETAL_MUNION_KIND,
                ..
            }
        )
    });
    let center = if let Some(eff) = popped {
        if let KitEffectKind::SummonPet { actor_id, .. } = eff.kind {
            let caster_id = ctx.caster_id();
            crate::heroes::engine::effects::despawn_pet_actor(
                ctx.room, actor_id, caster_id, ctx.events,
            );
        }
        eff.position
    } else {
        ctx.caster_pos()
    };
    let v = ctx.vars("Ability__Petal__C", rank);
    let dmg =
        v.var_cp("Damage", [180.0, 240.0, 300.0, 300.0, 300.0], 0.7) * ctx.talent_dmg_mult(slot);
    let heal =
        v.var_cp("Heal", [75.0, 125.0, 175.0, 175.0, 175.0], 0.75) * ctx.talent_heal_mult(slot);
    let rad = v.var3("Explode Radius", [5.0; 3]);
    let slow = v.var3("Slow", [0.3; 3]);
    let (kb, kb_height, kb_time) = if ctx.talent_special() == TalentSpecial::PetalUltKnockback {
        (
            ctx.talent_mod("KNOCKBACK_DISTANCE").unwrap_or(4.0),
            ctx.talent_mod("KNOCKBACK_HEIGHT").unwrap_or(2.5),
            ctx.talent_mod("KNOCKBACK_TIME").unwrap_or(0.5).max(0.1),
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    for j in ctx.enemies_in_radius(center, rad, false) {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        ctx.apply_slow(j, slow, 2.0);
        if kb > 0.0 {
            let before = ctx.room.entities.position(j);
            ctx.knockback(j, center, kb, 0.0);
            let after = ctx.room.entities.position(j);
            if after != before && kb_height > 0.0 {
                let target_id = ctx.room.entities[j].id;
                let speed = (before.dist(after) / kb_time).max(1.0);
                ctx.emit_forced_move(
                    target_id,
                    crate::ForcedMoveKind::Bounce,
                    before,
                    after,
                    speed,
                    kb_height,
                    kb_time,
                );
            }
        }
    }
    for a in ctx.allies_in_radius(center, rad, true, true) {
        ctx.heal_unit(a, heal);
    }
    Ok(true)
}

const PETAL_A_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::trap_zone(
        ValueSpec::var("DelayBeforeExplode", [1.2; 5]),
        ValueSpec::var("Seed Lifetime", [12.0; 5]),
        ValueSpec::var("LandMine Radius", [1.9; 5]),
        ValueSpec::var("Explosion Radius", [1.9; 5]),
        ValueSpec::var_cp("Explosion Damage", [75.0, 125.0, 175.0, 225.0, 275.0], 1.0),
        DamageKind::Crystal,
    )
    .with_slow(ValueSpec::constant(0.25), ValueSpec::zero())
    .with_max_traps(6)
    .with_reveal(1.0),
    PrimitiveEffect::summon_pet(
        1,
        3,
        ValueSpec::constant(45.0),
        ValueSpec::var_cp("Munion Health", [100.0, 180.0, 260.0, 340.0, 500.0], 0.7),
        ValueSpec::var_cp("Munion Damage", [7.0, 14.0, 21.0, 28.0, 42.0], 0.4),
        DamageKind::Crystal,
    )
    .with_pet_opts(3, false, PETAL_MUNION_KIND),
];

const PETAL_B_EFFECTS: &[PrimitiveEffect] = &[
    PrimitiveEffect::dash(
        ValueSpec::var("MOVE_DISTANCE", [6.5; 5]),
        ValueSpec::constant(0.2),
        true,
    )
    .with_school(DamageKind::Crystal)
    .with_path(1.0, ValueSpec::zero())
    .with_arrival(1.5, ValueSpec::zero()),
    PrimitiveEffect::self_buff(
        BuffStatKind::AttackRange,
        ValueSpec::var("BonusAttackRange", [1.2; 5]),
        ValueSpec::var("DURATION", [5.0; 5]),
    ),
    PrimitiveEffect::self_buff(
        BuffStatKind::CrystalPowerPct,
        ValueSpec::var("Crystal Amp", [0.15; 5]),
        ValueSpec::var("DURATION", [5.0; 5]),
    ),
    PrimitiveEffect::self_buff(
        BuffStatKind::WeaponPowerPct,
        ValueSpec::var("Weapon Amp", [0.15; 5]),
        ValueSpec::var("DURATION", [5.0; 5]),
    ),
];

pub(super) static PETAL: HeroKitSpec = HeroKitSpec::new(
    T::Petal,
    HeroicPerkSpec::new("Perk__Petal"),
    slot(T::Petal, S::A, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.1))
        .with_range(ValueSpec::constant(6.0))
        .with_cost(ValueSpec::var("Energy Cost", [40.0; 5]))
        .with_effects(PETAL_A_EFFECTS),
    slot(T::Petal, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("MOVE_DISTANCE", [6.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [80.0, 85.0, 90.0, 95.0, 100.0],
        ))
        .with_effects(PETAL_B_EFFECTS),
    slot(T::Petal, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::var3("Explode Radius", [5.0; 3]))
        .with_cost(ValueSpec::var3("Energy Cost", [40.0; 3]))
        .with_charges(
            ValueSpec::constant(3.0),
            ValueSpec::var3("Cooldown2", [0.4; 3]),
        )
        .with_exec(petal_c_cast),
);

// ============================================================================
// 42. Samuel (tid=276)
// ============================================================================

const SAMUEL_DARK_ZONE: u8 = 42;

fn samuel_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    _t: usize,
    _r: f32,
    _c: bool,
) -> (f32, DamageSchool) {
    let cd_sec = if ctx.talent_special() == TalentSpecial::SamuelFrequentPerk {
        ctx.talent_mod("CHARGE_TIME").unwrap_or(2.0)
    } else {
        6.0
    };
    if ctx.kit().is_none_or(|k| ctx.tick >= k.timers[0]) {
        let lvl = f32::from(ctx.room.entities.level(ctx.caster));
        let cp = ctx.eval_inputs().cp;
        ctx.kit_or_insert().timers[0] = ctx.tick + seconds_to_ticks(cd_sec);
        let mut heal = 50.0 + lvl * 15.0 + cp * 0.25;
        if ctx.talent_special() == TalentSpecial::SamuelFrequentPerk {
            heal *= ctx.talent_mod("HEALING_MODIFIER").unwrap_or(1.5);
        }
        ctx.heal_unit(ctx.caster, heal);
        let mut v = ctx.room.entities.vitals(ctx.caster);
        v.energy = (v.energy + 45.0).min(v.max_energy);
        ctx.room.entities.set_vitals(ctx.caster, v);
        (50.0 + lvl * 15.0 + cp * 0.6, DamageSchool::Crystal)
    } else {
        (0.0, DamageSchool::Crystal)
    }
}

fn samuel_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let empowered = has_nearby_active_zone(ctx, ctx.caster_pos(), SAMUEL_DARK_ZONE, 0.5);
    let range = if empowered { 12.0 } else { 10.0 };
    let (dmg, spd) = {
        let v = ctx.vars("Ability__Samuel__A", rank);
        let dmg = if empowered {
            v.dmg_cp(1, [75.0, 105.0, 135.0, 165.0, 225.0], 1.0)
        } else {
            v.dmg_cp(0, [60.0, 90.0, 120.0, 150.0, 210.0], 0.9)
        };
        (dmg, v.var("Speed Boost While Firing", [1.2; 5]))
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, 1.0);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            18.0 / TICK_HZ as f32,
            0.85,
            dmg,
            DamageSchool::Crystal,
        )
        .with_splash(if empowered { dmg * 0.7 } else { 0.0 }, 3.0)
        .with_minion_mult(0.7),
        origin,
        end,
    );
    Ok(true)
}

fn samuel_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Samuel__B", rank);
    let range = v.var("Range", [14.0, 18.0, 22.0, 26.0, 30.0]);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    let rad = v.var("Dark Field Radius", [6.0; 5]);
    let dps = v.var_cp("Dark Field DPS", [20.0, 30.0, 40.0, 50.0, 60.0], 0.1);
    let hps = v.var_cp("Dark Field HPS Per Target", [2.0, 4.0, 6.0, 8.0, 10.0], 0.1);
    let mut dur = 6.0;
    let mut slow = 0.0;
    let mut drift_speed = 1.0;
    if ctx.talent_special() == TalentSpecial::SamuelSlowingDriftingDark {
        dur += ctx.talent_mod("DURATION").unwrap_or(2.0);
        slow = ctx.talent_mod("SLOW_STRENGTH").unwrap_or(0.5);
        drift_speed = ctx.talent_mod("SPEED").unwrap_or(1.0).max(0.1);
    }
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad,
            TICK_HZ / 2,
            ctx.tick + seconds_to_ticks(0.4),
            ctx.tick + seconds_to_ticks(dur),
            dps,
            DamageSchool::Crystal,
        )
        .with_zone_opts(
            SAMUEL_DARK_ZONE,
            hps,
            0.0,
            false,
            (dx * 0.14 * drift_speed, dy * 0.14 * drift_speed),
        )
        .with_slow(slow, 0)
        .with_minion_mult(0.5),
        origin,
        origin,
    );
    Ok(true)
}

fn samuel_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 12.0);
    let v = ctx.vars("Ability__Samuel__C", rank);
    let warn = v.var3("Warning Time", [1.0; 3]);
    let rad = v.var3("Radius", [4.0; 3]);
    let dmg = v.dmg3_cp(0, [200.0, 325.0, 450.0], 1.0);
    let mut sleep_dur = v.var3("CC Duration", [2.0, 2.5, 3.0]);
    let unwaking = ctx.talent_special() == TalentSpecial::SamuelSleepNeverWakes;
    if unwaking && let Some(s) = ctx.talent_mod("SLEEP_DURATION") {
        sleep_dur += s;
    }
    let mut blast = KitEffectKind::delayed_blast(
        slot.idx() as u8,
        ctx.tick + seconds_to_ticks(warn),
        rad,
        dmg,
        DamageSchool::Crystal,
    )
    .with_cc(0, 0, seconds_to_ticks(sleep_dur))
    .with_minion_mult(0.5);
    if unwaking {
        blast = blast.with_sleep_unwaking();
    }
    ctx.spawn_effect(blast, center, center);
    Ok(true)
}

pub(super) static SAMUEL: HeroKitSpec = HeroKitSpec::new(
    T::Samuel,
    HeroicPerkSpec::new("Perk__Samuel").on_attack(samuel_perk_attack),
    slot(T::Samuel, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("Delay Before First Shot", [0.1; 5]))
        .with_range(ValueSpec::var("Range", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(samuel_a_cast),
    slot(T::Samuel, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var("Cast Delay", [0.4; 5]))
        .with_range(ValueSpec::var("Range", [14.0, 18.0, 22.0, 26.0, 30.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [120.0, 160.0, 200.0, 240.0, 280.0],
        ))
        .with_exec(samuel_b_cast),
    slot(T::Samuel, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var3("Cast Time", [0.5; 3]))
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 130.0, 160.0]))
        .with_exec(samuel_c_cast),
);

// ============================================================================
// 47. Hero010 / Skaarf (tid=255)
// ============================================================================

fn skaarf_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.mark_stacks(target_idx, marks::GOOP) > 0 {
        let lvl = f32::from(ctx.room.entities.level(ctx.caster).max(1));
        let bonus = ctx.room.entities.max_hp(target_idx) * (0.02 + 0.0025 * lvl);
        (bonus, DamageSchool::Crystal)
    } else {
        (0.0, DamageSchool::Weapon)
    }
}

fn skaarf_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.talent_mod("RANGE").unwrap_or(11.5);
    let v = ctx.vars("Ability__Skaarf__A", rank);
    let base_dmg = v.var_cp("Damage", [75.0, 125.0, 175.0, 225.0, 275.0], 1.1);
    let dmg = if ctx.talent_special() == TalentSpecial::SkaarfSpitfireDropsGoop {
        base_dmg * ctx.talent_mod("SPITFIRE_DAMAGE_MODIFIER").unwrap_or(1.0)
    } else {
        base_dmg * ctx.talent_dmg_mult(slot)
    };
    let speed = v.var("SHOT_SPEED", [14.5; 5]);
    let minion_mult = v.var("MINION_DAMAGE_REDUCTION", [0.5; 5]);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    let aim = ctx.resolve_target_pos(target, range);
    let is_splitfire = ctx.talent_special() == TalentSpecial::SkaarfSplitfireThreeCones;
    let spread = ctx
        .talent_mod("ANGLE_BETWEEN_FIREBALLS")
        .unwrap_or(15.0)
        .to_radians();
    let repeat_mult = if is_splitfire {
        ctx.talent_mod("DAMAGE_MODIFIER_PER_HIT").unwrap_or(0.5)
    } else {
        0.85
    };
    let angles_buf = [0.0, spread, -spread];
    let angles: &[f32] = if is_splitfire {
        &angles_buf
    } else {
        &angles_buf[..1]
    };
    for &ang in angles {
        let (s, c) = ang.sin_cos();
        let end = clamp_pos(Position {
            x: origin.x + (dx * c - dy * s) * range,
            y: origin.y + (dx * s + dy * c) * range,
        });
        ctx.spawn_effect(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                speed / TICK_HZ as f32,
                1.1,
                dmg,
                DamageSchool::Crystal,
            )
            .with_repeat_mult(repeat_mult)
            .with_minion_mult(minion_mult)
            .with_mark(marks::GOOP, 1, seconds_to_ticks(4.5)),
            origin,
            end,
        );
    }
    if ctx.talent_special() == TalentSpecial::SkaarfSpitfireDropsGoop {
        let dot = dmg * 0.25 * ctx.talent_mod("GOOP_DAMAGE_MODIFIER").unwrap_or(1.0);
        let slow = ctx.talent_mod("SLOW_MODIFIER").unwrap_or(0.25);
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                2.6,
                TICK_HZ / 2,
                ctx.tick + TICK_HZ / 2,
                ctx.tick + seconds_to_ticks(4.5),
                dot * 0.5,
                DamageSchool::Crystal,
            )
            .with_zone_opts(47, 0.0, 0.0, false, (0.0, 0.0))
            .with_slow(slow, 0)
            .with_zone_end(0.0, 0, 0, true)
            .with_minion_mult(0.5)
            .with_mark(marks::GOOP, 1, seconds_to_ticks(4.0)),
            aim,
            aim,
        );
    }
    Ok(true)
}

fn skaarf_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(target, 9.0);
    let v = ctx.vars("Ability__Skaarf__B", rank);
    let burst =
        v.var_cp("Damage", [60.0, 105.0, 150.0, 195.0, 240.0], 0.7) * ctx.talent_dmg_mult(slot);
    let dot = v.var_cp("DamageOverTime", [40.0, 70.0, 100.0, 130.0, 160.0], 0.5)
        * ctx.talent_dmg_mult(slot);
    let slow = v.var("Slow", [0.4; 5]);
    let dur = v.var("Duration", [8.0, 8.0, 8.0, 8.0, 10.0]);
    for j in ctx.enemies_in_radius(center, 3.2, false) {
        ctx.deal_damage(j, burst * 0.35, DamageSchool::Crystal, 0.0, false);
        ctx.add_mark(j, marks::GOOP, 1, 1, 4.5);
    }
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            3.2,
            TICK_HZ / 2,
            ctx.tick + TICK_HZ / 2,
            ctx.tick + seconds_to_ticks(dur),
            dot * 0.5,
            DamageSchool::Crystal,
        )
        .with_zone_opts(47, 0.0, 0.0, false, (0.0, 0.0))
        .with_slow(slow, 0)
        .with_zone_end(burst * 0.65, 0, 0, false)
        .with_minion_mult(0.5)
        .with_mark(marks::GOOP, 1, seconds_to_ticks(4.5)),
        center,
        center,
    );
    Ok(true)
}

fn skaarf_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let flash = ctx.talent_special() == TalentSpecial::SkaarfFastFlashFire;
    let (dur, ms) = {
        let v = ctx.vars("Ability__Skaarf__C", rank);
        (
            if flash {
                1.8
            } else {
                v.var3("CHANNEL_DUR", [3.0; 3])
            },
            v.var3("SPEED_BOOST", [1.0; 3]),
        )
    };
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur + 1.0);
    ctx.grant_fortified(ctx.caster, 220.0, dur + 1.0);
    let eff = PrimitiveEffect::channel_beam(
        ValueSpec::constant(dur),
        if flash { 10.0 } else { 6.0 },
        ValueSpec::constant(7.5),
        2.6,
        ValueSpec::var_cp(
            "DAMAGE_PER_SECOND",
            [300.0, 475.0, 650.0, 650.0, 650.0],
            1.5,
        ),
        DamageKind::Crystal,
    )
    .with_slow(ValueSpec::var3("SLOW", [0.35; 3]), ValueSpec::zero())
    .with_beam_opts(false, false, false, ValueSpec::constant(0.25), 0.2)
    .with_minion_mult(0.5);
    ctx.exec_primitives("Ability__Skaarf__C", slot, rank, target, &[eff]);
    Ok(true)
}

pub(super) static SKAARF: HeroKitSpec = HeroKitSpec::new(
    T::Skaarf,
    HeroicPerkSpec::new("Perk__Skaarf").on_attack(skaarf_perk_attack),
    slot(T::Skaarf, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(11.5))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_exec(skaarf_a_cast),
    slot(T::Skaarf, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(9.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_exec(skaarf_b_cast),
    slot(T::Skaarf, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.8))
        .with_range(ValueSpec::constant(7.5))
        .with_cost(ValueSpec::var3("Energy Cost", [100.0, 125.0, 150.0]))
        .with_exec(skaarf_c_cast),
);

// ============================================================================
// 48. Skye (tid=265)
// ============================================================================

fn skye_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.entities.hp(target_idx) <= 0.0 {
        return (0.0, DamageSchool::Weapon);
    }
    let tid = ctx.room.entities[target_idx].id;
    if let Some(previous) = ctx
        .kit()
        .map(|k| k.lock_target_id)
        .filter(|&id| id != tid)
        .and_then(|id| ctx.room.index(id))
    {
        ctx.consume_mark(previous, marks::SKYE_LOCK);
    }
    let b_rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    let bonus_dur = if b_rank > 0 {
        ctx.var(
            "Ability__Skye__B",
            b_rank,
            "LockOnDurationBonus",
            [1.0, 1.5, 2.0, 2.5, 4.0],
        )
    } else {
        0.0
    };
    let tick = ctx.tick;
    let k = ctx.kit_or_insert();
    k.lock_target_id = tid;
    k.lock_target_until = tick + seconds_to_ticks(3.5 + bonus_dur);
    ctx.add_mark(target_idx, marks::SKYE_LOCK, 1, 1, 3.5 + bonus_dur);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.4, 2.0);
    (0.0, DamageSchool::Weapon)
}

/// Native `Ability__Skye__A` Forward Barrage channel layout on `HeroKitState`:
/// `timers[0]` holds the channel end tick, `timers[1]` the next shot tick,
/// `counters[0]` the shots still to fire, `counters[1]` the shot interval in
/// ticks, and `values` the per-shot damage, aim direction, and slow ticks.
/// The channel re-arms slot A until its end tick, so pressing A again resolves
/// the `A_Cancel` variant and stops the remaining shots.
fn skye_spawn_barrage_shot(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    per_shot: f32,
    slow_ticks: u64,
    origin: Position,
    end: Position,
) {
    let mut p = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        (16.0 / TICK_HZ as f32).max(0.5),
        1.3,
        per_shot,
        DamageSchool::Crystal,
    )
    .with_repeat_mult(0.75)
    .with_slow(0.2, slow_ticks)
    .with_minion_mult(0.7);
    if ctx.talent_special() == TalentSpecial::SkyePiercingBarrage {
        p = p.with_piercing();
    }
    ctx.spawn_effect(p, origin, end);
}

fn skye_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = 9.0 + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let v = ctx.vars("Ability__Skye__A", rank);
    let dps = v.var_scaled(
        "DamagePerSecond",
        [140.0, 180.0, 220.0, 260.0, 340.0],
        1.8,
        1.2,
        0.0,
        0.0,
    ) * ctx.talent_dmg_mult(slot);
    let dur = v.var("Duration", [3.0; 5]);
    let shots_per_second = v.var("ShotsPerSecond", [10.0; 5]);
    let slow_ticks = seconds_to_ticks(dur * 0.5);
    let interval = ((TICK_HZ as f32 / shots_per_second.max(1.0)).round() as u64).max(1);
    let shots = ((shots_per_second * dur).round() as u32).max(1);
    let per_shot = dps / shots_per_second.max(1.0);
    let (origin, dir, end) = ctx.aim_ray(target, range);
    skye_spawn_barrage_shot(ctx, slot, rank, per_shot, slow_ticks, origin, end);
    let tick = ctx.tick;
    let k = ctx.kit_or_insert();
    k.timers[0] = tick + seconds_to_ticks(dur);
    k.timers[1] = tick + interval;
    k.counters[0] = shots.saturating_sub(1);
    k.counters[1] = u32::try_from(interval).unwrap_or(2);
    k.values[0] = per_shot;
    k.values[1] = dir.0;
    k.values[2] = dir.1;
    k.values[3] = slow_ticks as f32;
    k.recast_until[AbilitySlot::A.idx()] = k.timers[0];
    Ok(true)
}

/// Pressing A again stops the pending shots. The channel's recast window is kept
/// open on purpose so the generic recast release path does not restart slot A's
/// already-running cast cooldown.
fn skye_a_cancel(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let tick = ctx.tick;
    if let Some(k) = ctx.kit_mut()
        && k.counters[0] > 0
        && tick < k.timers[0]
    {
        k.counters[0] = 0;
        k.timers[0] = 0;
        k.timers[1] = 0;
    }
    Ok(true)
}

/// Per-tick Forward Barrage upkeep: fire the next bullet from the current
/// position along the locked aim direction at the native shot cadence.
fn skye_barrage_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if let Some((id, until)) = ctx.kit().map(|k| (k.lock_target_id, k.lock_target_until))
        && id != 0
    {
        let rank = ctx.room.entities.ability_ranks(ctx.caster)[2];
        let range = 10.0
            + if rank == 0 {
                0.0
            } else {
                ctx.vars("Ability__Skye__C", rank)
                    .var3("LockOnMaxDistanceBonus", [2.0, 3.0, 4.0])
            };
        let locked = ctx.room.index(id);
        if ctx.tick >= until
            || locked.is_none_or(|j| {
                ctx.room.entities.hp(j) <= 0.0
                    || ctx.caster_pos().dist(ctx.room.entities.position(j)) > range
            })
        {
            if let Some(j) = locked {
                ctx.consume_mark(j, marks::SKYE_LOCK);
            }
            let k = ctx.kit_or_insert();
            k.lock_target_id = 0;
            k.lock_target_until = 0;
        }
    }
    let tick = ctx.tick;
    let Some((end, next, remaining, interval)) = ctx
        .kit()
        .map(|k| (k.timers[0], k.timers[1], k.counters[0], k.counters[1]))
    else {
        return;
    };
    if end == 0 {
        return;
    }
    if tick >= end {
        if let Some(k) = ctx.kit_mut() {
            k.timers[0] = 0;
            k.counters[0] = 0;
        }
        ctx.clear_recast(AbilitySlot::A);
        return;
    }
    if remaining == 0 || tick < next {
        return;
    }
    let (per_shot, dx, dy, slow_ticks) = {
        let Some(k) = ctx.kit() else {
            return;
        };
        (k.values[0], k.values[1], k.values[2], k.values[3])
    };
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::A.idx()].max(1);
    let range = 9.0 + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let origin = ctx.caster_pos();
    let end = clamp_map_pos(Position {
        x: origin.x + dx * range,
        y: origin.y + dy * range,
    });
    skye_spawn_barrage_shot(
        ctx,
        AbilitySlot::A,
        rank,
        per_shot,
        slow_ticks as u64,
        origin,
        end,
    );
    let k = ctx.kit_or_insert();
    k.counters[0] = remaining.saturating_sub(1);
    k.timers[1] = tick + u64::from(interval).max(1);
}

fn skye_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let dest = ctx.resolve_target_pos(target, 10.0);
    let Some(locked) = ctx
        .kit()
        .and_then(|k| ctx.room.index(k.lock_target_id))
        .filter(|&i| ctx.room.entities.hp(i) > 0.0)
    else {
        return Ok(false);
    };
    let origin = ctx.caster_pos();
    let lock_pos = ctx.room.entities.position(locked);
    let v = ctx.vars("Ability__Skye__B", rank);
    let dmg = v.dmg_cp(0, [90.0, 150.0, 210.0, 270.0, 330.0], 1.0);
    let aoe_r = v.var("MissileAOERadius", [2.2; 5]);
    let reset_pct = v.var("AbilityAreset", [0.4, 0.55, 0.7, 0.85, 1.0]);
    let dash_speed = v.var("DashSpeed", [18.0; 5]);
    let count = v.var("NumberOfShots", [4.0; 5]).round().max(1.0) as u32;
    let flight = v.var("ShotTravelTime", [0.7; 5]);
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, dash_speed, 0.0);
    for i in 1..=count {
        let fraction = i as f32 / count as f32;
        let center = super::lerp_pos(origin, lock_pos, fraction);
        ctx.spawn_effect_with_projectile(
            KitEffectKind::delayed_blast(
                slot.idx() as u8,
                ctx.tick + seconds_to_ticks(flight),
                aoe_r,
                dmg,
                DamageSchool::Crystal,
            )
            .with_minion_mult(0.7),
            center,
            center,
            Some(crate::ProjectileDefinition::SkyeSuriStrike),
        );
    }
    ctx.reduce_slot_cd(AbilitySlot::A, 6.0 * reset_pct);
    if ctx.talent_special() == TalentSpecial::SkyeSuriGrantsSpeed {
        let ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.5);
        let dur = ctx.talent_mod("BONUS_MOVESPEED_DURATION").unwrap_or(3.0);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur);
    }
    Ok(true)
}

fn skye_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Skye__C", rank);
    let center = ctx.resolve_target_pos(
        target,
        10.0 + v.var3("LockOnMaxDistanceBonus", [2.0, 3.0, 4.0]),
    );
    let delay = v.var3("DELAY", [1.3; 3]);
    let dur = v.var3("Duration", [2.0, 3.0, 4.0]);
    let slow = v.var3("SlowMagnitude", [0.55, 0.6, 0.65]);
    let stun = v.var3("STUN_DURATION", [0.5; 3]);
    let damage = v.dmg3_cp(0, [250.0, 300.0, 350.0], 0.5);
    let locked = ctx
        .kit()
        .and_then(|k| ctx.room.index(k.lock_target_id))
        .map_or(center, |i| ctx.room.entities.position(i));
    let cluster_range = v.var3("Cluster Missile Range", [2.0; 3]);
    let (dx, dy) = unit_dir(locked, center);
    let cluster = locked.dist(center) <= cluster_range;
    let offsets: &[f32] = if cluster { &[0.0] } else { &[-2.5, 0.0, 2.5] };
    for &offset in offsets {
        let point = clamp_pos(Position {
            x: center.x - dy * offset,
            y: center.y + dx * offset,
        });
        let radius = if cluster { 3.5 } else { 1.65 };
        let modifier = if cluster { 1.0 } else { 0.6 };
        ctx.spawn_effect_with_projectile(
            KitEffectKind::delayed_blast(
                slot.idx() as u8,
                ctx.tick + seconds_to_ticks(delay),
                radius,
                damage * modifier,
                DamageSchool::Crystal,
            )
            .with_cc(seconds_to_ticks(stun), 0, 0)
            .with_slow(slow, seconds_to_ticks(dur))
            .with_minion_mult(0.7),
            point,
            point,
            Some(crate::ProjectileDefinition::SkyeDeathFromAbove),
        );
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                radius,
                TICK_HZ / 2,
                ctx.tick + seconds_to_ticks(delay),
                ctx.tick + seconds_to_ticks(delay + dur),
                damage * modifier * 0.25,
                DamageSchool::Crystal,
            )
            .with_slow(slow, 0)
            .with_minion_mult(0.7),
            point,
            point,
        );
    }
    Ok(true)
}

static SKYE_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::A2,
    // The stop variant keeps slot A's own range so post-cast readers (bot audits,
    // catalog clamps) still resolve the barrage's aim domain, not a shrunken default.
    sub("Ability__Skye__A_Cancel", CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(9.0))
        .with_exec(skye_a_cancel),
)];

pub(super) static SKYE: HeroKitSpec = HeroKitSpec::new(
    T::Skye,
    HeroicPerkSpec::new("Perk__Skye")
        .on_attack(skye_perk_attack)
        .on_tick(skye_barrage_tick),
    slot(T::Skye, S::A, CastTargeting::Directional)
        .with_cd(ValueSpec::var("Cooldown", [6.0, 6.0, 6.0, 6.0, 5.0]))
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(9.0))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [40.0, 50.0, 60.0, 70.0, 80.0],
        ))
        .with_exec(skye_a_cast),
    slot(T::Skye, S::B, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(10.0))
        .with_cost(ValueSpec::var("Energy Cost", [70.0; 5]))
        .with_gate(CastGate::RequiresLockedTarget)
        .with_exec(skye_b_cast),
    slot(T::Skye, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::constant(12.0))
        .with_cost(ValueSpec::var3("Energy Cost", [70.0, 90.0, 110.0]))
        .with_charges(
            ValueSpec::var3("CHARGES", [1.0; 3]),
            ValueSpec::constant(1.0),
        )
        .with_gate(CastGate::RequiresLockedTarget)
        .with_exec(skye_c_cast),
)
.with_variants(SKYE_VARIANTS);

// ============================================================================
// 51. Varya (tid=413)
// ============================================================================

fn varya_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if !ctx.kit().is_some_and(|k| k.stationary_ticks >= 6) {
        return (0.0, DamageSchool::Weapon);
    }
    let chain_bonus = usize::from(ctx.room.entities.ability_ranks(ctx.caster)[2]);
    let cp = ctx.eval_inputs().cp;
    let tpos = ctx.room.entities.position(target_idx);
    let bounce_dmg = 20.0 + cp * 0.25;
    let targets: Vec<usize> = ctx
        .enemies_in_radius(tpos, 4.5, false)
        .into_iter()
        .filter(|&j| j != target_idx)
        .take(1 + chain_bonus)
        .collect();
    for j in targets {
        ctx.deal_damage(j, bounce_dmg, DamageSchool::Crystal, 0.0, false);
    }
    (20.0 + cp * 0.35, DamageSchool::Crystal)
}

fn varya_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.var(
        "Ability__Varya__A",
        rank,
        "Range",
        [12.0, 12.0, 12.0, 12.0, 14.0],
    ) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let (origin, _, end) = ctx.aim_ray(target, range);
    let impact_dmg = ctx.dmg_cp(
        "Ability__Varya__A",
        rank,
        0,
        [70.0, 110.0, 150.0, 190.0, 230.0],
        1.4,
    ) * ctx.talent_dmg_mult(slot);
    let chain_dmg = ctx.dmg_cp(
        "Ability__Varya__A",
        rank,
        1,
        [60.0, 95.0, 130.0, 165.0, 200.0],
        1.3,
    ) * ctx.talent_dmg_mult(slot);
    let stun = if ctx.talent_special() == TalentSpecial::VaryaSpearStuns {
        ctx.talent_mod("STUN_DURATION").unwrap_or(0.12)
    } else {
        0.0
    };
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            24.0 / TICK_HZ as f32,
            1.1,
            impact_dmg,
            DamageSchool::Crystal,
        )
        .with_splash(chain_dmg * 0.75, 4.5)
        .with_cc(seconds_to_ticks(stun), 0, 0)
        .with_minion_mult(0.7),
        origin,
        end,
    );
    Ok(true)
}

fn varya_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let is_recast = slot == AbilitySlot::B
        && ctx
            .kit()
            .is_some_and(|k| k.step_stage[1] == 1 && ctx.tick < k.recast_until[1]);
    let range = ctx.var(
        "Ability__Varya__B_Move",
        rank,
        "Range",
        [4.5, 4.5, 4.5, 4.5, 6.5],
    );
    let dest = ctx.resolve_target_pos(target, range);
    ctx.move_self(dest);
    let (search_r, dmg, bar_pct, window) = {
        let v = ctx.vars("Ability__Varya__B", rank);
        (
            v.var("TARGET_SEARCH_RADIUS", [7.3, 7.3, 7.3, 7.3, 8.3]),
            v.dmg_cp(0, [40.0, 70.0, 100.0, 130.0, 190.0], 0.6)
                * ctx.talent_dmg_mult(AbilitySlot::B),
            v.var("BARRIER_PER_STRIKE", [0.03; 5]) * ctx.talent_barrier_mult(AbilitySlot::B),
            v.var("REDASH_WINDOW", [1.8; 5]),
        )
    };
    let hits: Vec<usize> = ctx
        .enemies_in_radius(dest, search_r, false)
        .into_iter()
        .take(3)
        .collect();
    for &j in &hits {
        ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    }
    if !hits.is_empty() {
        let amt = ctx.room.entities.max_hp(ctx.caster) * bar_pct * hits.len() as f32;
        ctx.grant_barrier(ctx.caster, amt, 2.0, None);
    }
    if is_recast {
        ctx.clear_recast(AbilitySlot::B);
    } else {
        ctx.open_recast(AbilitySlot::B, 1, 0, window);
    }
    Ok(true)
}

fn varya_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Varya__C", rank);
    let strike_dmg = v.var_cp(
        "PER_STRIKE_DAMAGE",
        [120.0, 180.0, 240.0, 240.0, 240.0],
        0.75,
    ) * ctx.talent_dmg_mult(slot);
    let rad = v.var3("PER_STRIKE_RADIUS", [1.6, 1.8, 2.0]);
    let strikes = if ctx.talent_special() == TalentSpecial::VaryaExtraGlobalStrikes {
        3
    } else {
        2
    };
    let caster_team = ctx.caster_team();
    let targets: Vec<Position> = (0..ctx.room.entities.len())
        .filter(|&j| {
            let e = &ctx.room.entities[j];
            e.kind == Kind::Hero && e.team != caster_team && ctx.room.entities.hp(j) > 0.0
        })
        .map(|j| ctx.room.entities.position(j))
        .collect();
    for pos in targets {
        for s in 0..strikes {
            let delay = 0.8 + s as f32 * 0.7;
            let mult = if s == 0 { 1.0 } else { 0.5 };
            ctx.spawn_effect(
                KitEffectKind::delayed_blast(
                    slot.idx() as u8,
                    ctx.tick + seconds_to_ticks(delay),
                    rad,
                    strike_dmg * mult,
                    DamageSchool::Crystal,
                )
                .with_minion_mult(0.5),
                pos,
                pos,
            );
        }
    }
    Ok(true)
}

static VARYA_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::B2,
    sub("Ability__Varya__B_Move", CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("Range", [4.5, 4.5, 4.5, 4.5, 6.5]))
        .with_cd(ValueSpec::constant(1.0))
        .with_exec(varya_b_cast),
)];

pub(super) static VARYA: HeroKitSpec = HeroKitSpec::new(
    T::Varya,
    HeroicPerkSpec::new("Perk__Varya").on_attack(varya_perk_attack),
    slot(T::Varya, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::var("Range", [12.0, 12.0, 12.0, 12.0, 14.0]))
        .with_cost(ValueSpec::constant(60.0))
        .with_exec(varya_a_cast),
    slot(T::Varya, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.25))
        .with_range(ValueSpec::constant(6.5))
        .with_cost(ValueSpec::constant(60.0))
        .with_exec(varya_b_cast),
    slot(T::Varya, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.6))
        .with_range(ValueSpec::constant(180.0))
        .with_cost(ValueSpec::constant(120.0))
        .with_passive(
            BuffStatKind::AttackSpeed,
            ValueSpec::var3("PASSIVE_ASPD_BONUS", [0.1, 0.2, 0.3]),
        )
        .with_exec(varya_c_cast),
)
.with_variants(VARYA_VARIANTS);

// ============================================================================
// 54. Warhawk (tid=916)
// ============================================================================

fn warhawk_perk_cast(ctx: &mut HeroKitContext<'_, '_>, _s: AbilitySlot, _r: u8, _t: CastTarget) {
    let inputs = ctx.eval_inputs();
    let bonus = 30.0 + inputs.wp * 0.35 + inputs.cp * 0.4;
    ctx.empower_next_attacks(1, bonus, false, 0.0, 0.0, 0.0, 0.0, 5.0);
    ctx.add_buff(ctx.caster, BuffStatKind::AttackRange, 3.0, 5.0);
}

fn warhawk_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = ctx.var("Ability__Warhawk__A", rank, "RANGE", [9.0; 5]);
    let (origin, (dx, dy), end) = ctx.aim_ray(target, range);
    let dmg = ctx.dmg(
        "Warhawk_A_Damage",
        rank,
        0,
        [95.0, 145.0, 195.0, 245.0, 345.0],
        (1.25, 0.8, 0.0),
    ) * ctx.talent_dmg_mult(slot);
    ctx.spawn_effect(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            24.0 / TICK_HZ as f32,
            1.4,
            dmg,
            DamageSchool::Weapon,
        )
        .with_splash(dmg * 0.6, 2.5)
        .with_minion_mult(0.7),
        origin,
        end,
    );
    let (back, dash_dur) = if ctx.talent_special() == TalentSpecial::WarhawkRocketMoreKnockback {
        let kb_str = ctx.talent_mod("KNOCKBACK_STRING");
        let kb_raw = ctx.talent_mod("KNOCKBACK").map(f32::abs);
        let dur = ctx.talent_mod("DASH_DURATION").unwrap_or(0.3).max(0.05);
        (kb_raw.or(kb_str).unwrap_or(6.0), dur)
    } else {
        (4.0, 0.25)
    };
    let dest = clamp_pos(Position {
        x: origin.x - dx * back,
        y: origin.y - dy * back,
    });
    ctx.move_self(dest);
    let landed = ctx.caster_pos();
    let moved = origin.dist(landed);
    if moved > 0.05 {
        ctx.emit_forced_move(
            ctx.caster_id(),
            crate::ForcedMoveKind::Dash,
            origin,
            landed,
            (moved / dash_dur).max(1.0),
            0.0,
            dash_dur,
        );
    }
    Ok(true)
}

fn warhawk_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let is_detonate =
        slot == AbilitySlot::B && ctx.mark_stacks(ctx.caster, marks::WARHAWK_GRENADE_OUT) > 0;
    let (dmg, stun, range, dur) = {
        let v = ctx.vars("Ability__Warhawk__B", rank);
        (
            v.dmg_cp(0, [150.0, 225.0, 300.0, 375.0, 525.0], 0.4)
                * ctx.talent_dmg_mult(AbilitySlot::B),
            v.var("STUN_DURATION", [0.5, 0.5, 0.5, 0.5, 1.0]),
            v.var("RANGE", [9.0; 5]),
            v.var("DURATION", [5.0; 5]),
        )
    };
    if is_detonate {
        ctx.consume_mark(ctx.caster, marks::WARHAWK_GRENADE_OUT);
        ctx.clear_recast(AbilitySlot::B);
        let center = ctx
            .pop_owned_effect(|eff| {
                matches!(eff.kind, KitEffectKind::GroundZone { zone_kind: 54, .. })
            })
            .map_or_else(|| ctx.resolve_target_pos(target, 9.0), |e| e.position);
        for j in ctx.enemies_in_radius(center, 3.6, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_stun(j, stun);
            ctx.knockback(j, center, 2.5, stun);
        }
        if ctx.talent_special() == TalentSpecial::WarhawkGrenadeHealsAllies {
            let heal = ctx.talent_mod("HEAL_AMOUNT").unwrap_or(250.0)
                * ctx.talent_heal_mult(AbilitySlot::B);
            for a in ctx.allies_in_radius(center, 3.6, true, true) {
                ctx.heal_unit(a, heal);
            }
        }
        return Ok(true);
    }

    let center = ctx.resolve_target_pos(target, range);
    ctx.add_mark(ctx.caster, marks::WARHAWK_GRENADE_OUT, 1, 1, dur);
    ctx.open_recast(AbilitySlot::B, 1, 0, dur);
    ctx.spawn_effect(
        KitEffectKind::ground_zone(
            1,
            3.5,
            TICK_HZ,
            ctx.tick + seconds_to_ticks(dur),
            ctx.tick + seconds_to_ticks(dur),
            0.0,
            DamageSchool::Crystal,
        )
        .with_zone_opts(54, 0.0, 0.0, false, (0.0, 0.0))
        .with_zone_end(dmg, 0, seconds_to_ticks(stun), false)
        .with_minion_mult(0.7),
        center,
        center,
    );
    Ok(true)
}

fn warhawk_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Warhawk__C", rank);
    let center = ctx.resolve_target_pos(target, v.var3("RANGE", [18.0; 3]));
    let impact = ctx.dmg3(
        "Ability__Warhawk__C",
        rank,
        0,
        [150.0, 200.0, 250.0],
        (0.7, 2.0, 0.0),
    ) * ctx.talent_mod("IMPACT_DAMAGE_MODIFIER").unwrap_or(1.0);
    let burn = ctx.dmg3_cp("Ability__Warhawk__C", rank, 1, [180.0, 240.0, 300.0], 1.0)
        * ctx.talent_mod("BURN_DAMAGE_MODIFIER").unwrap_or(1.0);
    let dur = v.var3("DURATION", [8.0; 3]);
    let slow = v.var3("SLOW_STRENGTH", [0.25, 0.35, 0.45]);
    let count = if ctx.talent_special() == TalentSpecial::WarhawkFiveBarrageMissiles {
        5
    } else {
        3
    };
    for idx in 0..count {
        let offset = (idx as f32 - (count - 1) as f32 * 0.5) * 2.2;
        let pos = clamp_pos(Position {
            x: center.x + offset,
            y: center.y,
        });
        for j in ctx.enemies_in_radius(pos, 2.8, false) {
            ctx.deal_damage(j, impact, DamageSchool::Weapon, 0.0, false);
        }
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                2.8,
                TICK_HZ / 2,
                ctx.tick + TICK_HZ / 2,
                ctx.tick + seconds_to_ticks(dur),
                (burn / dur) * 0.5,
                DamageSchool::Crystal,
            )
            .with_zone_opts(55, 0.0, 0.0, false, (0.0, 0.0))
            .with_slow(slow, 0)
            .with_minion_mult(0.67),
            pos,
            pos,
        );
    }
    Ok(true)
}

static WARHAWK_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::B2,
    sub("Ability__Warhawk__B_Detonate", CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(9.0))
        .with_cd(ValueSpec::constant(3.0))
        .with_exec(warhawk_b_cast),
)];

pub(super) static WARHAWK: HeroKitSpec = HeroKitSpec::new(
    T::Warhawk,
    HeroicPerkSpec::new("Perk__Warhawk").on_cast(warhawk_perk_cast),
    slot(T::Warhawk, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [9.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [30.0, 35.0, 40.0, 45.0, 50.0],
        ))
        .with_exec(warhawk_a_cast),
    slot(T::Warhawk, S::B, CastTargeting::GroundPoint)
        .with_range(ValueSpec::var("RANGE", [9.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(warhawk_b_cast),
    slot(T::Warhawk, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.25))
        .with_range(ValueSpec::var3("RANGE", [18.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_exec(warhawk_c_cast),
)
.with_variants(WARHAWK_VARIANTS);
