use std::collections::BTreeMap;
use std::num::NonZeroU8;

use halcyon_data::GameData;

use super::{
    ALL_TALENTS, ActiveTalentState, LoadedTalent, LoadedTalentMod, TalentModSpec, TalentRarity,
    TalentSlotScope, TalentSpec, TalentSpecial, TalentStatBonus,
};
use crate::combat::AbilitySlot;

/// Load all talent definitions from `GameData` into deterministic `BTreeMap`.
pub(crate) fn load_talents_from_data(data: &GameData) -> BTreeMap<String, LoadedTalent> {
    let mut out = BTreeMap::new();
    for t in data.combat_content().talents() {
        let mut mods = BTreeMap::new();
        for m in &t.modifiers {
            mods.insert(
                m.label.clone(),
                LoadedTalentMod {
                    label: m.label.clone(),
                    base: m.base,
                    per_level: m.per_level,
                    overdrive: m.overdrive,
                    cp_ratio: m.cp_ratio,
                    wp_ratio: m.wp_ratio,
                    clamp: m.clamp,
                },
            );
        }
        out.insert(
            t.id.clone(),
            LoadedTalent {
                id: t.id.clone(),
                hero: t.hero.clone(),
                mods,
            },
        );
    }
    out
}

/// Resolve compiled `TalentSpec` by exact talent id.
pub(crate) fn find_talent(id: &str) -> Option<&'static TalentSpec> {
    ALL_TALENTS.iter().find(|t| t.id == id)
}

/// Resolve the canonical published talent ID (`Talent_<Hero>_<Name>`) for `(type_id, rarity)`,
/// preferring published talents with an `official_id` in `GameData` before compiled specs.
pub(crate) fn find_hero_talent_by_rarity(
    type_id: u16,
    rarity: TalentRarity,
    data: Option<&GameData>,
) -> Option<&'static str> {
    let matches_hero = |hero_id: &str| {
        data.is_some_and(|d| d.type_id(hero_id) == Some(type_id))
            || crate::heroes::kits::kit_spec_by_hero_id(hero_id)
                .is_some_and(|ks| ks.type_id == type_id)
            || halcyon_data::EntityTemplate::from_raw(type_id)
                .is_some_and(|t| format!("{t:?}").eq_ignore_ascii_case(hero_id))
    };
    let rarity_str = match rarity {
        TalentRarity::Rare => "rare",
        TalentRarity::Epic => "epic",
        TalentRarity::Legendary => "legendary",
        TalentRarity::Generic => return None,
    };
    if let Some(d) = data {
        for talent in d.combat_content().talents() {
            if talent.official_id.is_none() || talent.rarity.as_deref() != Some(rarity_str) {
                continue;
            }
            if let Some(hero) = talent.hero.as_deref()
                && matches_hero(hero)
                && let Some(spec) = find_talent(&talent.id)
            {
                return Some(spec.id);
            }
        }
    }
    ALL_TALENTS.iter().find_map(|spec| {
        if spec.rarity != rarity || spec.id == "Talent_Ringo_AnotherRound" {
            return None;
        }
        let hero_id = spec.hero_id?;
        matches_hero(hero_id).then_some(spec.id)
    })
}

/// Evaluate a modifier label on `talent_id` at `(level, cp, wp)`, preferring `GameData` if loaded.
pub(crate) fn eval_talent_mod(
    talent_id: &str,
    label: &str,
    level: NonZeroU8,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> Option<f32> {
    modifier(talent_id, label, loaded).map(|m| m.value_at(level, cp, wp))
}

fn modifier<'a>(
    talent_id: &str,
    label: &str,
    loaded: Option<&'a BTreeMap<String, LoadedTalent>>,
) -> Option<TalentModSpec<'a>> {
    loaded
        .and_then(|data| data.get(talent_id)?.mods.get(label))
        .map(LoadedTalentMod::as_spec)
        .or_else(|| {
            find_talent(talent_id)?
                .mods
                .iter()
                .find(|m| m.label == label)
                .copied()
        })
}

/// Check whether `talent_id` is eligible for hero (`hero_id`, e.g. `"Amael"`, `"Hero009"`, `"Sayoc"`).
#[allow(dead_code)]
pub(crate) fn talent_matches_hero(
    talent_id: &str,
    hero_id: &str,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> Result<&'static TalentSpec, &'static str> {
    let spec = find_talent(talent_id).ok_or("unknown talent")?;
    if let Some(expected_hero) = spec.hero_id
        && !expected_hero.eq_ignore_ascii_case(hero_id)
    {
        return Err("talent belongs to another hero");
    }
    if spec.hero_id.is_none()
        && let Some(t) = loaded.and_then(|map| map.get(talent_id))
        && let Some(data_hero) = &t.hero
        && !data_hero.eq_ignore_ascii_case(hero_id)
    {
        return Err("talent belongs to another hero");
    }
    Ok(spec)
}

/// Helper checking cooldown modifier multiplier vs flat reduction vs attack CDR.
pub(crate) fn apply_cooldown_modifier(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    base_cd_sec: f32,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    let Some(spec) = find_talent(&talent.id) else {
        return base_cd_sec;
    };
    if !spec.scope.matches(slot) {
        return base_cd_sec;
    }
    // Check explicit cooldown overrides first (e.g. Petal Bouncer = 1.0s override).
    if spec.special == TalentSpecial::PetalFastTrampoline
        && let Some(v) = eval_talent_mod(&talent.id, "COOLDOWN", talent.level, cp, wp, loaded)
    {
        return v.max(0.1);
    }
    if spec.special == TalentSpecial::OzoUltBonusCharge
        && let Some(ct) = eval_talent_mod(&talent.id, "CHARGE_TIME", talent.level, cp, wp, loaded)
    {
        return (base_cd_sec * ct.max(0.1)).max(0.2);
    }
    if spec.special == TalentSpecial::ChurnwalkerTormentCloud
        && let Some(add_sec) = eval_talent_mod(
            &talent.id,
            "B_INCREASED_COOLDOWN",
            talent.level,
            cp,
            wp,
            loaded,
        )
    {
        return (base_cd_sec + add_sec).max(0.5);
    }
    // Skip Saw RoadRage where COOLDOWN_MODIFIER is flat reduction on basic attack, and Magnus C where it's per-hit CDR.
    if matches!(
        spec.special,
        TalentSpecial::SawRoadieGrantsSpinUpAndCdr | TalentSpecial::MagnusHitReducesAllCdr
    ) {
        return base_cd_sec;
    }
    if let Some(m) = eval_talent_mod(
        &talent.id,
        "COOLDOWN_MODIFIER",
        talent.level,
        cp,
        wp,
        loaded,
    ) {
        if m < 0.0 {
            return (base_cd_sec + m).max(0.5);
        }
        return (base_cd_sec * m).max(0.2);
    }
    base_cd_sec
}

/// Returns explicit between-charge cast cooldown override (e.g., Ozo Bangarangarang = 1.0s) if configured.
pub(crate) fn talent_between_charges_override(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> Option<f32> {
    let spec = find_talent(&talent.id)?;
    if !spec.scope.matches(slot) {
        return None;
    }
    eval_talent_mod(
        &talent.id,
        "COOLDOWN_OVERRIDE",
        talent.level,
        cp,
        wp,
        loaded,
    )
    .filter(|v| *v > 0.0)
}

/// Applies talent startup / charge-time / cast-speed modifiers to an ability's windup seconds.
pub(crate) fn talent_startup_seconds(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    base_startup_sec: f32,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    let Some(spec) = find_talent(&talent.id) else {
        return base_startup_sec;
    };
    if !spec.scope.matches(slot) {
        return base_startup_sec;
    }
    match spec.special {
        TalentSpecial::BaronTurboJetsTripleShot => 0.0,
        TalentSpecial::VaryaFastArcBarrier => {
            let m = eval_talent_mod(&talent.id, "CHARGE_TIME", talent.level, cp, wp, loaded)
                .unwrap_or(0.3);
            (base_startup_sec * m).max(0.0)
        }
        TalentSpecial::YatesFastUlt => {
            let m = eval_talent_mod(&talent.id, "CAST_SPEED_MOD", talent.level, cp, wp, loaded)
                .unwrap_or(0.5);
            (base_startup_sec * m).max(0.05)
        }
        TalentSpecial::SkaarfFastFlashFire => (base_startup_sec * 0.45).max(0.05),
        _ => base_startup_sec,
    }
}

/// Resolve one scoped modifier for both stored multipliers and direct
/// damage calculations. Some extracted labels have historical spellings.
pub(crate) fn damage_modifier<'a>(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    loaded: Option<&'a BTreeMap<String, LoadedTalent>>,
) -> Option<TalentModSpec<'a>> {
    let spec = find_talent(&talent.id)?;
    // Legacy talents that already apply their effects in combat.
    if !spec.scope.matches(slot)
        || matches!(
            spec.special,
            TalentSpecial::Modeled(
                halcyon_data::ModeledTalent::MobileBulwark
                    | halcyon_data::ModeledTalent::SpeedLoader
            )
        )
    {
        return None;
    }
    let impact =
        (spec.special == TalentSpecial::CelesteChainSupernova).then_some("IMPACT_DAMAGE_MODIFIER");
    [
        "DAMAGE_MODIFIER",
        "DAMAGE_MODIFER",
        "ABILITY_DAMAGE_MODIFIER",
    ]
    .into_iter()
    .chain(impact)
    .find_map(|label| modifier(&talent.id, label, loaded))
}

pub(crate) fn talent_damage_multiplier(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    damage_modifier(talent, slot, loaded)
        .map_or(1., |rule| rule.value_at(talent.level, cp, wp).max(0.05))
}

/// Helper computing barrier multiplier from an equipped talent.
pub(crate) fn talent_barrier_multiplier(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    let Some(spec) = find_talent(&talent.id) else {
        return 1.0;
    };
    if !spec.scope.matches(slot) && spec.scope != TalentSlotScope::Perk {
        return 1.0;
    }
    eval_talent_mod(&talent.id, "BARRIER_MODIFIER", talent.level, cp, wp, loaded)
        .unwrap_or(1.0)
        .max(0.1)
}

/// Helper computing heal multiplier from an equipped talent.
pub(crate) fn talent_heal_multiplier(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    let Some(spec) = find_talent(&talent.id) else {
        return 1.0;
    };
    if !spec.scope.matches(slot) && spec.scope != TalentSlotScope::Perk {
        return 1.0;
    }
    eval_talent_mod(&talent.id, "HEAL_MODIFIER", talent.level, cp, wp, loaded)
        .or_else(|| eval_talent_mod(&talent.id, "HEAL_MULTIPLIER", talent.level, cp, wp, loaded))
        .or_else(|| eval_talent_mod(&talent.id, "HEALING_MODIFIER", talent.level, cp, wp, loaded))
        .unwrap_or(1.0)
        .max(0.1)
}

/// Helper computing bonus range added to `slot`.
pub(crate) fn talent_bonus_range(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> f32 {
    let Some(spec) = find_talent(&talent.id) else {
        return 0.0;
    };
    if !spec.scope.matches(slot) {
        return 0.0;
    }
    if let Some(less) = eval_talent_mod(&talent.id, "LESS_RANGE", talent.level, cp, wp, loaded) {
        return -less;
    }
    eval_talent_mod(&talent.id, "BONUS_RANGE", talent.level, cp, wp, loaded)
        .or_else(|| eval_talent_mod(&talent.id, "BONUS_SHOT_RANGE", talent.level, cp, wp, loaded))
        .or_else(|| eval_talent_mod(&talent.id, "RANGE", talent.level, cp, wp, loaded))
        .unwrap_or(0.0)
}

/// Helper computing additional charges added to `slot`.
pub(crate) fn talent_bonus_charges(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> u8 {
    let Some(spec) = find_talent(&talent.id) else {
        return 0;
    };
    if !spec.scope.matches(slot) {
        return 0;
    }
    let val = eval_talent_mod(&talent.id, "CHARGES", talent.level, cp, wp, loaded)
        .or_else(|| {
            eval_talent_mod(
                &talent.id,
                "ADDITIONAL_CHARGES",
                talent.level,
                cp,
                wp,
                loaded,
            )
        })
        .unwrap_or(0.0);
    val.max(0.0).round() as u8
}

/// Helper computing additional charges granted when `slot` is overdriven (rank >= 5).
pub(crate) fn talent_overdrive_bonus_charges(
    talent: &ActiveTalentState,
    slot: AbilitySlot,
    rank: u8,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> u8 {
    if rank < 5 {
        return 0;
    }
    let Some(spec) = find_talent(&talent.id) else {
        return 0;
    };
    if !spec.scope.matches(slot) {
        return 0;
    }
    eval_talent_mod(
        &talent.id,
        "CHARGES_FROM_OVERDRIVE",
        talent.level,
        cp,
        wp,
        loaded,
    )
    .unwrap_or(0.0)
    .max(0.0)
    .round() as u8
}

/// Compute aggregate passive stat adjustments from an equipped talent.
pub(crate) fn talent_passive_stats(
    talent: &ActiveTalentState,
    cp: f32,
    wp: f32,
    loaded: Option<&BTreeMap<String, LoadedTalent>>,
) -> TalentStatBonus {
    let mut b = TalentStatBonus::default();
    let Some(spec) = find_talent(&talent.id) else {
        return b;
    };
    let lvl = f32::from(talent.level.get().saturating_sub(1));
    match spec.special {
        TalentSpecial::BonusAttackRange => b.attack_range += 0.5 + 0.05 * lvl,
        TalentSpecial::BonusAttackSpeed => b.attack_speed += 0.1 + 0.02 * lvl,
        TalentSpecial::BonusAttackSpeedCooldown => {
            b.attack_speed += 0.075 + 0.015 * lvl;
            b.cooldown_accel += 0.075 + 0.015 * lvl;
        }
        TalentSpecial::BonusCooldown => b.cooldown_accel += 0.1 + 0.02 * lvl,
        TalentSpecial::BonusCritChance => b.crit_chance += 0.1 + 0.02 * lvl,
        TalentSpecial::BonusCritChanceDamage => {
            b.crit_chance += 0.075 + 0.015 * lvl;
            b.crit_damage += 0.1 + 0.02 * lvl;
        }
        TalentSpecial::BonusCritDamage => b.crit_damage += 0.15 + 0.03 * lvl,
        TalentSpecial::BonusCrystal => b.crystal_flat += 15.0 + 3.0 * lvl,
        TalentSpecial::BonusCrystalPierce => b.shield_pierce += 0.08 + 0.02 * lvl,
        TalentSpecial::BonusCrystalVamp => b.lifesteal += 0.08 + 0.015 * lvl,
        TalentSpecial::BonusDamageAttackSpeed => {
            b.weapon_pct += 0.05 + 0.01 * lvl;
            b.crystal_pct += 0.05 + 0.01 * lvl;
            b.attack_speed += 0.05 + 0.01 * lvl;
        }
        TalentSpecial::BonusDefense => {
            b.armor_flat += 10.0 + 3.0 * lvl;
            b.shield_flat += 10.0 + 3.0 * lvl;
        }
        TalentSpecial::BonusMovementSpeed => b.move_speed_flat += 0.25 + 0.05 * lvl,
        TalentSpecial::BonusRegen => b.hp_regen_per_sec += 5.0 + 1.5 * lvl,
        TalentSpecial::BonusWeapon => b.weapon_flat += 10.0 + 2.5 * lvl,
        TalentSpecial::BonusWeaponPierce => b.armor_pierce += 0.08 + 0.02 * lvl,
        TalentSpecial::BonusWeaponVamp => b.lifesteal += 0.08 + 0.015 * lvl,
        TalentSpecial::SawPiercingBasics => {
            let bonus_r = eval_talent_mod(&talent.id, "BONUS_RANGE", talent.level, cp, wp, loaded)
                .unwrap_or(0.5);
            b.attack_range += bonus_r;
        }
        // Exhaustively enumerated variants handled by modifier table below or runtime ability/combat hooks:
        TalentSpecial::None
        | TalentSpecial::Modeled(_)
        | TalentSpecial::AdagioGiftFortified
        | TalentSpecial::AdagioHealingVerseAllies
        | TalentSpecial::AlphaAccelerationMoveSpeed
        | TalentSpecial::AlphaPrimeTimeFortified
        | TalentSpecial::AnkaRefreshAllOnKill
        | TalentSpecial::ArdanFullSelfVanguard
        | TalentSpecial::ArdanKnockoutPush
        | TalentSpecial::BaptisteArmyDualWave
        | TalentSpecial::BaptisteReaperOverflowSouls
        | TalentSpecial::BaronTurboJetsTripleShot
        | TalentSpecial::BlackfeatherPointGuardAllies
        | TalentSpecial::CaineDoubleBullets
        | TalentSpecial::CaineOnceMoreInvuln
        | TalentSpecial::CaineHigherExecuteNoRefresh
        | TalentSpecial::CatherineAdvancingGuardPower
        | TalentSpecial::CatherineQuickPursuitCdr
        | TalentSpecial::CatherineShockwaveKnockbackStun
        | TalentSpecial::CelesteFourCollapses
        | TalentSpecial::CelesteChainSupernova
        | TalentSpecial::CelesteYoungStarDoT
        | TalentSpecial::ChurnwalkerHealShareTrade
        | TalentSpecial::ChurnwalkerTormentCloud
        | TalentSpecial::ChurnwalkerGrapplePull
        | TalentSpecial::FlickerDustRootAndSpeed
        | TalentSpecial::FlickerStealthRegen
        | TalentSpecial::FortressWolvesCritChance
        | TalentSpecial::FortressSpawnWolvesOnAb
        | TalentSpecial::GlaiveBloodsongStun
        | TalentSpecial::GlaiveTwistedDash
        | TalentSpecial::GlaiveAfterburnPuntStun
        | TalentSpecial::GraceUnitedFrontSelfHeal
        | TalentSpecial::GrumpjawEatMultiple
        | TalentSpecial::GrumpjawGrumpyPathDamage
        | TalentSpecial::GrumpjawHangryLifesteal
        | TalentSpecial::GwenThreeCards
        | TalentSpecial::IdrisTripleChakram
        | TalentSpecial::IdrisBothPaths
        | TalentSpecial::IdrisShimmerHeal
        | TalentSpecial::InaraDanceHealAllies
        | TalentSpecial::InaraInvulnOnDash
        | TalentSpecial::IshtarKillStackDefenses
        | TalentSpecial::IshtarWhirlRoot
        | TalentSpecial::IshtarBladeAttackSpeedStacks
        | TalentSpecial::JouleLeapResetNoStun
        | TalentSpecial::JouleThunderSpeed
        | TalentSpecial::KarasTwisterHeal
        | TalentSpecial::KarasDoubleGust
        | TalentSpecial::KarasDevilsDustAoE
        | TalentSpecial::KenseiMaxStacksOnHit
        | TalentSpecial::KenseiEmpoweredInvuln
        | TalentSpecial::KenseiResetOnUltHit
        | TalentSpecial::KestrelCamoRefillsGlimmershot
        | TalentSpecial::KestrelDoubleArrow
        | TalentSpecial::KestrelUltPierces
        | TalentSpecial::KineticTripleBurstA
        | TalentSpecial::KineticHitAReducesB
        | TalentSpecial::KoshkaAttacksReduceCdr
        | TalentSpecial::KoshkaUltAoEStun
        | TalentSpecial::KrulUltMaxWeakness
        | TalentSpecial::KrulSmiteHealsAllies
        | TalentSpecial::LanceWallGrantsAllyBarrier
        | TalentSpecial::LanceRollDamagesPath
        | TalentSpecial::LanceBasicReducesAC
        | TalentSpecial::LeoTurboMoveSpeed
        | TalentSpecial::LeoCycloneTaunt
        | TalentSpecial::LeoUltEmpowersBoth
        | TalentSpecial::LorelaiStunExtended
        | TalentSpecial::LorelaiUltInvulnerability
        | TalentSpecial::LyraTwinMissilesNoSlow
        | TalentSpecial::LyraGythianWardCleanseBarrier
        | TalentSpecial::MagnusMarkReveals
        | TalentSpecial::MagnusMarkNotConsumed
        | TalentSpecial::MagnusHitReducesAllCdr
        | TalentSpecial::MaleneShadowBExplosion
        | TalentSpecial::MaleneShadowAFear
        | TalentSpecial::MaleneLightBAllyBarrierBoom
        | TalentSpecial::MihoTrueBurstNoUnguarded
        | TalentSpecial::MihoUltHealsAllies
        | TalentSpecial::OzoUltBonusCharge
        | TalentSpecial::OzoCircusHealsAllies
        | TalentSpecial::OzoThirdBounceReset
        | TalentSpecial::PetalFastTrampoline
        | TalentSpecial::PetalUltKnockback
        | TalentSpecial::PetalSeedHeavyNoKnockback
        | TalentSpecial::PhinnBResetsAAndHalfCost
        | TalentSpecial::PhinnBGrantsSpeed
        | TalentSpecial::PhinnRapidRegen
        | TalentSpecial::ReimSpirePathDamage
        | TalentSpecial::ReimLongFortified
        | TalentSpecial::ReimChillBarrierSlowImmune
        | TalentSpecial::RezaDashBarrier
        | TalentSpecial::RezaDashAppliesFirestarter
        | TalentSpecial::RezaUltAttackSpeedDuration
        | TalentSpecial::RingoAnotherRoundKillReset
        | TalentSpecial::RingoSplitShotB
        | TalentSpecial::RingoSpikedBrewBounce
        | TalentSpecial::RonaWhirlwindMoveSpeed
        | TalentSpecial::RonaAttacksReduceA
        | TalentSpecial::RonaMaxBloodrage
        | TalentSpecial::SawRoadieGrantsSpinUpAndCdr
        | TalentSpecial::SawSpinUpSpeedNotSlow
        | TalentSpecial::SamuelFrequentPerk
        | TalentSpecial::SamuelSleepNeverWakes
        | TalentSpecial::SamuelSlowingDriftingDark
        | TalentSpecial::SanfengReverseFling
        | TalentSpecial::SanfengDivineFistSlow
        | TalentSpecial::SanfengCounterRefreshesA
        | TalentSpecial::SilvernailExtraBoltAndCRange
        | TalentSpecial::SilvernailThreeFlasks
        | TalentSpecial::SilvernailTripwireTriangle
        | TalentSpecial::SkaarfSpitfireDropsGoop
        | TalentSpecial::SkaarfSplitfireThreeCones
        | TalentSpecial::SkaarfFastFlashFire
        | TalentSpecial::SkyeSuriGrantsSpeed
        | TalentSpecial::SkyePiercingBarrage
        | TalentSpecial::TakaKakuHealInvuln
        | TalentSpecial::TakaUltChainsTargets
        | TalentSpecial::TonyJawbreakerAoE
        | TalentSpecial::TonyImmuneToTaunted
        | TalentSpecial::TonyPerkAspdBarrier
        | TalentSpecial::VaryaSpearStuns
        | TalentSpecial::VaryaFastArcBarrier
        | TalentSpecial::VaryaExtraGlobalStrikes
        | TalentSpecial::ViolaDoubleHarmonyStacks
        | TalentSpecial::ViolaBalladAmpAndDr
        | TalentSpecial::ViolaChordChargesAndUltReset
        | TalentSpecial::VoxExtraBounce
        | TalentSpecial::VoxBasicAttackBarrier
        | TalentSpecial::WarhawkGrenadeHealsAllies
        | TalentSpecial::WarhawkRocketMoreKnockback
        | TalentSpecial::WarhawkFiveBarrageMissiles
        | TalentSpecial::YatesFlailHeavyThirdHit
        | TalentSpecial::YatesFastUlt
        | TalentSpecial::YlvaThreeBindingMines
        | TalentSpecial::YlvaDropMineOnB => {}
    }

    for m in spec.mods {
        let v = eval_talent_mod(&talent.id, m.label, talent.level, cp, wp, loaded)
            .unwrap_or_else(|| m.value_at(talent.level, cp, wp));
        match m.label {
            "PASSIVE_WEAPON_POWER" | "PASSIVE_WEAPON" => b.weapon_pct += v,
            "PASSIVE_CRYSTAL_POWER" | "PASSIVE_CRYSTAL" | "BONUS_CRYSTAL_POWER" => {
                b.crystal_pct += v;
            }
            "PASSIVE_ATTACK_SPEED" | "ATTACK_SPEED_BONUS" => b.attack_speed += v,
            "PASSIVE_ARMOR" => b.armor_pct += v,
            "PASSIVE_SHIELD" => b.shield_pct += v,
            "PASSIVE_MOVEMENT" => b.move_speed_pct += v,
            "PASSIVE_BONUS_ATTACK_RANGE" => b.attack_range += v,
            "PASSIVE_CRITICAL_DAMAGE" => b.crit_damage += v,
            "BONUS_ALT_ENERGY" => b.max_resource_bonus += v,
            _ => {}
        }
    }
    b
}

#[cfg(test)]
fn runtime_talent_sources() -> impl Iterator<Item = &'static str> {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::LazyLock,
    };

    fn modules(root: &Path, paths: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if matches!(name, "tests" | "event_inventory" | "effects_replay")
                || name.ends_with("_tests")
            {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                modules(&path, paths);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                paths.push(path);
            }
        }
    }

    static SOURCES: LazyLock<Vec<String>> = LazyLock::new(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut paths = vec![src.join("heroes/talents/runtime.rs")];
        for module in ["heroes/kits", "heroes/engine", "heroes/native", "combat"] {
            modules(&src.join(module), &mut paths);
        }
        paths.sort_unstable();
        paths
            .into_iter()
            .map(|path| production_items(&fs::read_to_string(path).unwrap()))
            .collect()
    });
    SOURCES.iter().map(String::as_str)
}

/// This test-only source audit follows rustfmt item boundaries. Exclude
/// one test module, method or import at a time. A mid-file test must
/// neither satisfy the audit nor hide subsequent gameplay rules.
#[cfg(test)]
fn production_items(source: &str) -> String {
    let mut out = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "#[cfg(test)]" {
            let indent = &line[..line.len() - line.trim_start().len()];
            for inner in &mut lines {
                let Some(item) = inner.strip_prefix(indent) else {
                    continue;
                };
                if item == "}" || (!item.starts_with(' ') && item.ends_with(';')) {
                    break;
                }
            }
        } else if !line.trim_start().starts_with("//") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Static reference check. The per-kit outcome tests exercise the rule.
#[cfg(test)]
pub(crate) fn talent_special_is_wired(sp: TalentSpecial) -> bool {
    if sp == TalentSpecial::None {
        return true;
    }
    if let TalentSpecial::Modeled(rule) = sp {
        return find_talent(rule.as_str()).is_some_and(|s| s.special == sp)
            && halcyon_data::ModeledTalent::parse(rule.as_str()) == Some(rule);
    }
    let needle = format!("TalentSpecial::{sp:?}");
    for src in runtime_talent_sources() {
        let bytes = src.as_bytes();
        let mut search_from = 0usize;
        while let Some(rel) = src[search_from..].find(&needle) {
            let start = search_from + rel;
            let end = start + needle.len();
            search_from = end;
            // Reject prefix matches (e.g. `BonusAttackSpeed` inside `BonusAttackSpeedCooldown`).
            if end < bytes.len() && is_ident_byte(bytes[end]) {
                continue;
            }
            let prefix = src[src.floor_char_boundary(start.saturating_sub(32))..start].trim_end();
            if prefix.ends_with("==") || prefix.ends_with("!=") || prefix.contains("matches!(") {
                return true;
            }
            let tail = &src[end..];
            let tail_trim = tail.trim_start();
            if tail_trim.starts_with("==") || tail_trim.starts_with("!=") {
                return true;
            }
            if let Some(arrow_pos) = tail.find("=>") {
                let arm_body = tail[arrow_pos + 2..].trim_start();
                if !arm_body.starts_with("{}") {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod sprint8_talent_audit_tests {
    use super::*;
    use crate::{AbilitySlot, CastTarget, Command, Position, TICK_HZ, World};
    use halcyon_data::GameData;
    use std::collections::BTreeSet;

    #[test]
    fn audit_visits_rules_after_private_tests() {
        let source = "before\n#[cfg(test)]\nmod samples;\nafter\nimpl S {\n    #[cfg(test)]\n    fn helper() {\n        ignored();\n    }\n    fn live() {}\n}\n#[cfg(test)]\nmod tests {\n    fn ignored() {}\n}\nlast";
        assert_eq!(
            production_items(source),
            "before\nafter\nimpl S {\n    fn live() {}\n}\nlast\n"
        );
    }

    #[test]
    fn sprint8_all_catalog_talent_labels_and_specials_are_really_wired() {
        let mut all_labels = BTreeSet::new();
        let mut dead_labels = Vec::new();
        let mut dead_specials = Vec::new();

        for spec in ALL_TALENTS {
            if !talent_special_is_wired(spec.special) {
                dead_specials.push((spec.id, spec.special));
            }
            for m in spec.mods {
                if !all_labels.insert(m.label) {
                    continue;
                }
                let quoted = format!("\"{}\"", m.label);
                let used = runtime_talent_sources().any(|src| src.contains(&quoted));
                if !used {
                    dead_labels.push((m.label, spec.id));
                }
            }
        }
        assert!(
            dead_specials.is_empty(),
            "unwired TalentSpecial variants with no real execution branch: {dead_specials:?}"
        );
        assert!(
            dead_labels.is_empty(),
            "dead catalog TalentModSpec labels never read by runtime code: {dead_labels:?}"
        );
        assert!(
            all_labels.len() >= 133,
            "expected >= 133 unique catalog labels, got {}",
            all_labels.len()
        );
    }

    #[test]
    fn equipped_talents_modify_gameplay() {
        let data = GameData::builtin();

        // 1. Talent_Rona_MOARRage (`RonaMaxBloodrage`): faster Bloodrage gain (+10 vs +8 per AA).
        let run_rona_rage = |equip: bool| {
            let mut w = World::from_data(801, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, "Hero016", data).unwrap();
            w.select_hero(1, "Phinn", data).unwrap();
            w.use_blitz().unwrap();
            w.install_map_data(data).unwrap();
            w.enable_builtin_hero_kits();
            if equip {
                w.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot0, 5, Some(data))
                    .unwrap();
            }
            w.tick = 25 * TICK_HZ;
            w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 1.5, y: 0.0 });
            let mut ev = Vec::new();
            w.kit_on_basic_attack(0, 1, 80.0, false, &mut ev);
            w.entities.hero_kit(0).map_or(0.0, |k| k.resource)
        };
        assert!(
            run_rona_rage(true) > run_rona_rage(false) + 1.5,
            "RonaMaxBloodrage must increase Bloodrage generation per basic attack"
        );

        // 2. Talent_Blackfeather_Elusiveness (`FOCUS_MODIFIER = 0.05` on C).
        let run_bf_c_cost = |equip: bool| {
            let mut w = World::from_data(802, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, "Blackfeather", data).unwrap();
            w.use_blitz().unwrap();
            w.install_map_data(data).unwrap();
            w.enable_builtin_hero_kits();
            if equip {
                w.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot2, 1, Some(data))
                    .unwrap();
            }
            w.entities.set_ability_ranks(0, [1, 1, 1]);
            w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
            w.kit_castable(
                0,
                AbilitySlot::C,
                CastTarget::Point(Position { x: 5.0, y: 0.0 }),
            )
            .unwrap()
            .cost
        };
        assert!(
            run_bf_c_cost(true) < run_bf_c_cost(false) * 0.2,
            "Blackfeather Elusiveness FOCUS_MODIFIER must reduce C Focus cost"
        );

        // 3. Talent_Grace_DoubleBenediction (`CHARGES_FROM_OVERDRIVE` at rank 5 + `DAMAGE_REDUCTION_MODIFIER`).
        let mut wg = World::from_data(803, 6, data).unwrap();
        wg.use_six_human_roster().unwrap();
        wg.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        wg.select_hero(0, "Grace", data).unwrap();
        wg.use_blitz().unwrap();
        wg.install_map_data(data).unwrap();
        wg.enable_builtin_hero_kits();
        wg.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot1, 5, Some(data))
            .unwrap();
        wg.entities.set_ability_ranks(0, [4, 1, 1]);
        let charges_r4 = wg.kit_max_charges(0, AbilitySlot::A);
        wg.entities.set_ability_ranks(0, [5, 1, 1]);
        let charges_r5 = wg.kit_max_charges(0, AbilitySlot::A);
        assert_eq!(
            charges_r5,
            charges_r4 + 1,
            "Grace DoubleBenediction CHARGES_FROM_OVERDRIVE must grant +1 charge at rank 5"
        );

        // 4. Talent_Ishtar_TalentA (`ARMOR_PER_STACK`, `SHIELD_PER_STACK`, `LIFESTEAL_PER_STACK`).
        let mut wi = World::from_data(804, 6, data).unwrap();
        wi.use_six_human_roster().unwrap();
        wi.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        wi.select_hero(0, "Ishtar", data).unwrap();
        wi.use_blitz().unwrap();
        wi.install_map_data(data).unwrap();
        wi.enable_builtin_hero_kits();
        wi.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot0, 5, Some(data))
            .unwrap();
        let before = wi.kit_bonus_stats(0);
        let until = wi.tick + 1000;
        wi.entities.hero_kit_or_insert(0).marks.insert(
            crate::heroes::engine::marks::ISHTAR_INDOMITABLE,
            crate::heroes::engine::MarkInstance {
                stacks: 3,
                until,
                source_id: 1,
            },
        );
        let after = wi.kit_bonus_stats(0);
        assert!(after.armor_flat >= before.armor_flat + 40.0);
        assert!(after.shield_flat >= before.shield_flat + 40.0);
        assert!(after.lifesteal >= before.lifesteal + 0.14);

        // 5. Talent_Baron_EndlessMortars (`SPEED = 0.25` speeds up Baron A mortar impact).
        let run_baron_a_delay = |equip: bool| {
            let mut wb = World::from_data(805, 6, data).unwrap();
            wb.use_six_human_roster().unwrap();
            wb.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            wb.select_hero(0, "Baron", data).unwrap();
            wb.use_blitz().unwrap();
            wb.install_map_data(data).unwrap();
            wb.enable_builtin_hero_kits();
            if equip {
                wb.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot1, 5, Some(data))
                    .unwrap();
            }
            wb.tick = 25 * TICK_HZ;
            wb.entities.set_ability_ranks(0, [1, 1, 1]);
            wb.entities.set_energy(0, 500.0);
            wb.entities.set_position(0, Position { x: 0.0, y: 0.0 });
            wb.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 4.0, y: 0.0 }),
                },
            )
            .unwrap();
            for step_i in 1..=40u64 {
                let evs = wb.step();
                if evs.iter().any(|e| {
                    matches!(
                        e,
                        crate::Event::Combat(crate::CombatEvent::ProjectileEnded { source: 1, .. })
                    )
                }) {
                    return step_i;
                }
            }
            999
        };
        assert!(
            run_baron_a_delay(true) < run_baron_a_delay(false),
            "Baron EndlessMortars SPEED must reduce mortar travel time"
        );
    }
}
