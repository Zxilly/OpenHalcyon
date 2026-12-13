//! Ordered simulation events emitted during a room tick.
use crate::{
    AbilitySlot, ActorShieldState, BasicItem, CastTarget, DamageSchool, ImpactEffect, ItemSale,
    ItemTarget, KickKind, Kind, Position, Purchase, VisionDevice,
};
use serde::{Deserialize, Serialize};

/// The domain wrapper is transparent on the wire to preserve existing replay traces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Event {
    Combat(CombatEvent),
    Lifecycle(LifecycleEvent),
    Progression(ProgressionEvent),
    Item(ItemEvent),
    Objective(ObjectiveEvent),
    HeroAbility(HeroAbilityEvent),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveCombatChild {
    pub id: u64,
    pub owner: u32,
    pub template: halcyon_data::CombatChildTemplate,
    pub armed_at: Option<u64>,
    pub position: Position,
    pub remaining_seconds: f32,
    pub active_phase: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamagePresentation {
    pub origin: crate::DamageOrigin,
    pub school: DamageSchool,
    pub source_kind: Option<Kind>,
    pub critical: bool,
    pub basic_projectile_release_tick: Option<u64>,
    /// Damage after mitigation and shields, before clipping to remaining HP.
    pub unclamped_hp_damage: f32,
    pub absorbed: f32,
    pub shield_before: ActorShieldState,
    pub shield_after: ActorShieldState,
}

/// Room-local identity, independent of per-client slots and native wire ID allocation.
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq, Serialize, Deserialize)]
pub enum ProjectileId {
    Npc(u32),
    Hero(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CastProjectile {
    pub id: ProjectileId,
    pub target: CastTarget,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum ProjectileEnd {
    Arrived,
    TargetLost,
    SourceLost,
    Obstructed,
    MatchEnded,
    CancelledBeforeLaunch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForcedMoveKind {
    Dash,
    Knockback,
    Pull,
    Blink,
    Bounce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SimBuffKind {
    // Common system and boots buffs
    SpawnStageMatchStartSpeedBoost,
    SpawnStageRechargeAndSpeed,
    TravelSpeed,
    BootsSprint,
    // Common CC and combat states
    Stun,
    Root,
    Slow,
    Silence,
    Fear,
    Sleep,
    Taunt,
    MortalWound,
    Stealth,
    Untargetable,
    Stasis,
    Cleanse,
    Revealed,
    GloballyVisible,
    // Generic 61-hero combat and channel buffs
    AttackSpeedBoost,
    MoveSpeedBoost,
    Barrier,
    FortifiedHealth,
    DamageReduction,
    EmpowerAttacks,
    StatBoost,
    HealOverTime,
    Unstoppable,
    RecallChannel,
    // Six vertical-slice hero semantic buffs
    SayocHouseKamuhaStack,
    SayocKakuStealth,
    SayocXRetributionBleed,
    BaronJumpJetsHaste,
    KestrelActiveCamo,
    KestrelAdrenaline,
    SanfengCounterStance,
    GlaiveAfterburnEmpower,
    GlaiveBloodsongStack,
    PhinnPoliteCompanyFortify,
    PhinnUnstoppable,
    VoxResonance,
    RezaVolatileSpark,
    BlackfeatherHeartthrob,
    SawSpinUp,
    SawRoadieRun,
    AnkaDaggerMark,
    MihoExpose,
    MihoMaxStacks,
    KrulSpectralSmiteDebuff,
    FortressPrey,
    FortressBleeding,
    SkyeTargetLock,
    YlvaCharging,
    KineticChargedPlasma,
    InaraBanishMark,
    InaraTreantMarked,
    CaineOutOfAmmo,
    MihoUnguarded,
    MagnusArcaneMark,
    VaryaChainBeamPrimary,
    VaryaChainBeamSecondary,
    SkaarfBurn,
    SamuelInDarkField,
    LorelaiInPool,
    LyraSigilHeal,
    ViolaHarmonyNotes,
    ViolaDiscordNotes,
    ViolaTempestaReady,
    ViolaBallataReady,
    ViolaDissonanzaReady,
    ViolaLullabyReady,
    // Batch 3 & 4 hero semantic buffs (all verified f24=1 safe)
    KrulShadowsEmpowerMe,
    AlphaCoreOverload,
    OzoAcrobounceSpeed,
    OzoBangarangRoll,
    KenseiEmpowered,
    GrumpjawEating,
    GrumpjawEaten,
    BaptisteOrdainedTether,
    TonyPerkBarrier,
    LeoPerkSpeed,
    LeoEmpowered,
    CatherineStormguard,
    ArdanVanguard,
    AdagioArcaneFire,
    AdagioAgentOfWrath,
    GraceHolyShield,
    GraceChannelingUlt,
    ChurnwalkerChain,
    YatesLandingBarrier,
    SanfengCounterSuccess,
    RingoHellfireBurn,
    RonaSecondHitAvailable,
    RonaAttackFasterAfterSecondB,
    YlvaChargeControl,
    YlvaCharged,
    YlvaAdrenaline,
    TonyAChargedAttack1,
    TonyAChargedAttack2,
    TonyAChargedAttack3,
    TonyASpeedBoostAndDamage,
    LyraPortalSpeedBoost,
    LyraSigilSpeedBoost,
    SprintBootsSprint,
    JourneyBootsSprint,
    HalcyonChargersSprint,
    WarTreadsSpeed,
    AlphaCoreOverloadCost,
    TonyPerkBarrierControl,
    CrystalTreantOrb,
    WeaponTreantOrb,
    ArdanVanguardSpeed,
    HealingFlask,
    SprintBootsEquipped,
    StormguardBannerEquipped,
    StormcrownEquipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveSimBuff {
    pub instance: u32,
    pub target: u32,
    pub source: u32,
    pub kind: SimBuffKind,
    /// Remaining duration in seconds. Negative values denote permanent / untimed buffs.
    pub remaining_seconds: f32,
    pub stacks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[repr(u16)]
pub enum ProjectileDefinition {
    AdagioEmpoweredBolt = 3,
    BaptisteSoulFragment = 5,
    BaptisteBadMojoEmpowered = 7,
    CatherineReflectShot = 15,
    CelesteLeadStar = 18,
    CelesteTrailStar = 19,
    ChurnwalkerChainHook = 20,
    KrulHellrazor = 53,
    MaleneTendril = 77,
    PhinnForcedAccord = 85,
    RingoHellfire = 94,
    SamuelBolt = 98,
    SamuelEmpoweredBolt = 99,
    SawMadCannon = 103,
    SkyeSuriStrike = 111,
    VoxResonance = 117,
    VoxResonanceSilent = 118,
    VoxSonicZoom = 119,
    VoxInitialWave = 120,
    VoxShockwave = 121,
    MagnusSecondaryMissile = 139,
    KineticTracer = 143,
    KineticPlasma = 145,
    KineticChargedPlasma = 146,
    KineticChargedBlast = 147,
    AnkaDagger = 174,
    AnkaKnives = 175,
    SilvernailDoubleShot = 180,
    SilvernailFlask = 182,
    SilvernailBolt = 183,
    YatesWolfHands = 185,
    YatesWolfHandsReturn = 186,
    YlvaChargingShot = 191,
    YlvaChargedShot = 192,
    CaineTripleTap = 194,
    CaineExecution = 195,
    WarhawkBarrage = 201,
    SkyeDeathFromAbove = 217,
    KarasDustBlade = 227,
    KarasDustBurst = 228,
    ShinFireShot = 230,
    ShinFireShotEmpowered = 231,
    BaptisteFearsomeShade = 232,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ProjectileLaunchKind {
    Tracked {
        target: u32,
    },
    Point {
        destination: Position,
        radius: f32,
    },
    Directed {
        origin: Position,
        direction: [f32; 2],
        speed: f32,
        range: f32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HealKind {
    PassiveRegen,
    Fountain,
    #[default]
    Ability,
    Lifesteal,
    Item,
    ItemOverTime,
}

impl HealKind {
    /// Returns `true` for the default [`HealKind::Ability`] variant so legacy
    /// serialized traces remain wire-compatible.
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Ability)
    }

    /// Returns `true` for continuous regeneration and per-tick item HoTs that
    /// update HP smoothly (`0x041D`) without emitting combat impact numbers.
    /// Fountain heals (`Self::Fountain`) emit official positive impact pulses.
    #[must_use]
    pub const fn is_continuous_regen(self) -> bool {
        matches!(self, Self::PassiveRegen | Self::ItemOverTime)
    }
}

/// Spent only when Lyra actually launches the second missile.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LyraHeavyRelease {
    /// Authoritative balance immediately before the debit, without rounding or clamping.
    #[serde(default)]
    pub energy_before: f32,
    pub energy_spent: f32,
    pub cooldown_seconds: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CombatEvent {
    BasicTargetChanged {
        actor: u32,
        target: Option<u32>,
    },
    Attack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        source: u32,
        target: u32,
    },
    /// A melee basic-attack swing has started its windup (`0x0415`).
    AttackSwingStarted {
        source: u32,
        target: u32,
        windup_ticks: u64,
    },
    /// A pending melee basic-attack swing was cancelled before landing (`0x043C`).
    AttackSwingCancelled {
        source: u32,
        target: u32,
    },
    /// Gwen's timed homing shot has actually left the muzzle.
    GwenProjectile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        source: u32,
        target: u32,
        charged: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        perk_recharge_seconds: Option<f32>,
        #[serde(skip)]
        release_tick: u64,
    },
    /// Both of Principle Arcanum's missiles belong to one attack play.
    LyraProjectile {
        projectile: ProjectileId,
        source: u32,
        target: u32,
        heavy: Option<LyraHeavyRelease>,
    },
    /// Baron's tracked rocket has left the muzzle.
    BaronProjectile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        source: u32,
        target: u32,
        #[serde(skip)]
        release_tick: u64,
    },
    /// Ringo's ordinary shot has left the muzzle.
    RingoProjectile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        source: u32,
        target: u32,
        #[serde(skip)]
        release_tick: u64,
    },
    /// Kestrel's ordinary shot has left the muzzle.
    KestrelProjectile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        source: u32,
        target: u32,
        #[serde(skip)]
        release_tick: u64,
    },
    /// A native NPC projectile has launched and now owns a pending impact.
    NpcProjectile {
        /// Raw weapon value captured when a Standard Blitz ranged lane attack commits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        committed_lane_weapon: Option<f32>,
        id: u32,
        source: u32,
        target: u32,
    },
    Damage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        #[serde(default)]
        effect: ImpactEffect,
        // Presentation metadata is consumed immediately by replication.
        #[serde(skip)]
        presentation: Option<DamagePresentation>,
        source: u32,
        target: u32,
        amount: f32,
        hp: f32,
    },
    AbilityProjectile {
        projectile: ProjectileId,
        source: u32,
        slot: AbilitySlot,
        target: CastTarget,
    },
    ProjectileEnded {
        projectile: ProjectileId,
        source: u32,
        target: Option<u32>,
        position: Option<Position>,
        reason: ProjectileEnd,
    },
    Heal {
        source: u32,
        target: u32,
        amount: f32,
        hp: f32,
        #[serde(default, skip_serializing_if = "HealKind::is_default")]
        kind: HealKind,
    },
    Cast {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        projectiles: Vec<CastProjectile>,
        source: u32,
        slot: AbilitySlot,
        target: CastTarget,
    },
    CastStarted {
        source: u32,
        slot: AbilitySlot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector_override: Option<u8>,
        target: CastTarget,
        windup_ticks: u64,
    },
    CastReleased {
        source: u32,
        slot: AbilitySlot,
        target: CastTarget,
        /// Cost actually charged at release, excluding secondary resources,
        /// up-front channel costs and free recasts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        energy_spent: Option<f32>,
    },
    CastCancelled {
        source: u32,
        slot: AbilitySlot,
    },
    ForcedMove {
        actor: u32,
        source: u32,
        kind: ForcedMoveKind,
        origin: Position,
        destination: Position,
        speed: f32,
        height: f32,
        duration_seconds: f32,
    },
    ProjectileSpawned {
        projectile: ProjectileId,
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<AbilitySlot>,
        kind: ProjectileLaunchKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_actor: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        def_override: Option<ProjectileDefinition>,
    },
    BuffApplied {
        buff: ActiveSimBuff,
    },
    BuffUpdated {
        target: u32,
        instance: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remaining_seconds: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stacks: Option<u32>,
    },
    BuffRemoved {
        target: u32,
        instance: u32,
        timed_out: bool,
    },
    /// Hero ability slot entered or cleared a recast / secondary-stage override (`0x041A` / `0x041B`).
    /// `stage == 0` clears the override back to the base ability.
    AbilityOverrideChanged {
        source: u32,
        slot: AbilitySlot,
        stage: u8,
        remaining_seconds: f32,
    },
    /// A channeled beam / barrage ability emitted one periodic damage pulse.
    ChannelPulse {
        source: u32,
        slot: AbilitySlot,
        origin: Position,
        direction: [f32; 2],
    },
    /// Real-time dynamic combat stat delta (stacking passives such as Breaking Point,
    /// Dragon's Eye, Bonesaw armor shred, Atlas Pauldron AS slow, Infusions, or hero
    /// passive armor stacks) for live `0x041C` replication.
    DynamicStatDelta {
        actor: u32,
        source: u32,
        stat: crate::NativeItemStat,
        delta: f32,
    },
}

impl From<CombatEvent> for Event {
    fn from(event: CombatEvent) -> Self {
        Self::Combat(event)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LifecycleEvent {
    Spawn {
        id: u32,
    },
    Move {
        id: u32,
        position: Position,
    },
    Death {
        id: u32,
        killer: u32,
    },
    /// Native ARAL presentation only. The hero is still dead.
    RespawnApproach {
        id: u32,
        team: u8,
        home: Position,
    },
    /// A previously dead hero has returned to its home position.
    Respawn {
        id: u32,
        position: Position,
    },
    /// A hero began channeling Recall (`Withdraw`) back to spawn.
    RecallStarted {
        id: u32,
        duration_ticks: u64,
    },
    RecallComplete {
        id: u32,
        position: Position,
    },
    RecallInterrupted {
        id: u32,
    },
    End {
        winner: u8,
    },
}

impl From<LifecycleEvent> for Event {
    fn from(event: LifecycleEvent) -> Self {
        Self::Lifecycle(event)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RewardSource {
    #[default]
    Bounty,
    /// Carries the scored victim so simultaneous kills reset the right streak.
    HeroKill {
        victim: u32,
    },
    LaneLastHit,
    Passive,
    /// Rise and ARAL scheduled payments have distinct XP flags from gold.
    PeriodicIncome,
    /// Neutral actors are removed before replication needs the original
    /// template and the last hitter's corresponding death record.
    CampLastHit {
        victim: u32,
        template: u16,
    },
}

impl RewardSource {
    fn is_bounty(&self) -> bool {
        *self == Self::Bounty
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProgressionEvent {
    TravelSpeedChanged {
        id: u32,
        delta: f32,
    },
    HealthRegenerated {
        id: u32,
        delta: f32,
    },
    /// Discrete or periodic Energy restoration (fountain recharge, recall burst)
    /// synced to live clients via `ActorResource::Energy`.
    EnergyRestored {
        id: u32,
        amount: f32,
        energy: f32,
    },
    GoldAward {
        id: u32,
        amount: u32,
        #[serde(default, skip_serializing_if = "RewardSource::is_bounty")]
        reward: RewardSource,
    },
    /// One visible part of a periodic income payment. The economy and level
    /// progression still settle the full amount once per second.
    PassiveIncomePulse {
        id: u32,
        gold: f32,
        xp: f32,
    },
    AmbientGold {
        id: u32,
        payout: crate::map_5v5::AmbientPayout,
    },
    XpGain {
        id: u32,
        amount: f32,
        #[serde(default, skip_serializing_if = "RewardSource::is_bounty")]
        reward: RewardSource,
    },
    Assist {
        id: u32,
        /// ARAL splits the streak increment between two assisting heroes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shared: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gold: Option<f32>,
    },
    CreepScore {
        id: u32,
        ambient: bool,
    },
    Level {
        id: u32,
        level: u8,
    },
    Bloodrage {
        id: u32,
        delta: f32,
    },
    /// Non-Energy secondary resource change (`Stamina`, `Focus`, `Vengeance`).
    /// Rona continues to emit [`Self::Bloodrage`] for backwards compatibility.
    SecondaryResource {
        id: u32,
        current: f32,
        max: f32,
        delta: f32,
    },
    Learned {
        source: u32,
        slot: AbilitySlot,
    },
}

impl From<ProgressionEvent> for Event {
    fn from(event: ProgressionEvent) -> Self {
        Self::Progression(event)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ItemEvent {
    Purchase(Purchase),
    ItemSold(ItemSale),
    VisionDeployed {
        device: VisionDevice,
        instance: u32,
    },
    InfusionApplied {
        actor: u32,
        item: u32,
        effect: u32,
        kind: BasicItem,
        level: u8,
        duration_ticks: u64,
    },
    InfusionReplaced {
        actor: u32,
        effect: u32,
    },
    InfusionLevel {
        actor: u32,
        effect: u32,
        level: u8,
    },
    /// Signed power, haste, armor and shield contributions of an infusion.
    InfusionModifiers {
        actor: u32,
        effect: u32,
        kind: BasicItem,
        refund: bool,
        values: [f32; 4],
    },
    ReflexActivated {
        actor: u32,
        item: u32,
        first_effect: u32,
        barrier: f32,
    },
    ReflexExpired {
        actor: u32,
        effect: u32,
    },
    FlaskActivated {
        actor: u32,
        instance: u32,
    },
    ItemActivated {
        actor: u32,
        instance: u32,
        kind: BasicItem,
        target: ItemTarget,
        cooldown_ticks: u64,
    },
    ItemCooldownUpdated {
        actor: u32,
        key: u32,
        remaining_seconds: f32,
    },
    /// A hit always creates a fresh effect, even when it replaces the
    /// oldest of the capped armor shred stacks.
    BonesawApplied {
        source: u32,
        target: u32,
        instance: u32,
        replaced: Option<u32>,
        per_stack: f32,
        duration_ticks: u64,
    },
    BonesawExpired {
        target: u32,
        instances: Vec<u32>,
        per_stack: f32,
    },
}

impl From<ItemEvent> for Event {
    fn from(event: ItemEvent) -> Self {
        Self::Item(event)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ObjectiveEvent {
    ObjectiveCaptured {
        team: u8,
        actor: u32,
        gold: u32,
    },
    BlitzPoints {
        team: u8,
        points: u8,
        source: u32,
        target: u32,
        total: u32,
    },
    BlitzSuddenDeath,
    BlitzPrepEnded,
    CampBuffApplied {
        actor: u32,
        source: u32,
        template: u16,
    },
    GhostwingCaptured {
        team: u8,
    },
    BlackclawCaptured {
        team: u8,
    },
    BlackclawUnleashed {
        id: u32,
        team: u8,
    },
}

impl From<ObjectiveEvent> for Event {
    fn from(event: ObjectiveEvent) -> Self {
        Self::Objective(event)
    }
}

/// A charged first dash unlocks a single ordinary return dash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcRecursionPhase {
    Early,
    Charged,
    Redash,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HeroAbilityEvent {
    /// A swing started with Afterburn armed. The hit can still be cancelled.
    GlaivePunt {
        source: u32,
        target: u32,
    },
    AlphaCoreChargeStarted {
        source: u32,
        health_cost: f32,
    },
    AlphaCoreChargeReduction {
        source: u32,
        seconds: f32,
    },
    AlphaCoreRecovery {
        source: u32,
        seconds: f32,
    },
    AlphaDash {
        source: u32,
        target: u32,
    },
    AlphaSelfDestruct {
        source: u32,
    },
    RebootStarted {
        actor: u32,
        source: u32,
        instance: u32,
        cooldown_seconds: f32,
    },
    RebootRecovered {
        actor: u32,
        instance: u32,
        cooldown_seconds: f32,
        hp: f32,
    },
    Skedaddle {
        source: u32,
        immunity_instance: u32,
        speed_instance: u32,
        immunity_seconds: f32,
        speed_seconds: f32,
        talent_reset: bool,
    },
    AmaelLunge {
        source: u32,
        target: u32,
        goal: Position,
        speed: f32,
    },
    AmaelKick {
        source: u32,
        target: u32,
        instance: u32,
        kind: KickKind,
    },
    BaronMortarSlow {
        source: u32,
        target: u32,
        instance: u32,
        seconds: f32,
        amount: f32,
    },
    LyraHeavySlow {
        source: u32,
        target: u32,
        movement_instance: Option<u32>,
        seconds: f32,
    },
    ChillWindsRoot {
        source: u32,
        target: u32,
        instance: u32,
    },
    ChillWinds {
        source: u32,
        position: Position,
        heading: Option<f32>,
    },
    /// An ARAL Ringo last hit armed the perk, or its next released basic consumed it.
    DoubleDown {
        source: u32,
        instance: u32,
        attack_target: Option<u32>,
    },
    /// Gwen released a charged basic shot, with the damage folded into the projectile.
    GwenBoomstick {
        source: u32,
        target: u32,
    },
    /// ARAL Ringo's main shot, sampled at release before buffs can expire.
    RingoBasicShot {
        source: u32,
        projectile: ProjectileId,
        critical: bool,
        twirling: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        split: Option<CastProjectile>,
    },
    /// Charge Shot modifies the already committed basic projectile.
    YlvaChargeShot {
        source: u32,
        projectile: ProjectileId,
        fully_charged: bool,
    },
    MobileBulwarkStart {
        source: u32,
        anchor: u32,
        position: Position,
        heading: f32,
    },
    MobileBulwarkEnd {
        source: u32,
        anchor: u32,
        position: Position,
    },
    TwisterDash {
        source: u32,
        goal: Position,
        speed: f32,
    },
    WinterSpireProjectile {
        source: u32,
        id: u32,
        point: Position,
    },
    ChakramLaunch {
        source: u32,
        id: u32,
        origin: Position,
        aim: Position,
    },
    ChakramCatch {
        source: u32,
        id: u32,
        position: Position,
    },
    ChakramApplied {
        source: u32,
        id: u32,
    },
    WaterwallApplied {
        source: u32,
        target: u32,
        id: u32,
    },
    /// Sonic Zoom's successful dash, before the optional delayed pair of shots.
    VoxDash {
        source: u32,
        point: Position,
        has_target: bool,
    },
    VaryaBasicHit {
        source: u32,
        target: u32,
    },
    /// Rise refreshes the beam before the chain spends energy and strikes.
    VaryaBeamRefresh {
        source: u32,
        target: u32,
    },
    /// A lethal opening hit leaves a beam origin, not a living buff target.
    VaryaFallenPrimary {
        source: u32,
        target: u32,
    },
    VaryaSpeed {
        source: u32,
        chain_target: Option<u32>,
        cooldown_seconds: f32,
    },
    VaryaSpearHit {
        source: u32,
        target: u32,
    },
    VaryaDash {
        source: u32,
        point: Position,
        phase: ArcRecursionPhase,
    },
    /// Suri Strike advanced the existing Forward Barrage deadline.
    SkyeBarrageCooldownReduced {
        source: u32,
        ready_tick: u64,
    },
}

impl From<HeroAbilityEvent> for Event {
    fn from(event: HeroAbilityEvent) -> Self {
        Self::HeroAbility(event)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_events_round_trip_through_the_legacy_json_shape() {
        let events: [Event; 6] = [
            CombatEvent::Attack {
                projectile: None,
                source: 1,
                target: 2,
            }
            .into(),
            LifecycleEvent::Spawn { id: 3 }.into(),
            ProgressionEvent::GoldAward {
                id: 2,
                amount: 30,
                reward: crate::RewardSource::Bounty,
            }
            .into(),
            ItemEvent::ReflexExpired {
                actor: 1,
                effect: 42,
            }
            .into(),
            ObjectiveEvent::BlitzSuddenDeath.into(),
            HeroAbilityEvent::RebootRecovered {
                actor: 1,
                instance: 7,
                cooldown_seconds: 1.,
                hp: 40.,
            }
            .into(),
        ];
        let bytes = serde_json::to_vec(&events).unwrap();
        let decoded: [Event; 6] = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, events);

        #[derive(Serialize)]
        enum LegacyEvent {
            Damage {
                source: u32,
                target: u32,
                amount: f32,
                hp: f32,
            },
        }
        let legacy = LegacyEvent::Damage {
            source: 3,
            target: 5,
            amount: 13.,
            hp: 2.,
        };
        let encoded = serde_json::to_vec(&legacy).unwrap();
        assert_eq!(
            serde_json::from_slice::<Event>(&encoded).unwrap(),
            CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: None,
                source: 3,
                target: 5,
                amount: 13.,
                hp: 2.
            }
            .into(),
        );
    }
}
