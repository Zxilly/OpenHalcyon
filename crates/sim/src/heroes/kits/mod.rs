//! Registry of hero kit specifications across all 61 heroes in `abilities.json`.

pub(crate) mod alpha;
pub(crate) mod amael;
pub(crate) mod ardan_strike;
pub(crate) mod ardan_vanguard;
mod assassins_snipers;
pub(crate) mod baptiste;
mod blood_for_blood;
pub(crate) mod caine;
mod captains_supports;
pub(crate) mod gauntlet;
pub(crate) mod glaive;
pub(crate) mod gwen;
pub(crate) mod hellfire;
mod inara;
pub(crate) mod jump_jets;
pub(crate) mod lance;
mod mages;
pub(crate) mod red_mist;
pub(crate) mod shimmer_strike;
pub(crate) mod skaarf;
mod strike_damage;
mod targeted_strike;
mod warriors_brawlers;
pub(crate) mod ylva;

pub(crate) use assassins_snipers::{
    anka_dagger_impact, baron_rocket_splash, baron_rocket_splash_at, caine_check_basic_ammo,
    caine_execution_impact, caine_fire_basic, idris_unlocked_paths_for_room, kinetic_plasma_impact,
    miho_apply_keen_eye, ringo_hellfire_impact, ringo_spiked_brew_bounce, ringo_split_shot,
    silvernail_bolt_impact, vox_resonance_bounce, vox_resonance_impact, vox_sonic_zoom_volley,
    ylva_release_charge,
};
pub(crate) use captains_supports::{
    LANCE_STAMINA_PAUSE, churnwalker_hook_impact, fortress_apply_bleed_stack, land_lance_dash,
    lorelai_spawn_splash, viola_harmony, yates_hook_impact,
};
pub(crate) use inara::inara_treant_leap;
pub(crate) use mages::{
    CELESTE_STAR_ZONE, WARHAWK_GRENADE_ZONE, magnus_apply_mark, magnus_oblivion, magnus_split,
    petal_seed_tick, skye_barrage_cooldown, skye_barrage_damage, varya_beam, varya_chain_charge,
    warhawk_fire_barrage,
};
#[cfg(test)]
mod event_inventory;
#[cfg(test)]
mod tests;
pub(crate) use targeted_strike::TargetedStrike;
pub(crate) use warriors_brawlers::{
    apply_weakness, aral_alpha_overload, aral_rona_damaged, land_core_charge, land_into_the_fray,
    open_heartthrob, rose_minion_contact, rupture_ground, tony_rise_punch, valkyrie_impact,
};

pub(super) use halcyon_data::{AbilitySlot as S, EntityTemplate as T};

use crate::Position;
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, CastTargeting, FixedDashKind, HeroKitContext, HeroKitSpec,
    HeroSlot, KitEffect, KitEffectKind, ValueSpec, flight::Travel, seconds_to_ticks,
};

use amael::AMAEL;
use assassins_snipers::{
    ANKA, BARON, CAINE, GWEN, IDRIS, KESTREL, KINETIC, KOSHKA, MIHO, REZA, RINGO, SAW, SILVERNAIL,
    TAKA, VOX, YLVA,
};
use captains_supports::{
    ADAGIO, ARDAN, CATHERINE, CHURNWALKER, FLICKER, FORTRESS, GRACE, HERO057, HERO062, HERO999,
    LANCE, LANCEBALL_LANCE, LORELAI, LYRA, PHINN, VIOLA, YATES,
};
use inara::INARA;
use mages::{CELESTE, ISHTAR, KARAS, MAGNUS, MALENE, PETAL, SAMUEL, SKAARF, SKYE, VARYA, WARHAWK};
use warriors_brawlers::{
    ALPHA, BAPTISTE, BLACKFEATHER, GLAIVE, GRUMPJAW, JOULE, KENSEI, KRUL, LEO, OZO, REIM, RONA,
    SANFENG, SHIN, TONY,
};

pub(super) fn clamp_pos(p: Position) -> Position {
    Position {
        x: p.x.clamp(-120.0, 120.0),
        y: p.y.clamp(-80.0, 80.0),
    }
}

pub(super) fn unit_dir(from: Position, to: Position) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let d = dx.hypot(dy);
    if d <= 0.0001 {
        (1.0, 0.0)
    } else {
        (dx / d, dy / d)
    }
}

pub(super) fn lerp_pos(a: Position, b: Position, t: f32) -> Position {
    Position {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

const fn eq_ignore_ascii_case(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if !a[i].eq_ignore_ascii_case(&b[i]) {
            return false;
        }
        i += 1;
    }
    true
}

const fn native_meta(ability_id: &'static str) -> &'static halcyon_data::NativeAbilityMeta {
    match halcyon_data::ability_table::native_ability(ability_id) {
        Some(meta) => meta,
        None => panic!("unknown native ability_id in hero kit"),
    }
}

#[allow(dead_code)]
pub(super) const fn native_cd(ability_id: &'static str) -> ValueSpec {
    let meta = native_meta(ability_id);
    match (meta.cooldown_var, meta.cooldowns) {
        (Some(var), Some(ranks)) => ValueSpec::var(var, ranks),
        _ => panic!("native ability missing cooldown curve"),
    }
}

#[allow(dead_code)]
pub(super) const fn native_cost(ability_id: &'static str) -> ValueSpec {
    let meta = native_meta(ability_id);
    match (meta.energy_cost_var, meta.energy_costs) {
        (Some(var), Some(ranks)) => ValueSpec::var(var, ranks),
        _ => panic!("native ability missing energy cost curve"),
    }
}

#[allow(dead_code)]
pub(super) const fn native_range(ability_id: &'static str) -> ValueSpec {
    let meta = native_meta(ability_id);
    match (meta.range_var, meta.range) {
        (Some(var), Some(ranks)) => ValueSpec::var(var, ranks),
        _ => panic!("native ability missing range curve"),
    }
}

#[allow(dead_code)]
pub(super) const fn native_range_cp(ability_id: &'static str, cp_ratio: f32) -> ValueSpec {
    let mut spec = native_range(ability_id);
    spec.cp_ratio = cp_ratio;
    spec
}

#[allow(dead_code)]
pub(super) const fn native_startup(ability_id: &'static str) -> ValueSpec {
    let meta = native_meta(ability_id);
    match (meta.startup_var, meta.startup) {
        (Some(var), Some(ranks)) => ValueSpec::var(var, ranks),
        _ => panic!("native ability missing startup curve"),
    }
}

#[allow(dead_code)]
pub(super) const fn native_startup_scaled(
    ability_id: &'static str,
    cp_ratio: f32,
    wp_ratio: f32,
) -> ValueSpec {
    let mut spec = native_startup(ability_id);
    spec.cp_ratio = cp_ratio;
    spec.wp_ratio = wp_ratio;
    spec
}

#[allow(dead_code)]
pub(super) fn eval_native_range(
    ctx: &HeroKitContext<'_, '_>,
    ability_id: &'static str,
    rank: u8,
) -> f32 {
    ctx.eval_var(ability_id, rank, native_range(ability_id))
}

#[allow(dead_code)]
pub(super) fn eval_native_cd(
    ctx: &HeroKitContext<'_, '_>,
    ability_id: &'static str,
    rank: u8,
) -> f32 {
    ctx.eval_var(ability_id, rank, native_cd(ability_id))
}

#[allow(dead_code)]
pub(super) fn eval_native_startup(
    ctx: &HeroKitContext<'_, '_>,
    ability_id: &'static str,
    rank: u8,
) -> f32 {
    ctx.eval_var(ability_id, rank, native_startup(ability_id))
}

const fn with_native_defaults(mut spec: AbilityKitSpec) -> AbilityKitSpec {
    if let Some(meta) = halcyon_data::ability_table::native_ability(spec.ability_id) {
        if let (Some(var), Some(ranks)) = (meta.energy_cost_var, meta.energy_costs) {
            spec.cost = ValueSpec::var(var, ranks);
        }
        if let (Some(var), Some(ranks)) = (meta.range_var, meta.range)
            && (eq_ignore_ascii_case(var, "range") || eq_ignore_ascii_case(var, "effectradius"))
        {
            spec.range = ValueSpec::var(var, ranks);
        }
    }
    spec
}

#[allow(dead_code)]
pub(super) const fn slot(tpl: T, s: S, targeting: CastTargeting) -> AbilityKitSpec {
    with_native_defaults(AbilityKitSpec::for_slot(tpl, s, targeting))
}

#[allow(dead_code)]
pub(super) const fn alt_slot(tpl: T, s: S, targeting: CastTargeting) -> AbilityKitSpec {
    with_native_defaults(AbilityKitSpec::for_form_slot(tpl, s, 1, targeting))
}

#[allow(dead_code)]
pub(super) const fn sub(ability_id: &'static str, targeting: CastTargeting) -> AbilityKitSpec {
    AbilityKitSpec::sub(ability_id, targeting)
}

#[allow(dead_code)]
pub(super) const fn variant(s: HeroSlot, spec: AbilityKitSpec) -> AbilityVariantSpec {
    AbilityVariantSpec { slot: s, spec }
}

fn fixed_dash(
    ctx: &mut HeroKitContext<'_, '_>,
    target: crate::CastTarget,
    range: f32,
    travel: f32,
    kind: FixedDashKind,
) {
    let origin = ctx.caster_pos();
    let aim = ctx.resolve_target_pos(target, range);
    let (dx, dy) = unit_dir(origin, aim);
    let point = |fraction: f32| Position {
        x: origin.x + dx * range * fraction,
        y: origin.y + dy * range * fraction,
    };
    // Keep the original travel time when clipping 0403 to legal ground.
    let mut dest = point(1.);
    let rollout = matches!(
        kind,
        FixedDashKind::Lance(crate::heroes::engine::LanceLanding::CombatRoll {
            path_damage: Some(_),
            ..
        })
    );
    if rollout && ctx.room.is_aral_lane() {
        dest = ctx
            .room
            .dash_goal(origin, aim, range, crate::DashProjectile::Rollout);
        if dest == origin || ctx.room.bulwark_blocks_leap(ctx.caster, dest) {
            return;
        }
    } else if matches!(
        kind,
        FixedDashKind::Trampoline
            | FixedDashKind::ShimmerStrike
            | FixedDashKind::IntoTheFray { .. }
            | FixedDashKind::Gauntlet { .. }
    ) {
        // Leaps only require a walkable landing. Into the Fray keeps a
        // legal aim exactly. ARAL 04 #3181, #77968 and #82094 project to
        // a nearby mesh edge, #50552 and #79839 stop along the ray. The
        // captures bound the snap radius between 0.178 and 0.793.
        let aimed = matches!(
            kind,
            FixedDashKind::IntoTheFray { .. } | FixedDashKind::Gauntlet { .. }
        );
        const SNAP_RADIUS: f32 = 0.2;
        let edge = if aimed {
            ctx.room
                .project_spell_landing(aim)
                .filter(|p| p.dist(aim) <= SNAP_RADIUS)
        } else {
            None
        };
        dest = edge.unwrap_or_else(|| {
            let step = if aimed { 0.05 } else { 0.1 };
            let steps = (range / step).ceil().max(1.) as usize;
            (1..=steps)
                .rev()
                .map(|i| point(i as f32 / steps as f32))
                .find(|&p| ctx.room.valid_spell_landing(p))
                .unwrap_or(origin)
        });
        if (dest == origin && !aimed) || ctx.room.bulwark_blocks_leap(ctx.caster, dest) {
            return;
        }
    } else if !ctx.room.spell_motion_clear(origin, dest) {
        let mut lo = 0.;
        let mut hi = 1.;
        for _ in 0..12 {
            let mid = (lo + hi) * 0.5;
            if ctx.room.spell_motion_clear(origin, point(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        dest = point(lo);
    }
    let projectile = rollout.then_some(crate::DashProjectile::Rollout);
    launch_fixed_dash(ctx, dest, travel, kind, projectile);
}

fn launch_fixed_dash(
    ctx: &mut HeroKitContext<'_, '_>,
    dest: Position,
    travel: f32,
    kind: FixedDashKind,
    projectile: Option<crate::DashProjectile>,
) {
    let origin = ctx.caster_pos();
    // Impale and Trampoline use planar distance. Combat Roll, Once
    // More, Gauntlet and Into the Fray use the full 0403 destination vector
    // from a zero-height origin (ARAL 04, 29/29 within 1e-6).
    let elevation = if matches!(
        kind,
        FixedDashKind::Lance(crate::heroes::engine::LanceLanding::Impale { .. })
            | FixedDashKind::Trampoline
    ) {
        0.
    } else if matches!(
        kind,
        FixedDashKind::ArcRecursion { .. } | FixedDashKind::Strike(_)
    ) {
        ctx.room.dash_height(dest).unwrap_or_default()
    } else {
        ctx.room.ground_height(dest).unwrap_or_default()
    };
    Travel::timed(origin, dest, travel, elevation).launch_with(ctx, |ctx| {
        if dest != origin
            && let Some(projectile) = projectile
        {
            ctx.attach_dash_projectile(projectile, origin);
        }
        kind
    });
}

// Instant relocations keep the shared 0403 slide (16 units/s), including
// on reconnect. The next order must wait for both the slide and the
// ability's own travel window. A blocked dash starts neither clock.
fn dash_with_lock(ctx: &mut HeroKitContext<'_, '_>, goal: Position, travel: Travel) {
    let origin = ctx.caster_pos();
    if ctx.move_self(goal) && ctx.caster_pos() != origin {
        let until = ctx.tick + travel.ticks();
        let kit = ctx.kit_or_insert();
        kit.forced_move_lock_until = kit.forced_move_lock_until.max(until);
    }
}

fn dash_at_speed(ctx: &mut HeroKitContext<'_, '_>, goal: Position, speed: f32) {
    let travel = Travel::dash(ctx.caster_pos(), goal, speed.max(1.), 1);
    dash_with_lock(ctx, goal, travel);
}

fn dash_over_time(ctx: &mut HeroKitContext<'_, '_>, goal: Position, seconds: f32) {
    let travel = Travel::timed(
        ctx.caster_pos(),
        goal,
        seconds.max(1. / crate::TICK_HZ as f32),
        0.,
    );
    dash_with_lock(ctx, goal, travel);
}

pub(super) fn move_toward_or_dash(ctx: &mut HeroKitContext<'_, '_>, goal: Position) {
    let _ = ctx.move_self(goal);
}

pub(super) fn has_nearby_active_zone(
    ctx: &HeroKitContext<'_, '_>,
    pos: Position,
    zone_kind: u8,
    pad: f32,
) -> bool {
    let owner_id = ctx.caster_id();
    ctx.room.entities.spells::<KitEffect>().any(|eff| {
        eff.owner_id == owner_id
            && eff.child.is_none_or(|visual| visual.visible_from <= ctx.tick)
            && matches!(
                eff.kind,
                KitEffectKind::GroundZone {
                    zone_kind: zk,
                    radius,
                    end_tick,
                    ..
                } if end_tick > ctx.tick && zk == zone_kind && eff.position.dist(pos) <= radius + pad
            )
    })
}

static ALL_SPECS: &[&HeroKitSpec] = &[
    &AMAEL,
    &ADAGIO,
    &ALPHA,
    &ANKA,
    &ARDAN,
    &BAPTISTE,
    &BARON,
    &BLACKFEATHER,
    &CAINE,
    &CATHERINE,
    &CELESTE,
    &CHURNWALKER,
    &FLICKER,
    &FORTRESS,
    &GLAIVE,
    &GRACE,
    &GRUMPJAW,
    &GWEN,
    &IDRIS,
    &INARA,
    &ISHTAR,
    &JOULE,
    &KARAS,
    &KENSEI,
    &KESTREL,
    &KINETIC,
    &KOSHKA,
    &KRUL,
    &LANCE,
    &LEO,
    &LORELAI,
    &LYRA,
    &MAGNUS,
    &MALENE,
    &MIHO,
    &OZO,
    &PETAL,
    &PHINN,
    &REIM,
    &REZA,
    &RINGO,
    &RONA,
    &SAMUEL,
    &SANFENG,
    &SAW,
    &SHIN,
    &SILVERNAIL,
    &SKAARF,
    &SKYE,
    &TAKA,
    &TONY,
    &VARYA,
    &VIOLA,
    &VOX,
    &WARHAWK,
    &YATES,
    &YLVA,
    &HERO057,
    &HERO062,
    &HERO999,
    &LANCEBALL_LANCE,
];

/// Look up a hero kit spec by numeric `Entity::type_id`.
pub(crate) fn kit_spec(type_id: u16) -> Option<&'static HeroKitSpec> {
    ALL_SPECS.iter().copied().find(|s| s.type_id == type_id)
}

pub(crate) fn recovery_received_multiplier(type_id: u16, level: u8) -> f32 {
    kit_spec(type_id).map_or(1.0, |spec| {
        spec.perk.healing_received_mult_base
            + f32::from(level.saturating_sub(1)) * spec.perk.healing_received_mult_per_level
    })
}

/// Look up a hero kit spec by exact/case-insensitive `abilities.json` `hero_id`.
pub(crate) fn kit_spec_by_hero_id(hero_id: &str) -> Option<&'static HeroKitSpec> {
    ALL_SPECS
        .iter()
        .copied()
        .find(|s| s.hero_id.eq_ignore_ascii_case(hero_id))
}

/// Collect all currently registered hero kit specifications.
#[allow(dead_code)]
pub(crate) fn all_specs() -> Vec<&'static HeroKitSpec> {
    ALL_SPECS.to_vec()
}

#[cfg(test)]
pub(super) fn batch_b_specs() -> &'static [&'static HeroKitSpec] {
    &ALL_SPECS[30..]
}
