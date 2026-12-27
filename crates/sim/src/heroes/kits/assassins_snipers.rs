//! Assassin & sniper hero kit specifications.

#[allow(unused_imports)]
use super::{
    S, T, clamp_pos, native_cd, native_range, native_range_cp, native_startup,
    native_startup_scaled, slot, sub, unit_dir, variant,
};
#[allow(unused_imports)]
use crate::combat::{AbilitySlot, CastTarget};
use crate::heroes::engine::over_time::{Damage, Repeating, Tail};

#[allow(unused_imports)]
use crate::ecs::score::DamageSchool;
#[allow(unused_imports)]
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, BuffStatKind, CastGate, CastTargeting, DamageKind,
    HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec, KitEffect, KitEffectKind, MarkKind,
    PrimitiveEffect, ResourceKind, ValueSpec, marks, seconds_to_ticks,
};
use crate::heroes::engine::{HomingImpact, ProjectileImpact};
use crate::heroes::native::vox;
#[allow(unused_imports)]
use crate::heroes::talents::TalentSpecial;
#[allow(unused_imports)]
use crate::{Kind, Position, ProjectileDefinition, TICK_HZ};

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
    // A takedown refreshes Shimmer Blade. The old blink must not
    // replace the newly available dagger or restart its timer later.
    ctx.clear_recast(AbilitySlot::A);
    ctx.reset_slot_cd_for_event(AbilitySlot::A);
}

fn anka_a_recast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let j = ctx.resolve_target_idx(target).ok_or("no blink target")?;
    if ctx.consume_mark(j, marks::ANKA_MARKED) == 0 {
        return Err("invalid marked target");
    }
    ctx.clear_recast(slot);
    let dest = ctx.room.entities.position(j);
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Blink, 80.0, 0.0);
    let dmg = ctx.vars("Ability__Anka__A2", rank).var_cp(
        "Damage",
        [50.0, 85.0, 120.0, 155.0, 225.0],
        0.6,
    ) * ctx.talent_dmg_mult(AbilitySlot::A);
    ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0.0, false);
    // The blink damage lives on A2, but the speed boost belongs to A.
    let v = ctx.vars("Ability__Anka__A", rank);
    let spd = ctx
        .talent_mod("BONUS_MOVESPEED_STRENGTH")
        .unwrap_or_else(|| v.var("Speed Amount", [3.; 5]));
    let dur = ctx
        .talent_mod("BONUS_MOVESPEED_DURATION")
        .unwrap_or_else(|| v.var("Speed Duration", [2.; 5]));
    ctx.add_decaying_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, dur);
    Ok(true)
}

fn anka_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Anka__A", rank);
    let range = super::eval_native_range(ctx, "Ability__Anka__A", rank)
        + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let damage = v.dmg(0, [25.0, 50.0, 75.0, 100.0, 150.0], 0.4, 0.0, 0.0);
    let speed = v.var("Shot Speed", [25.0; 5]);
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            0.6,
            damage,
            DamageSchool::Crystal,
        )
        .with_impact(ProjectileImpact::AnkaDagger),
        origin,
        end,
        Some(ProjectileDefinition::AnkaDagger),
    );
    Ok(true)
}

pub(crate) fn anka_dagger_impact(ctx: &mut HeroKitContext<'_, '_>, victim: usize, rank: u8) {
    // The hit is resolved before the mark. A lethal dagger has no
    // living blink destination and can itself trigger the perk.
    if ctx.room.entities.hp(victim) <= 0. {
        return;
    }
    let vars = ctx.vars("Ability__Anka__A", rank);
    let mark_duration = vars.var("TARGET_MARK_DUR", [2.8; 5]);
    let blink_duration = vars.var("BLINK_AVAIL_DUR", [2.5; 5]);
    let id = ctx.room.entities[victim].id;
    if ctx.add_mark(victim, marks::ANKA_MARKED, 1, 1, mark_duration) > 0 {
        ctx.open_recast(AbilitySlot::A, 1, id, blink_duration);
    }
}

fn anka_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Anka__B", rank);
    let range = super::eval_native_range(ctx, "Ability__Anka__B", rank);
    let speed = vars.var("Shot Speed", [35.0; 5]);
    let damage = vars.dmg_cp(0, [50.0, 80.0, 110.0, 140.0, 200.0], 0.45);
    let extra_hit = vars.var("ExtraHitModifier", [0.4; 5]);
    let (origin, (dx, dy), _) = ctx.aim_ray(target, range);
    for angle in [-24.0, -12.0, 0.0, 12.0, 24.0] {
        let (x, y) = rotate_dir(dx, dy, angle);
        let end = clamp_pos(Position {
            x: origin.x + x * range,
            y: origin.y + y * range,
        });
        ctx.spawn_effect_with_projectile(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                speed / TICK_HZ as f32,
                0.3,
                damage,
                DamageSchool::Crystal,
            )
            .with_piercing()
            .with_impact(ProjectileImpact::AnkaKnife { extra_hit }),
            origin,
            end,
            Some(ProjectileDefinition::AnkaKnives),
        );
    }
    Ok(true)
}

static ANKA_C_EFFS: &[PrimitiveEffect] = &[
    PrimitiveEffect::cleanse(
        false,
        ValueSpec::zero(),
        ValueSpec::var3("DashDuration", [0.6; 3]),
    ),
    PrimitiveEffect::dash(
        native_range("Ability__Anka__C"),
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
        .with_effects(&[PrimitiveEffect::skillshot(
            ValueSpec::dmg_cp(0, [25.0, 50.0, 75.0, 100.0, 150.0], 0.4),
            DamageKind::Crystal,
            native_range("Ability__Anka__A"),
            ValueSpec::var("Shot Speed", [25.; 5]),
            ValueSpec::constant(1.0),
        )
        .with_mark(MarkKind::Custom(marks::ANKA_MARKED), 1, 2.8)])
        .with_exec(anka_a_cast),
    slot(T::Anka, S::B, CastTargeting::Directional).with_exec(anka_b_cast),
    slot(T::Anka, S::C, CastTargeting::Directional).with_effects(ANKA_C_EFFS),
)
.with_variants(&[variant(
    HeroSlot::A2,
    sub("Ability__Anka__A2", CastTargeting::TargetLocationOrEntity)
        .with_gate(CastGate::RequiresStoredMark(marks::ANKA_MARKED))
        .with_range(ValueSpec::constant(60.0))
        .with_cd(native_cd("Ability__Anka__A"))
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
    baron_rocket_splash_at(ctx, tpos, Some(target_idx), splash);
}

pub(crate) fn baron_rocket_splash_at(
    ctx: &mut HeroKitContext<'_, '_>,
    tpos: Position,
    primary: Option<usize>,
    splash: f32,
) {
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
        if Some(j) != primary {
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

static BARON_A_EFFS: &[PrimitiveEffect] = &[PrimitiveEffect::delayed_blast(
    ValueSpec::var("Projectile Travel Time", [1.2; 5]),
    ValueSpec::var("AOE Radius", [3.0; 5]),
    ValueSpec::dmg(0, [40.0, 120.0, 200.0, 280.0, 360.0], 1.3, 0.0, 0.7),
    DamageKind::Crystal,
)
.with_slow(
    // Porcupine Mortar's tooltip uses BWR (bonus weapon), not total weapon.
    ValueSpec::var_scaled("Decaying Slow Amount", [0.1; 5], 0., 0., 0.001, 0.),
    ValueSpec::var("Decaying Slow Duration", [2.2; 5]),
)
.with_minion_mult(0.5)];

fn baron_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    const ABILITY: &str = "Ability__Baron__C";
    let v = ctx.vars(ABILITY, rank);
    let effects = [PrimitiveEffect::delayed_blast(
        ValueSpec::var3("Delay Before Impact", [3.0; 3]),
        ValueSpec::var3("Damage Radius", [5.0; 3]),
        ValueSpec::dmg3(0, [500.0, 750.0, 1000.0], 1.5, 0.0, 1.2),
        DamageKind::Crystal,
    )
    .with_inner(
        v.var3("Center Radius", [2.8; 3]),
        v.var3("Percent Damage At Edge", [0.65; 3]),
    )
    .with_reveal(v.var3("Reveal Duration", [3.; 3]))
    .with_minion_mult(0.5)];
    ctx.exec_primitives(ABILITY, slot, rank, target, &effects);
    Ok(true)
}

pub(super) static BARON: HeroKitSpec = HeroKitSpec::new(
    T::Baron,
    HeroicPerkSpec::new("Rocket Launcher")
        .on_attack(baron_on_basic_attack)
        .with_aa_mult(1.25),
    slot(T::Baron, S::A, CastTargeting::GroundPoint)
        .with_startup(native_startup("Ability__Baron__A"))
        .with_range(native_range_cp("Ability__Baron__A", 0.015))
        .with_charges(ValueSpec::var("Charges", [2.0; 5]), ValueSpec::zero())
        .castable_during_movement()
        .with_effects(BARON_A_EFFS),
    slot(T::Baron, S::B, CastTargeting::GroundPoint)
        .with_startup(native_startup_scaled("Ability__Baron__B", -0.002, -0.002))
        .with_distance_delay(&super::jump_jets::STARTUP)
        .with_exec(super::jump_jets::cast),
    slot(T::Baron, S::C, CastTargeting::GroundPoint)
        .with_passive(
            BuffStatKind::AttackRange,
            ValueSpec::var3("Passive Attack Range Bonus", [0.6, 1.2, 1.8]),
        )
        .with_exec(baron_c_cast),
);

// ============================================================================
// 8. Caine (tid=915)
// ============================================================================

fn caine_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    super::caine::update(ctx);
    super::caine::update_markers(ctx);
}

pub(crate) fn caine_check_basic_ammo(ctx: &mut HeroKitContext<'_, '_>, target: u32) -> bool {
    if super::caine::has_ammo(ctx) {
        return true;
    }
    ctx.events.push(
        crate::CombatEvent::CaineDryFire {
            source: ctx.caster_id(),
            target,
        }
        .into(),
    );
    ctx.room
        .feedback_effect(ctx.caster, crate::FeedbackEffect::CaineDryFire, ctx.events);
    false
}

pub(crate) fn caine_fire_basic(ctx: &mut HeroKitContext<'_, '_>, target: u32) -> bool {
    if super::caine::fire(ctx) {
        return true;
    }
    ctx.events.push(
        crate::CombatEvent::CaineDryFire {
            source: ctx.caster_id(),
            target,
        }
        .into(),
    );
    ctx.room
        .feedback_effect(ctx.caster, crate::FeedbackEffect::CaineDryFire, ctx.events);
    false
}

fn caine_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    super::caine::hit(ctx, target);
    (0., DamageSchool::Weapon)
}

fn caine_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let bullets = super::caine::update(ctx).remaining.min(3);
    if !super::caine::fire(ctx) {
        return Ok(false);
    }
    let tick = ctx.tick;
    let v = ctx.vars("Ability__Caine__A", rank);
    let range =
        v.var("RANGE", [8.0, 8.0, 8.0, 8.0, 9.5]) + ctx.talent_mod("BONUS_RANGE").unwrap_or(0.0);
    let damage = v.dmg(0, [35.0, 70.0, 105.0, 140.0, 175.0], 0.6, 1.15, 0.0);
    let slow = v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.6]);
    let duration = v.var("SLOW_DURATION", [2.0; 5]);
    let (origin, _, end) = ctx.aim_ray(target, range);
    let aim = ctx.resolve_target_pos(target, range);
    for index in 0..bullets {
        let last = index + 1 == bullets;
        let shot = KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            25.0 / TICK_HZ as f32,
            0.3,
            damage,
            DamageSchool::Weapon,
        )
        .with_slow(slow, seconds_to_ticks(duration))
        .with_impact(ProjectileImpact::CaineTripleTap { aim, last });
        if index == 0 {
            ctx.spawn_effect_with_projectile(
                shot,
                origin,
                end,
                Some(ProjectileDefinition::CaineTripleTap),
            );
            if last {
                super::caine::finish_triple_tap(ctx);
            }
        } else {
            ctx.spawn_effect(
                KitEffectKind::ScheduledProjectile {
                    release_tick: tick + seconds_to_ticks(0.1) * u64::from(index),
                    shot: Box::new(shot),
                    definition: ProjectileDefinition::CaineTripleTap,
                },
                origin,
                end,
            );
        }
    }
    Ok(bullets > 0)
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
    use halcyon_data::ability_profiles::{CAINE_DASH_RANGE, CAINE_DASH_SECONDS};
    let range = ctx
        .vars("Ability__Caine__B", rank)
        .var("RANGE", [CAINE_DASH_RANGE; 5]);
    super::fixed_dash(
        ctx,
        target,
        range,
        CAINE_DASH_SECONDS,
        super::FixedDashKind::OnceMore,
    );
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
    ) as u8;
    super::caine::once_more(ctx, loaded);
    Ok(true)
}

fn caine_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if !super::caine::fire(ctx) {
        return Ok(false);
    }
    let v = ctx.vars("Ability__Caine__C", rank);
    let damage = v.dmg3(0, [50.0, 75.0, 100.0], 1.0, 1.35, 0.0);
    let blast = v.dmg3(1, [125.0, 200.0, 275.0], 1.2, 0.0, 0.0) * ctx.talent_dmg_mult(slot);
    let threshold = super::caine::execute_threshold(ctx, rank);
    let range = super::eval_native_range(ctx, "Ability__Caine__C", rank);
    let (origin, _, end) = ctx.aim_ray(target, range);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            50.0 / TICK_HZ as f32,
            0.3,
            damage,
            DamageSchool::Weapon,
        )
        .with_piercing()
        .with_impact(ProjectileImpact::CaineExecution {
            aim: ctx.resolve_target_pos(target, range),
            blast,
            threshold,
        }),
        origin,
        end,
        Some(ProjectileDefinition::CaineExecution),
    );
    Ok(true)
}

pub(crate) fn caine_execution_impact(
    ctx: &mut HeroKitContext<'_, '_>,
    center: Position,
    damage: f32,
    threshold: f32,
) {
    for j in ctx.enemies_in_radius(center, 2.0, false) {
        if ctx.room.is_untargetable(j) {
            continue;
        }
        super::caine::explosion(ctx, j);
        ctx.deal_damage(j, damage, DamageSchool::Crystal, 0.0, false);
        let tv = ctx.room.entities.vitals(j);
        if tv.hp > 0.0 && tv.max_hp > 0.0 && tv.hp / tv.max_hp <= threshold {
            ctx.deal_damage(
                j,
                tv.hp
                    + ctx.room.entities.shield_state(j).barrier
                    + ctx.room.entities.shield_state(j).fortified_health * 2.0,
                DamageSchool::True,
                1.0,
                false,
            );
        }
    }
}

pub(super) static CAINE: HeroKitSpec = HeroKitSpec::new(
    T::Caine,
    HeroicPerkSpec::new("Peacemaker")
        .on_tick(caine_on_tick)
        .on_attack(caine_on_basic_attack),
    slot(T::Caine, S::A, CastTargeting::Directional)
        .with_target_check(super::caine::check_ammo)
        .with_exec(caine_a_cast),
    slot(T::Caine, S::B, CastTargeting::Directional).with_exec(caine_b_cast),
    slot(T::Caine, S::C, CastTargeting::Directional)
        .with_target_check(super::caine::check_ammo)
        .with_exec(caine_c_cast),
)
.with_resource(ResourceKind::None, 0.0, 0.0, 0.0);

// ============================================================================
// 17. Gwen (tid=395)
// ============================================================================

fn gwen_on_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if !ctx.room.is_aral_lane() && ctx.room.entities.ability_ranks(ctx.caster)[1] > 0 {
        let last_dmg = ctx.kit().map_or(0, |k| k.last_damaged_tick);
        if last_dmg == 0 || ctx.tick >= last_dmg + TICK_HZ * 5 {
            // In these scenes the permanent controller (812) owns the
            // travel bonus. Its refresh must not create a flat boost (21).
            let controller = ctx.room.is_5v5_enabled()
                || ctx.room.blitz_state().is_some_and(|blitz| {
                    blitz.variant == crate::maps::blitz::BlitzVariant::Standard
                });
            if controller {
                ctx.add_mark_ticks(ctx.caster, marks::GWEN_TRAVEL, 1, 1, 3);
                ctx.bind_mark_stats(marks::GWEN_TRAVEL, &[(BuffStatKind::MoveSpeedFlat, 0.6)]);
            } else {
                ctx.add_buff_ticks(ctx.caster, BuffStatKind::MoveSpeedFlat, 0.6, 3);
            }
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
    native_range("Ability__Gwen__A"),
    super::gwen::HALF_ANGLE,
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
        ctx.reset_slot_cd_for_event(AbilitySlot::A);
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
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let range = super::eval_native_range(ctx, "Ability__Gwen__C", rank);
    let (card, definition) = super::gwen::card(ctx, rank);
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
        ctx.spawn_effect_with_projectile(card.clone(), origin, end, definition);
    }
    Ok(true)
}

pub(super) static GWEN: HeroKitSpec = HeroKitSpec::new(
    T::Gwen,
    HeroicPerkSpec::new("Boomstick")
        .on_tick(gwen_on_tick)
        .on_attack(gwen_legacy_basic_attack),
    slot(T::Gwen, S::A, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Gwen__A"))
        .with_effects(GWEN_A_EFFS)
        .with_exec(super::gwen::buckshot),
    slot(T::Gwen, S::B, CastTargeting::InstantSelf).with_exec(gwen_b_cast),
    slot(T::Gwen, S::C, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Gwen__C"))
        .with_exec(gwen_c_cast),
);

// ============================================================================
// 18. Idris (tid=273)
// ============================================================================

pub(crate) fn idris_unlocked_paths_for_room(
    room: &crate::ecs::world::Room<'_>,
    index: usize,
) -> (bool, bool) {
    idris_paths_at_delta(room, index, 0.)
}

impl crate::ecs::world::Room<'_> {
    /// Project an intermediate equipment step while retaining the active
    /// infusion and the Path of the Seeker talent from the settled hero.
    pub fn idris_paths_with_crystal_delta(&self, actor: u32, delta: f32) -> (bool, bool) {
        self.entities
            .gameplay_index(actor)
            .map_or((false, false), |index| {
                idris_paths_at_delta(self, index, delta)
            })
    }
}

fn idris_paths_at_delta(
    room: &crate::ecs::world::Room<'_>,
    index: usize,
    crystal_delta: f32,
) -> (bool, bool) {
    let Some(e) = room.entities.get(index) else {
        return (false, false);
    };
    // Match entity_attack_range: an equipment-only world can carry
    // Idris's template for stamina conversion without running his perk.
    if e.type_id != T::Idris.as_raw()
        || !(room.hero_kit_enabled() || room.entities.hero_kit(index).is_some())
    {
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
    let cp = e.item_stats.crystal + crystal_delta;
    (both || bonus_wp >= 100.0, both || cp >= 100.0)
}

fn idris_paths(ctx: &HeroKitContext<'_, '_>) -> (bool, bool) {
    idris_unlocked_paths_for_room(ctx.room, ctx.caster)
}

fn idris_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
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
        let bonus = ctx.room.entities[ctx.caster].item_stats.crystal * 0.8;
        if bonus > 0.0 {
            // ARAL 00 (ff8a37e1) #14246/#14720/#16446: both ranged and melee
            // Crystal Path attacks emit the crystal component with word=1.
            ctx.deal_damage_with_effect(
                target,
                bonus,
                DamageSchool::Crystal,
                0.0,
                false,
                crate::ImpactEffect::IdrisCrystalAttack,
            );
        }
    }
    (0.0, DamageSchool::Weapon)
}

fn idris_shroudstep_dash(ctx: &mut HeroKitContext<'_, '_>, aim: Position) {
    use halcyon_data::ability_profiles::{
        IDRIS_DASH_DISTANCE, IDRIS_DASH_SECONDS, IDRIS_DASH_SPEED,
    };
    let origin = ctx.caster_pos();
    let status = ctx.room.entities.status(ctx.caster);
    if origin.dist(aim) < 0.001 || status.root.active(ctx.tick) || status.stun.active(ctx.tick) {
        return;
    }
    // ff8a37e1 #27552..62: retain the coordinate differences through
    // normalization. The direction and the final position each round once.
    let delta = |p: Position| {
        (
            f64::from(p.x) - f64::from(origin.x),
            f64::from(p.y) - f64::from(origin.y),
        )
    };
    let (dx, dy) = delta(aim);
    let length = dx.hypot(dy);
    let (dx, dy) = ((dx / length) as f32, (dy / length) as f32);
    let point = |distance| Position {
        x: dx.mul_add(distance, origin.x),
        y: dy.mul_add(distance, origin.y),
    };
    let clear =
        |p| ctx.room.spell_motion_clear(origin, p) && ctx.room.project_spell_landing(p) == Some(p);
    let mut travel = IDRIS_DASH_DISTANCE;
    let clipped = !clear(point(travel));
    if clipped {
        // Stop at the last clear point on the same ray. Projecting onto
        // nearby ground could otherwise move the caster across a wall.
        let mut blocked = travel;
        travel = 0.;
        while blocked - travel > 0.005 {
            let mid = (travel + blocked) * 0.5;
            if clear(point(mid)) {
                travel = mid;
            } else {
                blocked = mid;
            }
        }
    }
    if travel > 0. {
        let end = point(travel);
        let speed = if clipped {
            IDRIS_DASH_SPEED
        } else {
            let (x, y) = delta(end);
            x.hypot(y) as f32 / IDRIS_DASH_SECONDS
        };
        ctx.move_self_forced(end, crate::ForcedMoveKind::Dash, speed, 0.);
    }
}

fn idris_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    crate::heroes::native::chakram::pause(ctx.room, ctx.caster);
    crate::heroes::native::chakram::defer_catch(ctx, 0.6);
    let (wp_path, _cp_path) = idris_paths(ctx);
    let goal = ctx.resolve_target_pos(target, 5.5);
    if wp_path {
        ctx.move_self_forced(goal, crate::ForcedMoveKind::Blink, 80.0, 0.0);
    } else {
        idris_shroudstep_dash(ctx, goal);
    }
    crate::heroes::native::chakram::after_movement(ctx, if wp_path { 0.1 } else { 0.5 });
    let last_dmg = ctx.kit().map_or(0, |k| k.last_damaged_tick);
    let lockout = ctx.room.idris_barrier_lockout_ticks(ctx.caster);
    if last_dmg == 0 || ctx.tick >= last_dmg + lockout {
        let v = ctx.vars("Ability__Idris__A", rank);
        let bar = v.var_wp("Barrier Strength", [90.0, 130.0, 170.0, 210.0, 250.0], 1.2)
            * ctx.talent_barrier_mult(AbilitySlot::A);
        let duration = v.var("Barrier Duration", [2.; 5]);
        ctx.grant_barrier(ctx.caster, bar, duration, None);
    }
    let emp_amp = ctx.var(
        "Ability__Idris__A",
        rank,
        "Empowered Damage Amp",
        [0.3, 0.3, 0.3, 0.3, 0.5],
    );
    let bonus_wp = ctx.room.entities[ctx.caster].weapon_power() * emp_amp;
    let window = ctx.var(
        "Ability__Idris__A",
        rank,
        "Empowered Available Duration",
        [4.; 5],
    );
    ctx.empower_next_attacks(1, bonus_wp, false, 0.0, 0.0, 0.0, 0.0, window);
    Ok(true)
}

#[test]
fn idris_path_projection_tracks_the_simulated_range_bonus() {
    let mut world = crate::World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities[0].type_id = T::Idris.as_raw();
    world.entities.set_gold(0, 5000);
    world.purchase(1, crate::BasicItem::Shatterglass).unwrap();
    let range = world.entity_attack_range(0);
    assert_eq!(world.idris_unlocked_paths(1), (false, false));
    world.enable_builtin_hero_kits();
    assert_eq!(world.idris_unlocked_paths(1), (false, true));
    assert_eq!(
        world.entity_attack_range(0),
        range + halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS
    );
}

#[test]
fn idris_shroudstep_matches_every_aral_dash_coordinate_and_speed() {
    // ff8a37e1 JSONL: 0416 row, 042E origin, 0416 aim, 0403 landing and speed.
    // The request before #27552 is outside range. Use the published play.
    #[rustfmt::skip]
    let captures = [
        (9550,  [0xc1933e4b, 0xbf1087ee], [0xc1b710f5, 0xbea6be1c], [0xc1b73134, 0xbea65000], 0x41100145),
        (27552, [0xc08b761a, 0x40cff06c], [0xbf750a0a, 0x40634ad5], [0xbf750716, 0x40634a30], 0x41100146),
        (37388, [0xc211c1bf, 0xbf9f3136], [0xc201eb62, 0x3ee1c028], [0xc2013197, 0x3f04a351], 0x41100146),
        (48436, [0x419551c1, 0x40fae818], [0x41b94eb0, 0x40fe9785], [0x41b94ebc, 0x40fe9786], 0x41100145),
        (52135, [0xc1a04772, 0x40d98eaa], [0xc1c03139, 0x4096eb6e], [0xc1c03143, 0x4096eb59], 0x41100147),
        (72301, [0xc25b2044, 0x3cda37a9], [0xc263e0d8, 0x40723d0a], [0xc2642eb4, 0x407a98d3], 0x41100145),
        (76712, [0xc2627f3a, 0xbecd2a8a], [0xc2722f55, 0xbe5d28f5], [0xc2747a20, 0xbe418527], 0x4110014a),
        (82088, [0x410740d6, 0xbff96d8b], [0x414a12bd, 0xbff2eaed], [0x414f3f78, 0xbff269dc], 0x41100146),
        (86427, [0x41e9113f, 0x4016285a], [0x41c9a366, 0x3e278860], [0x41c9990a, 0x3e24a7b7], 0x41100146),
    ];
    let point = |[x, y]: [u32; 2]| Position {
        x: f32::from_bits(x),
        y: f32::from_bits(y),
    };
    for (row, origin, aim, landing, speed_bits) in captures {
        let mut world = crate::World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[1, 0, 1, 0, 0, 1]).unwrap();
        world.use_aral_lane().unwrap();
        world.entities[0].type_id = T::Idris.as_raw();
        world.entities.set_position(0, point(origin));
        let mut events = Vec::new();
        idris_shroudstep_dash(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            point(aim),
        );
        let end = world.entities.position(0);
        assert_eq!([end.x.to_bits(), end.y.to_bits()], landing, "#{row}");
        assert!(events.iter().any(|ev| matches!(
            ev, crate::Event::Combat(crate::CombatEvent::ForcedMove { kind: crate::ForcedMoveKind::Dash, speed, .. })
                if speed.to_bits() == speed_bits
        )), "#{row}");
    }
}

#[test]
fn idris_aral_dash_extends_the_short_aim_to_the_recorded_destination() {
    // ff8a37e1, records 76426 (0416), 76427 (042E) and 76436 (0403).
    let point = |x, z| Position {
        x: f32::from_bits(x),
        y: f32::from_bits(z),
    };
    let origin = point(0xc262_7f3a, 0xbecd_2a8a);
    let aim = point(0xc272_2f55, 0xbe5d_28f5);
    let landing = point(0xc274_7a20, 0xbe41_8527);
    let mut world = crate::World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[1, 0, 1, 0, 0, 1]).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = T::Idris.as_raw();
    world.entities.set_position(0, origin);
    let mut events = Vec::new();
    idris_a_cast(
        &mut HeroKitContext::new(&mut world, &mut events, 0),
        AbilitySlot::A,
        1,
        CastTarget::Point(aim),
    )
    .unwrap();
    assert!(world.entities.position(0).dist(landing) < 0.00001);
    assert!(events.iter().any(|ev| matches!(
        ev, crate::Event::Combat(crate::CombatEvent::ForcedMove { kind: crate::ForcedMoveKind::Dash, speed, .. })
            if speed.to_bits() == 0x4110_014a
    )));
}

#[test]
fn idris_dash_during_a_leap_keeps_its_own_landing() {
    use crate::heroes::engine::{FixedDashKind, flight::Travel};
    let mut world = crate::World::new(3, 2);
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = T::Idris.as_raw();
    let origin = Position { x: 10., y: 0. };
    world.entities.set_position(0, origin);
    let mut events = Vec::new();
    Travel::timed(origin, Position { x: 6., y: 0. }, 0.4, 0.).launch(
        &mut HeroKitContext::new(&mut world, &mut events, 0),
        FixedDashKind::ShimmerStrike,
    );
    world.step();
    world.step();
    let aim = Position { x: 10., y: 4. };
    idris_shroudstep_dash(&mut HeroKitContext::new(&mut world, &mut events, 0), aim);
    let landing = world.entities.position(0);
    assert!(landing.y > 1.);
    for _ in 0..10 {
        world.step();
        assert_eq!(world.entities.position(0), landing);
    }
}

#[test]
fn idris_dash_uses_direction_and_clips_at_terrain_without_extending_its_lock() {
    for (origin, aim, rooted, distance) in [
        (
            Position { x: 10., y: 0. },
            Position { x: 12., y: 0. },
            false,
            4.5,
        ),
        // The validation lane has a rock starting at (18, 2).
        (
            Position { x: 16., y: 3. },
            Position { x: 17., y: 3. },
            false,
            2.,
        ),
        (
            Position { x: 1., y: 0. },
            Position { x: 0., y: 0. },
            false,
            1.,
        ),
        (
            Position { x: 10., y: 0. },
            Position { x: 12., y: 0. },
            true,
            0.,
        ),
        (
            Position { x: 10., y: 0. },
            Position { x: 10., y: 0. },
            false,
            0.,
        ),
    ] {
        let mut world = crate::World::new(3, 2);
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = T::Idris.as_raw();
        world.entities.set_position(0, origin);
        world
            .entities
            .status_mut(0)
            .root
            .set_unattributed(u64::from(rooted));
        let mut events = Vec::new();
        idris_shroudstep_dash(&mut HeroKitContext::new(&mut world, &mut events, 0), aim);
        let end = world.entities.position(0);
        assert!((origin.dist(end) - distance).abs() < 0.005);
        assert!(world.spell_motion_clear(origin, end));
        assert_eq!(world.project_spell_landing(end), Some(end));
        let mut motions = events.iter().filter_map(|event| match event {
            crate::Event::Combat(crate::CombatEvent::ForcedMove {
                kind: crate::ForcedMoveKind::Dash,
                speed,
                duration_seconds,
                ..
            }) => Some((*speed, *duration_seconds)),
            _ => None,
        });
        if distance > 0. {
            let (speed, duration) = motions.next().unwrap();
            assert!((speed - 9.000_31).abs() < 0.000_01);
            assert!((duration - distance / 9.).abs() < 0.001);
            assert_eq!(
                world.entities.hero_kit(0).unwrap().forced_move_lock_until,
                seconds_to_ticks(duration).max(2)
            );
        }
        assert_eq!(motions.next(), None);
    }
}

#[test]
fn aral_idris_shroudstep_barrier_waits_for_the_last_blocked_contact() {
    use crate::{CombatEvent, Event, HeroAbilityEvent};
    for (age, ready) in [(139, false), (140, true)] {
        let mut world = crate::World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = T::Idris.as_raw();
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        world.entities.clear_hero_kit(0);
        let mut events = Vec::new();
        let hp = world.entities.hp(0);
        for tick in [600, 620] {
            world.tick = tick;
            world.advance_aral_stage(&mut events);
            events.clear();
            world.apply_damage(
                2,
                1,
                0,
                70.,
                (DamageSchool::Crystal, crate::ImpactEffect::VaryaStrike),
                &mut events,
            );
            assert_eq!(world.entities.hp(0), hp);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { .. })))
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::IdrisContactLockout { target: 1 })
                    ))
                    .count(),
                1
            );
        }
        world.tick += age;
        let pos = world.entities.position(0);
        idris_a_cast(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            AbilitySlot::A,
            1,
            CastTarget::Point(pos),
        )
        .unwrap();
        assert_eq!(world.entities.shield_state(0).barrier > 0., ready);
    }
}

#[test]
fn idris_first_damage_locks_out_shroudstep_barrier_until_the_exact_deadline() {
    for (bonus_weapon, delay) in [(0., 140), (100., 80)] {
        for (offset, ready) in [(delay - 1, false), (delay, true)] {
            let mut world = crate::World::new(3, 2);
            world.enable_builtin_hero_kits();
            world.entities[0].type_id = T::Idris.as_raw();
            world.entities[0].item_stats.bonus_weapon = bonus_weapon;
            world.entities.set_ability_ranks(0, [1, 0, 0]);
            world.entities.clear_hero_kit(0);
            world.tick = 100;
            let mut events = Vec::new();
            let enemy = world
                .entities
                .iter()
                .find(|e| e.kind == Kind::Hero && e.team != world.entities[0].team)
                .unwrap();
            let (source, team) = (enemy.id, enemy.team);
            world.apply_damage(
                source,
                team,
                0,
                10.,
                (DamageSchool::True, crate::ImpactEffect::Standard),
                &mut events,
            );
            assert_eq!(world.idris_barrier_lockout_ticks(0), delay);
            assert_eq!(world.entities.hero_kit(0).unwrap().last_damaged_tick, 100);
            world.tick += offset;
            let pos = world.entities.position(0);
            idris_a_cast(
                &mut HeroKitContext::new(&mut world, &mut events, 0),
                AbilitySlot::A,
                1,
                CastTarget::Point(pos),
            )
            .unwrap();
            assert_eq!(world.entities.shield_state(0).barrier > 0., ready);
        }
    }
}

fn idris_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    use crate::heroes::native::chakram;
    let damage = ctx.dmg(
        "Ability__Idris__B",
        rank,
        0,
        [60.0, 110.0, 160.0, 210.0, 260.0],
        (1.0, 0.0, 0.8),
    ) * ctx.talent_dmg_mult(slot);
    let refund = ctx
        .vars("Ability__Idris__B", rank)
        .var("Stamina From Hero Impacts", [10.; 5]);
    let spread = (ctx.talent_special() == TalentSpecial::IdrisTripleChakram)
        .then(|| ctx.talent_mod("ANGLE_MODIFIER").unwrap_or(25.));
    let aim = ctx.resolve_target_pos(target, halcyon_data::ability_profiles::IDRIS_CHAKRAM_AIM);
    chakram::pause(ctx.room, ctx.caster);
    chakram::throw(
        ctx.room,
        ctx.events,
        ctx.caster,
        aim,
        damage,
        Some(refund),
        spread,
    );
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
        .with_range(ValueSpec::constant(
            halcyon_data::ability_profiles::IDRIS_CHAKRAM_AIM,
        ))
        .with_cost(ValueSpec::var("Alt Energy Cost", [30.0; 5]))
        .with_exec(idris_b_cast),
    slot(T::Idris, S::C, CastTargeting::TargetAnyHero)
        .with_range(ValueSpec::constant(6.0))
        .with_target_check(super::shimmer_strike::check_host)
        .with_exec(super::shimmer_strike::cast),
)
.with_resource(ResourceKind::Stamina, 100.0, 100.0, 7.5)
// ARAL 00 #57725..34: +300 energy, +30 stamina, +4 regen, then
// 1.02/tenth instead of 0.75. The effective rate is from this purchase.
.with_energy_conversion(
    halcyon_data::ability_profiles::IDRIS_ENERGY_TO_STAMINA,
    halcyon_data::ability_profiles::ITEM_ENERGY_REGEN_TO_STAMINA,
)
.with_variants(&[variant(
    HeroSlot::C2,
    sub("Ability__Idris__C_LeapOff", CastTargeting::Directional)
        .with_max_rank(3)
        .with_range(ValueSpec::constant(6.0))
        .with_cd(native_cd("Ability__Idris__C"))
        .with_target_check(super::shimmer_strike::check_leap)
        .with_exec(super::shimmer_strike::leap),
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
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::KestrelCamoRefillsGlimmershot {
        let max_c = ctx.room.kit_max_charges(ctx.caster, AbilitySlot::A);
        let st = ctx.kit_or_insert();
        st.charges[0] = max_c;
        st.charges_initialized[0] = true;
    }
    let (dur, spd, trap_dmg, stun, grace, arm, ready, radius) = {
        let v = ctx.vars("Ability__Kestrel__B", rank);
        (
            v.var_cp("StealthDuration", [1.2, 1.2, 1.2, 1.2, 1.7], 0.03),
            v.var_wp("MoveSpeedBonus", [1.0; 5], 0.005),
            v.dmg_cp(0, [140.0, 230.0, 320.0, 410.0, 500.0], 1.2),
            v.var("StunDuration", [0.8; 5]),
            v.var("GracePeriodAtStart", [0.7; 5]),
            v.var("TrapArmDuration", [1.2; 5]),
            v.var_cp("TrapReadyDuration", [4., 5., 6., 7., 8.], 0.01),
            v.var("TrapAOESize", [3.; 5]),
        )
    };
    ctx.set_stealth(
        ctx.caster,
        crate::StealthKind::KestrelCamouflage,
        dur,
        spd,
        grace,
    );
    let pos = ctx.caster_pos();
    ctx.spawn_effect(
        KitEffectKind::trap_zone(
            1,
            ctx.tick + seconds_to_ticks(arm),
            ctx.tick + seconds_to_ticks(arm + ready),
            radius,
            radius,
            trap_dmg,
            DamageSchool::Crystal,
        )
        .with_cc(seconds_to_ticks(stun), 0, 0)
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
        ValueSpec::var3("ShotRadius", [1.; 3]),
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
        .with_startup(native_startup("Ability__Kestrel__A"))
        .with_range(ValueSpec::constant(10.0))
        .with_charges(ValueSpec::var("Charges", [4.0; 5]), ValueSpec::zero())
        .with_exec(kestrel_a_cast),
    slot(T::Kestrel, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("TrapAOESize", [3.0; 5]))
        .with_gate(CastGate::RequiresNotRecentlyDamaged)
        .with_exec(kestrel_b_cast),
    slot(T::Kestrel, S::C, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Kestrel__C"))
        .with_range(ValueSpec::constant(200.0))
        .with_exec(kestrel_c_cast),
);

// ============================================================================
// 25. Kinetic (tid=420)
// ============================================================================

fn kinetic_on_basic_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::TRACER_SHOTS);
    if stacks > 0 && ctx.room.entities.hp(target) > 0.0 {
        ctx.launch_homing(
            target,
            None,
            None,
            ProjectileDefinition::KineticTracer,
            10.0,
            HomingImpact::BasicBonus {
                damage: f32::from(stacks) * 18.0,
            },
        );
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
    let vars = ctx.vars("Ability__Kinetic__A", rank);
    let mut range = super::eval_native_range(ctx, "Ability__Kinetic__A", rank)
        + ctx.talent_mod("RANGE").unwrap_or(0.0);
    let mut damage = vars.dmg(0, [60.0, 100.0, 140.0, 180.0, 260.0], 1.4, 0.8, 0.0);
    let mut slow = 0.0;
    let mut slow_duration = 0;
    let mut stun = 0;
    let mut speed = vars.var("SHOT_SPEED", [24.0; 5]);
    let definition = if charged {
        let b_rank = ctx.room.entities.ability_ranks(ctx.caster)[1].max(1);
        let b = ctx.vars("Ability__Kinetic__B", b_rank);
        damage *= 1.0 + b.var("EMP_DAMAGE_AMP", [0.3, 0.35, 0.4, 0.45, 0.5]);
        range += vars.var("EMP_BONUS_RANGE", [3.0; 5]);
        speed = vars.var("EMP_SHOT_SPEED", [24.0; 5]);
        slow = b.var("EMP_SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5]);
        slow_duration = seconds_to_ticks(b.var("EMP_SLOW_DURATION", [1.0; 5]));
        if b_rank >= 5 {
            stun = seconds_to_ticks(b.var("EMP_STUN_DURATION", [0.2; 5]));
        }
        ctx.clear_recast(AbilitySlot::A);
        ProjectileDefinition::KineticChargedPlasma
    } else {
        ProjectileDefinition::KineticPlasma
    };
    let (origin, direction, end) = ctx.aim_ray(target, range);
    let spread: &[f32] = if ctx.talent_special() == TalentSpecial::KineticTripleBurstA {
        &[0.0, -7.0, 7.0]
    } else {
        &[0.0]
    };
    for (index, &angle) in spread.iter().enumerate() {
        let (dx, dy) = rotate_dir(direction.0, direction.1, angle);
        let goal = if index == 0 {
            end
        } else {
            clamp_pos(Position {
                x: origin.x + dx * range,
                y: origin.y + dy * range,
            })
        };
        ctx.spawn_effect_with_projectile(
            KitEffectKind::projectile(
                slot.idx() as u8,
                rank,
                speed / TICK_HZ as f32,
                0.3,
                damage,
                DamageSchool::Crystal,
            )
            .with_slow(slow, slow_duration)
            .with_cc(stun, 0, 0)
            .with_impact(ProjectileImpact::KineticPlasma {
                grant_stack: index == 0,
            }),
            origin,
            goal,
            Some(definition),
        );
    }
    Ok(true)
}

pub(crate) fn kinetic_plasma_impact(ctx: &mut HeroKitContext<'_, '_>, grant_stack: bool) {
    if grant_stack {
        ctx.add_mark(ctx.caster, marks::TRACER_SHOTS, 1, 4, 6.0);
        if ctx.talent_special() == TalentSpecial::KineticHitAReducesB {
            ctx.reduce_slot_cd(AbilitySlot::B, 2.0);
        }
    }
}

fn kinetic_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Kinetic__B", rank);
    let range = vars.var("RANGE", [4.5; 5]);
    let duration = vars.var("DASH_DURATION", [0.2; 5]);
    let charge_duration = vars.var("ABILITY_SWAP_DURATION", [3.0; 5]);
    let dest = ctx.resolve_target_pos(target, range);
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, range / duration, 0.0);
    ctx.add_mark(ctx.caster, marks::CHARGED_KINETIC, 1, 1, charge_duration);
    ctx.reset_slot_cd_for_event(AbilitySlot::A);
    Ok(true)
}

fn kinetic_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Kinetic__C", rank);
    let range = vars.var3("RANGE", [20.0; 3]);
    let Some(j) = ctx.resolve_target_idx(target).or_else(|| {
        let aim = ctx.resolve_target_pos(target, range);
        ctx.enemies_in_radius(aim, 2.0, false)
            .into_iter()
            .min_by(|&a, &b| {
                ctx.room
                    .entities
                    .position(a)
                    .dist(aim)
                    .total_cmp(&ctx.room.entities.position(b).dist(aim))
            })
    }) else {
        return Ok(false);
    };
    if ctx.room.entities[j].team == ctx.caster_team()
        || ctx.room.entities.hp(j) <= 0.0
        || ctx.room.is_untargetable(j)
    {
        return Ok(false);
    }
    let stacks = ctx.consume_mark(ctx.caster, marks::TRACER_SHOTS);
    let base = ctx.eval_var(
        "Ability__Kinetic__C",
        rank,
        ValueSpec::var3_scaled("DAMAGE", [250.0, 400.0, 550.0], 1.2).with_wp(1.2),
    );
    let vars = ctx.vars("Ability__Kinetic__C", rank);
    let boost = vars.var3("DAMAGE_MULTIPLIER_PER_STACK", [0.25; 3]);
    let speed = vars.var3("SHOT_SPEED", [35.0; 3]);
    let damage = base * (1.0 + boost * f32::from(stacks)) * ctx.talent_dmg_mult(slot);
    ctx.launch_homing(
        j,
        None,
        Some(slot),
        ProjectileDefinition::KineticChargedBlast,
        speed,
        HomingImpact::KineticChargedBlast { damage },
    );
    Ok(true)
}

pub(super) static KINETIC: HeroKitSpec = HeroKitSpec::new(
    T::Kinetic,
    HeroicPerkSpec::new("Tracer Shots").on_attack(kinetic_on_basic_attack),
    slot(T::Kinetic, S::A, CastTargeting::Directional).with_exec(kinetic_a_cast),
    slot(T::Kinetic, S::B, CastTargeting::Directional).with_exec(kinetic_b_cast),
    slot(T::Kinetic, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::var3("CHANNEL_DURATION", [1.0; 3]))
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
        let speed = ctx.var("Ability__Koshka__A", rank, "TravelSpeed", [20.; 5]);
        super::dash_at_speed(ctx, dest, speed);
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
    let (dmg, per_hit, emp_dmg, barrier_duration, stacks, duration, radius) = {
        let v = ctx.vars("Ability__Koshka__B", rank);
        (
            v.dmg_cp(0, [60.0, 100.0, 140.0, 180.0, 260.0], 0.8) * ctx.talent_dmg_mult(slot),
            v.var_cp("BARRIER_PER_HIT", [25.0, 45.0, 65.0, 85.0, 125.0], 0.3),
            v.dmg(1, [40.0, 70.0, 100.0, 130.0, 190.0], 1.5, 0.3, 0.0) * ctx.talent_dmg_mult(slot),
            v.var("BARRIER_DURATION", [2.0; 5]),
            v.var("Empowered_Attack_Stacks", [2.0; 5]).round().max(1.0) as u8,
            v.var("Stack_Duration", [4.; 5]),
            v.var("DamageRadius", [3.9; 5]),
        )
    };
    let mut hero_hits = 0u8;
    for j in ctx.enemies_in_radius(ctx.caster_pos(), radius, false) {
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
            barrier_duration,
            None,
        );
    }
    ctx.empower_next_attacks(stacks, emp_dmg, true, 0.0, 0.0, 0.0, 0.0, duration);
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
    let v = ctx.vars("Ability__Koshka__C", rank);
    let dur = v.var3("Stun_Duration", [2.2; 3]);
    let range = v.var3("Range", [6.; 3]);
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
            (range, 1.5),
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
    slot(T::Koshka, S::A, CastTargeting::TargetEnemy).with_exec(koshka_a_cast),
    slot(T::Koshka, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("DamageRadius", [3.9; 5]))
        .with_exec(koshka_b_cast),
    slot(T::Koshka, S::C, CastTargeting::TargetEnemy).with_exec(koshka_c_cast),
);

// ============================================================================
// 34. Miho (tid=919)
// ============================================================================

pub(crate) fn miho_apply_keen_eye(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize, stacks: u8) {
    if target_idx >= ctx.room.entities.len() || ctx.room.entities.hp(target_idx) <= 0.0 {
        return;
    }
    if ctx.room.entities[target_idx].kind != Kind::Hero
        || ctx.mark_stacks(target_idx, marks::UNGUARDED) > 0
    {
        return;
    }
    const KEEN_EYE_DURATION: f32 = 5.0;
    let total = ctx.add_mark(target_idx, marks::KEEN_EYE, stacks, 3, KEEN_EYE_DURATION);
    if total == 3 {
        ctx.add_mark(target_idx, marks::MIHO_READY, 1, 1, KEEN_EYE_DURATION);
    }
}

fn miho_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    ctx.add_resource(5.0);
    if ctx.mark_stacks(target_idx, marks::KEEN_EYE) == 3 {
        ctx.consume_mark(target_idx, marks::KEEN_EYE);
        ctx.consume_mark(target_idx, marks::MIHO_READY);
        let level = f32::from(ctx.room.entities.level(ctx.caster));
        if ctx.talent_special() != TalentSpecial::MihoTrueBurstNoUnguarded {
            ctx.apply_stun(target_idx, 0.6);
            ctx.add_mark(target_idx, marks::UNGUARDED, 1, 1, 2.5);
        }
        ctx.grant_barrier(ctx.caster, 70.0 + level * 15.0, 2.5, None);
        if ctx.room.entities.ability_ranks(ctx.caster)[0] >= 5 {
            ctx.reset_slot_cd(AbilitySlot::A);
        }
        return (45.0 + level * 12.0, DamageSchool::True);
    }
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
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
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
        .with_exec(miho_a_cast),
    slot(T::Miho, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_cost(ValueSpec::var("FOCUS_COST", [25.0; 5]))
        .with_exec(miho_b_cast),
    slot(T::Miho, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.25))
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
    } else if ctx.kit().is_some_and(|k| ctx.tick < k.timers[1]) {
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
    const REACH: f32 = 6.;
    let dest = ctx.resolve_target_pos(target, REACH);
    let travel = ctx.var("Ability__Reza__B", rank, "DASH_DURATION", [0.2; 5]);
    ctx.move_self_forced(
        dest,
        crate::ForcedMoveKind::Dash,
        REACH / travel.max(1. / TICK_HZ as f32),
        0.0,
    );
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
    ctx.cleanse_cc(ctx.caster);
    let hidden = ctx.var3("Ability__Reza__C", rank, "TELEPORT_HIDDEN_TIME", [0.6; 3]);
    ctx.set_untargetable(ctx.caster, hidden);
    ctx.move_self(dest);
    let v = ctx.vars("Ability__Reza__C", rank);
    let rad = v.var3("RADIUS", [5.0; 3]);
    let dmg = v.dmg3_cp(0, [200.0, 300.0, 400.0], 0.8) * ctx.talent_dmg_mult(slot);
    let fort = v.var_cp("FORTIFIED_HEALTH", [50.0, 100.0, 150.0, 150.0, 150.0], 1.5);
    let speed = v.var3("DECAYING_SPEED_AFTER_CAST", [1.; 3]);
    let speed_duration = v.var3("DECAYING_SPEED_DURATION", [6.; 3]);
    let mut dur = v.var3("DURATION", [6.0; 3]);
    let mut extra = 0.;
    if ctx.talent_special() == TalentSpecial::RezaUltAttackSpeedDuration {
        extra = ctx.talent_mod("BONUS_DURATION").unwrap_or(2.0);
        dur += extra;
        if let Some(aspd) = ctx.talent_mod("PASSIVE_ATTACK_SPEED") {
            ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, dur);
        }
    }
    ctx.grant_fortified(ctx.caster, fort, dur);
    ctx.add_buff(
        ctx.caster,
        BuffStatKind::MoveSpeedFlat,
        speed,
        speed_duration + extra,
    );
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
    native_range("Ability__Reza__A"),
    ValueSpec::var("SHOT_SPEED", [15.0; 5]),
    ValueSpec::var("SHOT_RADIUS", [1.0; 5]),
)
.with_minion_mult(0.75)
.with_mark(MarkKind::Custom(marks::FIRESTARTER), 1, 5.0)];

pub(super) static REZA: HeroKitSpec = HeroKitSpec::new(
    T::Reza,
    HeroicPerkSpec::new("Perk__Reza").on_attack(reza_perk_attack),
    slot(T::Reza, S::A, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Reza__A"))
        .with_effects(REZA_A_EFFECTS),
    slot(T::Reza, S::B, CastTargeting::Directional)
        .with_startup(native_startup("Ability__Reza__B"))
        .with_range(ValueSpec::constant(6.0))
        .with_charges(
            ValueSpec::constant(2.0),
            ValueSpec::var("COOLDOWN2", [0.5, 0.5, 0.5, 0.5, 0.2]),
        )
        .with_exec(reza_b_cast),
    slot(T::Reza, S::C, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::var3("TELEPORT_START_DELAY", [0.2; 3]))
        .with_range(ValueSpec::constant(7.5))
        .with_exec(reza_c_cast),
);

// ============================================================================
// 40. Ringo (tid=243)
// ============================================================================

fn ringo_split_target(ctx: &HeroKitContext<'_, '_>, target_idx: usize) -> Option<usize> {
    if ctx.talent_special() != TalentSpecial::RingoSplitShotB {
        return None;
    }
    let range = ctx.talent_mod("SEARCH_RANGE").unwrap_or(4.0);
    let target = ctx.room.entities.position(target_idx);
    let aral = matches!(ctx.room.layout, crate::ecs::rules::Layout::Aral { .. });
    let team = ctx.caster_team();
    ctx.enemies_in_radius(target, range, false)
        .into_iter()
        .find(|&j| {
            j != target_idx
                && (!aral || (!ctx.room.is_untargetable(j) && ctx.room.visible_index(team, j)))
        })
}

/// ARAL 02 #17078..17122. The split commits an uncritical weapon operand
/// and its own target. It inherits neither the primary's armor nor its crit.
pub(crate) fn ringo_split_shot(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    weapon: f32,
) -> Option<crate::combat::shot::Split> {
    let index = ringo_split_target(ctx, target_idx)?;
    if weapon <= 0. || !weapon.is_finite() {
        return None;
    }
    let target = ctx.room.entities[index].id;
    let id = ctx.room.next_hero_projectile();
    Some(crate::combat::shot::Split { id, target, weapon })
}

fn twirling_silver(
    ctx: &mut HeroKitContext<'_, '_>,
    _: AbilitySlot,
    rank: u8,
    _: CastTarget,
) -> Result<bool, &'static str> {
    if !ctx.room.is_aral_lane() {
        return Ok(false);
    }
    let vars = ctx.vars("Ability__Ringo__B", rank);
    let duration = vars.var("SpeedBuffDuration", [4.; 5]);
    let speed = vars.var("BonusASPDStrength", [0.3, 0.4, 0.5, 0.6, 0.8]);
    let movement = vars.var("BonusMSPDStrength", [0.5, 0.5, 0.5, 0.5, 0.8]);
    ctx.reset_attack_cd();
    ctx.add_mark(ctx.caster, marks::TWIRLING_SILVER, 1, 1, duration);
    ctx.bind_mark_stats(
        marks::TWIRLING_SILVER,
        &[
            (BuffStatKind::AttackSpeed, speed),
            (BuffStatKind::MoveSpeedFlat, movement),
        ],
    );
    Ok(true)
}

// ARAL 04 #6635→6685→6709..10: an ordinary shot gains the bonus
// in flight. #8701→8748→8763 loses it. Both split targets sample
// independently (#5659 and #5678 in ARAL 02).
fn twirling_contact(ctx: &HeroKitContext<'_, '_>, _: usize) -> Option<crate::combat::shot::Boost> {
    if ctx.mark_stacks(ctx.caster, marks::TWIRLING_SILVER) == 0 {
        return None;
    }
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::B.idx()];
    // 02 #4363..4431. At level 10 Bullet Split scales both components
    // of both shots by 1.10, even when there is only one target.
    let scale = ctx.talent_dmg_mult(AbilitySlot::B);
    Some(crate::combat::shot::Boost {
        scale,
        crystal: ctx
            .vars("Ability__Ringo__B", rank)
            .dmg(0, [5.; 5], 0.8, 0., 0.)
            * scale,
        effect: crate::ImpactEffect::RingoTwirlingSilver,
    })
}

#[cfg(test)]
mod twirling_tests;

fn ringo_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    base_damage: f32,
    _was_crit: bool,
) -> (f32, DamageSchool) {
    // ARAL already committed the independent shot at release.
    if !matches!(ctx.room.layout, crate::ecs::rules::Layout::Aral { .. })
        && ctx.talent_special() == TalentSpecial::RingoSplitShotB
    {
        let b_active = ctx.room.entities.status(ctx.caster).haste_until > ctx.tick
            || ctx.kit().is_some_and(|k| {
                k.buffs
                    .iter()
                    .any(|b| b.stat == BuffStatKind::AttackSpeed && ctx.tick < b.until)
            });
        if b_active && let Some(sec) = ringo_split_target(ctx, target_idx) {
            let damage = base_damage * ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.875);
            ctx.deal_damage(sec, damage, DamageSchool::Weapon, 0.0, false);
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
    if ctx.room.is_aral_lane() {
        super::hellfire::cast(ctx, rank, tj);
        return Ok(true);
    }
    let mult = ctx.talent_dmg_mult(slot);
    let v = ctx.vars("Ability__Ringo__C", rank);
    let impact = v.dmg3_cp(0, [250.0, 400.0, 550.0], 0.75) * mult;
    let burn_tick = v.dmg3_cp(1, [55.0, 90.0, 125.0], 0.4) * mult;
    let splash_r = v.var3("ImpactSplashRadius", [3.5; 3]);
    let burn_dur = v.var3("Burn_Duration", [4.0; 3]);
    ctx.launch_homing(
        tj,
        None,
        Some(slot),
        ProjectileDefinition::RingoHellfire,
        7.5,
        HomingImpact::RingoHellfire {
            interval: super::hellfire::interval(ctx, rank),
            impact,
            burn: burn_tick,
            radius: splash_r,
            duration: burn_dur,
        },
    );
    Ok(true)
}

pub(crate) fn ringo_hellfire_impact(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    impact: f32,
    burn: f32,
    radius: f32,
    duration: f32,
    interval: u64,
) {
    let pos = ctx.room.entities.position(target);
    for victim in ctx.enemies_in_radius(pos, radius, false) {
        ctx.deal_damage(victim, impact, DamageSchool::Crystal, 1.0, false);
        ctx.add_mark(victim, marks::RINGO_HELLFIRE_BURN, 1, 1, duration);
        Repeating::damage(
            AbilitySlot::C,
            burn,
            Damage::new(DamageSchool::True),
            Tail::FullOnly,
        )
        .every(interval)
        .attach(ctx, victim, duration);
    }
    ringo_spiked_brew_bounce(ctx, target, impact);
}

pub(crate) fn ringo_spiked_brew_bounce(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    impact: f32,
) {
    if ctx.talent_special() != TalentSpecial::RingoSpikedBrewBounce {
        return;
    }
    let origin = ctx.room.entities.position(target);
    let bounce_range = ctx.talent_mod("BOUNCE_RANGE").unwrap_or(8.0);
    let next = ctx
        .enemies_in_radius(origin, bounce_range, false)
        .into_iter()
        .filter(|&j| j != target && !ctx.room.is_untargetable(j))
        .min_by(|&a, &b| {
            ctx.room
                .entities
                .position(a)
                .dist(origin)
                .total_cmp(&ctx.room.entities.position(b).dist(origin))
        });
    if let Some(next) = next {
        ctx.launch_homing(
            next,
            Some(target),
            None,
            ProjectileDefinition::RingoHellfire,
            7.5,
            HomingImpact::RingoSpikedBrew {
                damage: impact * 0.7,
            },
        );
    }
}

fn expose_cast(ctx: &mut HeroKitContext<'_, '_>, plan: crate::CastPreview) {
    if ctx.room.is_aral_lane()
        && let Some(index) = ctx.resolve_target_idx(plan.target)
    {
        ctx.room
            .reveal_attacker_to_team(ctx.caster, ctx.room.entities[index].team);
    }
}

fn achilles_route(room: &crate::Room<'_>) -> crate::heroes::engine::strike::Delivery {
    use crate::heroes::engine::{slows::AbilitySlow, strike::Delivery};
    let effect = crate::ImpactEffect::RingoAchillesShot;
    if room.is_aral_lane() {
        // 02/04: all 40 launches carry definition 93. Speed is an
        // estimate from flight intervals, independent of the wire float.
        Delivery::Homing {
            projectile: ProjectileDefinition::RingoAchilles,
            speed: 35.,
            effect,
            slow: Some(AbilitySlow::Achilles),
        }
    } else if room.uses_standard_blitz_basic_attack_phases() {
        // Normal Standard Blitz: two ticks at five units.
        Delivery::Timed { speed: 50., effect }
    } else if room.is_5v5_enabled() {
        Delivery::Now(effect)
    } else {
        Delivery::Now(crate::ImpactEffect::Standard)
    }
}

const RINGO_A_EFFECTS: &[PrimitiveEffect] = &[PrimitiveEffect::targeted_strike(
    ValueSpec::dmg_cp(0, [80.0, 125.0, 170.0, 215.0, 350.0], 1.25),
    DamageKind::Crystal,
)
.with_route(achilles_route)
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
    HeroicPerkSpec::new("Perk__Ringo")
        .before_shot(twirling_contact)
        .on_attack(ringo_perk_attack),
    slot(T::Ringo, S::A, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.2))
        .with_start(expose_cast)
        .with_effects(RINGO_A_EFFECTS),
    slot(T::Ringo, S::B, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.05))
        .with_range(ValueSpec::constant(1.5))
        .with_exec(twirling_silver)
        .with_effects(RINGO_B_EFFECTS),
    slot(T::Ringo, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(1.1))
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
    if ctx.consume_mark(ctx.caster, marks::SAW_ROADIE) > 0 {
        let rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
        let vars = ctx.vars("Ability__SAW__A", rank);
        let damage = vars.dmg_cp(0, [80.0, 135.0, 190.0, 245.0, 300.0], 2.8);
        let missing_ratio = vars.dmg_cp(1, [0.2, 0.2, 0.2, 0.2, 0.4], 0.0);
        let leap_speed = vars.var("LeapbackSpeed", [18.0; 5]);
        let leap_distance = vars.var("LeapbackDistance", [6.8; 5]);
        let origin = ctx.caster_pos();
        let vitals = ctx.room.entities.vitals(target_idx);
        let (dx, dy) = unit_dir(ctx.room.entities.position(target_idx), origin);
        ctx.move_self_forced(
            clamp_pos(Position {
                x: origin.x + dx * leap_distance,
                y: origin.y + dy * leap_distance,
            }),
            crate::ForcedMoveKind::Bounce,
            leap_speed,
            0.0,
        );
        let damage = (damage + missing_ratio * (vitals.max_hp - vitals.hp).max(0.0))
            * ctx.talent_dmg_mult(AbilitySlot::A);
        return (damage, DamageSchool::Crystal);
    }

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
    if ctx
        .kit()
        .is_some_and(|k| k.counters[2] > 0 && ctx.tick < k.timers[2])
    {
        ctx.kit_or_insert().counters[2] -= 1;
        let rank = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
        let vars = ctx.vars("Ability__SAW__C", rank);
        let damage = vars.dmg3(0, [250.0, 275.0, 300.0], 1.5, 1.0, 0.0)
            * ctx.talent_dmg_mult(AbilitySlot::C);
        let radius = vars.var3("SPLASH_RADIUS", [3.0; 3]);
        ctx.launch_homing(
            target_idx,
            None,
            Some(AbilitySlot::C),
            ProjectileDefinition::SawMadCannon,
            22.0,
            HomingImpact::SawMadCannon { damage, radius },
        );
    }
    (0.0, DamageSchool::Weapon)
}

fn saw_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__SAW__A", rank);
    let duration = vars.var("AttackOverrideDuration", [2.2; 5]);
    let speed = vars
        .var_cp("SpeedBoostStrength", [2.0; 5], 0.0025)
        .min(vars.var("Speed_Boost_Cap", [3.0; 5]));
    ctx.kit_or_insert().values[1] = speed;
    ctx.add_mark(ctx.caster, marks::SAW_ROADIE, 1, 1, duration);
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
    ctx.kit_or_insert().timers[2] = ctx.tick + seconds_to_ticks(6.0);
    ctx.reset_attack_cd();
    Ok(true)
}

fn saw_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    const ABILITY: &str = "Ability__SAW__B";
    let v = ctx.vars(ABILITY, rank);
    let duration = v.var("Channel_Duration", [2.; 5]).max(0.2);
    let pulses = v.var("TicksDuringChannel", [6.; 5]);
    let effects = [
        PrimitiveEffect::channel_beam(
            ValueSpec::constant(duration),
            pulses / duration,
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
        .with_beam_opts(
            true,
            false,
            false,
            ValueSpec::zero(),
            crate::heroes::engine::BeamStructureDamage::Multiplier(0.25),
        )
        .with_minion_mult(1. - v.var("MINION_DAMAGE_REDUCTION", [0.5; 5])),
        PrimitiveEffect::mark(MarkKind::Custom(marks::SPIN_UP), true, 12, 12, 4.5),
    ];
    ctx.exec_primitives(ABILITY, slot, rank, target, &effects);
    Ok(true)
}

pub(super) static SAW: HeroKitSpec = HeroKitSpec::new(
    T::Saw,
    HeroicPerkSpec::new("Perk__SAW").on_attack(saw_perk_attack),
    slot(T::Saw, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(2.5))
        .with_exec(saw_a_cast),
    slot(T::Saw, S::B, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.3))
        .with_range(ValueSpec::constant(10.5))
        .with_exec(saw_b_cast),
    slot(T::Saw, S::C, CastTargeting::InstantSelf).with_exec(saw_c_cast),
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
    target_idx: usize,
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
        if ctx.room.entities.hp(target_idx) > 0.0 {
            let damage = ctx.eval_inputs().wp * (0.65 + c_mult + extra);
            ctx.launch_homing(
                target_idx,
                None,
                None,
                ProjectileDefinition::SilvernailDoubleShot,
                22.0,
                HomingImpact::BasicBonus { damage },
            );
        }
    }
    (0.0, DamageSchool::Weapon)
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
    let max_barriers = if triangle {
        4
    } else {
        v.var("TRIPWIRE_MAX_ALLOWED", [3.; 5])
            .clamp(1., u8::MAX as f32) as usize
    };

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
    let flight = seconds_to_ticks(v.var("SHOT_TRAVEL_TIME", [0.6; 5]));
    let dur = v.var("DAMAGE_DURATION", [4.0; 5]);
    let burst = v.dmg_cp(0, [50.0, 90.0, 130.0, 170.0, 250.0], 1.0);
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
    ctx.add_mark(ctx.caster, marks::DOUBLE_SHOT_READY, 1, 1, 8.0);
    for c in centers {
        ctx.spawn_effect_with_projectile(
            KitEffectKind::delayed_blast(
                slot.idx() as u8,
                ctx.tick + flight,
                radius,
                burst,
                DamageSchool::Crystal,
            )
            .with_reveal(seconds_to_ticks(dur))
            .with_minion_mult(0.7),
            c,
            c,
            Some(ProjectileDefinition::SilvernailFlask),
        );
        ctx.spawn_effect(
            KitEffectKind::ground_zone(
                slot.idx() as u8,
                radius,
                TICK_HZ / 2,
                ctx.tick + flight + TICK_HZ / 2,
                ctx.tick + flight + seconds_to_ticks(dur),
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
    let (origin, _, end) = ctx.aim_ray(target, range);
    let damage = v.dmg3(0, [120.0, 180.0, 240.0], 1.2, 0.75, 0.0);
    let wall_damage = v.dmg3_cp(1, [60.0, 90.0, 120.0], 1.2) * ctx.talent_dmg_mult(slot);
    let stun = v.var3("STUN_DURATION", [0.6, 0.8, 1.0]);
    let distance = v.var3("MINIMUM_KNOCKBACK", [2.2; 3]).max(3.5);
    let speed = v.var3("SHOT_SPEED", [22.0; 3]);
    ctx.spawn_effect_with_projectile(
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            0.3,
            damage,
            DamageSchool::Weapon,
        )
        .with_piercing()
        .with_impact(ProjectileImpact::SilvernailBolt {
            wall_damage,
            stun,
            distance,
        }),
        origin,
        end,
        Some(ProjectileDefinition::SilvernailBolt),
    );
    Ok(true)
}

pub(crate) fn silvernail_bolt_impact(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    prev: Position,
    next: Position,
    wall_damage: f32,
    stun: f32,
    distance: f32,
) {
    let old_pos = ctx.room.entities.position(victim);
    let (dx, dy) = unit_dir(prev, next);
    let from = Position {
        x: old_pos.x - dx,
        y: old_pos.y - dy,
    };
    let hit_wall = ctx.knockback(victim, from, distance, stun);
    let new_pos = ctx.room.entities.position(victim);
    let owner_id = ctx.caster_id();
    let hit_tripwire = ctx.room.entities.spells::<KitEffect>().any(|eff| {
        eff.owner_id == owner_id
            && matches!(
                eff.kind,
                KitEffectKind::SegmentBarrier { end_pos, is_ring_arena: false, .. }
                    if point_to_seg_distance(old_pos, eff.position, end_pos) <= 1.35
                        || point_to_seg_distance(new_pos, eff.position, end_pos) <= 1.35
                        || segments_intersect(old_pos, new_pos, eff.position, end_pos)
            )
    });
    let hit_structure = ctx.room.entities.iter().enumerate().any(|(i, actor)| {
        matches!(actor.kind, Kind::Tower | Kind::Armory | Kind::Crystal)
            && ctx.room.entities.hp(i) > 0.0
            && point_to_seg_distance(ctx.room.entities.position(i), old_pos, new_pos) <= 1.0
    });
    if hit_wall || hit_tripwire || hit_structure {
        ctx.deal_damage(victim, wall_damage, DamageSchool::Crystal, 0.0, false);
        ctx.apply_stun(victim, stun);
    }
}

fn segments_intersect(a: Position, b: Position, c: Position, d: Position) -> bool {
    let cross = |a: Position, b: Position, c: Position| {
        (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
    };
    cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0
}

pub(super) static SILVERNAIL: HeroKitSpec = HeroKitSpec::new(
    T::Silvernail,
    HeroicPerkSpec::new("Perk__Silvernail")
        .on_tick(silvernail_perk_tick)
        .on_attack(silvernail_perk_attack),
    slot(T::Silvernail, S::A, CastTargeting::GroundPoint)
        .with_charges(
            ValueSpec::var("CHARGES", [2.0; 5]),
            ValueSpec::constant(0.5),
        )
        .with_exec(silvernail_a_cast),
    slot(T::Silvernail, S::B, CastTargeting::GroundPoint)
        .with_startup(ValueSpec::constant(0.15))
        .with_exec(silvernail_b_cast),
    slot(T::Silvernail, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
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
    let dot_tick = v.var3("WoundDamagePerSecond", [30.0, 35.0, 40.0]) + ctx.eval_inputs().cp * 0.85;
    if let Some(j) = ctx.resolve_target_idx(target) {
        let tpos = ctx.room.entities.position(j);
        let speed = v.var3("DashSpeed", [80.; 3]);
        ctx.move_self_forced(tpos, crate::ForcedMoveKind::Dash, speed, 0.0);
        ctx.deal_damage(j, burst, DamageSchool::Crystal, 0.0, true);
        ctx.apply_mortal_wound(j, wound);
        ctx.add_mark(j, marks::TAKA_WOUND, 1, 1, wound);
        let wound_damage = Repeating::damage(
            slot,
            dot_tick,
            Damage::new(DamageSchool::Crystal),
            Tail::FullOnly,
        );
        wound_damage.attach(ctx, j, wound);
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
                ctx.add_mark(k_idx, marks::TAKA_WOUND, 1, 1, wound);
                wound_damage.attach(ctx, k_idx, wound);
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
        .with_exec(taka_a_cast),
    slot(T::Sayoc, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::constant(4.0))
        .with_exec(taka_b_cast),
    slot(T::Sayoc, S::C, CastTargeting::TargetEnemy)
        .with_startup(ValueSpec::constant(0.5))
        .with_exec(taka_c_cast),
);

// ============================================================================
// 53. Vox (tid=258)
// ============================================================================

const VOX_RESONANCE_DURATION: f32 = 6.0;
const VOX_RESONANCE_SPEED: f32 = 8.0;
const VOX_SONIC_ZOOM_SPEED: f32 = 10.0;
const VOX_ULT_SPEED: f32 = 30.0;

pub(crate) fn vox_resonance_bounce(ctx: &mut HeroKitContext<'_, '_>, target_idx: usize) {
    if ctx.mark_stacks(target_idx, marks::RESONANCE) == 0 {
        return;
    }
    ctx.add_mark(target_idx, marks::RESONANCE, 1, 1, VOX_RESONANCE_DURATION);
    let b_rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    let (bonus, bonus_range) = if b_rank > 0 {
        let vars = ctx.vars("Ability__Vox__B", b_rank);
        (
            vars.var("BounceBonusDamage", [15.0, 30.0, 45.0, 60.0, 90.0]),
            vars.var("BONUS_RESONANCE_RANGE", [0.0, 0.0, 0.0, 0.0, 2.0]),
        )
    } else {
        (0.0, 0.0)
    };
    let echo_chamber = ctx.talent_special() == TalentSpecial::VoxExtraBounce;
    let mult = if echo_chamber {
        ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(1.0)
    } else {
        1.0
    };
    let damage = (30.0 + ctx.eval_inputs().cp * 0.35 + bonus) * mult;
    let origin = ctx.room.entities.position(target_idx);
    let mut targets = ctx.enemies_in_radius(origin, 5.5 + bonus_range, false);
    targets.retain(|&j| j != target_idx && !ctx.room.is_untargetable(j));
    targets.sort_by(|&a, &b| {
        ctx.room
            .entities
            .position(a)
            .dist(origin)
            .total_cmp(&ctx.room.entities.position(b).dist(origin))
    });
    for (index, j) in targets
        .into_iter()
        .take(if echo_chamber { 3 } else { 2 })
        .enumerate()
    {
        let definition = if index == 2 {
            ProjectileDefinition::VoxResonanceSilent
        } else {
            ProjectileDefinition::VoxResonance
        };
        ctx.launch_homing(
            j,
            Some(target_idx),
            None,
            definition,
            VOX_RESONANCE_SPEED,
            HomingImpact::VoxResonance { damage },
        );
    }
}

pub(crate) fn vox_resonance_impact(ctx: &mut HeroKitContext<'_, '_>, victim: usize, damage: f32) {
    let damage = if ctx.room.entities[victim].kind == Kind::Minion {
        damage * 0.5
    } else {
        damage
    };
    ctx.deal_damage(victim, damage, DamageSchool::Crystal, 0.0, false);
    ctx.add_mark(victim, marks::RESONANCE, 1, 1, VOX_RESONANCE_DURATION);
}

fn vox_perk_attack(
    ctx: &mut HeroKitContext<'_, '_>,
    target_idx: usize,
    _raw: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    if ctx.room.is_aral_lane() {
        vox::attack(ctx, target_idx, None);
    } else {
        vox_resonance_bounce(ctx, target_idx);
    }
    if ctx.talent_special() == TalentSpecial::VoxBasicAttackBarrier {
        let ratio = ctx.talent_mod("MAX_HEALTH_TO_BARRIER").unwrap_or(0.05);
        let dur = ctx.talent_mod("BARRIER_DURATION").unwrap_or(4.0);
        let bar = ctx.room.entities.max_hp(ctx.caster) * ratio;
        ctx.grant_barrier(ctx.caster, bar, dur, Some((bar * 2.0, 2)));
    }
    if ctx.room.is_aral_lane() {
        (0., DamageSchool::Crystal)
    } else {
        (10.0 + ctx.eval_inputs().cp * 0.25, DamageSchool::Crystal)
    }
}

fn vox_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Vox__A", rank);
    let distance =
        vars.var("Dash Distance", [3.8; 5]) + ctx.talent_mod("BONUS_DISTANCE").unwrap_or(0.0);
    let duration = vars.var("Dash Duration", [0.4; 5]);
    // ARAL 06 #15369 and #19431 dash the full distance even on short
    // inputs. #6660..6664 completes the unmarked dash in half the time.
    let aral = ctx.room.is_aral_lane();
    let dest = if aral {
        let end = ctx.aim_ray(target, distance).2;
        // #7849 lands 0.211 from the requested tip at the closest lane edge.
        ctx.room.project_lane_endpoint(end, 0.25).unwrap_or(end)
    } else {
        ctx.resolve_target_pos(target, distance)
    };
    let travel = ctx.caster_pos().dist(dest);
    let marked = vox_sonic_zoom_target(ctx, rank, dest);
    let speed = if aral {
        travel / duration * if marked.is_none() { 2. } else { 1. }
    } else {
        distance / duration
    };
    let moved = if aral {
        vox::dash(ctx, dest, speed)
    } else {
        ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, speed, 0.0)
    };
    if moved {
        // Select the dash animation at the landing position. The delayed volley
        // still resolves a live target when its projectiles actually launch.
        let has_target = marked.is_some();
        ctx.events.push(
            crate::HeroAbilityEvent::VoxDash {
                source: ctx.caster_id(),
                point: match target {
                    CastTarget::Point(point) => point,
                    _ => dest,
                },
                has_target,
            }
            .into(),
        );
        if ctx.room.is_aral_lane() {
            if let Some(victim) = marked {
                vox::zoom(ctx, victim, rank, true);
            }
            return Ok(true);
        }
        ctx.spawn_effect(
            KitEffectKind::VoxSonicZoomVolley {
                release_tick: ctx.tick + seconds_to_ticks(travel / speed),
                rank,
            },
            dest,
            dest,
        );
    }
    Ok(true)
}

fn vox_sonic_zoom_target(
    ctx: &HeroKitContext<'_, '_>,
    rank: u8,
    origin: Position,
) -> Option<usize> {
    let vars = ctx.vars("Ability__Vox__A", rank);
    let range = ctx.room.entities[ctx.caster].stats.range
        + vars.var("Dash Shot Additional Range", [2.0; 5]);
    ctx.enemies_in_radius(origin, range, false)
        .into_iter()
        .filter(|&j| ctx.mark_stacks(j, marks::RESONANCE) > 0 && !ctx.room.is_untargetable(j))
        .min_by(|&a, &b| {
            if ctx.room.is_aral_lane() {
                // HERO_ABILITY_VOX_A_DESC gives heroes first priority.
                let hero = |j: usize| ctx.room.entities[j].kind == Kind::Hero;
                if hero(a) != hero(b) {
                    return hero(b).cmp(&hero(a));
                }
            }
            ctx.room
                .entities
                .position(a)
                .dist(origin)
                .total_cmp(&ctx.room.entities.position(b).dist(origin))
        })
}

pub(crate) fn vox_sonic_zoom_volley(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    if let Some(target) = vox_sonic_zoom_target(ctx, rank, ctx.caster_pos()) {
        let scale = ctx
            .vars("Ability__Vox__A", rank)
            .var("Damage Scaling", [0.5, 0.6, 0.7, 0.8, 1.0]);
        let damage = ctx.eval_inputs().wp * scale * ctx.talent_dmg_mult(AbilitySlot::A);
        for _ in 0..2 {
            ctx.launch_homing(
                target,
                None,
                Some(AbilitySlot::A),
                ProjectileDefinition::VoxSonicZoom,
                VOX_SONIC_ZOOM_SPEED,
                HomingImpact::VoxSonicZoom { damage },
            );
        }
    }
}

fn vox_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        vox::pulse(ctx, rank);
        return Ok(true);
    }
    let v = ctx.vars("Ability__Vox__B", rank);
    let rad = v.var("Pulse Max Range Radius", [10.0; 5]);
    let slow_center = v.var("SlowAtCenter", [0.15, 0.17, 0.19, 0.21, 0.25]);
    let slow_edge = v.var("SlowAtEdge", [0.10, 0.12, 0.14, 0.16, 0.20]);
    let sdur = v.var("Slow Duration", [1.2; 5]);
    let origin = ctx.caster_pos();
    for j in ctx.enemies_in_radius(origin, rad, false) {
        if ctx.room.is_untargetable(j) {
            continue;
        }
        let fraction = ctx.room.entities.position(j).dist(origin) / rad;
        ctx.add_mark(j, marks::RESONANCE, 1, 1, VOX_RESONANCE_DURATION);
        ctx.apply_slow(j, slow_center + (slow_edge - slow_center) * fraction, sdur);
    }
    Ok(true)
}

fn vox_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (origin, _, end) = ctx.aim_ray(target, 12.0);
    let v = ctx.vars("Ability__Vox__C", rank);
    let initial = v.dmg3_cp(0, [100.0, 175.0, 250.0], 0.6);
    let shockwave = v.var_cp("ShockwaveDamage", [200.0, 350.0, 500.0, 500.0, 500.0], 1.2);
    let silence = v.var3("Silence Duration", [0.6, 0.8, 1.0]);
    let delay = v.var3("Delay", [1.0; 3]);
    if ctx.room.is_aral_lane() {
        vox::wait_for_it(
            ctx,
            rank,
            origin,
            end,
            vox::WavePair {
                initial,
                shockwave,
                silence,
                delay,
                speed: VOX_ULT_SPEED,
            },
        );
        return Ok(true);
    }
    let mark_duration = seconds_to_ticks(VOX_RESONANCE_DURATION);
    let speed_per_tick = VOX_ULT_SPEED / TICK_HZ as f32;
    let beam = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        speed_per_tick,
        0.3,
        initial,
        DamageSchool::Crystal,
    )
    .with_piercing()
    .with_mark(marks::RESONANCE, 1, mark_duration);
    ctx.spawn_effect_with_projectile(
        beam,
        origin,
        end,
        Some(ProjectileDefinition::VoxInitialWave),
    );
    let wave = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        speed_per_tick,
        1.0,
        shockwave,
        DamageSchool::Crystal,
    )
    .with_piercing()
    .with_cc(0, 0, seconds_to_ticks(silence))
    .with_mark(marks::RESONANCE, 1, mark_duration);
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick: ctx.tick + seconds_to_ticks(delay),
            shot: Box::new(wave),
            definition: ProjectileDefinition::VoxShockwave,
        },
        origin,
        end,
    );
    Ok(true)
}

pub(super) static VOX: HeroKitSpec = HeroKitSpec::new(
    T::Vox,
    HeroicPerkSpec::new("Perk__Vox").on_attack(vox_perk_attack),
    slot(T::Vox, S::A, CastTargeting::GroundPoint)
        .with_startup(native_startup("Ability__Vox__A"))
        .with_range(ValueSpec::var("Dash Distance", [3.8; 5]))
        .with_exec(vox_a_cast),
    slot(T::Vox, S::B, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("Pulse Max Range Radius", [10.0; 5]))
        .with_exec(vox_b_cast),
    slot(T::Vox, S::C, CastTargeting::Directional)
        .with_startup(ValueSpec::constant(0.15))
        .with_range(ValueSpec::constant(12.0))
        .with_exec(vox_c_cast),
);

// ============================================================================
// 56. Ylva (tid=436)
// ============================================================================

/// Capture 8033dd36 #3463 detects a hidden hero for one second. Successive
/// pulses in the captures are never closer than two seconds.
const YLVA_DETECTION_RADIUS: f32 = 20.0;
const YLVA_DETECTION_SECONDS: f32 = 1.0;
const YLVA_DETECTION_INTERVAL: u64 = 2 * TICK_HZ;

fn ylva_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if let Some(until) = ctx
        .kit()
        .and_then(|kit| kit.marks.get(&marks::YLVA_CHARGING))
        .map(|m| m.until)
        && ctx.tick < until
        && ctx.mark_stacks(ctx.caster, marks::YLVA_WINDUP) == 0
        && ctx.mark_stacks(ctx.caster, marks::YLVA_CHARGED) == 0
    {
        ctx.add_mark_ticks(ctx.caster, marks::YLVA_CHARGED, 1, 1, until - ctx.tick);
    }
    if !ctx.tick.is_multiple_of(YLVA_DETECTION_INTERVAL) {
        return;
    }
    let source = ctx.caster_id();
    let team = ctx.caster_team();
    for j in ctx.enemies_in_radius(ctx.caster_pos(), YLVA_DETECTION_RADIUS, true) {
        let entities = &ctx.room.entities;
        let moving = entities
            .walked_position(j, ctx.tick.saturating_sub(1))
            .or_else(|| entities.walked_position(j, ctx.tick))
            .is_some();
        if !moving || ctx.room.visible_index(team, j) {
            continue;
        }
        let target = entities[j].id;
        ctx.events.push(
            crate::HeroAbilityEvent::YlvaPerkDetected {
                source,
                target,
                duration: YLVA_DETECTION_SECONDS,
            }
            .into(),
        );
    }
}

fn ylva_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Ylva__A", rank);
    let duration = vars.var("Duration", [6.0; 5]);
    let windup = vars.var("FullChargeTime", [1.6, 1.6, 1.6, 1.6, 1.2]);
    let slow = vars.var("SelfSlowPercent", [0.2; 5]);
    let tick = ctx.tick;
    let kit = ctx.kit_or_insert();
    kit.timers[2] = tick;
    kit.values[2] = slow;
    ctx.add_mark(ctx.caster, marks::YLVA_CHARGING, 1, 1, duration);
    ctx.add_mark(ctx.caster, marks::YLVA_WINDUP, 1, 1, windup);
    ctx.open_recast(AbilitySlot::A, 1, 0, duration);
    Ok(true)
}

fn ylva_cancel_charge(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    Ok(ctx.end_primary_charge())
}

pub(crate) fn ylva_release_charge(
    ctx: &mut HeroKitContext<'_, '_>,
    projectile: crate::ProjectileId,
    item_damage: f32,
) -> Option<crate::combat::YlvaCharge> {
    if ctx.mark_stacks(ctx.caster, marks::YLVA_CHARGING) == 0 {
        return None;
    }
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    let vars = ctx.vars("Ability__Ylva__A", rank);
    let full = vars.var("FullChargeTime", [1.6, 1.6, 1.6, 1.6, 1.2]);
    let elapsed = ctx.tick.saturating_sub(ctx.kit().unwrap().timers[2]);
    let progress = (elapsed as f32 / TICK_HZ as f32 / full).clamp(0.0, 1.0);
    let damage = vars.var_cp("BonusDamage", [80.0, 120.0, 160.0, 200.0, 240.0], 1.0)
        * progress
        * ctx.talent_dmg_mult(AbilitySlot::A);
    let fully_charged = elapsed >= seconds_to_ticks(full);
    let stun = if fully_charged {
        vars.var("StunDuration", [1.0; 5])
    } else {
        0.0
    };
    ctx.events.push(
        crate::HeroAbilityEvent::YlvaChargeShot {
            source: ctx.caster_id(),
            projectile,
            fully_charged,
        }
        .into(),
    );
    ctx.end_primary_charge();
    Some(crate::combat::YlvaCharge {
        damage,
        stun,
        item_damage,
    })
}

fn ylva_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.room.is_aral_lane() {
        return super::ylva::launch(ctx, rank, target);
    }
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
    let Some(victim) = ctx.resolve_target_idx(target) else {
        return Ok(false);
    };
    let dest = ctx.resolve_target_pos(target, range);
    let status = ctx.room.entities.status(victim);
    let immobilized = status.stun.active(ctx.tick) || status.root.active(ctx.tick);
    let bonus = ctx
        .vars("Ability__Ylva__B", rank)
        .var("DamageMultiplier", [0.5; 5]);
    if ctx.talent_special() == TalentSpecial::YlvaDropMineOnB {
        let c_rank = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
        let c_dmg = ctx.dmg3_cp("Ability__Ylva__C", c_rank, 0, [300.0, 450.0, 600.0], 1.5);
        let arm = ctx
            .vars("Ability__Ylva__C", c_rank)
            .var3("ArmDuration", [2.0; 3]);
        let expires = ctx.tick + seconds_to_ticks(45.0);
        ctx.spawn_child_effect(
            KitEffectKind::trap_zone(
                2,
                ctx.tick + seconds_to_ticks(arm),
                expires,
                2.5,
                6.0,
                c_dmg,
                DamageSchool::Crystal,
            )
            .with_cc(0, seconds_to_ticks(1.6), 0)
            .with_reveal(1),
            origin,
            origin,
            halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap,
            ctx.tick,
            expires,
        );
    }
    let travel = ctx.var("Ability__Ylva__B", rank, "DashTravelTime", [0.3; 5]);
    super::dash_over_time(ctx, dest, travel);
    ctx.deal_damage(
        victim,
        dmg * if immobilized { 1.0 + bonus } else { 1.0 },
        DamageSchool::Crystal,
        0.0,
        false,
    );
    ctx.add_buff(ctx.caster, BuffStatKind::AttackSpeed, aspd, bdur);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, bdur);
    ctx.add_mark(ctx.caster, marks::YLVA_ADRENALINE, 1, 1, bdur);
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
        ctx.var3("Ability__Ylva__C", rank, "TrapLimit", [1.; 3])
            .round()
            .max(1.) as u8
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
    slot(T::Ylva, S::A, CastTargeting::InstantSelf)
        .with_startup(ValueSpec::constant(0.2))
        .with_range(ValueSpec::constant(5.5))
        .with_exec(ylva_a_cast),
    slot(T::Ylva, S::B, CastTargeting::TargetEnemy).with_exec(ylva_b_cast),
    slot(T::Ylva, S::C, CastTargeting::GroundPoint)
        .with_range(ValueSpec::constant(6.0))
        .with_charges(ValueSpec::constant(1.0), ValueSpec::constant(1.0))
        .with_exec(ylva_c_cast),
)
.with_variants(&[variant(
    HeroSlot::A2,
    sub("Ability__Ylva__A_Cancel", CastTargeting::InstantSelf).with_exec(ylva_cancel_charge),
)]);

#[cfg(test)]
fn hero_beside_a_puller(hero: T) -> crate::World {
    let mut world = crate::World::new(3, 2);
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = hero.as_raw();
    world.entities.set_position(0, Position { x: 10., y: 0. });
    world.entities.set_position(1, Position { x: 10., y: 6. });
    world
}

#[test]
fn a_pull_holds_its_target_for_the_announced_slide() {
    let mut world = hero_beside_a_puller(T::Idris);
    let mut events = Vec::new();
    let toward = world.entities.position(1);
    HeroKitContext::new(&mut world, &mut events, 1).pull_toward(0, toward, 3.);
    let landing = world.entities.position(0);
    assert_eq!(landing, Position { x: 10., y: 3. });
    let away = crate::Command::MoveTo(Position { x: 4., y: 0. });
    // The 0.31 second slide ends inside the seventh tick.
    for _ in 0..6 {
        let _ = world.command(world.entities[0].id, away);
        world.step();
        assert_eq!(world.entities.position(0), landing);
    }
    for _ in 0..3 {
        let _ = world.command(world.entities[0].id, away);
        world.step();
    }
    assert!(world.entities.position(0).dist(landing) > 0.1);
}

#[test]
fn a_pull_interrupts_karas_mid_twister_without_a_stun_or_root() {
    let mut world = hero_beside_a_puller(T::Karas);
    world.entities[1].type_id = T::Phinn.as_raw();
    let mut events = Vec::new();
    let aim = Position { x: 6., y: 0. };
    HeroKitContext::new(&mut world, &mut events, 0).launch_twister(aim, 4., 0.4, 50., 0.);
    world.step();
    assert!((aim.x..10.).contains(&world.entities.position(0).x));
    let toward = world.entities.position(1);
    HeroKitContext::new(&mut world, &mut events, 1).pull_toward(0, toward, 3.);
    let landing = world.entities.position(0);
    assert!(landing.y > 1.);
    for _ in 0..6 {
        world.step();
        assert_eq!(world.entities.position(0), landing);
    }
}

#[test]
fn a_pull_supersedes_the_targets_own_dash() {
    use crate::heroes::engine::{FixedDashKind, flight::Travel};
    for timed in [false, true] {
        let mut world = hero_beside_a_puller(T::Idris);
        let mut events = Vec::new();
        let origin = world.entities.position(0);
        let aim = Position { x: 6., y: 0. };
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        if timed {
            let dash =
                PrimitiveEffect::dash(ValueSpec::constant(4.), ValueSpec::constant(0.4), false);
            ctx.exec_primitives(
                "Ability__Idris__A",
                AbilitySlot::A,
                1,
                CastTarget::Point(aim),
                &[dash],
            );
        } else {
            Travel::timed(origin, aim, 0.4, 0.).launch(&mut ctx, FixedDashKind::ShimmerStrike);
        }
        world.step();
        assert!(world.entities.position(0).x < origin.x);
        let toward = world.entities.position(1);
        HeroKitContext::new(&mut world, &mut events, 1).pull_toward(0, toward, 3.);
        let landing = world.entities.position(0);
        assert!(landing.y > 1.);
        for _ in 0..6 {
            world.step();
            assert_eq!(world.entities.position(0), landing);
        }
    }
}
