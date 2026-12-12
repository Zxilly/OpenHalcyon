//! Registry of hero kit specifications across all 61 heroes in `abilities.json`.

mod assassins_snipers;
pub(crate) use assassins_snipers::{
    anka_dagger_impact, baron_rocket_splash, baron_rocket_splash_at, caine_execution_impact,
    caine_fire_basic, idris_unlocked_paths_for_room, inara_treant_leap, kinetic_plasma_impact,
    miho_apply_keen_eye, ringo_hellfire_impact, ringo_spiked_brew_bounce, ringo_split_shot,
    silvernail_bolt_impact, vox_resonance_bounce, vox_resonance_impact, vox_sonic_zoom_volley,
    ylva_release_charge,
};
mod captains_supports;
pub(crate) use captains_supports::{
    LYRA_BULWARK_ZONE, LYRA_SIGIL_ZONE, churnwalker_hook_impact, fortress_apply_bleed_stack,
    lorelai_spawn_splash, viola_harmony, yates_hook_impact,
};
mod mages;
pub(crate) use mages::{
    WARHAWK_GRENADE_ZONE, magnus_apply_mark, magnus_oblivion, magnus_split, petal_seed_tick,
    skaarf_burn, skaarf_ignite_goop, varya_chain, varya_chain_charge, warhawk_fire_barrage,
};
#[cfg(test)]
mod event_inventory;
#[cfg(test)]
mod tests;
mod warriors_brawlers;
pub(crate) use warriors_brawlers::{alpha_start_core_charge, tony_rise_punch};

pub(super) use halcyon_data::{AbilitySlot as S, EntityTemplate as T};

use crate::combat::AbilitySlot;
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{
    AbilityKitSpec, AbilityVariantSpec, CastTargeting, HeroKitContext, HeroKitSpec, HeroSlot,
    KitEffect, KitEffectKind, seconds_to_ticks,
};
use crate::{Position, TICK_HZ};

use assassins_snipers::{
    ANKA, BARON, CAINE, GWEN, IDRIS, INARA, KESTREL, KINETIC, KOSHKA, MIHO, REZA, RINGO, SAW,
    SILVERNAIL, TAKA, VOX, YLVA,
};
use captains_supports::{
    ADAGIO, ARDAN, CATHERINE, CHURNWALKER, FLICKER, FORTRESS, GRACE, HERO057, HERO062, HERO999,
    LANCE, LANCEBALL_LANCE, LORELAI, LYRA, PHINN, VIOLA, YATES,
};
use mages::{CELESTE, ISHTAR, KARAS, MAGNUS, MALENE, PETAL, SAMUEL, SKAARF, SKYE, VARYA, WARHAWK};
use warriors_brawlers::{
    ALPHA, AMAEL, BAPTISTE, BLACKFEATHER, GLAIVE, GRUMPJAW, JOULE, KENSEI, KRUL, LEO, OZO, REIM,
    RONA, SANFENG, SHIN, TONY,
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

#[allow(dead_code)]
pub(super) const fn slot(tpl: T, s: S, targeting: CastTargeting) -> AbilityKitSpec {
    AbilityKitSpec::for_slot(tpl, s, targeting)
}

#[allow(dead_code)]
pub(super) const fn alt_slot(tpl: T, s: S, targeting: CastTargeting) -> AbilityKitSpec {
    AbilityKitSpec::for_form_slot(tpl, s, 1, targeting)
}

#[allow(dead_code)]
pub(super) const fn sub(ability_id: &'static str, targeting: CastTargeting) -> AbilityKitSpec {
    AbilityKitSpec::sub(ability_id, targeting)
}

#[allow(dead_code)]
pub(super) const fn variant(s: HeroSlot, spec: AbilityKitSpec) -> AbilityVariantSpec {
    AbilityVariantSpec { slot: s, spec }
}

pub(super) fn move_toward_or_dash(ctx: &mut HeroKitContext<'_, '_>, goal: Position) {
    let _ = ctx.move_self(goal);
}

pub(super) fn spawn_single_hit_dot(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    target_idx: usize,
    tick_dmg: f32,
    school: DamageSchool,
    dur_sec: f32,
    minion_mult: f32,
) {
    if target_idx >= ctx.room.entities.len() || tick_dmg <= 0.0 || dur_sec <= 0.0 {
        return;
    }
    let pos = ctx.room.entities.position(target_idx);
    let target_id = ctx.room.entities[target_idx].id;
    ctx.spawn_effect(
        KitEffectKind::DoT {
            ability_slot: slot.idx() as u8,
            target_id,
            tick_damage: tick_dmg,
            school,
            ticks_interval: TICK_HZ,
            next_tick: ctx.tick + TICK_HZ,
            end_tick: ctx.tick + seconds_to_ticks(dur_sec),
            minion_mult,
        },
        pos,
        pos,
    );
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
