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
    /// `Buff_AttachCamera`. A shattered Vain Crystal holds the match-end camera.
    AttachCamera = 17,
    BlockDebuffs = 18,
    /// ARAL 00 #6722 and #23961. Observed after Bulwark and knockback.
    DisplacementInterruption = 19,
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
    Ace = 30,
    MinionAce = 212,
    MinionCaptain = 216,
    MinionCaptainBuff = 217,
    ItemSilence = 31,
    Silence = 32,
    DisplacementLock = 34,
    Slow = 35,
    Fear = 36,
    DelayedKill = 38,
    DelayedDestroy = 39,
    /// `Buff_Emote_Taunt`: the taunt animation, cancelled when interrupted.
    EmoteTaunt = 41,
    /// `Buff_Emote_Taunt_VO_Cooldown`: never cancelled early.
    EmoteTauntVoCooldown = 42,
    Stasis = 43,
    AmbientGoldPayout = 44,
    AmbientGoldStacks = 45,
    Taunt = 46,
    HealPercentUsingBuffVar = 51,
    SelfProjectile = 52,
    SlowUsingBuffVar = 53,
    SlowDecayingUsingBuffVar = 54,
    Cleanse = 56,
    RiverHero = 60,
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
    AralOnSpawnPlatform = 121,
    AralHeroStats = 122,
    AralHeroRegen = 123,
    /// `Buff_ARAL_Minions_Stats`, the controller every ARAL lane minion is born with.
    AralMinionStats = 124,
    BlitzRegeneration = 132,
    BlitzRevampSpawnSpeedBoost = 133,
    BlitzSentryDefense = 143,
    BlitzMinionStats = 145,
    BlitzMonsterStats = 146,
    BlitzTurretStats = 147,
    BlitzBlackfeatherBalance = 151,
    BlitzKestrelBalance = 152,
    BlitzKrulBalance = 153,
    BlitzSkaarfBalance = 154,
    BlitzTakaBalance = 155,
    ShopCanShopIcon = 173,
    ShopAllowStorePurchase = 174,
    ShopGrantStoreAccessLevelDefaultStore = 176,
    ShopGrantStoreAccess5v5Base = 177,
    NexusLifeTimePfx = 178,
    NexusHitReactKraken = 179,
    RiverAuraChecker = 186,
    RiverCombatLockout = 187,
    RiverBonus = 188,
    TurretDamageAmp = 193,
    TurretShredsMinions = 194,
    TurretAttackableTarget = 197,
    TurretBackdoorBarrier = 198,
    TurretBackdoorBarrier5v5 = 199,
    TurretDamageReduction5v5 = 200,
    TurretGainPowerOverTime5v5 = 202,
    TurretGainPowerPayload5v5 = 203,
    TurretHitReactKraken = 204,
    TurretInvulnerable = 205,
    TurretInvulnerableFlyout = 206,
    JungleMinionNetWorthScaling = 219,
    TreantRecovery = 220,
    HealingTreantBarrier = 221,
    TreeEntImmobilize = 222,
    TreeEntRootField = 223,
    TreeEntCancelRootOnDeath = 224,
    VainNodeBackdoorBarrier = 207,
    SpawnStageRecharge = 251,
    SpawnStageMurder = 252,
    SpawnStageMidMatchSpeedBoost = 253,
    SpawnStageMatchStartSpeedBoost = 254,
    SpawnStageMatchStartShoppingDelay = 255,
    SpawnStageRechargeAndAlwaysSpeedBoost = 256,
    ItemBreakingPointControl = 257,
    ItemBreakingPoint = 258,
    ItemHealingFlask = 259,
    ItemBonesaw = 264,
    ItemBonesawArmorShred = 265,
    ItemReflexBlock = 268,
    ItemFountainOfRenewal = 270,
    ItemAftershock = 271,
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
    ItemScoutTrapAura = 285,
    ItemVisionTotemAura = 287,
    ItemTeleportBootsControl = 291,
    ItemTeleportBootsChanneling = 292,
    ItemTeleportBootsEndPoint = 293,
    ItemTeleportBootsStructureBarrier = 294,
    ItemAtlasPauldronSlow = 295,
    ItemCanAlternatingCurrent = 296,
    ItemAlternatingCurrent = 297,
    ItemShowAltCurrentHitEffect = 298,
    ItemShowAftershockHitEffect = 299,
    ItemLifespring = 300,
    ItemFlareAura = 301,
    ItemMinionsFoot = 304,
    ItemSerpentMask = 305,
    ItemSerpentMaskControl = 306,
    ItemEveOfHarvest = 307,
    ItemEveOfHarvestControl = 308,
    ItemPoisonedShiv = 309,
    ItemPoisonedShivPayload = 310,
    ItemSlumberingHuskControl = 314,
    ItemSlumberingHuskFortifiedHealth = 315,
    ItemSpellswordControl = 316,
    ItemPiercingShardPen = 319,
    ItemBrokenMythPen = 320,
    ItemFrostburnControl = 321,
    ItemFrostburnSlow = 322,
    ItemSpellfireControl = 323,
    ItemSpellfireDamage = 324,
    ItemBookOfEulogiesControl = 325,
    ItemLowVamp = 326,
    ItemMidVamp = 327,
    ItemHighVamp = 328,
    ItemUnifiedVampControl = 329,
    ItemPiercingSpearPen = 330,
    ItemBonesawPen = 332,
    ItemStormguardBanner = 333,
    ItemStormguardBannerHitPfx = 334,
    ItemStormcrown = 335,
    ItemDragonsEyeControl = 336,
    ItemDragonsEyeCrystalBonus = 337,
    ItemClockwork = 338,
    ItemClockworkShowPfx = 339,
    ItemMetalJacketControl = 340,
    ItemSeraphicShell = 341,
    ItemSeraphicShellIsActive = 342,
    ItemProtectorContractBarrier = 347,
    ItemPulseweaveControl = 351,
    ItemPulseweaveActive = 352,
    ItemPulseweaveSlow = 353,
    ItemCapacitorPlateControl = 354,
    ItemCapacitorPlateSpeedBoost = 355,
    ItemCapacitorPlateLockout = 356,
    // Catherine (*KindredBuffs* 369..=373)
    CatherineCaptainOfTheGuardControl = 369,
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
    PetalPerkSpawnMunion = 419,
    PetalYummyFrenzy = 421,
    PetalYummy = 422,
    PetalBAmp = 423,
    // SAW (*KindredBuffs* 445..=450)
    SawRotateGunBarrel = 444,
    SawHeroicPerkSpinUp = 445,
    SawRoadieRun = 446,
    SawStrafe = 450,
    // Krul (*KindredBuffs* 473)
    KrulDeadMansRushBarrier = 473,
    KrulSpectralSmiteDebuff = 474,
    // Skaarf (*KindredBuffs* 483..=495)
    SkaarfUltSlow = 483,
    SkaarfGoopPoolSlow = 488,
    SkaarfBurningGoopSlow = 489,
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
    // Ardan (*KindredBuffs* 518..=521)
    ArdanBarrier = 518,
    ArdanSpeedBoost = 519,
    ArdanVanguardHit = 521,
    CelesteDeathVfxControl = 536,
    /// `Buff_Celeste_DeathVFX`, applied to Celeste when she dies.
    CelesteDeathVfx = 537,
    VoxHeroicPerk = 542,
    VoxSoundwave = 543,
    VoxSoundwaveSlow = 544,
    VoxResonance = 545,
    VoxResonanceProc = 546,
    VoxCWaitForIt = 547,
    VoxHitBySoundwave = 548,
    VoxTalentSoundBarrier = 549,
    VoxSoundBarrier = 550,
    VoxTalentDeepDash = 551,
    VoxTalentEchoChamber = 552,
    VoxEchoChamberBounce = 553,
    FortressPerkNearbyPackmate = 554,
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
    SkyeForwardBarrage = 607,
    SkyeBarrageHit = 608,
    SkyeSuriStrike = 609,
    SkyeStrikeSalvo = 610,
    SkyeMissileHit = 611,
    SkyeClusterDelay = 612,
    SkyeClusterVolley = 613,
    SkyeLineDelay = 614,
    SkyeLineVolley = 615,
    SkyeMissilePfxDelay = 616,
    SkyeMissilePfx = 617,
    SkyeVolleySlow = 618,
    SkyePiercingHit = 623,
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
    BlackfeatherPerkUseFocus = 639,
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
    LyraPerkRangeBonusControl = 700,
    LyraHeavyAttackSlow = 701,
    LyraPortalForming = 702,
    LyraPortalRecentlyUsed = 704,
    LyraPortalAntiSnipe = 705,
    LyraPortalSpeedBoost = 706,
    LyraPortalExitAnimOverride = 707,
    /// Child-entity-only sigil controller (`Buff_Lyra_SpiritFlame`); dereferences `target->owner`
    /// unconditionally (`libGameKindred.so` `0xd30668`), so never apply to hero actors.
    LyraSpiritFlame = 712,
    LyraSpiritFlameSpeedBoost = 713,
    LyraSpiritFlameHarm = 714,
    LyraSpiritFlameHeal = 715,
    LyraSpiritFlameDetonateAvailable = 716,
    LyraTalentMobileBulwark = 717,
    // Ozo (*KindredBuffs* 733)
    OzoAcrobounceFortifiedHealth = 733,
    // Lance (*KindredBuffs* 739..=759)
    LanceEmpoweredAutoattackAvailable = 739,
    LanceRecovery = 740,
    LanceGuard = 741,
    LanceGuardOverdrive = 742,
    LanceGuardImpact = 743,
    LanceAutoAttackImpact = 744,
    LanceCritAttackImpact = 745,
    LanceEmpoweredAutoAttackImpact = 746,
    LanceCircleStrafing = 747,
    LanceImmobilize = 748,
    LanceBImpact = 749,
    LancePerkStamina = 751,
    LanceStaminaPause = 752,
    LanceALandingIndicator = 753,
    LanceWithdraw = 754,
    LanceReinforcedWallsBarrier = 757,
    LanceRolloutProjectile = 759,
    // Samuel (*KindredBuffs* 762..=768)
    SamuelEmpoweredAttackAvailable = 762,
    SamuelBStandingInDarkField = 768,
    // Churnwalker (*KindredBuffs* 775..=780; source/owner must always be living Churnwalker hero)
    ChurnwalkerChainTether = 775,
    ChurnwalkerChainTetherPull = 777,
    ChurnwalkerMonsterStub = 778,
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
    // Idris (*KindredBuffs* 818..=835)
    IdrisDontCatch = 818,
    IdrisStaminaPaused = 820,
    IdrisPathHandler = 821,
    IdrisPerkWeaponPath = 822,
    IdrisPerkCrystalPath = 823,
    IdrisPerkHybridPath = 824,
    IdrisPostAbilityBonuses = 825,
    IdrisABarrierLockout = 826,
    IdrisABarrier = 827,
    IdrisAEmpoweredAttackAvailable = 828,
    IdrisRangedEmpoweredAttackAvailable = 829,
    IdrisBChakramImpact = 830,
    IdrisCAttachmentHandler = 831,
    IdrisCAttachedEnemy = 832,
    IdrisCAttachedAlly = 833,
    IdrisCAttached = 834,
    IdrisCAttachedLeapModal = 835,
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
    RezaPerkVolatileSparkControl = 888,
    RezaVolatileSpark = 889,
    // Reza (*KindredBuffs* 891..=892)
    RezaCNetherform = 891,
    RezaBEmpoweredAttack = 892,
    // Grace (*KindredBuffs* 923..=929)
    GraceAGuardOmni = 923,
    GraceAGuardOmniVisuals = 924,
    GraceCTargetWarmup = 929,
    // Baptiste (*KindredBuffs* 935..=944)
    BaptistePerkSoulStacks = 935,
    BaptistePerkEmpowered = 936,
    BaptistePerkSoulSender = 937,
    BaptisteACc = 938,
    BaptisteBTetherTarget = 939,
    BaptisteBTetherCc = 940,
    BaptisteUltimateDot = 941,
    BaptisteUltimateCc = 942,
    BaptisteZombie = 943,
    BaptisteTalentTheReaper = 944,
    // Lorelai (*KindredBuffs* 954)
    LorelaiWaterShield = 954,
    PetalSeedLandMine = 430,
    SkaarfGoopPool = 491,
    SkaarfGoopPoolOnFire = 492,
    CelesteStarSpawn = 526,
    CelesteStar = 528,
    CelesteStarForming = 530,
    CelesteSupernova = 531,
    CelesteStarHit = 532,
    CelesteCoreCollapse = 534,
    CelesteCoreHit = 535,
    LyraPortal = 703,
    LyraBulwark = 709,
    LyraBulwarkSlow = 710,
    LyraBulwarkImmunity = 711,
    SamuelDarkField = 767,
    SamuelNightmareWarning = 770,
    SamuelNightmare = 771,
    MaleneShadowBurst = 883,
    LorelaiFishFoodDelay = 949,
    LorelaiFishFoodDamagePerSecond = 950,
    LorelaiWaterSourceEmpowered = 947,
    LorelaiSplashdown = 951,
    LorelaiSplashdownSlow = 952,
    LorelaiSplashdownSpeedBoost = 953,
    VaryaStrikeA = 983,
    VaryaStrikeB = 984,
    VaryaStrikeC = 985,
    VaryaStrikeTalent = 986,
    VaryaStrikeHitA = 987,
    VaryaStrikeHitB = 988,
    VaryaStrikeHitC = 989,
    VaryaStrikeHitTalent = 990,
    ViolaPassiveBehaviors = 1290,
    ViolaHarmonyNotes = 1298,
    ViolaDiscordNotes = 1299,
    ViolaMusicNotePlacementTracker = 1300,
    ViolaMusicNotePlacement1 = 1301,
    ViolaGrantTempesta = 1308,
    ViolaGrantBallata = 1309,
    ViolaGrantDissonanza = 1310,
    ViolaGrantLullaby = 1311,
    VaryaPassiveAttackSpeed = 960,
    VaryaBeamDamage = 961,
    VaryaBeamFx = 962,
    VaryaChainBeamPrimary = 963,
    VaryaChainBeamSecondary = 964,
    VaryaSpearWatchForStun = 965,
    VaryaSpearImpact = 966,
    VaryaSpearBeam = 967,
    VaryaQuickSpearAvailable = 968,
    VaryaBControl = 969,
    VaryaBComboASwapInIcon = 970,
    VaryaBComboAPressable = 971,
    VaryaBChargingFx = 973,
    VaryaBDoubleDash = 974,
    VaryaBBarrier = 975,
    VaryaBDamageBeam = 976,
    VaryaBMoveAvailable = 977,
    VaryaBMoveDefaultAvailable = 978,
    VaryaStorm = 979,
    VaryaStormCast = 980,
    VaryaStormWindup = 981,
    VaryaStormWarning = 982,
    // Kensei (*KindredBuffs* 996..=1005)
    KenseiPassiveBehaviorsControl = 994,
    KenseiPassiveBehaviorsBarrier = 996,
    KenseiBFortifiedHealth = 1005,
    // Magnus (*KindredBuffs* 1012..1021)
    MagnusPassiveBehaviors = 1012,
    MagnusPerkSpellMark = 1013,
    MagnusPerkProcDamagePfx = 1014,
    MagnusAMarkCheck = 1015,
    MagnusBMarkCheck = 1016,
    MagnusCDamagePfx = 1017,
    MagnusCDeathChecker = 1018,
    MagnusTalentA = 1019,
    MagnusTalentB = 1020,
    MagnusTalentC = 1021,
    YlvaPerk = 1045,
    YlvaPerkDetected = 1046,
    YlvaAChargeControl = 1047,
    YlvaACharging = 1048,
    YlvaACharged = 1049,
    YlvaBAdrenaline = 1050,
    YlvaTrap = 1051,
    YlvaTrapArming = 1052,
    YlvaTrapArmed = 1053,
    YlvaTrapAftermath = 1054,
    YlvaMineRoot = 1055,
    YlvaMineImpact = 1056,
    YlvaMineRootFeedback = 1057,
    JungleCrystalOrb5v5 = 1066,
    JungleWeaponOrb5v5 = 1069,
    KineticBasicAttackMiniControl = 1071,
    KineticA2Slow = 1072,
    KineticChargedPlasma = 1073,
    // Anka (*KindredBuffs* 1094..=1101)
    AnkaPassiveBehaviors = 1093,
    AnkaPerkReady = 1094,
    AnkaADaggerMark = 1096,
    AnkaABlinkedSpeedBoost = 1098,
    AnkaCIAmDashing = 1101,
    // Hero057 (*KindredBuffs* 1130..=1133)
    SilvernailAmmoChargeControl = 1108,
    Hero057PerkBarrier = 1130,
    Hero057CSteroid = 1133,
    // Yates (*KindredBuffs* 1147)
    YatesCUntouchable = 1147,
    // Inara (*KindredBuffs* 1157..=1167)
    InaraPTreantObserver = 1157,
    InaraPMarkedTreant = 1159,
    InaraPEmpoweredByTreant = 1160,
    InaraASlow = 1161,
    InaraBIsMarkedHero = 1162,
    InaraCSpeedBoost = 1164,
    InaraCHasDashAvailable = 1165,
    InaraCIsMarkedHero = 1166,
    InaraCSpeedBoostControl = 1167,
    // Sanfeng (*KindredBuffs* 1180..=1186)
    SanfengPerkDamageReduction = 1180,
    SanfengAbilityOverdriveDebuffBlock = 1181,
    SanfengAInCounterStance = 1182,
    SanfengASuccessfulCounter = 1183,
    SanfengAPostStanceAttack = 1184,
    SanfengBCharging = 1185,
    SanfengCCharging = 1186,
    CaineAmmoPerk = 1203,
    CaineAmmoPerkTalent = 1204,
    CaineAmmoControl = 1205,
    CaineDryFire = 1206,
    CaineASlow = 1207,
    CaineOutOfAmmo = 1208,
    CaineSpeedBoost = 1209,
    CaineBFastCast = 1210,
    CaineCPassthroughPfx = 1211,
    CaineCKillMarker = 1212,
    CaineCKillMarkerPfx = 1213,
    CaineCDamage = 1214,
    CaineCKillMarkerController = 1215,
    // Warhawk (*KindredBuffs* 1221)
    WarhawkEnhancedBasicAttack = 1221,
    MihoPerkUseFocus = 1239,
    MihoPerkExpose = 1240,
    MihoPerkMaxStacks = 1241,
    MihoPerkExposeCooldown = 1242,
    // Ishtar (*KindredBuffs* 1264)
    IshtarPassiveBehaviors = 1262,
    IshtarOnDeath = 1263,
    IshtarPassiveBAttackSpeed = 1264,
    // Viola (*KindredBuffs* 1324..=1336)
    ViolaAShield = 1324,
    ViolaBShield = 1325,
    Sleep = 1332,
    ViolaCleanseSpd = 1336,
    // Karas (ARAL 04 #3217, #5473, #5552, #18217).
    KarasPerkBuff = 1345,
    KarasMistralSpeed = 1346,
    KarasWindBlur = 1347,
    KarasTyphoon = 1350,
    KarasDevilsDust = 1351,
    KarasGustSlow = 1352,
    // Batch 3 Warriors/Brawlers (*KindredBuffs* verified f24=1 hero-safe)
    JouleHeroicPerkHeavyPlating = 458,
    JouleRocketLeapPreTarget = 459,
    JouleRocketLeapSlow = 460,
    JouleCStrafe = 462,
    KrulHeroicPerkGrantShadowsEmpowerMe = 469,
    KrulShadowsEmpowerMe = 470,
    KrulShadowsEmpowerMeSlow = 472,
    KrulAbilityPerkSpectralSmiteLifetap = 475,
    KrulHellrazorSlow = 476,
    RonaAttackFasterAfterSecondB = 572,
    RonaUseRageInsteadOfEnergy = 573,
    RonaRuptureWarning = 574,
    RonaRupturedGround = 575,
    RonaStandingOnRupturedGround = 577,
    RonaSecondHitAvailable = 578,
    AlphaSelfDestructSelfSlow = 688,
    AlphaCoreOverloadStacksBuff = 689,
    AlphaCoreOverloadStacksDebuff = 690,
    AlphaASlow = 691,
    AlphaAScan = 692,
    AlphaThrusterPfx = 693,
    OzoPerkGrantHealAmp = 721,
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
    KenseiAStepCounter = 1000,
    KenseiASlow = 1002,
    KenseiBEmpowered = 1003,
    KenseiBBonusMoveSpeed = 1006,
    LeoPassiveBehaviors = 1190,
    LeoPerkSpeedBoost = 1191,
    LeoABleedDot = 1192,
    LeoBSlow = 1193,
    LeoBRoot = 1194,
    LeoCShovedHero = 1195,
    LeoCCycloneDash = 1197,
    LeoCDashAndEmpower = 1198,
    ShinSetFlameMeter = 1354,
    ShinGainFlames = 1356,
    ShinBSlow = 1357,
    ShinBRoot = 1358,
    // Batch 4 Captains/Supports (*KindredBuffs* verified f24=1 hero-safe)
    ArdanArena = 514,
    ArdanArenaStunned = 515,
    ArdanArenaImmunity = 516,
    ArdanArenaWarning = 522,
    ArdanASlow = 520,
    FortressSlow = 559,
    LanceBStunPending = 750,
    FlickerPerkBrushStealthControl = 790,
    FlickerBrushStealthCharging = 791,
    FlickerAFairyTrap = 794,
    FlickerAImmobilize = 795,
    FlickerBField = 796,
    FlickerBSlow = 797,
    GracePassiveBehaviors = 917,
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
    Standard3v3ScoutCamAdjust = 1062,
    InaraPerk = 1156,
    ShinFlamePfx = 1359,
    AmaelAChargeControl = 1363,
    AmaelACharging = 1364,
    AmaelACharged = 1365,
    AmaelPowerPoseDamage = 1366,
    AmaelPowerStun = 1367,
    AmaelEmpowerMeter = 1371,
    AmaelPowerReady = 1372,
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
            1062 => Self::Standard3v3ScoutCamAdjust,
            1156 => Self::InaraPerk,
            1359 => Self::ShinFlamePfx,
            1363 => Self::AmaelAChargeControl,
            1364 => Self::AmaelACharging,
            1365 => Self::AmaelACharged,
            1366 => Self::AmaelPowerPoseDamage,
            1367 => Self::AmaelPowerStun,
            1371 => Self::AmaelEmpowerMeter,
            1372 => Self::AmaelPowerReady,
            2 => Self::TalentBonusDefense,
            4 => Self::TalentBonusAttackSpeed,
            5 => Self::TalentBonusDamageAttackSpeed,
            17 => Self::AttachCamera,
            18 => Self::BlockDebuffs,
            19 => Self::DisplacementInterruption,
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
            30 => Self::Ace,
            212 => Self::MinionAce,
            216 => Self::MinionCaptain,
            217 => Self::MinionCaptainBuff,
            31 => Self::ItemSilence,
            32 => Self::Silence,
            34 => Self::DisplacementLock,
            35 => Self::Slow,
            36 => Self::Fear,
            38 => Self::DelayedKill,
            39 => Self::DelayedDestroy,
            41 => Self::EmoteTaunt,
            42 => Self::EmoteTauntVoCooldown,
            43 => Self::Stasis,
            44 => Self::AmbientGoldPayout,
            45 => Self::AmbientGoldStacks,
            46 => Self::Taunt,
            51 => Self::HealPercentUsingBuffVar,
            52 => Self::SelfProjectile,
            53 => Self::SlowUsingBuffVar,
            54 => Self::SlowDecayingUsingBuffVar,
            56 => Self::Cleanse,
            60 => Self::RiverHero,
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
            121 => Self::AralOnSpawnPlatform,
            122 => Self::AralHeroStats,
            123 => Self::AralHeroRegen,
            124 => Self::AralMinionStats,
            132 => Self::BlitzRegeneration,
            133 => Self::BlitzRevampSpawnSpeedBoost,
            143 => Self::BlitzSentryDefense,
            145 => Self::BlitzMinionStats,
            146 => Self::BlitzMonsterStats,
            147 => Self::BlitzTurretStats,
            151 => Self::BlitzBlackfeatherBalance,
            152 => Self::BlitzKestrelBalance,
            153 => Self::BlitzKrulBalance,
            154 => Self::BlitzSkaarfBalance,
            155 => Self::BlitzTakaBalance,
            173 => Self::ShopCanShopIcon,
            174 => Self::ShopAllowStorePurchase,
            176 => Self::ShopGrantStoreAccessLevelDefaultStore,
            177 => Self::ShopGrantStoreAccess5v5Base,
            178 => Self::NexusLifeTimePfx,
            179 => Self::NexusHitReactKraken,
            186 => Self::RiverAuraChecker,
            187 => Self::RiverCombatLockout,
            188 => Self::RiverBonus,
            193 => Self::TurretDamageAmp,
            194 => Self::TurretShredsMinions,
            197 => Self::TurretAttackableTarget,
            198 => Self::TurretBackdoorBarrier,
            199 => Self::TurretBackdoorBarrier5v5,
            200 => Self::TurretDamageReduction5v5,
            202 => Self::TurretGainPowerOverTime5v5,
            203 => Self::TurretGainPowerPayload5v5,
            204 => Self::TurretHitReactKraken,
            205 => Self::TurretInvulnerable,
            206 => Self::TurretInvulnerableFlyout,
            219 => Self::JungleMinionNetWorthScaling,
            220 => Self::TreantRecovery,
            221 => Self::HealingTreantBarrier,
            222 => Self::TreeEntImmobilize,
            223 => Self::TreeEntRootField,
            224 => Self::TreeEntCancelRootOnDeath,
            207 => Self::VainNodeBackdoorBarrier,
            251 => Self::SpawnStageRecharge,
            252 => Self::SpawnStageMurder,
            253 => Self::SpawnStageMidMatchSpeedBoost,
            254 => Self::SpawnStageMatchStartSpeedBoost,
            255 => Self::SpawnStageMatchStartShoppingDelay,
            256 => Self::SpawnStageRechargeAndAlwaysSpeedBoost,
            257 => Self::ItemBreakingPointControl,
            258 => Self::ItemBreakingPoint,
            259 => Self::ItemHealingFlask,
            264 => Self::ItemBonesaw,
            265 => Self::ItemBonesawArmorShred,
            268 => Self::ItemReflexBlock,
            270 => Self::ItemFountainOfRenewal,
            271 => Self::ItemAftershock,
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
            285 => Self::ItemScoutTrapAura,
            287 => Self::ItemVisionTotemAura,
            291 => Self::ItemTeleportBootsControl,
            292 => Self::ItemTeleportBootsChanneling,
            293 => Self::ItemTeleportBootsEndPoint,
            294 => Self::ItemTeleportBootsStructureBarrier,
            295 => Self::ItemAtlasPauldronSlow,
            296 => Self::ItemCanAlternatingCurrent,
            297 => Self::ItemAlternatingCurrent,
            298 => Self::ItemShowAltCurrentHitEffect,
            299 => Self::ItemShowAftershockHitEffect,
            300 => Self::ItemLifespring,
            301 => Self::ItemFlareAura,
            304 => Self::ItemMinionsFoot,
            305 => Self::ItemSerpentMask,
            306 => Self::ItemSerpentMaskControl,
            307 => Self::ItemEveOfHarvest,
            308 => Self::ItemEveOfHarvestControl,
            309 => Self::ItemPoisonedShiv,
            310 => Self::ItemPoisonedShivPayload,
            314 => Self::ItemSlumberingHuskControl,
            315 => Self::ItemSlumberingHuskFortifiedHealth,
            316 => Self::ItemSpellswordControl,
            319 => Self::ItemPiercingShardPen,
            320 => Self::ItemBrokenMythPen,
            321 => Self::ItemFrostburnControl,
            322 => Self::ItemFrostburnSlow,
            323 => Self::ItemSpellfireControl,
            324 => Self::ItemSpellfireDamage,
            325 => Self::ItemBookOfEulogiesControl,
            326 => Self::ItemLowVamp,
            327 => Self::ItemMidVamp,
            328 => Self::ItemHighVamp,
            329 => Self::ItemUnifiedVampControl,
            330 => Self::ItemPiercingSpearPen,
            332 => Self::ItemBonesawPen,
            333 => Self::ItemStormguardBanner,
            334 => Self::ItemStormguardBannerHitPfx,
            335 => Self::ItemStormcrown,
            336 => Self::ItemDragonsEyeControl,
            337 => Self::ItemDragonsEyeCrystalBonus,
            338 => Self::ItemClockwork,
            339 => Self::ItemClockworkShowPfx,
            340 => Self::ItemMetalJacketControl,
            341 => Self::ItemSeraphicShell,
            342 => Self::ItemSeraphicShellIsActive,
            347 => Self::ItemProtectorContractBarrier,
            351 => Self::ItemPulseweaveControl,
            352 => Self::ItemPulseweaveActive,
            353 => Self::ItemPulseweaveSlow,
            354 => Self::ItemCapacitorPlateControl,
            355 => Self::ItemCapacitorPlateSpeedBoost,
            356 => Self::ItemCapacitorPlateLockout,
            369 => Self::CatherineCaptainOfTheGuardControl,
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
            419 => Self::PetalPerkSpawnMunion,
            421 => Self::PetalYummyFrenzy,
            422 => Self::PetalYummy,
            423 => Self::PetalBAmp,
            444 => Self::SawRotateGunBarrel,
            445 => Self::SawHeroicPerkSpinUp,
            446 => Self::SawRoadieRun,
            450 => Self::SawStrafe,
            473 => Self::KrulDeadMansRushBarrier,
            474 => Self::KrulSpectralSmiteDebuff,
            483 => Self::SkaarfUltSlow,
            488 => Self::SkaarfGoopPoolSlow,
            489 => Self::SkaarfBurningGoopSlow,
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
            521 => Self::ArdanVanguardHit,
            536 => Self::CelesteDeathVfxControl,
            537 => Self::CelesteDeathVfx,
            542 => Self::VoxHeroicPerk,
            543 => Self::VoxSoundwave,
            544 => Self::VoxSoundwaveSlow,
            545 => Self::VoxResonance,
            546 => Self::VoxResonanceProc,
            547 => Self::VoxCWaitForIt,
            548 => Self::VoxHitBySoundwave,
            549 => Self::VoxTalentSoundBarrier,
            550 => Self::VoxSoundBarrier,
            551 => Self::VoxTalentDeepDash,
            552 => Self::VoxTalentEchoChamber,
            553 => Self::VoxEchoChamberBounce,
            554 => Self::FortressPerkNearbyPackmate,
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
            607 => Self::SkyeForwardBarrage,
            608 => Self::SkyeBarrageHit,
            609 => Self::SkyeSuriStrike,
            610 => Self::SkyeStrikeSalvo,
            611 => Self::SkyeMissileHit,
            612 => Self::SkyeClusterDelay,
            613 => Self::SkyeClusterVolley,
            614 => Self::SkyeLineDelay,
            615 => Self::SkyeLineVolley,
            616 => Self::SkyeMissilePfxDelay,
            617 => Self::SkyeMissilePfx,
            618 => Self::SkyeVolleySlow,
            623 => Self::SkyePiercingHit,
            627 => Self::PhinnPerkResistCc,
            628 => Self::PhinnResistCcSlowedInstead,
            629 => Self::PhinnGroundSlamSlow,
            630 => Self::PhinnPerkDefenseBonusBase,
            631 => Self::PhinnPerkDefenseBonusPerLevel,
            632 => Self::PhinnPoliteCompanyFortifiedHealth,
            633 => Self::PhinnBeingPulled,
            634 => Self::PhinnWhiffedWithPull,
            639 => Self::BlackfeatherPerkUseFocus,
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
            700 => Self::LyraPerkRangeBonusControl,
            701 => Self::LyraHeavyAttackSlow,
            702 => Self::LyraPortalForming,
            704 => Self::LyraPortalRecentlyUsed,
            705 => Self::LyraPortalAntiSnipe,
            706 => Self::LyraPortalSpeedBoost,
            707 => Self::LyraPortalExitAnimOverride,
            712 => Self::LyraSpiritFlame,
            713 => Self::LyraSpiritFlameSpeedBoost,
            714 => Self::LyraSpiritFlameHarm,
            715 => Self::LyraSpiritFlameHeal,
            716 => Self::LyraSpiritFlameDetonateAvailable,
            717 => Self::LyraTalentMobileBulwark,
            733 => Self::OzoAcrobounceFortifiedHealth,
            739 => Self::LanceEmpoweredAutoattackAvailable,
            740 => Self::LanceRecovery,
            741 => Self::LanceGuard,
            742 => Self::LanceGuardOverdrive,
            743 => Self::LanceGuardImpact,
            744 => Self::LanceAutoAttackImpact,
            745 => Self::LanceCritAttackImpact,
            746 => Self::LanceEmpoweredAutoAttackImpact,
            747 => Self::LanceCircleStrafing,
            748 => Self::LanceImmobilize,
            749 => Self::LanceBImpact,
            751 => Self::LancePerkStamina,
            752 => Self::LanceStaminaPause,
            753 => Self::LanceALandingIndicator,
            754 => Self::LanceWithdraw,
            757 => Self::LanceReinforcedWallsBarrier,
            759 => Self::LanceRolloutProjectile,
            762 => Self::SamuelEmpoweredAttackAvailable,
            768 => Self::SamuelBStandingInDarkField,
            775 => Self::ChurnwalkerChainTether,
            777 => Self::ChurnwalkerChainTetherPull,
            778 => Self::ChurnwalkerMonsterStub,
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
            830 => Self::IdrisBChakramImpact,
            831 => Self::IdrisCAttachmentHandler,
            832 => Self::IdrisCAttachedEnemy,
            833 => Self::IdrisCAttachedAlly,
            834 => Self::IdrisCAttached,
            835 => Self::IdrisCAttachedLeapModal,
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
            888 => Self::RezaPerkVolatileSparkControl,
            889 => Self::RezaVolatileSpark,
            891 => Self::RezaCNetherform,
            892 => Self::RezaBEmpoweredAttack,
            923 => Self::GraceAGuardOmni,
            924 => Self::GraceAGuardOmniVisuals,
            929 => Self::GraceCTargetWarmup,
            935 => Self::BaptistePerkSoulStacks,
            936 => Self::BaptistePerkEmpowered,
            937 => Self::BaptistePerkSoulSender,
            938 => Self::BaptisteACc,
            939 => Self::BaptisteBTetherTarget,
            940 => Self::BaptisteBTetherCc,
            941 => Self::BaptisteUltimateDot,
            942 => Self::BaptisteUltimateCc,
            943 => Self::BaptisteZombie,
            944 => Self::BaptisteTalentTheReaper,
            954 => Self::LorelaiWaterShield,
            430 => Self::PetalSeedLandMine,
            491 => Self::SkaarfGoopPool,
            492 => Self::SkaarfGoopPoolOnFire,
            526 => Self::CelesteStarSpawn,
            528 => Self::CelesteStar,
            530 => Self::CelesteStarForming,
            531 => Self::CelesteSupernova,
            532 => Self::CelesteStarHit,
            534 => Self::CelesteCoreCollapse,
            535 => Self::CelesteCoreHit,
            703 => Self::LyraPortal,
            709 => Self::LyraBulwark,
            710 => Self::LyraBulwarkSlow,
            711 => Self::LyraBulwarkImmunity,
            767 => Self::SamuelDarkField,
            770 => Self::SamuelNightmareWarning,
            771 => Self::SamuelNightmare,
            883 => Self::MaleneShadowBurst,
            949 => Self::LorelaiFishFoodDelay,
            950 => Self::LorelaiFishFoodDamagePerSecond,
            947 => Self::LorelaiWaterSourceEmpowered,
            951 => Self::LorelaiSplashdown,
            952 => Self::LorelaiSplashdownSlow,
            953 => Self::LorelaiSplashdownSpeedBoost,
            983 => Self::VaryaStrikeA,
            984 => Self::VaryaStrikeB,
            985 => Self::VaryaStrikeC,
            986 => Self::VaryaStrikeTalent,
            987 => Self::VaryaStrikeHitA,
            988 => Self::VaryaStrikeHitB,
            989 => Self::VaryaStrikeHitC,
            990 => Self::VaryaStrikeHitTalent,
            1290 => Self::ViolaPassiveBehaviors,
            1298 => Self::ViolaHarmonyNotes,
            1299 => Self::ViolaDiscordNotes,
            1300 => Self::ViolaMusicNotePlacementTracker,
            1301 => Self::ViolaMusicNotePlacement1,
            1308 => Self::ViolaGrantTempesta,
            1309 => Self::ViolaGrantBallata,
            1310 => Self::ViolaGrantDissonanza,
            1311 => Self::ViolaGrantLullaby,
            960 => Self::VaryaPassiveAttackSpeed,
            961 => Self::VaryaBeamDamage,
            962 => Self::VaryaBeamFx,
            963 => Self::VaryaChainBeamPrimary,
            964 => Self::VaryaChainBeamSecondary,
            965 => Self::VaryaSpearWatchForStun,
            966 => Self::VaryaSpearImpact,
            967 => Self::VaryaSpearBeam,
            968 => Self::VaryaQuickSpearAvailable,
            969 => Self::VaryaBControl,
            970 => Self::VaryaBComboASwapInIcon,
            971 => Self::VaryaBComboAPressable,
            973 => Self::VaryaBChargingFx,
            974 => Self::VaryaBDoubleDash,
            975 => Self::VaryaBBarrier,
            976 => Self::VaryaBDamageBeam,
            977 => Self::VaryaBMoveAvailable,
            978 => Self::VaryaBMoveDefaultAvailable,
            979 => Self::VaryaStorm,
            980 => Self::VaryaStormCast,
            981 => Self::VaryaStormWindup,
            982 => Self::VaryaStormWarning,
            994 => Self::KenseiPassiveBehaviorsControl,
            996 => Self::KenseiPassiveBehaviorsBarrier,
            1005 => Self::KenseiBFortifiedHealth,
            1012 => Self::MagnusPassiveBehaviors,
            1013 => Self::MagnusPerkSpellMark,
            1014 => Self::MagnusPerkProcDamagePfx,
            1015 => Self::MagnusAMarkCheck,
            1016 => Self::MagnusBMarkCheck,
            1017 => Self::MagnusCDamagePfx,
            1018 => Self::MagnusCDeathChecker,
            1019 => Self::MagnusTalentA,
            1020 => Self::MagnusTalentB,
            1021 => Self::MagnusTalentC,
            1045 => Self::YlvaPerk,
            1046 => Self::YlvaPerkDetected,
            1047 => Self::YlvaAChargeControl,
            1048 => Self::YlvaACharging,
            1049 => Self::YlvaACharged,
            1050 => Self::YlvaBAdrenaline,
            1051 => Self::YlvaTrap,
            1052 => Self::YlvaTrapArming,
            1053 => Self::YlvaTrapArmed,
            1054 => Self::YlvaTrapAftermath,
            1055 => Self::YlvaMineRoot,
            1056 => Self::YlvaMineImpact,
            1057 => Self::YlvaMineRootFeedback,
            1066 => Self::JungleCrystalOrb5v5,
            1069 => Self::JungleWeaponOrb5v5,
            1071 => Self::KineticBasicAttackMiniControl,
            1072 => Self::KineticA2Slow,
            1073 => Self::KineticChargedPlasma,
            1093 => Self::AnkaPassiveBehaviors,
            1094 => Self::AnkaPerkReady,
            1096 => Self::AnkaADaggerMark,
            1098 => Self::AnkaABlinkedSpeedBoost,
            1101 => Self::AnkaCIAmDashing,
            1108 => Self::SilvernailAmmoChargeControl,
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
            1167 => Self::InaraCSpeedBoostControl,
            1180 => Self::SanfengPerkDamageReduction,
            1181 => Self::SanfengAbilityOverdriveDebuffBlock,
            1182 => Self::SanfengAInCounterStance,
            1183 => Self::SanfengASuccessfulCounter,
            1184 => Self::SanfengAPostStanceAttack,
            1185 => Self::SanfengBCharging,
            1186 => Self::SanfengCCharging,
            1203 => Self::CaineAmmoPerk,
            1204 => Self::CaineAmmoPerkTalent,
            1205 => Self::CaineAmmoControl,
            1206 => Self::CaineDryFire,
            1207 => Self::CaineASlow,
            1208 => Self::CaineOutOfAmmo,
            1209 => Self::CaineSpeedBoost,
            1210 => Self::CaineBFastCast,
            1211 => Self::CaineCPassthroughPfx,
            1212 => Self::CaineCKillMarker,
            1213 => Self::CaineCKillMarkerPfx,
            1214 => Self::CaineCDamage,
            1215 => Self::CaineCKillMarkerController,
            1221 => Self::WarhawkEnhancedBasicAttack,
            1239 => Self::MihoPerkUseFocus,
            1240 => Self::MihoPerkExpose,
            1241 => Self::MihoPerkMaxStacks,
            1242 => Self::MihoPerkExposeCooldown,
            1262 => Self::IshtarPassiveBehaviors,
            1263 => Self::IshtarOnDeath,
            1264 => Self::IshtarPassiveBAttackSpeed,
            1324 => Self::ViolaAShield,
            1325 => Self::ViolaBShield,
            1332 => Self::Sleep,
            1336 => Self::ViolaCleanseSpd,
            1345 => Self::KarasPerkBuff,
            1346 => Self::KarasMistralSpeed,
            1347 => Self::KarasWindBlur,
            1350 => Self::KarasTyphoon,
            1351 => Self::KarasDevilsDust,
            1352 => Self::KarasGustSlow,
            // Batch 3 Warriors/Brawlers
            458 => Self::JouleHeroicPerkHeavyPlating,
            459 => Self::JouleRocketLeapPreTarget,
            460 => Self::JouleRocketLeapSlow,
            462 => Self::JouleCStrafe,
            469 => Self::KrulHeroicPerkGrantShadowsEmpowerMe,
            470 => Self::KrulShadowsEmpowerMe,
            472 => Self::KrulShadowsEmpowerMeSlow,
            475 => Self::KrulAbilityPerkSpectralSmiteLifetap,
            476 => Self::KrulHellrazorSlow,
            572 => Self::RonaAttackFasterAfterSecondB,
            573 => Self::RonaUseRageInsteadOfEnergy,
            574 => Self::RonaRuptureWarning,
            575 => Self::RonaRupturedGround,
            577 => Self::RonaStandingOnRupturedGround,
            578 => Self::RonaSecondHitAvailable,
            688 => Self::AlphaSelfDestructSelfSlow,
            689 => Self::AlphaCoreOverloadStacksBuff,
            690 => Self::AlphaCoreOverloadStacksDebuff,
            691 => Self::AlphaASlow,
            692 => Self::AlphaAScan,
            693 => Self::AlphaThrusterPfx,
            721 => Self::OzoPerkGrantHealAmp,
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
            1000 => Self::KenseiAStepCounter,
            1002 => Self::KenseiASlow,
            1003 => Self::KenseiBEmpowered,
            1006 => Self::KenseiBBonusMoveSpeed,
            1190 => Self::LeoPassiveBehaviors,
            1191 => Self::LeoPerkSpeedBoost,
            1192 => Self::LeoABleedDot,
            1193 => Self::LeoBSlow,
            1194 => Self::LeoBRoot,
            1195 => Self::LeoCShovedHero,
            1197 => Self::LeoCCycloneDash,
            1198 => Self::LeoCDashAndEmpower,
            1354 => Self::ShinSetFlameMeter,
            1356 => Self::ShinGainFlames,
            1357 => Self::ShinBSlow,
            1358 => Self::ShinBRoot,
            // Batch 4 Captains/Supports
            514 => Self::ArdanArena,
            515 => Self::ArdanArenaStunned,
            516 => Self::ArdanArenaImmunity,
            522 => Self::ArdanArenaWarning,
            520 => Self::ArdanASlow,
            559 => Self::FortressSlow,
            750 => Self::LanceBStunPending,
            790 => Self::FlickerPerkBrushStealthControl,
            791 => Self::FlickerBrushStealthCharging,
            794 => Self::FlickerAFairyTrap,
            795 => Self::FlickerAImmobilize,
            796 => Self::FlickerBField,
            797 => Self::FlickerBSlow,
            917 => Self::GracePassiveBehaviors,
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

    /// Returns `true` when the client executes `ActionSpeedBoost::onStart` (`0xc47700` bucket 1,
    /// or `0xc473cc` / `Vainglory.exe 0x8f25e0`/`0x8f3480`/`0x8f0040`/`0x8efcd0` bucket 0 for
    /// permanent boot controllers `274..277`) locally on `MovementComponent` (`MAX()` per bucket,
    /// `bucket 0 + bucket 1` added outside `StatBlock[18]` at `0xc9ee8c`) without requiring a
    /// duplicate `0x041C(attr=18)` flat modifier.
    pub const fn client_applies_action_speed_boost(self) -> bool {
        matches!(
            self,
            Self::SpeedDecayingUsingBuffVar
                | Self::LyraPortalSpeedBoost
                | Self::LyraSpiritFlameSpeedBoost
                | Self::SpawnStageMidMatchSpeedBoost
                | Self::SpawnStageMatchStartSpeedBoost
                | Self::ItemSprintBoots
                | Self::ItemTravelBoots
                | Self::ItemJourneyBoots
                | Self::ItemHalcyonChargers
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
                | Self::ItemFrostburnSlow
                | Self::ItemPulseweaveActive
                | Self::ItemPulseweaveSlow
                | Self::CatherineMercilessPursuitSpeed
                | Self::RingoAchillesShotSlow
                | Self::RingoTwirlingSilver
                | Self::AdagioArcaneFireSlow
                | Self::KoshkaHeroicPerkBloodRush
                | Self::SawRoadieRun
                | Self::SkaarfUltSlow
                | Self::SkaarfGoopPoolSlow
                | Self::SkaarfBurningGoopSlow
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

    /// Lance's half-precision timers round toward zero (0.7 -> 3999, 1.9 -> 3f99).
    pub fn truncated_duration_bits(seconds: f32) -> u16 {
        let half = half::f16::from_f32(seconds);
        if half.to_f32().abs() > seconds.abs() {
            half.to_bits() - 1
        } else {
            half.to_bits()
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
    fn taunt_cancel_round_trips_the_captured_packet() {
        let body = [0, 0, 5, 0xdd, 0, 0, 0x14, 0x6a, 0, 0, 0, 0, 0, 0];
        let message = Message::new(crate::wire_opcode::CancelBuff, body.to_vec());
        let action = message.buff_mutation().unwrap();
        assert_eq!((action.target, action.instance), (1501, 0x146a));
        assert_eq!(action.change, BuffChange::Cancel);
        assert_eq!(action.padding, [0; 6]);
        assert_eq!(action.to_message().unwrap(), message);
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

    /// Decode a captured compact 043E and require the same bytes back.
    fn assert_captured_self_buff(
        raw: [u8; 24],
        actor: u32,
        duration_bits: u16,
        instance: u32,
        definition: BuffDefinition,
    ) {
        let (opcode, body) = raw.split_at(2);
        let message = Message::known(crate::Opcode::ApplyBuffCompact, body.to_vec());
        assert_eq!(opcode, message.opcode.to_be_bytes());
        let Fields::BuffApplication(decoded) = message.fields().unwrap() else {
            panic!("expected a compact buff application")
        };
        assert_eq!(
            decoded.prefix,
            BuffPrefix {
                target: actor,
                source: actor,
                duration_bits,
                instance,
                definition: definition.as_raw(),
            }
        );
        assert_eq!(
            BuffDefinition::from_raw(decoded.prefix.definition),
            Some(definition)
        );
        assert_eq!(decoded.to_message().unwrap(), message);
    }

    #[test]
    fn crystal_camera_buff_round_trips_the_captured_packet() {
        // ff8a37e1, the second record after the crystal's 0430.
        assert_captured_self_buff(
            [
                0x04, 0x3e, 0x00, 0x00, 0x07, 0xd1, 0x00, 0x00, 0x07, 0xd1, 0xbc, 0x00, 0x00, 0x00,
                0x40, 0xc7, 0x00, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            2001,
            0xbc00,
            0x40c7,
            BuffDefinition::AttachCamera,
        );
    }

    #[test]
    fn taunt_buffs_round_trip_the_captured_packets() {
        // b98d3255 #10199 and #10200, after the 0415 with selector 7.
        assert_captured_self_buff(
            [
                0x04, 0x3e, 0x00, 0x00, 0x05, 0xdd, 0x00, 0x00, 0x05, 0xdd, 0x40, 0x00, 0x00, 0x00,
                0x14, 0x6a, 0x00, 0x29, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            1501,
            0x4000,
            0x146a,
            BuffDefinition::EmoteTaunt,
        );
        assert_captured_self_buff(
            [
                0x04, 0x3e, 0x00, 0x00, 0x05, 0xdd, 0x00, 0x00, 0x05, 0xdd, 0x4b, 0x80, 0x00, 0x00,
                0x14, 0x6b, 0x00, 0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            1501,
            0x4b80,
            0x146b,
            BuffDefinition::EmoteTauntVoCooldown,
        );
    }

    #[test]
    fn celeste_death_effect_round_trips_the_captured_packet() {
        // 8033dd36 #42465, after Celeste's death counters.
        assert_captured_self_buff(
            [
                0x04, 0x3e, 0x00, 0x00, 0x05, 0xde, 0x00, 0x00, 0x05, 0xde, 0xbc, 0x00, 0x00, 0x00,
                0x26, 0x07, 0x02, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            1502,
            0xbc00,
            0x2607,
            BuffDefinition::CelesteDeathVfx,
        );
    }

    #[test]
    fn named_buff_definitions_match_kindred_buffs_indices() {
        for (def, expected) in [
            (BuffDefinition::TalentBonusDefense, 2),
            (BuffDefinition::TalentBonusAttackSpeed, 4),
            (BuffDefinition::TalentBonusDamageAttackSpeed, 5),
            (BuffDefinition::DisplacementInterruption, 19),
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
            (BuffDefinition::AralMinionStats, 124),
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
            (BuffDefinition::TurretInvulnerableFlyout, 206),
            (BuffDefinition::CaineAmmoPerk, 1203),
            (BuffDefinition::CaineAmmoPerkTalent, 1204),
            (BuffDefinition::CaineAmmoControl, 1205),
            (BuffDefinition::CaineDryFire, 1206),
            (BuffDefinition::CaineASlow, 1207),
            (BuffDefinition::CaineOutOfAmmo, 1208),
            (BuffDefinition::CaineSpeedBoost, 1209),
            (BuffDefinition::CaineBFastCast, 1210),
            (BuffDefinition::CaineCPassthroughPfx, 1211),
            (BuffDefinition::CaineCKillMarker, 1212),
            (BuffDefinition::CaineCKillMarkerPfx, 1213),
            (BuffDefinition::CaineCDamage, 1214),
            (BuffDefinition::CaineCKillMarkerController, 1215),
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
            (BuffDefinition::AttachCamera, 17),
            (BuffDefinition::DelayedDestroy, 39),
            (BuffDefinition::EmoteTaunt, 41),
            (BuffDefinition::EmoteTauntVoCooldown, 42),
            (BuffDefinition::SkaarfGoopPoolSlow, 488),
            (BuffDefinition::SkaarfBurningGoopSlow, 489),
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
            (BuffDefinition::CelesteDeathVfxControl, 536),
            (BuffDefinition::CelesteDeathVfx, 537),
            (BuffDefinition::VoxSoundwave, 543),
            (BuffDefinition::VoxSoundwaveSlow, 544),
            (BuffDefinition::VoxResonance, 545),
            (BuffDefinition::VoxResonanceProc, 546),
            (BuffDefinition::VoxCWaitForIt, 547),
            (BuffDefinition::VoxHitBySoundwave, 548),
            (BuffDefinition::VoxTalentSoundBarrier, 549),
            (BuffDefinition::VoxSoundBarrier, 550),
            (BuffDefinition::VoxTalentDeepDash, 551),
            (BuffDefinition::VoxTalentEchoChamber, 552),
            (BuffDefinition::VoxEchoChamberBounce, 553),
            (BuffDefinition::FortressPrey, 555),
            (BuffDefinition::FortressBleeding, 557),
            (BuffDefinition::RezaVolatileSpark, 889),
            (BuffDefinition::VaryaChainBeamPrimary, 963),
            (BuffDefinition::VaryaPassiveAttackSpeed, 960),
            (BuffDefinition::VaryaSpearBeam, 967),
            (BuffDefinition::VaryaStrikeHitTalent, 990),
            (BuffDefinition::VaryaBDoubleDash, 974),
            (BuffDefinition::VaryaBDamageBeam, 976),
            (BuffDefinition::VaryaBMoveAvailable, 977),
            (BuffDefinition::VaryaBMoveDefaultAvailable, 978),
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
            (BuffDefinition::LanceStaminaPause, 752),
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
            (BuffDefinition::InaraCSpeedBoostControl, 1167),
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
            (BuffDefinition::ArdanArenaImmunity, 516),
            (BuffDefinition::ArdanArenaWarning, 522),
            (BuffDefinition::ArdanASlow, 520),
            (BuffDefinition::ArdanVanguardHit, 521),
            (BuffDefinition::FortressSlow, 559),
            (BuffDefinition::RonaAttackFasterAfterSecondB, 572),
            (BuffDefinition::RonaRupturedGround, 575),
            (BuffDefinition::RonaStandingOnRupturedGround, 577),
            (BuffDefinition::RonaSecondHitAvailable, 578),
            (BuffDefinition::AlphaSelfDestructSelfSlow, 688),
            (BuffDefinition::AlphaCoreOverloadStacksBuff, 689),
            (BuffDefinition::AlphaCoreOverloadStacksDebuff, 690),
            (BuffDefinition::AlphaASlow, 691),
            (BuffDefinition::AlphaAScan, 692),
            (BuffDefinition::AlphaThrusterPfx, 693),
            (BuffDefinition::OzoA2Available, 723),
            (BuffDefinition::OzoA3Available, 724),
            (BuffDefinition::OzoBounceTarget, 725),
            (BuffDefinition::OzoBounceNext, 728),
            (BuffDefinition::OzoBounceFinal, 729),
            (BuffDefinition::OzoBounceSlow, 731),
            (BuffDefinition::OzoBounceSpeed, 732),
            (BuffDefinition::OzoRolling, 734),
            (BuffDefinition::LanceGuardImpact, 743),
            (BuffDefinition::LanceAutoAttackImpact, 744),
            (BuffDefinition::LanceCritAttackImpact, 745),
            (BuffDefinition::LanceEmpoweredAutoAttackImpact, 746),
            (BuffDefinition::LanceCircleStrafing, 747),
            (BuffDefinition::LanceBImpact, 749),
            (BuffDefinition::LanceBStunPending, 750),
            (BuffDefinition::LanceReinforcedWallsBarrier, 757),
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
            (BuffDefinition::KineticA2Slow, 1072),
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
        for definition in [
            BuffDefinition::LyraPortalSpeedBoost,
            BuffDefinition::LyraSpiritFlameSpeedBoost,
        ] {
            assert!(definition.client_applies_action_speed_boost());
            assert!(!definition.requires_server_move_speed_sync());
        }
        for definition in [
            BuffDefinition::ItemSprintBoots,
            BuffDefinition::ItemTravelBoots,
            BuffDefinition::ItemJourneyBoots,
            BuffDefinition::ItemHalcyonChargers,
        ] {
            assert!(definition.client_applies_action_speed_boost());
        }
        assert!(BuffDefinition::TakaSmokeBombInvisibility.requires_server_move_speed_sync());
        assert!(!BuffDefinition::Stunned.requires_server_move_speed_sync());
    }
}
