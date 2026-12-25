//! Passive T2/T3 item mechanics, damage-triggered passives, and per-tick stacking/decay.

use crate::BasicItem;
use crate::CombatEvent;
use crate::Entity;
use crate::Event;
use crate::Kind;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::progression::Contact;
use crate::ecs::score::DamageSchool;
use crate::items::actives::{
    CONTRACT_ARM_WINDOW, DamageOrigin, level_lerp, opt_frac, opt_pos, opt_ticks,
};
use crate::{ItemEvent, ProgressionEvent};
use halcyon_data::items::{FullItem, ItemCatalog};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PassiveRules {
    pub bp_max_stacks: u8,
    pub bp_wp_per_stack: f32,
    pub bp_damage_to_stack: f32,
    pub bp_step_melee: f32,
    pub bp_step_ranged: f32,
    pub bp_time_to_decay: u64,
    pub bp_decay_per_sec: f32,
    pub de_cp_per_stack: f32,
    pub de_amp_duration: u64,
    pub de_falloff_per_sec: f32,
    pub de_max_stacks: u8,
    pub de_stack_interval: u64,
    pub aftershock_cooldown: u64,
    pub aftershock_pct_max_hp: f32,
    pub aftershock_non_hero_cap: f32,
    pub aftershock_vamp: f32,
    pub spellfire_ratio: f32,
    pub spellfire_duration: u64,
    pub spellfire_tps: f32,
    pub spellfire_base: f32,
    pub spellfire_max: f32,
    pub frostburn_slow: f32,
    pub frostburn_duration: u64,
    pub shiv_hits_to_proc: u8,
    pub shiv_mortal_duration: u64,
    pub clockwork_lockout: u64,
    pub clockwork_reduction: f32,
    pub clockwork_cap_ticks: u64,
    pub eve_vamp: f32,
    pub eve_cap_min: f32,
    pub eve_cap_max: f32,
    pub eve_recharge_ticks: u64,
    pub eve_omni_vamp: f32,
    pub serpent_vamp: f32,
    pub serpent_cap_min: f32,
    pub serpent_cap_max: f32,
    pub serpent_recharge_ticks: u64,
    pub husk_threshold: f32,
    pub husk_burst_window: u64,
    pub husk_fortify_duration: u64,
    pub husk_lockout: u64,
    pub seraphic_magic_reduction: f32,
    pub seraphic_cooldown: u64,
    pub seraphic_block_duration: u64,
    pub spellsword_non_hero_energy: f32,
    pub spellsword_hero_energy: f32,
    pub stormcrown_base: f32,
    pub stormcrown_per_level: f32,
    pub stormcrown_non_jungle_mult: f32,
    pub stormcrown_cooldown: u64,
    pub stormguard_base: f32,
    pub stormguard_per_level: f32,
    pub stormguard_cooldown: u64,
    pub bonesaw_shred: f32,
    pub bonesaw_duration: u64,
    pub bonesaw_max_stacks: u8,
    pub pulseweave_cooldown: u64,
    pub pulseweave_trigger_time: u64,
    pub pulseweave_ms: f32,
    pub pulseweave_damage_base: f32,
    pub pulseweave_damage_bhp: f32,
    pub pulseweave_slow_base: f32,
    pub pulseweave_slow_bhp: f32,
    pub pulseweave_slow_duration: u64,
    pub pulseweave_radius: f32,
    pub pulseweave_dps_factor: f32,
    pub tornado_ms: f32,
    pub tornado_duration: u64,
    pub lifespring_heal_pct: f32,
    pub lifespring_ooc_ticks: u64,
    pub metal_jacket_basic_reduction: f32,
    pub ironguard_range: f32,
    pub ironguard_heal: f32,
    pub ironguard_energy: f32,
    pub ironguard_gold_share: u32,
    pub ironguard_hp_regen: f32,
    pub ironguard_energy_regen: f32,
    pub warmail_slice_low: f32,
    pub warmail_slice_high: f32,
    pub warmail_vamp: f32,
    pub warmail_max: f32,
    pub warmail_cooldown: u64,
}

impl Default for PassiveRules {
    fn default() -> Self {
        Self {
            bp_max_stacks: 35,
            bp_wp_per_stack: 5.0,
            bp_damage_to_stack: 100.0,
            bp_step_melee: 5.0,
            bp_step_ranged: 10.0,
            bp_time_to_decay: 3 * TICK_HZ,
            bp_decay_per_sec: 5.0,
            de_cp_per_stack: 10.0,
            de_amp_duration: 5 * TICK_HZ,
            de_falloff_per_sec: 3.0,
            de_max_stacks: 15,
            de_stack_interval: TICK_HZ,
            aftershock_cooldown: TICK_HZ,
            aftershock_pct_max_hp: 0.10,
            aftershock_non_hero_cap: 300.0,
            aftershock_vamp: 0.50,
            spellfire_ratio: 0.5,
            spellfire_duration: 3 * TICK_HZ,
            spellfire_tps: 2.0,
            spellfire_base: 7.0,
            spellfire_max: 40.0,
            frostburn_slow: 0.25,
            frostburn_duration: 3 * TICK_HZ / 2,
            shiv_hits_to_proc: 2,
            shiv_mortal_duration: 2 * TICK_HZ,
            clockwork_lockout: 3 * TICK_HZ,
            clockwork_reduction: 0.1,
            clockwork_cap_ticks: 3 * TICK_HZ,
            eve_vamp: 0.25,
            eve_cap_min: 400.0,
            eve_cap_max: 800.0,
            eve_recharge_ticks: 120 * TICK_HZ,
            eve_omni_vamp: 0.15,
            serpent_vamp: 0.25,
            serpent_cap_min: 400.0,
            serpent_cap_max: 800.0,
            serpent_recharge_ticks: 120 * TICK_HZ,
            husk_threshold: 0.25,
            husk_burst_window: TICK_HZ,
            husk_fortify_duration: 3 * TICK_HZ,
            husk_lockout: 30 * TICK_HZ,
            seraphic_magic_reduction: 1.0,
            seraphic_cooldown: 35 * TICK_HZ,
            seraphic_block_duration: TICK_HZ / 2,
            spellsword_non_hero_energy: 4.0,
            spellsword_hero_energy: 12.0,
            stormcrown_base: 500.0,
            stormcrown_per_level: 22.727,
            stormcrown_non_jungle_mult: 0.25,
            stormcrown_cooldown: 6 * TICK_HZ,
            stormguard_base: 250.0,
            stormguard_per_level: 4.545,
            stormguard_cooldown: 6 * TICK_HZ,
            bonesaw_shred: 0.1,
            bonesaw_duration: 3 * TICK_HZ,
            bonesaw_max_stacks: 5,
            pulseweave_cooldown: 45 * TICK_HZ,
            pulseweave_trigger_time: 3 * TICK_HZ,
            pulseweave_ms: 2.0,
            pulseweave_damage_base: 50.0,
            pulseweave_damage_bhp: 0.15,
            pulseweave_slow_base: 0.05,
            pulseweave_slow_bhp: 0.0003,
            pulseweave_slow_duration: 3 * TICK_HZ,
            pulseweave_radius: 2.7,
            pulseweave_dps_factor: 0.5,
            tornado_ms: 0.1,
            tornado_duration: 24,
            lifespring_heal_pct: 0.015,
            lifespring_ooc_ticks: 5 * TICK_HZ,
            metal_jacket_basic_reduction: 0.15,
            ironguard_range: 14.0,
            ironguard_heal: 75.0,
            ironguard_energy: 10.0,
            ironguard_gold_share: 15,
            ironguard_hp_regen: 2.5,
            ironguard_energy_regen: 1.5,
            warmail_slice_low: 0.12,
            warmail_slice_high: 0.12,
            warmail_vamp: 0.5,
            warmail_max: 300.0,
            warmail_cooldown: 3 * TICK_HZ / 2,
        }
    }
}

fn opt_count(v: Option<f32>) -> Result<Option<u8>, String> {
    let Some(x) = v else { return Ok(None) };
    if !x.is_finite() || x.fract() != 0. || !(1.0..=255.0).contains(&x) {
        return Err(format!("invalid passive stack limit: {x}"));
    }
    Ok(Some(x as u8))
}

fn damage_extra_float(item: &FullItem) -> Option<f32> {
    item.passive_variables
        .iter()
        .find(|v| v.label == "DAMAGE")
        .and_then(|v| v.extra_floats.first().copied())
        .filter(|v| v.is_finite() && *v >= 0.)
}

impl PassiveRules {
    pub(super) fn spellfire_pulses(&self) -> u8 {
        ((self.spellfire_duration as f32 / TICK_HZ as f32) * self.spellfire_tps)
            .round()
            .max(1.) as u8
    }

    pub(super) fn spellfire_pulse(&self, room: &Room<'_>, source: usize) -> f32 {
        let base = level_lerp(
            self.spellfire_base,
            self.spellfire_max,
            room.entities.level(source),
        );
        (base + self.spellfire_ratio * room.native_crystal(source))
            / f32::from(self.spellfire_pulses())
    }

    pub(crate) fn load(catalog: Option<&ItemCatalog>) -> Result<Self, String> {
        let mut r = Self::default();
        let Some(cat) = catalog else { return Ok(r) };

        if let Some(it) = cat.item("Item_BreakingPoint") {
            if let Some(v) = opt_count(it.passive_value("MAX_STACKS"))? {
                r.bp_max_stacks = v;
            }
            if let Some(v) = opt_pos(it.passive_value("WEAPON"))? {
                r.bp_wp_per_stack = v;
            }
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_TO_STACK"))? {
                r.bp_damage_to_stack = v;
            }
            if let Some(v) = opt_pos(it.passive_value("STACK_STEP"))? {
                r.bp_step_melee = v;
            }
            if let Some(v) = opt_pos(it.passive_value("RANGED_STACK_STEP"))? {
                r.bp_step_ranged = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("TIME_TO_DECAY"))? {
                r.bp_time_to_decay = v;
            }
            if let Some(v) = opt_pos(it.passive_value("STACKS_TO_DECAY"))? {
                r.bp_decay_per_sec = v;
            }
        }
        if let Some(it) = cat.item("Item_DragonsEye") {
            if let Some(v) = opt_pos(it.passive_value("BONUS_CRYSTAL"))? {
                r.de_cp_per_stack = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("AMP_DURATION"))? {
                r.de_amp_duration = v;
            }
            if let Some(v) = opt_pos(it.passive_value("FALLOFF_PER_SEC"))? {
                r.de_falloff_per_sec = v;
            }
            if let Some(v) = opt_count(it.passive_value("MAX_STACKS"))? {
                r.de_max_stacks = v;
            }
        }
        if let Some(it) = cat.item("Item_Aftershock")
            && let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))?
        {
            r.aftershock_cooldown = v;
        }
        if let Some(it) = cat.item("Item_Spellfire") {
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_RATIO"))? {
                r.spellfire_ratio = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("DAMAGE_DURATION"))? {
                r.spellfire_duration = v;
            }
            if let Some(v) = opt_pos(it.passive_value("TICKS_PER_SECOND"))? {
                r.spellfire_tps = v;
            }
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_BASE"))? {
                r.spellfire_base = v;
            }
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_MAX"))? {
                r.spellfire_max = v.max(r.spellfire_base);
            }
        }
        if let Some(it) = cat.item("Item_Frostburn") {
            if let Some(v) = opt_frac(it.passive_value("SLOW_STRENGTH"))? {
                r.frostburn_slow = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("SLOW_DURATION"))? {
                r.frostburn_duration = v;
            }
        }
        if let Some(it) = cat.item("Item_PoisonedShiv") {
            if let Some(v) = opt_count(it.passive_value("Hits_To_Proc"))? {
                r.shiv_hits_to_proc = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("Mortal_Wound_Duration"))? {
                r.shiv_mortal_duration = v;
            }
        }
        if let Some(it) = cat.item("Item_Clockwork") {
            if let Some(v) = opt_ticks(it.passive_value("LOCKOUT_DURATION"))? {
                r.clockwork_lockout = v;
            }
            if let Some(v) = opt_frac(it.passive_value("REDUCTION_AMOUNT"))? {
                r.clockwork_reduction = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("REDUCTION_CAP"))? {
                r.clockwork_cap_ticks = v;
            }
        }
        if let Some(it) = cat.item("Item_EveOfHarvest") {
            if let Some(v) = opt_frac(it.passive_value("VAMP"))? {
                r.eve_vamp = v;
            }
            if let Some(v) = opt_pos(it.passive_value("CAP_MIN"))? {
                r.eve_cap_min = v;
            }
            if let Some(v) = opt_pos(it.passive_value("CAP_MAX"))? {
                r.eve_cap_max = v.max(r.eve_cap_min);
            }
            if let Some(v) = opt_ticks(it.passive_value("RECHARGE_TIME"))? {
                r.eve_recharge_ticks = v;
            }
            if let Some(v) = opt_frac(it.passive_value("OMNI_VAMP"))? {
                r.eve_omni_vamp = v;
            }
        }
        if let Some(it) = cat.item("Item_SerpentMask") {
            if let Some(v) = opt_frac(it.passive_value("VAMP"))? {
                r.serpent_vamp = v;
            }
            if let Some(v) = opt_pos(it.passive_value("CAP_MIN"))? {
                r.serpent_cap_min = v;
            }
            if let Some(v) = opt_pos(it.passive_value("CAP_MAX"))? {
                r.serpent_cap_max = v.max(r.serpent_cap_min);
            }
            if let Some(v) = opt_ticks(it.passive_value("RECHARGE_TIME"))? {
                r.serpent_recharge_ticks = v;
            }
        }
        if let Some(it) = cat.item("Item_SlumberingHusk") {
            if let Some(v) = opt_frac(it.passive_value("Trigger_Threshold"))? {
                r.husk_threshold = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("Burst_Window"))? {
                r.husk_burst_window = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("Fortified_Health_Duration"))? {
                r.husk_fortify_duration = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("Lockout_Duration"))? {
                r.husk_lockout = v;
            }
        }
        if let Some(it) = cat.item("Item_SeraphicShell") {
            if let Some(v) = opt_frac(it.passive_value("MAGIC_DAMAGE_REDUCTION"))? {
                r.seraphic_magic_reduction = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))? {
                r.seraphic_cooldown = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("BLOCK_DURATION"))? {
                r.seraphic_block_duration = v;
            }
        }
        if let Some(it) = cat.item("Item_Spellsword")
            && let Some(v) = opt_pos(it.passive_value("NON_HERO_ENERGY_RECHARGE"))?
        {
            r.spellsword_non_hero_energy = v;
        }
        if let Some(it) = cat.item("Item_Stormcrown") {
            if let Some(v) = opt_pos(it.passive_value("DAMAGE"))? {
                r.stormcrown_base = v;
            }
            if let Some(v) = damage_extra_float(it) {
                r.stormcrown_per_level = v;
            }
            if let Some(v) = opt_frac(it.passive_value("DAMAGE_HEROES"))? {
                r.stormcrown_non_jungle_mult = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))? {
                r.stormcrown_cooldown = v;
            }
        }
        if let Some(it) = cat.item("Item_StormguardBanner") {
            if let Some(v) = opt_pos(it.passive_value("DAMAGE"))? {
                r.stormguard_base = v;
            }
            if let Some(v) = damage_extra_float(it) {
                r.stormguard_per_level = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))? {
                r.stormguard_cooldown = v;
            }
        }
        if let Some(it) = cat.item("Item_Bonesaw") {
            if let Some(v) = opt_frac(it.passive_value("SHRED"))? {
                r.bonesaw_shred = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("DURATION"))? {
                r.bonesaw_duration = v;
            }
            if let Some(v) = opt_count(it.passive_value("MAX"))? {
                r.bonesaw_max_stacks = v;
            }
        }
        if let Some(it) = cat.item("Item_Pulseweave") {
            if let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))? {
                r.pulseweave_cooldown = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("TRIGGER_TIME"))? {
                r.pulseweave_trigger_time = v;
            }
            if let Some(v) = opt_pos(it.passive_value("MSPD_STRENGTH"))? {
                r.pulseweave_ms = v;
            }
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_BHP_SCALING"))? {
                r.pulseweave_damage_bhp = v;
            }
            if let Some(v) = opt_frac(it.passive_value("SLOW_BASE_STRENGTH"))? {
                r.pulseweave_slow_base = v;
            }
            if let Some(v) = opt_pos(it.passive_value("SLOW_BHP_SCALING"))? {
                r.pulseweave_slow_bhp = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("SLOW_DURATION"))? {
                r.pulseweave_slow_duration = v;
            }
            if let Some(v) = opt_pos(it.passive_value("BURN_RADIUS"))? {
                r.pulseweave_radius = v;
            }
            if let Some(v) = opt_pos(it.passive_value("DAMAGE_PER_SECOND"))? {
                r.pulseweave_dps_factor = v;
            }
        }
        if let Some(it) = cat.item("Item_TornadoTrigger") {
            if let Some(v) = opt_pos(it.passive_value("MSPD_STRENGTH"))? {
                r.tornado_ms = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("MSPD_DURATION"))? {
                r.tornado_duration = v;
            }
        }
        if let Some(it) = cat.item("Item_Lifespring") {
            if let Some(v) = opt_frac(it.passive_value("PCT_MISSING_HEALTH_HEAL"))? {
                r.lifespring_heal_pct = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("TIME_OUT_OF_COMBAT"))? {
                r.lifespring_ooc_ticks = v;
            }
        }
        if let Some(it) = cat.item("Item_MetalJacket")
            && let Some(v) = opt_frac(it.passive_value("BASIC_ATTACK_REDUCTION"))?
        {
            r.metal_jacket_basic_reduction = v;
        }
        if let Some(it) = cat.item("Item_IronguardContract") {
            use halcyon_data::items::ItemTuning as T;
            if let Some(v) = opt_pos(it.passive_value(T::TankHealRange.key()))? {
                r.ironguard_range = v;
            }
            if let Some(v) = opt_pos(it.passive_value(T::Heal.key()))? {
                r.ironguard_heal = v;
            }
            if let Some(v) = opt_pos(it.passive_value(T::Recharge.key()))? {
                r.ironguard_energy = v;
            }
        }
        if let Some(it) = cat.item("Item_Warmail") {
            use halcyon_data::items::ItemTuning as T;
            if let Some(v) = opt_frac(it.passive_value(T::SliceLow.key()))? {
                r.warmail_slice_low = v;
            }
            if let Some(v) = opt_frac(it.passive_value(T::SliceHigh.key()))? {
                r.warmail_slice_high = v;
            }
            if let Some(v) = opt_frac(it.passive_value(T::Vamp.key()))? {
                r.warmail_vamp = v;
            }
            if let Some(v) = opt_pos(it.passive_value(T::Max.key()))? {
                r.warmail_max = v;
            }
            if let Some(v) = opt_ticks(it.passive_value("COOLDOWN"))? {
                r.warmail_cooldown = v;
            }
        }
        Ok(r)
    }
}

pub(crate) fn sync_after_inventory_change(
    room: &mut Room<'_>,
    index: usize,
    purchased: Option<BasicItem>,
) {
    let actors = &mut room.entities;
    let tick = room.state.tick;
    let e = &actors[index];
    if e.kind != Kind::Hero {
        return;
    }
    let needs = e
        .inventory
        .iter()
        .any(|item| Entity::item_needs_runtime(item.kind));
    if !needs && actors.item_runtime(index).is_none() {
        actors.status_mut(index).spell_shield_up = false;
        return;
    }
    if purchased == Some(BasicItem::MinionsFoot) {
        let rt = actors.item_runtime_or_insert(index);
        rt.minions_foot_ready = true;
        rt.minions_foot_pending = None;
    } else if !actors[index].has_item(BasicItem::MinionsFoot)
        && let Some(rt) = actors.item_runtime_mut(index)
    {
        rt.minions_foot_ready = false;
        rt.minions_foot_pending = None;
    }

    let e = &actors[index];
    let has_aftershock = e.has_item(BasicItem::Aftershock);
    let has_stormcrown = e.has_item(BasicItem::Stormcrown);
    let has_clockwork = e.has_item(BasicItem::Clockwork);
    let has_contract =
        e.has_item(BasicItem::ProtectorContract) || e.has_item(BasicItem::RooksDecree);
    let has_pulseweave = e.has_item(BasicItem::Pulseweave);
    let has_teleport = e.has_item(BasicItem::TeleportBoots);
    let has_atlas = e.has_item(BasicItem::AtlasPauldron);
    let has_bp = e.has_item(BasicItem::BreakingPoint);
    let has_de = e.has_item(BasicItem::DragonsEye);
    let has_seraphic = e.has_item(BasicItem::SeraphicShell);
    let has_shiv = e.has_item(BasicItem::PoisonedShiv);
    let alive = actors.hp(index) > 0.;

    if let Some(rt) = actors.item_runtime_mut(index) {
        if !has_stormcrown {
            rt.stormcrown_effect = None;
        }
        if !has_clockwork {
            rt.clockwork_effect = None;
        }
        if !has_aftershock {
            rt.aftershock_armed_until = 0;
            rt.aftershock_effect = None;
        }
        if !has_contract {
            rt.contract_armed_until = 0;
        }
        if !has_pulseweave {
            rt.pulseweave_burst = None;
        }
        if !has_seraphic && rt.seraphic_effect.is_some() {
            rt.seraphic_window_until = 0;
        }
        if !has_shiv && rt.shiv_effect.take().is_some() {
            rt.shiv_hits = 0;
        }
        if !has_teleport {
            rt.teleport_channel = None;
        }
        if !has_atlas {
            rt.pending_atlas_tick = None;
        }
    }

    if !has_bp
        && let Some((mut e, mut rt)) = actors.components_mut::<(
            &mut Entity,
            &mut crate::ecs::components::ItemRuntimeComponent,
        )>(index)
        && (rt.0.bp_applied_wp != 0. || rt.0.bp_stacks != 0 || rt.0.bp_accum != 0.)
    {
        let rt = &mut rt.0;
        e.stats.weapon = (e.stats.weapon - rt.bp_applied_wp).max(0.);
        e.item_stats.bonus_weapon = (e.item_stats.bonus_weapon - rt.bp_applied_wp).max(0.);
        rt.bp_applied_wp = 0.;
        rt.bp_stacks = 0;
        rt.bp_accum = 0.;
        rt.bp_decay_accum = 0.;
    }
    if !has_de
        && let Some((mut e, mut rt)) = actors.components_mut::<(
            &mut Entity,
            &mut crate::ecs::components::ItemRuntimeComponent,
        )>(index)
        && (rt.0.de_applied_cp != 0. || rt.0.de_stacks != 0)
    {
        let rt = &mut rt.0;
        e.item_stats.crystal = (e.item_stats.crystal - rt.de_applied_cp).max(0.);
        rt.de_applied_cp = 0.;
        rt.de_stacks = 0;
        rt.de_decay_accum = 0.;
    }

    if has_seraphic {
        let rt = actors.item_runtime_or_insert(index);
        let up = alive && (tick >= rt.seraphic_ready || tick < rt.seraphic_window_until);
        actors.status_mut(index).spell_shield_up = up;
    } else {
        actors.status_mut(index).spell_shield_up = false;
    }
    super::vamp::sync(room, index);
    Lifespring::sync(room, index);
}

/// The controller starts on receipt and keeps its phase during both combat
/// and respawn. Crafting away the last copy creates a new controller.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub(super) struct Lifespring {
    instance: u32,
    acquired: u64,
}

impl Lifespring {
    const INTERVAL: u64 = TICK_HZ / 2;

    pub(super) fn item(owner: &Entity) -> Option<&crate::HeldItem> {
        owner.inventory.iter().find(|held| {
            matches!(
                held.kind,
                BasicItem::Lifespring | BasicItem::FountainOfRenewal | BasicItem::Pulseweave
            )
        })
    }

    fn sync(room: &mut Room<'_>, index: usize) {
        if !room.is_aral_lane() && !room.is_5v5_enabled() {
            return;
        }
        let held = Self::item(&room.entities[index]);
        if let Some(instance) = held.map(|h| h.instance) {
            let acquired = room.state.tick;
            let rt = room.entities.item_runtime_or_insert(index);
            if rt.lifespring.is_none_or(|clock| clock.instance != instance) {
                rt.lifespring = Some(Self { instance, acquired });
            }
        } else if let Some(rt) = room.entities.item_runtime_mut(index) {
            rt.lifespring = None;
        }
    }
}

impl Room<'_> {
    pub(crate) fn advance_aral_lifespring(&mut self, index: usize, events: &mut Vec<Event>) {
        self.advance_pulsed_lifespring(index, true, events);
    }

    pub(crate) fn advance_5v5_lifespring(&mut self, index: usize, events: &mut Vec<Event>) {
        if Lifespring::item(&self.entities[index]).is_none() {
            return;
        }
        if self
            .entities
            .item_runtime(index)
            .is_none_or(|rt| rt.lifespring.is_none())
        {
            Lifespring::sync(self, index);
        }
        self.advance_pulsed_lifespring(index, false, events);
    }

    fn advance_pulsed_lifespring(
        &mut self,
        index: usize,
        pulse_during_respawn: bool,
        events: &mut Vec<Event>,
    ) {
        let Some(rt) = self.entities.item_runtime(index) else {
            return;
        };
        let Some(clock) = rt.lifespring else { return };
        let tick = self.state.tick;
        let rules = self.state.shop.effect_rules.passive;
        if tick <= clock.acquired
            || !(tick - clock.acquired - 1).is_multiple_of(Lifespring::INTERVAL)
            || rt
                .last_hero_combat_tick
                .is_some_and(|hit| hit >= clock.acquired && tick < hit + rules.lifespring_ooc_ticks)
        {
            return;
        }
        let vitals = self.entities.vitals(index);
        if vitals.hp <= 0. {
            let respawn = self.entities.respawn_tick(index);
            if !pulse_during_respawn || respawn == 0 || tick >= respawn {
                return;
            }
        } else if self.entities.is_rebooting(index) {
            return;
        }
        let missing = (vitals.max_hp - vitals.hp.max(0.)).max(0.);
        let period = Lifespring::INTERVAL as f32 / TICK_HZ as f32;
        self.heal_lifespring(index, missing * rules.lifespring_heal_pct * period, events);
    }

    pub fn minions_foot_active(&self, id: u32) -> bool {
        self.entities
            .gameplay_index(id)
            .and_then(|i| self.entities.item_runtime(i))
            .is_some_and(|rt| rt.minions_foot_ready || rt.minions_foot_pending.is_some())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CastTrigger {
    Accepted,
    Committed,
}

pub(crate) fn on_ability_cast(room: &mut Room<'_>, index: usize, trigger: CastTrigger) {
    // ARAL Aftershock must precede even a basic hit generated by the
    // ability itself. Canceled windups never trigger release-only items.
    if trigger == CastTrigger::Accepted {
        room.arm_aral_aftershock(index);
        return;
    }
    let tick = room.state.tick;
    crate::items::actives::arm_on_ability_cast(
        &mut room.entities,
        index,
        tick,
        &room.state.shop.effect_rules.active,
    );
    if room.is_aral_lane() {
        return;
    }
    let actors = &mut room.entities;
    let e = &actors[index];
    if actors.hp(index) > 0.
        && e.kind == Kind::Hero
        && e.has_item(BasicItem::Aftershock)
        && actors
            .item_runtime(index)
            .is_none_or(|rt| tick >= rt.aftershock_ready)
    {
        actors.item_runtime_or_insert(index).aftershock_armed_until = tick + CONTRACT_ARM_WINDOW;
    }
}

pub(super) fn clear_power_stacks(room: &mut Room<'_>, index: usize, events: &mut Vec<Event>) {
    let rules = room.state.shop.effect_rules.passive;
    adjust_bp_stacks(&mut room.entities, index, 0, rules.bp_wp_per_stack, events);
    adjust_de_stacks(&mut room.entities, index, 0, rules.de_cp_per_stack, events);
    let rt = room.entities.item_runtime_or_insert(index);
    rt.bp_accum = 0.;
    rt.bp_decay_accum = 0.;
    rt.de_decay_accum = 0.;
}

pub(super) fn adjust_bp_stacks(
    actors: &mut crate::ecs::actors::Actors<'_>,
    index: usize,
    new_stacks: u8,
    wp_per_stack: f32,
    events: &mut Vec<Event>,
) {
    let target_wp = f32::from(new_stacks) * wp_per_stack;
    let prev_wp = actors.item_runtime(index).map_or(0., |rt| rt.bp_applied_wp);
    let delta = target_wp - prev_wp;
    let actor_id = actors[index].id;
    if delta != 0. {
        let e = &mut actors[index];
        e.stats.weapon = (e.stats.weapon + delta).max(0.);
        e.item_stats.bonus_weapon = (e.item_stats.bonus_weapon + delta).max(0.);
        events.push(
            ItemEvent::EquipmentStacks {
                actor: actor_id,
                kind: BasicItem::BreakingPoint,
                count: new_stacks,
                delta,
            }
            .into(),
        );
    }
    let rt = actors.item_runtime_or_insert(index);
    rt.bp_stacks = new_stacks;
    rt.bp_applied_wp = target_wp;
}

pub(super) fn adjust_de_stacks(
    actors: &mut crate::ecs::actors::Actors<'_>,
    index: usize,
    new_stacks: u8,
    cp_per_stack: f32,
    events: &mut Vec<Event>,
) {
    let target_cp = f32::from(new_stacks) * cp_per_stack;
    let prev_cp = actors.item_runtime(index).map_or(0., |rt| rt.de_applied_cp);
    let delta = target_cp - prev_cp;
    let actor_id = actors[index].id;
    if delta != 0. {
        let e = &mut actors[index];
        e.item_stats.crystal = (e.item_stats.crystal + delta).max(0.);
        events.push(
            ItemEvent::EquipmentStacks {
                actor: actor_id,
                kind: BasicItem::DragonsEye,
                count: new_stacks,
                delta,
            }
            .into(),
        );
    }
    let rt = actors.item_runtime_or_insert(index);
    rt.de_stacks = new_stacks;
    rt.de_applied_cp = target_cp;
}

/// Apply incoming passive damage modifiers (`MetalJacket`, `AtlasPauldron`, `SeraphicShell`, `SlumberingHusk` fortify).
/// Returns `None` if negated completely by Celestial Shroud (`SeraphicShell`).
pub(crate) fn filter_incoming_damage(
    room: &mut Room<'_>,
    ctx: Contact,
    events: &mut Vec<Event>,
) -> Option<f32> {
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let aral = room.is_aral_lane();
    let spell = ctx.is_spell_contact(room);
    let Contact {
        src,
        target_idx,
        amount: raw_amount,
        school,
        origin,
        ..
    } = ctx;
    let src_idx = room.index(src);
    let entities = &mut room.entities;
    let src_entity = src_idx.map(|i| &entities[i]);
    let src_is_hero = src_entity.is_some_and(|e| e.kind == Kind::Hero);
    let src_team = src_entity.map(|e| e.team);

    // Atlas Pauldron reduces source WP damage by 30%.
    let mut amount = raw_amount;
    if matches!(school, DamageSchool::Weapon)
        && let Some(si) = src_idx
    {
        amount *= crate::items::actives::atlas_weapon_multiplier(entities.item_runtime(si), tick);
    }

    let target = &entities[target_idx];
    // Celestial Shroud (SeraphicShell): blocks enemy hero ability damage & opens 0.5s burst immunity window.
    if spell
        && src_is_hero
        && src_team != Some(target.team)
        && target.kind == Kind::Hero
        && target.has_item(BasicItem::SeraphicShell)
    {
        let (active_shield, triggered) = {
            let rt = entities.item_runtime_or_insert(target_idx);
            let active = tick >= rt.seraphic_ready || tick < rt.seraphic_window_until;
            if active && rt.seraphic_window_until == 0 {
                rt.seraphic_window_until = tick + rules.seraphic_block_duration;
                if aral {
                    // ARAL 00 #35923..24 sets the cooldown and opens the
                    // half-second window together, before suppressing damage.
                    rt.seraphic_ready = tick + rules.seraphic_cooldown;
                }
            }
            (
                active,
                aral && rt.seraphic_window_until == tick + rules.seraphic_block_duration,
            )
        };
        if active_shield {
            entities.status_mut(target_idx).spell_shield_up = true;
            if triggered
                && let Some(event) =
                    room.trigger_defense(target_idx, crate::DefensiveItem::SeraphicShell)
            {
                events.push(event.into());
            }
            let blocked = amount * (1. - rules.seraphic_magic_reduction);
            if blocked <= 0. {
                return None;
            }
            amount = blocked;
        }
    }

    // Metal Jacket: take 15% less damage from basic attacks.
    let target = &room.entities[target_idx];
    if origin == DamageOrigin::BasicAttack
        && target.kind == Kind::Hero
        && target.has_item(BasicItem::MetalJacket)
    {
        amount *= (1. - rules.metal_jacket_basic_reduction).max(0.);
    }

    Some(amount)
}

pub(crate) fn apply_slumbering_fortify(
    actors: &mut crate::ecs::actors::Actors<'_>,
    index: usize,
    remaining: f32,
    tick: u64,
) -> f32 {
    let Some(rt) = actors.item_runtime_mut(index) else {
        return remaining;
    };
    if tick < rt.slumbering_fortify_until && rt.slumbering_fortified > 0. {
        let saved = rt.slumbering_fortified.min(remaining * 0.5);
        rt.slumbering_fortified -= saved;
        (remaining - saved).max(0.)
    } else {
        remaining
    }
}

pub(super) fn trigger_ironguard_contract_on_kill(
    room: &mut Room<'_>,
    killer_idx: usize,
    victim_idx: usize,
    rules: &PassiveRules,
    events: &mut Vec<Event>,
) {
    let killer = &room.entities[killer_idx];
    let victim = &room.entities[victim_idx];
    if killer.kind != Kind::Hero
        || room.entities.hp(killer_idx) <= 0.
        || victim.team == killer.team
        || !matches!(victim.kind, Kind::Minion | Kind::Neutral)
        || room.entities.hp(victim_idx) > 0.
    {
        return;
    }
    let killer_team = killer.team;
    let killer_id = killer.id;
    let kill_pos = room.entities.position(victim_idx);
    let killer_pos = room.entities.position(killer_idx);
    let holder_idx = room.entities.iter().enumerate().position(|(ei, e)| {
        e.kind == Kind::Hero
            && e.team == killer_team
            && e.id != killer_id
            && room.entities.hp(ei) > 0.
            && e.has_item(BasicItem::IronguardContract)
            && (room.entities.position(ei).dist(kill_pos) <= rules.ironguard_range
                || room.entities.position(ei).dist(killer_pos) <= rules.ironguard_range)
    });
    let Some(hj) = holder_idx else {
        return;
    };
    let holder_id = room.entities[hj].id;
    for recipient_idx in [hj, killer_idx] {
        events.extend(room.restore_energy(recipient_idx, rules.ironguard_energy));
        room.heal_with_kind(
            holder_id,
            recipient_idx,
            rules.ironguard_heal,
            crate::HealKind::Item,
            events,
        );
    }
    if rules.ironguard_gold_share > 0 {
        let cur_gold = room.entities.gold(hj);
        room.entities.set_gold_accounted(
            hj,
            cur_gold + rules.ironguard_gold_share,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        if let Some(seat) = holder_id
            .checked_sub(1)
            .and_then(|s| usize::try_from(s).ok())
            && let Some(score) = room.state.scores.get_mut(seat)
        {
            score.gold_income.lane_proximity_awards += u64::from(rules.ironguard_gold_share);
        }
        events.push(
            ProgressionEvent::GoldAward {
                id: holder_id,
                amount: rules.ironguard_gold_share,
                reward: crate::RewardSource::Bounty,
            }
            .into(),
        );
    }
}

pub(crate) fn advance_passives(room: &mut Room<'_>, events: &mut Vec<Event>) {
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let dt = 1. / TICK_HZ as f32;
    // ARAL 0443 drops up to five Breaking Point or three Dragon's Eye
    // stacks in one update per second. Other modes retain continuous decay.
    let grouped = room.is_aral_lane();
    let decay = |ready: u64, per_second: f32| {
        if tick < ready {
            None
        } else if grouped {
            (tick - ready).is_multiple_of(TICK_HZ).then_some(per_second)
        } else {
            Some(per_second * dt)
        }
    };
    let n = room.entities.len();

    for i in 0..n {
        if grouped && !room.entities.status(i).item_slows.is_empty() {
            room.entities
                .status_mut(i)
                .item_slows
                .retain(|s| s.until > tick);
        }
        if room.entities[i].kind != Kind::Hero && room.entities.item_runtime(i).is_none() {
            continue;
        }

        if room.state.independent_bonesaw_stacks {
            super::bonesaw::expire(room, i, tick, events);
        }

        super::spellfire::advance(room, i, events);

        if room.entities[i].kind != Kind::Hero {
            continue;
        }

        let alive = room.entities.hp(i) > 0. && !room.entities.is_rebooting(i);

        // SeraphicShell (Celestial Shroud) state transitions.
        if room.entities[i].has_item(BasicItem::SeraphicShell) {
            let rt = room.entities.item_runtime_or_insert(i);
            if rt.seraphic_window_until > 0 && tick >= rt.seraphic_window_until {
                rt.seraphic_window_until = 0;
                if !grouped {
                    rt.seraphic_ready = tick + rules.seraphic_cooldown;
                }
            }
            let up = alive && (tick >= rt.seraphic_ready || tick < rt.seraphic_window_until);
            room.entities.status_mut(i).spell_shield_up = up;
        } else {
            room.entities.status_mut(i).spell_shield_up = false;
        }

        // Capacity keeps running during respawn. ARAL Lifespring shares
        // the map's health sample in advance_aral_regen.
        super::vamp::advance(room, i, events);

        if !alive && !grouped {
            continue;
        }

        // Breaking Point decay.
        if room.entities[i].has_item(BasicItem::BreakingPoint) {
            let decay_step = room
                .entities
                .item_runtime(i)
                .filter(|rt| rt.bp_stacks > 0)
                .and_then(|rt| {
                    decay(
                        rt.bp_last_stack_tick + rules.bp_time_to_decay,
                        rules.bp_decay_per_sec,
                    )
                });
            if let Some(inc) = decay_step {
                let (stacks, new_stacks) = {
                    let rt = room.entities.item_runtime_or_insert(i);
                    rt.bp_accum = 0.;
                    rt.bp_decay_accum += inc;
                    let drop = rt.bp_decay_accum.floor() as u8;
                    if drop > 0 {
                        rt.bp_decay_accum -= f32::from(drop);
                        (true, rt.bp_stacks.saturating_sub(drop))
                    } else {
                        (false, rt.bp_stacks)
                    }
                };
                if stacks {
                    adjust_bp_stacks(
                        &mut room.entities,
                        i,
                        new_stacks,
                        rules.bp_wp_per_stack,
                        events,
                    );
                }
            }
        }

        // Dragon's Eye decay.
        if room.entities[i].has_item(BasicItem::DragonsEye) {
            let decay_step = room
                .entities
                .item_runtime(i)
                .filter(|rt| rt.de_stacks > 0)
                .and_then(|rt| {
                    decay(
                        rt.de_last_damage_tick + rules.de_amp_duration,
                        rules.de_falloff_per_sec,
                    )
                });
            if let Some(inc) = decay_step {
                let (drop_now, new_stacks) = {
                    let rt = room.entities.item_runtime_or_insert(i);
                    rt.de_decay_accum += inc;
                    let drop = rt.de_decay_accum.floor() as u8;
                    if drop > 0 {
                        rt.de_decay_accum -= f32::from(drop);
                        (true, rt.de_stacks.saturating_sub(drop))
                    } else {
                        (false, rt.de_stacks)
                    }
                };
                if drop_now {
                    adjust_de_stacks(
                        &mut room.entities,
                        i,
                        new_stacks,
                        rules.de_cp_per_stack,
                        events,
                    );
                }
            }
        }

        if !alive {
            continue;
        }

        // Expire Bonesaw armor shred and emit restoring armor delta.
        let expired_shred = room
            .entities
            .item_runtime(i)
            .filter(|rt| rt.armor_shred_applied != 0. && tick >= rt.armor_shred_until)
            .map(|rt| rt.armor_shred_applied);
        if let Some(applied) = expired_shred {
            let actor_id = room.entities[i].id;
            if let Some(rt) = room.entities.item_runtime_mut(i) {
                rt.armor_shred_applied = 0.;
                rt.armor_shred_stacks = 0;
            }
            events.push(
                CombatEvent::DynamicStatDelta {
                    actor: actor_id,
                    source: actor_id,
                    stat: crate::NativeItemStat::Armor,
                    delta: -applied,
                }
                .into(),
            );
        }

        // Ironguard Contract ambient health & energy regen.
        // On 5v5 Rise, Ironguard HP/energy regen is folded into the 1 Hz pulse
        // so every point is replicated without sub-threshold drops.
        if !room.is_5v5_enabled() && room.entities[i].has_item(BasicItem::IronguardContract) {
            let mut v = room.entities.vitals(i);
            let energy_before = v.energy;
            v.energy = (v.energy + rules.ironguard_energy_regen * dt).min(v.max_energy);
            room.entities.set_vitals_accounted(
                i,
                v,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
            room.credit_5v5_regen(i, 0., v.energy - energy_before);
            if v.hp < v.max_hp {
                room.heal_regeneration(i, rules.ironguard_hp_regen * dt, events);
            }
        }

        // Lifespring (non-stacking across Lifespring, FountainOfRenewal, Pulseweave).
        if room.is_5v5_enabled() {
            room.advance_5v5_lifespring(i, events);
        } else {
            let has_lifespring = !grouped && Lifespring::item(&room.entities[i]).is_some();
            let cur_v = room.entities.vitals(i);
            if has_lifespring && cur_v.hp < cur_v.max_hp {
                let ooc = room.entities.item_runtime(i).is_none_or(|rt| {
                    rt.last_hero_combat_tick
                        .is_none_or(|hit| tick >= hit + rules.lifespring_ooc_ticks)
                });
                if ooc {
                    let missing = (cur_v.max_hp - cur_v.hp).max(0.);
                    let amount = missing * rules.lifespring_heal_pct * dt;
                    if amount > 0. {
                        room.heal_regeneration(i, amount, events);
                    }
                }
            }
        }

        // Pulseweave passive burn & triggered burst detonation.
        if room.entities[i].has_item(BasicItem::Pulseweave) {
            let burst_due = room
                .entities
                .item_runtime(i)
                .and_then(|rt| rt.pulseweave_burst)
                .filter(|b| tick >= b.detonate_tick);
            let bonus_hp = room.entities.bonus_hp(i).max(0.);
            let origin = room.entities.position(i);
            let team = room.entities[i].team;
            let src_id = room.entities[i].id;
            let pierce = room.entities[i].item_stats.shield_pierce;

            if burst_due.is_some() {
                if let Some(rt) = room.entities.item_runtime_mut(i) {
                    rt.pulseweave_burst = None;
                }
                let raw_dmg = rules.pulseweave_damage_base + rules.pulseweave_damage_bhp * bonus_hp;
                let slow_strength =
                    (rules.pulseweave_slow_base + rules.pulseweave_slow_bhp * bonus_hp).min(0.85);
                let mut targets = Vec::new();
                for j in 0..n {
                    let victim = &room.entities[j];
                    // In ARAL 04 #84517..19 the enemy crystal takes 207.5
                    // damage and gets the marker, without movement stats.
                    let crystal = room.is_aral_lane() && victim.kind == Kind::Crystal;
                    if victim.team == team
                        || room.entities.hp(j) <= 0.
                        || !(crystal
                            || matches!(victim.kind, Kind::Hero | Kind::Neutral | Kind::Minion))
                        || origin.dist(room.entities.position(j)) > rules.pulseweave_radius
                    {
                        continue;
                    }
                    let mitigated_dmg =
                        crate::items::shop::mitigated(raw_dmg, victim.stats.shield, pierce);
                    let old_hp = room.entities.hp(j);
                    let effect = if grouped {
                        crate::ImpactEffect::PulseweaveBurst
                    } else {
                        crate::ImpactEffect::Standard
                    };
                    room.hurt_item_with_effect(
                        src_id,
                        team,
                        j,
                        mitigated_dmg,
                        (DamageSchool::Crystal, effect),
                        events,
                    );
                    if room.entities.hp(j) > 0. && (!crystal || room.entities.hp(j) < old_hp) {
                        targets.push(j);
                    }
                }
                for j in targets {
                    room.apply_item_slow(
                        src_id,
                        j,
                        crate::ItemSlow::Pulseweave,
                        slow_strength,
                        events,
                    );
                }
            } else if room.entities.item_runtime(i).is_none_or(|rt| {
                tick >= rt.pulseweave_ready
                    && rt.pulseweave_burst.is_none()
                    && tick >= rt.pulseweave_next_burn_tick
            }) {
                let has_enemy_in_range = (0..room.entities.len()).any(|j| {
                    let e = &room.entities[j];
                    e.team != team
                        && room.entities.hp(j) > 0.
                        && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                        && origin.dist(room.entities.position(j)) <= rules.pulseweave_radius
                });
                if has_enemy_in_range {
                    room.entities
                        .item_runtime_or_insert(i)
                        .pulseweave_next_burn_tick = tick + TICK_HZ;
                    let raw_dps = (rules.pulseweave_damage_base
                        + rules.pulseweave_damage_bhp * bonus_hp)
                        * rules.pulseweave_dps_factor;
                    for j in 0..n {
                        let victim = &room.entities[j];
                        if victim.team == team
                            || room.entities.hp(j) <= 0.
                            || !matches!(victim.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                            || origin.dist(room.entities.position(j)) > rules.pulseweave_radius
                        {
                            continue;
                        }
                        let dmg =
                            crate::items::shop::mitigated(raw_dps, victim.stats.shield, pierce);
                        room.hurt_item(src_id, team, j, dmg, DamageSchool::Crystal, events);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod lifespring_tests {
    use super::*;
    use crate::World;

    fn pulses(events: &[Event]) -> Vec<f32> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Item(ItemEvent::LifespringPulse {
                    actor: 1,
                    amount,
                    during_respawn: true,
                }) => Some(*amount),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn aral_lifespring_ignores_pre_purchase_combat_and_keeps_the_half_second_phase() {
        let mut w = World::new(19, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 50_000);
        w.entities.set_hp(0, 0.);
        w.entities.set_respawn(0, 40 * TICK_HZ);
        w.entities.item_runtime_or_insert(0).last_hero_combat_tick = Some(0);
        w.tick = 3 * TICK_HZ;
        w.purchase(1, BasicItem::Lifespring).unwrap();
        w.entities.set_max_hp(0, 2000.);
        let acquired = w.tick;
        assert_eq!(pulses(&w.step()), [15.]);
        let hit = w.tick + 2;
        w.tick = hit;
        w.entities.item_runtime_or_insert(0).last_hero_combat_tick = Some(hit);
        while w.tick < hit + 5 * TICK_HZ {
            assert!(pulses(&w.step()).is_empty());
        }
        let due = acquired + 1 + 11 * Lifespring::INTERVAL;
        while w.tick < due - 1 {
            assert!(pulses(&w.step()).is_empty());
        }
        assert_eq!(pulses(&w.step()), [15.]);
        assert_eq!(w.entities.hp(0), 0.);
        let replacement = w.purchase(1, BasicItem::FountainOfRenewal).unwrap();
        assert!(
            replacement
                .consumed
                .iter()
                .any(|h| h.kind == BasicItem::Lifespring)
        );
        assert_eq!(pulses(&w.step()).len(), 1);
        let extra = w.purchase(1, BasicItem::Lifespring).unwrap();
        assert!(pulses(&w.step()).is_empty());
        w.tick += Lifespring::INTERVAL - 2;
        assert_eq!(pulses(&w.step()).len(), 1);
        w.sell_item(1, extra.granted.instance).unwrap();
        w.sell_item(1, replacement.granted.instance).unwrap();
        w.tick += Lifespring::INTERVAL - 1;
        assert!(pulses(&w.step()).is_empty());
        assert_eq!(w.entities.hp(0), 0.);
    }
}
