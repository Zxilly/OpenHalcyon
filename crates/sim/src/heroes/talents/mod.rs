//! Runtime evaluation, validation, and combat effects for all 189 Vainglory talents.

use std::collections::BTreeMap;
use std::num::NonZeroU8;

use serde::Serialize;

use crate::combat::AbilitySlot;

/// Which ability slot(s) a talent's numerical modifiers target.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalentSlotScope {
    None,
    SlotA,
    SlotB,
    SlotC,
    SlotAB,
    SlotBC,
    SlotAC,
    AllAbilities,
    Perk,
}

impl TalentSlotScope {
    pub(crate) const fn matches(self, slot: AbilitySlot) -> bool {
        matches!(
            (self, slot),
            (Self::SlotA, AbilitySlot::A)
                | (Self::SlotB, AbilitySlot::B)
                | (Self::SlotC, AbilitySlot::C)
                | (Self::SlotAB, AbilitySlot::A | AbilitySlot::B)
                | (Self::SlotBC, AbilitySlot::B | AbilitySlot::C)
                | (Self::SlotAC, AbilitySlot::A | AbilitySlot::C)
                | (Self::AllAbilities, _)
        )
    }
}

/// Rarity classification matching `talents_full.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalentRarity {
    Rare,
    Epic,
    Legendary,
    Generic,
}

/// A borrowed rule from either the catalog or loaded game data.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TalentModSpec<'a> {
    pub label: &'a str,
    pub base: f32,
    pub per_level: f32,
    pub cp_ratio: f32,
    pub wp_ratio: f32,
    pub clamp: f32,
}

impl<'a> TalentModSpec<'a> {
    pub(crate) const fn new(
        label: &'a str,
        base: f32,
        per_level: f32,
        cp_ratio: f32,
        wp_ratio: f32,
        clamp: f32,
    ) -> Self {
        Self {
            label,
            base,
            per_level,
            cp_ratio,
            wp_ratio,
            clamp,
        }
    }

    fn bounded(self, raw: f64) -> f64 {
        if self.clamp <= 0. {
            raw
        } else if self.per_level < 0. || self.clamp < self.base {
            raw.max(f64::from(self.clamp))
        } else {
            raw.min(f64::from(self.clamp))
        }
    }

    pub(crate) fn value_at(self, level: NonZeroU8, cp: f32, wp: f32) -> f32 {
        let lvl = f32::from(level.get() - 1);
        let raw = self.base + lvl * self.per_level + self.cp_ratio * cp + self.wp_ratio * wp;
        self.bounded(f64::from(raw)) as f32
    }

    /// When a modifier is part of the damage expression, round the product
    /// once. ARAL 02 #7799 and #27143 distinguish this from multiplying
    /// by a stored f32 coefficient at the same talent level.
    pub(crate) fn scale_damage(self, level: NonZeroU8, cp: f32, wp: f32, damage: f32) -> f32 {
        let raw = f64::from(self.base)
            + f64::from(level.get() - 1) * f64::from(self.per_level)
            + f64::from(cp) * f64::from(self.cp_ratio)
            + f64::from(wp) * f64::from(self.wp_ratio);
        (f64::from(damage) * self.bounded(raw).max(0.05)) as f32
    }
}

/// Behavioral rules beyond simple scalar multipliers for specific talents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalentSpecial {
    None,
    /// Legacy modeled talents handled directly by dedicated combat modules.
    Modeled(halcyon_data::ModeledTalent),
    /// Generic 17 ARAL bonus stat talents (`Talent_Bonus*`).
    BonusAttackRange,
    BonusAttackSpeed,
    BonusAttackSpeedCooldown,
    BonusCooldown,
    BonusCritChance,
    BonusCritChanceDamage,
    BonusCritDamage,
    BonusCrystal,
    BonusCrystalPierce,
    BonusCrystalVamp,
    BonusDamageAttackSpeed,
    BonusDefense,
    BonusMovementSpeed,
    BonusRegen,
    BonusWeapon,
    BonusWeaponPierce,
    BonusWeaponVamp,
    /// Hero-specific special behaviors across all 61 heroes:
    AdagioGiftFortified,
    AdagioHealingVerseAllies,
    AlphaAccelerationMoveSpeed,
    AlphaPrimeTimeFortified,
    AnkaRefreshAllOnKill,
    ArdanFullSelfVanguard,
    ArdanKnockoutPush,
    BaptisteArmyDualWave,
    BaptisteReaperOverflowSouls,
    BaronTurboJetsTripleShot,
    BlackfeatherPointGuardAllies,
    CaineDoubleBullets,
    CaineOnceMoreInvuln,
    CaineHigherExecuteNoRefresh,
    CatherineAdvancingGuardPower,
    CatherineQuickPursuitCdr,
    CatherineShockwaveKnockbackStun,
    CelesteFourCollapses,
    CelesteChainSupernova,
    CelesteYoungStarDoT,
    ChurnwalkerHealShareTrade,
    ChurnwalkerTormentCloud,
    ChurnwalkerGrapplePull,
    FlickerDustRootAndSpeed,
    FlickerStealthRegen,
    FortressWolvesCritChance,
    FortressSpawnWolvesOnAb,
    GlaiveBloodsongStun,
    GlaiveTwistedDash,
    GlaiveAfterburnPuntStun,
    GraceUnitedFrontSelfHeal,
    GrumpjawEatMultiple,
    GrumpjawGrumpyPathDamage,
    GrumpjawHangryLifesteal,
    GwenThreeCards,
    IdrisTripleChakram,
    IdrisBothPaths,
    IdrisShimmerHeal,
    InaraDanceHealAllies,
    InaraInvulnOnDash,
    IshtarKillStackDefenses,
    IshtarWhirlRoot,
    IshtarBladeAttackSpeedStacks,
    JouleLeapResetNoStun,
    JouleThunderSpeed,
    KarasTwisterHeal,
    KarasDoubleGust,
    KarasDevilsDustAoE,
    KenseiMaxStacksOnHit,
    KenseiEmpoweredInvuln,
    KenseiResetOnUltHit,
    KestrelCamoRefillsGlimmershot,
    KestrelDoubleArrow,
    KestrelUltPierces,
    KineticTripleBurstA,
    KineticHitAReducesB,
    KoshkaAttacksReduceCdr,
    KoshkaUltAoEStun,
    KrulUltMaxWeakness,
    KrulSmiteHealsAllies,
    LanceWallGrantsAllyBarrier,
    LanceRollDamagesPath,
    LanceBasicReducesAC,
    LeoTurboMoveSpeed,
    LeoCycloneTaunt,
    LeoUltEmpowersBoth,
    LorelaiStunExtended,
    LorelaiUltInvulnerability,
    LyraTwinMissilesNoSlow,
    LyraGythianWardCleanseBarrier,
    MagnusMarkReveals,
    MagnusMarkNotConsumed,
    MagnusHitReducesAllCdr,
    MaleneShadowBExplosion,
    MaleneShadowAFear,
    MaleneLightBAllyBarrierBoom,
    MihoTrueBurstNoUnguarded,
    MihoUltHealsAllies,
    OzoUltBonusCharge,
    OzoCircusHealsAllies,
    OzoThirdBounceReset,
    PetalFastTrampoline,
    PetalUltKnockback,
    PetalSeedHeavyNoKnockback,
    PhinnBResetsAAndHalfCost,
    PhinnBGrantsSpeed,
    PhinnRapidRegen,
    ReimSpirePathDamage,
    ReimLongFortified,
    ReimChillBarrierSlowImmune,
    RezaDashBarrier,
    RezaDashAppliesFirestarter,
    RezaUltAttackSpeedDuration,
    RingoAnotherRoundKillReset,
    RingoSplitShotB,
    RingoSpikedBrewBounce,
    RonaWhirlwindMoveSpeed,
    RonaAttacksReduceA,
    RonaMaxBloodrage,
    SawPiercingBasics,
    SawRoadieGrantsSpinUpAndCdr,
    SawSpinUpSpeedNotSlow,
    SamuelFrequentPerk,
    SamuelSleepNeverWakes,
    SamuelSlowingDriftingDark,
    SanfengReverseFling,
    SanfengDivineFistSlow,
    SanfengCounterRefreshesA,
    SilvernailExtraBoltAndCRange,
    SilvernailThreeFlasks,
    SilvernailTripwireTriangle,
    SkaarfSpitfireDropsGoop,
    SkaarfSplitfireThreeCones,
    SkaarfFastFlashFire,
    SkyeSuriGrantsSpeed,
    SkyePiercingBarrage,
    TakaKakuHealInvuln,
    TakaUltChainsTargets,
    TonyJawbreakerAoE,
    TonyImmuneToTaunted,
    TonyPerkAspdBarrier,
    VaryaSpearStuns,
    VaryaFastArcBarrier,
    VaryaExtraGlobalStrikes,
    ViolaDoubleHarmonyStacks,
    ViolaBalladAmpAndDr,
    ViolaChordChargesAndUltReset,
    VoxExtraBounce,
    VoxBasicAttackBarrier,
    WarhawkGrenadeHealsAllies,
    WarhawkRocketMoreKnockback,
    WarhawkFiveBarrageMissiles,
    YatesFlailHeavyThirdHit,
    YatesFastUlt,
    YlvaThreeBindingMines,
    YlvaDropMineOnB,
}

/// Complete compile-time specification for one talent.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TalentSpec {
    pub id: &'static str,
    /// `hero_id` from `talents_full.json` (`None` only for generic `Talent_Bonus*`; `Talent_Ringo_AnotherRound` restricts to Ringo `"Ringo"`).
    pub hero_id: Option<&'static str>,
    pub rarity: TalentRarity,
    pub scope: TalentSlotScope,
    pub mods: &'static [TalentModSpec<'static>],
    pub special: TalentSpecial,
}

/// Loaded formula for one modifier from `GameData` (`talents_full.json`), serialized deterministically.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct LoadedTalentMod {
    pub label: String,
    pub base: f32,
    pub per_level: f32,
    pub overdrive: f32,
    pub cp_ratio: f32,
    pub wp_ratio: f32,
    pub clamp: f32,
}

impl LoadedTalentMod {
    fn as_spec(&self) -> TalentModSpec<'_> {
        TalentModSpec::new(
            &self.label,
            self.base,
            self.per_level,
            self.cp_ratio,
            self.wp_ratio,
            self.clamp,
        )
    }
}

/// Loaded talent record from `GameData`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct LoadedTalent {
    pub id: String,
    pub hero: Option<String>,
    pub mods: BTreeMap<String, LoadedTalentMod>,
}

/// Serialized equipped-talent state stored inside `HeroKitState`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct ActiveTalentState {
    pub id: String,
    pub level: NonZeroU8,
}

/// Net stat adjustments contributed by an equipped talent at a given level.
#[derive(Clone, Copy, Debug, Default)]
pub struct TalentStatBonus {
    pub weapon_pct: f32,
    pub weapon_flat: f32,
    pub crystal_pct: f32,
    pub crystal_flat: f32,
    pub attack_speed: f32,
    pub armor_pct: f32,
    pub armor_flat: f32,
    pub shield_pct: f32,
    pub shield_flat: f32,
    pub move_speed_flat: f32,
    pub move_speed_pct: f32,
    pub attack_range: f32,
    pub crit_chance: f32,
    pub crit_damage: f32,
    pub cooldown_accel: f32,
    pub armor_pierce: f32,
    pub shield_pierce: f32,
    pub lifesteal: f32,
    pub hp_regen_per_sec: f32,
    pub max_resource_bonus: f32,
}

pub(crate) mod catalog;
pub(crate) mod runtime;

pub(crate) use catalog::ALL_TALENTS;
pub(crate) use runtime::*;
