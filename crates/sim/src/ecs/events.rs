//! Ordered simulation events emitted during a room tick.
mod impact;
pub(crate) use impact::ImpactTrigger;
pub use impact::{ImpactEffect, ImpactSight};

use crate::{
    AbilitySlot, ActorShieldState, BasicItem, CastTarget, DamageSchool, ItemSale, ItemTarget,
    KickKind, Kind, Position, Purchase, VisionDevice,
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
    /// Only the entrance of a paired Arcane Passage carries its destination.
    pub portal_exit: Option<Position>,
    /// The heading of a delayed field is fixed at release, even if its owner moves.
    pub cast_origin: Option<Position>,
    /// Some effects copy the actor's heading instead of facing the aim point.
    pub motion_heading: Option<f32>,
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
    Portal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ForcedMoveInterruption {
    /// Older event streams did not name the blocking field.
    #[default]
    Unspecified,
    BrightBulwark,
    /// The knockback announced just before this event owns the movement.
    Knockback,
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
    LanceStaminaPause,
    LanceGuard,
    LyraPortalRecentlyUsed,
    LyraPortalExitAnimOverride,
    BlackfeatherMoveSpeedAfterUlt,
    AmaelChargeControl,
    AmaelCharging,
    AmaelCharged,
    AmaelPowerPoseDamage,
    AmaelPowerReady,
    LanceReinforcedWalls,
    LanceGuardOverdrive,
    ArdanVanguardSlow,
    RingoAchillesSlow,
    RingoTwirlingSilver,
    AlphaTerminationSpeed,
    AlphaTerminationSlow,
    GwenBuckshotSlow,
    InaraDanceSlow,
    InaraRally,
    InaraRallySpeed,
    SkyeBarrageSlow,
    BaronMortarSlow,
    KineticA2Slow,
    LyraHeavySlow,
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

/// Tracked effects bound to a committed self movement. All three slot
/// operands refer to the moving actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u16)]
pub enum DashProjectile {
    RoseOffensive = 14,
    Rollout = 62,
    InaraRush = 187,
    AmaelForward = 213,
    AmaelClothesline = 214,
    Twister = 229,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[repr(u16)]
pub enum ProjectileDefinition {
    AdagioEmpoweredBolt = 3,
    AlphaPrimeDirective = 4,
    BaptisteSoulFragment = 5,
    BaptisteBadMojo = 6,
    BaptisteBadMojoEmpowered = 7,
    BaptisteFearsomeShade = 8,
    CatherineReflectShot = 15,
    CelesteLeadStar = 18,
    CelesteTrailStar = 19,
    ChurnwalkerChainHook = 20,
    GwenAcesHigh = 28,
    KrulHellrazor = 53,
    LyraImperialSigil = 67,
    MaleneTendril = 77,
    PhinnForcedAccord = 85,
    RingoAchilles = 93,
    RingoHellfire = 94,
    SamuelBolt = 98,
    SamuelEmpoweredBolt = 99,
    SawMadCannon = 103,
    SkaarfSpitfire = 104,
    SkaarfFlamingSludge = 107,
    SkyeForwardBarrage = 110,
    SkyeSuriStrike = 111,
    VoxResonance = 117,
    VoxResonanceSilent = 118,
    VoxSonicZoom = 119,
    VoxInitialWave = 120,
    VoxShockwave = 121,
    IdrisShimmerStrike = 126,
    LorelaiSplashdown = 130,
    VaryaSpear = 132,
    MagnusMysticMissile = 138,
    MagnusSecondaryMissile = 139,
    MagnusBinding = 140,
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
    KarasGust = 226,
    KarasDustBlade = 227,
    KarasDustBurst = 228,
    ShinFireShot = 230,
    ShinFireShotEmpowered = 231,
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
    /// Every star advertises the caster's position. Only the simulation
    /// starts off-axis. Positive indices are the caster's left side.
    SolarStorm {
        origin: Position,
        direction: [f32; 2],
        lane: i8,
    },
}

/// ARAL equipment displays the pre-cap heal even when the wearer is full.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EquipmentHeal {
    LastHit,
    Vampirism,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HealKind {
    PassiveRegen,
    Fountain,
    #[default]
    Ability,
    Lifesteal,
    /// Actual health restored by ARAL equipment. The matching item event
    /// carries the displayed amount, including recovery above full HP.
    Equipment(EquipmentHeal),
    Item,
    ItemOverTime,
    Ace,
    SoulFragment,
    ShimmerStrike,
    /// The combat ledger counts actual recovery. The native ARAL pulse
    /// carries the full operand even when the recipient is already full.
    FlaskPulse,
    /// Effective recovery of a treant reward. Its nominal pulse is published
    /// separately, even at full health.
    TreantRecovery,
    /// The ARAL resource write carries the pre-addition float operand.
    LifespringPulse,
    /// The health ledger credits Ardan. The positive 041E repeats the
    /// incoming attacker's reference, even on a wholly absorbed hit.
    JuliasGift {
        attacker: u32,
    },
    /// A hero impact displays the adjusted heal before the HP cap. Its
    /// matching CombatEvent::Heal records only the effective recovery.
    AbilityImpact,
}

impl HealKind {
    pub(crate) fn displayed_ability_heal(
        self,
        source: u32,
        target: u32,
        amount: f32,
    ) -> Option<HeroAbilityEvent> {
        match self {
            // Attachment healing belongs to the corresponding launch.
            Self::ShimmerStrike => Some(HeroAbilityEvent::IdrisHeal {
                source,
                target,
                amount,
            }),
            Self::AbilityImpact => Some(HeroAbilityEvent::AbilityHeal {
                source,
                target,
                amount,
            }),
            _ => None,
        }
    }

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
        matches!(
            self,
            Self::PassiveRegen | Self::ItemOverTime | Self::LifespringPulse
        )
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

/// Short-lived self effects accompanying client combat text. Their timers
/// are authoritative even when a repeat hit produces no new text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeedbackEffect {
    StructureProtection,
    LanceRecovery,
    CaineDryFire,
}

impl FeedbackEffect {
    pub const fn duration_ticks(self) -> u64 {
        match self {
            Self::StructureProtection => crate::TICK_HZ / 10,
            Self::LanceRecovery => 7 * crate::TICK_HZ / 10,
            Self::CaineDryFire => 2 * crate::TICK_HZ,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CombatFeedback {
    DeathReveal {
        instance: u32,
    },
    DebuffBlocked,
    Timed {
        effect: FeedbackEffect,
        instance: u32,
        show_text: bool,
    },
}

/// The delay is the displacement's flight time. Only a successful
/// landing can issue the hold, with a fresh identity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DelayedStun {
    pub instance: u32,
    pub hold_seconds: f32,
}

/// A movement can own a controller lock independently of its trajectory
/// or height. A ground punch and an airborne sweep both use this rule.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplacementLock {
    pub instance: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stun: Option<DelayedStun>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CombatEvent {
    CaineDryFire {
        source: u32,
        target: u32,
    },
    CaineImpact {
        source: u32,
        target: u32,
        effect: crate::CaineImpact,
    },
    AralTurret {
        tower: u32,
        change: crate::TurretEffect,
    },
    BaptisteReap {
        actor: u32,
        change: crate::Reap,
    },
    CaineAmmo {
        actor: u32,
        change: crate::CaineAmmo,
    },
    Feedback {
        actor: u32,
        feedback: CombatFeedback,
    },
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
    /// A weapon reserved on Attack reached its muzzle. Secondary shots
    /// are admitted here, once, under the primary's original play.
    BasicProjectile {
        projectile: ProjectileId,
        source: u32,
        target: u32,
        release_tick: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secondary: Option<CastProjectile>,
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
    /// A contact with effects on both sides of the optional HP change.
    /// The opening follows protection, the close precedes lethal settlement.
    ContactOpened {
        source: u32,
        target: u32,
        effect: ImpactEffect,
        /// Actual target sight granted while the victim was alive. The
        /// death observer can clear that state in this same update.
        #[serde(skip)]
        revealed_to: Option<u8>,
    },
    ContactClosed {
        source: u32,
        target: u32,
        effect: ImpactEffect,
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
        /// Vertical component of a server-projected point, paired with target's X/Z.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aim_height: Option<f32>,
        /// Resource paid at acceptance when no dedicated start event carries it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        energy_spent: Option<f32>,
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
    /// Control removed the windup without a cancellation animation.
    WindupRemoved {
        source: u32,
        slot: AbilitySlot,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock: Option<DisplacementLock>,
    },
    /// Revoke an already published 0403 when a blocking field ends its flight.
    ForcedMoveInterrupted {
        actor: u32,
        position: Position,
        #[serde(default)]
        reason: ForcedMoveInterruption,
    },
    /// A new walk takes over an active slide. The native route is
    /// already in flight and must not be cancelled with a StopActor.
    ForcedMoveRedirected {
        actor: u32,
        position: Position,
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
        /// The immediate launch that granted this effect. Nested contacts
        /// retain their own projectile, even with identical endpoints.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
        buff: ActiveSimBuff,
    },
    /// An independent stun effect without a new controller interruption.
    /// ARAL 00 #46742, #53679, #76231 and #87680, and 07 #15555.
    StunMarker {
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
    /// A hero stopped to play its taunt emote. `application` is unique per taunt.
    EmoteTauntStarted {
        id: u32,
        application: u32,
        starts_voice_cooldown: bool,
        was_moving: bool,
    },
    /// Another order ended the taunt before its animation ran out.
    EmoteTauntInterrupted {
        id: u32,
        application: u32,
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

/// Resource 11 gains a whole assist. Resource 12 and the assist gold
/// are divided among all contributing heroes except the killer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "StoredShare", into = "StoredShare")]
pub enum AssistShare {
    #[default]
    Full,
    Half,
    Third,
    Quarter,
}

impl AssistShare {
    pub(crate) fn for_helpers(count: usize) -> Option<Self> {
        match count {
            1 => Some(Self::Full),
            2 => Some(Self::Half),
            3 => Some(Self::Third),
            4 => Some(Self::Quarter),
            _ => None,
        }
    }

    pub(crate) const fn twelfths(self) -> u8 {
        match self {
            Self::Full => 12,
            Self::Half => 6,
            Self::Third => 4,
            Self::Quarter => 3,
        }
    }

    pub fn weight(self) -> f32 {
        f32::from(self.twelfths()) / 12.
    }

    fn is_full(&self) -> bool {
        *self == Self::Full
    }
}

// Preserve the original boolean field in archived one- and two-assistant
// simulation events. Larger teams specify the number of recipients.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredShare {
    Shared(bool),
    Helpers(u8),
}

impl From<AssistShare> for StoredShare {
    fn from(value: AssistShare) -> Self {
        match value {
            AssistShare::Full => Self::Shared(false),
            AssistShare::Half => Self::Shared(true),
            AssistShare::Third => Self::Helpers(3),
            AssistShare::Quarter => Self::Helpers(4),
        }
    }
}

impl TryFrom<StoredShare> for AssistShare {
    type Error = &'static str;
    fn try_from(value: StoredShare) -> Result<Self, Self::Error> {
        match value {
            StoredShare::Shared(false) => Ok(Self::Full),
            StoredShare::Shared(true) => Ok(Self::Half),
            StoredShare::Helpers(n) => Self::for_helpers(n.into()).ok_or("invalid assist count"),
        }
    }
}

fn zero_quarters(value: &u8) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RewardSource {
    #[default]
    Bounty,
    /// Carries the scored victim so simultaneous kills reset the right streak.
    HeroKill {
        victim: u32,
        /// Fraction of a kill bounty above the whole coins in GoldAward.
        #[serde(default, skip_serializing_if = "zero_quarters")]
        extra_quarters: u8,
    },
    LaneLastHit,
    ScoutCam {
        device: u32,
    },
    TowerTeam,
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

/// A periodic stamina or focus pulse can have the same operand as a refund
/// on contact. Only the autonomous pulse belongs with scheduled recovery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecondaryOrigin {
    #[default]
    Effect,
    Regeneration,
}

impl SecondaryOrigin {
    fn is_effect(&self) -> bool {
        *self == Self::Effect
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProgressionEvent {
    /// End of the ARAL hero's death, award and perk group. An earlier
    /// contact can owe a final field sample before the client retires
    /// this life. The simulation has already settled it synchronously.
    HeroDefeatSettled {
        id: u32,
    },
    /// Re-send the countdown of a fallen defender when their tower falls.
    RespawnTimer {
        id: u32,
        seconds: f32,
    },
    TravelSpeedChanged {
        id: u32,
        delta: f32,
    },
    /// A returning hero lost the current 253 effect. A displayed hit
    /// supplies its own sight prefix before the interruption.
    AralRespawnSpeedInterrupted {
        id: u32,
        before_impact: bool,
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
    /// The wallet credit and the instance IDs of its nominal 44/45 grants.
    /// Overlapping ARAL grants can pay a different amount than they display.
    AmbientGold {
        id: u32,
        payout: crate::AmbientPayout,
    },
    XpGain {
        id: u32,
        amount: f32,
        #[serde(default, skip_serializing_if = "RewardSource::is_bounty")]
        reward: RewardSource,
    },
    Assist {
        id: u32,
        #[serde(
            default,
            rename = "shared",
            skip_serializing_if = "AssistShare::is_full"
        )]
        share: AssistShare,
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
        #[serde(default, skip_serializing_if = "SecondaryOrigin::is_effect")]
        origin: SecondaryOrigin,
    },
    Learned {
        source: u32,
        slot: AbilitySlot,
    },
    /// Retire a structure from the ARAL guard chain after gold, defender
    /// timers and any kill perk. The crystal is itself a guarded target.
    AralStructureLost {
        id: u32,
    },
}

impl From<ProgressionEvent> for Event {
    fn from(event: ProgressionEvent) -> Self {
        Self::Progression(event)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum TeamItemEffect {
    Reveal,
    Crucible { barrier: f32, duration_ticks: u64 },
    Fountain { duration_ticks: u64 },
    FountainShot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DefensiveItem {
    SeraphicShell,
    Pulseweave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ItemSlow {
    Frostburn,
    Pulseweave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AttackItem {
    AlternatingCurrent,
    PoisonedShiv,
    Aftershock,
    Stormcrown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttackItemState {
    Armed,
    Spent {
        target: u32,
        hit_effect: Option<u32>,
    },
    Cooldown {
        remaining_ticks: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttackItemChange {
    pub actor: u32,
    pub item: AttackItem,
    pub instance: u32,
    pub state: AttackItemState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ItemEvent {
    AttackItem {
        change: AttackItemChange,
        /// Camera impacts have their own visibility and delivery order.
        camera: Option<u32>,
    },
    Purchase(Purchase),
    ItemSold(ItemSale),
    MinionsFootConsumed {
        actor: u32,
    },
    /// The native stack count is absolute and its paired stat change is additive.
    EquipmentStacks {
        actor: u32,
        kind: BasicItem,
        count: u8,
        delta: f32,
    },
    /// Serpent Mask and Eve of Harvest emit a fresh absolute value on
    /// every recharge pulse and eligible hit, even at full or zero capacity.
    EquipmentCapacity {
        actor: u32,
        kind: BasicItem,
        count: u16,
        /// Only a landed component can share its target's feedback slot.
        /// Recharges and blocked contacts have no health impact.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        impact_target: Option<u32>,
    },
    /// The positive operand before the health cap, including full-HP hits.
    EquipmentHeal {
        actor: u32,
        kind: EquipmentHeal,
        amount: f32,
    },
    /// A Spellfire application owns the extra burn immediately before the wound.
    MortalWoundApplied {
        buff: ActiveSimBuff,
        spellfire: Option<u32>,
        penalized: bool,
    },
    MortalWoundExpired {
        target: u32,
    },
    VisionDeployed {
        device: VisionDevice,
        instance: u32,
        /// Only single-use traps and flares remove the inventory instance.
        #[serde(default)]
        consumed: bool,
    },
    ScoutCamAttack {
        source: u32,
        device: u32,
        face: bool,
    },
    ScoutCamHit {
        source: u32,
        device: u32,
        killed: bool,
    },
    ScoutTrapReveal {
        device: u32,
        target: u32,
        duration_ticks: u64,
    },
    InfusionApplied {
        actor: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        on_purchase: bool,
        item: u32,
        effect: u32,
        /// A fresh declaration can renew an existing modifier source.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refresh_of: Option<u32>,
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
    /// ARAL 01 #9916..10959. Energy starts before the first heal.
    /// The barrier changes at the two ends of the five-second window.
    FlaskPulse {
        actor: u32,
        energy: f32,
        heal: f32,
        shields: Option<ActorShieldState>,
    },
    /// ARAL 04 #62200..67222 includes nominal HP changes on a dead hero.
    LifespringPulse {
        actor: u32,
        amount: f32,
        during_respawn: bool,
    },
    ItemActivated {
        actor: u32,
        instance: u32,
        kind: BasicItem,
        target: ItemTarget,
        cooldown_ticks: u64,
    },
    TeamEffect {
        source: u32,
        target: u32,
        item: u32,
        instance: u32,
        effect: TeamItemEffect,
    },
    WarTreadsCamera {
        source: u32,
        device: u32,
        instance: u32,
        duration_ticks: u64,
    },
    ClockworkTriggered {
        actor: u32,
        instance: u32,
        cooldown_ticks: u64,
        /// The three actual cuts in A/B/C order. A restored timer
        /// must not repeat the ability adjustments or the flash.
        reductions: Option<[u64; 3]>,
    },
    DefenseTriggered {
        actor: u32,
        item: DefensiveItem,
        instance: u32,
        cooldown_ticks: u64,
        duration_ticks: u64,
    },
    EquipmentSlow {
        source: u32,
        target: u32,
        item: ItemSlow,
        instance: u32,
        duration_ticks: u64,
    },
    AtlasApplied {
        source: u32,
        target: u32,
        instance: u32,
        duration_ticks: u64,
        speed: f32,
        weapon: f32,
    },
    AtlasExpired {
        target: u32,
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
    RiverEffect {
        actor: u32,
        effect: crate::map_5v5::RiverEffect,
        cancel: Option<u32>,
    },
    CaptainEffect {
        actor: u32,
        effect: crate::maps::rise_lane::CaptainEffect,
    },
    Ace {
        team: u8,
    },
    AceEffect {
        actor: u32,
        effect: crate::AceEffect,
        change: crate::AceChange,
    },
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
    /// A defeated treant's orb and the recovery it carries to the last hitter.
    TreantReward {
        actor: u32,
        source: u32,
        change: crate::map_5v5::TreantRewardChange,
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

/// ARAL 08 #18805, #23880, #29619 and #39323. The cluster is
/// centered on the lock. The line lies on the child's local Z axis.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SkyeVolleyShape {
    Cluster,
    Line { forward: [f32; 2] },
}

impl SkyeVolleyShape {
    pub fn forward(self) -> [f32; 2] {
        match self {
            Self::Cluster => [1., 0.],
            Self::Line { forward } => forward,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MagnusTrigger {
    MysticMissile,
    Spread,
    Binding,
    Oblivion,
}

/// The trigger determines whether the next resonance projectile can echo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoxResonanceTrigger {
    Pulse,
    Attack,
    Zoom,
    Bolt,
    Echo,
    Wave,
}

/// A charged first dash unlocks a single ordinary return dash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcRecursionPhase {
    Early,
    Charged,
    Redash,
}

impl ArcRecursionPhase {
    /// From forced movement to the first beam in ARAL 00 and 07.
    pub const DASH_SECONDS: f32 = 0.2;
}

/// Binding Mine applies control to all contacts before the first damage.
/// A simultaneous second mine still touches a unit killed by the first.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct YlvaMineContact {
    pub target: u32,
    pub anchor: Option<Position>,
    pub hero: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HeroAbilityEvent {
    /// Shroudstep can lose its barrier even on a contact that dealt no damage.
    IdrisContactLockout {
        target: u32,
    },
    IdrisBlink {
        source: u32,
        host: u32,
        origin: Position,
        hostile: bool,
    },
    IdrisAttach {
        source: u32,
        host: u32,
        origin: Position,
        center: Position,
        hostile: bool,
        duration: f32,
        heal_fraction: f32,
    },
    IdrisHeal {
        source: u32,
        target: u32,
        amount: f32,
    },
    IdrisLeapReady {
        source: u32,
        host: u32,
    },
    IdrisDetach {
        source: u32,
        host: u32,
        center: Position,
        aim: Option<Position>,
        cooldown: f32,
    },
    IdrisSweep {
        source: u32,
        center: Position,
    },
    /// A swing started with Afterburn armed. The hit can still be cancelled.
    GlaivePunt {
        source: u32,
        target: u32,
    },
    /// Gythian Wall contacts can produce an impact without a push
    /// (structures) or health loss (an absorbed attack).
    LanceWallContact {
        source: u32,
        target: u32,
        push_seconds: Option<f32>,
        wall: bool,
    },
    /// A directional Gythian Wall block. Its visual points along the
    /// incoming hit, even if Lance is strafing a different opponent.
    LanceGuardImpact {
        source: u32,
        attacker: u32,
        angle: f32,
    },
    /// The most recent basic target died or left Lance's lock range.
    LanceStrafeLost {
        source: u32,
    },
    AlphaCoreChargeStarted {
        source: u32,
        health_cost: f32,
    },
    /// Set the shared basic-attack timer after presenting this grant,
    /// including any attack replacement or temporary attack-speed delta.
    AttackRecoveryOnGrant {
        source: u32,
        grant: SimBuffKind,
        seconds: f32,
    },
    /// A hit advances this slot's timer by the authored duration. The
    /// client receives the full adjustment even when the slot was ready.
    AbilityCooldownReduction {
        source: u32,
        slot: AbilitySlot,
        seconds: f32,
    },
    AlphaCoreChargeReduction {
        source: u32,
        seconds: f32,
    },
    BloodForBloodReduction {
        source: u32,
        seconds: f32,
    },
    VanguardHit {
        source: u32,
        seconds: f32,
        instance: u32,
    },
    JuliasGift {
        source: u32,
        attacker: u32,
        amount: f32,
    },
    ArdanStrikeRecovery {
        source: u32,
        target: u32,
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
    /// Termination Protocol writes live HP before adding its barrier.
    AlphaTerminationStarted {
        source: u32,
        hp: f32,
        amount: f32,
        after: f32,
        release_tick: u64,
    },
    AlphaSelfDestruct {
        source: u32,
    },
    /// The blast finished after the startup period. Its primary HP write
    /// is independent of an already active reboot pool.
    AlphaExplosionResolved {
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
    /// One per qualifying ability, even for a sweep that contacts multiple heroes.
    AmaelMeter {
        source: u32,
        /// A single-target kick requires its victim to be visible. A
        /// launch or a multi-victim activation credits only the caster.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        victim: Option<u32>,
    },
    AmaelLunge {
        source: u32,
        target: u32,
        kind: KickKind,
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
        movement_instance: u32,
        duration: f32,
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
    /// Ylva sensed a moving hero her team cannot see. This is a cue for her
    /// team alone and grants no sight of the target.
    YlvaPerkDetected {
        source: u32,
        target: u32,
        duration: f32,
    },
    /// Julia's Light exposes every hero struck by one of Celeste's basic attacks.
    CelesteJuliasLightSight {
        source: u32,
        target: u32,
        duration: f32,
    },
    /// The kick exposes each surviving target after its displacement.
    BanishingKickSight {
        source: u32,
        target: u32,
        duration: f32,
    },
    /// Buckshot reveals heroes after applying every accepted slow in its cone.
    GwenBuckshotSight {
        source: u32,
        target: u32,
        duration: f32,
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
        /// The specific grant reserved for this windup, still live until fire.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        double_down: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        split: Option<CastProjectile>,
    },
    YlvaFangRecovery {
        source: u32,
        target: u32,
        attack_speed: f32,
        seconds: f32,
    },
    YlvaMineAttack {
        source: u32,
        mine: u32,
        face: bool,
    },
    YlvaMineHit {
        source: u32,
        mine: u32,
        killed: bool,
        skye_lock_ticks: Option<u64>,
    },
    YlvaMineDetonated {
        source: u32,
        center: Position,
        root_seconds: f32,
        contacts: Vec<YlvaMineContact>,
    },
    /// Charge Shot modifies the already committed basic projectile.
    YlvaChargeShot {
        source: u32,
        projectile: ProjectileId,
        fully_charged: bool,
    },
    BloodsongStack {
        source: u32,
        attack_source: u32,
        attack_target: u32,
        stacks: u8,
        lifesteal: f32,
    },
    BloodsongSpent {
        source: u32,
        stacks: u8,
        lifesteal: f32,
    },
    /// The release pulse and the wall each grant their own 710.
    BulwarkSlow {
        source: u32,
        target: u32,
        movement_instance: u32,
        duration: f32,
    },
    BulwarkHit {
        source: u32,
        target: u32,
        immunity: f32,
    },
    BulwarkPortalLock {
        source: u32,
        target: u32,
        duration: f32,
    },
    MobileBulwarkStart {
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<u64>,
        anchor: u32,
        position: Position,
        heading: f32,
    },
    MobileBulwarkEnd {
        source: u32,
        anchor: u32,
        position: Position,
    },
    DashProjectile {
        source: u32,
        kind: DashProjectile,
        origin: Position,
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
    /// One leg has resolved its target's defenses and equipment reactions.
    ChakramHit {
        source: u32,
        target: u32,
    },
    LorelaiWaterSource {
        source: u32,
        pool: u64,
        crystal: f32,
        duration: f32,
    },
    LorelaiSplashdownContact {
        source: u32,
        target: u32,
        slow_instance: Option<u32>,
        duration: f32,
    },
    WaterwallApplied {
        source: u32,
        target: u32,
        id: u32,
    },
    MagnusPerk {
        source: u32,
        target: u32,
        consumed: bool,
    },
    MagnusCheck {
        source: u32,
        target: u32,
        trigger: MagnusTrigger,
    },
    MagnusMark {
        source: u32,
        target: u32,
        duration: f32,
        after_stun: Option<u32>,
    },
    /// All targets of this particular Oblivion, in contact order.
    MagnusOblivion {
        source: u32,
        targets: Vec<(u32, f32)>,
    },
    VoxPulse {
        source: u32,
        contacts: Vec<u32>,
        slowed: Vec<(u32, u32)>,
        slow: f32,
        duration: f32,
        remaining: f32,
    },
    VoxResonance {
        source: u32,
        target: u32,
        trigger: VoxResonanceTrigger,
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
    /// Refresh the beam before the chain spends energy and strikes.
    VaryaBeamRefresh {
        source: u32,
        target: u32,
    },
    VaryaChainSpent {
        source: u32,
        amount: f32,
    },
    VaryaArcHit {
        source: u32,
        target: u32,
        energy: f32,
        barrier: f32,
        charges: u8,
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
    BaptisteMojoHit {
        source: u32,
        target: u32,
        instance: u32,
        movement_instance: Option<u32>,
        seconds: f32,
        sends_soul: bool,
    },
    BaptisteOrdained {
        source: u32,
        target: u32,
        instance: u32,
        reveal: u32,
        center: Position,
        duration: f32,
    },
    BaptisteShadeHit {
        source: u32,
        target: u32,
        instance: u32,
        direction: [f32; 2],
        first: bool,
        seconds: f32,
    },
    HellfireStarted {
        source: u32,
        target: CastTarget,
        cost: f32,
    },
    HellfireSight {
        source: u32,
        target: u32,
        instance: u32,
    },
    VaryaSpearStarted {
        source: u32,
        target: CastTarget,
        cost: f32,
    },
    VaryaSpearHit {
        source: u32,
        target: u32,
        /// The opening flash owns the chain even if a barrier absorbs
        /// the primary hit and there is no matching damage event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projectile: Option<ProjectileId>,
    },
    VaryaSpearBeam {
        source: u32,
        target: u32,
        previous: u32,
    },
    RonaFortified {
        source: u32,
        heroes: u32,
        duration: f32,
    },
    GauntletContact {
        source: u32,
        target: u32,
        stun: f32,
        immunity: f32,
    },
    SkaarfPoolContact {
        source: u32,
        target: u32,
        movement_instance: Option<u32>,
        burning: bool,
        duration: f32,
    },
    RonaGroundSlow {
        source: u32,
        target: u32,
        movement_instance: u32,
        duration: f32,
    },
    /// One Red Mist layer, including both separate opening grants.
    RonaRedMistLayer {
        source: u32,
        stacks: u32,
        amount: f32,
        after: f32,
    },
    ReimSpellSight {
        source: u32,
        target: u32,
        instance: u32,
    },
    ReimFortified {
        source: u32,
        amount: f32,
        after: f32,
    },
    ReimFrost {
        source: u32,
        target: u32,
        instance: u32,
        duration: f32,
        slow: Option<(u32, f32)>,
    },
    ReimValkyrieSlow {
        source: u32,
        target: u32,
        movement_instance: u32,
        duration: f32,
    },
    CelesteSupernova {
        source: u32,
        position: Position,
    },
    /// A rank-five Impale that hits makes Combat Roll ready again.
    LanceCombatRollReset {
        source: u32,
    },
    /// Every Heliogenesis cast holds the shared basic-attack timer,
    /// whether it places a star or detonates one.
    CelesteHeliogenesisRecovery {
        source: u32,
        seconds: f32,
    },
    CelesteImpact {
        source: u32,
        target: u32,
        slot: AbilitySlot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nova_angle: Option<f32>,
    },
    VaryaStormStarted {
        source: u32,
        cost: f32,
    },
    /// First contact per target in one wave of Anvil's Hammer.
    VaryaStrikeHit {
        source: u32,
        target: u32,
        template: halcyon_data::CombatChildTemplate,
    },
    VaryaDash {
        source: u32,
        #[serde(default)]
        origin: Position,
        point: Position,
        phase: ArcRecursionPhase,
    },
    /// The effect ended and the simulation started the full adjusted timer.
    EffectCooldownStarted {
        source: u32,
        slot: AbilitySlot,
        seconds: f32,
    },
    /// A kill or assist cleared an active ability timer.
    TakedownCooldownReset {
        source: u32,
        slot: AbilitySlot,
    },
    SkyeVolleyStarted {
        source: u32,
        center: Position,
        shape: SkyeVolleyShape,
        active_tick: u64,
        end_tick: u64,
    },
    SkyeVolleyHit {
        source: u32,
        target: u32,
    },
    SkyeStrikeStarted {
        source: u32,
        target: u32,
        target_position: Position,
        destination: Position,
        travel_seconds: f32,
        lock_ticks: u64,
        from_rest: bool,
    },
    SkyeStrikeLanded {
        source: u32,
    },
    SkyeMissileHit {
        source: u32,
        target: u32,
    },
    /// Suri Strike advanced the existing Forward Barrage deadline.
    SkyeBarrageCooldownReduced {
        source: u32,
        ready_tick: u64,
    },
    /// A cooldown starts when the sigil closes. If Lyra falls first,
    /// the timer starts on death but the field keeps spending its charge.
    LyraSigilCooldown {
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<u64>,
        seconds: f32,
        on_death: bool,
    },
    LyraSigilHeal {
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<u64>,
        target: u32,
    },
    LyraSigilHarm {
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<u64>,
        target: u32,
    },
    /// One 100 ms Imperial Sigil charge sample. The last sample can
    /// overshoot zero and is delivered before the field disappears.
    LyraSigilDrain {
        source: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<u64>,
        #[serde(flatten)]
        debit: crate::SigilDebit,
        #[serde(default)]
        exhausted: bool,
    },
    /// Nominal 041E at the point of recovery, even for a full recipient.
    AbilityHeal {
        source: u32,
        target: u32,
        amount: f32,
    },
    AlphaScan {
        source: u32,
        seconds: f32,
    },
    AlphaThruster {
        source: u32,
        seconds: f32,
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
    fn assist_event_keeps_legacy_sharing_and_preserves_larger_teams() {
        #[derive(Serialize)]
        enum Archived<T> {
            Assist {
                id: u32,
                #[serde(skip_serializing_if = "Option::is_none")]
                shared: Option<T>,
                gold: f32,
            },
        }
        fn archive<T: Serialize>(shared: Option<T>) -> Vec<u8> {
            serde_json::to_vec(&Archived::Assist {
                id: 7,
                shared,
                gold: 31.25,
            })
            .unwrap()
        }
        let event = |share| {
            Event::Progression(ProgressionEvent::Assist {
                id: 7,
                share,
                gold: Some(31.25),
            })
        };
        for (share, bytes) in [
            (AssistShare::Full, archive(None::<bool>)),
            (AssistShare::Half, archive(Some(true))),
            (AssistShare::Third, archive(Some(3_u8))),
            (AssistShare::Quarter, archive(Some(4_u8))),
        ] {
            assert_eq!(serde_json::to_vec(&event(share)).unwrap(), bytes);
            assert_eq!(
                serde_json::from_slice::<Event>(&bytes).unwrap(),
                event(share)
            );
        }
        assert_eq!(
            serde_json::from_slice::<Event>(&archive(Some(false))).unwrap(),
            event(AssistShare::Full)
        );
        for bad in [0_u8, 5, u8::MAX] {
            assert!(serde_json::from_slice::<Event>(&archive(Some(bad))).is_err());
        }
    }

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
