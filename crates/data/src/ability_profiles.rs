//! Shared hero ability slot descriptors, `abilities.json` hydration, and CFF0 PFX selection.
//!
//! Eliminates duplicated per-hero slot metadata, cooldown curves, projectile/zone/motion/buff
//! descriptors, and PFX asset lookups between `halcyon-sim` (`heroes/kits`) and
//! `halcyon-game` (`abilities/hero_wire`).

use crate::ability_table::{curve, native_ability, native_energy_costs, startup, stat};
use crate::basic_attacks::fnv1a_32_const;
use crate::pfx_effects::{PfxArchetype, PfxEffectEntry, PfxRole, archetype_pfx, hero_ability_pfx};
use crate::{AbilityForm, AbilityParameter, AbilitySlot, EntityTemplate, GameData};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Time from the point play to the 040E for Splashdown and Imperial Sigil.
pub const FIELD_LAUNCH_DELAY_SECONDS: f32 = 0.1;
/// Imperial Sigil travels to the point before granting vision or a recast.
pub const LYRA_SIGIL_TRAVEL_SPEED: f32 = 20.0;
/// ARAL 00 #6149, #13254 and #56389. The field spends its own HP at
/// 10 Hz. Its remaining energy also determines detonation healing.
pub const LYRA_SIGIL_CAPACITY: f32 = 1000.;

/// Power Pose lasts six seconds (ARAL 01 #4364-66 and #5314).
pub const AMAEL_POWER_POSE_SECONDS: f32 = 6.;
pub const AMAEL_PUMP_HITS: u32 = 2;
pub const AMAEL_POWER_POSE_WEAPON: f32 = 30.;

/// Once More takes 0.3 seconds even when terrain shortens the dash.
pub const CAINE_DASH_RANGE: f32 = 3.9;
pub const CAINE_DASH_SECONDS: f32 = 0.3;

/// All 34 archived Impale casts aimed 4.5 units ahead. The assets
/// specify 0.7 seconds of travel even when terrain clips that segment.
pub const LANCE_IMPALE_RANGE: f32 = 4.5;
pub const LANCE_IMPALE_SECONDS: f32 = 0.7;
pub const LANCE_ROLL_DISTANCE: f32 = 5.;
pub const LANCE_ROLL_SECONDS: f32 = 0.6;
/// 043E/752 in ff8a37e1 and b98d3255. Measured from release, including travel.
pub const LANCE_IMPALE_STAMINA_PAUSE: f32 = 2.1;
pub const LANCE_ROLL_STAMINA_PAUSE: f32 = 1.9;

/// Default skeleton muzzle locator FNV-1a hash (`FNV1a_32("CenterBody") = 0x3e32_70a0`).
/// Present across CE 4.13.4 hero rigs when a slot has no specialized muzzle bone.
pub const DEFAULT_MUZZLE_LOCATOR_HASH: u32 = fnv1a_32_const("CenterBody");

/// CE Solo c65272bb gives every Jawbreaker punch an additive 1.8 range.
/// Tony's 1.7 base attack then reaches the ability's 3.5 dash distance.
pub const TONY_JAWBREAKER_RANGE_BONUS: f32 = 1.8;
/// 041C layer 1, selector 16 while Afterburn's next attack is armed.
pub const GLAIVE_AFTERBURN_RANGE_BONUS: f32 = 1.0;

/// ARAL 01: every Crystal Path (823) grant and removal carries a
/// matching additive range change (041C index 16, layer 1).
pub const IDRIS_CRYSTAL_RANGE_BONUS: f32 = 3.8;
/// 041C/43 follows 041C/2 at ARAL 00 #57725.
pub const IDRIS_ENERGY_TO_STAMINA: f32 = 0.1;
/// ARAL 02 #19962..63. Lance's 250 added energy grants 75 stamina.
pub const LANCE_ENERGY_TO_STAMINA: f32 = 0.3;
/// The +4 and +3.5 energy regen grants raise Idris and Lance's ten
/// stamina pulses per second by 0.27 and 0.23625 per pulse respectively.
pub const ITEM_ENERGY_REGEN_TO_STAMINA: f32 = 0.675;
/// Buff_Idris_PostAbilityBonuses, ARAL 00 #5266..67 and ARAL 08 #7619..20.
pub const IDRIS_POST_ABILITY_RANGE: f32 = 0.6;
pub const IDRIS_POST_ABILITY_SECONDS: f32 = 1.2;
pub const IDRIS_CHAKRAM_AIM: f32 = 9.5;

/// ARAL 01 (ff8a37e1), nine Shroudstep dashes, excluding the weapon-path blink.
/// The distance between 042E and 0403 is 4.5 even for a closer 0416 aim.
pub const IDRIS_DASH_DISTANCE: f32 = 4.5;
/// All nine measured distances divided by speed lie in
/// 0.499982709..=0.499982751 s. Rounding to 0.5 can add a flight tick
/// when the projected landing is a few ulps past 4.5.
pub const IDRIS_DASH_SECONDS: f32 = 0.499_982_7;
pub const IDRIS_DASH_SPEED: f32 = IDRIS_DASH_DISTANCE / IDRIS_DASH_SECONDS;

/// Come At Me scales from ten seconds to six across twelve hero levels.
/// Keep the precise duration until the simulation or wire boundary.
pub fn tony_barrier_cooldown(level: u8) -> f32 {
    10.0 - 4.0 * f32::from(level.clamp(1, 12) - 1) / 11.0
}

/// Aim from the transmitted anchor exceeds nominal range in ARAL 01
/// #9482 and #34159 (Winter Spire), and 04 #37075 and #72450 (Into
/// the Fray). The largest excess across the four is 0.0071.
pub const POINT_AIM_TOLERANCE: f32 = 0.01;
pub const WINTER_SPIRE_STARTUP: f32 = 0.1;

/// Closed combat child-entity template vocabulary spawned via `0x03F2 EntitySpawn`
/// for ability warning markers, traps, and ground fields (`libGameKindred.so` `0xbfb1c4`
/// + `entity_manifest.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum CombatChildTemplate {
    /// `*PetalMinion*`.
    PetalMinion = 247,
    /// `*PetalSeed*`.
    PetalSeed = 248,
    /// `*Baron_A_Warning*` (paired with `Buff_Baron_A_Warning = 587`).
    BaronAWarning = 262,
    /// `*Baron_A_Warning_Talent*`.
    BaronAWarningTalent = 263,
    /// `*Baron_C_Warning*` (paired with `Buff_Baron_C_Warning_AlliesOnly = 594`).
    BaronCWarning = 264,
    /// `*Lyra_Portal*`.
    LyraPortal = 270,
    LyraSigil = 271,
    /// `*Lyra_Bulwark*`.
    LyraBulwark = 272,
    /// `*Samuel_NightmareShotWarningIndicator*`.
    SamuelNightmareWarning = 277,
    /// `*Samuel_DarkField*` (paired with `Buff_Samuel_B_DarkField = 767`).
    SamuelDarkField = 278,
    /// `*Malene_ShadowBurst*`.
    MaleneShadowBurst = 283,
    /// `*FortressMinion*` (independent ECS summon entity; never statically spawned as a passive child).
    FortressMinion = 284,
    /// Vox's pulse and delayed shockwave share *GenericLocator*.
    GenericLocator = 343,
    /// `*JoulePreTarget*`.
    JoulePreTarget = 374,
    SkaarfGoop = 375,
    /// `*ArdanArena*`.
    ArdanArena = 377,
    /// `*ArdanArenaWarningIndicator*`.
    ArdanArenaWarningIndicator = 378,
    /// `*CelesteStar*`.
    CelesteStar = 379,
    /// `*CelesteCore*`.
    CelesteCore = 380,
    /// `*Rona_RupturedGround*` (paired with `Buff_Rona_RupturedGround = 575`).
    RonaRupturedGround = 381,
    /// `*Reim_A*` (paired with `Buff_ReimSpawn_A = 653`).
    ReimA = 382,
    /// `*Reim_C*` (paired with `Buff_ReimSpawn_C = 655`).
    ReimC = 383,
    /// `Skye_MissileVolley` (cluster).
    SkyeMissileVolley = 384,
    /// `Skye_LineMissileVolley`.
    SkyeLineMissileVolley = 385,
    /// `*Kestrel_Trap*` (paired with `Buff_Kestrel_TrapPerk_Stealth = 670` + `Arming = 671`).
    KestrelTrap = 386,
    /// `*Lance_A_LandingIndicator*` (paired with `Buff_Lance_A_LandingIndicator = 753`).
    LanceALandingIndicator = 387,
    /// `*Flicker_FairyTrap*`.
    FlickerFairyTrap = 394,
    /// `*Tony_C_WarningIndicator*` (paired with `Buff_Tony_C_Warning = 867`).
    TonyCWarningIndicator = 398,
    /// `*Baptiste_Zombie*`.
    BaptisteZombie = 400,
    /// `*Baptiste_SoulWellCorruptedGround*`.
    BaptisteSoulWellCorruptedGround = 402,
    /// `*Reza_C_WarningIndicator*`.
    RezaCWarningIndicator = 405,
    /// `*Grace_A_Guard*`.
    GraceAGuard = 407,
    /// `*Lorelai_FishFood*` (paired with `Buff_Lorelai_FishFoodDelay = 949`).
    LorelaiFishFood = 410,
    LorelaiSplashdown = 411,
    VaryaStrikeA = 414,
    VaryaStrikeB = 415,
    VaryaStrikeC = 416,
    VaryaStrikeTalent = 417,
    /// `*Anka_C_Clone*`.
    AnkaCClone = 431,
    /// `*Silvernail_GroundedBolt*`.
    SilvernailGroundedBolt = 433,
    /// `*Ylva_Trap*`.
    YlvaTrap = 437,
    /// Shattered Fang mine from Ylva's B talent.
    YlvaShatteredFangTrap = 438,
    /// `*HeroPLUSmokeCloud*`.
    HeroPluSmokeCloud = 448,
    /// `*Warhawk_C_Warning*`.
    WarhawkCWarning = 918,
    /// `*Miho_B_Wave*`.
    MihoBWave = 920,
    /// `*Miho_C_CenterWave*`.
    MihoCCenterWave = 921,
    /// `*Ishtar_Minion*`.
    IshtarMinion = 923,
}

impl CombatChildTemplate {
    /// Only the owning team sees a pristine 03F2. The following 042B
    /// messages assign each viewer's mask independently.
    pub const fn starts_with_team_visibility(self) -> bool {
        matches!(
            self,
            Self::BaptisteZombie
                | Self::SkyeMissileVolley
                | Self::SkyeLineMissileVolley
                | Self::LyraSigil
                | Self::LyraBulwark
                | Self::CelesteStar
                | Self::CelesteCore
                | Self::SkaarfGoop
                | Self::ArdanArena
                | Self::ArdanArenaWarningIndicator
                | Self::YlvaTrap
                | Self::YlvaShatteredFangTrap
                | Self::RonaRupturedGround
                | Self::ReimA
                | Self::ReimC
                | Self::VaryaStrikeA
                | Self::VaryaStrikeB
                | Self::VaryaStrikeC
                | Self::VaryaStrikeTalent
                | Self::GenericLocator
                | Self::LorelaiFishFood
                | Self::LorelaiSplashdown
        )
    }

    /// Y of a planar spawn direction. ARAL 06 #19716, ARAL 04
    /// #22708 and #83773 preserve the sign of zero on the wire.
    pub fn forward_y(self, x: f32, z: f32) -> f32 {
        match self {
            Self::BaptisteZombie => -0.,
            // Signed zero on #72687 (00), #22708 (04) and the two
            // first-quadrant Lorelai children. The Sigil keeps +0.
            Self::ArdanArena
            | Self::LyraBulwark
            | Self::GenericLocator
            | Self::LorelaiFishFood
            | Self::LorelaiSplashdown
                if x > 0. && z > 0. =>
            {
                -0.
            }
            _ => 0.,
        }
    }

    /// Exhaustive list of all known [`CombatChildTemplate`] variants.
    pub const ALL: [Self; 47] = [
        Self::PetalMinion,
        Self::PetalSeed,
        Self::BaronAWarning,
        Self::BaronAWarningTalent,
        Self::BaronCWarning,
        Self::LyraPortal,
        Self::LyraSigil,
        Self::LyraBulwark,
        Self::SamuelNightmareWarning,
        Self::SamuelDarkField,
        Self::MaleneShadowBurst,
        Self::FortressMinion,
        Self::GenericLocator,
        Self::JoulePreTarget,
        Self::SkaarfGoop,
        Self::ArdanArena,
        Self::ArdanArenaWarningIndicator,
        Self::CelesteStar,
        Self::CelesteCore,
        Self::RonaRupturedGround,
        Self::ReimA,
        Self::ReimC,
        Self::SkyeMissileVolley,
        Self::SkyeLineMissileVolley,
        Self::KestrelTrap,
        Self::LanceALandingIndicator,
        Self::FlickerFairyTrap,
        Self::TonyCWarningIndicator,
        Self::BaptisteZombie,
        Self::BaptisteSoulWellCorruptedGround,
        Self::RezaCWarningIndicator,
        Self::GraceAGuard,
        Self::LorelaiFishFood,
        Self::LorelaiSplashdown,
        Self::VaryaStrikeA,
        Self::VaryaStrikeB,
        Self::VaryaStrikeC,
        Self::VaryaStrikeTalent,
        Self::AnkaCClone,
        Self::SilvernailGroundedBolt,
        Self::YlvaTrap,
        Self::YlvaShatteredFangTrap,
        Self::HeroPluSmokeCloud,
        Self::WarhawkCWarning,
        Self::MihoBWave,
        Self::MihoCCenterWave,
        Self::IshtarMinion,
    ];

    /// Numeric manifest template ID carried in `0x03F2 EntitySpawn`.
    #[must_use]
    pub const fn as_raw(self) -> u16 {
        self as u16
    }

    /// Canonical `<Hero>_DefaultSkin` name present in every combat child template's CFF0
    /// `ActorDef.skins[]` table (`libGameKindred.so` `0xc5cdac` `Actor::findSkinDef`).
    ///
    /// Indicator templates (e.g. `Lance_A_LandingIndicator`, `Baron_A_Warning`, `Baron_C_Warning`)
    /// only ship `<Hero>_DefaultSkin` and dereference `NULL + 0x40` (`0xc567f0`) if spawned with
    /// `EMPTY_SKIN` or an unrecognized hero tier skin.
    #[must_use]
    pub const fn default_skin_name(self) -> &'static str {
        match self {
            Self::PetalMinion | Self::PetalSeed => "Petal_DefaultSkin",
            Self::BaronAWarning | Self::BaronAWarningTalent | Self::BaronCWarning => {
                "Baron_DefaultSkin"
            }
            Self::LyraPortal | Self::LyraSigil | Self::LyraBulwark => "Lyra_DefaultSkin",
            Self::SamuelNightmareWarning | Self::SamuelDarkField => "Samuel_DefaultSkin",
            Self::MaleneShadowBurst => "Malene_DefaultSkin",
            Self::FortressMinion => "Fortress_DefaultSkin",
            Self::GenericLocator => "GenericLocator",
            Self::SkaarfGoop => "Skaarf_DefaultSkin",
            Self::JoulePreTarget => "Joule_DefaultSkin",
            Self::ArdanArena | Self::ArdanArenaWarningIndicator => "Ardan_DefaultSkin",
            Self::CelesteStar | Self::CelesteCore => "Celeste_DefaultSkin",
            Self::RonaRupturedGround => "Rona_DefaultSkin",
            Self::ReimA | Self::ReimC => "Reim_DefaultSkin",
            Self::SkyeMissileVolley | Self::SkyeLineMissileVolley => "Skye_DefaultSkin",
            Self::KestrelTrap => "Kestrel_DefaultSkin",
            Self::LanceALandingIndicator => "Lance_DefaultSkin",
            Self::FlickerFairyTrap => "Flicker_DefaultSkin",
            Self::TonyCWarningIndicator => "Tony_DefaultSkin",
            Self::BaptisteZombie | Self::BaptisteSoulWellCorruptedGround => "Baptiste_DefaultSkin",
            Self::RezaCWarningIndicator => "Reza_DefaultSkin",
            Self::GraceAGuard => "Grace_DefaultSkin",
            Self::VaryaStrikeA
            | Self::VaryaStrikeB
            | Self::VaryaStrikeC
            | Self::VaryaStrikeTalent => "Varya_DefaultSkin",
            Self::LorelaiFishFood | Self::LorelaiSplashdown => "Lorelai_DefaultSkin",
            Self::AnkaCClone => "Anka_DefaultSkin",
            Self::SilvernailGroundedBolt => "Silvernail_DefaultSkin",
            Self::YlvaTrap | Self::YlvaShatteredFangTrap => "Ylva_DefaultSkin",
            Self::HeroPluSmokeCloud => "HeroPLU_DefaultSkin",
            Self::WarhawkCWarning => "Warhawk_DefaultSkin",
            Self::MihoBWave | Self::MihoCCenterWave => "Miho_DefaultSkin",
            Self::IshtarMinion => "Ishtar_DefaultSkin",
        }
    }

    /// Client `lookup2` skin hash (`seed = 0x12345678`) for [`Self::default_skin_name`].
    #[must_use]
    pub fn default_skin_hash(self) -> u32 {
        halcyon_types::skin_hash(self.default_skin_name())
    }

    /// ARAL 00..08, compare each owner's 03f3 to its 03f2 children.
    /// A skinned star still spawns a default core, and Ardan's warning
    /// still uses the default even when the arena inherits his skin.
    /// An absent or mismatched selection always falls back to the child
    /// template's own valid skin. Both clients require a valid skin here.
    #[must_use]
    pub fn skin_for_owner(self, selection: Option<u32>) -> u32 {
        let Some(chosen) = selection else {
            return self.default_skin_hash();
        };
        let hero = match self {
            Self::SkaarfGoop => EntityTemplate::Skaarf,
            Self::ArdanArena => EntityTemplate::Ardan,
            Self::CelesteStar => EntityTemplate::Celeste,
            Self::BaptisteZombie => EntityTemplate::Baptiste,
            Self::VaryaStrikeA | Self::VaryaStrikeB | Self::VaryaStrikeC => EntityTemplate::Varya,
            _ => return self.default_skin_hash(),
        };
        hero.hero_id()
            .and_then(|key| GameData::builtin().indexed_skin(key, Some(chosen)))
            .filter(|&skin| skin == chosen)
            .unwrap_or_else(|| self.default_skin_hash())
    }

    /// Resolves a numeric template ID into a known [`CombatChildTemplate`].
    #[must_use]
    pub const fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            247 => Some(Self::PetalMinion),
            248 => Some(Self::PetalSeed),
            262 => Some(Self::BaronAWarning),
            263 => Some(Self::BaronAWarningTalent),
            264 => Some(Self::BaronCWarning),
            270 => Some(Self::LyraPortal),
            271 => Some(Self::LyraSigil),
            272 => Some(Self::LyraBulwark),
            277 => Some(Self::SamuelNightmareWarning),
            278 => Some(Self::SamuelDarkField),
            283 => Some(Self::MaleneShadowBurst),
            284 => Some(Self::FortressMinion),
            343 => Some(Self::GenericLocator),
            374 => Some(Self::JoulePreTarget),
            375 => Some(Self::SkaarfGoop),
            377 => Some(Self::ArdanArena),
            378 => Some(Self::ArdanArenaWarningIndicator),
            379 => Some(Self::CelesteStar),
            380 => Some(Self::CelesteCore),
            381 => Some(Self::RonaRupturedGround),
            382 => Some(Self::ReimA),
            383 => Some(Self::ReimC),
            384 => Some(Self::SkyeMissileVolley),
            385 => Some(Self::SkyeLineMissileVolley),
            386 => Some(Self::KestrelTrap),
            387 => Some(Self::LanceALandingIndicator),
            394 => Some(Self::FlickerFairyTrap),
            398 => Some(Self::TonyCWarningIndicator),
            400 => Some(Self::BaptisteZombie),
            402 => Some(Self::BaptisteSoulWellCorruptedGround),
            405 => Some(Self::RezaCWarningIndicator),
            407 => Some(Self::GraceAGuard),
            410 => Some(Self::LorelaiFishFood),
            411 => Some(Self::LorelaiSplashdown),
            414 => Some(Self::VaryaStrikeA),
            415 => Some(Self::VaryaStrikeB),
            416 => Some(Self::VaryaStrikeC),
            417 => Some(Self::VaryaStrikeTalent),
            431 => Some(Self::AnkaCClone),
            433 => Some(Self::SilvernailGroundedBolt),
            437 => Some(Self::YlvaTrap),
            438 => Some(Self::YlvaShatteredFangTrap),
            448 => Some(Self::HeroPluSmokeCloud),
            918 => Some(Self::WarhawkCWarning),
            920 => Some(Self::MihoBWave),
            921 => Some(Self::MihoCCenterWave),
            923 => Some(Self::IshtarMinion),
            _ => None,
        }
    }
}

/// Combat child-entity spawn descriptor attached to an ability slot (`0x03F2`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildEntityWireSpec {
    pub template: CombatChildTemplate,
    pub primary_buff: Option<u16>,
    pub secondary_buff: Option<u16>,
    pub duration_seconds: f32,
    pub self_anchored: bool,
}

/// Non-draft special/prototype hero templates included in [`all_hero_ability_profiles`].
pub const NON_PLAYABLE_HERO_TEMPLATES: [EntityTemplate; 4] = [
    EntityTemplate::Hero057,
    EntityTemplate::Hero062,
    EntityTemplate::Hero999,
    EntityTemplate::LanceBallLance,
];

/// Projectile delivery geometry on the wire and in simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectileKind {
    Directed { piercing: bool, returning: bool },
    Point,
    Tracked,
}

/// Shared projectile descriptor for a hero ability slot or recast.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectileWireSpec {
    pub kind: ProjectileKind,
    pub speed: f32,
    pub range: f32,
    pub radius: f32,
}

/// Ground/tether/trap/arena zone kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ZoneKind {
    GroundAoE,
    DelayedBlast,
    Trap,
    RingArena,
    Tether,
    ChannelZone,
}

/// Shared zone descriptor for a hero ability slot or recast.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZoneWireSpec {
    pub kind: ZoneKind,
    pub radius: f32,
    pub seconds: f32,
    pub self_anchored: bool,
}

/// Forced movement / blink motion category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MotionKind {
    Dash,
    Blink,
    BackwardHop,
}

/// Shared dash/blink/hop descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionWireSpec {
    pub kind: MotionKind,
    pub range: f32,
    pub speed: f32,
    pub bounce_height: f32,
}

/// Target scope for an ability buff wire effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuffTarget {
    SelfCaster,
    AllyOrSelf,
    AllAllies,
    EnemyTarget,
}

/// Closed vocabulary of buff presentation categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuffKind {
    Speed,
    AttackSpeed,
    Barrier,
    FortifiedHealth,
    Stealth,
    Untargetable,
    EmpowerAttacks,
    HealOverTime,
    Stasis,
    DamageReduction,
    StatBoost,
    CleanseImmune,
    FormSwap,
}

/// Stat attribute delta vocabulary shared with `halcyon-sim` / `halcyon-game`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatModKind {
    MoveSpeedAmplifier,
    AttackSpeed,
    WeaponPower,
    CrystalPower,
    CritChance,
}

/// Closed flyout text vocabulary shared across ability wire descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlyoutKind {
    Slowed,
    Rooted,
    Blocked,
    Cleansed,
    Invulnerable,
    Stasis,
    Executed,
    Feared,
    Taunted,
    Eaten,
}

/// Buff wire specification attached to a slot or recast.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuffWireSpec {
    pub target: BuffTarget,
    pub kind: BuffKind,
    pub duration: f32,
    pub stat: Option<(StatModKind, f32)>,
    pub flyout: Option<FlyoutKind>,
}

/// Closed crowd-control / status vocabulary applied on ability hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CcKind {
    Stun,
    Root,
    Slow,
    Silence,
    Fear,
    Sleep,
    Taunt,
    MortalWound,
    Reveal,
}

/// On-hit effect descriptor (CC, flyout, knockback, vertical bounce, heal pulse).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HitEffectSpec {
    pub cc: Option<(CcKind, f32)>,
    pub flyout: Option<FlyoutKind>,
    pub knockback_dist: f32,
    pub bounce_height: f32,
    pub bounce_duration: f32,
    pub heal_pulse: bool,
}

/// Recast / secondary-stage override descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RecastWireSpec {
    pub window_seconds: f32,
    pub override_selector: u8,
    pub cd_on_recast: bool,
    pub motion: Option<MotionWireSpec>,
    pub zone: Option<ZoneWireSpec>,
    pub projectile: Option<ProjectileWireSpec>,
    pub hit: Option<HitEffectSpec>,
    pub buffs: &'static [BuffWireSpec],
}

impl RecastWireSpec {
    const fn new(window_seconds: f32, override_selector: u8) -> Self {
        Self {
            window_seconds,
            override_selector,
            cd_on_recast: false,
            motion: None,
            zone: None,
            projectile: None,
            hit: None,
            buffs: &[],
        }
    }

    const fn cd_on_recast(mut self) -> Self {
        self.cd_on_recast = true;
        self
    }

    const fn motion(
        mut self,
        kind: MotionKind,
        range: f32,
        speed: f32,
        bounce_height: f32,
    ) -> Self {
        self.motion = Some(MotionWireSpec {
            kind,
            range,
            speed,
            bounce_height,
        });
        self
    }

    const fn zone(
        mut self,
        kind: ZoneKind,
        radius: f32,
        seconds: f32,
        self_anchored: bool,
    ) -> Self {
        self.zone = Some(ZoneWireSpec {
            kind,
            radius,
            seconds,
            self_anchored,
        });
        self
    }

    const fn proj(mut self, kind: ProjectileKind, speed: f32, range: f32, radius: f32) -> Self {
        self.projectile = Some(ProjectileWireSpec {
            kind,
            speed,
            range,
            radius,
        });
        self
    }

    const fn hit(mut self, hit: HitEffectSpec) -> Self {
        self.hit = Some(hit);
        self
    }

    const fn buffs(mut self, buffs: &'static [BuffWireSpec]) -> Self {
        self.buffs = buffs;
        self
    }
}

/// Shared static ability slot profile across `halcyon-sim` and `halcyon-game`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SlotWireSpec {
    pub ability_id: &'static str,
    pub cooldown_var: &'static str,
    pub cooldowns: [f32; 5],
    pub projectile: Option<ProjectileWireSpec>,
    pub muzzle_locator: Option<&'static str>,
    pub child_entity: Option<ChildEntityWireSpec>,
    pub zone: Option<ZoneWireSpec>,
    pub motion: Option<MotionWireSpec>,
    pub buffs: &'static [BuffWireSpec],
    pub hit: Option<HitEffectSpec>,
    pub recast: Option<RecastWireSpec>,
    pub has_charges: bool,
    pub is_channel: bool,
    pub resets_slots: &'static [AbilitySlot],
}

impl SlotWireSpec {
    const fn new(ability_id: &'static str, cooldowns: [f32; 5]) -> Self {
        Self::with_cd_var(ability_id, "Cooldown", cooldowns)
    }

    const fn with_cd_var(
        ability_id: &'static str,
        cooldown_var: &'static str,
        cooldowns: [f32; 5],
    ) -> Self {
        Self {
            ability_id,
            cooldown_var,
            cooldowns,
            projectile: None,
            muzzle_locator: None,
            child_entity: None,
            zone: None,
            motion: None,
            buffs: &[],
            hit: None,
            recast: None,
            has_charges: false,
            is_channel: false,
            resets_slots: &[],
        }
    }

    const fn proj(mut self, kind: ProjectileKind, speed: f32, range: f32, radius: f32) -> Self {
        self.projectile = Some(ProjectileWireSpec {
            kind,
            speed,
            range,
            radius,
        });
        self
    }

    const fn muzzle(mut self, locator: &'static str) -> Self {
        self.muzzle_locator = Some(locator);
        self
    }

    const fn child_entity(mut self, child: ChildEntityWireSpec) -> Self {
        self.child_entity = Some(child);
        self
    }

    /// Returns the verified 32-bit FNV-1a skeleton muzzle locator hash for projectile fire packets,
    /// defaulting to `CenterBody` (`0x3e32_70a0`) rather than hashing `ability_id`.
    #[must_use]
    pub const fn muzzle_hash(&self) -> u32 {
        match self.muzzle_locator {
            Some(bone) => fnv1a_32_const(bone),
            None => DEFAULT_MUZZLE_LOCATOR_HASH,
        }
    }

    const fn zone(
        mut self,
        kind: ZoneKind,
        radius: f32,
        seconds: f32,
        self_anchored: bool,
    ) -> Self {
        self.zone = Some(ZoneWireSpec {
            kind,
            radius,
            seconds,
            self_anchored,
        });
        self
    }

    const fn motion(
        mut self,
        kind: MotionKind,
        range: f32,
        speed: f32,
        bounce_height: f32,
    ) -> Self {
        self.motion = Some(MotionWireSpec {
            kind,
            range,
            speed,
            bounce_height,
        });
        self
    }

    const fn buffs(mut self, buffs: &'static [BuffWireSpec]) -> Self {
        self.buffs = buffs;
        self
    }

    const fn hit(mut self, hit: HitEffectSpec) -> Self {
        self.hit = Some(hit);
        self
    }

    const fn recast(mut self, recast: RecastWireSpec) -> Self {
        self.recast = Some(recast);
        self
    }

    const fn charges(mut self) -> Self {
        self.has_charges = true;
        self
    }

    const fn channel(mut self) -> Self {
        self.is_channel = true;
        self
    }

    const fn resets(mut self, slots: &'static [AbilitySlot]) -> Self {
        self.resets_slots = slots;
        self
    }
}

fn serialize_template<S: serde::Serializer>(
    template: &EntityTemplate,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_u16(template.as_raw())
}

/// Complete ability slot & wire profile for one hero template across all 61 heroes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct HeroAbilityProfile {
    #[serde(serialize_with = "serialize_template")]
    pub template: EntityTemplate,
    pub hero_id: &'static str,
    pub is_playable: bool,
    pub projectile_def_indices: [Option<u16>; 3],
    pub a: SlotWireSpec,
    pub b: SlotWireSpec,
    pub c: SlotWireSpec,
    pub alt: Option<[SlotWireSpec; 3]>,
}

impl HeroAbilityProfile {
    const fn new(
        template: EntityTemplate,
        hero_id: &'static str,
        projectile_def_indices: [Option<u16>; 3],
        a: SlotWireSpec,
        b: SlotWireSpec,
        c: SlotWireSpec,
    ) -> Self {
        Self {
            template,
            hero_id,
            is_playable: true,
            projectile_def_indices,
            a,
            b,
            c,
            alt: None,
        }
    }

    const fn non_playable(mut self) -> Self {
        self.is_playable = false;
        self
    }

    const fn with_alt(mut self, alt: [SlotWireSpec; 3]) -> Self {
        self.alt = Some(alt);
        self
    }

    /// Numeric entity template ID matching `Entity::type_id`.
    #[must_use]
    pub const fn type_id(&self) -> u16 {
        self.template.as_raw()
    }

    /// Returns the slot descriptor for `(slot, form)` (`form != 0` selects alternate form when present).
    #[must_use]
    pub const fn slot(&self, slot: AbilitySlot, form: u8) -> &SlotWireSpec {
        if form != 0
            && let Some(alt) = &self.alt
        {
            return match slot {
                AbilitySlot::A => &alt[0],
                AbilitySlot::B => &alt[1],
                AbilitySlot::C => &alt[2],
            };
        }
        match slot {
            AbilitySlot::A => &self.a,
            AbilitySlot::B => &self.b,
            AbilitySlot::C => &self.c,
        }
    }

    /// Returns the authentic client `0..=237` projectile factory operand index for `slot`, if any.
    #[must_use]
    pub const fn slot_projectile_def_idx(&self, slot: AbilitySlot) -> Option<u16> {
        self.projectile_def_indices[slot.ordinal()]
    }

    /// Returns the authentic client `0..=237` projectile factory operand index for `slot`,
    /// or `0` when the slot does not fire a projectile.
    #[must_use]
    pub const fn projectile_def_idx(&self, slot: AbilitySlot) -> u16 {
        match self.projectile_def_indices[slot.ordinal()] {
            Some(idx) => idx,
            None => 0,
        }
    }

    /// Resolves verified CFF0 `KindredEffects` PFX keys for `slot`.
    #[must_use]
    pub fn pfx(&self, slot: AbilitySlot) -> HeroAbilityPfx {
        HeroAbilityPfx::resolve(self.template, slot)
    }
}

/// Verified CFF0 `KindredEffects` PFX keys resolved for a hero ability slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroAbilityPfx {
    pub cast: PfxEffectEntry,
    pub projectile: PfxEffectEntry,
    pub impact: PfxEffectEntry,
    pub zone: PfxEffectEntry,
    pub buff: PfxEffectEntry,
    pub channel: PfxEffectEntry,
    pub trap: PfxEffectEntry,
    pub heal: PfxEffectEntry,
}

impl HeroAbilityPfx {
    /// Resolves authentic `KindredEffects` keys for `(template, slot)` using
    /// [`hero_ability_pfx`] with [`archetype_pfx`] fallbacks.
    #[must_use]
    pub fn resolve(template: EntityTemplate, slot: AbilitySlot) -> Self {
        let slot_idx = slot.ordinal() as u8;
        Self {
            cast: hero_ability_pfx(template, slot_idx, PfxRole::Cast)
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::GroundZone)),
            projectile: hero_ability_pfx(template, slot_idx, PfxRole::Projectile)
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::ProjectileLaunch)),
            impact: hero_ability_pfx(template, slot_idx, PfxRole::Impact)
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::StandardImpact)),
            zone: hero_ability_pfx(template, slot_idx, PfxRole::Zone)
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::GroundZone)),
            buff: hero_ability_pfx(template, slot_idx, PfxRole::Buff)
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::BarrierShield)),
            channel: hero_ability_pfx(template, slot_idx, PfxRole::Channel)
                .or_else(|| hero_ability_pfx(template, slot_idx, PfxRole::Zone))
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::GroundZone)),
            trap: hero_ability_pfx(template, slot_idx, PfxRole::Trap)
                .or_else(|| hero_ability_pfx(template, slot_idx, PfxRole::Zone))
                .unwrap_or_else(|| archetype_pfx(PfxArchetype::TrapTrigger)),
            heal: archetype_pfx(PfxArchetype::HealPulse),
        }
    }
}

/// Resolves an authentic CFF0 PFX entry for `(template, slot, role)` with [`PfxArchetype`] fallback.
#[must_use]
pub fn resolve_slot_pfx(
    template: EntityTemplate,
    slot: AbilitySlot,
    role: PfxRole,
    fallback: PfxArchetype,
) -> PfxEffectEntry {
    hero_ability_pfx(template, slot.ordinal() as u8, role)
        .unwrap_or_else(|| archetype_pfx(fallback))
}

/// Parameters hydrated from `abilities.json` (`GameData`) for a single ability slot,
/// preserving compiled [`SlotWireSpec`] defaults when supplement fields are absent.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct HydratedSlotParams {
    pub cooldowns: [f32; 5],
    pub energy_costs: Option<[f32; 5]>,
    pub startup: Option<[f32; 5]>,
    pub range: Option<f32>,
    pub radius: Option<f32>,
    pub speed: Option<f32>,
    pub duration: Option<f32>,
}

/// Optional `GameData`-hydrated parameter catalog indexed by `ability_id`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HydratedAbilityCatalog {
    by_ability_id: BTreeMap<String, HydratedSlotParams>,
}

impl SlotWireSpec {
    fn compiled_cooldowns(&self) -> [f32; 5] {
        // Some slots use a different timer (Kestrel A uses RELOAD_TIME).
        native_ability(self.ability_id)
            .filter(|meta| {
                meta.cooldown_var
                    .is_some_and(|v| v.eq_ignore_ascii_case(self.cooldown_var))
            })
            .and_then(|meta| meta.cooldowns)
            .filter(|r| r.iter().all(|&v| v > 0.))
            .unwrap_or(self.cooldowns)
    }
}

fn first_positive_var(ab: &crate::combat_content::Ability, candidates: &[&str]) -> Option<f32> {
    for &name in candidates {
        if let Some(var) = ab.variable(name)
            && let Some(ranks) = &var.ranks
            && let Some(&val) = ranks.first()
            && val.is_finite()
            && val > 0.0
        {
            return Some(val);
        }
    }
    None
}

impl HydratedAbilityCatalog {
    /// Hydrates slot cooldowns and optional scalar combat metrics from `GameData` (`abilities.json`).
    #[must_use]
    pub fn from_game_data(data: &GameData) -> Self {
        let mut by_ability_id = BTreeMap::new();
        let content = data.combat_content();
        if content.heroes().len() == 0 {
            return Self { by_ability_id };
        }
        for profile in &PROFILES {
            let forms: [(&SlotWireSpec, AbilityForm); 3] = [
                (&profile.a, AbilityForm::Primary),
                (&profile.b, AbilityForm::Primary),
                (&profile.c, AbilityForm::Primary),
            ];
            let mut hydrate_one = |spec: &SlotWireSpec| {
                let Some(ab) = content.ability(profile.hero_id, spec.ability_id) else {
                    return;
                };
                let native = native_ability(spec.ability_id);
                let cooldown = if spec.cooldown_var == AbilityParameter::Cooldown.as_str() {
                    stat(ab, AbilityParameter::Cooldown)
                } else {
                    ab.variable(spec.cooldown_var)
                };
                let cooldowns = cooldown
                    .and_then(|v| curve(ab, v))
                    .filter(|r| r.iter().all(|&v| v > 0.))
                    .unwrap_or_else(|| spec.compiled_cooldowns());
                let energy_costs = stat(ab, AbilityParameter::EnergyCost)
                    .and_then(|v| curve(ab, v))
                    .or_else(|| native?.energy_costs);
                let startup = startup(ab).or_else(|| native?.startup);
                let range = first_positive_var(ab, &["Range", "RANGE", "EffectRadius"])
                    .or_else(|| {
                        stat(ab, AbilityParameter::Range)
                            .and_then(|v| curve(ab, v))
                            .map(|r| r[0])
                    })
                    .or_else(|| native?.range.map(|r| r[0]));
                let radius = first_positive_var(
                    ab,
                    &[
                        "Radius",
                        "RADIUS",
                        "AOE Radius",
                        "Damage Radius",
                        "EffectRadius",
                        "SplashRadius",
                    ],
                );
                let speed = first_positive_var(
                    ab,
                    &["SHOT_SPEED", "Shot Speed", "PROJECTILE_SPEED", "DASHSPEED"],
                );
                let duration = first_positive_var(
                    ab,
                    &["DURATION", "Duration", "EFFECT_DURATION", "EffectDuration"],
                );
                by_ability_id.insert(
                    spec.ability_id.to_owned(),
                    HydratedSlotParams {
                        cooldowns,
                        energy_costs,
                        startup,
                        range,
                        radius,
                        speed,
                        duration,
                    },
                );
            };
            for (spec, _) in forms {
                hydrate_one(spec);
            }
            if let Some(alt) = &profile.alt {
                for spec in alt {
                    hydrate_one(spec);
                }
            }
        }
        Self { by_ability_id }
    }

    /// Returns hydrated parameters for `ability_id`, if loaded from `GameData`.
    #[must_use]
    pub fn get(&self, ability_id: &str) -> Option<&HydratedSlotParams> {
        self.by_ability_id.get(ability_id)
    }

    /// Returns hydrated cooldowns for `(type_id, slot, form)`, falling back to static defaults.
    #[must_use]
    pub fn slot_cooldowns(&self, type_id: u16, slot: AbilitySlot, form: AbilityForm) -> [f32; 5] {
        let Some(profile) = hero_ability_profile(type_id) else {
            return [8.0; 5];
        };
        let spec = profile.slot(slot, usize::from(form == AbilityForm::Alternate) as u8);
        self.by_ability_id
            .get(spec.ability_id)
            .map_or_else(|| spec.compiled_cooldowns(), |p| p.cooldowns)
    }

    /// Energy costs exclude stamina, focus and all-zero placeholder curves.
    #[must_use]
    pub fn slot_energy_costs(
        &self,
        type_id: u16,
        slot: AbilitySlot,
        form: AbilityForm,
    ) -> Option<[f32; 5]> {
        let spec =
            hero_ability_profile(type_id)?.slot(slot, u8::from(form == AbilityForm::Alternate));
        self.get(spec.ability_id)
            .map_or_else(|| native_energy_costs(spec.ability_id), |p| p.energy_costs)
    }

    /// Returns `true` when no `GameData` entries were hydrated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_ability_id.is_empty()
    }
}

const fn cd3(r1: f32, r2: f32, r3: f32) -> [f32; 5] {
    [r1, r2, r3, r3, r3]
}

const fn cd1(v: f32) -> [f32; 5] {
    [v, v, v, v, v]
}

const fn hit_cc(cc: CcKind, secs: f32, flyout: Option<FlyoutKind>) -> HitEffectSpec {
    HitEffectSpec {
        cc: Some((cc, secs)),
        flyout,
        knockback_dist: 0.0,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: false,
    }
}

const fn hit_kb(cc: Option<(CcKind, f32)>, kb: f32, flyout: Option<FlyoutKind>) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout,
        knockback_dist: kb,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: false,
    }
}

const fn hit_bounce(cc: Option<(CcKind, f32)>, kb: f32, height: f32, dur: f32) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout: None,
        knockback_dist: kb,
        bounce_height: height,
        bounce_duration: dur,
        heal_pulse: false,
    }
}

const fn hit_heal(cc: Option<(CcKind, f32)>) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout: None,
        knockback_dist: 0.0,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: true,
    }
}

const fn buff(target: BuffTarget, kind: BuffKind, duration: f32) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: None,
        flyout: None,
    }
}

const fn buff_stat(
    target: BuffTarget,
    kind: BuffKind,
    duration: f32,
    stat: StatModKind,
    delta: f32,
) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: Some((stat, delta)),
        flyout: None,
    }
}

const fn buff_fly(
    target: BuffTarget,
    kind: BuffKind,
    duration: f32,
    flyout: FlyoutKind,
) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: None,
        flyout: Some(flyout),
    }
}

const DIR: ProjectileKind = ProjectileKind::Directed {
    piercing: false,
    returning: false,
};
const PIERCE: ProjectileKind = ProjectileKind::Directed {
    piercing: true,
    returning: false,
};
const BOOMERANG: ProjectileKind = ProjectileKind::Directed {
    piercing: true,
    returning: true,
};
const POINT_PROJ: ProjectileKind = ProjectileKind::Point;
const TRACKED: ProjectileKind = ProjectileKind::Tracked;

const RESET_AB: &[AbilitySlot] = &[AbilitySlot::A, AbilitySlot::B];

static PROFILES: [HeroAbilityProfile; 61] = [
    HeroAbilityProfile::new(
        EntityTemplate::Anka,
        "Anka",
        [Some(174), Some(175), None],
        SlotWireSpec::new("Ability__Anka__A", [12.0, 12.0, 12.0, 12.0, 8.0])
            .proj(POINT_PROJ, 25.0, 10.0, 0.6)
            .muzzle("CenterBody")
            .hit(hit_kb(
                Some((CcKind::Slow, 1.5)),
                0.0,
                Some(FlyoutKind::Slowed),
            ))
            .recast(
                RecastWireSpec::new(2.5, 1)
                    .cd_on_recast()
                    .motion(MotionKind::Blink, 14.0, 32.0, 0.0)
                    .buffs(&[buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        1.5,
                        StatModKind::MoveSpeedAmplifier,
                        0.25,
                    )]),
            ),
        SlotWireSpec::new("Ability__Anka__B", [8.0, 7.0, 6.0, 5.0, 4.0])
            .proj(PIERCE, 24.0, 8.0, 1.6)
            .muzzle("CenterBody")
            .zone(ZoneKind::GroundAoE, 4.0, 0.25, true),
        SlotWireSpec::new("Ability__Anka__C", cd3(100.0, 80.0, 60.0))
            .motion(MotionKind::Blink, 6.0, 26.0, 0.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::AnkaCClone,
                primary_buff: Some(1102),
                secondary_buff: None,
                duration_seconds: 1.0,
                self_anchored: true,
            })
            .zone(ZoneKind::GroundAoE, 3.5, 0.6, false)
            .buffs(&[buff_fly(
                BuffTarget::SelfCaster,
                BuffKind::Untargetable,
                0.6,
                FlyoutKind::Invulnerable,
            )]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Baron,
        "Baron",
        [Some(13), None, None],
        SlotWireSpec::new("Ability__Baron__A", [5.0, 4.5, 4.0, 3.5, 2.5])
            .proj(POINT_PROJ, 12.0, 8.0, 0.0)
            .muzzle("Ability_A_Attack1")
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::BaronAWarning,
                primary_buff: Some(587),
                secondary_buff: None,
                duration_seconds: 1.2,
                self_anchored: false,
            })
            .hit(hit_cc(CcKind::Slow, 1.8, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Baron__B", [20.0, 19.0, 18.0, 17.0, 14.0])
            .motion(MotionKind::Dash, 10.0, 22.0, 2.5)
            .buffs(&[
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    1.5,
                    StatModKind::MoveSpeedAmplifier,
                    0.35,
                ),
                buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 2.0),
            ]),
        SlotWireSpec::new("Ability__Baron__C", cd3(80.0, 70.0, 60.0))
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::BaronCWarning,
                primary_buff: Some(594),
                secondary_buff: None,
                duration_seconds: 1.3,
                self_anchored: false,
            })
            .hit(hit_cc(CcKind::Reveal, 3.0, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Caine,
        "Caine",
        [Some(194), None, Some(195)],
        SlotWireSpec::new("Ability__Caine__A", [14.0, 13.0, 12.0, 11.0, 10.0])
            .proj(POINT_PROJ, 25.0, 8.0, 0.3)
            .muzzle("HipAttack"),
        SlotWireSpec::new("Ability__Caine__B", [18.0, 17.0, 16.0, 15.0, 12.0]).motion(
            MotionKind::Dash,
            CAINE_DASH_RANGE,
            CAINE_DASH_RANGE / CAINE_DASH_SECONDS,
            0.0,
        ),
        SlotWireSpec::new("Ability__Caine__C", cd3(20.0, 18.0, 16.0))
            .proj(POINT_PROJ, 50.0, 10.0, 0.3)
            .muzzle("AutoAttack"),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Gwen,
        "Gwen",
        [Some(28), None, Some(28)],
        SlotWireSpec::new("Ability__Gwen__A", [7.0, 6.5, 6.0, 5.5, 4.0])
            .proj(PIERCE, 26.0, 10.0, 2.0)
            .zone(ZoneKind::GroundAoE, 3.5, 0.25, false)
            .hit(hit_cc(CcKind::Slow, 2.0, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Gwen__B", [19.0, 17.0, 15.0, 13.0, 10.0]),
        SlotWireSpec::new("Ability__Gwen__C", cd3(90.0, 75.0, 60.0))
            .proj(DIR, 22.0, 14.0, 1.3)
            .hit(hit_cc(CcKind::Stun, 1.5, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Idris,
        "Idris",
        [None, Some(125), None],
        SlotWireSpec::new("Ability__Idris__A", [13.0, 12.0, 11.0, 10.0, 8.0])
            .motion(MotionKind::Dash, IDRIS_DASH_DISTANCE, IDRIS_DASH_SPEED, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.0)]),
        SlotWireSpec::new("Ability__Idris__B", [8.5, 8.0, 7.5, 7.0, 5.0])
            .proj(BOOMERANG, 16.0, 11.0, 1.1)
            .muzzle("CenterBody"),
        SlotWireSpec::new("Ability__Idris__C", cd3(110.0, 90.0, 70.0))
            .motion(MotionKind::Dash, 6.0, 26.0, 1.5)
            .buffs(&[
                buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::Stasis,
                    2.0,
                    FlyoutKind::Stasis,
                ),
                buff(BuffTarget::SelfCaster, BuffKind::Untargetable, 2.0),
            ])
            .recast(
                RecastWireSpec::new(2.0, 5)
                    .motion(MotionKind::Dash, 6.0, 24.0, 1.5)
                    .zone(ZoneKind::GroundAoE, 3.5, 0.25, true)
                    .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
            ),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Inara,
        "Inara",
        [None, None, None],
        SlotWireSpec::new("Ability__Inara__A", [6.0, 5.5, 5.0, 4.5, 4.0])
            .zone(ZoneKind::GroundAoE, 3.5, 0.25, true)
            .hit(hit_heal(Some((CcKind::Slow, 1.2)))),
        SlotWireSpec::new("Ability__Inara__B", [12.0, 11.5, 11.0, 10.5, 8.0]).hit(hit_kb(
            Some((CcKind::Slow, 1.5)),
            4.5,
            Some(FlyoutKind::Slowed),
        )),
        SlotWireSpec::new("Ability__Inara__C", cd3(90.0, 75.0, 60.0))
            .buffs(&[buff_stat(
                BuffTarget::AllAllies,
                BuffKind::Speed,
                4.0,
                StatModKind::MoveSpeedAmplifier,
                0.4,
            )])
            .recast(
                // ARAL 02 #17612 sets all 81 s (90 s with #3561's 10% CDR)
                // on the second press, before the dash projectile.
                RecastWireSpec::new(4.0, 3)
                    .cd_on_recast()
                    .motion(MotionKind::Dash, 8.0, 30.0, 0.0)
                    .zone(ZoneKind::GroundAoE, 2.2, 0.25, true),
            ),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Kestrel,
        "Kestrel",
        [Some(52), None, None],
        SlotWireSpec::with_cd_var("Ability__Kestrel__A", "RELOAD_TIME", cd1(2.4))
            .proj(DIR, 30.0, 10.0, 0.6)
            .muzzle("CenterBody")
            .charges(),
        SlotWireSpec::new("Ability__Kestrel__B", [10.0, 10.0, 10.0, 10.0, 8.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::KestrelTrap,
                primary_buff: Some(670),
                secondary_buff: Some(671),
                duration_seconds: 12.0,
                self_anchored: true,
            })
            .hit(hit_cc(CcKind::Stun, 1.2, None)),
        SlotWireSpec::new("Ability__Kestrel__C", cd3(50.0, 40.0, 30.0)).hit(hit_cc(
            CcKind::Reveal,
            3.0,
            None,
        )),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Kinetic,
        "Kinetic",
        [Some(145), None, Some(147)],
        SlotWireSpec::new("Ability__Kinetic__A", [3.0, 2.8, 2.6, 2.4, 2.0])
            .proj(POINT_PROJ, 24.0, 11.0, 0.3)
            .muzzle("Aemit")
            .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Kinetic__B", [20.0, 18.0, 16.0, 14.0, 12.0]).motion(
            MotionKind::Dash,
            4.5,
            20.0,
            0.0,
        ),
        SlotWireSpec::new("Ability__Kinetic__C", cd3(80.0, 70.0, 60.0))
            .proj(TRACKED, 35.0, 20.0, 0.4)
            .muzzle("CenterBody")
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Koshka,
        "Koshka",
        [None, None, None],
        SlotWireSpec::new("Ability__Koshka__A", [6.0, 6.0, 6.0, 6.0, 5.5])
            .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.3,
            )]),
        SlotWireSpec::new("Ability__Koshka__B", [6.0, 6.0, 6.0, 6.0, 5.0])
            .zone(ZoneKind::GroundAoE, 3.9, 0.35, true)
            .buffs(&[
                buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5),
                buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
            ]),
        SlotWireSpec::new("Ability__Koshka__C", cd3(80.0, 65.0, 50.0))
            .motion(MotionKind::Dash, 6.0, 26.0, 0.0)
            .zone(ZoneKind::ChannelZone, 2.2, 1.8, false)
            .hit(hit_cc(CcKind::Stun, 1.8, None))
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Miho,
        "Miho",
        [None, Some(211), Some(211)],
        SlotWireSpec::new("Ability__Miho__A", [18.0, 17.5, 17.0, 16.5, 16.0])
            .motion(MotionKind::Dash, 9.0, 28.0, 0.0)
            .zone(ZoneKind::GroundAoE, 2.5, 0.3, true)
            .buffs(&[buff_fly(
                BuffTarget::SelfCaster,
                BuffKind::CleanseImmune,
                0.8,
                FlyoutKind::Cleansed,
            )]),
        SlotWireSpec::new("Ability__Miho__B", [12.0, 11.0, 10.0, 9.0, 5.0])
            .proj(PIERCE, 22.0, 9.0, 1.5)
            .muzzle("B_L1")
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::MihoBWave,
                primary_buff: Some(1245),
                secondary_buff: None,
                duration_seconds: 1.0,
                self_anchored: false,
            })
            .recast(RecastWireSpec::new(3.0, 3).cd_on_recast().motion(
                MotionKind::Dash,
                9.0,
                26.0,
                0.0,
            )),
        SlotWireSpec::new("Ability__Miho__C", cd3(90.0, 80.0, 70.0))
            .proj(PIERCE, 26.0, 25.0, 2.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::MihoCCenterWave,
                primary_buff: Some(1245),
                secondary_buff: None,
                duration_seconds: 1.0,
                self_anchored: false,
            })
            .hit(hit_cc(CcKind::Stun, 1.5, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Reza,
        "Reza",
        [Some(87), None, None],
        SlotWireSpec::new("Ability__Reza__A", [5.0, 4.5, 4.0, 3.5, 3.0])
            .proj(DIR, 15.0, 9.5, 1.0)
            .muzzle("CenterBody"),
        SlotWireSpec::new("Ability__Reza__B", [15.0, 14.0, 13.0, 12.0, 10.0])
            .motion(MotionKind::Dash, 6.0, 24.0, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0)])
            .charges(),
        SlotWireSpec::new("Ability__Reza__C", cd3(90.0, 70.0, 50.0))
            .motion(MotionKind::Blink, 7.5, 28.0, 0.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::RezaCWarningIndicator,
                primary_buff: None,
                secondary_buff: None,
                duration_seconds: 0.8,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 4.0, 0.8, false)
            .buffs(&[
                buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::Untargetable,
                    0.8,
                    FlyoutKind::Invulnerable,
                ),
                buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 5.0),
            ]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Ringo,
        "Ringo",
        [Some(93), None, Some(94)],
        SlotWireSpec::new("Ability__Ringo__A", [9.0, 8.5, 8.0, 7.5, 7.0])
            .proj(TRACKED, 26.0, 8.0, 0.8)
            .muzzle("Projectile_RightHandThrow")
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Ringo__B", cd1(8.0)).buffs(&[buff_stat(
            BuffTarget::SelfCaster,
            BuffKind::AttackSpeed,
            4.0,
            StatModKind::AttackSpeed,
            0.5,
        )]),
        SlotWireSpec::new("Ability__Ringo__C", cd3(90.0, 80.0, 70.0))
            .proj(TRACKED, 18.0, 13.0, 2.2)
            .muzzle("Projectile_HeartOfTheMatter_Mouth")
            .zone(ZoneKind::GroundAoE, 3.0, 3.0, false)
            .hit(hit_cc(CcKind::Reveal, 3.0, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Saw,
        "SAW",
        [None, Some(101), None],
        SlotWireSpec::new("Ability__SAW__A", [13.0, 12.0, 11.0, 10.0, 9.0]).buffs(&[
            buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                4.0,
                StatModKind::MoveSpeedAmplifier,
                0.4,
            ),
            buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
        ]),
        SlotWireSpec::new("Ability__SAW__B", [15.0, 15.0, 15.0, 15.0, 13.0])
            .proj(PIERCE, 28.0, 10.5, 1.8)
            .muzzle("GunMuzzleTip_Attack")
            .zone(ZoneKind::ChannelZone, 4.5, 2.0, true)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed)))
            .channel(),
        SlotWireSpec::new("Ability__SAW__C", cd3(25.0, 20.0, 15.0))
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::EmpowerAttacks,
                6.0,
                StatModKind::WeaponPower,
                40.0,
            )])
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Silvernail,
        "Silvernail",
        [None, Some(182), Some(183)],
        SlotWireSpec::new("Ability__Silvernail__A", [8.0, 8.0, 8.0, 8.0, 7.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::SilvernailGroundedBolt,
                primary_buff: None,
                secondary_buff: None,
                duration_seconds: 12.0,
                self_anchored: false,
            })
            .hit(hit_cc(CcKind::Silence, 1.5, None))
            .charges(),
        SlotWireSpec::new("Ability__Silvernail__B", [8.0, 7.5, 7.0, 6.5, 5.0])
            .muzzle("Projectile_B")
            .zone(ZoneKind::GroundAoE, 4.0, 2.5, false)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Silvernail__C", cd3(60.0, 45.0, 30.0))
            .proj(POINT_PROJ, 22.0, 9.0, 0.3)
            .hit(hit_kb(Some((CcKind::Stun, 1.2)), 4.5, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Sayoc,
        "Sayoc",
        [None, None, None],
        SlotWireSpec::new("Ability__Taka__A", [9.0, 9.0, 9.0, 9.0, 7.5])
            .motion(MotionKind::Dash, 4.5, 22.0, 1.2)
            .buffs(&[buff_fly(
                BuffTarget::SelfCaster,
                BuffKind::Untargetable,
                0.5,
                FlyoutKind::Invulnerable,
            )]),
        SlotWireSpec::new("Ability__Taka__B", [12.0, 12.0, 12.0, 12.0, 10.0]),
        SlotWireSpec::new("Ability__Taka__C", cd3(20.0, 17.5, 15.0))
            .motion(MotionKind::Dash, 8.0, 80.0, 0.0)
            .hit(hit_cc(CcKind::MortalWound, 3.0, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Vox,
        "Vox",
        [Some(119), None, Some(120)],
        SlotWireSpec::new("Ability__Vox__A", [7.0, 6.5, 6.0, 5.5, 4.0])
            .motion(MotionKind::Dash, 3.8, 22.0, 0.0)
            .proj(TRACKED, 10.0, 6.0, 0.8)
            .muzzle("BasicAttack_RightHand"),
        SlotWireSpec::new("Ability__Vox__B", [8.0, 8.0, 8.0, 8.0, 6.0])
            .zone(ZoneKind::GroundAoE, 8.0, 0.5, true)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Vox__C", cd3(70.0, 60.0, 50.0))
            .proj(PIERCE, 30.0, 12.0, 0.3)
            .muzzle("BasicAttack_RightHand")
            .zone(ZoneKind::DelayedBlast, 3.5, 0.8, false)
            .hit(hit_cc(CcKind::Silence, 1.4, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Ylva,
        "Ylva",
        [Some(192), None, None],
        SlotWireSpec::new("Ability__Ylva__A", [8.0, 7.5, 7.0, 6.5, 6.0])
            .recast(RecastWireSpec::new(6.0, 1).cd_on_recast())
            .muzzle("ChargedAttack_Spawn")
            .hit(hit_cc(CcKind::Stun, 1.0, None)),
        SlotWireSpec::new("Ability__Ylva__B", [10.0, 9.5, 9.0, 8.5, 8.0]).motion(
            MotionKind::Dash,
            7.5,
            20.0,
            0.0,
        ),
        SlotWireSpec::new("Ability__Ylva__C", cd3(25.0, 20.0, 15.0))
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::YlvaTrap,
                primary_buff: Some(1051),
                secondary_buff: Some(1052),
                duration_seconds: 20.0,
                self_anchored: false,
            })
            .zone(ZoneKind::Trap, 3.2, 20.0, false)
            .hit(hit_cc(CcKind::Root, 1.5, Some(FlyoutKind::Rooted)))
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Adagio,
        "Adagio",
        [None, None, None],
        SlotWireSpec::new("Ability__Adagio__A", [12.0, 11.0, 10.0, 9.0, 8.0])
            .zone(ZoneKind::GroundAoE, 4.2, 3.0, false)
            .buffs(&[
                buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 3.0),
                buff(BuffTarget::SelfCaster, BuffKind::Speed, 1.5),
            ])
            .hit(hit_heal(Some((CcKind::Slow, 1.5)))),
        SlotWireSpec::new("Ability__Adagio__B", cd1(9.0)).buffs(&[buff_stat(
            BuffTarget::AllyOrSelf,
            BuffKind::EmpowerAttacks,
            6.0,
            StatModKind::WeaponPower,
            35.0,
        )]),
        SlotWireSpec::new("Ability__Adagio__C", cd3(100.0, 80.0, 60.0))
            .zone(ZoneKind::DelayedBlast, 9.0, 2.0, true)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.0)])
            .hit(hit_cc(CcKind::Stun, 2.0, None))
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Ardan,
        "Ardan",
        [None, None, None],
        SlotWireSpec::new("Ability__Ardan__A", [17.0, 16.0, 15.0, 14.0, 12.0])
            .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
            .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
            .buffs(&[
                buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0),
                buff_stat(
                    BuffTarget::AllyOrSelf,
                    BuffKind::Speed,
                    1.5,
                    StatModKind::MoveSpeedAmplifier,
                    0.3,
                ),
            ])
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Ardan__B", [20.0, 19.0, 18.0, 17.0, 16.0])
            .motion(MotionKind::Dash, 7.0, 26.0, 0.0)
            .hit(hit_kb(None, 2.0, None)),
        SlotWireSpec::new("Ability__Ardan__C", cd3(120.0, 105.0, 90.0))
            .motion(MotionKind::Dash, 8., 8., 0.)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::ArdanArenaWarningIndicator,
                primary_buff: Some(522),
                secondary_buff: None,
                duration_seconds: 1.1,
                self_anchored: false,
            })
            .zone(ZoneKind::RingArena, 7., 6., false),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Catherine,
        "Catherine",
        [None, None, None],
        SlotWireSpec::new("Ability__Catherine__A", [16.0, 15.0, 14.0, 13.0, 12.0])
            .buffs(&[
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    3.0,
                    StatModKind::MoveSpeedAmplifier,
                    0.35,
                ),
                buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
            ])
            .hit(hit_cc(CcKind::Stun, 1.0, None)),
        SlotWireSpec::new("Ability__Catherine__B", [13.0, 12.5, 12.0, 11.5, 11.0])
            .zone(ZoneKind::GroundAoE, 4.2, 3.5, true)
            .buffs(&[buff_fly(
                BuffTarget::SelfCaster,
                BuffKind::Barrier,
                3.5,
                FlyoutKind::Blocked,
            )]),
        SlotWireSpec::new("Ability__Catherine__C", cd3(90.0, 80.0, 70.0))
            .zone(ZoneKind::GroundAoE, 4.0, 0.4, false)
            .hit(hit_kb(Some((CcKind::Silence, 2.5)), 2.0, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Churnwalker,
        "Churnwalker",
        [Some(20), None, None],
        SlotWireSpec::new("Ability__Churnwalker__A", [5.0, 4.5, 4.0, 3.5, 3.0])
            .proj(DIR, 26.0, 9.5, 1.0)
            .muzzle("CenterBody")
            .zone(ZoneKind::Tether, 9.5, 4.5, true),
        SlotWireSpec::new("Ability__Churnwalker__B", cd1(8.0))
            .zone(ZoneKind::GroundAoE, 6.0, 0.4, true)
            .hit(hit_kb(None, -3.5, None)),
        SlotWireSpec::new("Ability__Churnwalker__C", cd3(80.0, 70.0, 60.0))
            .motion(MotionKind::Dash, 12.0, 26.0, 1.5)
            .hit(hit_cc(CcKind::Stun, 1.5, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Flicker,
        "Flicker",
        [None, None, None],
        SlotWireSpec::new("Ability__Flicker__A", [6.0, 5.5, 5.0, 4.5, 4.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::FlickerFairyTrap,
                primary_buff: Some(794),
                secondary_buff: None,
                duration_seconds: 2.0,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 2.0, 2.0, false)
            .hit(hit_cc(CcKind::Root, 1.8, Some(FlyoutKind::Rooted))),
        SlotWireSpec::new("Ability__Flicker__B", [12.0, 11.0, 10.0, 9.0, 7.0])
            .zone(ZoneKind::GroundAoE, 4.0, 3.0, true)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Flicker__C", cd3(100.0, 80.0, 60.0)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Fortress,
        "Fortress",
        [None, None, None],
        SlotWireSpec::new("Ability__Fortress__A", [10.0, 9.5, 9.0, 8.5, 8.0])
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.4,
            )])
            .hit(hit_cc(CcKind::Slow, 1.0, None)),
        SlotWireSpec::new("Ability__Fortress__B", [10.0, 9.5, 9.0, 8.5, 8.0]).hit(hit_cc(
            CcKind::MortalWound,
            2.5,
            Some(FlyoutKind::Slowed),
        )),
        SlotWireSpec::new("Ability__Fortress__C", cd3(120.0, 110.0, 100.0))
            .zone(ZoneKind::GroundAoE, 5.0, 10.0, true)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 8.0)]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Grace,
        "Grace",
        [None, None, None],
        SlotWireSpec::new("Ability__Grace__A", [12.0, 12.0, 12.0, 12.0, 10.0])
            .motion(MotionKind::Dash, 7.0, 26.0, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::DamageReduction, 2.5)])
            .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed)))
            .charges(),
        SlotWireSpec::new("Ability__Grace__B", [10.0, 10.0, 10.0, 10.0, 8.0])
            .zone(ZoneKind::DelayedBlast, 3.5, 0.8, true)
            .hit(hit_cc(CcKind::Stun, 1.3, None)),
        SlotWireSpec::new("Ability__Grace__C", cd3(80.0, 70.0, 60.0))
            .buffs(&[
                buff(BuffTarget::AllyOrSelf, BuffKind::DamageReduction, 1.8),
                buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 1.8),
            ])
            .hit(hit_heal(None))
            .channel()
            .resets(RESET_AB),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Lance,
        "Lance",
        [None, None, None],
        SlotWireSpec::new("Ability__Lance__A", [11.0, 10.0, 9.0, 8.0, 6.0])
            .motion(
                MotionKind::Dash,
                LANCE_IMPALE_RANGE,
                LANCE_IMPALE_RANGE / LANCE_IMPALE_SECONDS,
                0.0,
            )
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::LanceALandingIndicator,
                primary_buff: Some(753),
                secondary_buff: None,
                duration_seconds: LANCE_IMPALE_SECONDS,
                self_anchored: false,
            })
            .hit(hit_cc(CcKind::Root, 1.2, Some(FlyoutKind::Rooted))),
        SlotWireSpec::new("Ability__Lance__B", [9.0, 8.5, 8.0, 7.5, 7.0])
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::DamageReduction, 2.)])
            .hit(hit_kb(Some((CcKind::Stun, 1.1)), 4.2, None)),
        SlotWireSpec::new("Ability__Lance__C", cd3(5.0, 4.0, 3.0))
            .motion(
                MotionKind::Dash,
                LANCE_ROLL_DISTANCE,
                LANCE_ROLL_DISTANCE / LANCE_ROLL_SECONDS,
                0.0,
            )
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 2.0)]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Lorelai,
        "Lorelai",
        [None, Some(130), None],
        // ARAL 04. Fish Food places the warning at once. Splashdown
        // alone fires a point projectile with the selected aim height.
        SlotWireSpec::new("Ability__Lorelai__A", [12.0, 11.5, 11.0, 10.5, 10.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::LorelaiFishFood,
                primary_buff: Some(949),
                secondary_buff: None,
                duration_seconds: 0.8,
                self_anchored: false,
            })
            .zone(ZoneKind::DelayedBlast, 2.4, 0.8, false)
            .hit(hit_cc(CcKind::Stun, 1.2, None)),
        SlotWireSpec::new("Ability__Lorelai__B", [10.0, 9.0, 8.0, 7.0, 5.0])
            .proj(POINT_PROJ, 22.0, 9.0, 3.2)
            .muzzle("CenterBody")
            .zone(ZoneKind::GroundAoE, 3.2, 6.0, false)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed)))
            .charges(),
        SlotWireSpec::new("Ability__Lorelai__C", cd3(90.0, 75.0, 60.0)).buffs(&[
            buff_fly(
                BuffTarget::AllyOrSelf,
                BuffKind::CleanseImmune,
                0.6,
                FlyoutKind::Cleansed,
            ),
            buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 4.0),
        ]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Lyra,
        "Lyra",
        [Some(67), None, None],
        SlotWireSpec::new("Ability__Lyra__A", [14.0, 13.0, 12.0, 11.0, 10.0])
            .proj(POINT_PROJ, LYRA_SIGIL_TRAVEL_SPEED, 12.0, 3.5)
            .muzzle("CenterBody")
            .zone(ZoneKind::GroundAoE, 3.5, 4.0, false)
            .buffs(&[buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 4.0)])
            .hit(hit_heal(None))
            .recast(
                RecastWireSpec::new(4.0, 1)
                    .zone(ZoneKind::DelayedBlast, 3.5, 0.05, false)
                    .hit(hit_heal(Some((CcKind::Slow, 1.0))))
                    .buffs(&[buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        1.5,
                        StatModKind::MoveSpeedAmplifier,
                        0.25,
                    )]),
            ),
        SlotWireSpec::new("Ability__Lyra__B", [18.0, 17.0, 16.0, 15.0, 12.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::LyraBulwark,
                primary_buff: Some(709),
                secondary_buff: None,
                duration_seconds: 2.5,
                self_anchored: true,
            })
            .zone(ZoneKind::RingArena, 5.5, 3., true)
            .hit(hit_cc(CcKind::Silence, 1.5, Some(FlyoutKind::Blocked))),
        SlotWireSpec::new("Ability__Lyra__C", cd3(90.0, 80.0, 70.0))
            .motion(MotionKind::Blink, 20.0, 40.0, 0.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::LyraPortal,
                primary_buff: Some(703),
                secondary_buff: None,
                duration_seconds: 3.5,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 2.5, 3.5, false)
            .buffs(&[buff_stat(
                BuffTarget::AllAllies,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.25,
            )]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Phinn,
        "Phinn",
        [None, None, Some(85)],
        SlotWireSpec::new("Ability__Phinn__A", [10.0, 9.0, 8.0, 7.0, 6.0]).hit(hit_cc(
            CcKind::Stun,
            1.2,
            None,
        )),
        SlotWireSpec::new("Ability__Phinn__B", [10.0, 9.5, 9.0, 8.5, 8.0])
            .buffs(&[buff(BuffTarget::AllAllies, BuffKind::FortifiedHealth, 3.5)])
            .hit(hit_kb(None, -3.0, None)),
        SlotWireSpec::new("Ability__Phinn__C", cd3(90.0, 75.0, 60.0))
            .proj(PIERCE, 27.0, 14.0, 1.5)
            .muzzle("C_Hook_Start")
            .hit(hit_kb(Some((CcKind::Slow, 1.5)), -9.0, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Viola,
        "Viola",
        [Some(209), Some(210), None],
        SlotWireSpec::new("Ability__Viola__A", [4.0, 4.0, 4.0, 4.0, 3.0])
            .proj(TRACKED, 24.0, 11.0, 1.0)
            .muzzle("CenterBody")
            .buffs(&[buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0)])
            .charges(),
        SlotWireSpec::new("Ability__Viola__B", [4.0, 4.0, 4.0, 4.0, 3.0])
            .proj(DIR, 22.0, 11.0, 1.1)
            .muzzle("CenterBody")
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed)))
            .charges(),
        SlotWireSpec::new("Ability__Viola__C", cd3(22.0, 18.0, 14.0))
            .zone(ZoneKind::GroundAoE, 6.5, 1.5, true)
            .buffs(&[buff_fly(
                BuffTarget::AllAllies,
                BuffKind::CleanseImmune,
                2.0,
                FlyoutKind::Cleansed,
            )])
            .hit(hit_cc(CcKind::Sleep, 1.5, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Yates,
        "Yates",
        [Some(185), None, None],
        SlotWireSpec::new("Ability__Yates__A", [18.0, 17.0, 16.0, 15.0, 12.0])
            .proj(DIR, 26.0, 9.5, 1.0)
            .muzzle("HookLocator")
            .hit(hit_kb(Some((CcKind::Stun, 0.8)), -7.5, None)),
        SlotWireSpec::new("Ability__Yates__B", [16.0, 15.0, 14.0, 13.0, 11.0])
            .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.3,
            )])
            .hit(hit_cc(CcKind::Stun, 1.0, None)),
        SlotWireSpec::new("Ability__Yates__C", cd3(100.0, 90.0, 80.0))
            .motion(MotionKind::Blink, 180.0, 45.0, 3.5)
            .zone(ZoneKind::DelayedBlast, 4.5, 1.5, false)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 3.0)])
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed)))
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Hero057,
        "Hero057",
        [Some(184), None, None],
        SlotWireSpec::new("Ability__Hero057__A", [12.0, 11.0, 10.0, 9.0, 8.0])
            .proj(DIR, 22.0, 9.5, 1.1)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Hero057__B", [20.0, 18.0, 16.0, 14.0, 12.0])
            .motion(MotionKind::Dash, 6.0, 24.0, 0.0)
            .buffs(&[buff_fly(
                BuffTarget::AllyOrSelf,
                BuffKind::Barrier,
                2.5,
                FlyoutKind::Invulnerable,
            )])
            .recast(RecastWireSpec::new(2.5, 2).motion(MotionKind::Dash, 6.0, 24.0, 1.5)),
        SlotWireSpec::new("Ability__Hero057__C", cd3(60.0, 59.85, 59.7))
            .zone(ZoneKind::GroundAoE, 4.0, 3.0, true)
            .buffs(&[buff(BuffTarget::AllAllies, BuffKind::DamageReduction, 3.0)]),
    )
    .non_playable(),
    HeroAbilityProfile::new(
        EntityTemplate::Hero062,
        "Hero062",
        [Some(214), None, None],
        SlotWireSpec::new("Ability__Hero062__A", cd1(1.0)).proj(DIR, 20.0, 8.0, 1.1),
        SlotWireSpec::new("Ability__Hero062__B", cd1(1.0))
            .motion(MotionKind::Blink, 5.5, 25.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.25,
            )]),
        SlotWireSpec::new("Ability__Hero062__C", cd3(1.0, 1.0, 1.0)).zone(
            ZoneKind::GroundAoE,
            3.5,
            1.5,
            false,
        ),
    )
    .non_playable(),
    HeroAbilityProfile::new(
        EntityTemplate::Hero999,
        "Hero999",
        [Some(215), Some(216), None],
        SlotWireSpec::new("Ability__Hero999__A", cd1(1.0))
            .proj(DIR, 20.0, 8.0, 1.1)
            .muzzle("CenterBody"),
        SlotWireSpec::new("Ability__Hero999__B", cd1(1.0))
            .motion(MotionKind::Blink, 5.5, 25.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.25,
            )]),
        SlotWireSpec::new("Ability__Hero999__C", cd3(1.0, 1.0, 1.0)).zone(
            ZoneKind::GroundAoE,
            3.5,
            1.5,
            false,
        ),
    )
    .non_playable(),
    HeroAbilityProfile::new(
        EntityTemplate::LanceBallLance,
        "LanceBall_Lance",
        [Some(218), Some(219), None],
        SlotWireSpec::new("Ability__LanceBall_Lance__A", cd1(6.0))
            .proj(DIR, 20.0, 8.0, 1.1)
            .muzzle("FireBall")
            .recast(
                RecastWireSpec::new(3.0, 3)
                    .motion(MotionKind::Dash, 6.0, 22.0, 0.0)
                    .proj(DIR, 24.0, 10.0, 1.0),
            ),
        SlotWireSpec::new("Ability__LanceBall_Lance__B", cd1(10.0))
            .proj(PIERCE, 22.0, 4.5, 2.0)
            .hit(hit_kb(None, 5.0, None)),
        SlotWireSpec::new("Ability__LanceBall_Lance__C", cd3(4.0, 4.0, 4.0)).motion(
            MotionKind::Dash,
            5.0,
            24.0,
            0.0,
        ),
    )
    .non_playable(),
    HeroAbilityProfile::new(
        EntityTemplate::Celeste,
        "Celeste",
        [None, None, Some(18)],
        SlotWireSpec::new("Ability__Celeste__A", [2.8, 2.6, 2.4, 2.2, 1.8])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::CelesteStar,
                primary_buff: Some(528),
                secondary_buff: None,
                duration_seconds: 4.0,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 2.0, 4.0, false),
        SlotWireSpec::new("Ability__Celeste__B", [14.0, 13.0, 12.0, 11.0, 9.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::CelesteCore,
                primary_buff: Some(534),
                secondary_buff: None,
                duration_seconds: 0.85,
                self_anchored: false,
            })
            .zone(ZoneKind::DelayedBlast, 2.0, 0.85, false)
            .hit(hit_cc(CcKind::Stun, 1.2, None)),
        SlotWireSpec::new("Ability__Celeste__C", cd3(70.0, 65.0, 60.0))
            .proj(PIERCE, 24.0, 150.0, 2.2)
            .muzzle("C_Lead"),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Ishtar,
        "Ishtar",
        [Some(205), None, None],
        SlotWireSpec::new("Ability__Ishtar__A", [15.0, 14.0, 13.0, 12.0, 9.0])
            .proj(PIERCE, 22.0, 8.0, 1.1)
            .muzzle("CenterBody")
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Ishtar__B", [12.0, 11.5, 11.0, 10.5, 9.0])
            .zone(ZoneKind::GroundAoE, 3.5, 0.5, true)
            .hit(hit_kb(
                Some((CcKind::Slow, 1.0)),
                -2.5,
                Some(FlyoutKind::Slowed),
            )),
        SlotWireSpec::new("Ability__Ishtar__C", cd3(85.0, 75.0, 65.0))
            .zone(ZoneKind::GroundAoE, 4.5, 10.0, true)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 10.0)]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Karas,
        "Karas",
        [Some(226), None, Some(227)],
        SlotWireSpec::new("Ability__Karas__A", [12.0, 11.0, 10.0, 9.0, 8.0])
            .proj(PIERCE, 24.0, 10.0, 1.1)
            .muzzle("Ability01_BladeShot"),
        SlotWireSpec::new("Ability__Karas__B", [13.0, 12.0, 11.0, 10.0, 9.0])
            .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::Speed,
                2.0,
                StatModKind::MoveSpeedAmplifier,
                0.3,
            )]),
        SlotWireSpec::new("Ability__Karas__C", cd3(70.0, 60.0, 50.0))
            .proj(DIR, 32.0, 10.0, 1.1)
            .muzzle("Ability03_FanShot")
            .zone(ZoneKind::ChannelZone, 5.5, 2.5, true)
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Magnus,
        "Magnus",
        [Some(138), Some(140), None],
        SlotWireSpec::new("Ability__Magnus__A", [6.0, 6.0, 6.0, 6.0, 4.0])
            .proj(DIR, 20.0, 12.0, 0.9)
            .muzzle("A_Projectile"),
        SlotWireSpec::new("Ability__Magnus__B", [14.0, 13.0, 12.0, 11.0, 10.0])
            .proj(PIERCE, 20.0, 10.0, 1.3)
            .muzzle("A_Projectile")
            .hit(hit_cc(CcKind::Stun, 1.3, None)),
        SlotWireSpec::new("Ability__Magnus__C", cd3(90.0, 75.0, 60.0)).zone(
            ZoneKind::DelayedBlast,
            4.0,
            1.0,
            false,
        ),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Malene,
        "Malene",
        [Some(76), None, None],
        SlotWireSpec::new("Ability__Malene__A1", [16.0, 15.0, 14.0, 13.0, 12.0])
            .proj(DIR, 22.0, 9.0, 0.9)
            .muzzle("CenterBody")
            .hit(hit_cc(CcKind::Root, 1.4, Some(FlyoutKind::Rooted))),
        SlotWireSpec::new("Ability__Malene__B1", cd1(12.0)).buffs(&[
            buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0),
            buff_stat(
                BuffTarget::AllyOrSelf,
                BuffKind::Speed,
                3.0,
                StatModKind::MoveSpeedAmplifier,
                0.25,
            ),
        ]),
        SlotWireSpec::new("Ability__Malene__C1", [6.0, 5.0, 4.0, 3.0, 2.0]).buffs(&[buff(
            BuffTarget::SelfCaster,
            BuffKind::FormSwap,
            1.5,
        )]),
    )
    .with_alt([
        SlotWireSpec::new("Ability__Malene__A2", [10.0, 9.5, 9.0, 8.5, 8.0])
            .proj(PIERCE, 22.0, 9.0, 1.5)
            .muzzle("CenterBody")
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Malene__B2", [20.0, 19.0, 18.0, 17.0, 14.0])
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::MaleneShadowBurst,
                primary_buff: Some(883),
                secondary_buff: None,
                duration_seconds: 1.4,
                self_anchored: true,
            })
            .zone(ZoneKind::GroundAoE, 3.0, 1.4, true)
            .buffs(&[buff_fly(
                BuffTarget::SelfCaster,
                BuffKind::Untargetable,
                1.4,
                FlyoutKind::Invulnerable,
            )]),
        SlotWireSpec::new("Ability__Malene__C2", [6.0, 5.0, 4.0, 3.0, 2.0]).buffs(&[buff(
            BuffTarget::SelfCaster,
            BuffKind::FormSwap,
            1.5,
        )]),
    ]),
    HeroAbilityProfile::new(
        EntityTemplate::Petal,
        "Petal",
        [Some(83), None, None],
        SlotWireSpec::new("Ability__Petal__A", cd1(2.0))
            .proj(POINT_PROJ, 20.0, 6.0, 1.5)
            .muzzle("GunMuzzle")
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::PetalSeed,
                primary_buff: Some(430),
                secondary_buff: None,
                duration_seconds: 30.0,
                self_anchored: false,
            })
            .zone(ZoneKind::Trap, 1.5, 45.0, false)
            .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Petal__B", [15.0, 14.5, 14.0, 13.5, 12.0])
            .motion(MotionKind::Blink, 6.5, 24.0, 1.6)
            .buffs(&[
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::StatBoost,
                    5.0,
                    StatModKind::CrystalPower,
                    30.0,
                ),
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::StatBoost,
                    5.0,
                    StatModKind::WeaponPower,
                    30.0,
                ),
            ]),
        SlotWireSpec::new("Ability__Petal__C", cd3(30.0, 25.0, 20.0))
            .zone(ZoneKind::GroundAoE, 5.0, 0.5, true)
            .hit(hit_heal(Some((CcKind::Slow, 1.0))))
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Samuel,
        "Samuel",
        [Some(98), None, Some(100)],
        SlotWireSpec::new("Ability__Samuel__A", [4.0, 4.0, 4.0, 4.0, 3.0])
            .proj(DIR, 22.0, 10.0, 1.0)
            .muzzle("CenterBody"),
        SlotWireSpec::new("Ability__Samuel__B", cd1(26.0))
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::SamuelDarkField,
                primary_buff: Some(767),
                secondary_buff: None,
                duration_seconds: 8.0,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 4.0, 8.0, false)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::HealOverTime, 4.0)]),
        SlotWireSpec::new("Ability__Samuel__C", cd3(90.0, 75.0, 60.0))
            .proj(POINT_PROJ, 18.0, 12.0, 4.0)
            .muzzle("OverHead")
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::SamuelNightmareWarning,
                primary_buff: Some(770),
                secondary_buff: None,
                duration_seconds: 1.1,
                self_anchored: false,
            })
            .zone(ZoneKind::DelayedBlast, 4.0, 1.1, false)
            .hit(hit_cc(CcKind::Sleep, 2.2, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Skaarf,
        "Hero010",
        // 107 belongs to the Flaming Sludge A override (ARAL 07).
        [Some(104), None, None],
        SlotWireSpec::new("Ability__Skaarf__A", [6.0, 5.5, 5.0, 4.5, 4.0])
            .proj(PIERCE, 14.5, 11.5, 1.0)
            .muzzle("CenterBody"),
        SlotWireSpec::new("Ability__Skaarf__B", [9.0, 8.5, 8.0, 7.5, 6.0])
            .zone(ZoneKind::GroundAoE, 3.2, 8.0, false)
            .hit(hit_cc(CcKind::Slow, 0.4, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Skaarf__C", cd3(90.0, 75.0, 60.0))
            .zone(ZoneKind::ChannelZone, 7.5, 3.0, true)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 3.0)])
            .channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Skye,
        "Skye",
        [Some(110), Some(111), None],
        SlotWireSpec::new("Ability__Skye__A", [6.0, 6.0, 6.0, 6.0, 5.0])
            .proj(DIR, 16.0, 9.0, 1.3)
            .muzzle("Barrage_Projectile")
            .channel(),
        SlotWireSpec::new("Ability__Skye__B", [16.0, 14.0, 12.0, 10.0, 6.0])
            .motion(MotionKind::Dash, 10.0, 18.0, 0.0)
            .proj(POINT_PROJ, 0.0, 10.0, 2.2)
            .muzzle("RocketPod_L"),
        SlotWireSpec::new("Ability__Skye__C", cd3(30.0, 24.0, 18.0))
            .hit(hit_cc(CcKind::Stun, 0.5, None))
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Varya,
        "Varya",
        [Some(132), None, None],
        SlotWireSpec::new("Ability__Varya__A", [7.0, 6.5, 6.0, 5.5, 4.5])
            .proj(POINT_PROJ, 30.0, 12.0, 1.1)
            .muzzle("SpearThrow"),
        SlotWireSpec::new("Ability__Varya__B", [24.0, 23.0, 22.0, 21.0, 20.0])
            .motion(MotionKind::Blink, 6.5, 26.0, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.0)])
            .recast(RecastWireSpec::new(2.5, 5).cd_on_recast().motion(
                MotionKind::Blink,
                6.5,
                26.0,
                0.0,
            )),
        SlotWireSpec::new("Ability__Varya__C", cd3(90.0, 75.0, 60.0)).zone(
            ZoneKind::DelayedBlast,
            4.0,
            1.6,
            false,
        ),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Warhawk,
        "Warhawk",
        [Some(199), Some(200), Some(201)],
        SlotWireSpec::new("Ability__Warhawk__A", [12.0, 11.5, 11.0, 10.5, 9.0])
            .proj(DIR, 22.0, 9.0, 1.2)
            .muzzle("GunEmpowered")
            .motion(MotionKind::BackwardHop, 3.5, 18.0, 0.8),
        SlotWireSpec::new("Ability__Warhawk__B", [20.0, 19.0, 18.0, 17.0, 15.0])
            .proj(POINT_PROJ, 20.0, 9.0, 2.8)
            .muzzle("CenterBody")
            .zone(ZoneKind::GroundAoE, 2.8, 3.5, false)
            .recast(
                RecastWireSpec::new(3.5, 3)
                    .zone(ZoneKind::DelayedBlast, 2.8, 0.05, false)
                    .hit(hit_kb(Some((CcKind::Stun, 1.0)), 3.5, None)),
            ),
        SlotWireSpec::new("Ability__Warhawk__C", cd3(70.0, 65.0, 60.0))
            .proj(POINT_PROJ, 20.0, 18.0, 4.5)
            .muzzle("GunEmpoweredHigher")
            .recast(RecastWireSpec::new(1.2, 5))
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::WarhawkCWarning,
                primary_buff: None,
                secondary_buff: None,
                duration_seconds: 0.8,
                self_anchored: false,
            })
            .zone(ZoneKind::GroundAoE, 4.5, 5.0, false)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Amael,
        "Amael",
        // Super Punch has a self-targeted charge and a directional release.
        // The moving caster owns both tracked attacks (214 / 213). Their
        // movement and hits come from simulation events, not a second shot.
        [None, None, None],
        SlotWireSpec::new("Ability__Amael__A", [14.0, 13.0, 12.0, 11.0, 8.0])
            .recast(RecastWireSpec::new(5.0, 3).cd_on_recast()),
        SlotWireSpec::new("Ability__Amael__B", [8.0, 7.5, 7.0, 6.5, 6.0]),
        SlotWireSpec::new("Ability__Amael__C", cd3(80.0, 65.0, 50.0))
            .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
            .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 6.0, 6.0, 1.0)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Alpha,
        "Alpha",
        [Some(4), None, None],
        SlotWireSpec::new("Ability__Alpha__A", [8.0, 7.5, 7.0, 6.5, 6.0])
            .muzzle("EyeLaserShot")
            .motion(MotionKind::Dash, 10.0, 26.0, 0.0)
            .zone(ZoneKind::GroundAoE, 3.0, 0.3, false)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Alpha__B", [5.0, 4.5, 4.0, 3.5, 3.0]).motion(
            MotionKind::Dash,
            5.0,
            16.0,
            0.0,
        ),
        SlotWireSpec::new("Ability__Alpha__C", cd3(85.0, 75.0, 65.0))
            .zone(ZoneKind::DelayedBlast, 4.5, 3.0, true)
            .buffs(&[
                buff(BuffTarget::SelfCaster, BuffKind::Barrier, 3.0),
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    3.0,
                    StatModKind::MoveSpeedAmplifier,
                    0.25,
                ),
            ]),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Baptiste,
        "Baptiste",
        [Some(6), None, Some(8)],
        SlotWireSpec::new("Ability__Baptiste__A", [4.0, 3.8, 3.6, 3.4, 3.0])
            .proj(POINT_PROJ, 17.0, 7.0, 1.0)
            .muzzle("CenterBody")
            .hit(hit_cc(CcKind::Slow, 0.8, Some(FlyoutKind::Slowed))),
        // Ordained's timed 939, centered on the victim at impact, is
        // emitted by the tether event. It doesn't use a 0421 zone.
        SlotWireSpec::new("Ability__Baptiste__B", [17.0, 16.0, 15.0, 14.0, 13.0]),
        SlotWireSpec::new("Ability__Baptiste__C", cd3(80.0, 65.0, 50.0))
            .proj(
                PIERCE,
                crate::baptiste::SHADE_SPEED,
                crate::baptiste::SHADE_RANGE,
                1.75,
            )
            .muzzle(crate::baptiste::SHADE_MUZZLES[0])
            .hit(hit_kb(
                Some((CcKind::Fear, 1.5)),
                4.0,
                Some(FlyoutKind::Feared),
            )),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Blackfeather,
        "Blackfeather",
        [None, None, None],
        SlotWireSpec::new("Ability__Blackfeather__A", [9.0, 8.5, 8.0, 7.5, 7.0])
            .motion(MotionKind::Dash, 6.0, 26.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::AllAllies,
                BuffKind::Speed,
                3.0,
                StatModKind::MoveSpeedAmplifier,
                0.25,
            )]),
        SlotWireSpec::new("Ability__Blackfeather__B", [6.0, 5.5, 5.0, 4.5, 3.5])
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5)])
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Blackfeather__C", cd3(40.0, 30.0, 20.0))
            .motion(MotionKind::Dash, 6., 6. / 0.7, 0.0)
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Glaive,
        "Glaive",
        [Some(21), None, None],
        SlotWireSpec::new("Ability__Glaive__A", [24.0, 22.0, 20.0, 18.0, 14.0])
            .proj(TRACKED, 30.0, 8.0, 1.1)
            .muzzle("CenterBody")
            .motion(MotionKind::Dash, 8.0, 30.0, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 5.0)])
            .hit(hit_kb(Some((CcKind::Stun, 0.8)), 5.5, None)),
        // Twisted Stroke crits on impact. Bloodsong spends existing
        // stacks. Neither cast grants a temporary stat or heal effect.
        SlotWireSpec::new("Ability__Glaive__B", [10.0, 9.0, 8.0, 7.0, 6.0]),
        SlotWireSpec::new("Ability__Glaive__C", cd3(16.0, 16.0, 16.0)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Grumpjaw,
        "Grumpjaw",
        [None, None, None],
        SlotWireSpec::new("Ability__Grumpjaw__A", [12.0, 11.0, 10.0, 9.0, 8.0])
            .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
            .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Grumpjaw__B", cd1(7.0))
            .motion(MotionKind::Dash, 5.0, 24.0, 0.0)
            .buffs(&[buff_stat(
                BuffTarget::SelfCaster,
                BuffKind::AttackSpeed,
                4.0,
                StatModKind::AttackSpeed,
                0.6,
            )]),
        SlotWireSpec::new("Ability__Grumpjaw__C", cd3(70.0, 60.0, 50.0))
            .motion(MotionKind::Dash, 4.0, 22.0, 0.0)
            .hit(hit_kb(
                Some((CcKind::Stun, 2.5)),
                0.0,
                Some(FlyoutKind::Eaten),
            ))
            .recast(RecastWireSpec::new(3.0, 5).hit(hit_bounce(
                Some((CcKind::Slow, 1.0)),
                4.5,
                3.0,
                0.7,
            ))),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Joule,
        "Joule",
        [None, None, None],
        SlotWireSpec::new("Ability__Joule__A", [15.0, 14.0, 13.0, 12.0, 8.0])
            .motion(MotionKind::Dash, 10.0, 22.0, 3.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::JoulePreTarget,
                primary_buff: Some(459),
                secondary_buff: None,
                duration_seconds: 0.8,
                self_anchored: false,
            })
            .hit(hit_bounce(Some((CcKind::Stun, 1.3)), 0.0, 3.0, 0.7)),
        SlotWireSpec::new("Ability__Joule__B", [3.0, 2.8, 2.6, 2.4, 2.0]),
        SlotWireSpec::new("Ability__Joule__C", cd3(80.0, 70.0, 60.0))
            .zone(ZoneKind::ChannelZone, 5.0, 1.5, true)
            .channel()
            .charges(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Kensei,
        "Kensei",
        [None, None, None],
        SlotWireSpec::new("Ability__Kensei__A", [12.0, 11.0, 10.0, 9.0, 7.0])
            .motion(MotionKind::Dash, 3.5, 22.0, 0.0)
            .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
        SlotWireSpec::new("Ability__Kensei__B", [14.0, 12.0, 10.0, 8.0, 6.0]).buffs(&[buff(
            BuffTarget::SelfCaster,
            BuffKind::Barrier,
            2.5,
        )]),
        SlotWireSpec::new("Ability__Kensei__C", cd3(70.0, 55.0, 40.0))
            .motion(MotionKind::Dash, 10.0, 28.0, 0.0)
            .hit(hit_bounce(Some((CcKind::Stun, 1.3)), 2.5, 3.0, 0.7)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Hero009,
        "Hero009",
        [None, None, Some(53)],
        SlotWireSpec::new("Ability__Krul__A", [10.0, 9.5, 9.0, 8.5, 7.0])
            .motion(MotionKind::Dash, 6.0, 22.0, 0.0)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5)]),
        SlotWireSpec::new("Ability__Krul__B", [10.0, 10.0, 10.0, 10.0, 8.0]).hit(hit_heal(None)),
        SlotWireSpec::new("Ability__Krul__C", cd3(80.0, 70.0, 60.0))
            .proj(BOOMERANG, 22.0, 12.0, 1.2)
            .muzzle("ThrowSword")
            .hit(hit_cc(CcKind::Stun, 1.6, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Leo,
        "Leo",
        [None, None, None],
        SlotWireSpec::new("Ability__Leo__A", [8.0, 7.5, 7.0, 6.5, 5.0]).zone(
            ZoneKind::GroundAoE,
            3.8,
            2.5,
            false,
        ),
        SlotWireSpec::new("Ability__Leo__B", [10.0, 9.5, 9.0, 8.5, 8.0])
            .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
            .hit(hit_cc(CcKind::Taunt, 1.3, Some(FlyoutKind::Taunted))),
        // A nearby enemy hero triggers Lion's Fury automatically on release.
        SlotWireSpec::new("Ability__Leo__C", cd3(80.0, 65.0, 50.0))
            .motion(MotionKind::Dash, 6.0, 24.0, 1.8)
            .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 4.0, 3.5, 0.8)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Ozo,
        "Ozo",
        [None, None, None],
        SlotWireSpec::new("Ability__Ozo__A1", [8.0, 7.5, 7.0, 6.5, 5.0])
            .motion(MotionKind::Dash, 4.5, 22.0, 0.0)
            .hit(hit_heal(None))
            .recast(
                RecastWireSpec::new(3.0, 1)
                    .motion(MotionKind::Dash, 4.5, 24.0, 0.0)
                    .hit(hit_heal(None)),
            ),
        SlotWireSpec::new("Ability__Ozo__B", [10.0, 9.5, 9.0, 8.5, 7.0])
            .motion(MotionKind::Dash, 7.0, 22.0, 2.5)
            .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.5)])
            .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed)))
            .recast(
                RecastWireSpec::new(2.5, 4)
                    .motion(MotionKind::Dash, 7.0, 24.0, 2.8)
                    .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutKind::Slowed)))
                    .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.5)]),
            ),
        // C_Finisher runs on arrival. The client has no second Bangarang input.
        SlotWireSpec::new("Ability__Ozo__C", cd3(70.0, 50.0, 30.0))
            .motion(MotionKind::Dash, 10.0, 20.0, 0.0)
            .hit(hit_bounce(Some((CcKind::Stun, 0.8)), -2.5, 4.5, 0.5)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Reim,
        "Reim",
        [Some(86), None, None],
        SlotWireSpec::new("Ability__Reim__A", [4.0, 3.5, 3.0, 2.5, 2.0])
            .proj(POINT_PROJ, 20.0, 6.0, 2.0)
            .muzzle("CenterBody")
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::ReimA,
                primary_buff: Some(653),
                secondary_buff: None,
                duration_seconds: 1.5,
                self_anchored: false,
            })
            .zone(ZoneKind::DelayedBlast, 2.0, 0.5, false),
        SlotWireSpec::new("Ability__Reim__B", [12.0, 11.5, 11.0, 10.5, 10.0])
            .zone(ZoneKind::GroundAoE, 4.5, 0.5, true)
            .hit(hit_cc(CcKind::Root, 1.2, Some(FlyoutKind::Rooted))),
        SlotWireSpec::new("Ability__Reim__C", cd3(90.0, 75.0, 60.0))
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::ReimC,
                primary_buff: Some(655),
                secondary_buff: None,
                duration_seconds: 0.7,
                self_anchored: false,
            })
            .zone(ZoneKind::DelayedBlast, 3.5, 0.7, false)
            .hit(hit_cc(CcKind::Stun, 1.2, None)),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Rona,
        "Hero016",
        [None, None, None],
        // The simulation emits the actual landing, both impacts and
        // the contact-dependent fortification (ARAL 04 #3181..3358).
        SlotWireSpec::new("Ability__Rona__A", [12.0, 11.5, 11.0, 10.5, 10.0])
            .motion(MotionKind::Dash, 8.0, 16.0, 1.8)
            .zone(ZoneKind::GroundAoE, 2.5, 3.0, false),
        SlotWireSpec::new("Ability__Rona__B", [14.0, 14.0, 14.0, 14.0, 12.0])
            .motion(MotionKind::Dash, 5.0, 22.0, 0.0)
            .recast(
                RecastWireSpec::new(3.0, 4)
                    .zone(ZoneKind::GroundAoE, 3.0, 0.25, true)
                    .hit(hit_cc(CcKind::MortalWound, 2.5, None)),
            ),
        SlotWireSpec::new("Ability__Rona__C", cd3(10.0, 10.0, 10.0)).channel(),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Sanfeng,
        "Sanfeng",
        [None, None, None],
        SlotWireSpec::new("Ability__Sanfeng__A", cd1(10.0)).buffs(&[buff_fly(
            BuffTarget::SelfCaster,
            BuffKind::CleanseImmune,
            1.2,
            FlyoutKind::Blocked,
        )]),
        SlotWireSpec::new("Ability__Sanfeng__B", cd1(10.0)).hit(hit_cc(
            CcKind::Slow,
            1.5,
            Some(FlyoutKind::Slowed),
        )),
        SlotWireSpec::new("Ability__Sanfeng__C", cd3(100.0, 80.0, 60.0)).hit(hit_kb(
            Some((CcKind::Stun, 1.6)),
            3.0,
            None,
        )),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Shin,
        "Shin",
        [None, Some(230), None],
        SlotWireSpec::new("Ability__Shin__A", [6.0, 5.5, 5.0, 4.5, 3.0]).recast(
            RecastWireSpec::new(3.0, 3)
                .zone(ZoneKind::GroundAoE, 3.0, 0.5, false)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
        ),
        SlotWireSpec::new("Ability__Shin__B", [8.0, 7.5, 7.0, 6.5, 6.0])
            .proj(TRACKED, 15.0, 8.0, 1.0)
            .muzzle("CenterBody")
            .zone(ZoneKind::GroundAoE, 3.2, 2.5, false)
            .hit(hit_cc(CcKind::Root, 1.1, Some(FlyoutKind::Rooted)))
            .recast(
                RecastWireSpec::new(2.5, 4)
                    .zone(ZoneKind::DelayedBlast, 3.2, 0.05, false)
                    .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutKind::Slowed))),
            ),
        SlotWireSpec::new("Ability__Shin__C", cd3(60.0, 50.0, 40.0))
            .motion(MotionKind::Dash, 7.0, 24.0, 2.0)
            .zone(ZoneKind::GroundAoE, 4.0, 2.5, false)
            .hit(hit_cc(CcKind::Stun, 1.2, None))
            .recast(
                RecastWireSpec::new(2.5, 6)
                    .motion(MotionKind::Dash, 5.0, 22.0, 0.0)
                    .hit(hit_cc(CcKind::Stun, 0.8, None)),
            ),
    ),
    HeroAbilityProfile::new(
        EntityTemplate::Tony,
        "Tony",
        [None, None, None],
        SlotWireSpec::new("Ability__Tony__A", cd1(12.0))
            .buffs(&[
                buff(BuffTarget::SelfCaster, BuffKind::AttackSpeed, 4.0),
                buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
            ])
            .hit(hit_cc(CcKind::Stun, 0.8, None)),
        SlotWireSpec::new("Ability__Tony__B", [20.0, 18.0, 16.0, 14.0, 12.0])
            .motion(MotionKind::Dash, 8.0, 24.0, 1.5)
            .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
            .hit(hit_cc(CcKind::Taunt, 1.5, Some(FlyoutKind::Taunted))),
        SlotWireSpec::new("Ability__Tony__C", cd3(80.0, 70.0, 60.0))
            .motion(MotionKind::Dash, 9.0, 26.0, 0.0)
            .child_entity(ChildEntityWireSpec {
                template: CombatChildTemplate::TonyCWarningIndicator,
                primary_buff: Some(867),
                secondary_buff: None,
                duration_seconds: 0.8,
                self_anchored: false,
            })
            .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 5.0, 4.0, 0.8)),
    ),
];

/// Looks up the shared ability profile by numeric `Entity::type_id`.
#[must_use]
pub fn hero_ability_profile(type_id: u16) -> Option<&'static HeroAbilityProfile> {
    PROFILES.iter().find(|p| p.type_id() == type_id)
}

/// Const-compatible lookup of a [`HeroAbilityProfile`] by [`EntityTemplate`].
///
/// Returns `None` for non-hero templates.
#[must_use]
pub const fn hero_ability_profile_by_template(
    template: EntityTemplate,
) -> Option<&'static HeroAbilityProfile> {
    let raw = template.as_raw();
    let mut i = 0;
    while i < PROFILES.len() {
        if PROFILES[i].template.as_raw() == raw {
            return Some(&PROFILES[i]);
        }
        i += 1;
    }
    None
}

/// Looks up the shared ability profile by exact manifest / `abilities.json` `hero_id`.
#[must_use]
pub fn hero_ability_profile_by_id(hero_id: &str) -> Option<&'static HeroAbilityProfile> {
    PROFILES.iter().find(|p| p.hero_id == hero_id)
}

/// Returns all 61 hero ability profiles (57 playable draft heroes + 4 special templates).
#[must_use]
pub const fn all_hero_ability_profiles() -> &'static [HeroAbilityProfile] {
    &PROFILES
}

/// Iterates over the 57 playable draft hero ability profiles.
pub fn playable_hero_ability_profiles() -> impl Iterator<Item = &'static HeroAbilityProfile> {
    PROFILES.iter().filter(|p| p.is_playable)
}

/// Maps `(hero_type_id, slot)` to its authentic client `0..=237` projectile factory operand index,
/// returning `None` when the slot does not fire a client projectile.
#[must_use]
pub fn hero_slot_projectile_def_idx(type_id: u16, slot: AbilitySlot) -> Option<u16> {
    hero_ability_profile(type_id).and_then(|p| p.slot_projectile_def_idx(slot))
}

/// Maps `(hero_type_id, slot)` to its authentic client `0..=237` projectile factory operand index,
/// or `0` when the slot does not fire a projectile.
#[must_use]
pub fn hero_projectile_def_idx(type_id: u16, slot: AbilitySlot) -> u16 {
    hero_slot_projectile_def_idx(type_id, slot).unwrap_or(0)
}

/// Maps `(hero_type_id, slot, form)` to its verified 32-bit FNV-1a skeleton muzzle locator hash
/// (`CenterBody = 0x3e32_70a0` when no specialized bone is configured).
#[must_use]
pub fn hero_slot_muzzle_hash(type_id: u16, slot: AbilitySlot, form: u8) -> u32 {
    hero_ability_profile(type_id).map_or(DEFAULT_MUZZLE_LOCATOR_HASH, |p| {
        p.slot(slot, form).muzzle_hash()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::all_hero_ability_slots;
    use crate::pfx_effects::{lookup_pfx_by_hash, pfx_hash};
    use std::collections::BTreeSet;

    #[test]
    fn tony_jawbreaker_extends_basic_attacks_instead_of_opening_a_recast() {
        let profile = hero_ability_profile_by_template(EntityTemplate::Tony).unwrap();
        assert!(profile.slot(AbilitySlot::A, 0).recast.is_none());
        let data = GameData::builtin();
        let reach = data.unit("Tony").unwrap().range + TONY_JAWBREAKER_RANGE_BONUS;
        assert_eq!(
            data.ability_ranks("Tony", "Ability__Tony__A", "DASH_DISTANCE"),
            Some([reach; 5].as_slice()),
        );
    }

    #[test]
    fn alpha_core_charge_uses_the_native_dash_speed() {
        let profile = hero_ability_profile_by_template(EntityTemplate::Alpha).unwrap();
        let motion = profile.slot(AbilitySlot::B, 0).motion.unwrap();
        // Native Blitz replays e9f74687 (#3894) and 2df0cbcd (#6541)
        // both carry 0x41800000 as the 0x0403 dash speed.
        assert_eq!(motion.kind, MotionKind::Dash);
        assert_eq!(motion.speed.to_bits(), 0x4180_0000);
        assert_eq!(
            GameData::builtin().ability_ranks("Alpha", "Ability__Alpha__B", "Dash Speed"),
            Some([motion.speed; 5].as_slice()),
        );
    }

    #[test]
    fn covers_all_61_heroes_and_matches_cff0_slot_ids() {
        let profiles = all_hero_ability_profiles();
        assert_eq!(profiles.len(), 61);
        assert_eq!(playable_hero_ability_profiles().count(), 57);

        let mut tids = BTreeSet::new();
        let mut hids = BTreeSet::new();
        for slots in all_hero_ability_slots() {
            let p = hero_ability_profile_by_template(slots.template)
                .unwrap_or_else(|| panic!("missing profile for {:?}", slots.template));
            assert_eq!(hero_ability_profile(slots.template.as_raw()), Some(p));
            assert_eq!(hero_ability_profile_by_id(slots.hero_id), Some(p));
            assert_eq!(p.hero_id, slots.hero_id);
            assert!(tids.insert(p.type_id()));
            assert!(hids.insert(p.hero_id));

            for slot in AbilitySlot::ALL {
                let s = p.slot(slot, 0);
                assert_eq!(s.ability_id, slots.ability_id(slot));
                assert!(s.cooldowns.iter().all(|c| c.is_finite() && *c > 0.0));
                if let Some(def_idx) = p.slot_projectile_def_idx(slot) {
                    assert!(def_idx <= 237);
                    if def_idx == 14 {
                        assert_eq!(
                            p.template,
                            EntityTemplate::Blackfeather,
                            "only Blackfeather may reference proj[14] (found on {})",
                            p.hero_id
                        );
                    }
                }
                let uses_proj = s.projectile.is_some()
                    || s.recast.is_some_and(|r| r.projectile.is_some())
                    || p.alt
                        .is_some_and(|alt| alt[slot.ordinal()].projectile.is_some());
                if uses_proj {
                    assert!(
                        p.slot_projectile_def_idx(slot).is_some(),
                        "{} {:?} declares a projectile without a factory def_idx",
                        p.hero_id,
                        slot
                    );
                }
                assert_ne!(s.muzzle_hash(), 0);
                let pfx = p.pfx(slot);
                for entry in [
                    pfx.cast,
                    pfx.projectile,
                    pfx.impact,
                    pfx.zone,
                    pfx.buff,
                    pfx.channel,
                    pfx.trap,
                    pfx.heal,
                ] {
                    assert_ne!(entry.hash, 0);
                    assert_eq!(entry.hash, pfx_hash(entry.key));
                    assert_eq!(lookup_pfx_by_hash(entry.hash), Some(&entry));
                }
            }
            if slots.is_dual_form() {
                for slot in AbilitySlot::ALL {
                    assert_eq!(
                        p.slot(slot, 1).ability_id,
                        slots
                            .ability_id_for_form(slot, AbilityForm::Alternate)
                            .unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn six_hero_vertical_slice_matches_client_binary_truth() {
        // Sayoc/Taka: pure melee, zero projectiles, zero zones.
        let sayoc = hero_ability_profile_by_template(EntityTemplate::Sayoc).unwrap();
        assert_eq!(sayoc.projectile_def_indices, [None, None, None]);
        for slot in AbilitySlot::ALL {
            assert!(sayoc.slot(slot, 0).projectile.is_none());
            assert!(sayoc.slot(slot, 0).zone.is_none());
        }

        // Baron: A=proj[13] + Ability_A_Attack1 + child 262, B=dash, C=child 264 (NO proj[8]!).
        let baron = hero_ability_profile_by_template(EntityTemplate::Baron).unwrap();
        assert_eq!(baron.projectile_def_indices, [Some(13), None, None]);
        assert_eq!(baron.a.muzzle_hash(), 0xace1_5df5);
        assert_eq!(
            baron.a.child_entity.map(|c| c.template),
            Some(CombatChildTemplate::BaronAWarning)
        );
        assert!(baron.a.zone.is_none());
        assert!(baron.c.projectile.is_none());
        assert!(baron.c.zone.is_none());
        assert_eq!(
            baron.c.child_entity.map(|c| c.template),
            Some(CombatChildTemplate::BaronCWarning)
        );

        // Kestrel: A=proj[52] + CenterBody, B=child 386 (NO zone), C=no proj[52].
        let kestrel = hero_ability_profile_by_template(EntityTemplate::Kestrel).unwrap();
        assert_eq!(kestrel.projectile_def_indices, [Some(52), None, None]);
        assert_eq!(kestrel.a.muzzle_hash(), 0x3e32_70a0);
        let ka = kestrel.a.projectile.unwrap();
        assert_eq!(ka.speed, 30.0);
        assert_eq!(ka.radius, 0.6);
        assert!(kestrel.b.zone.is_none());
        assert_eq!(
            kestrel.b.child_entity.map(|c| c.template),
            Some(CombatChildTemplate::KestrelTrap)
        );
        assert!(kestrel.c.projectile.is_none());

        // Sanfeng: pure melee/ground AoE, zero projectiles, zero zones.
        let sanfeng = hero_ability_profile_by_template(EntityTemplate::Sanfeng).unwrap();
        assert_eq!(sanfeng.projectile_def_indices, [None, None, None]);
        for slot in AbilitySlot::ALL {
            assert!(sanfeng.slot(slot, 0).projectile.is_none());
            assert!(sanfeng.slot(slot, 0).zone.is_none());
        }

        // Glaive: A=proj[21] + CenterBody + Dash 30.0, B=no motion, C=no zone.
        let glaive = hero_ability_profile_by_template(EntityTemplate::Glaive).unwrap();
        assert_eq!(glaive.projectile_def_indices, [Some(21), None, None]);
        assert_eq!(glaive.a.muzzle_hash(), 0x3e32_70a0);
        assert!(glaive.b.motion.is_none());
        assert!(glaive.c.zone.is_none());

        // Phinn: A/B=no zone, C=proj[85] + C_Hook_Start (0x3692_9b97), speed 27.0, radius 1.5.
        let phinn = hero_ability_profile_by_template(EntityTemplate::Phinn).unwrap();
        assert_eq!(phinn.projectile_def_indices, [None, None, Some(85)]);
        assert!(phinn.a.zone.is_none());
        assert!(phinn.b.zone.is_none());
        assert_eq!(phinn.c.muzzle_hash(), 0x3692_9b97);
        let pc = phinn.c.projectile.unwrap();
        assert_eq!(pc.speed, 27.0);
        assert_eq!(pc.radius, 1.5);
    }

    #[test]
    fn hydrated_catalog_matches_abilities_json_cooldowns_for_all_186_slots() {
        let data = GameData::builtin();
        let hydrated = HydratedAbilityCatalog::from_game_data(data);
        assert!(!hydrated.is_empty());

        for profile in all_hero_ability_profiles() {
            for slot in AbilitySlot::ALL {
                let spec = profile.slot(slot, 0);
                let h = hydrated
                    .get(spec.ability_id)
                    .unwrap_or_else(|| panic!("missing hydrated entry for {}", spec.ability_id));
                assert_eq!(
                    h.cooldowns, spec.cooldowns,
                    "cooldown drift for {}",
                    spec.ability_id
                );
            }
            if profile.alt.is_some() {
                for slot in AbilitySlot::ALL {
                    let spec = profile.slot(slot, 1);
                    let h = hydrated.get(spec.ability_id).unwrap_or_else(|| {
                        panic!("missing hydrated alt entry for {}", spec.ability_id)
                    });
                    assert_eq!(
                        h.cooldowns, spec.cooldowns,
                        "alt cooldown drift for {}",
                        spec.ability_id
                    );
                }
            }
        }
    }

    #[test]
    fn combat_child_templates_carry_verified_default_skin_hashes() {
        const EMPTY_SKIN_HASH: u32 = 0x3df6_41a9;
        for tmpl in CombatChildTemplate::ALL {
            assert_eq!(CombatChildTemplate::from_raw(tmpl.as_raw()), Some(tmpl));
            let hash = tmpl.default_skin_hash();
            assert_ne!(hash, 0, "{tmpl:?} must not use 0 skin_hash");
            assert_ne!(
                hash, EMPTY_SKIN_HASH,
                "{tmpl:?} must not use EMPTY_SKIN (causes Android Actor::findSkinDef NULL+0x40 crash)"
            );
        }
        assert_eq!(
            CombatChildTemplate::LanceALandingIndicator.default_skin_hash(),
            0xc4ce_dcb1
        );
        assert_eq!(
            CombatChildTemplate::BaronAWarning.default_skin_hash(),
            0x5b65_dad4
        );
        assert_eq!(
            CombatChildTemplate::BaronCWarning.default_skin_hash(),
            0x5b65_dad4
        );
        assert_eq!(
            CombatChildTemplate::KestrelTrap.default_skin_hash(),
            0x45f1_9f31
        );
        assert_eq!(CombatChildTemplate::ReimA.default_skin_hash(), 0x689f_add8);
        assert_eq!(
            CombatChildTemplate::GenericLocator.default_skin_hash(),
            0xbc89_7dce
        );
        assert_eq!(CombatChildTemplate::ReimC.default_skin_hash(), 0x689f_add8);
        assert_eq!(
            hero_ability_profile_by_template(EntityTemplate::Reim)
                .unwrap()
                .slot(AbilitySlot::A, 0)
                .child_entity
                .map(|c| c.template),
            Some(CombatChildTemplate::ReimA)
        );
        assert_eq!(
            CombatChildTemplate::RonaRupturedGround.default_skin_hash(),
            0x7bd2_186c
        );
        assert_eq!(
            CombatChildTemplate::SamuelDarkField.default_skin_hash(),
            0x3126_338e
        );
        assert_eq!(
            CombatChildTemplate::LorelaiFishFood.default_skin_hash(),
            0x2ca2_e7ea
        );
        assert_eq!(
            CombatChildTemplate::LyraPortal.default_skin_hash(),
            0x34bd_643e
        );
        assert_eq!(
            CombatChildTemplate::LyraBulwark.default_skin_hash(),
            0x34bd_643e
        );
        // Verified OBB CFF0 summon skin names (`Petal_DefaultSkin`, `Fortress_DefaultSkin`,
        // `Ishtar_DefaultSkin`) hashed via client `lookup2` (`seed = 0x12345678`).
        assert_eq!(
            CombatChildTemplate::PetalMinion.default_skin_hash(),
            0xacd7_b9dc
        );
        assert_eq!(
            CombatChildTemplate::FortressMinion.default_skin_hash(),
            0xf6ab_eea2
        );
        assert_eq!(
            CombatChildTemplate::IshtarMinion.default_skin_hash(),
            0xe9cf_96d9
        );
        assert_eq!(
            hero_ability_profile_by_template(EntityTemplate::Silvernail)
                .unwrap()
                .slot(AbilitySlot::A, 0)
                .child_entity
                .map(|c| c.template),
            Some(CombatChildTemplate::SilvernailGroundedBolt)
        );
        assert_eq!(
            hero_ability_profile_by_template(EntityTemplate::Ardan)
                .unwrap()
                .slot(AbilitySlot::C, 0)
                .child_entity
                .map(|c| c.template),
            Some(CombatChildTemplate::ArdanArenaWarningIndicator)
        );
        assert_eq!(
            hero_ability_profile_by_template(EntityTemplate::Lyra)
                .unwrap()
                .slot(AbilitySlot::B, 0)
                .child_entity
                .map(|c| c.template),
            Some(CombatChildTemplate::LyraBulwark)
        );
        assert_eq!(
            hero_ability_profile_by_template(EntityTemplate::Malene)
                .unwrap()
                .slot(AbilitySlot::B, 1)
                .child_entity
                .map(|c| c.template),
            Some(CombatChildTemplate::MaleneShadowBurst)
        );
        // Independent ECS summon heroes (Petal B / Fortress C / Ishtar B) must NOT mount static child entities.
        assert!(
            hero_ability_profile_by_template(EntityTemplate::Petal)
                .unwrap()
                .slot(AbilitySlot::B, 0)
                .child_entity
                .is_none()
        );
        assert!(
            hero_ability_profile_by_template(EntityTemplate::Fortress)
                .unwrap()
                .slot(AbilitySlot::C, 0)
                .child_entity
                .is_none()
        );
        assert!(
            hero_ability_profile_by_template(EntityTemplate::Ishtar)
                .unwrap()
                .slot(AbilitySlot::B, 0)
                .child_entity
                .is_none()
        );
    }
}
