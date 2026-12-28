//! Unified, deterministic Hero Ability, Heroic Perk, and Talent execution engine.
//!
//! Keeps inline `Entity` bloat to a single `Option<Box<HeroKitState>>` (8 bytes)
//! and executes active multi-tick zones, projectiles, traps, segment tripwires,
//! summoned pets, dashes, channels, tethers, and attachments through one sparse
//! `KitEffect` ECS `TimedSpell` family.

use std::collections::BTreeMap;

use bevy_ecs::component::Component;
use halcyon_data::ability_profiles::hero_ability_profile_by_template;
use halcyon_data::{AbilitySlot as DataAbilitySlot, EntityTemplate};
use serde::Serialize;

use crate::combat::{AbilitySlot, CastTarget};
use crate::ecs::score::DamageSchool;
use crate::heroes::talents::ActiveTalentState;
use crate::{Position, TICK_HZ};

pub(crate) mod context;
pub(crate) mod effects;
pub(crate) mod eval;
pub(crate) mod flight;
pub(crate) mod over_time;
pub(crate) mod slows;
pub(crate) mod spin_up;
pub(crate) mod strike;
pub(crate) mod summon;
mod tether;

pub(crate) use context::{HeroKitContext, ValidatedKitCast};
pub(crate) use eval::{EvalInputs, HeroKitBook, ValueSpec};

/// Canonical deterministic mark IDs used across `HeroKitState::marks` (shared with Batch B).
#[allow(dead_code)]
pub(crate) mod marks {
    pub const ARCANE_FIRE: u8 = 0;
    pub const HEARTTHROB: u8 = 1;
    pub const CORE_OVERLOAD: u8 = 2;
    pub const SOUL_FRAGMENT: u8 = 3;
    pub const LIVING_ARMOR: u8 = 4;
    pub const BLOODSONG: u8 = 5;
    pub const ADRENALINE: u8 = 6;
    pub const TRACER_SHOTS: u8 = 7;
    pub const WEAKNESS: u8 = 8;
    pub const KEEN_EYE: u8 = 9;
    pub const RESONANCE: u8 = 10;
    pub const FIRESTARTER: u8 = 11;
    pub const ARCANE_MARK: u8 = 12;
    pub const SPIN_UP: u8 = 13;
    pub const HEAT: u8 = 14;
    pub const KENSHO_STANCE: u8 = 15;
    pub const PUMP_IT_UP: u8 = 16;
    pub const LAW_OF_THE_CLAW: u8 = 17;
    pub const FORTRESS_MARK: u8 = 18;
    pub const LEO_EMPOWERED: u8 = 19;
    pub const BANISHING_MARK: u8 = 20;
    pub const CHARGED_KINETIC: u8 = 21;
    pub const CHURNWALKER_TETHER: u8 = 22;
    pub const ORDAINED_TETHER: u8 = 23;
    pub const BOOMSTICK_READY: u8 = 24;
    pub const DOUBLE_SHOT_READY: u8 = 25;
    pub const GOOP: u8 = 26;
    pub const MORTAL_WOUND: u8 = 27;
    pub const BLEED: u8 = 28;
    pub const TREANT_EMPOWER: u8 = 29;
    pub const STANCE_COUNTER: u8 = 30;
    pub const UNGUARDED: u8 = 31;
    pub const BLINDSIDE: u8 = 32;
    pub const RETRIBUTION_READY: u8 = 33;
    pub const WATER_POOL_BUFF: u8 = 34;
    pub const LIVING_BLADE_ASPD: u8 = 35;
    pub const ISHTAR_INDOMITABLE: u8 = 36;
    pub const KI: u8 = 37;
    pub const MELODIOUS_TUNE: u8 = 38;
    pub const AFTERBURN_PUNT: u8 = 39;
    pub const VANGUARD_GUARDED: u8 = 40;
    pub const BAPTISTE_EMPOWERED: u8 = 41;
    pub const ANKA_MARKED: u8 = 42;
    pub const WARHAWK_GRENADE_OUT: u8 = 43;
    pub const MIHO_READY: u8 = 44;
    pub const SKYE_LOCK: u8 = 45;
    pub const FORTRESS_PREY: u8 = 47;
    pub const YLVA_CHARGING: u8 = 48;
    pub const SKYE_MISSILE_HIT: u8 = 49;
    pub const KESTREL_TRAP_TRIGGER: u8 = 50;
    pub const TAKA_WOUND: u8 = 51;
    pub const SAW_ROADIE: u8 = 52;
    pub const ANKA_KNIFE_HIT: u8 = 53;
    pub const INARA_TREANT: u8 = 54;
    pub const VARYA_CHAIN_PRIMARY: u8 = 55;
    pub const VARYA_CHAIN_SECONDARY: u8 = 56;
    pub const VARYA_ARC_BARRIER: u8 = 57;
    pub const SAMUEL_IN_DARK_FIELD: u8 = 58;
    pub const LORELAI_IN_POOL: u8 = 59;
    pub const LYRA_PORTAL_USED: u8 = 60;
    pub const VIOLA_LULLABY_IMMUNITY: u8 = 62;
    pub const ISHTAR_BLADE_DASH_HIT: u8 = 63;
    pub const MAGNUS_OBLIVION_HIT: u8 = 64;
    pub const WARHAWK_BARRAGE_HIT: u8 = 65;
    pub const KRUL_SHADOWS: u8 = 66;
    pub const GRUMPJAW_EATING: u8 = 67;
    pub const GRUMPJAW_EATEN: u8 = 68;
    pub const CATHERINE_STORMGUARD: u8 = 69;
    pub const ADAGIO_WRATH: u8 = 70;
    pub const GRACE_HOLY_SHIELD: u8 = 71;
    pub const GRACE_ULT_CHANNEL: u8 = 72;
    pub const YATES_LANDING_BARRIER: u8 = 73;
    pub const TONY_PERK_BARRIER: u8 = 74;
    pub const TONY_PERK_CONTROL: u8 = 94;
    pub const LEO_PERK_SPEED: u8 = 75;
    pub const OZO_BOUNCE_SPEED: u8 = 76;
    pub const OZO_ROLLING: u8 = 77;
    pub const SANFENG_COUNTER_SUCCESS: u8 = 78;
    pub const RINGO_HELLFIRE_BURN: u8 = 79;
    pub const RONA_SECOND_HIT: u8 = 80;
    pub const RONA_ATTACK_FASTER: u8 = 81;
    pub const YLVA_WINDUP: u8 = 82;
    pub const YLVA_CHARGED: u8 = 83;
    pub const YLVA_ADRENALINE: u8 = 84;
    pub const TONY_A_FIRST: u8 = 85;
    pub const TONY_A_SECOND: u8 = 86;
    pub const TONY_A_THIRD: u8 = 87;
    pub const TONY_A_BOOST: u8 = 88;
    pub const LYRA_PORTAL_SPEED: u8 = 89;
    pub const LYRA_SIGIL_SPEED: u8 = 90;
    pub const CORE_OVERLOAD_COST: u8 = 91;
    pub const SKYE_CIRCLE_STRAFING: u8 = 92;
    pub const VARYA_DECAYING_SPEED: u8 = 93;
    pub const VANGUARD_SPEED: u8 = 95;
    pub const LYRA_PORTAL_EXIT: u8 = 96;
    pub const VARYA_STRIKE_HIT: u8 = 97;
    pub const AMAEL_CHARGE_CONTROL: u8 = 98;
    pub const AMAEL_CHARGING: u8 = 99;
    pub const AMAEL_CHARGED: u8 = 100;
    pub const AMAEL_POWER_POSE: u8 = 101;
    pub const LANCE_REINFORCED_WALLS: u8 = 102;
    pub const TWIRLING_SILVER: u8 = 103;
    pub const ALPHA_TERMINATION_SPEED: u8 = 104;
    pub const GWEN_TRAVEL: u8 = 105;
    pub const INARA_RALLY: u8 = 106;
    pub const INARA_RALLY_SPEED: u8 = 107;
}

pub(crate) const fn mark_buff(mark: u8) -> Option<crate::SimBuffKind> {
    use crate::SimBuffKind;
    Some(match mark {
        marks::ARCANE_MARK => SimBuffKind::MagnusArcaneMark,
        marks::VARYA_CHAIN_PRIMARY => SimBuffKind::VaryaChainBeamPrimary,
        marks::VARYA_CHAIN_SECONDARY => SimBuffKind::VaryaChainBeamSecondary,
        marks::GOOP => SimBuffKind::SkaarfBurn,
        marks::SAMUEL_IN_DARK_FIELD => SimBuffKind::SamuelInDarkField,
        marks::LORELAI_IN_POOL => SimBuffKind::LorelaiInPool,
        marks::LYRA_PORTAL_USED => SimBuffKind::LyraPortalRecentlyUsed,
        marks::LYRA_PORTAL_EXIT => SimBuffKind::LyraPortalExitAnimOverride,
        marks::LYRA_PORTAL_SPEED => SimBuffKind::LyraPortalSpeedBoost,
        marks::LYRA_SIGIL_SPEED => SimBuffKind::LyraSigilSpeedBoost,
        marks::RESONANCE => SimBuffKind::VoxResonance,
        marks::FIRESTARTER => SimBuffKind::RezaVolatileSpark,
        marks::HEARTTHROB => SimBuffKind::BlackfeatherHeartthrob,
        marks::SPIN_UP => SimBuffKind::SawSpinUp,
        marks::SAW_ROADIE => SimBuffKind::SawRoadieRun,
        marks::TAKA_WOUND => SimBuffKind::SayocXRetributionBleed,
        marks::ANKA_MARKED => SimBuffKind::AnkaDaggerMark,
        marks::KEEN_EYE => SimBuffKind::MihoExpose,
        marks::MIHO_READY => SimBuffKind::MihoMaxStacks,
        marks::UNGUARDED => SimBuffKind::MihoUnguarded,
        marks::SKYE_LOCK => SimBuffKind::SkyeTargetLock,
        marks::FORTRESS_PREY => SimBuffKind::FortressPrey,
        marks::CHARGED_KINETIC => SimBuffKind::KineticChargedPlasma,
        marks::AMAEL_CHARGE_CONTROL => SimBuffKind::AmaelChargeControl,
        marks::AMAEL_CHARGING => SimBuffKind::AmaelCharging,
        marks::AMAEL_CHARGED => SimBuffKind::AmaelCharged,
        marks::AMAEL_POWER_POSE => SimBuffKind::AmaelPowerPoseDamage,
        marks::PUMP_IT_UP => SimBuffKind::AmaelPowerReady,
        marks::YLVA_CHARGING => SimBuffKind::YlvaChargeControl,
        marks::YLVA_WINDUP => SimBuffKind::YlvaCharging,
        marks::YLVA_CHARGED => SimBuffKind::YlvaCharged,
        marks::YLVA_ADRENALINE => SimBuffKind::YlvaAdrenaline,
        marks::BANISHING_MARK => SimBuffKind::InaraBanishMark,
        marks::INARA_TREANT => SimBuffKind::InaraTreantMarked,
        marks::INARA_RALLY => SimBuffKind::InaraRally,
        marks::INARA_RALLY_SPEED => SimBuffKind::InaraRallySpeed,
        marks::WEAKNESS => SimBuffKind::KrulSpectralSmiteDebuff,
        marks::FORTRESS_MARK => SimBuffKind::FortressBleeding,
        marks::KRUL_SHADOWS => SimBuffKind::KrulShadowsEmpowerMe,
        marks::CORE_OVERLOAD => SimBuffKind::AlphaCoreOverload,
        marks::CORE_OVERLOAD_COST => SimBuffKind::AlphaCoreOverloadCost,
        marks::ALPHA_TERMINATION_SPEED => SimBuffKind::AlphaTerminationSpeed,
        marks::OZO_BOUNCE_SPEED => SimBuffKind::OzoAcrobounceSpeed,
        marks::OZO_ROLLING => SimBuffKind::OzoBangarangRoll,
        marks::KENSHO_STANCE => SimBuffKind::KenseiEmpowered,
        marks::GRUMPJAW_EATING => SimBuffKind::GrumpjawEating,
        marks::GRUMPJAW_EATEN => SimBuffKind::GrumpjawEaten,
        marks::ORDAINED_TETHER => SimBuffKind::BaptisteOrdainedTether,
        marks::TONY_PERK_BARRIER => SimBuffKind::TonyPerkBarrier,
        marks::TONY_PERK_CONTROL => SimBuffKind::TonyPerkBarrierControl,
        marks::TONY_A_FIRST => SimBuffKind::TonyAChargedAttack1,
        marks::TONY_A_SECOND => SimBuffKind::TonyAChargedAttack2,
        marks::TONY_A_THIRD => SimBuffKind::TonyAChargedAttack3,
        marks::TONY_A_BOOST => SimBuffKind::TonyASpeedBoostAndDamage,
        marks::LEO_PERK_SPEED => SimBuffKind::LeoPerkSpeed,
        marks::LEO_EMPOWERED => SimBuffKind::LeoEmpowered,
        marks::CATHERINE_STORMGUARD => SimBuffKind::CatherineStormguard,
        marks::VANGUARD_GUARDED => SimBuffKind::ArdanVanguard,
        marks::LANCE_REINFORCED_WALLS => SimBuffKind::LanceReinforcedWalls,
        marks::VANGUARD_SPEED => SimBuffKind::ArdanVanguardSpeed,
        marks::ARCANE_FIRE => SimBuffKind::AdagioArcaneFire,
        marks::ADAGIO_WRATH => SimBuffKind::AdagioAgentOfWrath,
        marks::GRACE_HOLY_SHIELD => SimBuffKind::GraceHolyShield,
        marks::GRACE_ULT_CHANNEL => SimBuffKind::GraceChannelingUlt,
        marks::CHURNWALKER_TETHER => SimBuffKind::ChurnwalkerChain,
        marks::YATES_LANDING_BARRIER => SimBuffKind::YatesLandingBarrier,
        marks::SANFENG_COUNTER_SUCCESS => SimBuffKind::SanfengCounterSuccess,
        marks::RINGO_HELLFIRE_BURN => SimBuffKind::RingoHellfireBurn,
        marks::TWIRLING_SILVER => SimBuffKind::RingoTwirlingSilver,
        marks::RONA_SECOND_HIT => SimBuffKind::RonaSecondHitAvailable,
        marks::RONA_ATTACK_FASTER => SimBuffKind::RonaAttackFasterAfterSecondB,
        _ => return None,
    })
}

/// Resource bar model used by a hero.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(test, derive(serde::Serialize))]
pub(crate) enum ResourceKind {
    Energy,
    Stamina,
    Focus,
    Vengeance,
    Bloodrage,
    /// Caine ammo / Alpha reboot / cooldown-only (`0.0` energy bar).
    None,
}

/// Logical slot including recast, secondary form, and chord variants.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum HeroSlot {
    A,
    B,
    C,
    A2,
    B2,
    C2,
    C3,
    C4,
}

impl HeroSlot {
    pub(crate) const fn primary(slot: AbilitySlot) -> Self {
        match slot {
            AbilitySlot::A => Self::A,
            AbilitySlot::B => Self::B,
            AbilitySlot::C => Self::C,
        }
    }

    pub(crate) const fn alternate(slot: AbilitySlot) -> Self {
        match slot {
            AbilitySlot::A => Self::A2,
            AbilitySlot::B => Self::B2,
            AbilitySlot::C => Self::C2,
        }
    }

    pub(crate) const fn base_slot(self) -> AbilitySlot {
        match self {
            Self::A | Self::A2 => AbilitySlot::A,
            Self::B | Self::B2 => AbilitySlot::B,
            Self::C | Self::C2 | Self::C3 | Self::C4 => AbilitySlot::C,
        }
    }
}

/// How player targets resolve on cast validation and range checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(test, derive(serde::Serialize))]
pub(crate) enum CastTargeting {
    InstantSelf,
    TargetEnemy,
    TargetEnemyHero,
    TargetAlly,
    TargetAnyHero,
    TargetAllyOrSelf,
    GroundPoint,
    Directional,
    TargetLocationOrEntity,
}

/// Damage mitigation school mapping cleanly onto `DamageSchool`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DamageKind {
    Weapon,
    Crystal,
    True,
    PercentMaxHp,
    PercentMissingHp,
    PercentCurrentHp,
}

impl DamageKind {
    pub(crate) const fn school(self) -> DamageSchool {
        match self {
            Self::Weapon => DamageSchool::Weapon,
            Self::Crystal => DamageSchool::Crystal,
            Self::True | Self::PercentMaxHp | Self::PercentMissingHp | Self::PercentCurrentHp => {
                DamageSchool::True
            }
        }
    }
}

/// Precondition checked before deducting cost/cooldown and beginning a cast.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CastGate {
    None,
    RequiresTetheredTarget(u8),
    RequiresLockedTarget,
    /// The first press chose the sole victim. A point is only the replay anchor.
    RequiresStoredMark(u8),
    /// Any live recipient marked by this caster can be selected.
    RequiresSelectedMark(u8),
    RequiresFullResource,
    RequiresMinimumResource(&'static str, u8),
    RequiresRebootReady,
    RequiresNotRecentlyDamaged,
    RequiresMusicalChord3,
    RequiresEmpowered,
    RequiresOutOfCombat,
}

/// Mark selector used in declarative `PrimitiveEffect`s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MarkKind {
    Custom(u8),
}

impl MarkKind {
    pub(crate) const fn id(self) -> u8 {
        match self {
            Self::Custom(id) => id,
        }
    }
}

/// Stat buffs tracked deterministically inside `HeroKitState`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum BuffStatKind {
    MoveSpeedFlat,
    /// The movement component applies the strongest active grant after stat layers.
    ActionSpeed,
    RoseOffensiveSpeed,
    MoveSpeedPct,
    AttackSpeed,
    Armor,
    Shield,
    WeaponPowerFlat,
    WeaponPowerPct,
    CrystalPowerFlat,
    CrystalPowerPct,
    Lifesteal,
    DamageReduction,
    LanceGuard,
    FortifiedHealth,
    AttackRange,
    CooldownReduction,
    CritChance,
    DamageAmp,
    /// Shortens the basic attack period without raising the hero's attack speed stat.
    AttackRecoverySpeed,
}

/// Beam kits specify either a direct multiplier or a native reduction.
#[derive(Clone, Copy, Debug)]
pub(crate) enum BeamStructureDamage {
    Multiplier(f32),
    Reduction(ValueSpec),
}

/// Reusable composable effect primitives powering all 61 heroes' kits (shared with Batch B).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum PrimitiveEffect {
    TargetedStrike {
        route: Option<strike::Route>,
        damage: ValueSpec,
        school: DamageKind,
        bonus_if_marked: Option<(MarkKind, ValueSpec)>,
        triggers_basic_effects: bool,
        resets_attack_cd: bool,
        stun_seconds: ValueSpec,
        slow_pct: ValueSpec,
        slow_seconds: ValueSpec,
    },
    SkillshotProjectile {
        damage: ValueSpec,
        school: DamageKind,
        range: ValueSpec,
        speed: ValueSpec,
        radius: ValueSpec,
        piercing: bool,
        return_to_caster: bool,
        repeat_hit_mult: f32,
        splash_damage: Option<ValueSpec>,
        splash_radius: f32,
        stun_seconds: ValueSpec,
        root_seconds: ValueSpec,
        silence_seconds: ValueSpec,
        slow_pct: ValueSpec,
        slow_seconds: ValueSpec,
        minion_mult: f32,
        resets_cast_cd_on_hit: bool,
        applies_mark: Option<(MarkKind, u8, f32)>,
        destroys_enemy_projectiles: bool,
    },
    GroundAoE {
        radius: ValueSpec,
        duration: ValueSpec,
        ticks_per_sec: f32,
        dps: ValueSpec,
        hps: ValueSpec,
        school: DamageKind,
        slow_pct: ValueSpec,
        end_damage: Option<ValueSpec>,
        end_root_seconds: ValueSpec,
        end_stun_seconds: ValueSpec,
        drifts_toward_aim: bool,
        minion_mult: f32,
        applies_mark: Option<(MarkKind, u8, f32)>,
        zone_kind: ZoneKind,
    },
    DelayedBlast {
        delay: ValueSpec,
        radius: ValueSpec,
        inner_radius: f32,
        damage: ValueSpec,
        outer_mult: f32,
        school: DamageKind,
        stun_seconds: ValueSpec,
        root_seconds: ValueSpec,
        sleep_seconds: ValueSpec,
        slow_pct: ValueSpec,
        slow_seconds: ValueSpec,
        reveal_seconds: f32,
        bonus_if_marked: Option<(MarkKind, f32)>,
        minion_mult: f32,
        applies_mark: Option<(MarkKind, u8, f32)>,
    },
    ConeWave {
        range: ValueSpec,
        half_angle_deg: f32,
        damage: ValueSpec,
        school: DamageKind,
        multi_bolts: u8,
        extra_hit_mult: f32,
        slow_pct: ValueSpec,
        slow_seconds: ValueSpec,
        stun_seconds: ValueSpec,
        fear_seconds: ValueSpec,
        silence_seconds: ValueSpec,
        knockback_dist: f32,
        reveal_seconds: f32,
        minion_mult: f32,
        applies_mark: Option<(MarkKind, u8, f32)>,
    },
    DashBlink {
        range: ValueSpec,
        duration: ValueSpec,
        instant_blink: bool,
        invuln_during: bool,
        unstoppable_during: bool,
        path_radius: f32,
        path_damage: ValueSpec,
        arrival_radius: f32,
        arrival_damage: ValueSpec,
        school: DamageKind,
        slow_pct: ValueSpec,
        slow_seconds: ValueSpec,
        stun_seconds: ValueSpec,
        knockback_dist: f32,
        backward_hop: bool,
        applies_mark: Option<(MarkKind, u8, f32)>,
    },
    SelfBuff {
        stat: BuffStatKind,
        amount: ValueSpec,
        duration: ValueSpec,
        decaying: bool,
        empowered_attacks: u8,
        empowered_bonus_damage: ValueSpec,
        empowered_stun_seconds: f32,
        empowered_slow_pct: f32,
        empowered_slow_seconds: f32,
        empowered_knockback: f32,
        resets_attack_cd: bool,
    },
    AllyHealBarrier {
        radius: ValueSpec,
        include_self: bool,
        target_only: bool,
        burst_heal: ValueSpec,
        hot_per_sec: ValueSpec,
        hot_duration: ValueSpec,
        barrier: ValueSpec,
        barrier_duration: ValueSpec,
        fortified: ValueSpec,
        fortified_duration: ValueSpec,
        self_cast_mult: f32,
        grants_attack_buff_stacks: u8,
        grants_attack_bonus_dmg: ValueSpec,
    },
    ChannelBeam {
        duration: ValueSpec,
        ticks_per_sec: ValueSpec,
        range: ValueSpec,
        width: f32,
        dps: ValueSpec,
        school: DamageKind,
        lock_caster: bool,
        slow_pct: ValueSpec,
        stun_target: bool,
        global_all_heroes: bool,
        shield_pierce: ValueSpec,
        structure_damage: BeamStructureDamage,
        minion_mult: f32,
    },
    SummonPet(summon::Spec),
    TrapZone {
        arm_delay: ValueSpec,
        duration: ValueSpec,
        trigger_radius: ValueSpec,
        blast_radius: ValueSpec,
        damage: ValueSpec,
        school: DamageKind,
        root_seconds: ValueSpec,
        stun_seconds: ValueSpec,
        slow_pct: ValueSpec,
        max_traps: u8,
        reveals_enemies: bool,
    },
    SegmentBarrier {
        radius_or_span: ValueSpec,
        duration: ValueSpec,
        arm_delay: ValueSpec,
        dps_or_hit_damage: ValueSpec,
        school: DamageKind,
        stun_seconds: ValueSpec,
        silence_seconds: ValueSpec,
        slow_pct: ValueSpec,
        max_stakes: u8,
        is_ring_arena: bool,
    },
    StealthMode {
        pre_delay: ValueSpec,
        duration: ValueSpec,
        speed_bonus: ValueSpec,
        affect_allies: bool,
        break_on_damage: bool,
        break_on_attack: bool,
        re_stealth_delay: f32,
    },
    MarkStacks {
        mark: MarkKind,
        on_self: bool,
        add_stacks: i8,
        max_stacks: u8,
        duration: f32,
        consume_all: bool,
        damage_per_stack: ValueSpec,
        heal_per_stack: ValueSpec,
        school: DamageKind,
        mortal_wound_seconds: f32,
    },
    ExecuteDamage {
        threshold_instant_kill_pct: ValueSpec,
        missing_hp_pct: ValueSpec,
        school: DamageKind,
        nonhero_cap: f32,
    },
    CleanseImmune {
        cleanse_cc: bool,
        cc_immune_seconds: ValueSpec,
        untargetable_seconds: ValueSpec,
    },
    FormSwap {
        to_form: u8,
        empowers_next_attack: bool,
        bonus_damage: ValueSpec,
        slow_pct: f32,
        slow_seconds: f32,
    },
    AmmoPool {
        slot: HeroSlot,
        max_charges: ValueSpec,
        reload_seconds: ValueSpec,
        grant_charges: i8,
        grant_resource: f32,
    },
    RefreshCooldown {
        slot: HeroSlot,
        reduce_pct: f32,
        reduce_flat_sec: f32,
        overdrive_only: bool,
    },
    OpenRecast {
        slot: HeroSlot,
        window_seconds: ValueSpec,
        stage: u8,
    },
}

#[allow(dead_code)]
impl PrimitiveEffect {
    pub(crate) const fn targeted_strike(damage: ValueSpec, school: DamageKind) -> Self {
        Self::TargetedStrike {
            route: None,
            damage,
            school,
            bonus_if_marked: None,
            triggers_basic_effects: false,
            resets_attack_cd: false,
            stun_seconds: ValueSpec::zero(),
            slow_pct: ValueSpec::zero(),
            slow_seconds: ValueSpec::zero(),
        }
    }

    pub(crate) const fn skillshot(
        damage: ValueSpec,
        school: DamageKind,
        range: ValueSpec,
        speed: ValueSpec,
        radius: ValueSpec,
    ) -> Self {
        Self::SkillshotProjectile {
            damage,
            school,
            range,
            speed,
            radius,
            piercing: false,
            return_to_caster: false,
            repeat_hit_mult: 1.0,
            splash_damage: None,
            splash_radius: 0.0,
            stun_seconds: ValueSpec::zero(),
            root_seconds: ValueSpec::zero(),
            silence_seconds: ValueSpec::zero(),
            slow_pct: ValueSpec::zero(),
            slow_seconds: ValueSpec::zero(),
            minion_mult: 1.0,
            resets_cast_cd_on_hit: false,
            applies_mark: None,
            destroys_enemy_projectiles: false,
        }
    }

    pub(crate) const fn ground_aoe(
        radius: ValueSpec,
        duration: ValueSpec,
        ticks_per_sec: f32,
        dps: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::GroundAoE {
            radius,
            duration,
            ticks_per_sec,
            dps,
            hps: ValueSpec::zero(),
            school,
            slow_pct: ValueSpec::zero(),
            end_damage: None,
            end_root_seconds: ValueSpec::zero(),
            end_stun_seconds: ValueSpec::zero(),
            drifts_toward_aim: false,
            minion_mult: 1.0,
            applies_mark: None,
            zone_kind: ZoneKind::Generic,
        }
    }

    pub(crate) const fn delayed_blast(
        delay: ValueSpec,
        radius: ValueSpec,
        damage: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::DelayedBlast {
            delay,
            radius,
            inner_radius: 0.0,
            damage,
            outer_mult: 1.0,
            school,
            stun_seconds: ValueSpec::zero(),
            root_seconds: ValueSpec::zero(),
            sleep_seconds: ValueSpec::zero(),
            slow_pct: ValueSpec::zero(),
            slow_seconds: ValueSpec::zero(),
            reveal_seconds: 0.0,
            bonus_if_marked: None,
            minion_mult: 1.0,
            applies_mark: None,
        }
    }

    pub(crate) const fn cone_wave(
        range: ValueSpec,
        half_angle_deg: f32,
        damage: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::ConeWave {
            range,
            half_angle_deg,
            damage,
            school,
            multi_bolts: 1,
            extra_hit_mult: 1.0,
            slow_pct: ValueSpec::zero(),
            slow_seconds: ValueSpec::zero(),
            stun_seconds: ValueSpec::zero(),
            fear_seconds: ValueSpec::zero(),
            silence_seconds: ValueSpec::zero(),
            knockback_dist: 0.0,
            reveal_seconds: 0.0,
            minion_mult: 1.0,
            applies_mark: None,
        }
    }

    pub(crate) const fn dash(range: ValueSpec, duration: ValueSpec, instant_blink: bool) -> Self {
        Self::DashBlink {
            range,
            duration,
            instant_blink,
            invuln_during: false,
            unstoppable_during: false,
            path_radius: 0.0,
            path_damage: ValueSpec::zero(),
            arrival_radius: 0.0,
            arrival_damage: ValueSpec::zero(),
            school: DamageKind::Weapon,
            slow_pct: ValueSpec::zero(),
            slow_seconds: ValueSpec::zero(),
            stun_seconds: ValueSpec::zero(),
            knockback_dist: 0.0,
            backward_hop: false,
            applies_mark: None,
        }
    }

    pub(crate) const fn self_buff(
        stat: BuffStatKind,
        amount: ValueSpec,
        duration: ValueSpec,
    ) -> Self {
        Self::SelfBuff {
            stat,
            amount,
            duration,
            decaying: false,
            empowered_attacks: 0,
            empowered_bonus_damage: ValueSpec::zero(),
            empowered_stun_seconds: 0.0,
            empowered_slow_pct: 0.0,
            empowered_slow_seconds: 0.0,
            empowered_knockback: 0.0,
            resets_attack_cd: false,
        }
    }

    pub(crate) const fn with_decay(mut self) -> Self {
        if let Self::SelfBuff { decaying, .. } = &mut self {
            *decaying = true;
        }
        self
    }

    pub(crate) const fn ally_heal(
        radius: ValueSpec,
        burst_heal: ValueSpec,
        barrier: ValueSpec,
        barrier_duration: ValueSpec,
    ) -> Self {
        Self::AllyHealBarrier {
            radius,
            include_self: true,
            target_only: false,
            burst_heal,
            hot_per_sec: ValueSpec::zero(),
            hot_duration: ValueSpec::zero(),
            barrier,
            barrier_duration,
            fortified: ValueSpec::zero(),
            fortified_duration: ValueSpec::zero(),
            self_cast_mult: 1.0,
            grants_attack_buff_stacks: 0,
            grants_attack_bonus_dmg: ValueSpec::zero(),
        }
    }

    pub(crate) const fn channel_beam(
        duration: ValueSpec,
        ticks_per_sec: ValueSpec,
        range: ValueSpec,
        width: f32,
        dps: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::ChannelBeam {
            duration,
            ticks_per_sec,
            range,
            width,
            dps,
            school,
            lock_caster: true,
            slow_pct: ValueSpec::zero(),
            stun_target: false,
            global_all_heroes: false,
            shield_pierce: ValueSpec::zero(),
            structure_damage: BeamStructureDamage::Multiplier(1.),
            minion_mult: 1.0,
        }
    }

    pub(crate) const fn trap_zone(
        arm_delay: ValueSpec,
        duration: ValueSpec,
        trigger_radius: ValueSpec,
        blast_radius: ValueSpec,
        damage: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::TrapZone {
            arm_delay,
            duration,
            trigger_radius,
            blast_radius,
            damage,
            school,
            root_seconds: ValueSpec::zero(),
            stun_seconds: ValueSpec::zero(),
            slow_pct: ValueSpec::zero(),
            max_traps: 3,
            reveals_enemies: false,
        }
    }

    pub(crate) const fn segment_barrier(
        radius_or_span: ValueSpec,
        duration: ValueSpec,
        arm_delay: ValueSpec,
        dps_or_hit_damage: ValueSpec,
        school: DamageKind,
    ) -> Self {
        Self::SegmentBarrier {
            radius_or_span,
            duration,
            arm_delay,
            dps_or_hit_damage,
            school,
            stun_seconds: ValueSpec::zero(),
            silence_seconds: ValueSpec::zero(),
            slow_pct: ValueSpec::zero(),
            max_stakes: 4,
            is_ring_arena: false,
        }
    }

    pub(crate) const fn stealth(duration: ValueSpec, speed_bonus: ValueSpec) -> Self {
        Self::StealthMode {
            pre_delay: ValueSpec::zero(),
            duration,
            speed_bonus,
            affect_allies: false,
            break_on_damage: true,
            break_on_attack: true,
            re_stealth_delay: 0.0,
        }
    }

    pub(crate) const fn mark(
        mark: MarkKind,
        on_self: bool,
        add_stacks: i8,
        max_stacks: u8,
        duration: f32,
    ) -> Self {
        Self::MarkStacks {
            mark,
            on_self,
            add_stacks,
            max_stacks,
            duration,
            consume_all: false,
            damage_per_stack: ValueSpec::zero(),
            heal_per_stack: ValueSpec::zero(),
            school: DamageKind::Crystal,
            mortal_wound_seconds: 0.0,
        }
    }

    pub(crate) const fn cleanse(
        cleanse_cc: bool,
        cc_immune_seconds: ValueSpec,
        untargetable_seconds: ValueSpec,
    ) -> Self {
        Self::CleanseImmune {
            cleanse_cc,
            cc_immune_seconds,
            untargetable_seconds,
        }
    }

    pub(crate) const fn form_swap(to_form: u8) -> Self {
        Self::FormSwap {
            to_form,
            empowers_next_attack: false,
            bonus_damage: ValueSpec::zero(),
            slow_pct: 0.0,
            slow_seconds: 0.0,
        }
    }

    pub(crate) const fn execute(
        threshold_instant_kill_pct: ValueSpec,
        missing_hp_pct: ValueSpec,
        school: DamageKind,
        nonhero_cap: f32,
    ) -> Self {
        Self::ExecuteDamage {
            threshold_instant_kill_pct,
            missing_hp_pct,
            school,
            nonhero_cap,
        }
    }

    pub(crate) const fn ammo_pool(
        slot: HeroSlot,
        max_charges: ValueSpec,
        reload_seconds: ValueSpec,
        grant_charges: i8,
        grant_resource: f32,
    ) -> Self {
        Self::AmmoPool {
            slot,
            max_charges,
            reload_seconds,
            grant_charges,
            grant_resource,
        }
    }

    pub(crate) const fn refresh_cd(
        slot: HeroSlot,
        reduce_pct: f32,
        reduce_flat_sec: f32,
        overdrive_only: bool,
    ) -> Self {
        Self::RefreshCooldown {
            slot,
            reduce_pct,
            reduce_flat_sec,
            overdrive_only,
        }
    }

    pub(crate) const fn open_recast(slot: HeroSlot, window_seconds: ValueSpec, stage: u8) -> Self {
        Self::OpenRecast {
            slot,
            window_seconds,
            stage,
        }
    }

    pub(crate) const fn with_minion_mult(mut self, mult: f32) -> Self {
        match &mut self {
            Self::SkillshotProjectile { minion_mult, .. }
            | Self::GroundAoE { minion_mult, .. }
            | Self::DelayedBlast { minion_mult, .. }
            | Self::ConeWave { minion_mult, .. }
            | Self::ChannelBeam { minion_mult, .. } => *minion_mult = mult,
            _ => {}
        }
        self
    }

    pub(crate) const fn with_mark(mut self, mark: MarkKind, stacks: u8, sec: f32) -> Self {
        match &mut self {
            Self::SkillshotProjectile { applies_mark, .. }
            | Self::GroundAoE { applies_mark, .. }
            | Self::DelayedBlast { applies_mark, .. }
            | Self::ConeWave { applies_mark, .. }
            | Self::DashBlink { applies_mark, .. } => *applies_mark = Some((mark, stacks, sec)),
            _ => {}
        }
        self
    }

    pub(crate) const fn with_route(mut self, select: strike::Route) -> Self {
        match &mut self {
            Self::TargetedStrike { route, .. } => *route = Some(select),
            _ => panic!("a targeted strike is required"),
        }
        self
    }

    pub(crate) const fn with_resets_attack(mut self) -> Self {
        match &mut self {
            Self::TargetedStrike {
                resets_attack_cd, ..
            }
            | Self::SelfBuff {
                resets_attack_cd, ..
            } => *resets_attack_cd = true,
            _ => {}
        }
        self
    }

    pub(crate) const fn with_bonus_if_marked_dmg(mut self, mark: MarkKind, dmg: ValueSpec) -> Self {
        if let Self::TargetedStrike {
            bonus_if_marked, ..
        } = &mut self
        {
            *bonus_if_marked = Some((mark, dmg));
        }
        self
    }

    pub(crate) const fn with_triggers_basic(mut self) -> Self {
        if let Self::TargetedStrike {
            triggers_basic_effects,
            ..
        } = &mut self
        {
            *triggers_basic_effects = true;
        }
        self
    }

    pub(crate) const fn with_piercing(mut self) -> Self {
        if let Self::SkillshotProjectile { piercing, .. } = &mut self {
            *piercing = true;
        }
        self
    }

    pub(crate) const fn with_return(mut self, repeat_mult: f32) -> Self {
        if let Self::SkillshotProjectile {
            return_to_caster,
            repeat_hit_mult,
            ..
        } = &mut self
        {
            *return_to_caster = true;
            *repeat_hit_mult = repeat_mult;
        }
        self
    }

    pub(crate) const fn with_repeat_mult(mut self, mult: f32) -> Self {
        if let Self::SkillshotProjectile {
            repeat_hit_mult, ..
        } = &mut self
        {
            *repeat_hit_mult = mult;
        }
        self
    }

    pub(crate) const fn with_splash(mut self, dmg: ValueSpec, radius: f32) -> Self {
        if let Self::SkillshotProjectile {
            splash_damage,
            splash_radius,
            ..
        } = &mut self
        {
            *splash_damage = Some(dmg);
            *splash_radius = radius;
        }
        self
    }

    pub(crate) const fn with_destroys_enemy_projectiles(mut self) -> Self {
        if let Self::SkillshotProjectile {
            destroys_enemy_projectiles,
            ..
        } = &mut self
        {
            *destroys_enemy_projectiles = true;
        }
        self
    }

    pub(crate) const fn with_resets_cast_cd_on_hit(mut self) -> Self {
        if let Self::SkillshotProjectile {
            resets_cast_cd_on_hit,
            ..
        } = &mut self
        {
            *resets_cast_cd_on_hit = true;
        }
        self
    }

    pub(crate) const fn with_hps(mut self, v: ValueSpec) -> Self {
        if let Self::GroundAoE { hps, .. } = &mut self {
            *hps = v;
        }
        self
    }

    pub(crate) const fn with_zone_kind(mut self, zk: ZoneKind) -> Self {
        if let Self::GroundAoE { zone_kind, .. } = &mut self {
            *zone_kind = zk;
        }
        self
    }

    pub(crate) const fn with_drifts(mut self) -> Self {
        if let Self::GroundAoE {
            drifts_toward_aim, ..
        } = &mut self
        {
            *drifts_toward_aim = true;
        }
        self
    }

    pub(crate) const fn with_end_blast(
        mut self,
        dmg: ValueSpec,
        root: ValueSpec,
        stun: ValueSpec,
    ) -> Self {
        if let Self::GroundAoE {
            end_damage,
            end_root_seconds,
            end_stun_seconds,
            ..
        } = &mut self
        {
            *end_damage = Some(dmg);
            *end_root_seconds = root;
            *end_stun_seconds = stun;
        }
        self
    }

    pub(crate) const fn with_end_cc(mut self, root: ValueSpec, stun: ValueSpec) -> Self {
        if let Self::GroundAoE {
            end_root_seconds,
            end_stun_seconds,
            ..
        } = &mut self
        {
            *end_root_seconds = root;
            *end_stun_seconds = stun;
        }
        self
    }

    pub(crate) const fn with_inner(mut self, inner_r: f32, mult: f32) -> Self {
        if let Self::DelayedBlast {
            inner_radius,
            outer_mult,
            ..
        } = &mut self
        {
            *inner_radius = inner_r;
            *outer_mult = mult;
        }
        self
    }

    pub(crate) const fn with_reveal(mut self, sec: f32) -> Self {
        match &mut self {
            Self::DelayedBlast { reveal_seconds, .. } | Self::ConeWave { reveal_seconds, .. } => {
                *reveal_seconds = sec;
            }
            Self::TrapZone {
                reveals_enemies, ..
            } => *reveals_enemies = sec > 0.0,
            _ => {}
        }
        self
    }

    pub(crate) const fn with_bonus_if_marked_mult(mut self, mark: MarkKind, mult: f32) -> Self {
        if let Self::DelayedBlast {
            bonus_if_marked, ..
        } = &mut self
        {
            *bonus_if_marked = Some((mark, mult));
        }
        self
    }

    pub(crate) const fn with_multi_bolts(mut self, bolts: u8, mult: f32) -> Self {
        if let Self::ConeWave {
            multi_bolts,
            extra_hit_mult,
            ..
        } = &mut self
        {
            *multi_bolts = bolts;
            *extra_hit_mult = mult;
        }
        self
    }

    pub(crate) const fn with_cc(
        mut self,
        stun: ValueSpec,
        root: ValueSpec,
        silence: ValueSpec,
    ) -> Self {
        match &mut self {
            Self::SkillshotProjectile {
                stun_seconds,
                root_seconds,
                silence_seconds,
                ..
            } => {
                *stun_seconds = stun;
                *root_seconds = root;
                *silence_seconds = silence;
            }
            Self::DelayedBlast {
                stun_seconds,
                root_seconds,
                sleep_seconds,
                ..
            } => {
                *stun_seconds = stun;
                *root_seconds = root;
                *sleep_seconds = silence;
            }
            Self::ConeWave {
                stun_seconds,
                fear_seconds,
                silence_seconds,
                ..
            } => {
                *stun_seconds = stun;
                *fear_seconds = root;
                *silence_seconds = silence;
            }
            Self::TrapZone {
                stun_seconds,
                root_seconds,
                ..
            } => {
                *stun_seconds = stun;
                *root_seconds = root;
            }
            Self::SegmentBarrier {
                stun_seconds,
                silence_seconds,
                ..
            } => {
                *stun_seconds = stun;
                *silence_seconds = silence;
            }
            Self::TargetedStrike { stun_seconds, .. } | Self::DashBlink { stun_seconds, .. } => {
                *stun_seconds = stun
            }
            _ => {}
        }
        self
    }

    pub(crate) const fn with_slow(mut self, pct: ValueSpec, sec: ValueSpec) -> Self {
        match &mut self {
            Self::TargetedStrike {
                slow_pct,
                slow_seconds,
                ..
            }
            | Self::SkillshotProjectile {
                slow_pct,
                slow_seconds,
                ..
            }
            | Self::DelayedBlast {
                slow_pct,
                slow_seconds,
                ..
            }
            | Self::ConeWave {
                slow_pct,
                slow_seconds,
                ..
            }
            | Self::DashBlink {
                slow_pct,
                slow_seconds,
                ..
            } => {
                *slow_pct = pct;
                *slow_seconds = sec;
            }
            Self::GroundAoE { slow_pct, .. }
            | Self::ChannelBeam { slow_pct, .. }
            | Self::TrapZone { slow_pct, .. }
            | Self::SegmentBarrier { slow_pct, .. } => *slow_pct = pct,
            _ => {}
        }
        self
    }

    pub(crate) const fn with_knockback(mut self, dist: f32) -> Self {
        match &mut self {
            Self::ConeWave { knockback_dist, .. } | Self::DashBlink { knockback_dist, .. } => {
                *knockback_dist = dist;
            }
            Self::SelfBuff {
                empowered_knockback,
                ..
            } => *empowered_knockback = dist,
            _ => {}
        }
        self
    }

    pub(crate) const fn with_invuln(mut self) -> Self {
        if let Self::DashBlink { invuln_during, .. } = &mut self {
            *invuln_during = true;
        }
        self
    }

    pub(crate) const fn with_unstoppable(mut self) -> Self {
        if let Self::DashBlink {
            unstoppable_during, ..
        } = &mut self
        {
            *unstoppable_during = true;
        }
        self
    }

    pub(crate) const fn with_backward(mut self) -> Self {
        if let Self::DashBlink { backward_hop, .. } = &mut self {
            *backward_hop = true;
        }
        self
    }

    pub(crate) const fn with_school(mut self, dmg_school: DamageKind) -> Self {
        if let Self::DashBlink { school, .. } = &mut self {
            *school = dmg_school;
        }
        self
    }

    pub(crate) const fn with_path(mut self, radius: f32, dmg: ValueSpec) -> Self {
        if let Self::DashBlink {
            path_radius,
            path_damage,
            ..
        } = &mut self
        {
            *path_radius = radius;
            *path_damage = dmg;
        }
        self
    }

    pub(crate) const fn with_arrival(mut self, radius: f32, dmg: ValueSpec) -> Self {
        if let Self::DashBlink {
            arrival_radius,
            arrival_damage,
            ..
        } = &mut self
        {
            *arrival_radius = radius;
            *arrival_damage = dmg;
        }
        self
    }

    pub(crate) const fn with_empowered(mut self, attacks: u8, bonus_dmg: ValueSpec) -> Self {
        if let Self::SelfBuff {
            empowered_attacks,
            empowered_bonus_damage,
            ..
        } = &mut self
        {
            *empowered_attacks = attacks;
            *empowered_bonus_damage = bonus_dmg;
        }
        self
    }

    pub(crate) const fn with_empowered_cc(
        mut self,
        stun: f32,
        slow_pct: f32,
        slow_sec: f32,
        kb: f32,
    ) -> Self {
        if let Self::SelfBuff {
            empowered_stun_seconds,
            empowered_slow_pct,
            empowered_slow_seconds,
            empowered_knockback,
            ..
        } = &mut self
        {
            *empowered_stun_seconds = stun;
            *empowered_slow_pct = slow_pct;
            *empowered_slow_seconds = slow_sec;
            *empowered_knockback = kb;
        }
        self
    }

    pub(crate) const fn with_target_only(mut self, include: bool) -> Self {
        if let Self::AllyHealBarrier {
            include_self,
            target_only,
            ..
        } = &mut self
        {
            *include_self = include;
            *target_only = true;
        }
        self
    }

    pub(crate) const fn with_hot(mut self, hps: ValueSpec, dur: ValueSpec) -> Self {
        if let Self::AllyHealBarrier {
            hot_per_sec,
            hot_duration,
            ..
        } = &mut self
        {
            *hot_per_sec = hps;
            *hot_duration = dur;
        }
        self
    }

    pub(crate) const fn with_fortified(mut self, amt: ValueSpec, dur: ValueSpec) -> Self {
        if let Self::AllyHealBarrier {
            fortified,
            fortified_duration,
            ..
        } = &mut self
        {
            *fortified = amt;
            *fortified_duration = dur;
        }
        self
    }

    pub(crate) const fn with_attack_buff(mut self, stacks: u8, bonus_dmg: ValueSpec) -> Self {
        if let Self::AllyHealBarrier {
            grants_attack_buff_stacks,
            grants_attack_bonus_dmg,
            ..
        } = &mut self
        {
            *grants_attack_buff_stacks = stacks;
            *grants_attack_bonus_dmg = bonus_dmg;
        }
        self
    }

    pub(crate) const fn with_beam_opts(
        mut self,
        lock: bool,
        stun: bool,
        global: bool,
        pierce: ValueSpec,
        structures: BeamStructureDamage,
    ) -> Self {
        if let Self::ChannelBeam {
            lock_caster,
            stun_target,
            global_all_heroes,
            shield_pierce,
            structure_damage,
            ..
        } = &mut self
        {
            *lock_caster = lock;
            *stun_target = stun;
            *global_all_heroes = global;
            *shield_pierce = pierce;
            *structure_damage = structures;
        }
        self
    }

    pub(crate) const fn with_max_traps(mut self, n: u8) -> Self {
        if let Self::TrapZone { max_traps, .. } = &mut self {
            *max_traps = n;
        }
        self
    }

    pub(crate) const fn with_barrier_opts(mut self, stakes: u8, ring: bool) -> Self {
        if let Self::SegmentBarrier {
            max_stakes,
            is_ring_arena,
            ..
        } = &mut self
        {
            *max_stakes = stakes;
            *is_ring_arena = ring;
        }
        self
    }

    pub(crate) const fn with_stealth_opts(
        mut self,
        pre: ValueSpec,
        allies: bool,
        break_dmg: bool,
        break_atk: bool,
        re_delay: f32,
    ) -> Self {
        if let Self::StealthMode {
            pre_delay,
            affect_allies,
            break_on_damage,
            break_on_attack,
            re_stealth_delay,
            ..
        } = &mut self
        {
            *pre_delay = pre;
            *affect_allies = allies;
            *break_on_damage = break_dmg;
            *break_on_attack = break_atk;
            *re_stealth_delay = re_delay;
        }
        self
    }

    pub(crate) const fn with_consume(
        mut self,
        dmg_per_stack: ValueSpec,
        heal_per_stack: ValueSpec,
        dmg_school: DamageKind,
        mortal_wound_sec: f32,
    ) -> Self {
        if let Self::MarkStacks {
            consume_all,
            damage_per_stack,
            heal_per_stack: heal_field,
            school,
            mortal_wound_seconds,
            ..
        } = &mut self
        {
            *consume_all = true;
            *damage_per_stack = dmg_per_stack;
            *heal_field = heal_per_stack;
            *school = dmg_school;
            *mortal_wound_seconds = mortal_wound_sec;
        }
        self
    }

    pub(crate) const fn with_form_empower(
        mut self,
        dmg: ValueSpec,
        slow: f32,
        slow_sec: f32,
    ) -> Self {
        if let Self::FormSwap {
            empowers_next_attack,
            bonus_damage,
            slow_pct,
            slow_seconds,
            ..
        } = &mut self
        {
            *empowers_next_attack = true;
            *bonus_damage = dmg;
            *slow_pct = slow;
            *slow_seconds = slow_sec;
        }
        self
    }

    pub(crate) const fn with_include_self(mut self, include: bool) -> Self {
        if let Self::AllyHealBarrier { include_self, .. } = &mut self {
            *include_self = include;
        }
        self
    }

    pub(crate) const fn with_self_cast_mult(mut self, m: f32) -> Self {
        if let Self::AllyHealBarrier { self_cast_mult, .. } = &mut self {
            *self_cast_mult = m;
        }
        self
    }
}

/// Validate a variant's extra target constraints during preview and again
/// at release. This hook cannot modify combat state or emit events.
pub(crate) type CheckTargetFn = fn(&crate::Room<'_>, usize, CastTarget) -> Result<(), &'static str>;

/// Runs exactly once for an accepted cast, before any release-time checks.
pub(crate) type AbilityStartFn = fn(&mut HeroKitContext<'_, '_>, crate::CastPreview);

/// Ability execution callback signature for custom per-hero mechanics.
/// A callback returning Err must do so before applying any gameplay effects.
/// Return `Ok(true)` if handled completely, or `Ok(false)` to also execute `spec.effects`.
pub(crate) type AbilityExecFn =
    fn(&mut HeroKitContext<'_, '_>, AbilitySlot, u8, CastTarget) -> Result<bool, &'static str>;

/// Periodic 20Hz perk callback signature.
pub(crate) type PerkTickFn = fn(&mut HeroKitContext<'_, '_>);

/// Called at arrival for a primary or split basic projectile, before
/// the weapon component. An extra component does not start a new attack.
pub(crate) type BeforeShotFn =
    fn(&HeroKitContext<'_, '_>, usize) -> Option<crate::combat::shot::Boost>;

/// Basic-attack perk callback: returns `(bonus_damage, bonus_school)`.
pub(crate) type PerkAttackFn =
    fn(&mut HeroKitContext<'_, '_>, usize, f32, bool) -> (f32, DamageSchool);

/// Ability cast perk callback.
pub(crate) type PerkCastFn = fn(&mut HeroKitContext<'_, '_>, AbilitySlot, u8, CastTarget);

/// Ability damage dealt perk callback.
pub(crate) type PerkAbilityHitFn = fn(&mut HeroKitContext<'_, '_>, usize, f32);

/// Incoming damage perk callback: returns incoming damage multiplier (`1.0` = unchanged).
pub(crate) type PerkDamagedFn =
    fn(&mut HeroKitContext<'_, '_>, Option<usize>, f32, DamageSchool) -> f32;

/// Kill / assist perk callback: `(victim_idx, is_killer, is_hero)`.
pub(crate) type PerkKillAssistFn = fn(&mut HeroKitContext<'_, '_>, usize, bool, bool);

/// Declarative spec for one ability or sub-ability variant.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AbilityKitSpec {
    pub ability_id: &'static str,
    pub targeting: CastTargeting,
    pub max_rank: u8,
    pub startup: ValueSpec,
    pub distance_delay: Option<&'static DistanceDelay>,
    pub range: ValueSpec,
    pub cooldown: ValueSpec,
    pub cost: ValueSpec,
    pub charges: ValueSpec,
    pub between_charges_cd: ValueSpec,
    pub gate: CastGate,
    pub castable_while_cc: bool,
    pub castable_during_movement: bool,
    pub effects: &'static [PrimitiveEffect],
    pub passive_bonus: Option<(BuffStatKind, ValueSpec)>,
    pub check_target: Option<CheckTargetFn>,
    pub on_start: Option<AbilityStartFn>,
    pub custom_exec: Option<AbilityExecFn>,
}

/// A flat startup plus a distance-dependent term. Both use the same
/// capped power snapshot, even if the caster changes equipment later.
#[derive(Debug)]
pub(crate) struct DistanceDelay {
    pub after: ValueSpec,
    pub per_meter: ValueSpec,
    pub power_cap: ValueSpec,
    pub movement_slow: ValueSpec,
}

#[allow(dead_code)]
impl AbilityKitSpec {
    pub(crate) const DEFAULT: Self = Self {
        ability_id: "",
        targeting: CastTargeting::Directional,
        max_rank: 5,
        startup: ValueSpec::zero(),
        distance_delay: None,
        range: ValueSpec::constant(6.0),
        cooldown: ValueSpec::constant(8.0),
        cost: ValueSpec::zero(),
        charges: ValueSpec::zero(),
        between_charges_cd: ValueSpec::zero(),
        gate: CastGate::None,
        castable_while_cc: false,
        castable_during_movement: false,
        effects: &[],
        passive_bonus: None,
        check_target: None,
        on_start: None,
        custom_exec: None,
    };

    /// Constructs a base ability slot wired directly to [`halcyon_data::ability_profiles`]
    /// for its canonical `ability_id`, `max_rank` (3 for `C`, 5 otherwise), and cooldown curve.
    pub(crate) const fn for_slot(
        template: EntityTemplate,
        slot: DataAbilitySlot,
        targeting: CastTargeting,
    ) -> Self {
        Self::for_form_slot(template, slot, 0, targeting)
    }

    /// Constructs a primary or alternate-form (`form = 1`) ability slot backed by shared metadata.
    pub(crate) const fn for_form_slot(
        template: EntityTemplate,
        slot: DataAbilitySlot,
        form: u8,
        targeting: CastTargeting,
    ) -> Self {
        let Some(prof) = hero_ability_profile_by_template(template) else {
            panic!("missing hero ability profile for template");
        };
        let wire = prof.slot(slot, form);
        Self {
            ability_id: wire.ability_id,
            targeting,
            max_rank: match slot {
                DataAbilitySlot::C => 3,
                DataAbilitySlot::A | DataAbilitySlot::B => 5,
            },
            cooldown: ValueSpec::var(wire.cooldown_var, wire.cooldowns),
            ..Self::DEFAULT
        }
    }

    /// Constructs a sub-ability / recast variant spec with a given `ability_id`.
    pub(crate) const fn sub(ability_id: &'static str, targeting: CastTargeting) -> Self {
        Self {
            ability_id,
            targeting,
            ..Self::DEFAULT
        }
    }

    pub(crate) const fn with_max_rank(mut self, max_rank: u8) -> Self {
        self.max_rank = max_rank;
        self
    }

    pub(crate) const fn with_cd(mut self, cooldown: ValueSpec) -> Self {
        self.cooldown = cooldown;
        self
    }

    pub(crate) const fn with_range(mut self, range: ValueSpec) -> Self {
        self.range = range;
        self
    }

    pub(crate) const fn with_cost(mut self, cost: ValueSpec) -> Self {
        self.cost = cost;
        self
    }

    pub(crate) const fn with_startup(mut self, startup: ValueSpec) -> Self {
        self.startup = startup;
        self
    }

    pub(crate) const fn with_distance_delay(mut self, delay: &'static DistanceDelay) -> Self {
        self.distance_delay = Some(delay);
        self.castable_during_movement = true;
        self
    }

    pub(crate) const fn with_charges(mut self, charges: ValueSpec, between: ValueSpec) -> Self {
        self.charges = charges;
        self.between_charges_cd = between;
        self
    }

    pub(crate) const fn with_gate(mut self, gate: CastGate) -> Self {
        self.gate = gate;
        self
    }

    pub(crate) const fn castable_while_cc(mut self) -> Self {
        self.castable_while_cc = true;
        self
    }

    pub(crate) const fn castable_during_movement(mut self) -> Self {
        self.castable_during_movement = true;
        self
    }

    pub(crate) const fn with_passive(mut self, stat: BuffStatKind, value: ValueSpec) -> Self {
        self.passive_bonus = Some((stat, value));
        self
    }

    pub(crate) const fn with_effects(mut self, effects: &'static [PrimitiveEffect]) -> Self {
        self.effects = effects;
        self
    }

    pub(crate) const fn with_target_check(mut self, check: CheckTargetFn) -> Self {
        self.check_target = Some(check);
        self
    }

    pub(crate) const fn with_start(mut self, start: AbilityStartFn) -> Self {
        self.on_start = Some(start);
        self
    }

    pub(crate) const fn with_exec(mut self, exec: AbilityExecFn) -> Self {
        self.custom_exec = Some(exec);
        self
    }

    /// A registration with only targeting, cost or an admission hook has
    /// no gameplay effect to commit.
    pub(crate) fn executable(&self) -> bool {
        !self.ability_id.is_empty() && (self.custom_exec.is_some() || !self.effects.is_empty())
    }
}

/// Alternate-form, recast, or chord ability variant bound to a `HeroSlot`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AbilityVariantSpec {
    pub slot: HeroSlot,
    pub spec: AbilityKitSpec,
}

/// Heroic Perk declarative attributes + optional runtime hooks.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeroicPerkSpec {
    pub id: &'static str,
    pub basic_attack_is_crystal: bool,
    pub basic_attack_damage_mult: f32,
    pub attack_speed_efficiency: f32,
    pub basic_cleave_radius: f32,
    pub basic_cleave_fraction: f32,
    pub unstoppable_cc_downgrade: bool,
    pub healing_received_mult_base: f32,
    pub healing_received_mult_per_level: f32,
    pub on_tick: Option<PerkTickFn>,
    pub before_shot: Option<BeforeShotFn>,
    pub on_basic_attack: Option<PerkAttackFn>,
    pub on_ability_cast: Option<PerkCastFn>,
    pub on_ability_damage: Option<PerkAbilityHitFn>,
    pub on_take_damage: Option<PerkDamagedFn>,
    pub on_kill_assist: Option<PerkKillAssistFn>,
}

#[allow(dead_code)]
impl HeroicPerkSpec {
    pub(crate) const DEFAULT: Self = Self {
        id: "",
        basic_attack_is_crystal: false,
        basic_attack_damage_mult: 1.0,
        attack_speed_efficiency: 1.0,
        basic_cleave_radius: 0.0,
        basic_cleave_fraction: 0.0,
        unstoppable_cc_downgrade: false,
        healing_received_mult_base: 1.0,
        healing_received_mult_per_level: 0.0,
        on_tick: None,
        before_shot: None,
        on_basic_attack: None,
        on_ability_cast: None,
        on_ability_damage: None,
        on_take_damage: None,
        on_kill_assist: None,
    };

    pub(crate) const fn new(id: &'static str) -> Self {
        Self {
            id,
            ..Self::DEFAULT
        }
    }

    pub(crate) const fn crystal_aa(mut self) -> Self {
        self.basic_attack_is_crystal = true;
        self
    }

    pub(crate) const fn on_tick(mut self, f: PerkTickFn) -> Self {
        self.on_tick = Some(f);
        self
    }

    pub(crate) const fn before_shot(mut self, f: BeforeShotFn) -> Self {
        self.before_shot = Some(f);
        self
    }

    pub(crate) const fn on_attack(mut self, f: PerkAttackFn) -> Self {
        self.on_basic_attack = Some(f);
        self
    }

    pub(crate) const fn on_cast(mut self, f: PerkCastFn) -> Self {
        self.on_ability_cast = Some(f);
        self
    }

    pub(crate) const fn on_ability_dmg(mut self, f: PerkAbilityHitFn) -> Self {
        self.on_ability_damage = Some(f);
        self
    }

    pub(crate) const fn on_damaged(mut self, f: PerkDamagedFn) -> Self {
        self.on_take_damage = Some(f);
        self
    }

    pub(crate) const fn on_kill(mut self, f: PerkKillAssistFn) -> Self {
        self.on_kill_assist = Some(f);
        self
    }

    pub(crate) const fn with_cleave(mut self, radius: f32, fraction: f32) -> Self {
        self.basic_cleave_radius = radius;
        self.basic_cleave_fraction = fraction;
        self
    }

    pub(crate) const fn with_aspd_eff(mut self, eff: f32) -> Self {
        self.attack_speed_efficiency = eff;
        self
    }

    pub(crate) const fn with_aa_mult(mut self, mult: f32) -> Self {
        self.basic_attack_damage_mult = mult;
        self
    }

    pub(crate) const fn unstoppable(mut self) -> Self {
        self.unstoppable_cc_downgrade = true;
        self
    }

    pub(crate) const fn with_heal_received(mut self, base: f32, per_level: f32) -> Self {
        self.healing_received_mult_base = base;
        self.healing_received_mult_per_level = per_level;
        self
    }
}

/// Complete static kit specification for a hero across all 61 `abilities.json` entries.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeroKitSpec {
    pub hero_id: &'static str,
    pub type_id: u16,
    pub resource: ResourceKind,
    pub resource_max: f32,
    pub resource_initial: f32,
    pub resource_regen_per_sec: f32,
    pub resource_energy_conversion: (f32, f32),
    pub ult_from_level_one: bool,
    pub ult_max_rank: u8,
    pub perk: HeroicPerkSpec,
    pub a: AbilityKitSpec,
    pub b: AbilityKitSpec,
    pub c: AbilityKitSpec,
    pub variants: &'static [AbilityVariantSpec],
}

#[allow(dead_code)]
impl HeroKitSpec {
    pub(crate) const DEFAULT: Self = Self {
        hero_id: "",
        type_id: 0,
        resource: ResourceKind::Energy,
        resource_max: 0.0,
        resource_initial: 0.0,
        resource_regen_per_sec: 0.0,
        resource_energy_conversion: (0.0, 0.0),
        ult_from_level_one: false,
        ult_max_rank: 3,
        perk: HeroicPerkSpec::DEFAULT,
        a: AbilityKitSpec::DEFAULT,
        b: AbilityKitSpec::DEFAULT,
        c: AbilityKitSpec::DEFAULT,
        variants: &[],
    };

    /// Constructs a [`HeroKitSpec`] deriving `hero_id` and `type_id` directly from
    /// [`halcyon_data::ability_profiles`] without duplicating identifiers.
    pub(crate) const fn new(
        template: EntityTemplate,
        perk: HeroicPerkSpec,
        a: AbilityKitSpec,
        b: AbilityKitSpec,
        c: AbilityKitSpec,
    ) -> Self {
        let Some(prof) = hero_ability_profile_by_template(template) else {
            panic!("missing hero ability profile for template");
        };
        Self {
            hero_id: prof.hero_id,
            type_id: prof.type_id(),
            perk,
            a,
            b,
            c,
            ..Self::DEFAULT
        }
    }

    pub(crate) const fn with_resource(
        mut self,
        resource: ResourceKind,
        max: f32,
        initial: f32,
        regen_per_sec: f32,
    ) -> Self {
        self.resource = resource;
        self.resource_max = max;
        self.resource_initial = initial;
        self.resource_regen_per_sec = regen_per_sec;
        self
    }

    pub(crate) const fn with_energy_conversion(mut self, base: f32, regen: f32) -> Self {
        self.resource_energy_conversion = (base, regen);
        self
    }

    pub(crate) const fn with_ult_from_lvl1(mut self) -> Self {
        self.ult_from_level_one = true;
        self
    }

    pub(crate) const fn with_ult_max_rank(mut self, ult_max_rank: u8) -> Self {
        self.ult_max_rank = ult_max_rank;
        self
    }

    pub(crate) const fn with_variants(mut self, variants: &'static [AbilityVariantSpec]) -> Self {
        self.variants = variants;
        self
    }

    pub(crate) fn variant(&'static self, slot: HeroSlot) -> Option<&'static AbilityKitSpec> {
        match slot {
            HeroSlot::A => Some(&self.a),
            HeroSlot::B => Some(&self.b),
            HeroSlot::C => Some(&self.c),
            _ => self
                .variants
                .iter()
                .find(|v| v.slot == slot)
                .map(|v| &v.spec),
        }
    }
}

/// Active timed mark instance stored in `HeroKitState::marks`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct MarkInstance {
    pub stacks: u8,
    pub until: u64,
    pub source_id: u32,
}

/// Timed stat buff stored in `HeroKitState::buffs`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct TimedBuff {
    pub stat: BuffStatKind,
    pub amount: f32,
    pub until: u64,
    /// A mark can own several stats and their single visible effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_mark: Option<u8>,
    /// A separate named grant presents this stat without owning its lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub represented_by: Option<crate::SimBuffKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decay_start: Option<u64>,
}

impl TimedBuff {
    #[inline]
    pub(crate) fn effective_amount(&self, tick: u64) -> f32 {
        if tick >= self.until {
            return 0.0;
        }
        if let Some(start) = self.decay_start.filter(|&start| self.until > start) {
            let span = (self.until - start) as f32;
            let rem = self.until.saturating_sub(tick) as f32;
            self.amount * (rem / span).clamp(0.0, 1.0)
        } else {
            self.amount
        }
    }
}

/// Hero effect that currently grants stealth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum StealthKind {
    TakaSmokeBomb,
    KestrelCamouflage,
    FlickerBrush,
    FlickerUltimate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct StealthSource {
    pub kind: StealthKind,
    pub actor: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveStealth {
    pub source: StealthSource,
    pub until: u64,
    pub speed_bonus: f32,
}

pub(crate) const MISTRAL_SPEED_PER_STACK: f32 = 0.4;

const MISTRAL_SPEED_STACK_CAP: usize = 3;

/// Ground effects dispatch on this tag. Keep the numeric snapshot format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[repr(u8)]
#[serde(into = "u8")]
pub(crate) enum ZoneKind {
    Generic = 0,
    CelesteStar = 1,
    FlickerBinding = 4,
    FlickerDust = 5,
    ChurnwalkerTorment = 6,
    CatherineStormguard = 9,
    LorelaiPool = 30,
    RonaRedMist = 41,
    SamuelDriftingDark = 42,
    SilvernailCaustic = 46,
    WarhawkGrenade = 54,
    WarhawkBarrage = 55,
    YatesOverwhelm = 56,
    Hero057Cloud = 57,
    PrototypeBlast = 58,
}

impl From<ZoneKind> for u8 {
    fn from(kind: ZoneKind) -> Self {
        kind as u8
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct RonaWhirlwindFortification {
    pub rank: u8,
    pub cooldown_seconds: Option<f32>,
    pub amount: f32,
    pub per_layer: f32,
    pub stacks: u32,
    pub next_layer_at: u64,
    pub tail_ticks: u64,
    pub expires_at: Option<u64>,
}

impl RonaWhirlwindFortification {
    pub(crate) fn expired(&self, tick: u64) -> bool {
        self.expires_at.is_some_and(|expires| tick >= expires)
    }
}

/// Fortress.cff0 v7 (Android) and v2 (Windows), variables +0xde28..+0xdef0.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) enum Packmates {
    Charging { ready_at: u64 },
    Active { until: u64 },
}

impl Packmates {
    pub(crate) const RADIUS: f32 = 4.;
    pub(crate) const CHARGE_TICKS: u64 = TICK_HZ;
    pub(crate) const EXPIRE_TICKS: u64 = 2 * TICK_HZ;
    pub(crate) const BONUS: f32 = 1.7;
}

/// Suri Strike travels independently of the missiles it has released.
/// Only unreleased rockets and the landing callback belong to the caster.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct SkyeStrike {
    pub start: u64,
    pub landing: Option<u64>,
    pub refund_seconds: f32,
    pub from: Position,
    pub destination: Position,
    pub remaining: u8,
    pub count: u8,
    pub flight_ticks: u64,
    pub radius: f32,
    pub damage: f32,
}

/// Successive components of a single impact batch use the same deficit.
/// An independently scheduled pulse can start another batch on the same tick.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct JuliasGiftSample {
    pub tick: u64,
    pub periodic: bool,
    pub missing: f32,
}

/// Sparse boxed state on `Entity::hero_kit` (`Option<Box<HeroKitState>>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct HeroKitState {
    /// Presentation only. Feint runs basic-attack items like Rose Offensive.
    #[serde(skip)]
    pub feint_contact: Option<(u64, u32)>,
    /// Several minions can be crossed in the same Rose Offensive step.
    #[serde(skip)]
    pub rose_contacts: Vec<(u64, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overclock: Option<crate::heroes::kits::alpha::Overclock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packmates: Option<Packmates>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reap_instance: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caine: Option<crate::CaineMagazine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caine_markers: Vec<crate::CaineMarker>,
    pub resource: f32,
    pub resource_initialized: bool,
    /// Next 10 Hz sample during Blood for Blood's cooldown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blood_for_blood_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub julias_gift: Option<JuliasGiftSample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bloodrage_decay_at: Option<u64>,
    pub form: u8,
    pub step_stage: [u8; 3],
    pub recast_until: [u64; 3],
    #[serde(default, skip_serializing_if = "is_zero_u64_3")]
    pub recast_ready_at: [u64; 3],
    pub recast_target: [u32; 3],
    /// CDR-adjusted ticks to start when Charge Shot or Super Punch closes.
    #[serde(
        default,
        rename = "ylva_cooldown",
        skip_serializing_if = "Option::is_none"
    )]
    pub charge_cooldown: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_cooldown: Option<crate::combat::casting::EffectCooldown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shimmer_strike: Option<crate::heroes::kits::shimmer_strike::ShimmerStrike>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skye_strike: Option<SkyeStrike>,
    pub charges: [u8; 3],
    pub charges_initialized: [bool; 3],
    pub charge_regen_at: [u64; 3],
    pub marks: BTreeMap<u8, MarkInstance>,
    pub buffs: Vec<TimedBuff>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mistral_stacks_until: Vec<u64>,
    pub fortified_health: f32,
    pub fortified_until: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fortified_by: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rona_whirlwind_fortification: Option<RonaWhirlwindFortification>,
    pub unstoppable_until: u64,
    /// Generic grants only. Shimmer Strike owns its attachment and its presentation.
    pub untargetable_until: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stealth_source: Option<StealthSource>,
    pub stealth_until: u64,
    pub stealth_grace_until: u64,
    pub stealth_speed: f32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub forced_move_lock_until: u64,
    pub fear_until: u64,
    pub fear_source: u32,
    pub sleep_until: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub sleep_source: u32,
    pub sleep_unwaking: bool,
    pub taunt_until: u64,
    pub taunt_target: u32,
    pub mortal_wound_until: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mortal_wound_source: Option<u32>,
    pub empowered_attacks: u8,
    pub empowered_until: u64,
    pub empowered_bonus_damage: f32,
    pub empowered_is_crystal: bool,
    pub empowered_stun_sec: f32,
    pub empowered_slow_pct: f32,
    pub empowered_slow_sec: f32,
    pub empowered_knockback: f32,
    pub talent: Option<ActiveTalentState>,
    pub last_damaged_tick: u64,
    pub last_attack_tick: u64,
    pub stationary_ticks: u16,
    pub lock_target_id: u32,
    pub lock_target_until: u64,
    pub musical_notes: [Option<MusicalNote>; 3],
    pub musical_note_count: u8,
    pub counters: [u32; 4],
    pub timers: [u64; 4],
    pub values: [f32; 4],
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_u64_3(v: &[u64; 3]) -> bool {
    *v == [0; 3]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum MusicalNote {
    Harmony,
    Discord,
}

impl HeroKitState {
    pub(crate) fn effective_untargetable_until(&self) -> u64 {
        use crate::heroes::kits::shimmer_strike::ShimmerStrike;

        match self.shimmer_strike {
            Some(ShimmerStrike::Attached { end, .. }) => self.untargetable_until.max(end),
            _ => self.untargetable_until,
        }
    }

    /// Removing a mark ends all of its contributions, including a curve
    /// bound to another hero. Unrelated equipment and spells keep running.
    pub(crate) fn retain_marks(&mut self, mut keep: impl FnMut(u8, &MarkInstance) -> bool) {
        let before = self.marks.len();
        self.marks.retain(|&mark, state| keep(mark, state));
        if before != self.marks.len() {
            self.buffs
                .retain(|b| b.owner_mark.is_none_or(|m| self.marks.contains_key(&m)));
        }
    }

    pub(crate) fn count_notes(&self, note: MusicalNote) -> usize {
        self.musical_notes
            .iter()
            .filter(|&&current| current == Some(note))
            .count()
    }

    /// True when no runtime state or talent differs from `Default::default()`, allowing pruning to `None`.
    pub(crate) fn is_inert_default(&self) -> bool {
        self.overclock.is_none()
            && self.caine.is_none()
            && self.caine_markers.is_empty()
            && self.shimmer_strike.is_none()
            && self.effect_cooldown.is_none()
            && !self.resource_initialized
            && self.blood_for_blood_at.is_none()
            && self.julias_gift.is_none()
            && self.resource == 0.0
            && self.bloodrage_decay_at.is_none()
            && self.form == 0
            && self.step_stage == [0; 3]
            && self.recast_until == [0; 3]
            && self.recast_ready_at == [0; 3]
            && self.recast_target == [0; 3]
            && self.charges == [0; 3]
            && self.charges_initialized == [false; 3]
            && self.charge_regen_at == [0; 3]
            && self.marks.is_empty()
            && self.buffs.is_empty()
            && self.mistral_stacks_until.is_empty()
            && self.fortified_health == 0.0
            && self.fortified_until == 0
            && self.fortified_by.is_none()
            && self.rona_whirlwind_fortification.is_none()
            && self.unstoppable_until == 0
            && self.untargetable_until == 0
            && self.stealth_source.is_none()
            && self.stealth_until == 0
            && self.stealth_grace_until == 0
            && self.stealth_speed == 0.0
            && self.forced_move_lock_until == 0
            && self.fear_until == 0
            && self.fear_source == 0
            && self.sleep_until == 0
            && self.sleep_source == 0
            && !self.sleep_unwaking
            && self.taunt_until == 0
            && self.taunt_target == 0
            && self.mortal_wound_until == 0
            && self.mortal_wound_source.is_none()
            && self.empowered_attacks == 0
            && self.empowered_until == 0
            && self.empowered_bonus_damage == 0.0
            && !self.empowered_is_crystal
            && self.empowered_stun_sec == 0.0
            && self.empowered_slow_pct == 0.0
            && self.empowered_slow_sec == 0.0
            && self.empowered_knockback == 0.0
            && self.talent.is_none()
            && self.last_damaged_tick == 0
            && self.last_attack_tick == 0
            && self.stationary_ticks == 0
            && self.lock_target_id == 0
            && self.lock_target_until == 0
            && self.musical_notes == [None; 3]
            && self.musical_note_count == 0
            && self.counters == [0; 4]
            && self.packmates.is_none()
            && self.timers == [0; 4]
            && self.values == [0.0; 4]
    }
}

/// Net aggregated bonuses on an `Entity` from `HeroKitState` + learned rank passives + talents.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KitStatBonus {
    pub move_speed_flat: f32,
    pub action_speed: f32,
    pub flat_decay: Option<crate::FlatSpeedDecay>,
    pub move_speed_pct: f32,
    pub attack_speed: f32,
    pub attack_recovery_speed: f32,
    pub armor_flat: f32,
    pub armor_pct: f32,
    pub shield_flat: f32,
    pub shield_pct: f32,
    pub weapon_flat: f32,
    pub weapon_pct: f32,
    pub crystal_flat: f32,
    pub crystal_pct: f32,
    pub lifesteal: f32,
    pub damage_reduction: f32,
    pub attack_range: f32,
    pub cooldown_accel: f32,
    pub crit_chance: f32,
    pub crit_damage: f32,
    pub damage_amp: f32,
    pub armor_pierce: f32,
    pub shield_pierce: f32,
    pub hp_regen_per_sec: f32,
    pub max_resource_bonus: f32,
}

/// Pending ability release queued on an `Entity` or scheduled via `KitEffect`.
#[allow(dead_code)]
#[derive(Clone, Debug, Serialize)]
pub(crate) struct KitPendingCast {
    pub slot: AbilitySlot,
    pub rank: u8,
    pub target: CastTarget,
    pub release: u64,
    pub sub_slot: u8,
}

/// Active multi-tick effect stored as sparse ECS `TimedSpell`.
#[derive(Component, Clone, Debug, Serialize)]
pub(crate) struct KitEffect {
    pub child: Option<ChildVisual>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projectile: Option<crate::ProjectileId>,
    pub owner_id: u32,
    pub team: u8,
    pub position: Position,
    pub goal: Position,
    pub kind: KitEffectKind,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct ChildVisual {
    /// Targetable children share the gameplay actor namespace with wards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<u32>,
    pub cast_origin: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motion_heading: Option<f32>,
    pub template: halcyon_data::CombatChildTemplate,
    pub visible_from: u64,
    pub until: u64,
}

/// Gameplay resolved when a kit's homing projectile reaches its target.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum HomingImpact {
    Strike {
        contact: strike::Strike,
        effect: crate::ImpactEffect,
        slow: Option<slows::AbilitySlow>,
    },
    VoxBolt {
        damage: f32,
        echo: bool,
    },
    VoxZoom {
        damage: f32,
        scale: f32,
    },
    VoxSonicZoom {
        damage: f32,
    },
    VoxResonance {
        damage: f32,
    },
    MagnusSecondaryMissile {
        damage: f32,
    },
    Brew(crate::heroes::kits::hellfire::Flight),
    RingoHellfire {
        interval: u64,
        impact: f32,
        burn: f32,
        radius: f32,
        duration: f32,
    },
    RingoSpikedBrew {
        damage: f32,
    },
    BasicBonus {
        damage: f32,
    },
    KineticChargedBlast {
        damage: f32,
    },
    SawMadCannon {
        damage: f32,
        radius: f32,
    },
    BaptisteSoul,
    VisualOnly,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) enum ProjectileImpact {
    PrimeDirective {
        launch_tick: u64,
    },
    AcesHigh {
        launch_tick: u64,
        crystal: f32,
        stun_seconds: f32,
    },
    #[default]
    Standard,
    CelesteSolarStar {
        launch_tick: u64,
        origin: Position,
        direction: [f32; 2],
        lane: i8,
    },
    IshtarBlade {
        actor: u32,
    },
    MaleneRibbon,
    MaleneTendril {
        fear: f32,
    },
    ViolaDiscord,
    MagnusMissile,
    MagnusBinding,
    MagnusAral {
        launch_tick: u64,
    },
    KarasWind {
        launch_tick: u64,
    },
    BaptisteBadMojo {
        launch_tick: u64,
    },
    VaryaSpear {
        aim: Position,
        chain_damage: f32,
        stun_seconds: f32,
    },
    SkaarfSpitfire {
        launch_tick: u64,
        origin: Position,
        flaming_sludge: bool,
    },
    SamuelBolt {
        heal: f32,
    },
    AnkaDagger,
    AnkaKnife {
        extra_hit: f32,
    },
    KineticPlasma {
        grant_stack: bool,
    },
    CaineTripleTap {
        aim: Position,
        /// Releasing this bullet completes the volley.
        last: bool,
    },
    CaineExecution {
        aim: Position,
        blast: f32,
        threshold: f32,
    },
    SilvernailBolt {
        wall_damage: f32,
        stun: f32,
        distance: f32,
    },
    KrulHellrazor {
        base_damage: f32,
        base_stun: f32,
        slow_magnitude: f32,
        slow_duration: f32,
        apply_stacks: u8,
        traveled: f32,
    },
    BaptisteShade {
        fear: f32,
        army: bool,
        direction: [f32; 2],
    },
    ChurnwalkerChain {
        dps_pct: f32,
        tether_range: f32,
    },
    YatesHook {
        pull_speed: f32,
        stun: f32,
    },
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct SkaarfPool {
    pub arrives: u64,
    pub next_tick: u64,
    pub end_tick: u64,
    pub burn_ticks: u64,
    pub burst: f32,
    pub dps: f32,
    pub slow: f32,
    pub burn_slow: f32,
    pub minion_mult: f32,
    pub burning: bool,
    pub last_flame: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum LanceLanding {
    Impale {
        rank: u8,
        damage: f32,
        root_ticks: u64,
    },
    CombatRoll {
        bonus: f32,
        window: f32,
        path_damage: Option<f32>,
    },
}

#[derive(Clone, Debug, Serialize)]
pub(crate) enum FixedDashKind {
    PrimeDirective,
    CoreCharge {
        rank: u8,
        target: u32,
    },
    Backstep,
    Amael(Box<crate::heroes::kits::amael::Sweep>),
    ArdanStrike {
        rank: u8,
        target: u32,
    },
    ArdanVanguard {
        rank: u8,
        target: u32,
    },
    ArcRecursion {
        rank: u8,
        phase: crate::ArcRecursionPhase,
    },
    OnceMore,
    ShimmerStrike,
    IntoTheFray {
        rank: u8,
    },
    Gauntlet {
        rank: u8,
    },
    Lance(LanceLanding),
    JumpJets {
        rank: u8,
    },
    Trampoline,
    // Keep the named skill at the same level in replay state digests.
    #[serde(untagged)]
    Strike(crate::heroes::kits::TargetedStrike),
}

/// Keep the damage integral and the pulse count independent of the server's
/// tick resolution. At 20 Hz six pulses per second need both 3- and 4-tick gaps.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct ChannelCadence {
    start: u64,
    count: u64,
    delivered: u64,
}

impl ChannelCadence {
    fn new(start: u64, count: u64) -> Self {
        Self {
            start,
            count: count.max(1),
            delivered: 0,
        }
    }

    fn pulse(&mut self, tick: u64, end: u64) -> Option<(u64, f32)> {
        let span = end.saturating_sub(self.start);
        let offset = |i: u64| i * span / self.count;
        let current = offset(self.delivered);
        if self.delivered >= self.count || tick < self.start + current + 1 {
            return None;
        }
        self.delivered += 1;
        let interval = offset(self.delivered) - current;
        Some((interval.max(1), span as f32 / (self.count * TICK_HZ) as f32))
    }
}

/// Behavior payload for `KitEffect`.
#[derive(Clone, Debug, Serialize)]
pub(crate) enum KitEffectKind {
    Alpha(crate::heroes::kits::alpha::Phase),
    AlphaExplosion(crate::heroes::native::reboot::Explosion),
    FixedDash(flight::Flight),
    RoseTrail {
        end_tick: u64,
        speed: f32,
    },
    Homing {
        target: u32,
        speed_per_tick: f32,
        impact: HomingImpact,
    },
    ScheduledProjectile {
        release_tick: u64,
        shot: Box<KitEffectKind>,
        definition: crate::ProjectileDefinition,
    },
    WarhawkAim {
        rank: u8,
        release_tick: u64,
        targets: Vec<Position>,
    },
    SkaarfGoop(SkaarfPool),
    CelesteBlast {
        release_tick: u64,
        radius: f32,
        damage: f32,
        blast: crate::heroes::native::celeste::Blast,
    },
    Gauntlet(crate::heroes::kits::gauntlet::Field),
    Bloodsong(crate::heroes::kits::glaive::Bloodsong),
    TwistedStroke {
        victim: u32,
        rank: u8,
        impact: u64,
    },
    LanceWallStun {
        victim: u32,
        impact: u64,
        stun_seconds: f32,
    },
    Valkyrie {
        rank: u8,
        impact_tick: u64,
    },
    RupturedGround {
        rank: u8,
        rupture: u64,
        end_tick: u64,
    },
    WarhawkWarning {
        impact_tick: u64,
    },
    ViolaDrowsy {
        target: u32,
        sleep_tick: u64,
        sleep_ticks: u64,
        slow: f32,
    },
    PetalSeed {
        rank: u8,
        sprout_tick: u64,
        armed_tick: u64,
        end_tick: u64,
    },
    LyraPortal {
        radius: f32,
        caster_transit: Option<u64>,
        initial_occupants: Vec<u32>,
        opens_at: u64,
        cooldown_ticks: u64,
        enemy_open_tick: u64,
        end_tick: u64,
        speed: f32,
        speed_duration: f32,
    },
    LorelaiWaterwall {
        target: u32,
        rank: u8,
        release_tick: u64,
    },
    VaryaChain {
        target: u32,
        charge_tick: u64,
        contact_tick: u64,
        lethal_center: Option<Position>,
    },
    VaryaStrike {
        target: u32,
        warning_tick: u64,
        impact_tick: u64,
        template: halcyon_data::CombatChildTemplate,
        radius: f32,
        damage: f32,
        repeat_mult: f32,
        minion_mult: f32,
    },
    MagnusOblivion {
        release_tick: u64,
        rank: u8,
    },
    VoxPulse {
        rank: u8,
        started: u64,
        until: u64,
        contacts: Vec<u32>,
    },
    VoxZoomFollowup {
        target: u32,
        rank: u8,
        due: u64,
    },
    VoxSonicZoomVolley {
        release_tick: u64,
        rank: u8,
    },
    Projectile {
        ability_slot: u8,
        rank: u8,
        speed_per_tick: f32,
        radius: f32,
        damage: f32,
        school: DamageSchool,
        piercing: bool,
        returning: bool,
        return_to_caster: bool,
        repeat_mult: f32,
        splash_damage: f32,
        splash_radius: f32,
        stun_ticks: u64,
        root_ticks: u64,
        silence_ticks: u64,
        slow_pct: f32,
        slow_ticks: u64,
        minion_mult: f32,
        resets_cd_on_hit: bool,
        applies_mark: Option<(u8, u8, u64)>,
        destroys_projectiles: bool,
        impact: ProjectileImpact,
        hit_actors: Vec<u32>,
    },
    KestrelGlimmerArrow {
        speed_per_tick: f32,
        radius: f32,
        impact_dmg: f32,
        splash_dmg: f32,
        splash_radius: f32,
        splash_distance: f32,
        arrows: u8,
        origin: Position,
        dir: [f32; 2],
    },
    PhinnHook {
        pull_duration: f32,
        speed_per_tick: f32,
        radius: f32,
        damage: f32,
        hit_actors: Vec<u32>,
    },
    DelayedBlast {
        ability_slot: u8,
        release_tick: u64,
        radius: f32,
        inner_radius: f32,
        damage: f32,
        outer_mult: f32,
        school: DamageSchool,
        stun_ticks: u64,
        root_ticks: u64,
        sleep_ticks: u64,
        sleep_unwaking: bool,
        slow_pct: f32,
        slow_ticks: u64,
        reveal_ticks: u64,
        bonus_mark: Option<(u8, f32)>,
        minion_mult: f32,
        applies_mark: Option<(u8, u8, u64)>,
    },
    GroundZone {
        ability_slot: u8,
        zone_kind: ZoneKind,
        radius: f32,
        ticks_interval: u64,
        next_tick: u64,
        end_tick: u64,
        tick_damage: f32,
        tick_heal: f32,
        school: DamageSchool,
        slow_pct: f32,
        ally_speed_bonus: f32,
        end_damage: f32,
        end_root_ticks: u64,
        end_stun_ticks: u64,
        drift_dx: f32,
        drift_dy: f32,
        follow_caster: bool,
        minion_mult: f32,
        applies_mark: Option<(u8, u8, u64)>,
    },
    TrapZone {
        ability_slot: u8,
        armed_at: u64,
        end_tick: u64,
        trigger_radius: f32,
        blast_radius: f32,
        damage: f32,
        school: DamageSchool,
        root_ticks: u64,
        stun_ticks: u64,
        slow_pct: f32,
        reveals: bool,
        detonate_on_caster_damage: bool,
    },
    YlvaDetonation {
        impact_tick: u64,
        end_tick: u64,
        radius: f32,
        damage: f32,
        root_ticks: u64,
    },
    SegmentBarrier {
        ability_slot: u8,
        armed_at: u64,
        end_tick: u64,
        end_pos: Position,
        radius: f32,
        is_ring_arena: bool,
        dps_or_hit_damage: f32,
        school: DamageSchool,
        stun_ticks: u64,
        silence_ticks: u64,
        slow_pct: f32,
        next_tick: u64,
        struck_recently: Vec<(u32, u64)>,
    },
    DashMotion {
        ability_slot: u8,
        start: Position,
        start_tick: u64,
        end_tick: u64,
        invuln: bool,
        unstoppable: bool,
        path_radius: f32,
        path_damage: f32,
        #[serde(skip_serializing_if = "Option::is_none")]
        rose_crystal: Option<f32>,
        arrival_radius: f32,
        arrival_damage: f32,
        school: DamageSchool,
        slow_pct: f32,
        slow_ticks: u64,
        stun_ticks: u64,
        knockback_dist: f32,
        applies_mark: Option<(u8, u8, u64)>,
        hit_actors: Vec<u32>,
        /// A later forced move owns the caster's position. The landing still runs.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        superseded: bool,
    },
    ChannelBeam {
        ability_slot: u8,
        target_id: u32,
        cadence: ChannelCadence,
        end_tick: u64,
        range: f32,
        width: f32,
        tick_damage: f32,
        tick_heal: f32,
        school: DamageSchool,
        lock_caster: bool,
        slow_pct: f32,
        stun_target: bool,
        global_all_heroes: bool,
        shield_pierce: f32,
        structure_mult: f32,
        minion_mult: f32,
    },
    SummonPet(summon::Active),
    SkyeVolley {
        shape: crate::SkyeVolleyShape,
        active_tick: u64,
        end_tick: u64,
        interval: u64,
        damage: f32,
        slow: f32,
        stun_ticks: u64,
    },
    BaptisteOrdained {
        target_id: u32,
        rank: u8,
        impact_tick: u64,
    },
    Tether {
        required_mark: Option<u8>,
        ability_slot: u8,
        target_id: u32,
        anchor_pos: Position,
        break_range: f32,
        dps_pct_hp: f32,
        break_damage: f32,
        break_stun_ticks: u64,
        anchor_follows_caster: bool,
        next_tick: u64,
        end_tick: u64,
    },
    Attachment {
        ability_slot: u8,
        host_id: u32,
        is_devour: bool,
        dps: f32,
        end_damage: f32,
        end_radius: f32,
        school: DamageSchool,
        next_tick: u64,
        end_tick: u64,
    },
    OverTime(over_time::OverTime),
}

#[allow(dead_code)]
impl KitEffectKind {
    pub(crate) fn with_impact(mut self, behavior: ProjectileImpact) -> Self {
        if let Self::Projectile { impact, .. } = &mut self {
            *impact = behavior;
        }
        self
    }

    pub(crate) fn projectile(
        ability_slot: u8,
        rank: u8,
        speed_per_tick: f32,
        radius: f32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self::Projectile {
            ability_slot,
            rank,
            speed_per_tick,
            radius,
            damage,
            school,
            piercing: false,
            returning: false,
            return_to_caster: false,
            repeat_mult: 1.0,
            splash_damage: 0.0,
            splash_radius: 0.0,
            stun_ticks: 0,
            root_ticks: 0,
            silence_ticks: 0,
            slow_pct: 0.0,
            slow_ticks: 0,
            minion_mult: 1.0,
            resets_cd_on_hit: false,
            applies_mark: None,
            destroys_projectiles: false,
            impact: ProjectileImpact::Standard,
            hit_actors: Vec::new(),
        }
    }

    pub(crate) fn delayed_blast(
        ability_slot: u8,
        release_tick: u64,
        radius: f32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self::DelayedBlast {
            ability_slot,
            release_tick,
            radius,
            inner_radius: 0.0,
            damage,
            outer_mult: 1.0,
            school,
            stun_ticks: 0,
            root_ticks: 0,
            sleep_ticks: 0,
            sleep_unwaking: false,
            slow_pct: 0.0,
            slow_ticks: 0,
            reveal_ticks: 0,
            bonus_mark: None,
            minion_mult: 1.0,
            applies_mark: None,
        }
    }

    pub(crate) fn ground_zone(
        ability_slot: u8,
        radius: f32,
        ticks_interval: u64,
        next_tick: u64,
        end_tick: u64,
        tick_damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self::GroundZone {
            ability_slot,
            zone_kind: ZoneKind::Generic,
            radius,
            ticks_interval,
            next_tick,
            end_tick,
            tick_damage,
            tick_heal: 0.0,
            school,
            slow_pct: 0.0,
            ally_speed_bonus: 0.0,
            end_damage: 0.0,
            end_root_ticks: 0,
            end_stun_ticks: 0,
            drift_dx: 0.0,
            drift_dy: 0.0,
            follow_caster: false,
            minion_mult: 1.0,
            applies_mark: None,
        }
    }

    pub(crate) fn trap_zone(
        ability_slot: u8,
        armed_at: u64,
        end_tick: u64,
        trigger_radius: f32,
        blast_radius: f32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self::TrapZone {
            ability_slot,
            armed_at,
            end_tick,
            trigger_radius,
            blast_radius,
            damage,
            school,
            root_ticks: 0,
            stun_ticks: 0,
            slow_pct: 0.0,
            reveals: false,
            detonate_on_caster_damage: false,
        }
    }

    pub(crate) fn segment_barrier(
        ability_slot: u8,
        end_pos: Position,
        radius: f32,
        dps_or_hit_damage: f32,
        school: DamageSchool,
        timing: (u64, u64, u64),
    ) -> Self {
        Self::SegmentBarrier {
            ability_slot,
            armed_at: timing.0,
            end_tick: timing.2,
            end_pos,
            radius,
            is_ring_arena: false,
            dps_or_hit_damage,
            school,
            stun_ticks: 0,
            silence_ticks: 0,
            slow_pct: 0.0,
            next_tick: timing.1,
            struck_recently: Vec::new(),
        }
    }

    pub(crate) fn attachment(
        ability_slot: u8,
        host_id: u32,
        dps: f32,
        end: (f32, f32),
        school: DamageSchool,
        timing: (u64, u64),
    ) -> Self {
        Self::Attachment {
            ability_slot,
            host_id,
            is_devour: false,
            dps,
            end_damage: end.0,
            end_radius: end.1,
            school,
            next_tick: timing.0,
            end_tick: timing.1,
        }
    }

    pub(crate) fn channel_beam(
        ability_slot: u8,
        target_id: u32,
        timing: (u64, u64, u64),
        geom: (f32, f32),
        tick_damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self::ChannelBeam {
            ability_slot,
            target_id,
            cadence: ChannelCadence::new(timing.1, (timing.2 - timing.1).div_ceil(timing.0.max(1))),
            end_tick: timing.2,
            range: geom.0,
            width: geom.1,
            tick_damage,
            tick_heal: 0.0,
            school,
            lock_caster: true,
            slow_pct: 0.0,
            stun_target: false,
            global_all_heroes: false,
            shield_pierce: 0.0,
            structure_mult: 1.0,
            minion_mult: 1.0,
        }
    }

    pub(crate) fn marked_tether(
        required_mark: u8,
        ability_slot: u8,
        target_id: u32,
        anchor_pos: Position,
        break_cfg: (f32, f32, u64),
        dps_pct_hp: f32,
        timing: (u64, u64),
    ) -> Self {
        Self::Tether {
            required_mark: Some(required_mark),
            ability_slot,
            target_id,
            anchor_pos,
            break_range: break_cfg.0,
            dps_pct_hp,
            break_damage: break_cfg.1,
            break_stun_ticks: break_cfg.2,
            anchor_follows_caster: false,
            next_tick: timing.0,
            end_tick: timing.1,
        }
    }

    pub(crate) fn with_piercing(mut self) -> Self {
        if let Self::Projectile { piercing, .. } = &mut self {
            *piercing = true;
        }
        self
    }

    pub(crate) fn with_return_to_caster(mut self, repeat: f32) -> Self {
        if let Self::Projectile {
            return_to_caster,
            repeat_mult,
            ..
        } = &mut self
        {
            *return_to_caster = true;
            *repeat_mult = repeat;
        }
        self
    }

    pub(crate) fn with_repeat_mult(mut self, repeat: f32) -> Self {
        if let Self::Projectile { repeat_mult, .. } = &mut self {
            *repeat_mult = repeat;
        }
        self
    }

    pub(crate) fn with_splash(mut self, dmg: f32, radius: f32) -> Self {
        if let Self::Projectile {
            splash_damage,
            splash_radius,
            ..
        } = &mut self
        {
            *splash_damage = dmg;
            *splash_radius = radius;
        }
        self
    }

    pub(crate) fn with_cc(mut self, stun: u64, root: u64, silence: u64) -> Self {
        match &mut self {
            Self::Projectile {
                stun_ticks,
                root_ticks,
                silence_ticks,
                ..
            } => {
                *stun_ticks = stun;
                *root_ticks = root;
                *silence_ticks = silence;
            }
            Self::DelayedBlast {
                stun_ticks,
                root_ticks,
                sleep_ticks,
                ..
            } => {
                *stun_ticks = stun;
                *root_ticks = root;
                *sleep_ticks = silence;
            }
            Self::TrapZone {
                stun_ticks,
                root_ticks,
                ..
            } => {
                *stun_ticks = stun;
                *root_ticks = root;
            }
            Self::SegmentBarrier {
                stun_ticks,
                silence_ticks,
                ..
            } => {
                *stun_ticks = stun;
                *silence_ticks = silence;
            }
            _ => {}
        }
        self
    }

    pub(crate) fn with_slow(mut self, pct: f32, ticks: u64) -> Self {
        match &mut self {
            Self::Projectile {
                slow_pct,
                slow_ticks,
                ..
            }
            | Self::DelayedBlast {
                slow_pct,
                slow_ticks,
                ..
            } => {
                *slow_pct = pct;
                *slow_ticks = ticks;
            }
            Self::GroundZone { slow_pct, .. }
            | Self::TrapZone { slow_pct, .. }
            | Self::SegmentBarrier { slow_pct, .. }
            | Self::ChannelBeam { slow_pct, .. } => *slow_pct = pct,
            _ => {}
        }
        self
    }

    pub(crate) fn with_minion_mult(mut self, mult: f32) -> Self {
        match &mut self {
            Self::Projectile { minion_mult, .. }
            | Self::DelayedBlast { minion_mult, .. }
            | Self::GroundZone { minion_mult, .. }
            | Self::ChannelBeam { minion_mult, .. } => *minion_mult = mult,
            _ => {}
        }
        self
    }

    pub(crate) fn with_mark(mut self, mark: u8, stacks: u8, ticks: u64) -> Self {
        match &mut self {
            Self::Projectile { applies_mark, .. }
            | Self::DelayedBlast { applies_mark, .. }
            | Self::GroundZone { applies_mark, .. } => *applies_mark = Some((mark, stacks, ticks)),
            _ => {}
        }
        self
    }

    pub(crate) fn with_resets_cd(mut self) -> Self {
        if let Self::Projectile {
            resets_cd_on_hit, ..
        } = &mut self
        {
            *resets_cd_on_hit = true;
        }
        self
    }

    pub(crate) fn with_destroys_projectiles(mut self) -> Self {
        if let Self::Projectile {
            destroys_projectiles,
            ..
        } = &mut self
        {
            *destroys_projectiles = true;
        }
        self
    }

    pub(crate) fn with_inner(mut self, inner_r: f32, outer_m: f32) -> Self {
        if let Self::DelayedBlast {
            inner_radius,
            outer_mult,
            ..
        } = &mut self
        {
            *inner_radius = inner_r;
            *outer_mult = outer_m;
        }
        self
    }

    pub(crate) fn with_reveal(mut self, ticks: u64) -> Self {
        match &mut self {
            Self::DelayedBlast { reveal_ticks, .. } => *reveal_ticks = ticks,
            Self::TrapZone { reveals, .. } => *reveals = ticks > 0,
            _ => {}
        }
        self
    }

    pub(crate) fn with_bonus_mark(mut self, mark: u8, mult: f32) -> Self {
        if let Self::DelayedBlast { bonus_mark, .. } = &mut self {
            *bonus_mark = Some((mark, mult));
        }
        self
    }

    pub(crate) fn with_sleep_unwaking(mut self) -> Self {
        if let Self::DelayedBlast { sleep_unwaking, .. } = &mut self {
            *sleep_unwaking = true;
        }
        self
    }

    pub(crate) fn with_zone_opts(
        mut self,
        zk: ZoneKind,
        heal: f32,
        ally_spd: f32,
        follow: bool,
        drift: (f32, f32),
    ) -> Self {
        if let Self::GroundZone {
            zone_kind,
            tick_heal,
            ally_speed_bonus,
            follow_caster,
            drift_dx,
            drift_dy,
            ..
        } = &mut self
        {
            *zone_kind = zk;
            *tick_heal = heal;
            *ally_speed_bonus = ally_spd;
            *follow_caster = follow;
            *drift_dx = drift.0;
            *drift_dy = drift.1;
        }
        self
    }

    pub(crate) fn with_zone_end(mut self, dmg: f32, root: u64, stun: u64) -> Self {
        if let Self::GroundZone {
            end_damage,
            end_root_ticks,
            end_stun_ticks,
            ..
        } = &mut self
        {
            *end_damage = dmg;
            *end_root_ticks = root;
            *end_stun_ticks = stun;
        }
        self
    }

    pub(crate) fn with_detonate_on_damage(mut self) -> Self {
        if let Self::TrapZone {
            detonate_on_caster_damage,
            ..
        } = &mut self
        {
            *detonate_on_caster_damage = true;
        }
        self
    }

    pub(crate) fn with_devour(mut self) -> Self {
        if let Self::Attachment { is_devour, .. } = &mut self {
            *is_devour = true;
        }
        self
    }

    pub(crate) fn with_anchor_follows(mut self) -> Self {
        if let Self::Tether {
            anchor_follows_caster,
            ..
        } = &mut self
        {
            *anchor_follows_caster = true;
        }
        self
    }

    pub(crate) fn with_beam_opts(
        mut self,
        heal: f32,
        lock: bool,
        stun: bool,
        global: bool,
        pierce: f32,
        struct_mult: f32,
    ) -> Self {
        if let Self::ChannelBeam {
            tick_heal,
            lock_caster,
            stun_target,
            global_all_heroes,
            shield_pierce,
            structure_mult,
            ..
        } = &mut self
        {
            *tick_heal = heal;
            *lock_caster = lock;
            *stun_target = stun;
            *global_all_heroes = global;
            *shield_pierce = pierce;
            *structure_mult = struct_mult;
        }
        self
    }
}

/// Convert ability index `0/1/2` back to `AbilitySlot`.
pub(crate) const fn slot_from_idx(idx: u8) -> AbilitySlot {
    match idx {
        0 => AbilitySlot::A,
        1 => AbilitySlot::B,
        _ => AbilitySlot::C,
    }
}

/// Convert `AbilitySlot` to array index `0..3`.
#[allow(dead_code)]
pub(crate) const fn slot_idx(slot: AbilitySlot) -> usize {
    match slot {
        AbilitySlot::A => 0,
        AbilitySlot::B => 1,
        AbilitySlot::C => 2,
    }
}

/// Convert seconds into deterministic 20Hz simulation ticks (`0` for `<= 0`).
pub(crate) fn seconds_to_ticks(sec: f32) -> u64 {
    if sec <= 0.0 {
        0
    } else {
        (sec * TICK_HZ as f32).round().max(1.0) as u64
    }
}

pub(super) fn clamp_map_pos(p: Position) -> Position {
    Position {
        x: p.x.clamp(-120.0, 120.0),
        y: p.y.clamp(-80.0, 80.0),
    }
}

pub(super) fn dir_between(from: Position, to: Position) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let d = dx.hypot(dy);
    if d <= 0.0001 {
        (1.0, 0.0)
    } else {
        (dx / d, dy / d)
    }
}

pub(super) fn point_to_segment_dist(p: Position, a: Position, b: Position) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-6 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = Position {
        x: a.x + abx * t,
        y: a.y + aby * t,
    };
    p.dist(proj)
}

pub(super) fn apply_stat_to_bonus(b: &mut KitStatBonus, stat: BuffStatKind, val: f32) {
    match stat {
        BuffStatKind::MoveSpeedFlat | BuffStatKind::RoseOffensiveSpeed => b.move_speed_flat += val,
        BuffStatKind::ActionSpeed => b.action_speed = b.action_speed.max(val),
        BuffStatKind::MoveSpeedPct => b.move_speed_pct += val,
        BuffStatKind::AttackSpeed => b.attack_speed += val,
        BuffStatKind::AttackRecoverySpeed => b.attack_recovery_speed += val,
        BuffStatKind::Armor => b.armor_flat += val,
        BuffStatKind::Shield => b.shield_flat += val,
        BuffStatKind::WeaponPowerFlat => b.weapon_flat += val,
        BuffStatKind::WeaponPowerPct => b.weapon_pct += val,
        BuffStatKind::CrystalPowerFlat => b.crystal_flat += val,
        BuffStatKind::CrystalPowerPct => b.crystal_pct += val,
        BuffStatKind::Lifesteal => b.lifesteal += val,
        BuffStatKind::DamageReduction | BuffStatKind::LanceGuard => b.damage_reduction += val,
        BuffStatKind::FortifiedHealth => {}
        BuffStatKind::AttackRange => b.attack_range += val,
        BuffStatKind::CooldownReduction => b.cooldown_accel += val,
        BuffStatKind::CritChance => b.crit_chance += val,
        BuffStatKind::DamageAmp => b.damage_amp += val,
    }
}
