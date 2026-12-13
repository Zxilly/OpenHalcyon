//! Buff application, duration/cancel/timeout mutation, and stack wire codecs.

use crate::codec::fixed_body::{self, fixed_packet};
use crate::codec::invalid;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io::{self, Cursor};

const COMPACT_PREFIX_LEN: usize = 16;
const EXTENDED_PREFIX_LEN: usize = 34;
const MUTATION_DURATION_PREFIX_LEN: usize = 12;
const MUTATION_TERMINAL_PREFIX_LEN: usize = 8;
const STACK_PREFIX_LEN: usize = 12;

/// Native ActionApplyBuff prefix. Actor references and the definition index
/// are scoped to the recording/build; the duration retains its binary16 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct BuffPrefix {
    pub target: u32,
    pub source: u32,
    pub duration_bits: u16,
    pub instance: u32,
    pub definition: u16,
}

/// Highest valid `*KindredBuffs*` table index (`1,381` entries: `0..=1380`).
/// Android `ActionApplyBuff` (`0xbfec54`) indexes `[table + definition * 8]` without bounds checks.
pub const MAX_KINDRED_BUFF_DEF_ID: u16 = 1380;

/// Build 147219 effect definitions verified against `*KindredBuffs*`.
///
/// ARM64 binary proof (`libGameKindred.so` `0xbeab48` `IsServer`, `0xc3f384`, `0xc40d0c`,
/// `0xc71104`, `0xd40938`): zero (`0 / 1,381`) buffs locally mutate `StatBlock.stat[18]`
/// (`MoveSpeed`) on multiplayer clients (`IsServer() == 0`). All speed-changing buffs only
/// drive client VFX/UI/CC state and never double-stack with `0x041C(attr=18)`; the server
/// must authoritatively synchronize `stat[18]` via `0x041C`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum BuffDefinition {
    TalentBonusDefense = 2,
    TalentBonusAttackSpeed = 4,
    TalentBonusDamageAttackSpeed = 5,
    FlatSpeedBoost = 21,
    SpeedDecayingUsingBuffVar = 55,
    Stunned = 22,
    DelayedStun = 23,
    Stealth = 24,
    Withdraw = 25,
    WithdrawPing = 26,
    Invulnerable = 27,
    Untargetable = 28,
    MortalWound = 29,
    ItemSilence = 31,
    Silence = 32,
    DisplacementLock = 34,
    Slow = 35,
    Fear = 36,
    DelayedKill = 38,
    Stasis = 43,
    AmbientGoldPayout = 44,
    AmbientGoldStacks = 45,
    Taunt = 46,
    SelfProjectile = 52,
    SlowUsingBuffVar = 53,
    SlowDecayingUsingBuffVar = 54,
    Cleanse = 56,
    Revealed = 61,
    RevealToBestowersTeam = 62,
    RevealToBestowersTeamTrueSight = 63,
    RevealedThroughBrushAndWalls = 65,
    GloballyVisible = 66,
    GloballyVisibleTrueSight = 67,
    GloballyVisibleTrueSight5v5Boss = 68,
    ShowGloballyVisible = 69,
    BlitzGloballyVisible = 70,
    Rooted = 97,
    BlitzRegeneration = 132,
    BlitzRevampSpawnSpeedBoost = 133,
    ShopCanShopIcon = 173,
    ShopAllowStorePurchase = 174,
    ShopGrantStoreAccess5v5Base = 177,
    TurretShredsMinions = 194,
    TurretBackdoorBarrier = 198,
    TurretBackdoorBarrier5v5 = 199,
    TurretDamageReduction5v5 = 200,
    TurretHitReactKraken = 204,
    TurretInvulnerable = 205,
    VainNodeBackdoorBarrier = 207,
    SpawnStageRecharge = 251,
    SpawnStageMurder = 252,
    SpawnStageMidMatchSpeedBoost = 253,
    SpawnStageMatchStartSpeedBoost = 254,
    SpawnStageMatchStartShoppingDelay = 255,
    SpawnStageRechargeAndAlwaysSpeedBoost = 256,
    ItemHealingFlask = 259,
    ItemBonesawArmorShred = 265,
    ItemAftershockAttackBuff = 272,
    ItemTravel = 273,
    ItemSprintBoots = 274,
    ItemTravelBoots = 275,
    ItemJourneyBoots = 276,
    ItemHalcyonChargers = 277,
    ItemSprintBootsSprint = 278,
    ItemTravelBootsSprint = 279,
    ItemJourneyBootsSprint = 280,
    ItemHalcyonChargersSprint = 281,
    ItemWarTreadsSpeed = 282,
    WeaponInfusion = 283,
    CrystalInfusion = 284,
    ItemTeleportBootsControl = 291,
    ItemTeleportBootsChanneling = 292,
    ItemTeleportBootsEndPoint = 293,
    ItemTeleportBootsStructureBarrier = 294,
    ItemSerpentMask = 305,
    ItemSlumberingHuskFortifiedHealth = 315,
    ItemSpellfireDamage = 324,
    ItemMidVamp = 327,
    ItemStormguardBanner = 333,
    ItemStormguardBannerHitPfx = 334,
    ItemStormcrown = 335,
    ItemProtectorContractBarrier = 347,
    ItemPulseweaveActive = 352,
    ItemPulseweaveSlow = 353,
    // Catherine (*KindredBuffs* 371..=373)
    CatherineMercilessPursuitStun = 371,
    CatherineMercilessPursuitSpeed = 372,
    CatherineStormguard = 373,
    // Ringo (*KindredBuffs* 378..=382)
    RingoHeroicPerkDoubleDown = 378,
    RingoDoubleDownCritNext = 379,
    RingoAchillesShotSlow = 380,
    RingoTwirlingSilver = 381,
    RingoHellfireBrewBurn = 382,
    // Adagio (*KindredBuffs* 387..=391)
    AdagioArcaneFire = 387,
    AdagioArcaneFireHeal = 388,
    AdagioArcaneFireSlow = 389,
    AdagioAgentOfWrath = 390,
    AdagioVerseOfJudgementFortifiedHealth = 391,
    // Koshka (*KindredBuffs* 396..=400)
    KoshkaHeroicPerkBloodRush = 396,
    KoshkaTwirlEmpoweredAttacks = 399,
    KoshkaBBarrier = 400,
    // Glaive (*KindredBuffs* 406..=414)
    GlaiveCritPfx = 406,
    GlaiveAfterburnPostStun = 407,
    GlaiveAfterburnKnockbackWindUp = 408,
    GlaiveAbilityPerkGrantTwistedStroke = 409,
    GlaiveAbilityPerkGrantBloodsong = 410,
    GlaiveAbilityPerkBloodsong = 411,
    GlaiveLifetimePfx = 412,
    GlaiveViolentAfterburnTargetProjectile = 413,
    GlaiveWithdraw = 414,
    // Petal (*KindredBuffs* 421..=423)
    PetalYummyFrenzy = 421,
    PetalYummy = 422,
    PetalBAmp = 423,
    // SAW (*KindredBuffs* 445..=450)
    SawHeroicPerkSpinUp = 445,
    SawRoadieRun = 446,
    SawStrafe = 450,
    // Krul (*KindredBuffs* 473)
    KrulDeadMansRushBarrier = 473,
    KrulSpectralSmiteDebuff = 474,
    // Skaarf (*KindredBuffs* 483..=495)
    SkaarfUltSlow = 483,
    SkaarfGoopPoolSlow = 488,
    SkaarfBurn = 493,
    SkaarfUltFortifiedHealth = 495,
    // Sayoc / Taka (*KindredBuffs* 501..=508)
    TakaWithdraw = 501,
    TakaHeroicPerkKi = 502,
    TakaHeroicPerkShowMaxKiStacks = 503,
    TakaHeroicPerkKiControl = 504,
    TakaSpeedBoost = 505,
    TakaMortalWound = 506,
    TakaSmokeBombInvisibility = 507,
    TakaAssassinsAcceleration = 508,
    // Ardan (*KindredBuffs* 518..=519)
    ArdanBarrier = 518,
    ArdanSpeedBoost = 519,
    VoxSoundwave = 543,
    VoxSoundwaveSlow = 544,
    VoxResonance = 545,
    VoxResonanceProc = 546,
    VoxCWaitForIt = 547,
    FortressPrey = 555,
    // Fortress (*KindredBuffs* 556..=558)
    FortressCSteroid = 556,
    FortressBleeding = 557,
    FortressRally = 558,
    // Rona (*KindredBuffs* 576..=580)
    RonaRupturedGroundFortifiedHealth = 576,
    RonaWhirlwind = 579,
    RonaWhirlwindFortification = 580,
    // Baron (*KindredBuffs* 585..=596)
    BaronPerkRangeBonusControl = 585,
    BaronPerkAAlternateTubes = 586,
    BaronAWarning = 587,
    BaronAWarningTalent = 588,
    BaronASlow = 589,
    BaronBCharging = 590,
    BaronBQuickAttackAvailable = 591,
    BaronBBonusRangeAvailable = 592,
    BaronBOverdriveBlock = 593,
    BaronCWarningAlliesOnly = 594,
    BaronCWarningEverybody = 595,
    BaronPlaySpawnOrRespawnAnimation = 596,
    SkyeLockedOnSkye = 601,
    SkyeLockedOnTarget = 602,
    SkyeHardLockIndicator = 603,
    SkyeCircleStrafing = 604,
    SkyeJumpJetsPending = 605,
    SkyeJumpJets = 606,
    // Phinn (*KindredBuffs* 627..=634)
    PhinnPerkResistCc = 627,
    PhinnResistCcSlowedInstead = 628,
    PhinnGroundSlamSlow = 629,
    PhinnPerkDefenseBonusBase = 630,
    PhinnPerkDefenseBonusPerLevel = 631,
    PhinnPoliteCompanyFortifiedHealth = 632,
    PhinnBeingPulled = 633,
    PhinnWhiffedWithPull = 634,
    // Blackfeather (*KindredBuffs* 640..=648)
    BlackfeatherAImpactEffect = 640,
    BlackfeatherHeartThrob = 641,
    BlackfeatherSlashBarrier = 642,
    BlackfeatherUltBonusDefense = 646,
    BlackfeatherSpeedBoost = 647,
    BlackfeatherMoveSpeedAfterUlt = 648,
    // Reim (*KindredBuffs* 652..=658)
    ReimPerkFrost = 652,
    ReimSpawnA = 653,
    ReimImmobilize = 654,
    ReimSpawnC = 655,
    ReimFrostSlow = 656,
    ReimFrostDoT = 657,
    ReimCSlow = 658,
    // Kestrel (*KindredBuffs* 663..=678)
    KestrelPerkShowHalcyonArrowCharges = 663,
    KestrelPerkAdrenalineControl = 664,
    KestrelAdrenaline = 665,
    KestrelPlayHalcyonArrowImpactSound = 666,
    KestrelReloading = 667,
    KestrelPerkTrapCooldownRefundOnAttack = 668,
    KestrelPerkStealthDisableControl = 669,
    KestrelTrapPerkStealth = 670,
    KestrelTrapPerkArming = 671,
    KestrelTrapReady = 672,
    KestrelTrapExploding = 673,
    KestrelTrapDamage = 674,
    KestrelCanTriggerTrap = 675,
    KestrelStealth = 676,
    KestrelCClientImpact = 677,
    KestrelCClientImpactTarget = 678,
    // Alpha (*KindredBuffs* 683..=687)
    Rebooting = 683,
    RebootCooldown = 684,
    AlphaSelfDestruct = 686,
    AlphaSelfDestructSelfSpeedBoost = 687,
    // Lyra (*KindredBuffs* 701..=715)
    LyraHeavyAttackSlow = 701,
    LyraPortalSpeedBoost = 706,
    /// Child-entity-only sigil controller (`Buff_Lyra_SpiritFlame`); dereferences `target->owner`
    /// unconditionally (`libGameKindred.so` `0xd30668`), so never apply to hero actors.
    LyraSpiritFlame = 712,
    LyraSpiritFlameSpeedBoost = 713,
    LyraSpiritFlameHeal = 715,
    // Ozo (*KindredBuffs* 733)
    OzoAcrobounceFortifiedHealth = 733,
    // Lance (*KindredBuffs* 739..=754)
    LanceEmpoweredAutoattackAvailable = 739,
    LanceRecovery = 740,
    LanceGuard = 741,
    LanceGuardOverdrive = 742,
    LanceImmobilize = 748,
    LanceALandingIndicator = 753,
    LanceWithdraw = 754,
    // Samuel (*KindredBuffs* 762..=768)
    SamuelEmpoweredAttackAvailable = 762,
    SamuelBStandingInDarkField = 768,
    // Churnwalker (*KindredBuffs* 775..=780; source/owner must always be living Churnwalker hero)
    ChurnwalkerChainTether = 775,
    ChurnwalkerChainTetherPull = 777,
    ChurnwalkerBCloud = 779,
    ChurnwalkerChainTetherDamagePfx = 780,
    FlickerBrushStealth = 793,
    FlickerCStealth = 800,
    // Gwen (*KindredBuffs* 806..=813)
    GwenSelfCleanse = 806,
    GwenPerkPassive = 807,
    GwenPerkTimer = 808,
    GwenPerkReady = 809,
    GwenSlow = 810,
    GwenTravel = 811,
    GwenBTravel = 812,
    GwenBActiveSpeed = 813,
    // Idris (*KindredBuffs* 818..=829)
    IdrisDontCatch = 818,
    IdrisStaminaPaused = 820,
    IdrisPathHandler = 821,
    IdrisPerkWeaponPath = 822,
    IdrisPerkCrystalPath = 823,
    IdrisPerkHybridPath = 824,
    IdrisABarrierLockout = 826,
    IdrisABarrier = 827,
    IdrisAEmpoweredAttackAvailable = 828,
    IdrisRangedEmpoweredAttackAvailable = 829,
    // Grumpjaw (*KindredBuffs* 841..=850)
    GrumpjawPerkArmor = 841,
    GrumpjawABiteSlow = 843,
    GrumpjawBFrenzy = 845,
    GrumpjawCSelfProjectile = 846,
    GrumpjawEating = 847,
    GrumpjawEaten = 848,
    GrumpjawCGrabbed = 849,
    GrumpjawCBeingTossed = 850,
    // Tony (*KindredBuffs* 860..=864)
    TonyAChargedAttack1 = 860,
    TonyAChargedAttack2 = 861,
    TonyAChargedAttack3 = 862,
    TonyASpeedBoostAndDamage = 863,
    TonyBDamageReduction = 864,
    // Malene (*KindredBuffs* 873..=881)
    MaleneLightFormPfx = 873,
    MaleneDarkForm = 874,
    MaleneLightEmpAttack = 876,
    MaleneDarkEmpAttack = 877,
    MaleneB1MirrorsBlessing = 880,
    MaleneB2ShadowWalk = 881,
    RezaVolatileSpark = 889,
    // Reza (*KindredBuffs* 891..=892)
    RezaCNetherform = 891,
    RezaBEmpoweredAttack = 892,
    // Grace (*KindredBuffs* 923..=929)
    GraceAGuardOmni = 923,
    GraceAGuardOmniVisuals = 924,
    GraceCTargetWarmup = 929,
    // Baptiste (*KindredBuffs* 936..=939)
    BaptistePerkEmpowered = 936,
    BaptisteBTetherTarget = 939,
    // Lorelai (*KindredBuffs* 954)
    LorelaiWaterShield = 954,
    PetalSeedLandMine = 430,
    SkaarfGoopPool = 491,
    SkaarfGoopPoolOnFire = 492,
    CelesteStar = 528,
    CelesteCoreCollapse = 534,
    LyraPortal = 703,
    LyraBulwark = 709,
    SamuelDarkField = 767,
    SamuelNightmareWarning = 770,
    SamuelNightmare = 771,
    MaleneShadowBurst = 883,
    LorelaiFishFoodDelay = 949,
    LorelaiFishFoodDamagePerSecond = 950,
    LorelaiWaterSourceEmpowered = 947,
    LorelaiSplashdown = 951,
    VaryaStrikeA = 983,
    VaryaStrikeB = 984,
    VaryaStrikeC = 985,
    VaryaStrikeTalent = 986,
    ViolaHarmonyNotes = 1298,
    ViolaDiscordNotes = 1299,
    ViolaGrantTempesta = 1308,
    ViolaGrantBallata = 1309,
    ViolaGrantDissonanza = 1310,
    ViolaGrantLullaby = 1311,
    VaryaBeamDamage = 961,
    VaryaBeamFx = 962,
    VaryaChainBeamPrimary = 963,
    VaryaChainBeamSecondary = 964,
    VaryaSpearWatchForStun = 965,
    VaryaSpearImpact = 966,
    VaryaQuickSpearAvailable = 968,
    VaryaBControl = 969,
    VaryaBComboASwapInIcon = 970,
    VaryaBComboAPressable = 971,
    VaryaBChargingFx = 973,
    VaryaBBarrier = 975,
    // Kensei (*KindredBuffs* 996..=1005)
    KenseiPassiveBehaviorsBarrier = 996,
    KenseiBFortifiedHealth = 1005,
    // Magnus (*KindredBuffs* 1013)
    MagnusPerkSpellMark = 1013,
    YlvaAChargeControl = 1047,
    YlvaACharging = 1048,
    YlvaACharged = 1049,
    YlvaBAdrenaline = 1050,
    YlvaTrap = 1051,
    YlvaTrapArming = 1052,
    YlvaTrapArmed = 1053,
    JungleCrystalOrb5v5 = 1066,
    JungleWeaponOrb5v5 = 1069,
    KineticChargedPlasma = 1073,
    // Anka (*KindredBuffs* 1094..=1101)
    AnkaPerkReady = 1094,
    AnkaADaggerMark = 1096,
    AnkaABlinkedSpeedBoost = 1098,
    AnkaCIAmDashing = 1101,
    // Hero057 (*KindredBuffs* 1130..=1133)
    Hero057PerkBarrier = 1130,
    Hero057CSteroid = 1133,
    // Yates (*KindredBuffs* 1147)
    YatesCUntouchable = 1147,
    // Inara (*KindredBuffs* 1157..=1166)
    InaraPTreantObserver = 1157,
    InaraPMarkedTreant = 1159,
    InaraPEmpoweredByTreant = 1160,
    InaraASlow = 1161,
    InaraBIsMarkedHero = 1162,
    InaraCSpeedBoost = 1164,
    InaraCHasDashAvailable = 1165,
    InaraCIsMarkedHero = 1166,
    // Sanfeng (*KindredBuffs* 1180..=1186)
    SanfengPerkDamageReduction = 1180,
    SanfengAbilityOverdriveDebuffBlock = 1181,
    SanfengAInCounterStance = 1182,
    SanfengASuccessfulCounter = 1183,
    SanfengAPostStanceAttack = 1184,
    SanfengBCharging = 1185,
    SanfengCCharging = 1186,
    CaineOutOfAmmo = 1208,
    // Warhawk (*KindredBuffs* 1221)
    WarhawkEnhancedBasicAttack = 1221,
    MihoPerkExpose = 1240,
    MihoPerkMaxStacks = 1241,
    MihoPerkExposeCooldown = 1242,
    // Ishtar (*KindredBuffs* 1264)
    IshtarPassiveBAttackSpeed = 1264,
    // Viola (*KindredBuffs* 1324..=1336)
    ViolaAShield = 1324,
    ViolaBShield = 1325,
    Sleep = 1332,
    ViolaCleanseSpd = 1336,
    // Karas (*KindredBuffs* 1347)
    KarasWindBlur = 1347,
    // Batch 3 Warriors/Brawlers (*KindredBuffs* verified f24=1 hero-safe)
    JouleRocketLeapPreTarget = 459,
    JouleRocketLeapSlow = 460,
    JouleCStrafe = 462,
    KrulShadowsEmpowerMe = 470,
    KrulShadowsEmpowerMeSlow = 472,
    KrulHellrazorSlow = 476,
    RonaAttackFasterAfterSecondB = 572,
    RonaRupturedGround = 575,
    RonaStandingOnRupturedGround = 577,
    RonaSecondHitAvailable = 578,
    AlphaSelfDestructSelfSlow = 688,
    AlphaCoreOverloadStacksBuff = 689,
    AlphaCoreOverloadStacksDebuff = 690,
    AlphaASlow = 691,
    AlphaThrusterPfx = 693,
    OzoA2Available = 723,
    OzoA3Available = 724,
    OzoBounceTarget = 725,
    OzoBounceNext = 728,
    OzoBounceFinal = 729,
    OzoBounceSlow = 731,
    OzoBounceSpeed = 732,
    OzoRolling = 734,
    TonyPerkBarrierControl = 857,
    TonyPerkBarrier = 858,
    TonyBTauntSfx = 865,
    BaptisteACc = 938,
    BaptisteBTetherCc = 940,
    BaptisteUltimateDot = 941,
    BaptisteUltimateCc = 942,
    KenseiAStepCounter = 1000,
    KenseiASlow = 1002,
    KenseiBEmpowered = 1003,
    KenseiBBonusMoveSpeed = 1006,
    LeoPerkSpeedBoost = 1191,
    LeoABleedDot = 1192,
    LeoBSlow = 1193,
    LeoBRoot = 1194,
    LeoCShovedHero = 1195,
    LeoCCycloneDash = 1197,
    LeoCDashAndEmpower = 1198,
    ShinBSlow = 1357,
    ShinBRoot = 1358,
    // Batch 4 Captains/Supports (*KindredBuffs* verified f24=1 hero-safe)
    ArdanArena = 514,
    ArdanArenaStunned = 515,
    ArdanASlow = 520,
    FortressSlow = 559,
    LanceBStunPending = 750,
    FlickerBrushStealthCharging = 791,
    FlickerAFairyTrap = 794,
    FlickerAImmobilize = 795,
    FlickerBField = 796,
    FlickerBSlow = 797,
    GracePostAbilityBonuses = 918,
    GraceCSelfDuringChannel = 931,
    YatesBIsCasting = 1143,
    YatesCIsCasting = 1144,
    YatesCPlayTeleportEffect = 1145,
    YatesCLandingEffect = 1148,
    YatesCLandingIndicator = 1149,
    YatesCSlow = 1150,
    YatesCBarrier = 1151,
    // Persistent self effects observed in all fourteen Solo c65272bb keyframes.
    ArdanPerkStimArmor = 513,
    SkyePerkLockOnControl = 600,
    SkyePlaySpawnOrRespawnAnimation = 619,
    AlphaPerkReboot = 682,
    AlphaPerkBasicAttackCooldownReduction = 685,
    IdrisPassiveBehaviors = 817,
    IdrisStamina = 819,
    TonyPerkDurability = 859,
    VaryaPassiveBehaviors = 959,
    Standard5v5HeroTuning = 1061,
    InaraPerk = 1156,
    AmaelEmpowerMeter = 1371,
}

impl BuffDefinition {
    /// Returns the raw `*KindredBuffs*` table index for wire serialization.
    pub const fn as_raw(self) -> u16 {
        self as u16
    }

    /// Resolves a raw `*KindredBuffs*` wire index into a known [`BuffDefinition`].
    /// Unknown table indices remain losslessly preserved on [`BuffPrefix::definition`].
    pub const fn from_raw(raw: u16) -> Option<Self> {
        Some(match raw {
            513 => Self::ArdanPerkStimArmor,
            600 => Self::SkyePerkLockOnControl,
            619 => Self::SkyePlaySpawnOrRespawnAnimation,
            682 => Self::AlphaPerkReboot,
            685 => Self::AlphaPerkBasicAttackCooldownReduction,
            817 => Self::IdrisPassiveBehaviors,
            818 => Self::IdrisDontCatch,
            819 => Self::IdrisStamina,
            820 => Self::IdrisStaminaPaused,
            859 => Self::TonyPerkDurability,
            959 => Self::VaryaPassiveBehaviors,
            1061 => Self::Standard5v5HeroTuning,
            1156 => Self::InaraPerk,
            1371 => Self::AmaelEmpowerMeter,
            2 => Self::TalentBonusDefense,
            4 => Self::TalentBonusAttackSpeed,
            5 => Self::TalentBonusDamageAttackSpeed,
            21 => Self::FlatSpeedBoost,
            55 => Self::SpeedDecayingUsingBuffVar,
            22 => Self::Stunned,
            23 => Self::DelayedStun,
            24 => Self::Stealth,
            25 => Self::Withdraw,
            26 => Self::WithdrawPing,
            27 => Self::Invulnerable,
            28 => Self::Untargetable,
            29 => Self::MortalWound,
            31 => Self::ItemSilence,
            32 => Self::Silence,
            34 => Self::DisplacementLock,
            35 => Self::Slow,
            36 => Self::Fear,
            38 => Self::DelayedKill,
            43 => Self::Stasis,
            44 => Self::AmbientGoldPayout,
            45 => Self::AmbientGoldStacks,
            46 => Self::Taunt,
            52 => Self::SelfProjectile,
            53 => Self::SlowUsingBuffVar,
            54 => Self::SlowDecayingUsingBuffVar,
            56 => Self::Cleanse,
            61 => Self::Revealed,
            62 => Self::RevealToBestowersTeam,
            63 => Self::RevealToBestowersTeamTrueSight,
            65 => Self::RevealedThroughBrushAndWalls,
            66 => Self::GloballyVisible,
            67 => Self::GloballyVisibleTrueSight,
            68 => Self::GloballyVisibleTrueSight5v5Boss,
            69 => Self::ShowGloballyVisible,
            70 => Self::BlitzGloballyVisible,
            97 => Self::Rooted,
            132 => Self::BlitzRegeneration,
            133 => Self::BlitzRevampSpawnSpeedBoost,
            173 => Self::ShopCanShopIcon,
            174 => Self::ShopAllowStorePurchase,
            177 => Self::ShopGrantStoreAccess5v5Base,
            194 => Self::TurretShredsMinions,
            198 => Self::TurretBackdoorBarrier,
            199 => Self::TurretBackdoorBarrier5v5,
            200 => Self::TurretDamageReduction5v5,
            204 => Self::TurretHitReactKraken,
            205 => Self::TurretInvulnerable,
            207 => Self::VainNodeBackdoorBarrier,
            251 => Self::SpawnStageRecharge,
            252 => Self::SpawnStageMurder,
            253 => Self::SpawnStageMidMatchSpeedBoost,
            254 => Self::SpawnStageMatchStartSpeedBoost,
            255 => Self::SpawnStageMatchStartShoppingDelay,
            256 => Self::SpawnStageRechargeAndAlwaysSpeedBoost,
            259 => Self::ItemHealingFlask,
            265 => Self::ItemBonesawArmorShred,
            272 => Self::ItemAftershockAttackBuff,
            273 => Self::ItemTravel,
            274 => Self::ItemSprintBoots,
            275 => Self::ItemTravelBoots,
            276 => Self::ItemJourneyBoots,
            277 => Self::ItemHalcyonChargers,
            278 => Self::ItemSprintBootsSprint,
            279 => Self::ItemTravelBootsSprint,
            280 => Self::ItemJourneyBootsSprint,
            281 => Self::ItemHalcyonChargersSprint,
            282 => Self::ItemWarTreadsSpeed,
            283 => Self::WeaponInfusion,
            284 => Self::CrystalInfusion,
            291 => Self::ItemTeleportBootsControl,
            292 => Self::ItemTeleportBootsChanneling,
            293 => Self::ItemTeleportBootsEndPoint,
            294 => Self::ItemTeleportBootsStructureBarrier,
            305 => Self::ItemSerpentMask,
            315 => Self::ItemSlumberingHuskFortifiedHealth,
            324 => Self::ItemSpellfireDamage,
            327 => Self::ItemMidVamp,
            333 => Self::ItemStormguardBanner,
            334 => Self::ItemStormguardBannerHitPfx,
            335 => Self::ItemStormcrown,
            347 => Self::ItemProtectorContractBarrier,
            352 => Self::ItemPulseweaveActive,
            353 => Self::ItemPulseweaveSlow,
            371 => Self::CatherineMercilessPursuitStun,
            372 => Self::CatherineMercilessPursuitSpeed,
            373 => Self::CatherineStormguard,
            378 => Self::RingoHeroicPerkDoubleDown,
            379 => Self::RingoDoubleDownCritNext,
            380 => Self::RingoAchillesShotSlow,
            381 => Self::RingoTwirlingSilver,
            382 => Self::RingoHellfireBrewBurn,
            387 => Self::AdagioArcaneFire,
            388 => Self::AdagioArcaneFireHeal,
            389 => Self::AdagioArcaneFireSlow,
            390 => Self::AdagioAgentOfWrath,
            391 => Self::AdagioVerseOfJudgementFortifiedHealth,
            396 => Self::KoshkaHeroicPerkBloodRush,
            399 => Self::KoshkaTwirlEmpoweredAttacks,
            400 => Self::KoshkaBBarrier,
            406 => Self::GlaiveCritPfx,
            407 => Self::GlaiveAfterburnPostStun,
            408 => Self::GlaiveAfterburnKnockbackWindUp,
            409 => Self::GlaiveAbilityPerkGrantTwistedStroke,
            410 => Self::GlaiveAbilityPerkGrantBloodsong,
            411 => Self::GlaiveAbilityPerkBloodsong,
            412 => Self::GlaiveLifetimePfx,
            413 => Self::GlaiveViolentAfterburnTargetProjectile,
            414 => Self::GlaiveWithdraw,
            421 => Self::PetalYummyFrenzy,
            422 => Self::PetalYummy,
            423 => Self::PetalBAmp,
            445 => Self::SawHeroicPerkSpinUp,
            446 => Self::SawRoadieRun,
            450 => Self::SawStrafe,
            473 => Self::KrulDeadMansRushBarrier,
            474 => Self::KrulSpectralSmiteDebuff,
            483 => Self::SkaarfUltSlow,
            488 => Self::SkaarfGoopPoolSlow,
            493 => Self::SkaarfBurn,
            495 => Self::SkaarfUltFortifiedHealth,
            501 => Self::TakaWithdraw,
            502 => Self::TakaHeroicPerkKi,
            503 => Self::TakaHeroicPerkShowMaxKiStacks,
            504 => Self::TakaHeroicPerkKiControl,
            505 => Self::TakaSpeedBoost,
            506 => Self::TakaMortalWound,
            507 => Self::TakaSmokeBombInvisibility,
            508 => Self::TakaAssassinsAcceleration,
            518 => Self::ArdanBarrier,
            519 => Self::ArdanSpeedBoost,
            543 => Self::VoxSoundwave,
            544 => Self::VoxSoundwaveSlow,
            545 => Self::VoxResonance,
            546 => Self::VoxResonanceProc,
            547 => Self::VoxCWaitForIt,
            555 => Self::FortressPrey,
            556 => Self::FortressCSteroid,
            557 => Self::FortressBleeding,
            558 => Self::FortressRally,
            576 => Self::RonaRupturedGroundFortifiedHealth,
            579 => Self::RonaWhirlwind,
            580 => Self::RonaWhirlwindFortification,
            585 => Self::BaronPerkRangeBonusControl,
            586 => Self::BaronPerkAAlternateTubes,
            587 => Self::BaronAWarning,
            588 => Self::BaronAWarningTalent,
            589 => Self::BaronASlow,
            590 => Self::BaronBCharging,
            591 => Self::BaronBQuickAttackAvailable,
            592 => Self::BaronBBonusRangeAvailable,
            593 => Self::BaronBOverdriveBlock,
            594 => Self::BaronCWarningAlliesOnly,
            595 => Self::BaronCWarningEverybody,
            596 => Self::BaronPlaySpawnOrRespawnAnimation,
            601 => Self::SkyeLockedOnSkye,
            602 => Self::SkyeLockedOnTarget,
            603 => Self::SkyeHardLockIndicator,
            604 => Self::SkyeCircleStrafing,
            605 => Self::SkyeJumpJetsPending,
            606 => Self::SkyeJumpJets,
            627 => Self::PhinnPerkResistCc,
            628 => Self::PhinnResistCcSlowedInstead,
            629 => Self::PhinnGroundSlamSlow,
            630 => Self::PhinnPerkDefenseBonusBase,
            631 => Self::PhinnPerkDefenseBonusPerLevel,
            632 => Self::PhinnPoliteCompanyFortifiedHealth,
            633 => Self::PhinnBeingPulled,
            634 => Self::PhinnWhiffedWithPull,
            640 => Self::BlackfeatherAImpactEffect,
            641 => Self::BlackfeatherHeartThrob,
            642 => Self::BlackfeatherSlashBarrier,
            646 => Self::BlackfeatherUltBonusDefense,
            647 => Self::BlackfeatherSpeedBoost,
            648 => Self::BlackfeatherMoveSpeedAfterUlt,
            652 => Self::ReimPerkFrost,
            653 => Self::ReimSpawnA,
            654 => Self::ReimImmobilize,
            655 => Self::ReimSpawnC,
            656 => Self::ReimFrostSlow,
            657 => Self::ReimFrostDoT,
            658 => Self::ReimCSlow,
            663 => Self::KestrelPerkShowHalcyonArrowCharges,
            664 => Self::KestrelPerkAdrenalineControl,
            665 => Self::KestrelAdrenaline,
            666 => Self::KestrelPlayHalcyonArrowImpactSound,
            667 => Self::KestrelReloading,
            668 => Self::KestrelPerkTrapCooldownRefundOnAttack,
            669 => Self::KestrelPerkStealthDisableControl,
            670 => Self::KestrelTrapPerkStealth,
            671 => Self::KestrelTrapPerkArming,
            672 => Self::KestrelTrapReady,
            673 => Self::KestrelTrapExploding,
            674 => Self::KestrelTrapDamage,
            675 => Self::KestrelCanTriggerTrap,
            676 => Self::KestrelStealth,
            677 => Self::KestrelCClientImpact,
            678 => Self::KestrelCClientImpactTarget,
            683 => Self::Rebooting,
            684 => Self::RebootCooldown,
            686 => Self::AlphaSelfDestruct,
            687 => Self::AlphaSelfDestructSelfSpeedBoost,
            701 => Self::LyraHeavyAttackSlow,
            706 => Self::LyraPortalSpeedBoost,
            712 => Self::LyraSpiritFlame,
            713 => Self::LyraSpiritFlameSpeedBoost,
            715 => Self::LyraSpiritFlameHeal,
            733 => Self::OzoAcrobounceFortifiedHealth,
            739 => Self::LanceEmpoweredAutoattackAvailable,
            740 => Self::LanceRecovery,
            741 => Self::LanceGuard,
            742 => Self::LanceGuardOverdrive,
            748 => Self::LanceImmobilize,
            753 => Self::LanceALandingIndicator,
            754 => Self::LanceWithdraw,
            762 => Self::SamuelEmpoweredAttackAvailable,
            768 => Self::SamuelBStandingInDarkField,
            775 => Self::ChurnwalkerChainTether,
            777 => Self::ChurnwalkerChainTetherPull,
            779 => Self::ChurnwalkerBCloud,
            780 => Self::ChurnwalkerChainTetherDamagePfx,
            793 => Self::FlickerBrushStealth,
            800 => Self::FlickerCStealth,
            806 => Self::GwenSelfCleanse,
            807 => Self::GwenPerkPassive,
            808 => Self::GwenPerkTimer,
            809 => Self::GwenPerkReady,
            810 => Self::GwenSlow,
            811 => Self::GwenTravel,
            812 => Self::GwenBTravel,
            813 => Self::GwenBActiveSpeed,
            821 => Self::IdrisPathHandler,
            822 => Self::IdrisPerkWeaponPath,
            823 => Self::IdrisPerkCrystalPath,
            824 => Self::IdrisPerkHybridPath,
            826 => Self::IdrisABarrierLockout,
            827 => Self::IdrisABarrier,
            828 => Self::IdrisAEmpoweredAttackAvailable,
            829 => Self::IdrisRangedEmpoweredAttackAvailable,
            841 => Self::GrumpjawPerkArmor,
            843 => Self::GrumpjawABiteSlow,
            845 => Self::GrumpjawBFrenzy,
            846 => Self::GrumpjawCSelfProjectile,
            847 => Self::GrumpjawEating,
            848 => Self::GrumpjawEaten,
            849 => Self::GrumpjawCGrabbed,
            850 => Self::GrumpjawCBeingTossed,
            860 => Self::TonyAChargedAttack1,
            861 => Self::TonyAChargedAttack2,
            862 => Self::TonyAChargedAttack3,
            863 => Self::TonyASpeedBoostAndDamage,
            864 => Self::TonyBDamageReduction,
            873 => Self::MaleneLightFormPfx,
            874 => Self::MaleneDarkForm,
            876 => Self::MaleneLightEmpAttack,
            877 => Self::MaleneDarkEmpAttack,
            880 => Self::MaleneB1MirrorsBlessing,
            881 => Self::MaleneB2ShadowWalk,
            889 => Self::RezaVolatileSpark,
            891 => Self::RezaCNetherform,
            892 => Self::RezaBEmpoweredAttack,
            923 => Self::GraceAGuardOmni,
            924 => Self::GraceAGuardOmniVisuals,
            929 => Self::GraceCTargetWarmup,
            936 => Self::BaptistePerkEmpowered,
            939 => Self::BaptisteBTetherTarget,
            954 => Self::LorelaiWaterShield,
            430 => Self::PetalSeedLandMine,
            491 => Self::SkaarfGoopPool,
            492 => Self::SkaarfGoopPoolOnFire,
            528 => Self::CelesteStar,
            534 => Self::CelesteCoreCollapse,
            703 => Self::LyraPortal,
            709 => Self::LyraBulwark,
            767 => Self::SamuelDarkField,
            770 => Self::SamuelNightmareWarning,
            771 => Self::SamuelNightmare,
            883 => Self::MaleneShadowBurst,
            949 => Self::LorelaiFishFoodDelay,
            950 => Self::LorelaiFishFoodDamagePerSecond,
            947 => Self::LorelaiWaterSourceEmpowered,
            951 => Self::LorelaiSplashdown,
            983 => Self::VaryaStrikeA,
            984 => Self::VaryaStrikeB,
            985 => Self::VaryaStrikeC,
            986 => Self::VaryaStrikeTalent,
            1298 => Self::ViolaHarmonyNotes,
            1299 => Self::ViolaDiscordNotes,
            1308 => Self::ViolaGrantTempesta,
            1309 => Self::ViolaGrantBallata,
            1310 => Self::ViolaGrantDissonanza,
            1311 => Self::ViolaGrantLullaby,
            961 => Self::VaryaBeamDamage,
            962 => Self::VaryaBeamFx,
            963 => Self::VaryaChainBeamPrimary,
            964 => Self::VaryaChainBeamSecondary,
            965 => Self::VaryaSpearWatchForStun,
            966 => Self::VaryaSpearImpact,
            968 => Self::VaryaQuickSpearAvailable,
            969 => Self::VaryaBControl,
            970 => Self::VaryaBComboASwapInIcon,
            971 => Self::VaryaBComboAPressable,
            973 => Self::VaryaBChargingFx,
            975 => Self::VaryaBBarrier,
            996 => Self::KenseiPassiveBehaviorsBarrier,
            1005 => Self::KenseiBFortifiedHealth,
            1013 => Self::MagnusPerkSpellMark,
            1047 => Self::YlvaAChargeControl,
            1048 => Self::YlvaACharging,
            1049 => Self::YlvaACharged,
            1050 => Self::YlvaBAdrenaline,
            1051 => Self::YlvaTrap,
            1052 => Self::YlvaTrapArming,
            1053 => Self::YlvaTrapArmed,
            1066 => Self::JungleCrystalOrb5v5,
            1069 => Self::JungleWeaponOrb5v5,
            1073 => Self::KineticChargedPlasma,
            1094 => Self::AnkaPerkReady,
            1096 => Self::AnkaADaggerMark,
            1098 => Self::AnkaABlinkedSpeedBoost,
            1101 => Self::AnkaCIAmDashing,
            1130 => Self::Hero057PerkBarrier,
            1133 => Self::Hero057CSteroid,
            1147 => Self::YatesCUntouchable,
            1157 => Self::InaraPTreantObserver,
            1159 => Self::InaraPMarkedTreant,
            1160 => Self::InaraPEmpoweredByTreant,
            1161 => Self::InaraASlow,
            1162 => Self::InaraBIsMarkedHero,
            1164 => Self::InaraCSpeedBoost,
            1165 => Self::InaraCHasDashAvailable,
            1166 => Self::InaraCIsMarkedHero,
            1180 => Self::SanfengPerkDamageReduction,
            1181 => Self::SanfengAbilityOverdriveDebuffBlock,
            1182 => Self::SanfengAInCounterStance,
            1183 => Self::SanfengASuccessfulCounter,
            1184 => Self::SanfengAPostStanceAttack,
            1185 => Self::SanfengBCharging,
            1186 => Self::SanfengCCharging,
            1208 => Self::CaineOutOfAmmo,
            1221 => Self::WarhawkEnhancedBasicAttack,
            1240 => Self::MihoPerkExpose,
            1241 => Self::MihoPerkMaxStacks,
            1242 => Self::MihoPerkExposeCooldown,
            1264 => Self::IshtarPassiveBAttackSpeed,
            1324 => Self::ViolaAShield,
            1325 => Self::ViolaBShield,
            1332 => Self::Sleep,
            1336 => Self::ViolaCleanseSpd,
            1347 => Self::KarasWindBlur,
            // Batch 3 Warriors/Brawlers
            459 => Self::JouleRocketLeapPreTarget,
            460 => Self::JouleRocketLeapSlow,
            462 => Self::JouleCStrafe,
            470 => Self::KrulShadowsEmpowerMe,
            472 => Self::KrulShadowsEmpowerMeSlow,
            476 => Self::KrulHellrazorSlow,
            572 => Self::RonaAttackFasterAfterSecondB,
            575 => Self::RonaRupturedGround,
            577 => Self::RonaStandingOnRupturedGround,
            578 => Self::RonaSecondHitAvailable,
            688 => Self::AlphaSelfDestructSelfSlow,
            689 => Self::AlphaCoreOverloadStacksBuff,
            690 => Self::AlphaCoreOverloadStacksDebuff,
            691 => Self::AlphaASlow,
            693 => Self::AlphaThrusterPfx,
            723 => Self::OzoA2Available,
            724 => Self::OzoA3Available,
            725 => Self::OzoBounceTarget,
            728 => Self::OzoBounceNext,
            729 => Self::OzoBounceFinal,
            731 => Self::OzoBounceSlow,
            732 => Self::OzoBounceSpeed,
            734 => Self::OzoRolling,
            857 => Self::TonyPerkBarrierControl,
            858 => Self::TonyPerkBarrier,
            865 => Self::TonyBTauntSfx,
            938 => Self::BaptisteACc,
            940 => Self::BaptisteBTetherCc,
            941 => Self::BaptisteUltimateDot,
            942 => Self::BaptisteUltimateCc,
            1000 => Self::KenseiAStepCounter,
            1002 => Self::KenseiASlow,
            1003 => Self::KenseiBEmpowered,
            1006 => Self::KenseiBBonusMoveSpeed,
            1191 => Self::LeoPerkSpeedBoost,
            1192 => Self::LeoABleedDot,
            1193 => Self::LeoBSlow,
            1194 => Self::LeoBRoot,
            1195 => Self::LeoCShovedHero,
            1197 => Self::LeoCCycloneDash,
            1198 => Self::LeoCDashAndEmpower,
            1357 => Self::ShinBSlow,
            1358 => Self::ShinBRoot,
            // Batch 4 Captains/Supports
            514 => Self::ArdanArena,
            515 => Self::ArdanArenaStunned,
            520 => Self::ArdanASlow,
            559 => Self::FortressSlow,
            750 => Self::LanceBStunPending,
            791 => Self::FlickerBrushStealthCharging,
            794 => Self::FlickerAFairyTrap,
            795 => Self::FlickerAImmobilize,
            796 => Self::FlickerBField,
            797 => Self::FlickerBSlow,
            918 => Self::GracePostAbilityBonuses,
            931 => Self::GraceCSelfDuringChannel,
            1143 => Self::YatesBIsCasting,
            1144 => Self::YatesCIsCasting,
            1145 => Self::YatesCPlayTeleportEffect,
            1148 => Self::YatesCLandingEffect,
            1149 => Self::YatesCLandingIndicator,
            1150 => Self::YatesCSlow,
            1151 => Self::YatesCBarrier,
            _ => return None,
        })
    }

    /// Returns whether the multiplayer client locally mutates `StatBlock.stat[18]` (`MoveSpeed`)
    /// when applying this buff. Verified by exhaustive ARM64 disassembly to be `false` for all
    /// `1,381` `*KindredBuffs*` entries when `IsServer() == 0`.
    pub const fn client_mutates_stat18(self) -> bool {
        let _ = self;
        false
    }

    /// Returns `true` when the client executes `ActionSpeedBoost::onStart` (`0xc47700`) locally
    /// on `MovementComponent` (`MAX()` across active boosts, never summed) without requiring a
    /// duplicate `0x041C(attr=18)` flat modifier.
    pub const fn client_applies_action_speed_boost(self) -> bool {
        matches!(
            self,
            Self::SpeedDecayingUsingBuffVar
                | Self::SpawnStageMidMatchSpeedBoost
                | Self::SpawnStageMatchStartSpeedBoost
                | Self::ItemSprintBootsSprint
                | Self::ItemTravelBootsSprint
                | Self::ItemJourneyBootsSprint
                | Self::ItemHalcyonChargersSprint
                | Self::ItemWarTreadsSpeed
        )
    }

    /// Returns `true` when this buff corresponds to a speed-modifying gameplay effect whose
    /// authoritative move-speed change must be paired with `0x041C(attr=18)` from the server.
    pub const fn requires_server_move_speed_sync(self) -> bool {
        matches!(
            self,
            Self::FlatSpeedBoost
                | Self::Stealth
                | Self::Slow
                | Self::SlowUsingBuffVar
                | Self::SlowDecayingUsingBuffVar
                | Self::BlitzRevampSpawnSpeedBoost
                | Self::SpawnStageMidMatchSpeedBoost
                | Self::SpawnStageMatchStartSpeedBoost
                | Self::SpawnStageRechargeAndAlwaysSpeedBoost
                | Self::ItemSprintBoots
                | Self::ItemTravelBoots
                | Self::ItemJourneyBoots
                | Self::ItemHalcyonChargers
                | Self::ItemSprintBootsSprint
                | Self::ItemTravelBootsSprint
                | Self::ItemJourneyBootsSprint
                | Self::ItemHalcyonChargersSprint
                | Self::ItemWarTreadsSpeed
                | Self::ItemTeleportBootsControl
                | Self::ItemTeleportBootsChanneling
                | Self::ItemTeleportBootsEndPoint
                | Self::ItemTeleportBootsStructureBarrier
                | Self::ItemPulseweaveSlow
                | Self::CatherineMercilessPursuitSpeed
                | Self::RingoAchillesShotSlow
                | Self::RingoTwirlingSilver
                | Self::AdagioArcaneFireSlow
                | Self::KoshkaHeroicPerkBloodRush
                | Self::SawRoadieRun
                | Self::SkaarfUltSlow
                | Self::SkaarfGoopPoolSlow
                | Self::TakaSpeedBoost
                | Self::TakaSmokeBombInvisibility
                | Self::ArdanSpeedBoost
                | Self::FortressRally
                | Self::BaronASlow
                | Self::PhinnResistCcSlowedInstead
                | Self::PhinnGroundSlamSlow
                | Self::BlackfeatherSpeedBoost
                | Self::BlackfeatherMoveSpeedAfterUlt
                | Self::ReimFrostSlow
                | Self::ReimCSlow
                | Self::KestrelPerkStealthDisableControl
                | Self::KestrelTrapPerkStealth
                | Self::KestrelStealth
                | Self::AlphaSelfDestructSelfSpeedBoost
                | Self::LyraPortalSpeedBoost
                | Self::LyraSpiritFlameSpeedBoost
                | Self::GwenSlow
                | Self::GwenTravel
                | Self::GwenBTravel
                | Self::GwenBActiveSpeed
                | Self::GrumpjawABiteSlow
                | Self::TonyASpeedBoostAndDamage
                | Self::AnkaABlinkedSpeedBoost
                | Self::InaraASlow
                | Self::InaraCSpeedBoost
                | Self::ViolaCleanseSpd
                | Self::KarasWindBlur
        )
    }
}

impl BuffPrefix {
    pub fn timed_self(actor: u32, instance: u32, definition: BuffDefinition, seconds: f32) -> Self {
        Self {
            target: actor,
            source: actor,
            duration_bits: half::f16::from_f32(seconds).to_bits(),
            instance,
            definition: definition as u16,
        }
    }

    pub fn set_duration(&mut self, seconds: f32) {
        self.duration_bits = half::f16::from_f32(seconds).to_bits();
    }

    pub fn duration(self) -> f32 {
        half::f16::from_bits(self.duration_bits).to_f32()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct BuffExtras {
    pub stacks: u16,
    /// Two formatter float operands and two further words. Their gameplay
    /// meanings are unresolved; preserve all four original bit patterns.
    pub words: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffExtendedWire {
    prefix: BuffPrefix,
    extras: BuffExtras,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuffApplication<'a> {
    pub prefix: BuffPrefix,
    pub extras: Option<BuffExtras>,
    /// Longer archive variants carry bytes beyond the native formatter.
    pub suffix: &'a [u8],
}

impl<'a> BuffApplication<'a> {
    /// IEEE-754 binary16 `-1.0` (`0xBC00`), representing an infinite/untimed buff duration.
    pub const INFINITE_DURATION_BITS: u16 = 0xbc00;

    /// Constructs an extended `0x043F` talent buff application carrying the `*KindredBuffs*`
    /// definition index (`0..=1380`) and the authoritative `level` in `words[2]`.
    pub const fn talent_extended(actor: u32, instance: u32, definition: u16, level: u8) -> Self {
        Self {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: Self::INFINITE_DURATION_BITS,
                instance,
                definition,
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0, 0, level as u32, 0],
            }),
            suffix: &[],
        }
    }

    /// Constructs an extended `0x043F` `Buff_SpawnStage_MatchStart_ShoppingDelay` (`def=255`)
    /// application that locks the hero in SpawnStage until match clock reaches `delay_seconds`.
    pub const fn shopping_delay(actor: u32, instance: u32, delay_seconds: f32) -> Self {
        Self {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: Self::INFINITE_DURATION_BITS,
                instance,
                definition: BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw(),
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [delay_seconds.to_bits(), 0, 0, 0],
            }),
            suffix: &[],
        }
    }

    pub(crate) fn decode(opcode: u16, body: &'a [u8]) -> Option<Self> {
        let mut cursor = Cursor::new(body);
        match (Opcode::try_from(opcode).ok()?, body.len()) {
            (Opcode::ApplyBuffCompact, COMPACT_PREFIX_LEN | 22) => {
                let prefix = BuffPrefix::read_be(&mut cursor).ok()?;
                Some(Self {
                    prefix,
                    extras: None,
                    suffix: &body[COMPACT_PREFIX_LEN..],
                })
            }
            (Opcode::ApplyBuffExtended, EXTENDED_PREFIX_LEN | 38) => {
                let wire = BuffExtendedWire::read_be(&mut cursor).ok()?;
                Some(Self {
                    prefix: wire.prefix,
                    extras: Some(wire.extras),
                    suffix: &body[EXTENDED_PREFIX_LEN..],
                })
            }
            _ => None,
        }
    }

    pub fn to_message(self) -> io::Result<Message> {
        match self.extras {
            Some(extras) => fixed_body::message_with_padding(
                Opcode::ApplyBuffExtended,
                &BuffExtendedWire {
                    prefix: self.prefix,
                    extras,
                },
                EXTENDED_PREFIX_LEN,
                self.suffix,
            ),
            None => fixed_body::message_with_padding(
                Opcode::ApplyBuffCompact,
                &self.prefix,
                COMPACT_PREFIX_LEN,
                self.suffix,
            ),
        }
        .map_err(|_| invalid("unsupported buff application suffix length"))
    }
}

/// Recorded mutations address the active application by its target and instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuffChange {
    Duration(f32),
    Cancel,
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuffMutation<'a> {
    pub target: u32,
    pub instance: u32,
    pub change: BuffChange,
    pub padding: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
struct BuffMutationDurationWire {
    target: u32,
    instance: u32,
    duration: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffMutationTerminalWire {
    target: u32,
    instance: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffStackWire {
    target: u32,
    instance: u32,
    count: u32,
}

/// Native ActionModifyBuffStack. `instance` identifies a buff on this actor.
/// Preserve the full unsigned count and any capture-format suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuffStack<'a> {
    pub target: u32,
    pub instance: u32,
    pub count: u32,
    pub suffix: &'a [u8],
}

impl BuffStack<'_> {
    pub fn to_message(self) -> io::Result<Message> {
        fixed_body::message_with_padding(
            Opcode::ModifyBuffStack,
            &BuffStackWire {
                target: self.target,
                instance: self.instance,
                count: self.count,
            },
            STACK_PREFIX_LEN,
            self.suffix,
        )
        .map_err(|_| invalid("unsupported buff stack suffix length"))
    }
}

/// `0x0447 DecrementBuffStack`: 12-byte buff stack decrement frame (often padded to 14 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DecrementBuffStackBody {
    /// Target wire actor identifier.
    pub target: u32,
    /// Active buff instance identifier.
    pub instance: u32,
    /// Number of stacks to remove.
    pub count: u32,
}
fixed_packet!(DecrementBuffStackBody, Opcode::DecrementBuffStack, 12);

impl Message {
    /// Reads the Android native prefix and the observed extended capture form.
    pub fn buff_stack(&self) -> Option<BuffStack<'_>> {
        if !self.is(Opcode::ModifyBuffStack) {
            return None;
        }
        let (wire, suffix): (BuffStackWire, _) =
            fixed_body::read_with_padding(&self.body, STACK_PREFIX_LEN).ok()?;
        Some(BuffStack {
            target: wire.target,
            instance: wire.instance,
            count: wire.count,
            suffix,
        })
    }

    /// Distinguishes a duration update, explicit cancellation and timeout.
    pub fn buff_mutation(&self) -> Option<BuffMutation<'_>> {
        BuffMutation::decode(self.opcode, &self.body)
    }
}

impl<'a> BuffMutation<'a> {
    fn decode(op: u16, body: &'a [u8]) -> Option<Self> {
        match Opcode::try_from(op).ok()? {
            Opcode::ModifyBuffDuration => {
                let (wire, padding): (BuffMutationDurationWire, _) =
                    fixed_body::read_with_padding(body, MUTATION_DURATION_PREFIX_LEN).ok()?;
                Some(Self {
                    target: wire.target,
                    instance: wire.instance,
                    change: BuffChange::Duration(wire.duration),
                    padding,
                })
            }
            opcode @ (Opcode::CancelBuff | Opcode::TimeoutBuff) => {
                let (wire, padding): (BuffMutationTerminalWire, _) =
                    fixed_body::read_with_padding(body, MUTATION_TERMINAL_PREFIX_LEN).ok()?;
                Some(Self {
                    target: wire.target,
                    instance: wire.instance,
                    change: if opcode == Opcode::CancelBuff {
                        BuffChange::Cancel
                    } else {
                        BuffChange::Timeout
                    },
                    padding,
                })
            }
            _ => None,
        }
    }

    pub fn to_message(self) -> io::Result<Message> {
        match self.change {
            BuffChange::Duration(duration) => fixed_body::message_with_padding(
                Opcode::ModifyBuffDuration,
                &BuffMutationDurationWire {
                    target: self.target,
                    instance: self.instance,
                    duration,
                },
                MUTATION_DURATION_PREFIX_LEN,
                self.padding,
            ),
            BuffChange::Cancel => fixed_body::message_with_padding(
                Opcode::CancelBuff,
                &BuffMutationTerminalWire {
                    target: self.target,
                    instance: self.instance,
                },
                MUTATION_TERMINAL_PREFIX_LEN,
                self.padding,
            ),
            BuffChange::Timeout => fixed_body::message_with_padding(
                Opcode::TimeoutBuff,
                &BuffMutationTerminalWire {
                    target: self.target,
                    instance: self.instance,
                },
                MUTATION_TERMINAL_PREFIX_LEN,
                self.padding,
            ),
        }
        .map_err(|_| invalid("unsupported buff mutation padding length"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fields;

    #[test]
    fn buff_stack_preserves_both_native_shapes_and_the_existing_word_view() {
        let bytes = [
            0, 0, 5, 220, 0x12, 0x34, 0x56, 0x78, 0, 0, 3, 32, 0xAB, 0xCD,
        ];
        for len in [12, 14] {
            let msg = Message::known(Opcode::ModifyBuffStack, &bytes[..len]);
            let change = msg.buff_stack().unwrap();
            assert_eq!(
                change,
                BuffStack {
                    target: 1500,
                    instance: 0x12345678,
                    count: 800,
                    suffix: &bytes[12..len]
                }
            );
            assert_eq!(change.to_message().unwrap(), msg);
            assert!(matches!(msg.fields(), Ok(Fields::ActionWords(_))));
            let zero = BuffStack { count: 0, ..change }.to_message().unwrap();
            assert_eq!(zero.buff_stack().unwrap().count, 0);
            assert!(
                BuffStack {
                    suffix: &[0],
                    ..change
                }
                .to_message()
                .is_err()
            );
        }
        for n in [11, 13, 15] {
            assert!(
                Message::known(Opcode::ModifyBuffStack, vec![0; n])
                    .buff_stack()
                    .is_none()
            );
        }
        assert!(
            Message::known(Opcode::ModifyItemStack, bytes)
                .buff_stack()
                .is_none()
        );
    }

    #[test]
    fn all_four_lengths_preserve_references_half_bits_and_unknown_words() {
        let prefix = BuffPrefix {
            target: 0x10203040,
            source: 0x802030ff,
            duration_bits: 0x7e51,
            instance: 0xfe123456,
            definition: 0x8492,
        };
        let extras = BuffExtras {
            stacks: 0xfedc,
            words: [0x80000000, 0x7fc04201, 0x01020304, 0xffffffff],
        };
        for (ext, suffix) in [
            (None, &[][..]),
            (None, &[1, 2, 3, 4, 5, 6]),
            (Some(extras), &[]),
            (Some(extras), &[9, 8, 7, 6]),
        ] {
            let original = BuffApplication {
                prefix,
                extras: ext,
                suffix,
            };
            let message = original.to_message().unwrap();
            assert_eq!(
                &message.body[8..16],
                &[0x7e, 0x51, 0xfe, 0x12, 0x34, 0x56, 0x84, 0x92]
            );
            if ext.is_some() {
                assert_eq!(&message.body[16..22], &[0xfe, 0xdc, 0x80, 0, 0, 0]);
            }
            let Fields::BuffApplication(decoded) = message.fields().unwrap() else {
                panic!()
            };
            assert_eq!(decoded, original);
            assert_eq!(decoded.to_message().unwrap(), message);
            for suffix in [&[0][..], &[0; 7]] {
                assert!(BuffApplication { suffix, ..original }.to_message().is_err());
            }
            assert!(
                BuffApplication::decode(message.opcode, &message.body[..message.body.len() - 1])
                    .is_none()
            );
        }
        for (bits, value) in [
            (0xbc00, -1.),
            (0x3e00, 1.5),
            (0x8000, -0.),
            (1, 2f32.powi(-24)),
            (0x7c00, f32::INFINITY),
        ] {
            assert_eq!(
                BuffPrefix {
                    duration_bits: bits,
                    ..prefix
                }
                .duration()
                .to_bits(),
                value.to_bits()
            );
        }
        assert!(prefix.duration().is_nan());
    }

    #[test]
    fn duration_cancel_and_timeout_keep_the_actor_instance_key() {
        for (opcode, prefix) in [
            (crate::wire_opcode::ModifyBuffDuration, 12),
            (crate::wire_opcode::CancelBuff, 8),
            (crate::wire_opcode::TimeoutBuff, 8),
        ] {
            let mut body = Vec::from(1500u32.to_be_bytes());
            body.extend(0x12345678u32.to_be_bytes());
            if prefix == 12 {
                body.extend(8f32.to_be_bytes());
            }
            for size in [prefix, 14] {
                body.resize(size, 0xab);
                let message = Message::new(opcode, body.clone());
                let action = message.buff_mutation().unwrap();
                assert_eq!((action.target, action.instance), (1500, 0x12345678));
                let expected = match opcode {
                    crate::wire_opcode::ModifyBuffDuration => BuffChange::Duration(8.),
                    crate::wire_opcode::CancelBuff => BuffChange::Cancel,
                    _ => BuffChange::Timeout,
                };
                assert_eq!(action.change, expected);
                assert_eq!(action.padding, &body[prefix..]);
                assert_eq!(action.to_message().unwrap(), message);
                assert!(
                    BuffMutation {
                        padding: &[7],
                        ..action
                    }
                    .to_message()
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn decrement_buff_stack_roundtrips() {
        let dec = DecrementBuffStackBody {
            target: 2000,
            instance: 44,
            count: 1,
        };
        let dec_padded = dec.encode_padded();
        assert_eq!(dec_padded.body.len(), 14);
        assert_eq!(
            DecrementBuffStackBody::read_padded_zero(&dec_padded.body).ok(),
            Some(dec)
        );
        assert!(DecrementBuffStackBody::read_padded_zero(&dec.encode().body).is_err());
        assert_eq!(
            DecrementBuffStackBody::read_exact_or_padded(&dec.encode().body).ok(),
            Some(dec)
        );
    }

    #[test]
    fn shopping_delay_matches_official_c65272bb_wire_bytes() {
        // Verified `c65272bb.0.vgr` t=2.00s `0x043F` body (38B Blowfish-aligned):
        // tgt=1523 (0x05F3), src=1523, dur=0xBC00 (-1.0), inst=2170 (0x087A),
        // def=255 (0x00FF), stacks=1, words=[10.0f32 (0x4120_0000), 0, 0, 0], pad=[0; 4].
        let expected_padded: [u8; 38] = [
            0x00, 0x00, 0x05, 0xf3, // target = 1523
            0x00, 0x00, 0x05, 0xf3, // source = 1523
            0xbc, 0x00, // duration_bits = f16(-1.0)
            0x00, 0x00, 0x08, 0x7a, // instance = 2170
            0x00, 0xff, // definition = SpawnStageMatchStartShoppingDelay (255)
            0x00, 0x01, // stacks = 1
            0x41, 0x20, 0x00, 0x00, // words[0] = 10.0f32
            0x00, 0x00, 0x00, 0x00, // words[1] = 0
            0x00, 0x00, 0x00, 0x00, // words[2] = 0
            0x00, 0x00, 0x00, 0x00, // words[3] = 0
            0x00, 0x00, 0x00, 0x00, // 4B zero alignment suffix
        ];

        let app = BuffApplication::shopping_delay(1523, 2170, 10.0);
        let msg = app.to_message().unwrap();
        assert_eq!(msg.opcode, Opcode::ApplyBuffExtended.raw());
        assert_eq!(msg.body, expected_padded[..34]);

        let cipher = crate::MatchCipher::new("c65272bb-shopping-delay");
        let wire = cipher.encode(&msg).unwrap();
        let decrypted = cipher.decode(&wire[2..]).unwrap();
        assert_eq!(decrypted.opcode, Opcode::ApplyBuffExtended.raw());
        assert_eq!(decrypted.body, expected_padded);

        let Fields::BuffApplication(decoded) = decrypted.fields().unwrap() else {
            panic!("expected BuffApplication fields");
        };
        assert_eq!(decoded.prefix, app.prefix);
        assert_eq!(decoded.extras, app.extras);
        assert_eq!(decoded.suffix, &[0u8; 4]);
        assert_eq!(decoded.prefix.duration(), -1.0);
        assert_eq!(decoded.to_message().unwrap().body, expected_padded);
    }

    #[test]
    fn named_buff_definitions_match_kindred_buffs_indices() {
        for (def, expected) in [
            (BuffDefinition::TalentBonusDefense, 2),
            (BuffDefinition::TalentBonusAttackSpeed, 4),
            (BuffDefinition::TalentBonusDamageAttackSpeed, 5),
            (BuffDefinition::FlatSpeedBoost, 21),
            (BuffDefinition::Stunned, 22),
            (BuffDefinition::Withdraw, 25),
            (BuffDefinition::WithdrawPing, 26),
            (BuffDefinition::DisplacementLock, 34),
            (BuffDefinition::Slow, 35),
            (BuffDefinition::SelfProjectile, 52),
            (BuffDefinition::Revealed, 61),
            (BuffDefinition::RevealToBestowersTeam, 62),
            (BuffDefinition::RevealToBestowersTeamTrueSight, 63),
            (BuffDefinition::GloballyVisible, 66),
            (BuffDefinition::BlitzRegeneration, 132),
            (BuffDefinition::BlitzRevampSpawnSpeedBoost, 133),
            (BuffDefinition::ShopCanShopIcon, 173),
            (BuffDefinition::ShopAllowStorePurchase, 174),
            (BuffDefinition::ShopGrantStoreAccess5v5Base, 177),
            (BuffDefinition::TurretShredsMinions, 194),
            (BuffDefinition::TurretBackdoorBarrier, 198),
            (BuffDefinition::TurretBackdoorBarrier5v5, 199),
            (BuffDefinition::TurretDamageReduction5v5, 200),
            (BuffDefinition::TurretHitReactKraken, 204),
            (BuffDefinition::TurretInvulnerable, 205),
            (BuffDefinition::VainNodeBackdoorBarrier, 207),
            (BuffDefinition::SpawnStageRecharge, 251),
            (BuffDefinition::SpawnStageMurder, 252),
            (BuffDefinition::SpawnStageMidMatchSpeedBoost, 253),
            (BuffDefinition::SpawnStageMatchStartSpeedBoost, 254),
            (BuffDefinition::SpawnStageMatchStartShoppingDelay, 255),
            (BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost, 256),
            (BuffDefinition::ItemAftershockAttackBuff, 272),
            (BuffDefinition::ItemSerpentMask, 305),
            (BuffDefinition::ItemSlumberingHuskFortifiedHealth, 315),
            (BuffDefinition::ItemSpellfireDamage, 324),
            (BuffDefinition::ItemMidVamp, 327),
            (BuffDefinition::ItemStormguardBannerHitPfx, 334),
            (BuffDefinition::ItemProtectorContractBarrier, 347),
            (BuffDefinition::ItemPulseweaveActive, 352),
            (BuffDefinition::ItemPulseweaveSlow, 353),
            (BuffDefinition::CatherineMercilessPursuitStun, 371),
            (BuffDefinition::CatherineStormguard, 373),
            (BuffDefinition::RingoHeroicPerkDoubleDown, 378),
            (BuffDefinition::RingoDoubleDownCritNext, 379),
            (BuffDefinition::RingoTwirlingSilver, 381),
            (BuffDefinition::RingoHellfireBrewBurn, 382),
            (BuffDefinition::AdagioArcaneFire, 387),
            (BuffDefinition::AdagioArcaneFireHeal, 388),
            (BuffDefinition::AdagioArcaneFireSlow, 389),
            (BuffDefinition::GlaiveCritPfx, 406),
            (BuffDefinition::GlaiveAfterburnKnockbackWindUp, 408),
            (BuffDefinition::GlaiveAbilityPerkBloodsong, 411),
            (BuffDefinition::PetalYummy, 422),
            (BuffDefinition::SkaarfUltSlow, 483),
            (BuffDefinition::SkaarfGoopPoolSlow, 488),
            (BuffDefinition::SkaarfBurn, 493),
            (BuffDefinition::TakaHeroicPerkKi, 502),
            (BuffDefinition::TakaSpeedBoost, 505),
            (BuffDefinition::TakaMortalWound, 506),
            (BuffDefinition::TakaSmokeBombInvisibility, 507),
            (BuffDefinition::BaronPerkAAlternateTubes, 586),
            (BuffDefinition::BaronAWarning, 587),
            (BuffDefinition::BaronASlow, 589),
            (BuffDefinition::BaronBCharging, 590),
            (BuffDefinition::BaronCWarningAlliesOnly, 594),
            (BuffDefinition::PhinnPerkResistCc, 627),
            (BuffDefinition::PhinnGroundSlamSlow, 629),
            (BuffDefinition::PhinnPoliteCompanyFortifiedHealth, 632),
            (BuffDefinition::PhinnBeingPulled, 633),
            (BuffDefinition::BlackfeatherHeartThrob, 641),
            (BuffDefinition::KrulSpectralSmiteDebuff, 474),
            (BuffDefinition::VoxSoundwave, 543),
            (BuffDefinition::VoxSoundwaveSlow, 544),
            (BuffDefinition::VoxResonance, 545),
            (BuffDefinition::VoxResonanceProc, 546),
            (BuffDefinition::VoxCWaitForIt, 547),
            (BuffDefinition::FortressPrey, 555),
            (BuffDefinition::FortressBleeding, 557),
            (BuffDefinition::RezaVolatileSpark, 889),
            (BuffDefinition::VaryaChainBeamPrimary, 963),
            (BuffDefinition::VaryaChainBeamSecondary, 964),
            (BuffDefinition::VaryaQuickSpearAvailable, 968),
            (BuffDefinition::VaryaBControl, 969),
            (BuffDefinition::VaryaBComboASwapInIcon, 970),
            (BuffDefinition::VaryaBComboAPressable, 971),
            (BuffDefinition::VaryaBChargingFx, 973),
            (BuffDefinition::AnkaADaggerMark, 1096),
            (BuffDefinition::MihoPerkExpose, 1240),
            (BuffDefinition::MihoPerkMaxStacks, 1241),
            (BuffDefinition::BlackfeatherSlashBarrier, 642),
            (BuffDefinition::BlackfeatherUltBonusDefense, 646),
            (BuffDefinition::BlackfeatherSpeedBoost, 647),
            (BuffDefinition::ReimPerkFrost, 652),
            (BuffDefinition::ReimImmobilize, 654),
            (BuffDefinition::ReimFrostSlow, 656),
            (BuffDefinition::KestrelAdrenaline, 665),
            (BuffDefinition::KestrelReloading, 667),
            (BuffDefinition::KestrelTrapPerkStealth, 670),
            (BuffDefinition::KestrelTrapPerkArming, 671),
            (BuffDefinition::KestrelStealth, 676),
            (BuffDefinition::LyraSpiritFlameHeal, 715),
            (BuffDefinition::LyraHeavyAttackSlow, 701),
            (BuffDefinition::LanceEmpoweredAutoattackAvailable, 739),
            (BuffDefinition::LanceGuard, 741),
            (BuffDefinition::LanceImmobilize, 748),
            (BuffDefinition::SamuelEmpoweredAttackAvailable, 762),
            (BuffDefinition::ChurnwalkerChainTether, 775),
            (BuffDefinition::ChurnwalkerChainTetherPull, 777),
            (BuffDefinition::ChurnwalkerBCloud, 779),
            (BuffDefinition::ChurnwalkerChainTetherDamagePfx, 780),
            (BuffDefinition::FlickerBrushStealth, 793),
            (BuffDefinition::FlickerCStealth, 800),
            (BuffDefinition::GwenSelfCleanse, 806),
            (BuffDefinition::GwenPerkPassive, 807),
            (BuffDefinition::GwenPerkTimer, 808),
            (BuffDefinition::GwenPerkReady, 809),
            (BuffDefinition::GwenSlow, 810),
            (BuffDefinition::GwenTravel, 811),
            (BuffDefinition::GwenBTravel, 812),
            (BuffDefinition::GwenBActiveSpeed, 813),
            (BuffDefinition::IdrisDontCatch, 818),
            (BuffDefinition::IdrisStaminaPaused, 820),
            (BuffDefinition::IdrisPathHandler, 821),
            (BuffDefinition::IdrisPerkWeaponPath, 822),
            (BuffDefinition::IdrisPerkCrystalPath, 823),
            (BuffDefinition::IdrisPerkHybridPath, 824),
            (BuffDefinition::IdrisABarrierLockout, 826),
            (BuffDefinition::IdrisAEmpoweredAttackAvailable, 828),
            (BuffDefinition::IdrisRangedEmpoweredAttackAvailable, 829),
            (BuffDefinition::GrumpjawPerkArmor, 841),
            (BuffDefinition::GrumpjawBFrenzy, 845),
            (BuffDefinition::GrumpjawEating, 847),
            (BuffDefinition::TonyAChargedAttack1, 860),
            (BuffDefinition::TonyAChargedAttack2, 861),
            (BuffDefinition::TonyAChargedAttack3, 862),
            (BuffDefinition::MaleneLightEmpAttack, 876),
            (BuffDefinition::MaleneDarkEmpAttack, 877),
            (BuffDefinition::RezaCNetherform, 891),
            (BuffDefinition::BaptistePerkEmpowered, 936),
            (BuffDefinition::MagnusPerkSpellMark, 1013),
            (BuffDefinition::AnkaPerkReady, 1094),
            (BuffDefinition::InaraCSpeedBoost, 1164),
            (BuffDefinition::InaraCHasDashAvailable, 1165),
            (BuffDefinition::SanfengPerkDamageReduction, 1180),
            (BuffDefinition::SanfengAInCounterStance, 1182),
            (BuffDefinition::SanfengBCharging, 1185),
            (BuffDefinition::SanfengCCharging, 1186),
            (BuffDefinition::WarhawkEnhancedBasicAttack, 1221),
            (BuffDefinition::JouleRocketLeapPreTarget, 459),
            (BuffDefinition::JouleRocketLeapSlow, 460),
            (BuffDefinition::JouleCStrafe, 462),
            (BuffDefinition::KrulShadowsEmpowerMe, 470),
            (BuffDefinition::KrulShadowsEmpowerMeSlow, 472),
            (BuffDefinition::KrulHellrazorSlow, 476),
            (BuffDefinition::ArdanArena, 514),
            (BuffDefinition::ArdanArenaStunned, 515),
            (BuffDefinition::ArdanASlow, 520),
            (BuffDefinition::FortressSlow, 559),
            (BuffDefinition::RonaAttackFasterAfterSecondB, 572),
            (BuffDefinition::RonaRupturedGround, 575),
            (BuffDefinition::RonaStandingOnRupturedGround, 577),
            (BuffDefinition::RonaSecondHitAvailable, 578),
            (BuffDefinition::AlphaSelfDestructSelfSlow, 688),
            (BuffDefinition::AlphaCoreOverloadStacksBuff, 689),
            (BuffDefinition::AlphaCoreOverloadStacksDebuff, 690),
            (BuffDefinition::AlphaASlow, 691),
            (BuffDefinition::AlphaThrusterPfx, 693),
            (BuffDefinition::OzoA2Available, 723),
            (BuffDefinition::OzoA3Available, 724),
            (BuffDefinition::OzoBounceTarget, 725),
            (BuffDefinition::OzoBounceNext, 728),
            (BuffDefinition::OzoBounceFinal, 729),
            (BuffDefinition::OzoBounceSlow, 731),
            (BuffDefinition::OzoBounceSpeed, 732),
            (BuffDefinition::OzoRolling, 734),
            (BuffDefinition::LanceBStunPending, 750),
            (BuffDefinition::FlickerBrushStealthCharging, 791),
            (BuffDefinition::FlickerAFairyTrap, 794),
            (BuffDefinition::FlickerAImmobilize, 795),
            (BuffDefinition::FlickerBField, 796),
            (BuffDefinition::FlickerBSlow, 797),
            (BuffDefinition::TonyPerkBarrierControl, 857),
            (BuffDefinition::TonyPerkBarrier, 858),
            (BuffDefinition::TonyBTauntSfx, 865),
            (BuffDefinition::GracePostAbilityBonuses, 918),
            (BuffDefinition::GraceCSelfDuringChannel, 931),
            (BuffDefinition::BaptisteACc, 938),
            (BuffDefinition::BaptisteBTetherCc, 940),
            (BuffDefinition::BaptisteUltimateDot, 941),
            (BuffDefinition::BaptisteUltimateCc, 942),
            (BuffDefinition::KenseiAStepCounter, 1000),
            (BuffDefinition::KenseiASlow, 1002),
            (BuffDefinition::KenseiBEmpowered, 1003),
            (BuffDefinition::KenseiBBonusMoveSpeed, 1006),
            (BuffDefinition::YatesBIsCasting, 1143),
            (BuffDefinition::YatesCIsCasting, 1144),
            (BuffDefinition::YatesCPlayTeleportEffect, 1145),
            (BuffDefinition::YatesCLandingEffect, 1148),
            (BuffDefinition::YatesCLandingIndicator, 1149),
            (BuffDefinition::YatesCSlow, 1150),
            (BuffDefinition::YatesCBarrier, 1151),
            (BuffDefinition::LeoPerkSpeedBoost, 1191),
            (BuffDefinition::LeoABleedDot, 1192),
            (BuffDefinition::LeoBSlow, 1193),
            (BuffDefinition::LeoBRoot, 1194),
            (BuffDefinition::LeoCShovedHero, 1195),
            (BuffDefinition::LeoCCycloneDash, 1197),
            (BuffDefinition::LeoCDashAndEmpower, 1198),
            (BuffDefinition::ShinBSlow, 1357),
            (BuffDefinition::ShinBRoot, 1358),
        ] {
            assert_eq!(def.as_raw(), expected);
            assert_eq!(BuffDefinition::from_raw(expected), Some(def));
            assert!(def.as_raw() <= MAX_KINDRED_BUFF_DEF_ID);
            assert!(!def.client_mutates_stat18());
        }
        assert_eq!(BuffDefinition::from_raw(9999), None);
        assert!(BuffDefinition::SpawnStageMatchStartSpeedBoost.requires_server_move_speed_sync());
        assert!(BuffDefinition::TakaSmokeBombInvisibility.requires_server_move_speed_sync());
        assert!(!BuffDefinition::Stunned.requires_server_move_speed_sync());
    }
}
