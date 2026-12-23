//! Mage hero kit specifications (11 heroes).

#[allow(unused_imports)]
use super::{S, T, alt_slot, clamp_pos, has_nearby_active_zone, slot, sub, unit_dir, variant};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::summon::{Formation, Group, Spec as Summon, Species};
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, HomingImpact, KitEffect, KitEffectKind,
    MarkKind, PrimitiveEffect, ProjectileImpact, ResourceKind, ValueSpec, clamp_map_pos, marks,
    seconds_to_ticks,
};
use crate::heroes::native::celeste::Blast;
use crate::heroes::native::varya;
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, ProjectileDefinition, TICK_HZ};
use halcyon_data::CombatChildTemplate as Child;

// ============================================================================
// 10. Celeste (tid=285)
// ============================================================================

const CELESTE_STAR_ZONE: u8 = 1;
const JULIAS_LIGHT_SECONDS: f32 = 1.5;

fn celeste_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.entities[target_idx].kind == Kind::Hero {
        ctx.apply_reveal(target_idx, JULIAS_LIGHT_SECONDS);
        // Capture 8033dd36 #4126..28 grants the sight right after the damage.
        let source = ctx.caster_id();
        let target = ctx.room.entities[target_idx].id;
        ctx.after_impact(crate::HeroAbilityEvent::CelesteJuliasLightSight {
            source,
            target,
            duration: JULIAS_LIGHT_SECONDS,
        });
    }
    (0.0, DamageSchool::Crystal)
}

/// Basic-attack delay after a Heliogenesis cast, before attack speed.
const CELESTE_HELIOGENESIS_ATTACK_RECOVERY_SECONDS: f32 = 0.35;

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
    let radius = ctx.var("Ability__Celeste__A", rank, "Star AOE Range", [2.1; 5]);
    let minion_mult = 1.
        - ctx.var(
            "Ability__Celeste__A",
            rank,
            "MINION_DAMAGE_REDUCTION",
            [0.5; 5],
        );
    let structure_reduction = ctx.var(
        "Ability__Celeste__A",
        rank,
        "OutOfRange Structure Reduction",
        [0.33; 5],
    );
    let star = |nova| Blast::Star {
        nova,
        minion_mult,
        structure_reduction,
    };
    let tick = ctx.tick;
    let is_formed_star = |eff: &KitEffect| {
        matches!(eff.kind, KitEffectKind::GroundZone { zone_kind: CELESTE_STAR_ZONE, end_tick, .. } if end_tick > tick)
            && eff.child.is_some_and(|child| tick >= child.visible_from)
    };
    if let Some(first) =
        ctx.pop_owned_effect(|eff| is_formed_star(eff) && eff.position.dist(pos) <= radius)
    {
        ctx.events.push(
            crate::HeroAbilityEvent::CelesteSupernova {
                source: ctx.caster_id(),
                position: pos,
            }
            .into(),
        );
        let mut stars = vec![first.position];
        if ctx.talent_special() == TalentSpecial::CelesteChainSupernova {
            stars.extend(
                ctx.pop_all_owned_effects(|eff| is_formed_star(eff))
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
        let delay = ctx.var("Ability__Celeste__A", rank, "Nova Damage Delay", [0.4; 5]);
        let nova_radius = ctx.var("Ability__Celeste__A", rank, "Nova AOE Range", [3.5; 5]);
        for det_pos in stars {
            ctx.spawn_effect(
                KitEffectKind::CelesteBlast {
                    release_tick: ctx.tick + seconds_to_ticks(delay),
                    radius: nova_radius,
                    damage: nova * ctx.talent_dmg_mult(slot),
                    blast: star(true),
                },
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
        let impact_tick = ctx.tick
            + seconds_to_ticks(ctx.var("Ability__Celeste__A", rank, "Star Damage Delay", [0.6; 5]));
        let star_dur = ctx.var(
            "Ability__Celeste__A",
            rank,
            "Celeste Star Duration",
            [10.; 5],
        ) + ctx.talent_mod("BONUS_DURATION").unwrap_or(0.0);
        // ARAL 01 #3493..3497: the ten-second lifetime starts at
        // placement. The forming star is visible but cannot detonate.
        let expiry = ctx.tick + seconds_to_ticks(star_dur);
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
            KitEffectKind::CelesteBlast {
                release_tick: impact_tick,
                radius,
                damage: impact_dmg,
                blast: star(false),
            },
            pos,
            pos,
        );
        ctx.spawn_child_effect(
            KitEffectKind::ground_zone(
                0,
                radius,
                dot_interval,
                impact_tick + dot_interval,
                expiry,
                dot_dps,
                DamageSchool::Crystal,
            )
            .with_zone_opts(CELESTE_STAR_ZONE, 0.0, 0.0, false, (0.0, 0.0))
            .with_minion_mult(minion_mult),
            pos,
            pos,
            Child::CelesteStar,
            impact_tick,
            expiry,
        );
    }
    let recovery = crate::HeroAbilityEvent::CelesteHeliogenesisRecovery {
        source: ctx.caster_id(),
        seconds: CELESTE_HELIOGENESIS_ATTACK_RECOVERY_SECONDS / ctx.total_attack_speed(),
    };
    ctx.events.push(recovery.into());
    Ok(true)
}

// ARAL 01 #9932..9937 projects an 8.823-unit tap to exactly 8.
const CELESTE_CORE_RANGE: f32 = 8.;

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
    let center = ctx.resolve_target_pos(target, CELESTE_CORE_RANGE);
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
        let release = ctx.tick + seconds_to_ticks(delay);
        ctx.spawn_child_effect(
            KitEffectKind::CelesteBlast {
                release_tick: release,
                radius: rad,
                damage: dmg,
                blast: Blast::Collapse {
                    stun_ticks: seconds_to_ticks(stun),
                },
            },
            p,
            p,
            Child::CelesteCore,
            ctx.tick,
            release,
        );
    }
    Ok(true)
}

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
        .with_range(ValueSpec::constant(CELESTE_CORE_RANGE))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [100.0, 100.0, 100.0, 100.0, 0.0],
        ))
        .with_exec(celeste_b_cast),
    slot(T::Celeste, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::constant(150.0))
        .with_cost(ValueSpec::var3("Energy Cost", [150.0, 175.0, 200.0]))
        .with_exec(crate::heroes::native::celeste::solar_storm),
);

// ============================================================================
// 20. Ishtar (tid=922)
// ============================================================================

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
    let centers: Vec<_> = std::iter::once(ctx.caster_pos())
        .chain(ctx.summons(Species::LivingBlade).map(|(_, point)| point))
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

fn ishtar_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    const BLADE_DASH_SPEED: f32 = 24.0;
    const SUMMON: PrimitiveEffect = PrimitiveEffect::SummonPet(Summon {
        species: Species::LivingBlade,
        group: Group::Add { count: 1, limit: 4 },
        formation: Formation::Point,
        duration: ValueSpec::constant(15.),
        health: ValueSpec::constant(300.),
        damage: ValueSpec::var_cp("PET_DAMAGE", [10.; 5], 0.3),
        school: DamageKind::Crystal,
    });
    let ability = "Ability__Ishtar__A";
    let v = ctx.vars(ability, rank);
    let dest = ctx.resolve_target_pos(target, v.var("Range", [8.; 5]));
    let damage = v.var_cp("DASH_DAMAGE", [30., 60., 90., 120., 150.], 0.5);
    ctx.exec_primitives(
        ability,
        slot,
        rank,
        CastTarget::Point(ctx.caster_pos()),
        &[SUMMON],
    );
    // A later order takes over from the current actor position, including
    // when the previous sweep is still in flight.
    ctx.remove_owned_effects(|effect| {
        matches!(
            effect.kind,
            KitEffectKind::Projectile {
                impact: ProjectileImpact::IshtarBlade { .. },
                ..
            }
        )
    });
    let blades: Vec<_> = ctx.summons(Species::LivingBlade).collect();
    for (actor, position) in blades {
        ctx.spawn_effect(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                BLADE_DASH_SPEED / TICK_HZ as f32,
                1.2,
                damage,
                DamageSchool::Crystal,
            )
            .with_piercing()
            .with_minion_mult(0.5)
            .with_impact(ProjectileImpact::IshtarBlade { actor }),
            position,
            dest,
        );
    }
    Ok(true)
}

static ISHTAR_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::SummonPet(Summon {
        species: Species::LivingBlade,
        group: Group::Replace(4),
        formation: Formation::Ring,
        duration: ValueSpec::var3("C_DURATION", [8., 10., 12.]),
        health: ValueSpec::constant(400.),
        damage: ValueSpec::var_cp("PET_DAMAGE", [10.; 5], 0.3),
        school: DamageKind::Crystal,
    }),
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
        .with_exec(ishtar_a_cast),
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
        let shot = KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            1.2,
            dmg,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_slow(slow, seconds_to_ticks(slow_dur));
        if ctx.room.is_aral_lane() {
            // #5545/#5551: rank two with 15 CP deals 140 + 18 on minions.
            crate::heroes::native::karas::launch(
                ctx,
                shot,
                ProjectileDefinition::KarasGust,
                0,
                start,
                end,
            );
        } else {
            ctx.spawn_effect(shot.with_minion_mult(0.7), start, end);
        }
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
    let dest = ctx.resolve_target_pos(target, range);
    let duration = ctx
        .vars("Ability__Karas__B", rank)
        .var("FORWARD_DASH_TIME", [0.32; 5]);
    let heal = if ctx.talent_special() == TalentSpecial::KarasTwisterHeal {
        ctx.talent_mod("HEAL_ON_ATTACK").unwrap_or(125.) * ctx.talent_heal_mult(slot)
    } else {
        0.
    };
    ctx.launch_twister(dest, range, duration, dmg, heal);
    Ok(true)
}

fn karas_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Karas__C", rank);
    let range = v.var3("Range", [10.0; 3]);
    let speed = v.var3("SpeedBlade", [32.0; 3]);
    let radius = v.var3("AreaOfEffect", [2.5; 3]);
    let slow = v.var3("C_Slow", [0.12; 3]);
    let slow_duration = v.var3("C_Slow_Duration", [1.2; 3]);
    let damage = v.dmg3_cp(0, [175., 200., 225.], 0.5);
    let burst = v.dmg3_cp(1, [225., 275., 325.], 0.5);
    let (origin, _, end) = ctx.aim_ray(target, range);
    let always_burst = ctx.talent_special() == TalentSpecial::KarasDevilsDustAoE;
    for index in 0..(6 + 2 * u64::from(rank.clamp(1, 3))) {
        let area = always_burst || (index + 1).is_multiple_of(4);
        let mut shot = KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            0.8,
            if area { burst } else { damage },
            DamageSchool::Crystal,
        );
        if !ctx.room.is_aral_lane() {
            shot = shot
                .with_slow(slow, seconds_to_ticks(slow_duration))
                .with_minion_mult(0.7);
        }
        let definition = if area {
            shot = shot.with_splash(burst, radius);
            ProjectileDefinition::KarasDustBurst
        } else {
            ProjectileDefinition::KarasDustBlade
        };
        if ctx.room.is_aral_lane() {
            crate::heroes::native::karas::launch(ctx, shot, definition, index, origin, end);
        } else {
            ctx.spawn_effect(
                KitEffectKind::ScheduledProjectile {
                    release_tick: ctx.tick + index * seconds_to_ticks(0.2),
                    shot: Box::new(shot),
                    definition,
                },
                origin,
                end,
            );
        }
    }
    Ok(true)
}

pub(super) static KARAS: HeroKitSpec = HeroKitSpec::new(
    T::Karas,
    HeroicPerkSpec::new("Mistral Blade")
        .crystal_aa()
        .on_cast(karas_on_ability_cast),
    slot(T::Karas, S::A, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0, 7.5, 8.0, 8.5, 10.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 65.0, 70.0, 75.0, 80.0],
        ))
        .with_exec(karas_a_cast),
    slot(T::Karas, S::B, CastTargeting::Directional)
        // ARAL 04: the earliest of 16 launches is two server pulses after 0416.
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::var("Range", [7.0; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(karas_b_cast),
    slot(T::Karas, S::C, CastTargeting::Directional)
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
    if ctx.room.is_aral_lane()
        && matches!(
            ctx.room.entities[target_idx].kind,
            Kind::Tower | Kind::Armory | Kind::Crystal
        )
    {
        return (0., DamageSchool::Crystal);
    }
    let stacks = if sp == TalentSpecial::MagnusMarkNotConsumed {
        ctx.mark_stacks(target_idx, marks::ARCANE_MARK)
    } else {
        ctx.consume_mark(target_idx, marks::ARCANE_MARK)
    };
    if stacks > 0 {
        if ctx.room.is_aral_lane() {
            crate::heroes::native::magnus::perk(ctx, target_idx);
        } else {
            magnus_split(
                ctx,
                target_idx,
                AbilitySlot::A,
                ctx.room.entities.ability_ranks(ctx.caster)[0],
            );
        }
        let lvl = f32::from(ctx.room.entities.level(ctx.caster));
        if sp == TalentSpecial::MagnusHitReducesAllCdr && !ctx.room.is_aral_lane() {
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

pub(crate) fn magnus_apply_mark(ctx: &mut HeroKitContext<'_, '_>, target: usize) {
    if ctx.room.entities.hp(target) <= 0.0 {
        return;
    }
    let duration = magnus_mark_dur(ctx);
    ctx.add_mark(target, marks::ARCANE_MARK, 1, 1, duration);
    if ctx.talent_special() == TalentSpecial::MagnusMarkReveals {
        ctx.apply_reveal(target, duration);
    }
}

pub(crate) fn magnus_split(
    ctx: &mut HeroKitContext<'_, '_>,
    primary: usize,
    slot: AbilitySlot,
    rank: u8,
) {
    let v = ctx.vars("Ability__Magnus__A", rank.max(1));
    let damage = v.dmg_cp(1, [60., 110., 160., 210., 260.], 0.8) * ctx.talent_dmg_mult(slot);
    let speed = v.var("SPREAD_SHOTSPEED", [12.; 5]);
    let center = ctx.room.entities.position(primary);
    for target in ctx.enemies_in_radius(center, 3.5, false) {
        if target != primary {
            ctx.launch_homing(
                target,
                Some(primary),
                Some(slot),
                crate::ProjectileDefinition::MagnusSecondaryMissile,
                speed,
                HomingImpact::MagnusSecondaryMissile { damage },
            );
        }
    }
}

fn magnus_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        crate::heroes::native::magnus::cast(ctx, slot, rank, target);
        return Ok(true);
    }
    let v = ctx.vars("Ability__Magnus__A", rank);
    let (origin, _, end) = ctx.aim_ray(target, v.var("RANGE", [10., 10., 10., 10., 12.]));
    let shot = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        v.var("MAIN_SHOTSPEED", [20.; 5]) / TICK_HZ as f32,
        0.9,
        v.dmg_cp(0, [80., 140., 200., 260., 320.], 1.0),
        DamageSchool::Crystal,
    )
    .with_minion_mult(0.65)
    .with_impact(ProjectileImpact::MagnusMissile);
    ctx.spawn_effect(shot, origin, end);
    Ok(true)
}

pub(crate) fn magnus_oblivion(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    end: Position,
    rank: u8,
) {
    if ctx.room.is_aral_lane() {
        return crate::heroes::native::magnus::oblivion(ctx, origin, end, rank);
    }
    let v = ctx.vars("Ability__Magnus__C", rank);
    let damage = v.var_cp("DAMAGE", [250., 375., 500., 500., 500.], 1.2)
        * ctx.talent_dmg_mult(AbilitySlot::C);
    let marked_mult = 1.0 + v.var3("MARKED_MULTIPLIER", [0.5; 3]);
    let a_rank = ctx.room.entities.ability_ranks(ctx.caster)[0];
    for target in ctx.enemies_in_radius(origin, origin.dist(end) + 2.0, false) {
        let pos = ctx.room.entities.position(target);
        if crate::heroes::engine::point_to_segment_dist(pos, origin, end) > 2.0 {
            continue;
        }
        let marked = ctx.consume_mark(target, marks::ARCANE_MARK) > 0;
        let unit_mult = if ctx.room.entities[target].kind == Kind::Hero {
            1.0
        } else {
            0.5
        };
        ctx.deal_damage(
            target,
            damage * unit_mult * if marked { marked_mult } else { 1.0 },
            DamageSchool::Crystal,
            0.0,
            false,
        );
        if marked
            || ctx.room.entities.hp(target) <= 0.0 && ctx.room.entities[target].kind == Kind::Hero
        {
            magnus_split(ctx, target, AbilitySlot::C, a_rank);
        } else {
            magnus_apply_mark(ctx, target);
            if ctx.room.entities[target].kind == Kind::Hero {
                ctx.add_mark(target, marks::MAGNUS_OBLIVION_HIT, 1, 1, 0.3);
            }
        }
    }
}

fn magnus_oblivion_kill(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    killed: bool,
    is_hero: bool,
) {
    // The C death checker also triggers on an assist within its 0.3 s window.
    if is_hero
        && (killed || ctx.room.is_aral_lane())
        && ctx.consume_mark(target, marks::MAGNUS_OBLIVION_HIT) > 0
    {
        if ctx.room.is_aral_lane() {
            return crate::heroes::native::magnus::spread(ctx, target);
        }
        let a_rank = ctx.room.entities.ability_ranks(ctx.caster)[0];
        magnus_split(ctx, target, AbilitySlot::C, a_rank);
    }
}

fn magnus_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Magnus__C", rank);
    let (origin, _, end) = ctx.aim_ray(target, v.var3("RANGE", [22.; 3]));
    let delay = v.var3("CAST_DELAY", [1.; 3]);
    // #14862..14956. The cast's first frame counts toward the delay.
    let delay = if ctx.room.is_aral_lane() {
        delay - 0.1
    } else {
        delay
    };
    ctx.spawn_effect(
        KitEffectKind::MagnusOblivion {
            release_tick: ctx.tick + seconds_to_ticks(delay),
            rank,
        },
        origin,
        end,
    );
    Ok(true)
}

fn magnus_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        crate::heroes::native::magnus::cast(ctx, slot, rank, target);
        return Ok(true);
    }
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
        .with_impact(ProjectileImpact::MagnusBinding),
        origin,
        end,
    );
    Ok(true)
}

pub(super) static MAGNUS: HeroKitSpec = HeroKitSpec::new(
    T::Magnus,
    HeroicPerkSpec::new("Perk__Magnus")
        .on_attack(magnus_perk_attack)
        .on_kill(magnus_oblivion_kill),
    slot(T::Magnus, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("CAST_DELAY", [0.3; 5]))
        .with_range(ValueSpec::var("RANGE", [10.0, 10.0, 10.0, 10.0, 12.0]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(magnus_a_cast),
    slot(T::Magnus, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::var("CAST_DELAY", [0.3; 5]))
        .with_range(ValueSpec::var("RANGE", [10.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [60.0, 70.0, 80.0, 90.0, 100.0],
        ))
        .with_exec(magnus_b_cast),
    slot(T::Magnus, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("RANGE", [22.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0, 125.0, 150.0]))
        .with_exec(magnus_c_cast),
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
            ctx.cleanse_cc(ctx.caster);
            ctx.grant_barrier(a, bar, dur, None);
            ctx.add_buff(a, BuffStatKind::MoveSpeedFlat, ms, dur);
        }
        let dmg = bar * 0.75 * ctx.talent_dmg_mult(slot);
        for j in ctx.enemies_in_radius(ctx.caster_pos(), 3.5, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
        }
    } else {
        ctx.cleanse_cc(ctx.caster);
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

fn malene_a1_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Malene__A1", rank);
    let (origin, _, end) = ctx.aim_ray(target, v.var("RANGE", [9.; 5]));
    let shot = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        v.var("Shot Speed", [12.; 5]) / TICK_HZ as f32,
        0.9,
        v.dmg_cp(0, [60., 105., 150., 195., 240.], 1.1),
        DamageSchool::Crystal,
    )
    .with_cc(
        0,
        seconds_to_ticks(v.var("Root Duration", [1., 1., 1., 1., 1.5])),
        0,
    )
    .with_minion_mult(0.7)
    .with_impact(ProjectileImpact::MaleneRibbon);
    ctx.spawn_effect(shot, origin, end);
    Ok(true)
}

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
    let v = ctx.vars("Ability__Malene__A2", rank);
    let range = v.var("RANGE", [8.5; 5]);
    let speed = v.var("Shot Speed", [20.; 5]);
    let damage = v.dmg_cp(0, [30., 60., 90., 120., 150.], 0.65);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    for angle in [0.0_f32, -0.22, 0.22] {
        let (sin, cos) = angle.sin_cos();
        let end = clamp_pos(Position {
            x: origin.x + range * (dx * cos - dy * sin),
            y: origin.y + range * (dx * sin + dy * cos),
        });
        let shot = KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            0.65,
            damage,
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_minion_mult(0.7)
        .with_impact(ProjectileImpact::MaleneTendril { fear });
        ctx.spawn_effect_with_projectile(
            shot,
            origin,
            end,
            Some(ProjectileDefinition::MaleneTendril),
        );
    }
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
    let origin = ctx.caster_pos();
    let travel = ctx.var("Ability__Malene__B2", rank, "Travel Time", [1.5; 5]);
    let release = ctx.tick
        + seconds_to_ticks(ctx.var("Ability__Malene__B2", rank, "Shadow Burst Delay", [2.; 5]));
    ctx.spawn_child_effect(
        KitEffectKind::delayed_blast(slot.idx() as u8, release, 3.5, dmg, DamageSchool::Crystal),
        origin,
        origin,
        Child::MaleneShadowBurst,
        ctx.tick,
        release,
    );
    let arrival_dmg = if ctx.talent_special() == TalentSpecial::MaleneShadowBExplosion {
        ValueSpec::constant(dmg)
    } else {
        ValueSpec::zero()
    };
    let eff = [
        PrimitiveEffect::cleanse(false, ValueSpec::zero(), ValueSpec::constant(travel)),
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
        .with_exec(malene_a1_cast),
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

fn petal_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let Some(center) = ctx.consume_summon(Species::Munion) else {
        return Ok(true);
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
    let heal_rad = ctx.var("Ability__Petal__C", rank, "Heal Radius", [5.; 5]);
    for a in ctx.allies_in_radius(center, heal_rad, true, true) {
        ctx.heal_unit(a, heal);
    }
    let seed_rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    petal_plant_seed(ctx, center, seed_rank);
    Ok(true)
}

fn petal_plant_seed(ctx: &mut HeroKitContext<'_, '_>, pos: Position, rank: u8) {
    let v = ctx.vars("Ability__Petal__A", rank);
    let sprout = v.var("DelayBeforeSpawnMinion", [1.; 5]);
    let arm = v.var("DelayBeforeExplode", [1.2; 5]);
    let end_tick = ctx.tick + seconds_to_ticks(v.var("Seed Lifetime", [12.; 5]));
    let owner = ctx.caster_id();
    if ctx
        .room
        .entities
        .spells::<KitEffect>()
        .filter(|e| e.owner_id == owner && matches!(e.kind, KitEffectKind::PetalSeed { .. }))
        .count()
        >= 6
    {
        ctx.pop_owned_effect(|e| matches!(e.kind, KitEffectKind::PetalSeed { .. }));
    }
    ctx.spawn_child_effect(
        KitEffectKind::PetalSeed {
            rank,
            sprout_tick: ctx.tick + seconds_to_ticks(sprout),
            armed_tick: ctx.tick + seconds_to_ticks(arm),
            end_tick,
        },
        pos,
        pos,
        Child::PetalSeed,
        ctx.tick,
        end_tick,
    );
}

fn petal_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    petal_plant_seed(ctx, ctx.resolve_target_pos(target, 6.0), rank);
    Ok(true)
}

pub(crate) fn petal_seed_tick(
    ctx: &mut HeroKitContext<'_, '_>,
    position: Position,
    rank: u8,
    sprout_tick: u64,
    armed_tick: u64,
) -> bool {
    let v = ctx.vars("Ability__Petal__A", rank);
    let trigger_radius = v.var("LandMine Radius", [1.9; 5]);
    if ctx.tick >= armed_tick
        && !ctx
            .enemies_in_radius(position, trigger_radius, true)
            .is_empty()
    {
        let damage = v.var_cp("Explosion Damage", [75., 125., 175., 225., 275.], 1.0)
            * ctx.talent_dmg_mult(AbilitySlot::A);
        let radius = v.var("Explosion Radius", [1.9; 5]);
        let knockback = v.var("KnockBackRange", [1.0; 5]);
        let heavy = ctx.talent_special() == TalentSpecial::PetalSeedHeavyNoKnockback;
        for target in ctx.enemies_in_radius(position, radius, false) {
            let mult = if ctx.room.entities[target].kind == Kind::Hero {
                1.0
            } else {
                0.5
            };
            ctx.deal_damage(target, damage * mult, DamageSchool::Crystal, 0.0, false);
            ctx.apply_reveal(target, 1.0);
            if !heavy && ctx.room.entities[target].kind == Kind::Hero {
                ctx.knockback(target, position, knockback, 0.2);
            }
        }
        return false;
    }
    if ctx.tick < sprout_tick
        || ctx.caster_pos().dist(position) > 6.0
        || !ctx
            .enemies_in_radius(position, trigger_radius, true)
            .is_empty()
    {
        return true;
    }
    if ctx.summons(Species::Munion).count() >= 3 {
        return true;
    }
    let summon = PrimitiveEffect::SummonPet(Summon {
        species: Species::Munion,
        group: Group::Add { count: 1, limit: 3 },
        formation: Formation::Point,
        duration: ValueSpec::constant(45.0),
        health: ValueSpec::var_cp("Munion Health", [100., 180., 260., 340., 500.], 0.7),
        damage: ValueSpec::var_cp("Munion Damage", [7., 14., 21., 28., 42.], 0.4),
        school: DamageKind::Crystal,
    });
    ctx.exec_primitives(
        "Ability__Petal__A",
        AbilitySlot::A,
        rank,
        CastTarget::Point(position),
        &[summon],
    );
    false
}

fn petal_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let seed_rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    petal_plant_seed(ctx, ctx.caster_pos(), seed_rank);
    let vars = ctx.vars("Ability__Petal__B", rank);
    let range = vars.var("MOVE_DISTANCE", [6.5; 5]);
    let travel = vars.var("Dash Duration", [0.7; 5]);
    super::fixed_dash(ctx, target, range, travel, super::FixedDashKind::Trampoline);
    ctx.exec_primitives("Ability__Petal__B", slot, rank, target, PETAL_B_EFFECTS);
    Ok(true)
}

const PETAL_B_EFFECTS: &[PrimitiveEffect] = &[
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
        .with_exec(petal_a_cast),
    slot(T::Petal, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("MOVE_DISTANCE", [6.5; 5]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [80.0, 85.0, 90.0, 95.0, 100.0],
        ))
        .with_exec(petal_b_cast),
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
    target: usize,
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
        let restore_multiplier = if ctx.room.entities[target].kind == Kind::Hero {
            1.0
        } else {
            0.25
        };
        let mut heal = (10.0 * lvl) * restore_multiplier;
        let energy = (30.0 + (lvl - 1.0) * (170.0 / 11.0)) * restore_multiplier;
        if ctx.talent_special() == TalentSpecial::SamuelFrequentPerk {
            heal *= ctx.talent_mod("HEALING_MODIFIER").unwrap_or(1.5);
        }
        ctx.heal_unit(ctx.caster, heal);
        let mut v = ctx.room.entities.vitals(ctx.caster);
        v.energy = (v.energy + energy).min(v.max_energy);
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
    let empowered = has_nearby_active_zone(ctx, ctx.caster_pos(), SAMUEL_DARK_ZONE, 0.0);
    let v = ctx.vars("Ability__Samuel__A", rank);
    let range = if empowered {
        ctx.var("Ability__Samuel__A_Empowered", rank, "Range", [12.; 5])
    } else {
        v.var("Range", [10.; 5])
    };
    let delay = v.var("Delay Before Second Shot", [1.; 5]);
    let speed_boost = v.var("Speed Boost While Firing", [1.2; 5]);
    let (damage, splash, splash_radius, width, heal, definition) = if empowered {
        let heal = ctx
            .vars(
                "Ability__Samuel__B",
                ctx.room.entities.ability_ranks(ctx.caster)[1].max(1),
            )
            .var_cp("Dark Field HPS Per Target", [2., 4., 6., 8., 10.], 0.1);
        (
            v.dmg_cp(1, [75., 105., 135., 165., 225.], 1.0),
            v.dmg_cp(2, [75., 105., 135., 165., 225.], 1.0),
            v.var("Empowered Splash Radius", [3.; 5]),
            1.25,
            heal,
            ProjectileDefinition::SamuelEmpoweredBolt,
        )
    } else {
        (
            v.dmg_cp(0, [60., 90., 120., 150., 210.], 0.9),
            0.0,
            0.0,
            0.85,
            0.0,
            ProjectileDefinition::SamuelBolt,
        )
    };
    let (origin, _, end) = ctx.aim_ray(target, range);
    let bolt = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        30.0 / TICK_HZ as f32,
        width,
        damage,
        DamageSchool::Crystal,
    )
    .with_splash(splash, splash_radius)
    .with_minion_mult(0.7)
    .with_impact(ProjectileImpact::SamuelBolt { heal });
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, speed_boost, delay);
    if empowered {
        let cd = v_cooldown_samuel(ctx, rank);
        ctx.reduce_slot_cd(slot, cd * 0.5);
    }
    ctx.spawn_effect_with_projectile(bolt.clone(), origin, end, Some(definition));
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick: ctx.tick + seconds_to_ticks(delay),
            shot: Box::new(bolt),
            definition,
        },
        origin,
        end,
    );
    Ok(true)
}

fn v_cooldown_samuel(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    ctx.var("Ability__Samuel__A", rank, "Cooldown", [4., 4., 4., 4., 3.])
}

fn samuel_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if has_nearby_active_zone(ctx, ctx.caster_pos(), SAMUEL_DARK_ZONE, 0.0) {
        ctx.add_mark(ctx.caster, marks::SAMUEL_IN_DARK_FIELD, 1, 1, 0.15);
    } else {
        ctx.consume_mark(ctx.caster, marks::SAMUEL_IN_DARK_FIELD);
    }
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
    let drift = v.var("Dark Field Speed", [2.8; 5]);
    let form_delay = v.var("Dark Field Formation Time", [0.4; 5]);
    let mut dur = 6.0;
    let mut slow = 0.0;
    let mut drift_speed = 1.0;
    if ctx.talent_special() == TalentSpecial::SamuelSlowingDriftingDark {
        dur += ctx.talent_mod("DURATION").unwrap_or(2.0);
        slow = ctx.talent_mod("SLOW_STRENGTH").unwrap_or(0.5);
        drift_speed = ctx.talent_mod("SPEED").unwrap_or(1.0).max(0.1);
    }
    let formation_tick = ctx.tick + seconds_to_ticks(form_delay);
    let expiry = formation_tick + seconds_to_ticks(dur);
    ctx.spawn_child_effect(
        KitEffectKind::ground_zone(
            slot.idx() as u8,
            rad,
            TICK_HZ / 2,
            formation_tick,
            expiry,
            dps,
            DamageSchool::Crystal,
        )
        .with_zone_opts(
            SAMUEL_DARK_ZONE,
            0.0,
            0.0,
            false,
            (
                dx * drift * drift_speed / TICK_HZ as f32,
                dy * drift * drift_speed / TICK_HZ as f32,
            ),
        )
        .with_slow(slow, 0)
        .with_minion_mult(0.5),
        origin,
        origin,
        Child::SamuelDarkField,
        formation_tick,
        expiry,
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
    let release = ctx.tick + seconds_to_ticks(warn);
    let mut blast =
        KitEffectKind::delayed_blast(slot.idx() as u8, release, rad, dmg, DamageSchool::Crystal)
            .with_cc(0, 0, seconds_to_ticks(sleep_dur))
            .with_minion_mult(0.5);
    if unwaking {
        blast = blast.with_sleep_unwaking();
    }
    ctx.spawn_child_effect(
        blast,
        center,
        center,
        Child::SamuelNightmareWarning,
        ctx.tick,
        release,
    );
    Ok(true)
}

pub(super) static SAMUEL: HeroKitSpec = HeroKitSpec::new(
    T::Samuel,
    HeroicPerkSpec::new("Perk__Samuel")
        .on_attack(samuel_perk_attack)
        .on_tick(samuel_perk_tick),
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

use super::skaarf::{burn as skaarf_burn, ignite as skaarf_ignite_goop};

fn skaarf_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let pos = ctx.room.entities.position(target_idx);
    let was_burning = ctx.mark_stacks(target_idx, marks::GOOP) > 0;
    skaarf_ignite_goop(ctx, pos, pos, 0.0);
    if was_burning {
        skaarf_burn(ctx, target_idx);
        let bonus = ctx.room.entities.max_hp(target_idx) * 0.025;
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
    let flaming_sludge = ctx.talent_special() == TalentSpecial::SkaarfSpitfireDropsGoop;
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
        ctx.spawn_effect_with_projectile(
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
            .with_impact(ProjectileImpact::SkaarfSpitfire {
                launch_tick: ctx.tick,
                origin,
                flaming_sludge,
            }),
            origin,
            end,
            Some(if flaming_sludge {
                ProjectileDefinition::SkaarfFlamingSludge
            } else {
                ProjectileDefinition::SkaarfSpitfire
            }),
        );
    }
    Ok(true)
}

fn skaarf_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let center = ctx.resolve_target_pos(
        target,
        9.0 + halcyon_data::ability_profiles::POINT_AIM_TOLERANCE,
    );
    super::skaarf::place(ctx, ctx.caster_pos(), center, rank, false);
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
    slot(T::Skaarf, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("CHARGE_DUR", [1.5; 3]))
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
    let lock_ticks = skye_basic_lock(ctx, tid);
    ctx.add_mark_ticks(target_idx, marks::SKYE_LOCK, 1, 1, lock_ticks);
    skye_circle_strafe(ctx);
    (0.0, DamageSchool::Weapon)
}

pub(super) fn skye_mine_lock(ctx: &mut HeroKitContext<'_, '_>, mine: u32) -> u64 {
    let ticks = skye_basic_lock(ctx, mine);
    skye_circle_strafe(ctx);
    ticks
}

fn skye_basic_lock(ctx: &mut HeroKitContext<'_, '_>, tid: u32) -> u64 {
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
    // c65272bb: B (operand 2) at 15.028 / 87.499, then 602 lasts
    // 4.0 / 4.5 seconds. B adds 1.0 / 1.5 to the same base window.
    let lock_ticks = seconds_to_ticks(3.0 + bonus_dur);
    k.lock_target_until = tick + lock_ticks;
    lock_ticks
}

fn skye_circle_strafe(ctx: &mut HeroKitContext<'_, '_>) {
    // The caster's on-hit speed belongs to Circle Strafing (604). Keep it
    // separate from other speed sources so it does not also grant generic 21.
    ctx.add_mark(ctx.caster, marks::SKYE_CIRCLE_STRAFING, 1, 1, 1.8);
    ctx.bind_mark_stats(
        marks::SKYE_CIRCLE_STRAFING,
        &[(BuffStatKind::MoveSpeedFlat, 1.4)],
    );
}

pub(crate) fn skye_barrage_cooldown(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    ctx.var("Ability__Skye__A", rank, "Cooldown", [6., 6., 6., 6., 5.])
}

pub(crate) fn skye_barrage_damage(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    let v = ctx.vars("Ability__Skye__A", rank);
    v.var_scaled(
        "DamagePerSecond",
        [140.0, 180.0, 220.0, 260.0, 340.0],
        1.8,
        0.0,
        1.2,
        0.0,
    ) / v.var("ShotsPerSecond", [10.0; 5]).max(1.0)
}

/// Native `Ability__Skye__A` Forward Barrage channel layout on `HeroKitState`:
/// `timers[0]` holds the channel end tick, `timers[1]` the next shot tick,
/// `counters[0]` the shots still to fire, `counters[1]` the interval, and
/// `values` the aim direction and weapon slow.
fn skye_spawn_barrage_shot(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    slow: f32,
    origin: Position,
    end: Position,
) {
    // ARAL 08 #7412..7420: all three minions take 30.1, even after
    // the bullet has already passed through another unit.
    let mut shot = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        16. / TICK_HZ as f32,
        crate::heroes::engine::effects::SKYE_BARRAGE_RADIUS,
        skye_barrage_damage(ctx, rank),
        DamageSchool::Crystal,
    )
    .with_slow(slow, TICK_HZ / 5)
    .with_minion_mult(ctx.var("Ability__Skye__A", rank, "NONHERO_DAMAGE_PERCENT", [1.; 5]));
    if ctx.talent_special() == TalentSpecial::SkyePiercingBarrage {
        shot = shot.with_piercing();
    }
    ctx.spawn_effect_with_projectile(
        shot,
        origin,
        end,
        Some(crate::ProjectileDefinition::SkyeForwardBarrage),
    );
}

fn skye_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = 9.0 + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let v = ctx.vars("Ability__Skye__A", rank);
    let dur = v.var("Duration", [3.0; 5]);
    let shots_per_second = v.var("ShotsPerSecond", [10.0; 5]);
    let slow = v
        .var_scaled("Slow Amount", [0.; 5], 0., 0., 0.003, 0.)
        .min(v.var("Maximum_Slow_Strength", [0.6; 5]));
    let interval = ((TICK_HZ as f32 / shots_per_second.max(1.0)).round() as u64).max(1);
    let shots = ((shots_per_second * dur).round() as u32).max(1);
    let (origin, dir, end) = ctx.aim_ray(target, range);
    skye_spawn_barrage_shot(ctx, slot, rank, slow, origin, end);
    let tick = ctx.tick;
    let k = ctx.kit_or_insert();
    k.timers[0] = tick + seconds_to_ticks(dur);
    k.timers[1] = tick + interval;
    k.counters[0] = shots.saturating_sub(1);
    k.counters[1] = u32::try_from(interval).unwrap_or(2);
    k.values[1] = dir.0;
    k.values[2] = dir.1;
    k.values[3] = slow;
    k.recast_until[AbilitySlot::A.idx()] = k.timers[0];
    Ok(true)
}

fn skye_a_cancel(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    ctx.end_skye_barrage();
    Ok(true)
}

/// Per-tick Forward Barrage upkeep: fire the next bullet from the current
/// position along the locked aim direction at the native shot cadence.
fn skye_barrage_tick(ctx: &mut HeroKitContext<'_, '_>) {
    skye_strike_tick(ctx);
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
        let lost = match locked {
            Some(j) => {
                ctx.room.entities.hp(j) <= 0.0
                    || ctx.caster_pos().dist(ctx.room.entities.position(j)) > range
            }
            None => ctx
                .room
                .attackable_ylva_mine(ctx.caster, id)
                .is_none_or(|p| ctx.caster_pos().dist(p) > range),
        };
        if ctx.tick >= until || lost {
            if let Some(j) = locked {
                ctx.consume_mark(j, marks::SKYE_LOCK);
            }
            ctx.consume_mark(ctx.caster, marks::SKYE_CIRCLE_STRAFING);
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
        ctx.end_skye_barrage();
        return;
    }
    if remaining == 0 || tick < next {
        return;
    }
    let (dx, dy, slow) = {
        let Some(k) = ctx.kit() else {
            return;
        };
        (k.values[1], k.values[2], k.values[3])
    };
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::A.idx()].max(1);
    let range = 9.0 + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let origin = ctx.caster_pos();
    let end = clamp_map_pos(Position {
        x: origin.x + dx * range,
        y: origin.y + dy * range,
    });
    skye_spawn_barrage_shot(ctx, AbilitySlot::A, rank, slow, origin, end);
    let k = ctx.kit_or_insert();
    k.counters[0] = remaining.saturating_sub(1);
    k.timers[1] = tick + u64::from(interval).max(1);
}

fn skye_strike_tick(ctx: &mut HeroKitContext<'_, '_>) {
    let Some(mut strike) = ctx.kit_or_insert().skye_strike.take() else {
        return;
    };
    if strike.landing.is_some_and(|at| at <= ctx.tick) {
        strike.landing = None;
        skye_circle_strafe(ctx);
        ctx.events.push(
            crate::HeroAbilityEvent::SkyeStrikeLanded {
                source: ctx.caster_id(),
            }
            .into(),
        );
        let previous = ctx.room.entities.cooldown(ctx.caster)[AbilitySlot::A.idx()];
        if previous > ctx.tick && strike.refund_seconds > 0. {
            ctx.reduce_slot_cd(AbilitySlot::A, strike.refund_seconds);
            let ready_tick = ctx.room.entities.cooldown(ctx.caster)[AbilitySlot::A.idx()];
            if ready_tick < previous {
                ctx.events.push(
                    crate::HeroAbilityEvent::SkyeBarrageCooldownReduced {
                        source: ctx.caster_id(),
                        ready_tick,
                    }
                    .into(),
                );
            }
        }
    }
    if strike.remaining != 0 {
        // ARAL 08 #8612..8745, #19007..19165, #24034..24121 and
        // #28505..28619 all release at 0, 100, 200 and 400 ms.
        let ordinal = strike.count - strike.remaining;
        let frame = u64::from(ordinal) + u64::from(ordinal >= 3);
        const FRAME_TICKS: u64 = TICK_HZ / 10;
        if ctx.tick >= strike.start + frame * FRAME_TICKS {
            let center = super::lerp_pos(
                strike.from,
                strike.destination,
                f32::from(ordinal) / f32::from(strike.count.saturating_sub(1).max(1)),
            );
            // The first missile spends its first frame on the cast. The
            // contacts in #19249..19434 are at 0.62, 0.82, 0.94, 1.13 s.
            let travel = if ordinal == 0 {
                strike.flight_ticks.saturating_sub(FRAME_TICKS)
            } else {
                strike.flight_ticks
            };
            ctx.spawn_effect_with_projectile(
                KitEffectKind::delayed_blast(
                    AbilitySlot::B.idx() as u8,
                    ctx.tick + travel,
                    strike.radius,
                    strike.damage,
                    DamageSchool::Crystal,
                )
                .with_minion_mult(0.7),
                center,
                center,
                Some(crate::ProjectileDefinition::SkyeSuriStrike),
            );
            strike.remaining -= 1;
        }
    }
    if strike.remaining > 0 || strike.landing.is_some() {
        ctx.kit_or_insert().skye_strike = Some(strike);
    }
}

fn skye_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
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
    let count = v.var("NumberOfShots", [4.0; 5]).round().max(1.0) as u8;
    let flight = v.var("ShotTravelTime", [0.7; 5]);
    let lock_extension = v.var("LockOnDurationBonus", [1., 1.5, 2., 2.5, 4.]);
    let from_rest = ctx
        .room
        .entities
        .walked_position(ctx.caster, ctx.tick)
        .is_none();
    if !ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, dash_speed, 0.0) {
        return Ok(true);
    }
    // ARAL 08 #28498..28610 and #40394..40440. Strike cancels the
    // channel on departure. Its refund follows the dash, using the
    // unmodified A cooldown, including the level-five reduction.
    ctx.end_skye_barrage();
    let a_rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::A.idx()];
    let refund_seconds = if a_rank == 0 {
        0.
    } else {
        skye_barrage_cooldown(ctx, a_rank) * reset_pct
    };
    let tick = ctx.tick;
    let lock_ticks = seconds_to_ticks(3. + lock_extension);
    let landing = ctx.kit_or_insert().forced_move_lock_until.max(tick + 1);
    let destination = ctx.caster_pos();
    ctx.consume_mark(ctx.caster, marks::SKYE_CIRCLE_STRAFING);
    ctx.kit_or_insert().lock_target_until = tick + lock_ticks;
    ctx.add_mark_ticks(locked, marks::SKYE_LOCK, 1, 1, lock_ticks);
    ctx.events.push(
        crate::HeroAbilityEvent::SkyeStrikeStarted {
            source: ctx.caster_id(),
            target: ctx.room.entities[locked].id,
            target_position: lock_pos,
            destination,
            travel_seconds: origin.dist(destination) / dash_speed.max(1.),
            lock_ticks,
            from_rest,
        }
        .into(),
    );
    ctx.kit_or_insert().skye_strike = Some(crate::heroes::engine::SkyeStrike {
        start: tick,
        landing: Some(landing),
        refund_seconds,
        from: lock_pos,
        destination,
        remaining: count,
        count,
        flight_ticks: seconds_to_ticks(flight),
        radius: aoe_r,
        damage: dmg,
    });
    skye_strike_tick(ctx);
    if ctx.talent_special() == TalentSpecial::SkyeSuriGrantsSpeed {
        let ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.5);
        let dur = ctx.talent_mod("BONUS_MOVESPEED_DURATION").unwrap_or(3.0);
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur);
    }
    Ok(true)
}

fn skye_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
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
    let (center, shape) = if locked.dist(center) <= cluster_range {
        (locked, crate::SkyeVolleyShape::Cluster)
    } else {
        let (x, z) = unit_dir(center, locked);
        (center, crate::SkyeVolleyShape::Line { forward: [-z, x] })
    };
    // #19026..19089: the stun precedes the first damage by one
    // 100 ms pulse. 250 DPS + 45 CP * 0.5 gives 27.25 per contact.
    const PULSES_PER_SECOND: u64 = 10;
    const INTERVAL: u64 = TICK_HZ / PULSES_PER_SECOND;
    let active_tick = ctx.tick + seconds_to_ticks(delay).saturating_sub(INTERVAL);
    let end_tick = active_tick + seconds_to_ticks(dur);
    ctx.events.push(
        crate::HeroAbilityEvent::SkyeVolleyStarted {
            source: ctx.caster_id(),
            center,
            shape,
            active_tick,
            end_tick,
        }
        .into(),
    );
    ctx.spawn_effect(
        KitEffectKind::SkyeVolley {
            shape,
            active_tick,
            end_tick,
            interval: INTERVAL,
            damage: damage / PULSES_PER_SECOND as f32,
            slow,
            stun_ticks: seconds_to_ticks(stun),
        },
        center,
        center,
    );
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
    // All 24 A/B/C requests in ARAL 08 play on the next update (0..83 ms).
    slot(T::Skye, S::A, CastTargeting::Directional)
        .with_cd(ValueSpec::var("Cooldown", [6.0, 6.0, 6.0, 6.0, 5.0]))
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

const VARYA_BEAM_PULSE: f32 = 0.4;
const VARYA_CHAIN_ENERGY: f32 = 170.0;
const VARYA_CHAIN_COOLDOWN: f32 = 1.1;

fn varya_speed(ctx: &mut HeroKitContext<'_, '_>, chain: Option<(u32, f32)>) {
    // A refresh restarts one decay curve. The live effect carries its
    // own instance and magnitude rather than a generic flat-speed buff.
    ctx.add_decaying_speed_mark(ctx.caster, marks::VARYA_DECAYING_SPEED, 1.1, 2.2);
    ctx.events.push(
        crate::HeroAbilityEvent::VaryaSpeed {
            source: ctx.caster_id(),
            chain_target: chain.map(|(target, _)| target),
            cooldown_seconds: chain.map_or(0.0, |(_, cooldown)| cooldown),
        }
        .into(),
    );
}

fn varya_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    varya_beam(ctx, target_idx);
    (0.0, DamageSchool::Crystal)
}

pub(crate) fn varya_beam(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize) {
    let origin = ctx.caster_pos();
    ctx.events.push(
        crate::HeroAbilityEvent::VaryaBasicHit {
            source: ctx.caster_id(),
            target: ctx.room.entities[target_idx].id,
        }
        .into(),
    );
    if ctx.room.entities.energy(ctx.caster) >= VARYA_CHAIN_ENERGY
        && ctx.kit().is_none_or(|k| ctx.tick >= k.timers[2])
    {
        // In c65272bb, 8410 dies at 58.04 s but the chain still reaches
        // 8470 and 8506. A removed minion cannot supply its position later.
        let lethal_center = (ctx.room.entities.hp(target_idx) <= 0.
            && (ctx.room.is_aral_lane()
                || ctx.room.is_5v5_enabled()
                    && matches!(
                        ctx.room.entities[target_idx].kind,
                        Kind::Hero | Kind::Minion
                    )))
        .then(|| ctx.room.entities.position(target_idx));
        let (refresh, contact) = varya::beam_schedule(ctx);
        ctx.spawn_effect(
            KitEffectKind::VaryaChain {
                target: ctx.room.entities[target_idx].id,
                charge_tick: ctx.tick + refresh,
                contact_tick: ctx.tick + contact,
                lethal_center,
            },
            origin,
            origin,
        );
    }
}

pub(crate) fn varya_chain_charge(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    target: u32,
    charge_tick: u64,
    contact_tick: u64,
    lethal_center: Option<Position>,
) -> bool {
    // c65272bb groups an entire charge at 107.874 s. The recurring
    // 0x041D resource increments still separate its phases. In 29 Rise
    // charges with continuous 10 Hz updates, the second 962 follows
    // three increments and the 55/0428/963 group follows two more.
    if ctx.tick > charge_tick && ctx.tick < contact_tick {
        return true;
    }
    let victim = ctx.room.index(target);
    // ARAL 00 #90781 and #96065. An ally can kill the target between
    // the first beam and the discharge. Preserve the contact and bounces
    // without damaging the fallen unit a second time.
    let lethal_center = lethal_center.or_else(|| {
        victim
            .filter(|&idx| ctx.room.is_aral_lane() && ctx.room.entities.hp(idx) <= 0.)
            .map(|idx| ctx.room.entities.position(idx))
    });
    let primary =
        victim.filter(|&idx| ctx.room.entities.hp(idx) > 0.0 && !ctx.room.is_untargetable(idx));
    let energy = ctx.room.entities.energy(ctx.caster);
    if (primary.is_none() && lethal_center.is_none())
        || ctx.caster_pos().dist(origin) > 0.1
        || energy < VARYA_CHAIN_ENERGY
        || ctx.kit().is_some_and(|kit| ctx.tick < kit.timers[2])
    {
        return false;
    }
    if ctx.tick < contact_tick {
        ctx.events.push(
            crate::HeroAbilityEvent::VaryaBeamRefresh {
                source: ctx.caster_id(),
                target,
            }
            .into(),
        );
        return true;
    }
    if !ctx.room.is_aral_lane() {
        ctx.room
            .entities
            .set_energy(ctx.caster, energy - VARYA_CHAIN_ENERGY);
    }
    // The level-up at 86.860s in c65272bb changes the shared cooldown
    // from 0x3f8ccccd to 0x3f8ae7e5. Only the simulation rounds to ticks.
    let cooldown = VARYA_CHAIN_COOLDOWN / varya::attack_speed(ctx);
    let ready = ctx.tick + seconds_to_ticks(cooldown);
    ctx.kit_or_insert().timers[2] = ready;
    if ctx.room.is_5v5_enabled() || ctx.room.is_aral_lane() {
        // 0428 updates the shared basic attack clock. In c65272bb the
        // next ordinary play follows the chain by about 1.1 s at level 1.
        let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
        clock.next_attack = clock.next_attack.max(ready);
    }
    varya_speed(ctx, Some((target, cooldown)));
    let (initial, damage) = varya::chain_damage(ctx);
    if let Some(pos) = lethal_center {
        ctx.events.push(
            crate::HeroAbilityEvent::VaryaFallenPrimary {
                source: ctx.caster_id(),
                target,
            }
            .into(),
        );
        ctx.room.aral_current_chain(ctx.caster, target, ctx.events);
        varya_chain_at(ctx, pos, None, damage, initial);
    } else if let Some(primary) = primary {
        varya_chain(ctx, primary, damage, initial);
    }
    false
}

pub(crate) fn varya_chain(
    ctx: &mut HeroKitContext<'_, '_>,
    primary: usize,
    damage: f32,
    primary_damage: f32,
) {
    let pos = ctx.room.entities.position(primary);
    varya_chain_at(ctx, pos, Some(primary), damage, primary_damage);
}

fn varya_chain_at(
    ctx: &mut HeroKitContext<'_, '_>,
    pos: Position,
    primary: Option<usize>,
    damage: f32,
    primary_damage: f32,
) {
    let targets = varya::chain_targets(ctx, pos, primary);
    let paid_chain = ctx.room.is_aral_lane() && !targets.is_empty();
    // The primary beam also plays on an isolated hero. Stormforged Spear
    // shares the bounce damage calculation but has its own impact effect.
    if let Some(primary) = primary {
        ctx.add_mark(primary, marks::VARYA_CHAIN_PRIMARY, 1, 1, VARYA_BEAM_PULSE);
        ctx.deal_damage_with_effect(
            primary,
            primary_damage,
            DamageSchool::Crystal,
            0.0,
            false,
            crate::ImpactEffect::VaryaChainPrimary,
        );
        // ARAL 00 #43528..33. The primary crystal hit precedes
        // Alternating Current. The weapon point follows both.
        let target = ctx.room.entities[primary].id;
        ctx.room.aral_current_chain(ctx.caster, target, ctx.events);
        // c65272bb has a weapon hit after all 27 damaging primaries,
        // never after the 31 secondary hops or the spear. One raw point
        // becomes 0.79365 against Baron's 26 armor and 0.5 on the turret.
        if (ctx.room.is_5v5_enabled() || ctx.room.is_aral_lane())
            && ctx.room.entities.hp(primary) > 0.
        {
            let weapon = match ctx.room.entities[primary].kind {
                Kind::Hero | Kind::Minion => 1.,
                Kind::Tower | Kind::Crystal | Kind::Armory if ctx.room.is_aral_lane() => 1.,
                Kind::Tower => 0.5,
                _ => 0.,
            };
            ctx.deal_damage(primary, weapon, DamageSchool::Weapon, 0., false);
        }
    }
    for target in targets {
        ctx.add_mark(target, marks::VARYA_CHAIN_SECONDARY, 1, 1, VARYA_BEAM_PULSE);
        ctx.deal_damage_with_effect(
            target,
            damage,
            DamageSchool::Crystal,
            0.0,
            false,
            crate::ImpactEffect::VaryaChainSecondary,
        );
    }
    if paid_chain {
        varya::pay_chain(ctx, VARYA_CHAIN_ENERGY);
    }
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
    );
    let chain_dmg = ctx.dmg_cp(
        "Ability__Varya__A",
        rank,
        1,
        [60.0, 95.0, 130.0, 165.0, 200.0],
        1.3,
    );
    let stun = if ctx.talent_special() == TalentSpecial::VaryaSpearStuns {
        ctx.talent_mod("STUN_DURATION").unwrap_or(0.12)
    } else {
        0.0
    };
    if ctx.room.is_aral_lane() {
        ctx.kit_or_insert().timers[3] = ctx.tick + TICK_HZ / 10;
    } else {
        varya_speed(ctx, None);
    }
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            30.0 / TICK_HZ as f32,
            1.1,
            impact_dmg,
            DamageSchool::Crystal,
        )
        .with_impact(ProjectileImpact::VaryaSpear {
            aim: ctx.resolve_target_pos(target, range),
            chain_damage: chain_dmg,
            stun_seconds: stun,
        }),
        origin,
        end,
        Some(crate::ProjectileDefinition::VaryaSpear),
    );
    Ok(true)
}

fn varya_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Varya__B", rank);
    let charge_time = v.var("TIME_TO_FULL_CHARGE", [0.9; 5]);
    let window = v.var("CHARGE_AND_DASH_WINDOW", [3.; 5]);
    ctx.kit_or_insert().timers[0] = ctx.tick + seconds_to_ticks(charge_time);
    ctx.room
        .entities
        .set_order(ctx.caster, crate::Command::Stop);
    ctx.open_recast(slot, 1, 0, window);
    Ok(true)
}

fn varya_b_dash(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (stage, full_charge) = ctx.kit().map_or((0, false), |kit| {
        (kit.step_stage[slot.idx()], ctx.tick >= kit.timers[0])
    });
    if stage == 0 {
        return Ok(false);
    }
    let range = ctx.var(
        "Ability__Varya__B_Move",
        rank,
        "Range",
        [4.5, 4.5, 4.5, 4.5, 6.5],
    );
    let aim = ctx.resolve_target_pos(target, range);
    let origin = ctx.caster_pos();
    // The same move can come from a recast or an ordinary movement order.
    // Capture the phase before the recast window changes.
    let phase = if stage > 1 {
        crate::ArcRecursionPhase::Redash
    } else if full_charge {
        crate::ArcRecursionPhase::Charged
    } else {
        crate::ArcRecursionPhase::Early
    };
    if ctx.room.is_aral_lane() {
        // 07 #43498 travels 1.5 even beyond the lane. The snap radii are
        // estimates. #52738 snaps 0.742 to the edge but #16542 clips at
        // 1.137. 00 #74169 snaps 0.127 to a vertex, #16542 leaves 0.229.
        let landing = crate::nav::native_navigation::DashLanding {
            minimum: 1.5,
            edge_snap: 0.75,
            corner_snap: 0.2,
        };
        let goal = ctx.room.directional_dash_goal(origin, aim, range, landing);
        if ctx.room.bulwark_blocks_leap(ctx.caster, goal) {
            return Ok(true);
        }
        super::launch_fixed_dash(
            ctx,
            goal,
            crate::ArcRecursionPhase::DASH_SECONDS,
            super::FixedDashKind::ArcRecursion { rank, phase },
            None,
        );
    } else if !ctx.move_self_forced(aim, crate::ForcedMoveKind::Dash, 30., 0.) {
        return Ok(true);
    }
    ctx.events.push(
        crate::HeroAbilityEvent::VaryaDash {
            source: ctx.caster_id(),
            origin,
            point: match target {
                CastTarget::Point(point) => point,
                _ => aim,
            },
            phase,
        }
        .into(),
    );
    let v = ctx.vars("Ability__Varya__B", rank);
    let redash = v.var("REDASH_WINDOW", [1.8; 5]);
    let quick_window = v.var("QUICK_SPEAR_WINDOW", [2.5; 5]);
    if !ctx.room.is_aral_lane() {
        let landed = ctx.caster_pos();
        varya::arc_contacts(ctx, landed, rank, phase);
    }
    ctx.kit_or_insert().timers[1] = ctx.tick + seconds_to_ticks(quick_window);
    // ARAL #27047 enables redash after the first landing. #27293
    // starts the full parent cooldown on the second landing.
    let travel = if ctx.room.is_aral_lane() {
        seconds_to_ticks(crate::ArcRecursionPhase::DASH_SECONDS)
    } else {
        0
    };
    if phase == crate::ArcRecursionPhase::Charged {
        ctx.open_recast_with_delay(slot, 2, 0, redash, travel);
    } else {
        ctx.close_recast_at(slot, ctx.tick + travel);
    }
    Ok(true)
}

fn varya_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if ctx
        .kit()
        .is_some_and(|kit| kit.timers[3] != 0 && ctx.tick >= kit.timers[3])
    {
        ctx.kit_or_insert().timers[3] = 0;
        varya_speed(ctx, None);
    }
    if !ctx
        .kit()
        .is_some_and(|kit| kit.step_stage[1] > 0 && ctx.tick < kit.recast_until[1])
        || ctx.room.entities.cast(ctx.caster).is_some()
        || ctx.room.entities.status(ctx.caster).stun.active(ctx.tick)
    {
        return;
    }
    if let crate::Command::MoveTo(pos) = ctx.room.entities.order(ctx.caster) {
        let target = CastTarget::Point(pos);
        if ctx
            .room
            .commit_move_recast(ctx.caster, AbilitySlot::B, target, ctx.events)
            .is_ok()
        {
            ctx.room
                .entities
                .set_order(ctx.caster, crate::Command::Stop);
        }
    }
}

fn varya_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    varya_speed(ctx, None);
    let v = ctx.vars("Ability__Varya__C", rank);
    let damage = v.var_cp("PER_STRIKE_DAMAGE", [120., 180., 240., 240., 240.], 0.75);
    let radius = v.var3("PER_STRIKE_RADIUS", [1.6, 1.8, 2.0]);
    let windup = v.var3("CAST_DURATION", [2.4; 3]);
    let first_delay = (v.var3("FIRST_STRIKE_DELAY", [3.; 3]) - windup).max(0.0);
    let interval = v.var3("STRIKE_AGAIN_DELAY", [1.2; 3]);
    let warning = v.var3("PER_STRIKE_WARNING", [0.8; 3]);
    let repeat_mult = v.var3("REPEAT_DAMAGE_REDUCED", [0.5; 3]);
    let minion_mult = v.var3("MINION_DAMAGE", [0.5; 3]);
    let mut strikes = vec![
        Child::VaryaStrikeA,
        Child::VaryaStrikeB,
        Child::VaryaStrikeC,
    ];
    if ctx.talent_special() == TalentSpecial::VaryaExtraGlobalStrikes {
        strikes.push(Child::VaryaStrikeTalent);
    }
    let targets: Vec<_> = ctx
        .room
        .entities
        .iter_views()
        .filter(|e| e.kind == Kind::Hero && e.team != ctx.caster_team() && e.hp() > 0.0)
        .map(|e| (e.id, e.position()))
        .collect();
    // ARAL 00 #34269 -> #34956 -> #35208. The first delay
    // schedules the warning. The strike follows one warning later.
    for (target, pos) in targets.into_iter().rev() {
        for (count, &template) in strikes.iter().enumerate() {
            let warning_tick = ctx.tick + seconds_to_ticks(first_delay + count as f32 * interval);
            ctx.spawn_effect(
                KitEffectKind::VaryaStrike {
                    target,
                    warning_tick,
                    impact_tick: warning_tick + seconds_to_ticks(warning),
                    template,
                    radius,
                    damage,
                    repeat_mult,
                    minion_mult,
                },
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
        .with_exec(varya_b_dash),
)];

pub(super) static VARYA: HeroKitSpec = HeroKitSpec::new(
    T::Varya,
    HeroicPerkSpec::new("Perk__Varya")
        .crystal_aa()
        .on_attack(varya_perk_attack)
        .on_tick(varya_perk_tick),
    slot(T::Varya, S::A, CastTargeting::Directional)
        .with_startup(ValueSpec::var("DEFAULT_STARTUP", [1.1; 5]))
        .with_range(ValueSpec::var("Range", [12.0, 12.0, 12.0, 12.0, 14.0]))
        .with_cost(ValueSpec::var(
            "Energy Cost",
            [475., 475., 475., 475., 375.],
        ))
        .with_exec(varya_a_cast),
    slot(T::Varya, S::B, CastTargeting::InstantSelf)
        .with_cost(ValueSpec::var("Energy Cost", [200.; 5]))
        .with_exec(varya_b_cast),
    slot(T::Varya, S::C, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::var3("CAST_DURATION", [2.4; 3]))
        .with_range(ValueSpec::constant(180.0))
        .with_cost(ValueSpec::var3("Energy Cost", [300., 450., 600.]))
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
    );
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
        (
            ctx.var("Ability__Warhawk__A", rank, "DASH_DISTANCE", [-4.0; 5])
                .abs(),
            ctx.var("Ability__Warhawk__A", rank, "DASH_DURATION", [0.2; 5]),
        )
    };
    let dest = clamp_pos(Position {
        x: origin.x - dx * back,
        y: origin.y - dy * back,
    });
    ctx.move_self_forced(
        dest,
        crate::ForcedMoveKind::Dash,
        (back / dash_dur).max(1.0),
        0.0,
    );
    Ok(true)
}

pub(crate) const WARHAWK_GRENADE_ZONE: u8 = 54;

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
                matches!(
                    eff.kind,
                    KitEffectKind::GroundZone {
                        zone_kind: WARHAWK_GRENADE_ZONE,
                        ..
                    }
                )
            })
            .map_or_else(|| ctx.resolve_target_pos(target, 9.0), |e| e.position);
        for j in ctx.enemies_in_radius(center, 3.6, false) {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
            ctx.apply_stun(j, stun);
            ctx.pull_toward(j, center, 2.5);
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
        .with_zone_opts(WARHAWK_GRENADE_ZONE, 0.0, 0.0, false, (0.0, 0.0))
        .with_zone_end(dmg, 0, seconds_to_ticks(stun))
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
    let range = ctx
        .vars("Ability__Warhawk__C", rank)
        .var3("RANGE", [18.; 3]);
    let pos = ctx.resolve_target_pos(target, range);
    let previous =
        ctx.pop_owned_effect(|effect| matches!(effect.kind, KitEffectKind::WarhawkAim { .. }));
    let (mut targets, release_tick) = match previous.map(|effect| effect.kind) {
        Some(KitEffectKind::WarhawkAim {
            targets,
            release_tick,
            ..
        }) => (targets, release_tick),
        _ => {
            let window = 1.2;
            ctx.open_recast(slot, 1, 0, window);
            (Vec::new(), ctx.tick + seconds_to_ticks(window))
        }
    };
    if !matches!(target, CastTarget::SelfCast) {
        targets.push(pos);
    }
    let limit = if ctx.talent_special() == TalentSpecial::WarhawkFiveBarrageMissiles {
        5
    } else {
        3
    };
    if targets.len() >= limit || matches!(target, CastTarget::SelfCast) {
        warhawk_fire_barrage(ctx, rank, &targets);
    } else {
        ctx.spawn_effect(
            KitEffectKind::WarhawkAim {
                rank,
                release_tick,
                targets,
            },
            pos,
            pos,
        );
    }
    Ok(true)
}

pub(crate) fn warhawk_fire_barrage(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    positions: &[Position],
) {
    ctx.clear_recast(AbilitySlot::C);
    let v = ctx.vars("Ability__Warhawk__C", rank);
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
    let repeat = v.var3("DAMAGE_REDUCTION", [0.33; 3]);
    let slot = AbilitySlot::C;
    for (idx, &pos) in positions.iter().enumerate() {
        let arrival = ctx.tick + seconds_to_ticks(0.8 + 0.1 * idx as f32);
        ctx.spawn_effect_with_projectile(
            KitEffectKind::delayed_blast(
                slot.idx() as u8,
                arrival,
                2.8,
                impact,
                DamageSchool::Crystal,
            )
            .with_minion_mult(0.67)
            .with_bonus_mark(marks::WARHAWK_BARRAGE_HIT, repeat - 1.0)
            .with_mark(marks::WARHAWK_BARRAGE_HIT, 1, seconds_to_ticks(1.0)),
            pos,
            pos,
            Some(ProjectileDefinition::WarhawkBarrage),
        );
        ctx.spawn_child_effect(
            KitEffectKind::WarhawkWarning {
                impact_tick: arrival,
            },
            pos,
            pos,
            Child::WarhawkCWarning,
            ctx.tick,
            arrival,
        );
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                2.8,
                TICK_HZ / 2,
                arrival + TICK_HZ / 2,
                arrival + seconds_to_ticks(dur),
                burn / dur,
                DamageSchool::Crystal,
            )
            .with_zone_opts(55, 0.0, 0.0, false, (0.0, 0.0))
            .with_slow(slow, 0)
            .with_minion_mult(0.67),
            pos,
            pos,
        );
    }
}

static WARHAWK_VARIANTS: &[AbilityVariantSpec] = &[
    variant(
        HeroSlot::B2,
        sub("Ability__Warhawk__B_Detonate", CastTargeting::InstantSelf)
            .with_range(ValueSpec::constant(9.0))
            .with_cd(ValueSpec::constant(3.0))
            .with_exec(warhawk_b_cast),
    ),
    variant(
        HeroSlot::C2,
        sub(
            "Ability__Warhawk__C_Aim",
            CastTargeting::TargetLocationOrEntity,
        )
        .with_max_rank(3)
        .with_range(ValueSpec::constant(18.0))
        .with_cd(ValueSpec::zero())
        .with_exec(warhawk_c_cast),
    ),
];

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

#[test]
fn malene_shadow_dash_announces_the_point_terrain_lets_it_reach() {
    // Local Blitz d4777f7f at 248.65. A wall stopped the dash after 0.35
    // seconds while every client slid on to the unreachable goal.
    let mut world = crate::World::new(3, 2);
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = T::Malene.as_raw();
    // The validation lane has a rock starting at (18, 2).
    let origin = Position { x: 14., y: 3. };
    world.entities.set_position(0, origin);
    let mut events = Vec::new();
    malene_b2_cast(
        &mut HeroKitContext::new(&mut world, &mut events, 0),
        AbilitySlot::B,
        3,
        CastTarget::Point(Position { x: 24., y: 3. }),
    )
    .unwrap();
    let (destination, speed) = events
        .iter()
        .find_map(|event| match event {
            crate::Event::Combat(crate::CombatEvent::ForcedMove {
                destination, speed, ..
            }) => Some((*destination, *speed)),
            _ => None,
        })
        .unwrap();
    let distance = origin.dist(destination);
    assert!((3.9..4.).contains(&distance), "{destination:?}");
    // Ten units in 1.5 seconds, rounded to whole ticks.
    assert!((speed - 10. / 1.5).abs() < 0.3, "{speed}");
    for _ in 0..(distance / speed * crate::TICK_HZ as f32).round() as usize {
        assert_ne!(world.entities.position(0), destination);
        world.step();
    }
    assert!(world.entities.position(0).dist(destination) < 1e-4);
}
