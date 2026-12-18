//! Authoritative HeroKit ability wire projector (`halcyon-sim` events -> `halcyon-protocol`).
//!
//! Consumes authoritative simulation lifecycle events (`CastStarted`, `CastReleased`,
//! `CastCancelled`, `ProjectileSpawned`, `ProjectileEnded`, `ForcedMove`, `BuffApplied`,
//! `BuffUpdated`, `BuffRemoved`) without speculative damage/heal PFX, guessed dash endpoints,
//! or fake ground-AoE `0x0421` zones.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use halcyon_data::{
    AbilityForm, AbilitySlot as DataAbilitySlot, ChildEntityWireSpec, CombatChildTemplate,
    EntityTemplate, PfxArchetype, PfxRole, fnv1a_32_const, hero_slot_projectile_def_idx,
    lookup_hero_ability_slots_by_raw, resolve_slot_pfx,
};
use halcyon_protocol::{
    BuffChange, BuffDefinition, BuffMutation, BuffStack, CooldownMode, Message, ce::KnownQueue,
};
use halcyon_sim::{
    AbilitySlot, Actors, CastTarget, CombatEvent, Event, HeroAbilityEvent, Kind, LifecycleEvent,
    NativeItemStat, Position, ProjectileEnd, ProjectileId, ProjectileLaunchKind, SimBuffKind,
    StealthKind, TICK_HZ, World,
};

use crate::abilities::catalog::{self, CatalogSlotRole};
use crate::abilities::cooldowns::fnv1a_32;
use crate::replication::messages::wire_id;
use crate::replication::slots::tower_aggro::View;
use crate::transport::{Delivery, TeamBatch};
use crate::{Room, Seat};

pub(crate) mod afterburn;
pub(crate) mod alpha;
pub(in crate::abilities) mod arc_recursion;
pub(crate) mod baptiste;
pub(crate) mod bloodsong;
pub(crate) mod bulwark;
mod celeste;
mod chakram;
mod dash_projectile;
pub(in crate::abilities) mod field;
pub(crate) mod idris;
pub(crate) mod inara;
pub(crate) mod lance;
mod lorelai;
mod lyra;
pub(crate) mod packets;
pub(crate) mod point_flights;
pub(crate) mod profiles;
mod reveal;
pub(crate) mod ring;
pub(crate) mod scout_devices;
pub(crate) mod shimmer_strike;
pub(crate) mod skaarf;
pub(crate) mod skye;
mod skye_volley;
mod stealth;
#[cfg(test)]
mod tests;
pub(in crate::abilities) mod varya;

use profiles::{
    BuffKind, BuffTarget, BuffWireSpec, ProjectileKind, ProjectileWireSpec, SlotWireSpec,
    hero_wire_profile,
};

const ALL_SLOTS: [AbilitySlot; 3] = [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C];
const BARON_A_MUZZLE_ALT_HASH: u32 = fnv1a_32_const("Ability_A_Attack2");
const BARON_A_PROJ_DEF: u16 = 13;
const GLAIVE_A_PROJ_DEF: u16 = 21;
const KESTREL_A_PROJ_DEF: u16 = 52;
const PHINN_C_PROJ_DEF: u16 = 85;
/// Official `0x0419 PlayPfxAtLocation` server-whitelist hashes (`#76`/`#244`/`#251`/`#253`).
const EFFECT_GRACE_AA_IMPACT: u32 = 0x8a57_5b41;
const EFFECT_SILVERNAIL_B_WARNING: u32 = 0xcf2b_933a;
const EFFECT_SHIN_C2_CAST: u32 = 0xb0a0_2a4c;

const fn sim_slot_idx(slot: AbilitySlot) -> usize {
    match slot {
        AbilitySlot::A => 0,
        AbilitySlot::B => 1,
        AbilitySlot::C => 2,
    }
}

const fn data_slot(slot: AbilitySlot) -> DataAbilitySlot {
    match slot {
        AbilitySlot::A => DataAbilitySlot::A,
        AbilitySlot::B => DataAbilitySlot::B,
        AbilitySlot::C => DataAbilitySlot::C,
    }
}

pub(crate) fn seconds_to_ticks(sec: f32) -> u64 {
    ((sec.max(0.05)) * TICK_HZ as f32).round().max(1.0) as u64
}

fn sim_buff_expiry_tick(tick: u64, seconds: f32) -> Option<u64> {
    (seconds > 0.0).then(|| tick.saturating_add(seconds_to_ticks(seconds)))
}

/// Maps a simulation [`SimBuffKind`] to its verified CE 4.13.4 `*KindredBuffs*` wire definition.
#[must_use]
pub(crate) const fn sim_buff_to_wire(kind: SimBuffKind) -> Option<BuffDefinition> {
    Some(match kind {
        SimBuffKind::SpawnStageMatchStartSpeedBoost => {
            BuffDefinition::SpawnStageMatchStartSpeedBoost
        }
        SimBuffKind::SpawnStageRechargeAndSpeed => {
            BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost
        }
        SimBuffKind::TravelSpeed => BuffDefinition::FlatSpeedBoost,
        SimBuffKind::CrystalTreantOrb => BuffDefinition::JungleCrystalOrb5v5,
        SimBuffKind::WeaponTreantOrb => BuffDefinition::JungleWeaponOrb5v5,
        SimBuffKind::HealingFlask => BuffDefinition::ItemHealingFlask,
        SimBuffKind::SprintBootsEquipped => BuffDefinition::ItemSprintBoots,
        SimBuffKind::StormguardBannerEquipped => BuffDefinition::ItemStormguardBanner,
        SimBuffKind::StormcrownEquipped => BuffDefinition::ItemStormcrown,
        SimBuffKind::LanceStaminaPause => BuffDefinition::LanceStaminaPause,
        SimBuffKind::LanceGuard => BuffDefinition::LanceGuard,
        SimBuffKind::SprintBootsSprint => BuffDefinition::ItemSprintBootsSprint,
        SimBuffKind::BootsSprint => BuffDefinition::ItemTravelBootsSprint,
        SimBuffKind::JourneyBootsSprint => BuffDefinition::ItemJourneyBootsSprint,
        SimBuffKind::HalcyonChargersSprint => BuffDefinition::ItemHalcyonChargersSprint,
        SimBuffKind::WarTreadsSpeed => BuffDefinition::ItemWarTreadsSpeed,
        SimBuffKind::Stun => BuffDefinition::Stunned,
        SimBuffKind::Root => BuffDefinition::Rooted,
        SimBuffKind::Slow => BuffDefinition::Slow,
        SimBuffKind::Silence => BuffDefinition::Silence,
        SimBuffKind::Fear => BuffDefinition::Fear,
        SimBuffKind::Sleep => BuffDefinition::Sleep,
        SimBuffKind::Taunt => BuffDefinition::Taunt,
        SimBuffKind::MortalWound => BuffDefinition::MortalWound,
        SimBuffKind::Stealth => BuffDefinition::Stealth,
        SimBuffKind::Untargetable => BuffDefinition::Untargetable,
        SimBuffKind::Stasis => BuffDefinition::Stasis,
        SimBuffKind::Cleanse => BuffDefinition::Cleanse,
        SimBuffKind::Revealed => BuffDefinition::Revealed,
        SimBuffKind::GloballyVisible => BuffDefinition::GloballyVisible,
        SimBuffKind::AttackSpeedBoost => BuffDefinition::TalentBonusAttackSpeed,
        SimBuffKind::MoveSpeedBoost => BuffDefinition::FlatSpeedBoost,
        SimBuffKind::Barrier => BuffDefinition::ItemProtectorContractBarrier,
        SimBuffKind::FortifiedHealth => BuffDefinition::ItemSlumberingHuskFortifiedHealth,
        SimBuffKind::DamageReduction => BuffDefinition::TalentBonusDefense,
        SimBuffKind::EmpowerAttacks => BuffDefinition::ItemAftershockAttackBuff,
        SimBuffKind::StatBoost => BuffDefinition::TalentBonusDamageAttackSpeed,
        SimBuffKind::HealOverTime => BuffDefinition::BlitzRegeneration,
        SimBuffKind::Unstoppable => BuffDefinition::Cleanse,
        SimBuffKind::RecallChannel => BuffDefinition::Withdraw,
        SimBuffKind::SayocHouseKamuhaStack => BuffDefinition::TakaHeroicPerkKi,
        SimBuffKind::SayocKakuStealth => BuffDefinition::TakaSmokeBombInvisibility,
        SimBuffKind::SayocXRetributionBleed => BuffDefinition::TakaMortalWound,
        SimBuffKind::BaronJumpJetsHaste => BuffDefinition::BaronBQuickAttackAvailable,
        SimBuffKind::KestrelActiveCamo => BuffDefinition::KestrelStealth,
        SimBuffKind::KestrelAdrenaline => BuffDefinition::KestrelAdrenaline,
        SimBuffKind::SanfengCounterStance => BuffDefinition::SanfengAInCounterStance,
        SimBuffKind::GlaiveAfterburnEmpower => BuffDefinition::GlaiveAfterburnKnockbackWindUp,
        SimBuffKind::GlaiveBloodsongStack => BuffDefinition::GlaiveAbilityPerkBloodsong,
        SimBuffKind::PhinnPoliteCompanyFortify => BuffDefinition::PhinnPoliteCompanyFortifiedHealth,
        SimBuffKind::PhinnUnstoppable => BuffDefinition::PhinnPerkResistCc,
        SimBuffKind::VoxResonance => BuffDefinition::VoxResonance,
        SimBuffKind::RezaVolatileSpark => BuffDefinition::RezaVolatileSpark,
        SimBuffKind::BlackfeatherHeartthrob => BuffDefinition::BlackfeatherHeartThrob,
        SimBuffKind::BlackfeatherMoveSpeedAfterUlt => BuffDefinition::BlackfeatherMoveSpeedAfterUlt,
        SimBuffKind::SawSpinUp => BuffDefinition::SawHeroicPerkSpinUp,
        SimBuffKind::SawRoadieRun => BuffDefinition::SawRoadieRun,
        SimBuffKind::AnkaDaggerMark => BuffDefinition::AnkaADaggerMark,
        SimBuffKind::MihoExpose => BuffDefinition::MihoPerkExpose,
        SimBuffKind::MihoMaxStacks => BuffDefinition::MihoPerkMaxStacks,
        SimBuffKind::KrulSpectralSmiteDebuff => BuffDefinition::KrulSpectralSmiteDebuff,
        SimBuffKind::FortressPrey => BuffDefinition::FortressPrey,
        SimBuffKind::FortressBleeding => BuffDefinition::FortressBleeding,
        SimBuffKind::SkyeTargetLock => BuffDefinition::SkyeLockedOnTarget,
        SimBuffKind::YlvaCharging => BuffDefinition::YlvaACharging,
        SimBuffKind::YlvaChargeControl => BuffDefinition::YlvaAChargeControl,
        SimBuffKind::YlvaCharged => BuffDefinition::YlvaACharged,
        SimBuffKind::YlvaAdrenaline => BuffDefinition::YlvaBAdrenaline,
        SimBuffKind::KineticChargedPlasma => BuffDefinition::KineticChargedPlasma,
        SimBuffKind::InaraBanishMark => BuffDefinition::InaraBIsMarkedHero,
        SimBuffKind::InaraTreantMarked => BuffDefinition::InaraPMarkedTreant,
        SimBuffKind::CaineOutOfAmmo => BuffDefinition::CaineOutOfAmmo,
        SimBuffKind::MihoUnguarded => BuffDefinition::MihoPerkExposeCooldown,
        SimBuffKind::MagnusArcaneMark => BuffDefinition::MagnusPerkSpellMark,
        // Both live and reconnect need the previous hop, which the compact
        // generic snapshot cannot represent. Varya projects these below.
        SimBuffKind::VaryaChainBeamPrimary | SimBuffKind::VaryaChainBeamSecondary => return None,
        SimBuffKind::SkaarfBurn => BuffDefinition::SkaarfBurn,
        SimBuffKind::SamuelInDarkField => BuffDefinition::SamuelBStandingInDarkField,
        SimBuffKind::LorelaiInPool => BuffDefinition::LorelaiWaterSourceEmpowered,
        SimBuffKind::LyraSigilHeal => BuffDefinition::LyraSpiritFlameHeal,
        SimBuffKind::LyraPortalRecentlyUsed => BuffDefinition::LyraPortalRecentlyUsed,
        SimBuffKind::LyraPortalExitAnimOverride => BuffDefinition::LyraPortalExitAnimOverride,
        SimBuffKind::LyraPortalSpeedBoost => BuffDefinition::LyraPortalSpeedBoost,
        SimBuffKind::LyraSigilSpeedBoost => BuffDefinition::LyraSpiritFlameSpeedBoost,
        SimBuffKind::ViolaHarmonyNotes => BuffDefinition::ViolaHarmonyNotes,
        SimBuffKind::ViolaDiscordNotes => BuffDefinition::ViolaDiscordNotes,
        SimBuffKind::ViolaTempestaReady => BuffDefinition::ViolaGrantTempesta,
        SimBuffKind::ViolaBallataReady => BuffDefinition::ViolaGrantBallata,
        SimBuffKind::ViolaDissonanzaReady => BuffDefinition::ViolaGrantDissonanza,
        SimBuffKind::ViolaLullabyReady => BuffDefinition::ViolaGrantLullaby,
        SimBuffKind::KrulShadowsEmpowerMe => BuffDefinition::KrulShadowsEmpowerMe,
        SimBuffKind::AlphaCoreOverload => BuffDefinition::AlphaCoreOverloadStacksBuff,
        SimBuffKind::AlphaCoreOverloadCost => BuffDefinition::AlphaCoreOverloadStacksDebuff,
        SimBuffKind::OzoAcrobounceSpeed => BuffDefinition::OzoBounceSpeed,
        SimBuffKind::OzoBangarangRoll => BuffDefinition::OzoRolling,
        SimBuffKind::KenseiEmpowered => BuffDefinition::KenseiBEmpowered,
        SimBuffKind::GrumpjawEating => BuffDefinition::GrumpjawEating,
        SimBuffKind::GrumpjawEaten => BuffDefinition::GrumpjawEaten,
        SimBuffKind::BaptisteOrdainedTether => BuffDefinition::BaptisteBTetherTarget,
        SimBuffKind::TonyPerkBarrier => BuffDefinition::TonyPerkBarrier,
        SimBuffKind::TonyPerkBarrierControl => BuffDefinition::TonyPerkBarrierControl,
        SimBuffKind::TonyAChargedAttack1 => BuffDefinition::TonyAChargedAttack1,
        SimBuffKind::TonyAChargedAttack2 => BuffDefinition::TonyAChargedAttack2,
        SimBuffKind::TonyAChargedAttack3 => BuffDefinition::TonyAChargedAttack3,
        SimBuffKind::TonyASpeedBoostAndDamage => BuffDefinition::TonyASpeedBoostAndDamage,
        SimBuffKind::LeoPerkSpeed => BuffDefinition::LeoPerkSpeedBoost,
        SimBuffKind::LeoEmpowered => BuffDefinition::LeoCDashAndEmpower,
        SimBuffKind::CatherineStormguard => BuffDefinition::CatherineStormguard,
        SimBuffKind::ArdanVanguard => BuffDefinition::ArdanBarrier,
        SimBuffKind::ArdanVanguardSpeed => BuffDefinition::ArdanSpeedBoost,
        SimBuffKind::AdagioArcaneFire => BuffDefinition::AdagioArcaneFire,
        SimBuffKind::AdagioAgentOfWrath => BuffDefinition::AdagioAgentOfWrath,
        SimBuffKind::GraceHolyShield => BuffDefinition::GraceAGuardOmni,
        SimBuffKind::GraceChannelingUlt => BuffDefinition::GraceCSelfDuringChannel,
        SimBuffKind::ChurnwalkerChain => BuffDefinition::ChurnwalkerChainTether,
        SimBuffKind::YatesLandingBarrier => BuffDefinition::YatesCBarrier,
        SimBuffKind::SanfengCounterSuccess => BuffDefinition::SanfengASuccessfulCounter,
        SimBuffKind::RingoHellfireBurn => BuffDefinition::RingoHellfireBrewBurn,
        SimBuffKind::RonaSecondHitAvailable => BuffDefinition::RonaSecondHitAvailable,
        SimBuffKind::RonaAttackFasterAfterSecondB => BuffDefinition::RonaAttackFasterAfterSecondB,
    })
}

/// Delivery routing scope for frames emitted by [`collect_tick_frames`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetedDelivery {
    VisibleTo {
        source: u32,
        target: Option<u32>,
    },
    /// A group born and removed atomically (portal pair, shade wave)
    /// uses its first child as the witness for the entire group.
    DeclaredChild {
        slot: u8,
        actor: u32,
    },
    AllDeclared {
        actor: u32,
    },
    /// Same audience as AllDeclared. Keep the associated stat changes
    /// adjacent to this attack in each recipient's impact stream.
    AfterBasicHit {
        actor: u32,
        source: u32,
        target: u32,
    },
    PrivateSeat(usize),
    /// Recipients of one concrete flight, after removing replaced connections.
    ProjectileEnd {
        source: u32,
        target: Option<u32>,
        recipients: u16,
    },
    Observers {
        source: u32,
        target: Option<u32>,
    },
}

/// Causally staged ability wire frames returned by [`collect_tick_frames`] for single-flush delivery.
#[derive(Clone, Debug, Default)]
pub(crate) struct AbilityTickFrames {
    /// Emitted in `FrameFlush` Stage 3 (`0x0415`/`0x0416`, `0x040D`/`0x040E`/`0x040F`,
    /// child entity `0x03F2`, cast-start `0x043E`, `0x0428`, `0x0429`, `0x041A`).
    pub(crate) cast_and_launch: Vec<(TargetedDelivery, Vec<Message>)>,
    /// Emitted in `FrameFlush` Stage 4/5 (`0x0410` single detonation, `0x043C` cancel,
    /// `0x0441`/`0x0443` buff updates, `0x0445`/`0x0446` buff removals, `0x0423` zone teardown).
    pub(crate) impact_and_cleanup: Vec<(TargetedDelivery, Vec<Message>)>,
    observer_launches: Vec<PendingProjectileFire>,
    observer_beams: Vec<varya::Pulse>,
    rise_hits: Vec<reveal::Hit>,
    shimmer: Vec<shimmer_strike::Placement>,
    chakram_hits: Vec<chakram::Contact>,
    dash_starts: Vec<dash_projectile::Start>,
}

impl AbilityTickFrames {
    /// Projects view-dependent projectile fire frames (`0x040D`/`0x040E`/`0x040F`) for an observer
    /// scene view using its own slot table.
    #[allow(dead_code)]
    pub(crate) fn project_observer_launches(&self, view: &View) -> Vec<Message> {
        self.observer_launches
            .iter()
            .flat_map(|launch| launch.for_view(view))
            .chain(
                self.observer_beams
                    .iter()
                    .filter(|pulse| pulse.visible(|id| view.knows(id)))
                    .flat_map(|pulse| pulse.launch()),
            )
            .collect()
    }
}

// The shooter and target can leave vision or die before impact. Hand
// 0410 back to exactly the connections that received the launch. A new
// connection for the same seat has no matching projectile in its scene.
#[derive(Clone, Debug, Default)]
struct ProjectileAudience(Vec<(usize, u64)>);

impl ProjectileAudience {
    fn finish(
        self,
        seats: &[Seat],
        frames: &mut AbilityTickFrames,
        source: u32,
        target: Option<u32>,
        message: Message,
    ) {
        let mut recipients = 0;
        for (index, generation) in self.0 {
            if seats
                .get(index)
                .and_then(Seat::gameplay_peer)
                .is_some_and(|peer| peer.generation == generation)
            {
                recipients |= 1u16 << index;
            }
        }
        frames.impact_and_cleanup.push((
            TargetedDelivery::ProjectileEnd {
                source,
                target,
                recipients,
            },
            vec![message],
        ));
    }
}

#[derive(Clone, Debug)]
struct ActiveWireProjectile {
    audience: ProjectileAudience,
    wire_id: u32,
    origin: Position,
    finish: ProjectileFinish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectileFinish {
    Standard,
    Afterburn,
    Returning,
    Spitfire,
}

#[derive(Clone, Debug)]
struct ActiveUntrackedProjectile {
    audience: ProjectileAudience,
    wire_id: u32,
    caster_id: u32,
    origin: Position,
    dir: (f32, f32),
    range: f32,
    end_tick: u64,
    returning: bool,
}

#[derive(Clone, Debug)]
struct ActiveReconnectChild {
    ring: Option<ring::Ring>,
    stage: field::Stage,
    timed: Vec<field::Timed>,
    simulation_id: Option<u64>,
    armed_at: Option<u64>,
    template: CombatChildTemplate,
    actor_id: u32,
    owner_id: u32,
    owner: packets::ChildOwner,
    slot: u8,
    team: u8,
    pos: Position,
    dir: (f32, f32),
    primary_buff: Option<(u16, u32)>,
    secondary_buff: Option<(u16, u32)>,
    sigil_recast: Option<u32>,
    visibility: Option<field::Visibility>,
    expires_tick: u64,
}

impl ActiveReconnectChild {
    fn orbiting(&self) -> bool {
        self.ring.is_some_and(|r| r.orbiting)
    }

    fn declaration(&self, world: &World, out: &mut Vec<Message>) {
        let tick = world.tick;
        let c = self;
        out.push(packets::spawn_child_entity(
            c.template,
            c.actor_id,
            c.owner,
            c.slot,
            c.team,
            child_position(world, c.template, c.pos),
            c.dir,
        ));
        let rem = ((c.expires_tick - tick) as f32 / TICK_HZ as f32).max(0.05);
        for (buff_def, inst) in [c.primary_buff, c.secondary_buff].into_iter().flatten() {
            let rem = child_buff_duration(buff_def, rem, c.armed_at, tick);
            if let Some(m) = packets::apply_buff_raw(c.actor_id, c.owner.wire, inst, buff_def, rem)
            {
                out.push(m);
            }
        }
        out.extend(
            c.timed
                .iter()
                .filter_map(|timed| timed.message(c.actor_id, tick)),
        );
        if let Some(ring) = c.ring {
            if ring.orbiting {
                bulwark::start(c, world, out);
            }
            out.extend(ring.create(c));
        }
        if let Some(instance) = c.sigil_recast {
            out.extend(lyra::detonate_available(c.owner.wire, instance));
        }
        if c.template == CombatChildTemplate::LyraSigil {
            out.push(lyra::sigil_remaining(c.actor_id, rem));
        }
        if let Some(masks) = c.visibility {
            masks.show(c.actor_id, None, out);
        }
    }

    fn delivery(&self) -> TargetedDelivery {
        TargetedDelivery::DeclaredChild {
            slot: self.slot,
            actor: self.actor_id,
        }
    }
}

/// Returns `true` for vision/reveal buffs whose simulation timers refresh continuously while
/// an actor stays in sight; these must not emit per-tick `0x0441 ModifyBuffDuration` floods.
const fn is_vision_reveal_buff(def: BuffDefinition) -> bool {
    matches!(
        def,
        BuffDefinition::Revealed
            | BuffDefinition::RevealToBestowersTeam
            | BuffDefinition::RevealToBestowersTeamTrueSight
            | BuffDefinition::RevealedThroughBrushAndWalls
            | BuffDefinition::GloballyVisible
            | BuffDefinition::GloballyVisibleTrueSight
            | BuffDefinition::GloballyVisibleTrueSight5v5Boss
            | BuffDefinition::ShowGloballyVisible
            | BuffDefinition::BlitzGloballyVisible
    )
}

/// Official CE 4.13.4 empowered basic-attack `0x041A OverrideAbility` mappings.
///
/// Every entry is verified against Layer A official captures or OBB CFF0 hero ability tables
/// (`ba_start = active_count + 4`). Heroes confirmed to have NO standalone AA override slot
/// (`Grace`, `Kestrel`, `Celeste`, `Ishtar`, `Leo`, `Sayoc`, `Yates`, `Ylva`) intentionally
/// return `None` and must never emit `0x041A` for basic attacks.
const fn empowered_aa_override(def: BuffDefinition) -> Option<[(u32, u32); 3]> {
    match def {
        // Observed directly in official captures
        BuffDefinition::BaronBQuickAttackAvailable | BuffDefinition::GwenPerkReady => {
            Some([(8, 0), (9, 0), (10, 0)])
        }
        BuffDefinition::RingoDoubleDownCritNext => Some([(8, 3), (9, 3), (10, 3)]),
        BuffDefinition::SawRoadieRun => Some([(9, 0), (10, 0), (11, 0)]),
        BuffDefinition::GlaiveAfterburnKnockbackWindUp => Some([(9, 1), (10, 1), (11, 1)]),
        BuffDefinition::TonyAChargedAttack1 => Some([(10, 1), (11, 1), (12, 1)]),
        BuffDefinition::TonyAChargedAttack2 => Some([(10, 2), (11, 2), (12, 2)]),
        BuffDefinition::TonyAChargedAttack3 | BuffDefinition::RonaSecondHitAvailable => {
            Some([(10, 3), (11, 3), (12, 3)])
        }
        // OBB CFF0-verified empowered AA override slots
        BuffDefinition::CatherineMercilessPursuitStun
        | BuffDefinition::SamuelEmpoweredAttackAvailable => Some([(9, 0), (10, 0), (11, 0)]),
        BuffDefinition::GrumpjawBFrenzy => Some([(10, 0), (11, 0), (12, 0)]),
        BuffDefinition::KoshkaTwirlEmpoweredAttacks => Some([(9, 3), (10, 3), (11, 3)]),
        BuffDefinition::LanceEmpoweredAutoattackAvailable | BuffDefinition::RezaCNetherform => {
            Some([(8, 3), (9, 3), (10, 3)])
        }
        BuffDefinition::AnkaPerkReady => Some([(9, 4), (10, 4), (11, 4)]),
        BuffDefinition::WarhawkEnhancedBasicAttack => Some([(11, 4), (12, 4), (13, 4)]),
        BuffDefinition::BaptistePerkEmpowered => Some([(10, 3), (11, 4), (12, 5)]),
        BuffDefinition::MaleneLightEmpAttack => Some([(15, 6), (16, 6), (17, 6)]),
        BuffDefinition::MaleneDarkEmpAttack => Some([(15, 7), (16, 7), (17, 7)]),
        _ => None,
    }
}

/// Returns `true` when `selector` is an OBB CFF0-verified empowered basic-attack `0x041A`
/// replacement slot for `type_id` (used to validate `0x0415` on empowered AA consume ticks).
#[cfg(test)]
pub(super) fn is_empowered_aa_override_selector(type_id: u16, selector: u8) -> bool {
    use EntityTemplate as Hero;
    let Some(hero) = Hero::from_raw(type_id) else {
        return false;
    };
    matches!(
        (hero, selector),
        (
            Hero::Baron | Hero::Gwen | Hero::Catherine | Hero::Grumpjaw | Hero::Samuel | Hero::Saw,
            0
        ) | (Hero::Glaive, 1)
            | (Hero::Tony, 1..=3)
            | (
                Hero::Ringo | Hero::Rona | Hero::Koshka | Hero::Lance | Hero::Reza | Hero::Magnus,
                3
            )
            | (Hero::Anka | Hero::Warhawk, 4)
            | (Hero::Baptiste, 3..=5)
            | (Hero::Malene, 6 | 7)
    )
}

/// Returns `true` when `selector` is any OBB CFF0-verified empowered basic-attack `0x041A`
/// replacement slot emitted via `0x0415 PlayTargetAbility`.
pub(super) const fn is_any_empowered_aa_override_selector(selector: u8) -> bool {
    matches!(selector, 0..=9)
}

#[derive(Clone, Debug)]
struct ActiveSimBuffWire {
    target_wire: u32,
    source_wire: u32,
    wire_instance: u32,
    definition: BuffDefinition,
    baron_slow_amount: Option<f32>,
    initial_seconds: f32,
    // Reconnect uses simulation updates even when live duration packets are throttled.
    expires_tick: Option<u64>,
    last_sent_remaining: f32,
    last_sent_tick: u64,
    last_sent_stacks: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IdrisPathWireState {
    wp_unlocked: bool,
    cp_unlocked: bool,
    path_buff: Option<(BuffDefinition, u32)>,
}

#[derive(Clone, Copy, Debug)]
struct EmpoweredAaOverride {
    actor_wire: u32,
    pairs: [(u32, u32); 3],
    // Tony also replaces the other two punches with the currently available one.
    punch_keys: &'static [u32],
    afterburn: bool,
    // HeroAbility events (Double Down) have no corresponding CombatEvent::BuffApplied.
    standalone_buff: Option<BuffDefinition>,
}

fn attack_range_change(actor: u32, delta: f32) -> Message {
    const ATTACK_RANGE_INDEX: u8 = 16;
    const ADDITIVE_LAYER: u8 = 1;
    halcyon_protocol::AttributeChange {
        actor,
        source: u32::MAX,
        value: delta,
        index: ATTACK_RANGE_INDEX,
        layer: ADDITIVE_LAYER,
        set_mode: 0,
    }
    .message()
}

impl EmpoweredAaOverride {
    const fn uniform(actor_wire: u32, keys: [u32; 3], replacement: u32) -> Self {
        Self {
            actor_wire,
            punch_keys: &[],
            afterburn: false,
            standalone_buff: None,
            pairs: [
                (keys[0], replacement),
                (keys[1], replacement),
                (keys[2], replacement),
            ],
        }
    }

    const fn mapped(actor_wire: u32, pairs: [(u32, u32); 3]) -> Self {
        Self {
            actor_wire,
            punch_keys: &[],
            afterburn: false,
            pairs,
            standalone_buff: None,
        }
    }

    const fn primary_replacement(self) -> u32 {
        self.pairs[0].1
    }

    fn emit_apply(self, batch: &mut Vec<Message>) {
        if self.afterburn {
            batch.push(attack_range_change(
                self.actor_wire,
                halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS,
            ));
        }
        let punch = self.primary_replacement();
        for &key in self.punch_keys {
            if key != punch {
                batch.push(packets::override_ability(self.actor_wire, key, punch, 0));
            }
        }
        for (key, replacement) in self.pairs {
            batch.push(packets::override_ability(
                self.actor_wire,
                key,
                replacement,
                0,
            ));
        }
        if !self.punch_keys.is_empty() {
            batch.push(attack_range_change(
                self.actor_wire,
                halcyon_data::ability_profiles::TONY_JAWBREAKER_RANGE_BONUS,
            ));
        }
    }

    fn emit_clear(self, batch: &mut Vec<Message>) {
        if self.afterburn {
            batch.push(attack_range_change(
                self.actor_wire,
                -halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS,
            ));
        }
        for &key in self.punch_keys {
            batch.push(packets::clear_override(self.actor_wire, key));
        }
        let mut cleared_replacements = [u32::MAX; 3];
        let mut cleared_count = 0usize;
        for (_, replacement) in self.pairs {
            if !self.punch_keys.contains(&replacement)
                && !cleared_replacements[..cleared_count].contains(&replacement)
            {
                cleared_replacements[cleared_count] = replacement;
                cleared_count += 1;
                batch.push(packets::clear_override(self.actor_wire, replacement));
            }
        }
        for (key, _) in self.pairs {
            batch.push(packets::clear_override(self.actor_wire, key));
        }
        if !self.punch_keys.is_empty() {
            batch.push(attack_range_change(
                self.actor_wire,
                -halcyon_data::ability_profiles::TONY_JAWBREAKER_RANGE_BONUS,
            ));
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveLegacyBuff {
    target_id: u32,
    target_wire: u32,
    instance: Option<u32>,
    expires_tick: u64,
    stat_undo: Option<(u32, NativeItemStat, f32)>,
}

#[derive(Clone, Debug)]
struct ActiveRecast {
    caster_id: u32,
    caster_wire: u32,
    slot: AbilitySlot,
    primary_selector: u8,
    override_selector: u8,
    ability_id: &'static str,
    cd_seconds: f32,
    cd_on_recast: bool,
    expires_tick: u64,
}

impl ActiveRecast {
    /// CE ARAL 01/02/03/06/09 plays these follow-ups directly (0415/0416).
    /// The cast window is still needed for selection, timing and cooldowns.
    /// Rona's separate 10/11/12 -> 3 attack override is owned by her buff.
    fn uses_primary_override(&self) -> bool {
        !matches!(
            self.ability_id,
            "Ability__Rona__B"
                | "Ability__Amael__A"
                | "Ability__Ylva__A"
                | "Ability__Inara__C"
                | "Ability__Lyra__A"
                | "Ability__Idris__C"
                | "Ability__Varya__B"
        )
    }

    fn open_message(&self) -> Option<Message> {
        self.uses_primary_override().then(|| {
            packets::override_ability(
                self.caster_wire,
                u32::from(self.primary_selector),
                u32::from(self.override_selector),
                0,
            )
        })
    }

    fn clear_message(&self) -> Option<Message> {
        self.uses_primary_override()
            .then(|| packets::clear_override(self.caster_wire, u32::from(self.primary_selector)))
    }
}

/// CE ARAL-01, actor 1501. The scan hit and actual explosion have separate plays.
#[repr(u8)]
pub(in crate::abilities) enum AlphaAction {
    Dash = 3,
    SelfDestruct = 4,
}

/// CE ARAL 08 Sonic Zoom sub-actions. These are plays, never learnable slots.
#[repr(u8)]
enum SonicZoomAction {
    Dash = 3,
    DashWithTarget = 4,
    Volley = 5,
}

/// ARAL 01 Shroudstep, ARAL 08 Sonic Zoom and Solo Rise Vanguard play before 0403.
/// Reorder only the caster's own messages when both records are present.
pub(crate) fn order_dash_plays(world: &World, batch: &mut [Message]) {
    use halcyon_protocol::{ForcedMoveMode, Opcode, PlayPointAbilityBody, PlayTargetAbilityBody};

    for i in (0..batch.len()).rev() {
        let Some(motion) = batch[i].forced_move() else {
            continue;
        };
        if motion.mode != ForcedMoveMode::Dash {
            continue;
        }
        let Some(actor) = motion
            .actor
            .checked_sub(u32::from(wire_id(0)))
            .and_then(|id| world.entities.gameplay_index(id))
            .map(|idx| &world.entities[idx])
        else {
            continue;
        };
        if actor.type_id == EntityTemplate::Lance.as_raw() {
            lance::order_dash(batch, motion.actor, i);
            continue;
        }
        if actor.type_id == EntityTemplate::Idris.as_raw() {
            idris::order_dash(batch, motion.actor, i);
            continue;
        }
        if actor.type_id == EntityTemplate::Ardan.as_raw() && ring::warning(batch, motion.actor, i)
        {
            continue;
        }
        if actor.type_id == EntityTemplate::Ardan.as_raw() && world.is_5v5_enabled() {
            // c65272bb 121.021: 0415/0(ally), reveal, 0403. A self shield
            // or Blood for Blood must never consume another dash.
            if let Some(offset) = batch[i + 1..].iter().position(|message| {
                message.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&message.body).is_ok_and(
                        |play| {
                            play.actor == motion.actor
                                && play.target != motion.actor
                                && Some(play.selector)
                                    == catalog::primary_selector(actor.type_id, AbilitySlot::A)
                                && play
                                    .target
                                    .checked_sub(u32::from(wire_id(0)))
                                    .and_then(|id| world.entities.gameplay_index(id))
                                    .is_some_and(|idx| {
                                        let ally = &world.entities[idx];
                                        ally.kind == Kind::Hero && ally.team == actor.team
                                    })
                        },
                    )
            }) {
                batch.swap(i, i + 1 + offset);
            }
            continue;
        }
        // ARAL 02/03: 15 Amael releases, his 13 backsteps and Inara's
        // recast play before 0403. Leave intervening effects in place.
        // ARAL 01: Varya's first dash has two B plays and the second has one.
        if matches!(
            EntityTemplate::from_raw(actor.type_id),
            Some(EntityTemplate::Amael | EntityTemplate::Inara | EntityTemplate::Varya)
        ) {
            let mut dash = i;
            for j in i + 1..batch.len() {
                if !batch[j].is(Opcode::PlayPointAbility) {
                    continue;
                }
                let Ok(play) = PlayPointAbilityBody::read_exact_or_padded(&batch[j].body) else {
                    continue;
                };
                if play.actor != motion.actor {
                    continue;
                }
                let Some(spec) = catalog::selector_spec(actor.type_id, play.selector) else {
                    break;
                };
                if actor.type_id == EntityTemplate::Varya.as_raw() {
                    if spec.role == CatalogSlotRole::Recast(AbilitySlot::B) {
                        batch.swap(dash, j);
                        dash = j;
                    }
                    continue;
                }
                if matches!(spec.role, CatalogSlotRole::Recast(_))
                    || (actor.type_id == EntityTemplate::Amael.as_raw()
                        && spec.role == CatalogSlotRole::Primary(AbilitySlot::B))
                {
                    batch.swap(i, j);
                }
                break;
            }
            continue;
        }
        if actor.type_id != EntityTemplate::Vox.as_raw() {
            continue;
        }
        let mut primary = None;
        for j in i + 1..batch.len() {
            if !batch[j].is(Opcode::PlayPointAbility) {
                continue;
            }
            let Ok(play) = PlayPointAbilityBody::read_exact_or_padded(&batch[j].body) else {
                continue;
            };
            if play.actor != motion.actor {
                continue;
            }
            if play.selector == SonicZoomAction::Dash as u8
                || play.selector == SonicZoomAction::DashWithTarget as u8
            {
                if let Some(index) = primary {
                    batch.swap(i, index);
                }
                batch.swap(primary.unwrap_or(i), j);
                break;
            }
            if primary.is_some()
                || Some(play.selector) != catalog::primary_selector(actor.type_id, AbilitySlot::A)
            {
                break;
            }
            primary = Some(j);
        }
    }
}

struct RonaWhirlwindWire {
    whirlwind: u32,
    fortification: u32,
    stacks: u32,
    channeling: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveChurnwalkerChain {
    target_wire: u32,
    source_wire: u32,
    instance: u32,
    expires_tick: u64,
}

/// Room-wide authoritative ability wire state (decoupled from `seats[0]`).
pub(crate) struct AbilityWireState {
    queue: Option<KnownQueue>,
    pub(crate) projectile_ids: crate::replication::npc_projectile::ProjectileIds,
    next_child_actor_id: u32,
    next_child_slot: u8,
    next_zone_id: u32,
    next_buff_instance: u32,
    last_tick: u64,
    last_dir: BTreeMap<u32, (f32, f32)>,
    last_pos: BTreeMap<u32, Position>,
    last_form: BTreeMap<u32, u8>,
    last_ammo: BTreeMap<(u32, u8), u8>,
    baron_tube_alt: BTreeMap<u32, bool>,
    amael_meters: BTreeMap<u32, u32>,
    // Preserve the actual 0x0415/0x0416 selector across a windup for 0x043C.
    cast_started: BTreeMap<(u32, DataAbilitySlot), u8>,
    pub(in crate::abilities) primary_aim: BTreeMap<u32, [f32; 3]>,
    channel_debuff_until: BTreeMap<(u32, u32), u64>,
    churnwalker_chains: BTreeMap<(u32, u32), ActiveChurnwalkerChain>,
    skye: BTreeMap<u32, skye::Perk>,
    active_projectiles: HashMap<ProjectileId, ActiveWireProjectile>,
    untracked_projectiles: Vec<ActiveUntrackedProjectile>,
    active_children: Vec<ActiveReconnectChild>,
    lyra_portals: Vec<lyra::PortalPair>,
    shades: Vec<baptiste::Wave>,
    volleys: Vec<skye_volley::Volley>,
    pools: BTreeMap<u64, lorelai::Pool>,
    field_launches: Vec<field::Launch>,
    field_contacts: Vec<field::Contact>,
    scouts: BTreeMap<u32, scout_devices::ScoutDevice>,
    inara_observers: BTreeMap<(u32, u32), inara::Observer>,
    sim_buffs: BTreeMap<(u32, u32), ActiveSimBuffWire>,
    lyra_slows: Vec<lyra::Marker>,
    varya_pulses: Vec<varya::Pulse>,
    pub(in crate::abilities) spear_casts: BTreeMap<u32, varya::Spear>,
    arc_recursions: BTreeMap<u32, arc_recursion::Window>,
    alpha_terminations: BTreeMap<u32, alpha::Termination>,
    rise_reveals: Vec<reveal::Active>,
    aa_overrides: BTreeMap<(u32, u32), EmpoweredAaOverride>,
    gwen_boomstick: BTreeMap<u32, u32>,
    malene_dark_form_buff: BTreeMap<u32, u32>,
    idris_paths: BTreeMap<u32, IdrisPathWireState>,
    idris_swings: BTreeMap<u32, halcyon_data::IdrisBasicAttack>,
    idris_lockouts: BTreeMap<u32, idris::BarrierLockout>,
    idris_shroudsteps: BTreeMap<u32, idris::Shroudstep>,
    shimmer: BTreeMap<u32, shimmer_strike::Orbit>,
    idris_bonuses: BTreeMap<u32, chakram::PostAbility>,
    dash_projectiles: Vec<dash_projectile::Active>,
    legacy_buffs: Vec<ActiveLegacyBuff>,
    stealth_buffs: BTreeMap<u32, stealth::WireStealth>,
    bloodsong: BTreeMap<u32, bloodsong::Bloodsong>,
    rona_whirlwinds: BTreeMap<u32, RonaWhirlwindWire>,
    recasts: Vec<ActiveRecast>,
}

impl Default for AbilityWireState {
    fn default() -> Self {
        Self {
            queue: None,
            projectile_ids: Default::default(),
            next_child_actor_id: 40_000,
            next_child_slot: 200,
            next_zone_id: 20_000,
            next_buff_instance: 30_000,
            last_tick: 0,
            last_dir: BTreeMap::new(),
            last_pos: BTreeMap::new(),
            last_form: BTreeMap::new(),
            last_ammo: BTreeMap::new(),
            baron_tube_alt: BTreeMap::new(),
            amael_meters: BTreeMap::new(),
            cast_started: BTreeMap::new(),
            primary_aim: BTreeMap::new(),
            channel_debuff_until: BTreeMap::new(),
            churnwalker_chains: BTreeMap::new(),
            skye: BTreeMap::new(),
            active_projectiles: HashMap::new(),
            untracked_projectiles: Vec::new(),
            active_children: Vec::new(),
            lyra_portals: Vec::new(),
            shades: Vec::new(),
            volleys: Vec::new(),
            pools: BTreeMap::new(),
            field_launches: Vec::new(),
            field_contacts: Vec::new(),
            scouts: BTreeMap::new(),
            inara_observers: BTreeMap::new(),
            sim_buffs: BTreeMap::new(),
            lyra_slows: Vec::new(),
            varya_pulses: Vec::new(),
            spear_casts: BTreeMap::new(),
            arc_recursions: BTreeMap::new(),
            alpha_terminations: BTreeMap::new(),
            rise_reveals: Vec::new(),
            aa_overrides: BTreeMap::new(),
            gwen_boomstick: BTreeMap::new(),
            malene_dark_form_buff: BTreeMap::new(),
            idris_paths: BTreeMap::new(),
            idris_swings: BTreeMap::new(),
            idris_lockouts: BTreeMap::new(),
            idris_shroudsteps: BTreeMap::new(),
            shimmer: BTreeMap::new(),
            idris_bonuses: BTreeMap::new(),
            dash_projectiles: Vec::new(),
            legacy_buffs: Vec::new(),
            stealth_buffs: BTreeMap::new(),
            bloodsong: BTreeMap::new(),
            rona_whirlwinds: BTreeMap::new(),
            recasts: Vec::new(),
        }
    }
}

impl AbilityWireState {
    fn track_projectile(
        &mut self,
        projectile: ProjectileId,
        operand: u16,
        wire_id: u32,
        origin: Position,
        returning: bool,
        audience: ProjectileAudience,
    ) {
        // All twelve Porcupine Mortars in c65272bb finish on the client.
        // The warning entity and the damage still have independent lifetimes.
        // All eight soul returns in ARAL 06 finish at the caster without 0410.
        // ARAL 08 has 383 Skye A arrows and 18 B missiles without 0410.
        if operand != BARON_A_PROJ_DEF
            && operand != halcyon_sim::ProjectileDefinition::SkyeForwardBarrage as u16
            && operand != halcyon_sim::ProjectileDefinition::SkyeSuriStrike as u16
            && operand != halcyon_sim::ProjectileDefinition::BaptisteSoulFragment as u16
        {
            self.active_projectiles.insert(
                projectile,
                ActiveWireProjectile {
                    audience,
                    wire_id,
                    origin,
                    finish: if operand == GLAIVE_A_PROJ_DEF {
                        ProjectileFinish::Afterburn
                    } else if skaarf::fireball(operand) {
                        ProjectileFinish::Spitfire
                    } else if returning {
                        ProjectileFinish::Returning
                    } else {
                        ProjectileFinish::Standard
                    },
                },
            );
        }
    }

    /// A pristine scene includes Gwen's ready controller.
    /// Share its instance with the normal consume/recharge path.
    pub(crate) fn seed_boomstick(&mut self, world: &World) {
        for hero in world.entities.iter().filter(|e| e.kind == Kind::Hero) {
            if world.gwen_boomstick_ready(hero.id) {
                let instance = crate::modes::scene::spawn_stage::periodic_instance(
                    BuffDefinition::GwenPerkReady,
                    hero.id,
                );
                self.gwen_boomstick.insert(hero.id, instance);
            }
        }
    }

    pub(crate) fn append_boomstick_overrides(&self, out: &mut Vec<Message>) {
        for &id in self.gwen_boomstick.keys() {
            EmpoweredAaOverride::uniform(u32::from(wire_id(id)), [8, 9, 10], 0).emit_apply(out);
        }
    }

    pub(crate) fn for_queue(queue: Option<KnownQueue>) -> Self {
        Self {
            queue,
            ..Self::default()
        }
    }

    /// Observers see both sides. Rejoining player seats retain fog and trap visibility.
    pub(crate) fn resume_children(
        &self,
        world: &World,
        view: &View,
        viewer_team: Option<u8>,
        out: &mut Vec<Message>,
    ) {
        let tick = world.tick;
        for c in &self.active_children {
            if c.stage == field::Stage::Dead
                || c.expires_tick <= tick
                || view.slot(c.owner_id).is_none()
            {
                continue;
            }
            if c.orbiting() && viewer_team.is_some_and(|team| !bulwark::visible(world, c, team)) {
                continue;
            }
            if let Some(team) = viewer_team
                && c.visibility.is_none()
                && c.team != team
                && !world
                    .entities
                    .gameplay_index(c.owner_id)
                    .is_some_and(|idx| world.visible_index(team, idx))
                && (is_stealthed_trap_template(c.template)
                    || !point_visible_to_team(world, team, c.pos))
            {
                continue;
            }
            c.declaration(world, out);
        }

        self.resume_shades(world, view, out);
        self.resume_volleys(world, view, out);
        self.resume_pools(world, view, out);
        for pair in &self.lyra_portals {
            if view.knows(pair.owner) {
                pair.reconnect(world, view, out);
            }
        }
    }

    /// Reconstructs active combat child entities (`0x03F2`), anchored rings (`0x0421`),
    /// authoritative buffs (`0x043E`/`0x0443`), and ability overrides (`0x041A`) for a reconnecting
    /// client view, respecting team vision and never emitting `EMPTY_SKIN` or hidden enemy traps.
    pub(crate) fn reconnect_frames(
        &self,
        world: &World,
        view: &View,
        viewer_team: u8,
    ) -> Vec<Message> {
        let tick = world.tick;
        let mut out = Vec::new();
        let actor_visible = |actor_id: u32| -> bool {
            if view.slot(actor_id).is_none() {
                return false;
            }
            world
                .entities
                .iter()
                .position(|e| e.id == actor_id)
                .is_some_and(|idx| {
                    world.entities[idx].team == viewer_team || world.visible_index(viewer_team, idx)
                })
        };

        crate::replication::aral_towers::resume(world, view, &actor_visible, &mut out);
        self.resume_children(world, view, Some(viewer_team), &mut out);
        bloodsong::resume(self, view, &mut out);
        shimmer_strike::resume(world, self, &actor_visible, &mut out);
        chakram::resume(world, self, &actor_visible, &mut out);
        self.append_inara_reconnect(world, view, viewer_team, &mut out);
        self.append_scout_devices(world, view, Some(viewer_team), &mut out);

        for (&source, active) in &self.alpha_terminations {
            if actor_visible(source) {
                out.extend(active.snapshot(source, tick));
            }
        }
        for (&source, window) in &self.arc_recursions {
            if actor_visible(source) {
                window.snapshot(tick, &mut out);
            }
        }
        for slow in &self.lyra_slows {
            if slow.expires > tick && actor_visible(slow.source) && actor_visible(slow.target) {
                out.push(slow.application(tick, false));
            }
        }
        for contact in &self.field_contacts {
            if actor_visible(contact.source) && actor_visible(contact.target) {
                out.extend(contact.message(tick));
            }
        }
        for pulse in &self.varya_pulses {
            if pulse.visible(actor_visible)
                && let Some(message) = pulse.reconnect(tick)
            {
                out.push(message);
            }
        }
        for reveal in &self.rise_reveals {
            out.extend(reveal.snapshot(world, view, viewer_team));
        }
        // 3. Active authoritative buffs (`0x043E` + `0x0443` stacks).
        for (&actor, step) in &self.idris_shroudsteps {
            if actor_visible(actor) {
                step.snapshot(actor, tick, &mut out);
            }
        }
        for (&(target_id, _), active) in &self.sim_buffs {
            if !actor_visible(target_id) {
                continue;
            }
            let rem = match active.expires_tick {
                Some(expires) if expires <= tick => continue,
                Some(expires) => (expires - tick) as f32 / TICK_HZ as f32,
                None => -1.0,
            };
            if matches!(
                active.definition,
                BuffDefinition::BaptisteBTetherTarget | BuffDefinition::BaptisteACc
            ) {
                if let Some(caster) = active.source_wire.checked_sub(u32::from(wire_id(0)))
                    && view.knows(caster)
                    && let Some(center) = world.ordained_center(caster, target_id)
                {
                    out.push(baptiste::prison(
                        active.source_wire,
                        active.target_wire,
                        active.wire_instance,
                        center,
                        rem,
                    ));
                }
                continue;
            }
            if let Some(amount) = active.baron_slow_amount {
                out.push(packets::baron_mortar_slow(
                    active.target_wire,
                    active.source_wire,
                    active.wire_instance,
                    rem,
                    amount,
                    false,
                ));
                continue;
            }
            if active.definition == BuffDefinition::SkaarfBurn && active.last_sent_stacks == 0 {
                out.push(skaarf::burn_snapshot(active, rem));
                continue;
            }
            if alpha::is_overload(active.definition) {
                out.push(alpha::overload_snapshot(
                    active.target_wire,
                    active.wire_instance,
                    active.definition,
                    rem,
                    active.last_sent_stacks,
                ));
                continue;
            }
            if let Some(m) = packets::apply_buff(
                active.target_wire,
                active.source_wire,
                active.wire_instance,
                active.definition,
                rem,
            ) {
                out.push(m);
                if active.last_sent_stacks > 1
                    && let Some(stack_msg) = packets::update_buff_stack(
                        active.target_wire,
                        active.wire_instance,
                        active.last_sent_stacks,
                    )
                {
                    out.push(stack_msg);
                }
            }
        }
        for (&source, perk) in &self.skye {
            perk.snapshot(source, tick, &actor_visible, &mut out);
        }
        // 3b. Active Churnwalker chain tethers (`775`); requires living Churnwalker owner in view
        // to satisfy the `libGameKindred.so` `0xc9eb64` owner-actor crash invariant.
        for (&(owner_id, target_id), chain) in &self.churnwalker_chains {
            if chain.expires_tick <= tick
                || view.slot(owner_id).is_none()
                || !actor_visible(target_id)
                || !world
                    .entities
                    .iter_views()
                    .any(|e| e.id == owner_id && e.hp() > 0.0)
            {
                continue;
            }
            let rem = ((chain.expires_tick - tick) as f32 / TICK_HZ as f32).max(0.05);
            if let Some(m) = packets::apply_buff(
                chain.target_wire,
                chain.source_wire,
                chain.instance,
                BuffDefinition::ChurnwalkerChainTether,
                rem,
            ) {
                out.push(m);
            }
        }

        // 4. Active ability overrides (`0x041A`: recasts, empowered AA, Gwen Boomstick, Malene form).
        for r in &self.recasts {
            if r.expires_tick > tick && actor_visible(r.caster_id) {
                out.extend(r.open_message());
            }
        }
        for (&actor_id, lockout) in &self.idris_lockouts {
            if actor_visible(actor_id) {
                out.extend(lockout.snapshot(actor_id, tick));
            }
        }
        for (&actor_id, &paths) in &self.idris_paths {
            if actor_visible(actor_id) {
                let actor_wire = u32::from(wire_id(actor_id));
                if let Some((def, inst)) = paths.path_buff
                    && let Some(m) = packets::apply_buff(actor_wire, actor_wire, inst, def, -1.0)
                {
                    out.push(m);
                }
                idris::restore_path(&mut out, actor_wire, paths.wp_unlocked, paths.cp_unlocked);
            }
        }
        for (&(actor_id, instance), &ov) in &self.aa_overrides {
            if actor_visible(actor_id) {
                if let Some(def) = ov.standalone_buff
                    && let Some(m) =
                        packets::apply_buff(ov.actor_wire, ov.actor_wire, instance, def, -1.0)
                {
                    out.push(m);
                }
                ov.emit_apply(&mut out);
            }
        }
        for (&actor_id, &inst) in &self.gwen_boomstick {
            if actor_visible(actor_id) {
                let actor_wire = u32::from(wire_id(actor_id));
                if let Some(m) = packets::apply_buff(
                    actor_wire,
                    actor_wire,
                    inst,
                    BuffDefinition::GwenPerkReady,
                    -1.0,
                ) {
                    out.push(m);
                }
                EmpoweredAaOverride::uniform(actor_wire, [8, 9, 10], 0).emit_apply(&mut out);
            }
        }
        for (&actor_id, &form) in &self.last_form {
            if form != 0 && actor_visible(actor_id) {
                let actor_wire = u32::from(wire_id(actor_id));
                if let Some(&inst) = self.malene_dark_form_buff.get(&actor_id)
                    && let Some(m) = packets::apply_buff(
                        actor_wire,
                        actor_wire,
                        inst,
                        BuffDefinition::MaleneDarkForm,
                        -1.0,
                    )
                {
                    out.push(m);
                }
                for (primary, shadow) in [(0u32, 1u32), (2, 3), (4, 5)] {
                    out.push(packets::override_ability(actor_wire, primary, shadow, 0));
                }
            }
        }

        out
    }

    fn alloc_child_actor(&mut self) -> u32 {
        let id = self.next_child_actor_id;
        self.next_child_actor_id = self.next_child_actor_id.saturating_add(1).max(40_000);
        id
    }

    fn alloc_child_slot(&mut self) -> Option<u8> {
        // Long-lived TreantObservers survive several passes through the child slot pool.
        for _ in 200..=250 {
            let slot = self.next_child_slot;
            self.next_child_slot = if slot >= 250 { 200 } else { slot + 1 };
            if !self.inara_observers.values().any(|o| o.slot == slot)
                && !self.lyra_portals.iter().any(|pair| pair.uses_slot(slot))
                && !self.shades.iter().any(|wave| wave.uses_slot(slot))
                && !self.volleys.iter().any(|field| field.slot == slot)
                && !self.pools.values().any(|pool| pool.slot == slot)
                && !self.scouts.values().any(|cam| cam.slot == slot)
                && !self.active_children.iter().any(|c| c.slot == slot)
            {
                return Some(slot);
            }
        }
        None
    }

    fn alloc_zone(&mut self) -> u32 {
        let id = self.next_zone_id;
        self.next_zone_id = self.next_zone_id.saturating_add(1).max(20_000);
        id
    }

    fn alloc_buff(&mut self) -> u32 {
        let id = self.next_buff_instance;
        self.next_buff_instance = self.next_buff_instance.saturating_add(1).max(30_000);
        id
    }

    fn maybe_reset_for_tick(&mut self, tick: u64) {
        if tick < self.last_tick {
            *self = Self::for_queue(self.queue);
        }
        self.last_tick = tick;
    }

    fn projectile_muzzle(
        &mut self,
        caster_id: u32,
        operand: u16,
        primary_hash: u32,
    ) -> (u32, Option<u32>) {
        if operand != BARON_A_PROJ_DEF {
            return (primary_hash, None);
        }
        // Solo c65272bb: each mortar launch gets a fresh 586 instance.
        // The tube alternates across deaths, independently of the checkpoint buff.
        let alt = self.baron_tube_alt.entry(caster_id).or_insert(false);
        let hash = if *alt {
            BARON_A_MUZZLE_ALT_HASH
        } else {
            primary_hash
        };
        *alt = !*alt;
        (hash, Some(self.alloc_buff()))
    }

    /// Bots issue a logical slot without a native request. Use the selector the client
    /// had when the cast began, before the release can close a window or flip Malene.
    pub(super) fn automated_cast_message(
        &self,
        world: &World,
        source: u32,
        type_id: u16,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Option<Message> {
        let selector = if type_id == EntityTemplate::Malene.as_raw()
            && self.last_form.get(&source).is_some_and(|&form| form != 0)
        {
            Some(catalog::malene_form_operands(slot)[1])
        } else if type_id == EntityTemplate::Viola.as_raw() && slot == AbilitySlot::C {
            world.viola_song_selector(source)
        } else if type_id == EntityTemplate::Samuel.as_raw()
            && slot == AbilitySlot::A
            // The field refreshes its 150 ms mark each tick. The wire duration
            // cache can expire between updates while the simulation mark is live.
            && world.active_actor_buffs(source).iter().any(|buff| buff.kind == SimBuffKind::SamuelInDarkField)
        {
            lookup_hero_ability_slots_by_raw(type_id)?.index_of("Ability__Samuel__A_Empowered")
        } else {
            self.recasts
                .iter()
                .find(|r| r.caster_id == source && r.slot == slot && r.expires_tick > world.tick)
                .map(|r| r.override_selector)
                .filter(|&selector| {
                    // Ylva's cancel button does not trigger a new play.
                    // Amael's A_Cancel is a directional recast on the wire.
                    catalog::selector_spec(type_id, selector)
                        .is_some_and(|s| s.role == CatalogSlotRole::Recast(slot))
                })
        };
        if selector.is_some() {
            catalog::cast_message_with_selector(world, source, type_id, slot, selector, target)
        } else {
            catalog::default_cast_message(world, source, type_id, slot, target)
        }
    }

    /// Returns `true` if `CastStarted` already emitted `0x0415`/`0x0416` for `(source, slot)`
    /// (consuming the marker so a subsequent `Cast` in `catalog::publish_event` does not duplicate it).
    pub(super) fn take_cast_started(&mut self, source: u32, slot: AbilitySlot) -> bool {
        self.cast_started
            .remove(&(source, data_slot(slot)))
            .is_some()
    }

    /// Returns the active empowered basic-attack override selector (`0x041A replacement`), e.g.
    /// `Some(0)` for Baron B QuickAttack (`Buff_Baron_B_QuickAttackAvailable = 591`) or Gwen
    /// Boomstick (`809`), `Some(3)` for Ringo Double Down (`379`), `Some(1)` for Glaive Afterburn (`408`).
    pub(crate) fn active_aa_override_selector(&self, actor_id: u32) -> Option<u8> {
        if let Some((_, ov)) = self
            .aa_overrides
            .iter()
            .find(|((actor, _), _)| *actor == actor_id)
        {
            return u8::try_from(ov.primary_replacement()).ok();
        }
        if self.gwen_boomstick.contains_key(&actor_id) {
            return Some(0);
        }
        None
    }

    pub(super) fn has_authoritative_stealth(&self, actor_id: u32) -> bool {
        self.sim_buffs.iter().any(|((target, _), wire)| {
            *target == actor_id
                && matches!(
                    wire.definition,
                    BuffDefinition::Stealth
                        | BuffDefinition::TakaSmokeBombInvisibility
                        | BuffDefinition::KestrelStealth
                        | BuffDefinition::FlickerBrushStealth
                        | BuffDefinition::FlickerCStealth
                )
        })
    }
}

fn ability_id_for_hero_slot(type_id: u16, slot: DataAbilitySlot, form: u8) -> &'static str {
    if let Some(slots) = lookup_hero_ability_slots_by_raw(type_id) {
        if form != 0
            && let Some(id) = slots.ability_id_for_form(slot, AbilityForm::Alternate)
        {
            return id;
        }
        return slots.ability_id(slot);
    }
    hero_wire_profile(type_id)
        .map(|p| p.slot(slot, form).ability_id)
        .unwrap_or("")
}

fn heading_from_dir(dir: (f32, f32)) -> f32 {
    let rad = dir.1.atan2(dir.0);
    if rad.is_finite() { rad } else { 0.0 }
}

fn resolve_pfx_hash(type_id: u16, slot: AbilitySlot, role: PfxRole, fallback: PfxArchetype) -> u32 {
    EntityTemplate::from_raw(type_id)
        .map_or_else(
            || halcyon_data::archetype_pfx(fallback),
            |tpl| resolve_slot_pfx(tpl, data_slot(slot), role, fallback),
        )
        .hash
}

/// A control connection can take tens of seconds to finish loading an
/// already-running match. Reconcile the owner's clocks at confirmation,
/// using only cooldowns that were running when the snapshot was made.
pub(crate) fn resume_owner(
    world: &World,
    index: usize,
    snapshot_tick: u64,
    out: &mut Vec<Message>,
) {
    if world.tick < snapshot_tick {
        return;
    }
    let Some(hero) = world.entities.get_view(index) else {
        return;
    };
    if world.tick == snapshot_tick {
        super::cooldowns::resume_starters(world, index, out);
        return;
    }
    let owner = u32::from(wire_id(hero.id));
    if let Some(timers) = world.actor_cooldowns(hero.id) {
        let form = world.kit_form(hero.id);
        for (i, slot) in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
            .into_iter()
            .enumerate()
        {
            if hero.ability_ranks()[i] == 0
                || world.actor_ability_recast_stage(hero.id, slot).is_some()
            {
                continue;
            }
            let ability = ability_id_for_hero_slot(hero.type_id, data_slot(slot), form);
            if ability.is_empty() {
                continue;
            }
            let remaining =
                if let Some((ammo, next_charge)) = world.ability_charge_state(hero.id, slot) {
                    // The firing interval is not the recharge timer. A shell can
                    // finish reloading while this connection is loading the map.
                    if multiple_charges(world, hero.id, slot)
                        && let Some(selector) = catalog::primary_selector(hero.type_id, slot)
                    {
                        out.push(packets::modify_charges(
                            owner,
                            u32::from(selector),
                            u32::from(ammo),
                        ));
                    }
                    next_charge
                } else if timers[i] > snapshot_tick {
                    timers[i].saturating_sub(world.tick)
                } else {
                    continue;
                };
            out.push(packets::modify_cooldown(
                owner,
                fnv1a_32(ability),
                remaining as f32 / TICK_HZ as f32,
                CooldownMode::Set,
            ));
        }
    }
    super::cooldowns::resume_starters(world, index, out);
}

fn rank_cooldown(cooldowns: &[f32; 5], rank: u8) -> f32 {
    let idx = usize::from(rank.saturating_sub(1)).min(4);
    cooldowns[idx]
}

fn multiple_charges(world: &World, actor: u32, slot: AbilitySlot) -> bool {
    world
        .ability_charge_capacity(actor, slot)
        .is_some_and(|capacity| capacity > 1)
}

/// Use the active cooldown, including item and talent adjustments. Fall
/// back to the rank table for a cast without a running simulation timer.
fn effective_wire_cooldown(
    world: &World,
    source: u32,
    type_id: u16,
    slot: AbilitySlot,
    form: u8,
    rank: u8,
    tick: u64,
) -> f32 {
    // Some abilities only gain an extra use from a talent or overdrive.
    // Their one-charge version is unavailable until the full reload, even
    // if the short interval between uses would already have elapsed.
    if let Some((0, remaining)) = world.ability_charge_state(source, slot)
        && !multiple_charges(world, source, slot)
    {
        return remaining as f32 / TICK_HZ as f32;
    }
    if let Some(cooldowns) = world.actor_cooldowns(source) {
        let ready_tick = cooldowns[sim_slot_idx(slot)];
        if ready_tick > tick {
            return (ready_tick - tick) as f32 / TICK_HZ as f32;
        }
    }
    rank_cooldown(&world.kit_wire_cooldowns(type_id, slot, form), rank)
}

fn recast_expiry_cooldown(
    world: &World,
    caster_id: u32,
    slot: AbilitySlot,
    fallback: f32,
    tick: u64,
) -> f32 {
    if let Some(cooldowns) = world.actor_cooldowns(caster_id) {
        let ready_tick = cooldowns[sim_slot_idx(slot)];
        if ready_tick > tick {
            return (ready_tick - tick) as f32 / TICK_HZ as f32;
        }
    }
    fallback
}

fn unit_dir_or_default(
    origin: Position,
    aim: Position,
    team: u8,
    state: &AbilityWireState,
    caster_id: u32,
) -> (f32, f32) {
    let dx = aim.x - origin.x;
    let dy = aim.y - origin.y;
    let d = dx.hypot(dy);
    if d.is_finite() && d > 1e-3 {
        return (dx / d, dy / d);
    }
    if let Some(&dir) = state.last_dir.get(&caster_id) {
        return dir;
    }
    if team == 0 { (1.0, 0.0) } else { (-1.0, 0.0) }
}

fn target_point(
    entities: &Actors<'_>,
    caster_pos: Position,
    caster_team: u8,
    caster_id: u32,
    range: f32,
    target: CastTarget,
    state: &AbilityWireState,
) -> (Position, Option<u32>, Option<usize>) {
    match target {
        CastTarget::Point(p) => (p, None, None),
        CastTarget::Entity(tid) => {
            if let Some(tidx) = entities.iter().position(|e| e.id == tid) {
                (entities.position(tidx), Some(tid), Some(tidx))
            } else {
                (caster_pos, Some(tid), None)
            }
        }
        CastTarget::SelfCast => {
            let (ux, uy) =
                unit_dir_or_default(caster_pos, caster_pos, caster_team, state, caster_id);
            let step = range.clamp(1.0, 6.0);
            (
                Position {
                    x: caster_pos.x + ux * step,
                    y: caster_pos.y + uy * step,
                },
                None,
                None,
            )
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum PendingProjectilePayload {
    Oriented {
        origin: Position,
        height: f32,
        facing: [f32; 2],
        direction: [f32; 2],
    },
    Directed {
        origin: Position,
        direction: [f32; 2],
        speed_override: f32,
    },
    Point {
        destination: Position,
        height: f32,
        param: f32,
    },
    Tracked {
        origin_actor: Option<u32>,
        target_id: Option<u32>,
        speed: f32,
    },
}

#[derive(Clone, Copy, Debug)]
struct PendingProjectileFire {
    source: u32,
    proj_id: u32,
    profile_word: u32,
    baron_tube_instance: Option<u32>,
    operand: u16,
    payload: PendingProjectilePayload,
}

impl PendingProjectileFire {
    // Keep the tube change adjacent to its 040E, with identical visibility
    // and instance ID in each recipient's projection.
    fn for_view(&self, view: &View) -> impl Iterator<Item = Message> {
        let fire = self.fire_for_view(view);
        let tube = self
            .baron_tube_instance
            .filter(|_| fire.is_some())
            .map(|instance| {
                packets::baron_tube(
                    u32::from(wire_id(self.source)),
                    instance,
                    self.profile_word == BARON_A_MUZZLE_ALT_HASH,
                )
            });
        tube.into_iter().chain(fire)
    }

    fn fire_for_view(&self, view: &View) -> Option<Message> {
        let caster_slot = view.slot(self.source)?;
        match self.payload {
            PendingProjectilePayload::Oriented {
                origin,
                height,
                facing,
                direction,
            } => packets::fire_oriented(
                self,
                caster_slot,
                [origin.x, height, origin.y],
                facing,
                direction,
            ),
            PendingProjectilePayload::Directed {
                origin,
                direction,
                speed_override,
            } => packets::fire_directed_with_dir(
                self.proj_id,
                self.profile_word,
                self.operand,
                caster_slot,
                origin,
                direction,
                speed_override,
            ),
            PendingProjectilePayload::Point {
                destination,
                height,
                param,
            } => packets::fire_point(
                self.proj_id,
                self.profile_word,
                self.operand,
                caster_slot,
                [destination.x, height, destination.y],
                param,
            ),
            PendingProjectilePayload::Tracked {
                origin_actor,
                target_id,
                speed,
            } => {
                let origin_slot = match origin_actor {
                    Some(id) => view.slot(id)?,
                    None => caster_slot,
                };
                let target_slot = match target_id {
                    Some(id) => view.slot(id)?,
                    None => caster_slot,
                };
                packets::fire_tracked(
                    self.proj_id,
                    self.profile_word,
                    self.operand,
                    [caster_slot, origin_slot, target_slot],
                    speed,
                )
            }
        }
    }
}

fn point_visible_to_team(world: &World, team: u8, pos: Position) -> bool {
    world.entities.iter_views().any(|e| {
        if e.team != team || e.hp() <= 0.0 {
            return false;
        }
        let sight: f32 = match e.kind {
            Kind::Minion => 10.0,
            _ => 14.0,
        };
        let ep = e.position();
        (ep.x - pos.x).abs() <= sight && (ep.x - pos.x).hypot(ep.y - pos.y) <= sight
    })
}

fn projectile_visible_to_team(world: &World, team: u8, payload: &PendingProjectilePayload) -> bool {
    match *payload {
        PendingProjectilePayload::Tracked {
            target_id: Some(tid),
            ..
        } => world
            .entities
            .iter()
            .position(|e| e.id == tid)
            .is_some_and(|tidx| {
                world.entities[tidx].team == team || world.visible_index(team, tidx)
            }),
        PendingProjectilePayload::Tracked {
            target_id: None, ..
        } => false,
        PendingProjectilePayload::Point { destination, .. } => {
            point_visible_to_team(world, team, destination)
        }
        PendingProjectilePayload::Oriented {
            origin, direction, ..
        }
        | PendingProjectilePayload::Directed {
            origin, direction, ..
        } => {
            let (dx, dz) = (direction[0], direction[1]);
            [0.0f32, 4.0, 8.0, 12.0].iter().any(|&dist| {
                point_visible_to_team(
                    world,
                    team,
                    Position {
                        x: origin.x + dx * dist,
                        y: origin.y + dz * dist,
                    },
                )
            })
        }
    }
}

const fn is_stealthed_trap_template(template: CombatChildTemplate) -> bool {
    matches!(
        template,
        CombatChildTemplate::KestrelTrap
            | CombatChildTemplate::YlvaTrap
            | CombatChildTemplate::YlvaShatteredFangTrap
            | CombatChildTemplate::FlickerFairyTrap
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectileScope {
    Aral,
    InSight,
    FullMap,
}

fn emit_projected_projectile(
    frames: &mut AbilityTickFrames,
    views: &[View],
    seats: &[Seat],
    world: &World,
    scope: ProjectileScope,
    pending: PendingProjectileFire,
) -> ProjectileAudience {
    let mut audience = ProjectileAudience::default();
    let source_idx = world.entities.iter().position(|e| e.id == pending.source);
    let source_team = source_idx.map(|i| world.entities[i].team);
    // Modern rooms broadcast detonations to all seats with a declared source.
    // Use the same scope at launch or a hidden Warhawk C can produce three
    // 0410s with no preceding 040Es. Keep the sight gate for cloaked actors.
    let stealthed = |id| {
        world
            .entities
            .gameplay_index(id)
            .is_some_and(|i| world.is_stealthed(i))
    };
    let require_sight = scope != ProjectileScope::FullMap
        || source_idx.is_some_and(|i| world.is_stealthed(i))
        || matches!(pending.payload, PendingProjectilePayload::Tracked { origin_actor, target_id, .. }
            if origin_actor.is_some_and(stealthed) || target_id.is_some_and(stealthed));
    for (seat_idx, view) in views.iter().enumerate() {
        let eligible = seats
            .get(seat_idx)
            .is_none_or(|seat| seat.scene_events_ready());
        if !eligible {
            continue;
        }
        // Deliver when the caster is allied/visible OR when the projectile target / flight path /
        // landing point enters this team's vision (prevents invisible bush/fog skillshots).
        if require_sight
            && let (Some(src_idx), Some(src_team)) = (source_idx, source_team)
            && let Some(viewer) = world.entities.get(seat_idx)
            && viewer.id != pending.source
            && viewer.team != src_team
            && !world.visible_index(viewer.team, src_idx)
            && !projectile_visible_to_team(world, viewer.team, &pending.payload)
        {
            continue;
        }
        let batch: Vec<_> = pending.for_view(view).collect();
        if !batch.is_empty() {
            if let Some(peer) = seats.get(seat_idx).and_then(Seat::gameplay_peer) {
                audience.0.push((seat_idx, peer.generation));
            }
            frames
                .cast_and_launch
                .push((TargetedDelivery::PrivateSeat(seat_idx), batch));
        }
    }
    frames.observer_launches.push(pending);
    audience
}

fn wire_speed_override_for_directed(operand: u16, speed: f32) -> f32 {
    // Verified official VGR/ARM64 contract: 0.0 uses the C++ ProjectileDef factory default speed.
    if matches!(operand, KESTREL_A_PROJ_DEF | PHINN_C_PROJ_DEF)
        || operand == halcyon_sim::ProjectileDefinition::VoxInitialWave as u16
        || operand == halcyon_sim::ProjectileDefinition::VoxShockwave as u16
        || operand == halcyon_sim::ProjectileDefinition::KrulHellrazor as u16
    {
        0.0
    } else if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        0.0
    }
}

fn wire_point_param(operand: u16, radius: f32) -> f32 {
    // Official Baron A `0x040E` wire format: `values = [dst_x, 0.0, dst_z, 0.0]`.
    if operand == BARON_A_PROJ_DEF {
        0.0
    } else {
        radius.max(0.0)
    }
}

fn sync_combat_children(
    world: &World,
    events: &[Event],
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    frames: &mut AbilityTickFrames,
) {
    use CombatChildTemplate as Child;
    let children: BTreeMap<_, _> = world.active_combat_children().map(|c| (c.id, c)).collect();
    lyra::sync_portals(world, &children, state, frames);
    lorelai::sync(world, &children, state, views, frames);
    for index in 0..state.active_children.len() {
        let active = &mut state.active_children[index];
        let Some(id) = active.simulation_id else {
            continue;
        };
        let removed = !children.contains_key(&id);
        if removed {
            if active.orbiting() {
                if let Some(end) = events.iter().find_map(|event| match event {
                    Event::HeroAbility(HeroAbilityEvent::MobileBulwarkEnd {
                        source,
                        position,
                        ..
                    }) if *source == active.owner_id => Some(*position),
                    _ => None,
                }) {
                    active.pos = end;
                }
                bulwark::cancel(world, active, views, frames);
            }
            active.simulation_id = None;
            active.expires_tick = world.tick;
            if let Some(ring) = active.ring.as_mut() {
                ring.collapsed = world.tick < ring.until;
            }
            if active.template == Child::CelesteCore {
                active.expires_tick += celeste::AFTER_IMPACT;
            }
        }
        // An enemy standing on a trap can trigger it on the very tick it arms.
        // In that case TrapZone has already disappeared from the live effects.
        // Publish the transition before cleanup, never on an early removal.
        if active
            .armed_at
            .is_some_and(|at| at == world.tick || (!removed && at < world.tick))
            && active
                .secondary_buff
                .is_some_and(|(id, _)| id == BuffDefinition::YlvaTrapArming.as_raw())
        {
            let inst = state.alloc_buff();
            let active = &mut state.active_children[index];
            if let Some(armed) = packets::apply_buff(
                active.actor_id,
                active.owner.wire,
                inst,
                BuffDefinition::YlvaTrapArmed,
                -1.0,
            ) {
                active.secondary_buff = Some((BuffDefinition::YlvaTrapArmed.as_raw(), inst));
                frames
                    .impact_and_cleanup
                    .push((active.delivery(), vec![armed]));
            }
        }
    }
    for child in children.into_values() {
        let definition = if child.template == Child::WarhawkCWarning {
            None
        } else {
            Some(
                match child.template {
                    Child::ArdanArena => BuffDefinition::ArdanArena,
                    Child::CelesteStar => BuffDefinition::CelesteStarSpawn,
                    Child::CelesteCore => BuffDefinition::CelesteCoreCollapse,
                    Child::ReimA => BuffDefinition::ReimSpawnA,
                    Child::ReimC => BuffDefinition::ReimSpawnC,
                    Child::RonaRupturedGround => BuffDefinition::RonaRuptureWarning,
                    Child::SkaarfGoop => BuffDefinition::SkaarfGoopPool,
                    Child::SamuelDarkField => BuffDefinition::SamuelDarkField,
                    Child::SamuelNightmareWarning => BuffDefinition::SamuelNightmareWarning,
                    Child::PetalSeed => BuffDefinition::PetalSeedLandMine,
                    Child::MaleneShadowBurst => BuffDefinition::MaleneShadowBurst,
                    Child::LorelaiFishFood | Child::LorelaiSplashdown => continue,
                    Child::LyraSigil => BuffDefinition::Revealed,
                    Child::LyraBulwark => BuffDefinition::GloballyVisible,
                    Child::LyraPortal => continue, // Declared and activated in pairs above.
                    Child::VaryaStrikeA => BuffDefinition::VaryaStrikeA,
                    Child::VaryaStrikeB => BuffDefinition::VaryaStrikeB,
                    Child::VaryaStrikeC => BuffDefinition::VaryaStrikeC,
                    Child::VaryaStrikeTalent => BuffDefinition::VaryaStrikeTalent,
                    Child::YlvaTrap | Child::YlvaShatteredFangTrap => BuffDefinition::YlvaTrap,
                    _ => continue,
                }
                .as_raw(),
            )
        };
        if let Some(index) = state
            .active_children
            .iter()
            .position(|c| c.simulation_id == Some(child.id))
        {
            let old_buff = state.active_children[index].primary_buff;
            let mut batch = Vec::new();
            if child.template == Child::SkaarfGoop {
                if child.active_phase {
                    skaarf::ignite(
                        state,
                        index,
                        world.tick,
                        world.tick + seconds_to_ticks(child.remaining_seconds),
                        child.armed_at,
                        false,
                        &mut batch,
                    );
                }
            } else if let Some(definition) = definition
                && !old_buff.is_some_and(|(old_def, _)| old_def == definition)
            {
                let inst = state.alloc_buff();
                let active = &mut state.active_children[index];
                if let Some((_, old_inst)) = old_buff {
                    batch.extend(packets::end_buff(active.actor_id, old_inst, false));
                }
                batch.extend(packets::apply_buff_raw(
                    active.actor_id,
                    active.owner.wire,
                    inst,
                    definition,
                    child.remaining_seconds,
                ));
                active.primary_buff = Some((definition, inst));
            }
            if child.template == Child::RonaRupturedGround
                && child.armed_at.is_some_and(|at| at <= world.tick)
                && state.active_children[index].timed.is_empty()
            {
                let until = world.tick + seconds_to_ticks(child.remaining_seconds);
                let wire = state.active_children[index].owner.wire;
                let effect =
                    field::Timed::new(state, BuffDefinition::RonaRupturedGround, wire, until);
                let active = &mut state.active_children[index];
                if let Some(message) = effect.message(active.actor_id, world.tick) {
                    frames
                        .cast_and_launch
                        .push((active.delivery(), vec![message]));
                }
                active.timed.push(effect);
            }
            let active = &mut state.active_children[index];
            active.expires_tick = world.tick + seconds_to_ticks(child.remaining_seconds);
            if let Some(previous) = active.visibility {
                let masks = field::masks(
                    world,
                    active.template,
                    active.team,
                    child.position,
                    false,
                    &active.timed,
                );
                masks.show(active.actor_id, Some(previous), &mut batch);
                active.visibility = Some(masks);
            }
            // The field drifts in the simulation. Keep its reconnect position and live actor in sync.
            if active.orbiting() {
                active.pos = child.position;
                bulwark::project(world, active, seats, views, frames, None);
            } else if (active.pos.x - child.position.x).hypot(active.pos.y - child.position.y)
                >= 0.45
            {
                active.pos = child.position;
                batch.push(
                    halcyon_protocol::TeleportToBody {
                        actor: active.actor_id,
                        position: [child.position.x, packets::GROUND_Y, child.position.y],
                        flag: 0,
                    }
                    .encode_padded(),
                );
            }
            if !batch.is_empty() {
                frames.impact_and_cleanup.push((active.delivery(), batch));
            }
            continue;
        }
        let Some((idx, caster)) = world
            .entities
            .iter_views()
            .enumerate()
            .find(|(_, caster)| caster.id == child.owner)
        else {
            continue;
        };
        emit_child_entity(
            frames,
            world,
            seats,
            views,
            state,
            child.owner,
            idx,
            u32::from(wire_id(child.owner)),
            caster.team,
            child.position,
            child.position,
            if child.template == Child::CelesteStar {
                (0., 1.)
            } else if let Some(heading) = child.motion_heading {
                (heading.cos(), heading.sin())
            } else {
                child.cast_origin.map_or((1., 0.), |origin| {
                    (child.position.x - origin.x, child.position.y - origin.y)
                })
            },
            world.tick,
            ChildEntityWireSpec {
                template: child.template,
                primary_buff: definition,
                secondary_buff: match child.template {
                    Child::CelesteStar | Child::RonaRupturedGround | Child::SkaarfGoop => None,
                    Child::LyraSigil => Some(BuffDefinition::LyraSpiritFlame.as_raw()),
                    Child::LyraBulwark => Some(BuffDefinition::LyraBulwark.as_raw()),
                    _ => child.armed_at.map(|at| {
                        if at > world.tick {
                            BuffDefinition::YlvaTrapArming.as_raw()
                        } else {
                            BuffDefinition::YlvaTrapArmed.as_raw()
                        }
                    }),
                },
                duration_seconds: child.remaining_seconds,
                self_anchored: false,
            },
            Some(child),
        );
    }
}

fn child_position(world: &World, template: CombatChildTemplate, point: Position) -> [f32; 3] {
    use CombatChildTemplate as Child;
    // The ARAL 04 ground ruptures, arena and ARAL 07 pools use the
    // full WSpawn mesh on slopes, including projected Y at #50791 and
    // #51839 inside the crystal. Retain the true X/Z of the impact.
    if world.is_aral_lane()
        && (field::corpse_ticks(template).is_some()
            || matches!(
                template,
                Child::LyraSigil
                    | Child::LyraBulwark
                    | Child::LorelaiSplashdown
                    | Child::LorelaiFishFood
                    | Child::SkaarfGoop
                    | Child::ArdanArena
                    | Child::ArdanArenaWarningIndicator
                    | Child::YlvaTrap
                    | Child::YlvaShatteredFangTrap
            ))
    {
        let height = world.placement_height(point).unwrap_or_else(|| {
            f32::from_bits(halcyon_protocol::EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS)
        });
        [point.x, height, point.y]
    } else if field::corpse_ticks(template).is_some()
        || template == CombatChildTemplate::SkaarfGoop
        || matches!(
            template,
            CombatChildTemplate::LyraSigil
                | CombatChildTemplate::LyraBulwark
                | CombatChildTemplate::LorelaiSplashdown
                | CombatChildTemplate::LorelaiFishFood
        )
    {
        crate::replication::messages::movement_point(world, point)
    } else {
        [
            point.x,
            f32::from_bits(halcyon_protocol::EntitySpawnBody::GROUND_HEIGHT_BITS),
            point.y,
        ]
    }
}

fn child_buff_duration(definition: u16, lifetime: f32, armed_at: Option<u64>, tick: u64) -> f32 {
    match BuffDefinition::from_raw(definition) {
        Some(
            BuffDefinition::YlvaTrap
            | BuffDefinition::YlvaTrapArmed
            | BuffDefinition::Revealed
            | BuffDefinition::GloballyVisible
            | BuffDefinition::LyraSpiritFlame
            | BuffDefinition::LyraBulwark
            | BuffDefinition::LanceALandingIndicator
            | BuffDefinition::VaryaStrikeA
            | BuffDefinition::VaryaStrikeB
            | BuffDefinition::VaryaStrikeC
            | BuffDefinition::VaryaStrikeTalent
            | BuffDefinition::ReimSpawnA
            | BuffDefinition::ReimSpawnC
            | BuffDefinition::CelesteCoreCollapse
            | BuffDefinition::CelesteStarSpawn
            | BuffDefinition::SkaarfGoopPool
            | BuffDefinition::SkaarfGoopPoolOnFire
            | BuffDefinition::ArdanArena
            | BuffDefinition::ArdanArenaWarning
            | BuffDefinition::RonaRuptureWarning,
        ) => -1.0,
        Some(BuffDefinition::YlvaTrapArming) => armed_at.map_or(lifetime, |at| {
            at.saturating_sub(tick) as f32 / TICK_HZ as f32
        }),
        _ => lifetime,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_child_entity(
    frames: &mut AbilityTickFrames,
    world: &World,
    seats: &[Seat],
    views: &[View],
    state: &mut AbilityWireState,
    source: u32,
    source_idx: usize,
    caster_wire: u32,
    caster_team: u8,
    origin: Position,
    aim: Position,
    dir: (f32, f32),
    tick: u64,
    spec: ChildEntityWireSpec,
    simulation: Option<halcyon_sim::ActiveCombatChild>,
) {
    let armed_at = simulation.and_then(|child| child.armed_at);
    let pos = if spec.self_anchored { origin } else { aim };
    let Some(child_slot) = state.alloc_child_slot() else {
        return;
    };
    let child_actor = state.alloc_child_actor();
    let mut child_batch = Vec::with_capacity(3);
    if spec.template == CombatChildTemplate::ArdanArena {
        // #22707, #43714, #65985, #83772, #97760. Reset Blood for Blood
        // on formation, even if nobody is standing on the perimeter.
        let ability =
            ability_id_for_hero_slot(EntityTemplate::Ardan.as_raw(), DataAbilitySlot::B, 0);
        child_batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(ability),
            0.,
            CooldownMode::Set,
        ));
    }
    let dir = if spec.template == CombatChildTemplate::ArdanArenaWarningIndicator {
        world
            .actor_motion_direction(source)
            .map_or(dir, |[x, y]| (x, y))
    } else {
        dir
    };
    if spec.template == CombatChildTemplate::YlvaShatteredFangTrap {
        // Report each real talent mine once. Reconnecting restores the
        // child and its state without replaying Shattered Fang.
        let selector = lookup_hero_ability_slots_by_raw(EntityTemplate::Ylva.as_raw())
            .and_then(|slots| slots.index_of("Ability__Ylva__Talent_ShatteredFang"))
            .expect("Ylva AbilitySet");
        child_batch.push(Message::ability_target_used(
            caster_wire,
            u32::MAX,
            selector,
        ));
    }
    let owner = packets::ChildOwner::declared(views, source);
    child_batch.push(packets::spawn_child_entity(
        spec.template,
        child_actor,
        owner,
        child_slot,
        caster_team,
        child_position(world, spec.template, pos),
        dir,
    ));
    let mut primary_buff = None;
    let mut secondary_buff = None;
    if let Some(buff_def) = spec.primary_buff {
        let inst = state.alloc_buff();
        // Solo c65272bb: all 12 Baron A births use an untimed compact
        // marker. The child still expires normally and reconnects timed.
        let seconds = if state.queue == Some(KnownQueue::SoloBots)
            && world.is_5v5_enabled()
            && spec.template == CombatChildTemplate::BaronAWarning
            && buff_def == BuffDefinition::BaronAWarning.as_raw()
        {
            -1.0
        } else {
            child_buff_duration(buff_def, spec.duration_seconds, armed_at, tick)
        };
        if let Some(m) = packets::apply_buff_raw(child_actor, caster_wire, inst, buff_def, seconds)
        {
            child_batch.push(m);
            primary_buff = Some((buff_def, inst));
        }
    }
    if let Some(buff_def) = spec.secondary_buff {
        let inst = state.alloc_buff();
        if let Some(m) = packets::apply_buff_raw(
            child_actor,
            caster_wire,
            inst,
            buff_def,
            child_buff_duration(buff_def, spec.duration_seconds, armed_at, tick),
        ) {
            child_batch.push(m);
            secondary_buff = Some((buff_def, inst));
        }
    }
    let goop = spec.template == CombatChildTemplate::SkaarfGoop;
    let until = tick + seconds_to_ticks(spec.duration_seconds);
    let orbiting = spec.template == CombatChildTemplate::LyraBulwark
        && simulation.is_some_and(|c| c.active_phase);
    let ring = ring::Ring::for_child(spec.template, state, until, orbiting);
    let timed = if spec.template == CombatChildTemplate::ArdanArena {
        [BuffDefinition::DelayedKill, BuffDefinition::GloballyVisible]
            .map(|def| field::Timed::new(state, def, caster_wire, until))
            .into()
    } else if goop {
        vec![skaarf::reveal(state, child_actor, tick)]
    } else {
        celeste::effects(
            state,
            tick,
            spec.template,
            caster_wire,
            child_actor,
            spec.duration_seconds,
            armed_at,
        )
    };
    child_batch.extend(
        timed
            .iter()
            .filter_map(|effect| effect.message(child_actor, tick)),
    );
    let sigil = spec.template == CombatChildTemplate::LyraSigil;
    let sigil_recast = (sigil && world.entities.hp(source_idx) > 0.).then(|| {
        let instance = state.alloc_buff();
        child_batch.extend(lyra::detonate_available(caster_wire, instance));
        instance
    });
    let visibility = (sigil
        || goop
        || ring.is_some()
        || spec.template == CombatChildTemplate::ArdanArenaWarningIndicator
        || field::corpse_ticks(spec.template).is_some())
    .then(|| field::masks(world, spec.template, caster_team, pos, true, &timed));
    state.active_children.push(ActiveReconnectChild {
        ring,
        stage: field::Stage::Live,
        timed,
        simulation_id: simulation.map(|child| child.id),
        armed_at,
        template: spec.template,
        actor_id: child_actor,
        owner_id: source,
        owner,
        slot: child_slot,
        team: caster_team,
        pos,
        dir,
        primary_buff,
        secondary_buff,
        sigil_recast,
        visibility,
        expires_tick: until,
    });
    if let Some(ring) = ring {
        let child = state.active_children.last().unwrap();
        if orbiting {
            bulwark::start(child, world, &mut child_batch);
        }
        child_batch.extend(ring.create(child));
    }
    if goop && simulation.is_some_and(|c| c.active_phase) {
        let index = state.active_children.len() - 1;
        skaarf::ignite(
            state,
            index,
            tick,
            tick + seconds_to_ticks(spec.duration_seconds),
            armed_at,
            true,
            &mut child_batch,
        );
    }
    if let Some(masks) = visibility {
        masks.show(child_actor, None, &mut child_batch);
        if orbiting {
            bulwark::project(
                world,
                state.active_children.last().unwrap(),
                seats,
                views,
                frames,
                Some(child_batch),
            );
            return;
        }
        frames
            .cast_and_launch
            .push((TargetedDelivery::AllDeclared { actor: source }, child_batch));
        return;
    }
    let stealthed_trap = is_stealthed_trap_template(spec.template);
    for (seat_idx, view) in views.iter().enumerate() {
        let eligible = seats
            .get(seat_idx)
            .is_none_or(|seat| seat.scene_events_ready());
        if !eligible || view.slot(source).is_none() {
            continue;
        }
        let Some(viewer) = world.entities.get(seat_idx) else {
            continue;
        };
        let can_see = viewer.id == source
            || viewer.team == caster_team
            || world.visible_index(viewer.team, source_idx)
            || (!stealthed_trap && point_visible_to_team(world, viewer.team, pos));
        if can_see {
            frames
                .cast_and_launch
                .push((TargetedDelivery::PrivateSeat(seat_idx), child_batch.clone()));
        }
    }
    frames.cast_and_launch.push((
        TargetedDelivery::Observers {
            source,
            target: None,
        },
        child_batch,
    ));
}

/// Resolves a hero's verified `*KindredBuffs*` wire definition for a cast-level [`BuffKind`],
/// prioritizing hero-specific visual buffs across all playable heroes with verified generic fallbacks.
fn buff_kind_definition(caster_type_id: u16, kind: BuffKind) -> BuffDefinition {
    use EntityTemplate as Hero;
    if let Some(hero) = Hero::from_raw(caster_type_id) {
        let hero_specific = match (hero, kind) {
            // Priority 6 vertical-check heroes (Ringo, Blackfeather, Lance, Inara, Grumpjaw, Reim)
            (Hero::Ringo, BuffKind::AttackSpeed) => Some(BuffDefinition::RingoTwirlingSilver),
            (Hero::Blackfeather, BuffKind::Speed) => Some(BuffDefinition::BlackfeatherSpeedBoost),
            (Hero::Blackfeather, BuffKind::Barrier) => {
                Some(BuffDefinition::BlackfeatherSlashBarrier)
            }
            (Hero::Blackfeather, BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::BlackfeatherUltBonusDefense)
            }
            (Hero::Blackfeather, BuffKind::CleanseImmune) => Some(BuffDefinition::BlockDebuffs),
            (Hero::Lance, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::LanceEmpoweredAutoattackAvailable)
            }
            (Hero::Inara, BuffKind::Speed) => Some(BuffDefinition::InaraCSpeedBoost),
            (Hero::Grumpjaw, BuffKind::AttackSpeed) => Some(BuffDefinition::GrumpjawBFrenzy),
            (Hero::Grumpjaw, BuffKind::DamageReduction) => Some(BuffDefinition::GrumpjawPerkArmor),
            (Hero::Reim, BuffKind::FortifiedHealth) => Some(BuffDefinition::ReimPerkFrost),
            // Remaining playable & prototype heroes with verified KindredBuffs IDs
            (Hero::Adagio, BuffKind::HealOverTime) => Some(BuffDefinition::AdagioArcaneFireHeal),
            (Hero::Adagio, BuffKind::EmpowerAttacks) => Some(BuffDefinition::AdagioAgentOfWrath),
            (Hero::Adagio, BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::AdagioVerseOfJudgementFortifiedHealth)
            }
            (Hero::Alpha, BuffKind::Barrier) => Some(BuffDefinition::AlphaSelfDestruct),
            (Hero::Alpha, BuffKind::Speed) => Some(BuffDefinition::AlphaSelfDestructSelfSpeedBoost),
            (Hero::Anka, BuffKind::Speed) => Some(BuffDefinition::AnkaABlinkedSpeedBoost),
            (Hero::Anka, BuffKind::Untargetable) => Some(BuffDefinition::AnkaCIAmDashing),
            (Hero::Anka, BuffKind::EmpowerAttacks) => Some(BuffDefinition::AnkaPerkReady),
            (Hero::Baptiste, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::BaptistePerkEmpowered)
            }
            (Hero::Catherine, BuffKind::Speed) => {
                Some(BuffDefinition::CatherineMercilessPursuitSpeed)
            }
            (Hero::Catherine, BuffKind::Barrier) => Some(BuffDefinition::CatherineStormguard),
            (Hero::Catherine, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::CatherineMercilessPursuitStun)
            }
            (Hero::Fortress, BuffKind::Speed) => Some(BuffDefinition::FortressRally),
            (Hero::Fortress, BuffKind::FortifiedHealth) => Some(BuffDefinition::FortressCSteroid),
            (Hero::Grace, BuffKind::DamageReduction) => Some(BuffDefinition::GraceAGuardOmni),
            (Hero::Grace, BuffKind::HealOverTime) => Some(BuffDefinition::GraceCTargetWarmup),
            (Hero::Hero009, BuffKind::Barrier) => Some(BuffDefinition::KrulDeadMansRushBarrier),
            (Hero::Hero057, BuffKind::Barrier) => Some(BuffDefinition::Hero057PerkBarrier),
            (Hero::Hero057, BuffKind::DamageReduction) => Some(BuffDefinition::Hero057CSteroid),
            (Hero::Idris, BuffKind::Barrier) => Some(BuffDefinition::IdrisABarrier),
            (Hero::Idris, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::IdrisAEmpoweredAttackAvailable)
            }
            (Hero::Ishtar, BuffKind::EmpowerAttacks | BuffKind::AttackSpeed) => {
                Some(BuffDefinition::IshtarPassiveBAttackSpeed)
            }
            (Hero::Karas, BuffKind::Speed) => Some(BuffDefinition::KarasWindBlur),
            (Hero::Kensei, BuffKind::Barrier) => {
                Some(BuffDefinition::KenseiPassiveBehaviorsBarrier)
            }
            (Hero::Kensei, BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::KenseiBFortifiedHealth)
            }
            (Hero::Koshka, BuffKind::Speed) => Some(BuffDefinition::KoshkaHeroicPerkBloodRush),
            (Hero::Koshka, BuffKind::Barrier) => Some(BuffDefinition::KoshkaBBarrier),
            (Hero::Koshka, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::KoshkaTwirlEmpoweredAttacks)
            }
            (Hero::Lorelai, BuffKind::Barrier) => Some(BuffDefinition::LorelaiWaterShield),
            (Hero::Lyra, BuffKind::HealOverTime) => Some(BuffDefinition::LyraSpiritFlameHeal),
            (Hero::Malene, BuffKind::Barrier) => Some(BuffDefinition::MaleneB1MirrorsBlessing),
            (Hero::Malene, BuffKind::Untargetable) => Some(BuffDefinition::MaleneB2ShadowWalk),
            (Hero::Malene, BuffKind::FormSwap) => Some(BuffDefinition::MaleneDarkForm),
            (Hero::Malene, BuffKind::EmpowerAttacks) => Some(BuffDefinition::MaleneLightEmpAttack),
            (Hero::Ozo, BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::OzoAcrobounceFortifiedHealth)
            }
            (Hero::Petal, BuffKind::StatBoost) => Some(BuffDefinition::PetalBAmp),
            (Hero::Reza, BuffKind::EmpowerAttacks) => Some(BuffDefinition::RezaBEmpoweredAttack),
            (Hero::Reza, BuffKind::FortifiedHealth) => Some(BuffDefinition::RezaCNetherform),
            (Hero::Rona, BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::RonaRupturedGroundFortifiedHealth)
            }
            (Hero::Samuel, BuffKind::HealOverTime) => {
                Some(BuffDefinition::SamuelBStandingInDarkField)
            }
            (Hero::Samuel, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::SamuelEmpoweredAttackAvailable)
            }
            (Hero::Saw, BuffKind::Speed) => Some(BuffDefinition::SawRoadieRun),
            (Hero::Saw, BuffKind::EmpowerAttacks) => Some(BuffDefinition::SawStrafe),
            (Hero::Saw, BuffKind::AttackSpeed) => Some(BuffDefinition::SawHeroicPerkSpinUp),
            (Hero::Skaarf, BuffKind::Barrier | BuffKind::FortifiedHealth) => {
                Some(BuffDefinition::SkaarfUltFortifiedHealth)
            }
            (Hero::Tony, BuffKind::DamageReduction) => Some(BuffDefinition::TonyBDamageReduction),
            (Hero::Varya, BuffKind::Barrier) => Some(BuffDefinition::VaryaBBarrier),
            (Hero::Viola, BuffKind::Barrier) => Some(BuffDefinition::ViolaAShield),
            (Hero::Viola, BuffKind::CleanseImmune) => Some(BuffDefinition::ViolaCleanseSpd),
            (Hero::Warhawk, BuffKind::EmpowerAttacks) => {
                Some(BuffDefinition::WarhawkEnhancedBasicAttack)
            }
            (Hero::Yates, BuffKind::FortifiedHealth) => Some(BuffDefinition::YatesCUntouchable),
            _ => None,
        };
        if let Some(def) = hero_specific {
            return def;
        }
    }
    match kind {
        BuffKind::Speed => BuffDefinition::FlatSpeedBoost,
        BuffKind::AttackSpeed => BuffDefinition::TalentBonusAttackSpeed,
        BuffKind::Barrier => BuffDefinition::ItemProtectorContractBarrier,
        BuffKind::FortifiedHealth => BuffDefinition::ItemSlumberingHuskFortifiedHealth,
        BuffKind::Stealth => BuffDefinition::Stealth,
        BuffKind::Untargetable => BuffDefinition::Untargetable,
        BuffKind::EmpowerAttacks => BuffDefinition::ItemAftershockAttackBuff,
        BuffKind::HealOverTime => BuffDefinition::BlitzRegeneration,
        BuffKind::Stasis => BuffDefinition::Stasis,
        BuffKind::DamageReduction => BuffDefinition::TalentBonusDefense,
        BuffKind::StatBoost => BuffDefinition::TalentBonusDamageAttackSpeed,
        BuffKind::CleanseImmune => BuffDefinition::Cleanse,
        BuffKind::FormSwap => BuffDefinition::MaleneDarkForm,
    }
}

/// Upgrades a generic simulation [`SimBuffKind`] into the hero's exact verified `*KindredBuffs*`
/// wire definition when available.
fn resolve_sim_buff_for_actor(
    world: &World,
    target_id: u32,
    source_id: u32,
    kind: SimBuffKind,
) -> Option<BuffDefinition> {
    if inara::local_jump_check(world, kind) {
        return None;
    }
    if kind == SimBuffKind::Sleep
        && world
            .entities
            .iter_views()
            .any(|actor| actor.id == source_id && actor.type_id == EntityTemplate::Samuel.as_raw())
    {
        return Some(BuffDefinition::SamuelNightmare);
    }
    if kind == SimBuffKind::Stealth {
        return Some(
            world
                .entities
                .iter()
                .position(|e| e.id == target_id)
                .and_then(|idx| world.active_stealth(idx))
                .map_or(BuffDefinition::Stealth, |stealth| {
                    match stealth.source.kind {
                        StealthKind::TakaSmokeBomb => BuffDefinition::TakaSmokeBombInvisibility,
                        StealthKind::KestrelCamouflage => BuffDefinition::KestrelStealth,
                        StealthKind::FlickerBrush => BuffDefinition::FlickerBrushStealth,
                        StealthKind::FlickerUltimate => BuffDefinition::FlickerCStealth,
                    }
                }),
        );
    }
    let source_type_id = world
        .entities
        .iter_views()
        .find(|e| e.id == source_id)
        .or_else(|| world.entities.iter_views().find(|e| e.id == target_id))
        .map(|e| e.type_id);
    if let Some(type_id) = source_type_id {
        let hero = EntityTemplate::from_raw(type_id);
        // The generic pool has neither the number of heroes hit by A
        // nor the remaining channel time of C. Each has its own event.
        if hero == Some(EntityTemplate::Rona)
            && kind == SimBuffKind::FortifiedHealth
            && target_id == source_id
        {
            return None;
        }
        let mapped_kind = match kind {
            SimBuffKind::AttackSpeedBoost => Some(BuffKind::AttackSpeed),
            SimBuffKind::MoveSpeedBoost => Some(BuffKind::Speed),
            SimBuffKind::Barrier => Some(BuffKind::Barrier),
            SimBuffKind::FortifiedHealth => Some(BuffKind::FortifiedHealth),
            SimBuffKind::DamageReduction => Some(BuffKind::DamageReduction),
            SimBuffKind::EmpowerAttacks => Some(BuffKind::EmpowerAttacks),
            SimBuffKind::StatBoost => Some(BuffKind::StatBoost),
            SimBuffKind::HealOverTime => Some(BuffKind::HealOverTime),
            SimBuffKind::Unstoppable | SimBuffKind::Cleanse => Some(BuffKind::CleanseImmune),
            SimBuffKind::Untargetable => Some(BuffKind::Untargetable),
            SimBuffKind::Stasis => Some(BuffKind::Stasis),
            _ => None,
        };
        if let Some(bk) = mapped_kind {
            // Hero-specific passive/ability buffs that already carry the full visual/UI package:
            // suppress redundant parallel generic mirrors (`#266` official baseline verification).
            // - Ringo B (`Twirling Silver`, 381) already includes its move-speed visual (`21`).
            // - Glaive Bloodsong (`411`) already represents the stack bonus (`StatBoost`, 5).
            // - Taka Ki (`502`) & Kaku (`507`) already cover self `StatBoost` (`5`) and `FlatSpeedBoost` (`21`).
            if hero == Some(EntityTemplate::Ringo) && kind == SimBuffKind::MoveSpeedBoost {
                return None;
            }
            if hero == Some(EntityTemplate::Glaive) && kind == SimBuffKind::StatBoost {
                return None;
            }
            if hero == Some(EntityTemplate::Sayoc)
                && target_id == source_id
                && matches!(kind, SimBuffKind::StatBoost | SimBuffKind::MoveSpeedBoost)
            {
                return None;
            }
            if hero == Some(EntityTemplate::Malene) && kind == SimBuffKind::EmpowerAttacks {
                return Some(if world.kit_form(target_id) == 0 {
                    BuffDefinition::MaleneLightEmpAttack
                } else {
                    BuffDefinition::MaleneDarkEmpAttack
                });
            }
            if hero == Some(EntityTemplate::Idris) && kind == SimBuffKind::EmpowerAttacks {
                return Some(if world.idris_unlocked_paths(target_id).1 {
                    BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                } else {
                    BuffDefinition::IdrisAEmpoweredAttackAvailable
                });
            }
            return Some(buff_kind_definition(type_id, bk));
        }
        // Hero-specific CC visuals (Root / Slow) from the verified KindredBuffs table.
        if let Some(hero) = hero {
            match (hero, kind) {
                (EntityTemplate::Ringo, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::RingoAchillesShotSlow);
                }
                (EntityTemplate::Phinn, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::PhinnGroundSlamSlow);
                }
                (EntityTemplate::Reim, SimBuffKind::Root) => {
                    return Some(BuffDefinition::ReimImmobilize);
                }
                (EntityTemplate::Reim, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::ReimFrostSlow);
                }
                (EntityTemplate::Lance, SimBuffKind::Root) => {
                    return Some(BuffDefinition::LanceImmobilize);
                }
                (EntityTemplate::Inara, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::InaraASlow);
                }
                (EntityTemplate::Grumpjaw, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::GrumpjawABiteSlow);
                }
                (EntityTemplate::Gwen, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::GwenSlow);
                }
                (EntityTemplate::Adagio, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::AdagioArcaneFireSlow);
                }
                (EntityTemplate::Skaarf, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::SkaarfGoopPoolSlow);
                }
                (EntityTemplate::Hero009, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::KrulShadowsEmpowerMeSlow);
                }
                (EntityTemplate::Ardan, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::ArdanASlow);
                }
                (EntityTemplate::Fortress, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::FortressSlow);
                }
                (EntityTemplate::Alpha, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::AlphaASlow);
                }
                (EntityTemplate::Ozo, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::OzoBounceSlow);
                }
                (EntityTemplate::Flicker, SimBuffKind::Root) => {
                    return Some(BuffDefinition::FlickerAImmobilize);
                }
                (EntityTemplate::Flicker, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::FlickerBSlow);
                }
                (EntityTemplate::Baptiste, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::BaptisteACc);
                }
                (EntityTemplate::Kensei, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::KenseiASlow);
                }
                (EntityTemplate::Yates, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::YatesCSlow);
                }
                (EntityTemplate::Leo, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::LeoBSlow);
                }
                (EntityTemplate::Leo, SimBuffKind::Root) => {
                    return Some(BuffDefinition::LeoBRoot);
                }
                (EntityTemplate::Shin, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::ShinBSlow);
                }
                (EntityTemplate::Shin, SimBuffKind::Root) => {
                    return Some(BuffDefinition::ShinBRoot);
                }
                _ => {}
            }
        }
    }
    sim_buff_to_wire(kind)
}

fn is_vertical_slice_hero(type_id: u16) -> bool {
    matches!(
        EntityTemplate::from_raw(type_id),
        Some(
            EntityTemplate::Sayoc
                | EntityTemplate::Baron
                | EntityTemplate::Kestrel
                | EntityTemplate::Sanfeng
                | EntityTemplate::Glaive
                | EntityTemplate::Phinn
        )
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_legacy_cast_buffs(
    batch: &mut Vec<Message>,
    state: &mut AbilityWireState,
    caster_id: u32,
    caster_wire: u32,
    caster_type_id: u16,
    caster_team: u8,
    target_id: Option<u32>,
    target_idx: Option<usize>,
    tick: u64,
    entities: &Actors<'_>,
    buffs: &[BuffWireSpec],
) {
    // The 6 vertical-slice heroes drive buffs authoritatively through `CombatEvent::BuffApplied`.
    if is_vertical_slice_hero(caster_type_id) {
        return;
    }
    for &b in buffs {
        let dur_ticks = seconds_to_ticks(b.duration);
        let mut recipients: Vec<(u32, u32)> = Vec::new();
        match b.target {
            BuffTarget::SelfCaster => recipients.push((caster_id, caster_wire)),
            BuffTarget::AllyOrSelf => {
                if let (Some(tid), Some(tidx)) = (target_id, target_idx)
                    && entities[tidx].team == caster_team
                {
                    recipients.push((tid, u32::from(wire_id(tid))));
                } else {
                    recipients.push((caster_id, caster_wire));
                }
            }
            BuffTarget::AllAllies => {
                for e in entities.iter_views() {
                    if e.kind == Kind::Hero && e.team == caster_team && e.hp() > 0.0 {
                        recipients.push((e.id, u32::from(wire_id(e.id))));
                    }
                }
                if recipients.is_empty() {
                    recipients.push((caster_id, caster_wire));
                }
            }
            BuffTarget::EnemyTarget => {
                if let (Some(tid), Some(tidx)) = (target_id, target_idx)
                    && entities[tidx].team != caster_team
                {
                    recipients.push((tid, u32::from(wire_id(tid))));
                }
            }
        }
        for (recv_id, recv_wire) in recipients {
            // All 57 modern HeroKit heroes drive `0x043E` buffs authoritatively through
            // `CombatEvent::BuffApplied`/`BuffRemoved` (and `MaleneDarkForm` via
            // `sync_dual_form_override`). Never spray speculative duplicate/phantom `0x043E`
            // buffs from `on_cast`; retain only explicit stat-undo deltas and one-shot flyouts.
            let instance = None;
            // `StatBlock[18]` (move speed across all layers) is exclusively synchronized by
            // Track 2 `ClientActorMirror::reconcile_move_speed`; never emit duplicate `0x041C[18]`
            // add/undo deltas from `hero_wire`.
            let stat_undo = b.stat.and_then(|(stat, delta)| {
                let native_stat = profiles::to_native_stat(stat);
                if native_stat.wire_index() == NativeItemStat::MoveSpeedFlat.wire_index() {
                    return None;
                }
                batch.push(packets::attribute_delta(
                    recv_wire,
                    caster_wire,
                    native_stat,
                    delta,
                ));
                Some((recv_wire, native_stat, -delta))
            });
            if instance.is_some() || stat_undo.is_some() {
                state.legacy_buffs.push(ActiveLegacyBuff {
                    target_id: recv_id,
                    target_wire: recv_wire,
                    instance,
                    expires_tick: tick + dur_ticks,
                    stat_undo,
                });
            }
            if let Some(fly) = b.flyout
                && let Some(m) = packets::flyout(recv_wire, profiles::to_flyout(fly), caster_wire)
            {
                batch.push(m);
            }
        }
    }
}

fn sync_dual_form_override(
    batch: &mut Vec<Message>,
    state: &mut AbilityWireState,
    actor_id: u32,
    actor_wire: u32,
    type_id: u16,
    current_form: u8,
) -> bool {
    if type_id != EntityTemplate::Malene.as_raw() {
        return false;
    }
    let prev = *state.last_form.get(&actor_id).unwrap_or(&0);
    if prev == current_form {
        return false;
    }
    state.last_form.insert(actor_id, current_form);
    if current_form != 0 {
        if let Some(old_inst) = state.malene_dark_form_buff.remove(&actor_id)
            && let Some(m) = packets::end_buff(actor_wire, old_inst, false)
        {
            batch.push(m);
        }
        let inst = state.alloc_buff();
        if let Some(m) = packets::apply_buff(
            actor_wire,
            actor_wire,
            inst,
            BuffDefinition::MaleneDarkForm,
            -1.0,
        ) {
            batch.push(m);
            state.malene_dark_form_buff.insert(actor_id, inst);
        }
        for (primary, shadow) in [(0u32, 1u32), (2, 3), (4, 5)] {
            batch.push(packets::override_ability(actor_wire, primary, shadow, 0));
        }
    } else {
        if let Some(old_inst) = state.malene_dark_form_buff.remove(&actor_id)
            && let Some(m) = packets::end_buff(actor_wire, old_inst, false)
        {
            batch.push(m);
        }
        for primary in [0u32, 2, 4] {
            batch.push(packets::clear_override(actor_wire, primary));
        }
    }
    true
}

/// Synchronizes Idris Divergent Paths (`Talent_Idris_PathOfTheSeeker` `def=839` or `>= 100` WP/CP)
/// onto the wire:
/// - Path buff: `822` (`WeaponPath`), `823` (`CrystalPath`), or `824` (`HybridPath`) with `-1.0`
/// - WP Blink unlock: `0x041A(idris, 0 -> 2)` (`Ability__Idris__A` -> `Ability__Idris__A_Blink`)
/// - ARAL 01: Crystal Path uses direct basic attack plays without AA overrides.
fn sync_idris_divergent_paths(
    batch: &mut Vec<Message>,
    state: &mut AbilityWireState,
    actor_id: u32,
    actor_wire: u32,
    wp_unlocked: bool,
    cp_unlocked: bool,
) {
    let prev = state
        .idris_paths
        .get(&actor_id)
        .copied()
        .unwrap_or_default();
    if prev.wp_unlocked == wp_unlocked && prev.cp_unlocked == cp_unlocked {
        return;
    }
    let desired_buff = match (wp_unlocked, cp_unlocked) {
        (true, true) => Some(BuffDefinition::IdrisPerkHybridPath),
        (true, false) => Some(BuffDefinition::IdrisPerkWeaponPath),
        (false, true) => Some(BuffDefinition::IdrisPerkCrystalPath),
        (false, false) => None,
    };
    let next_path_buff = match (prev.path_buff, desired_buff) {
        (Some((old_def, old_inst)), Some(new_def)) if old_def == new_def => {
            Some((old_def, old_inst))
        }
        (old, new) => {
            if let Some((_, old_inst)) = old
                && let Some(m) = packets::end_buff(actor_wire, old_inst, false)
            {
                batch.push(m);
            }
            if prev.cp_unlocked && !cp_unlocked {
                batch.push(attack_range_change(
                    actor_wire,
                    -halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS,
                ));
            }
            if let Some(new_def) = new {
                let inst = state.alloc_buff();
                packets::apply_buff(actor_wire, actor_wire, inst, new_def, -1.0).map(|m| {
                    batch.push(m);
                    (new_def, inst)
                })
            } else {
                None
            }
        }
    };
    idris::restore_path(
        batch,
        actor_wire,
        wp_unlocked && !prev.wp_unlocked,
        cp_unlocked && !prev.cp_unlocked,
    );
    if !wp_unlocked && prev.wp_unlocked {
        batch.push(packets::clear_override(actor_wire, 0));
    }
    if wp_unlocked || cp_unlocked || next_path_buff.is_some() {
        state.idris_paths.insert(
            actor_id,
            IdrisPathWireState {
                wp_unlocked,
                cp_unlocked,
                path_buff: next_path_buff,
            },
        );
    } else {
        state.idris_paths.remove(&actor_id);
    }
}

fn sync_rona_whirlwind(
    state: &mut AbilityWireState,
    batch: &mut Vec<Message>,
    id: u32,
    whirlwind_state: Option<(u32, Option<f32>)>,
) {
    let wire = u32::from(wire_id(id));
    let Some((stacks, tail)) = whirlwind_state else {
        if let Some(previous) = state.rona_whirlwinds.remove(&id) {
            if previous.channeling {
                batch.extend(packets::end_buff(wire, previous.whirlwind, false));
            }
            batch.extend(packets::end_buff(wire, previous.fortification, false));
        }
        return;
    };
    if !state.rona_whirlwinds.contains_key(&id) {
        let whirlwind = state.alloc_buff();
        let fortification = state.alloc_buff();
        if tail.is_none() {
            batch.extend(packets::apply_buff(
                wire,
                wire,
                whirlwind,
                BuffDefinition::RonaWhirlwind,
                -1.0,
            ));
        }
        batch.extend(packets::apply_buff(
            wire,
            wire,
            fortification,
            BuffDefinition::RonaWhirlwindFortification,
            tail.unwrap_or(-1.0),
        ));
        state.rona_whirlwinds.insert(
            id,
            RonaWhirlwindWire {
                whirlwind,
                fortification,
                stacks: 1,
                channeling: tail.is_none(),
            },
        );
    }
    let previous = state.rona_whirlwinds.get_mut(&id).unwrap();
    if stacks != previous.stacks {
        previous.stacks = stacks;
        batch.extend(
            BuffStack {
                target: wire,
                instance: previous.fortification,
                count: stacks,
                suffix: &[],
            }
            .to_message()
            .ok(),
        );
    }
    if previous.channeling
        && let Some(secs) = tail
    {
        previous.channeling = false;
        batch.extend(packets::end_buff(wire, previous.whirlwind, false));
        batch.extend(
            BuffMutation {
                target: wire,
                instance: previous.fortification,
                change: BuffChange::Duration(secs),
                padding: &[],
            }
            .to_message()
            .ok(),
        );
    }
}

fn collect_rona_whirlwinds(
    world: &World,
    state: &mut AbilityWireState,
    batches: &mut BTreeMap<u32, Vec<Message>>,
) {
    for actor in world
        .entities
        .iter_views()
        .filter(|actor| actor.type_id == EntityTemplate::Rona.as_raw())
    {
        let whirlwind = world.rona_whirlwind_buffs(actor.id);
        if whirlwind.is_some() || state.rona_whirlwinds.contains_key(&actor.id) {
            sync_rona_whirlwind(
                state,
                batches.entry(actor.id).or_default(),
                actor.id,
                whirlwind,
            );
        }
    }
}

// ARAL-01 and ARAL-09 use the same point for the first move and its
// child. Only the ordinary movement sub-ability plays on a second dash.
pub(in crate::abilities) fn varya_dash_messages(
    source: u32,
    point: Position,
    phase: halcyon_sim::ArcRecursionPhase,
) -> Vec<Message> {
    use halcyon_sim::ArcRecursionPhase;
    let slots = lookup_hero_ability_slots_by_raw(EntityTemplate::Varya.as_raw()).unwrap();
    let play = |ability| {
        Message::ability_point_used(
            u32::from(wire_id(source)),
            [point.x, 0.0, point.y],
            slots.index_of(ability).expect("Varya AbilitySet"),
        )
    };
    let mut actions = Vec::with_capacity(2);
    if phase != ArcRecursionPhase::Redash {
        actions.push(play("Ability__Varya__B_Move"));
    }
    actions.push(play(match phase {
        ArcRecursionPhase::Charged => "Ability__Varya__B_Move_Charged",
        ArcRecursionPhase::Early | ArcRecursionPhase::Redash => "Ability__Varya__B_Move_Default",
    }));
    actions
}

/// CE ARAL 01/09/10: each Idris A dash and Varya spear plays the outer ability
/// followed by a distinct sub-ability at the identical point before the launch.
pub(in crate::abilities) fn point_sub_ability(
    world: &World,
    source: u32,
    type_id: u16,
    slot: AbilitySlot,
    play: &Message,
) -> Option<Message> {
    if slot != AbilitySlot::A || !play.is(halcyon_protocol::Opcode::PlayPointAbility) {
        return None;
    }
    let ability = match EntityTemplate::from_raw(type_id)? {
        EntityTemplate::Idris => "Ability__Idris__A_Dash",
        EntityTemplate::Varya if world.varya_quick_spear_ready(source) => "Ability__Varya__A_Quick",
        EntityTemplate::Varya => "Ability__Varya__A_Default",
        _ => return None,
    };
    let primary = halcyon_protocol::PlayPointAbilityBody::read_body(&play.body).ok()?;
    let slots = lookup_hero_ability_slots_by_raw(type_id)?;
    if primary.selector != slots.a {
        return None;
    }
    Some(Message::ability_point_used(
        primary.actor,
        primary.coordinates,
        slots.index_of(ability)?,
    ))
}

fn resolve_cast_parts(
    spec: &SlotWireSpec,
    recast_mode: bool,
) -> (Option<ProjectileWireSpec>, &'static [BuffWireSpec]) {
    if recast_mode && let Some(recast) = spec.recast {
        return (recast.projectile, recast.buffs);
    }
    (spec.projectile, spec.buffs)
}

#[allow(clippy::too_many_arguments)]
fn collect_cast_release_followup(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    scope: ProjectileScope,
    source: u32,
    slot: AbilitySlot,
    target: CastTarget,
    role: Option<CatalogSlotRole>,
    legacy_projectiles: &[halcyon_sim::CastProjectile],
    sim_spawned_projectile: bool,
    emit_play_animation: bool,
    frames: &mut AbilityTickFrames,
) {
    let Some(idx) = world.entities.iter().position(|e| e.id == source) else {
        return;
    };
    let Some(actor) = world.entities.get_view(idx) else {
        return;
    };
    if actor.type_id == EntityTemplate::Rona.as_raw()
        && slot == AbilitySlot::C
        && !world.rona_whirlwind_active(source)
    {
        collect_cancel_cleanup(world, state, source, Some(slot), frames);
        return;
    }
    let Some(profile) = hero_wire_profile(actor.type_id) else {
        return;
    };
    let rank = actor.ability_ranks()[sim_slot_idx(slot)];

    let tick = world.tick;
    let new_form = world.kit_form(source);
    let prev_form = *state.last_form.get(&source).unwrap_or(&0);
    let cast_form = if actor.type_id == EntityTemplate::Malene.as_raw()
        && slot == AbilitySlot::C
        && prev_form != new_form
    {
        prev_form
    } else {
        new_form
    };
    let slot_spec = profile.slot(data_slot(slot), cast_form);
    let ability_id = ability_id_for_hero_slot(actor.type_id, data_slot(slot), cast_form);
    let cd_seconds =
        effective_wire_cooldown(world, source, actor.type_id, slot, cast_form, rank, tick);
    let caster_wire = u32::from(wire_id(source));
    let ammo_now = (slot_spec.has_charges && multiple_charges(world, source, slot))
        .then(|| world.kit_ammo(source, slot));
    let primary_selector =
        catalog::primary_selector(actor.type_id, slot).unwrap_or(sim_slot_idx(slot) as u8);
    let range = world
        .effective_cast_range(source, slot)
        .or_else(|| slot_spec.projectile.map(|p| p.range))
        .or_else(|| slot_spec.motion.map(|m| m.range))
        .unwrap_or(6.0);

    let recast_active = matches!(role, Some(CatalogSlotRole::Recast(_)))
        || state
            .recasts
            .iter()
            .any(|r| r.caster_id == source && r.slot == slot && r.expires_tick > tick);

    let (aim_pos, tid, tidx) = target_point(
        &world.entities,
        actor.position(),
        actor.team,
        source,
        range,
        target,
        state,
    );
    let dir = unit_dir_or_default(actor.position(), aim_pos, actor.team, state, source);
    let aim_pos = if actor.type_id == EntityTemplate::Lance.as_raw() && slot == AbilitySlot::A {
        lance::landing_point(actor.position(), dir)
    } else {
        aim_pos
    };
    state.last_dir.insert(source, dir);
    state.last_pos.insert(source, actor.position());

    let mut batch = Vec::new();
    if emit_play_animation && scope != ProjectileScope::Aral {
        let pending_reply = seats.get(idx).and_then(|seat| {
            seat.native_abilities
                .catalog_cast
                .as_ref()
                .filter(|p| p.source == source && p.slot == slot)
                .map(|p| p.reply.clone())
        });
        if let Some(reply) = pending_reply
            .or_else(|| state.automated_cast_message(world, source, actor.type_id, slot, target))
        {
            let followup = point_sub_ability(world, source, actor.type_id, slot, &reply);
            let point = reply.is(crate::Opcode::PlayPointAbility);
            if point
                && plays_on_release(actor.type_id, slot, target)
                && let Ok(play) = halcyon_protocol::PlayPointAbilityBody::read_body(&reply.body)
                && matches!(
                    (EntityTemplate::from_raw(actor.type_id), slot),
                    (Some(EntityTemplate::Lyra), AbilitySlot::A)
                        | (Some(EntityTemplate::Lorelai), AbilitySlot::B)
                )
            {
                state.primary_aim.insert(source, play.coordinates);
            }
            batch.push(reply);
            if actor.type_id == EntityTemplate::Lorelai.as_raw() {
                field::reveal_cast(source, actor.position(), state, &mut batch);
            }
            if actor.type_id == EntityTemplate::Lyra.as_raw()
                && point
                && matches!(slot, AbilitySlot::A | AbilitySlot::C)
            {
                batch.push(Message::position(
                    wire_id(source),
                    actor.position().x,
                    actor.position().y,
                ));
            }
            batch.extend(followup);
        }
    }

    if scope != ProjectileScope::Aral
        && actor.type_id == EntityTemplate::Alpha.as_raw()
        && slot == AbilitySlot::C
    {
        alpha::activate(world, state, source, &mut batch);
    }
    if actor.type_id == EntityTemplate::Baptiste.as_raw()
        && (slot != AbilitySlot::A || (scope != ProjectileScope::Aral && emit_play_animation))
    {
        match slot {
            AbilitySlot::A | AbilitySlot::C => {
                baptiste::cast(source, actor.position(), state, &mut batch)
            }
            AbilitySlot::B => baptiste::cast_ordained(source, state, &mut batch),
        }
    }
    let (proj_spec, buff_specs) = resolve_cast_parts(slot_spec, recast_active);

    // 1. Legacy projectile fallback ONLY if `CombatEvent::ProjectileSpawned` did not fire
    //    AND the hero slot actually owns a verified client projectile factory `0..=237`.
    let scheduled_projectile = slot == AbilitySlot::C
        && matches!(
            EntityTemplate::from_raw(actor.type_id),
            Some(EntityTemplate::Warhawk | EntityTemplate::Karas | EntityTemplate::Baptiste)
        );
    let field_spell = match (EntityTemplate::from_raw(actor.type_id), slot) {
        (Some(EntityTemplate::Lorelai), AbilitySlot::B) => {
            Some(halcyon_sim::ProjectileDefinition::LorelaiSplashdown)
        }
        (Some(EntityTemplate::Lyra), AbilitySlot::A) => {
            Some(halcyon_sim::ProjectileDefinition::LyraImperialSigil)
        }
        _ => None,
    };
    if let Some(definition) = field_spell
        && matches!(target, CastTarget::Point(_))
    {
        let coordinates = state
            .primary_aim
            .remove(&source)
            .unwrap_or([aim_pos.x, 0., aim_pos.y]);
        state
            .field_launches
            .push(field::Launch::new(tick, source, definition, coordinates));
    }
    if !scheduled_projectile
        && field_spell.is_none()
        && actor.type_id != EntityTemplate::Caine.as_raw()
        && actor.type_id != EntityTemplate::Varya.as_raw()
        && !(actor.type_id == EntityTemplate::Skye.as_raw() && slot == AbilitySlot::A)
        && !sim_spawned_projectile
        && !(actor.type_id == EntityTemplate::Vox.as_raw() && slot == AbilitySlot::A)
        && let Some(spec) = proj_spec
        && let Some(operand) = hero_slot_projectile_def_idx(actor.type_id, data_slot(slot))
    {
        let base_muzzle = slot_spec.muzzle_hash();
        let returning = matches!(
            spec.kind,
            ProjectileKind::Directed {
                returning: true,
                ..
            }
        );
        if legacy_projectiles.is_empty() {
            let proj_id = state.projectile_ids.allocate();
            let (profile_word, baron_tube_instance) =
                state.projectile_muzzle(source, operand, base_muzzle);
            let payload = match spec.kind {
                ProjectileKind::Directed { .. } => PendingProjectilePayload::Directed {
                    origin: actor.position(),
                    direction: [dir.0, dir.1],
                    speed_override: wire_speed_override_for_directed(operand, spec.speed),
                },
                ProjectileKind::Point => PendingProjectilePayload::Point {
                    height: packets::GROUND_Y,
                    destination: aim_pos,
                    param: wire_point_param(operand, spec.radius),
                },
                ProjectileKind::Tracked => PendingProjectilePayload::Tracked {
                    origin_actor: None,
                    target_id: if operand == GLAIVE_A_PROJ_DEF {
                        Some(source)
                    } else {
                        tid
                    },
                    speed: 0.0,
                },
            };
            let audience = emit_projected_projectile(
                frames,
                views,
                seats,
                world,
                scope,
                PendingProjectileFire {
                    source,
                    proj_id,
                    profile_word,
                    baron_tube_instance,
                    operand,
                    payload,
                },
            );
            let flight_dist = if returning {
                spec.range * 2.0
            } else {
                spec.range
            };
            let flight_ticks =
                seconds_to_ticks((flight_dist / spec.speed.max(1.0)).clamp(0.15, 6.0));
            if operand != BARON_A_PROJ_DEF {
                state.untracked_projectiles.push(ActiveUntrackedProjectile {
                    audience,
                    wire_id: proj_id,
                    caster_id: source,
                    origin: actor.position(),
                    dir,
                    range: spec.range,
                    end_tick: tick + flight_ticks,
                    returning,
                });
            }
        } else {
            for shot in legacy_projectiles {
                let proj_id = state.projectile_ids.allocate();
                let (profile_word, baron_tube_instance) =
                    state.projectile_muzzle(source, operand, base_muzzle);
                let (shot_aim, shot_dir, shot_tid) = match shot.target {
                    CastTarget::Point(p) => (
                        p,
                        unit_dir_or_default(actor.position(), p, actor.team, state, source),
                        None,
                    ),
                    CastTarget::Entity(id) => (aim_pos, dir, Some(id)),
                    CastTarget::SelfCast => (aim_pos, dir, Some(source)),
                };
                let payload = match spec.kind {
                    ProjectileKind::Directed { .. } => PendingProjectilePayload::Directed {
                        origin: actor.position(),
                        direction: [shot_dir.0, shot_dir.1],
                        speed_override: wire_speed_override_for_directed(operand, spec.speed),
                    },
                    ProjectileKind::Point => PendingProjectilePayload::Point {
                        height: packets::GROUND_Y,
                        destination: shot_aim,
                        param: wire_point_param(operand, spec.radius),
                    },
                    ProjectileKind::Tracked => PendingProjectilePayload::Tracked {
                        origin_actor: None,
                        target_id: if operand == GLAIVE_A_PROJ_DEF {
                            Some(source)
                        } else {
                            shot_tid
                        },
                        speed: 0.0,
                    },
                };
                let audience = emit_projected_projectile(
                    frames,
                    views,
                    seats,
                    world,
                    scope,
                    PendingProjectileFire {
                        source,
                        proj_id,
                        profile_word,
                        baron_tube_instance,
                        operand,
                        payload,
                    },
                );
                state.track_projectile(
                    shot.id,
                    operand,
                    proj_id,
                    actor.position(),
                    returning,
                    audience,
                );
            }
        }
    }

    // 2. Combat child entities (`0x03F2`: Baron A/C, Kestrel B, Lance A, Celeste A/B, etc.).
    if let Some(child_spec) = slot_spec.child_entity.filter(|spec| {
        !matches!(
            spec.template,
            CombatChildTemplate::CelesteStar
                | CombatChildTemplate::CelesteCore
                | CombatChildTemplate::ReimA
                | CombatChildTemplate::ReimC
                | CombatChildTemplate::YlvaTrap
                | CombatChildTemplate::PetalSeed
                | CombatChildTemplate::SamuelDarkField
                | CombatChildTemplate::SamuelNightmareWarning
                | CombatChildTemplate::LyraBulwark
                | CombatChildTemplate::LyraPortal
                | CombatChildTemplate::LorelaiFishFood
                | CombatChildTemplate::MaleneShadowBurst
                | CombatChildTemplate::WarhawkCWarning
        )
    }) {
        emit_child_entity(
            frames,
            world,
            seats,
            views,
            state,
            source,
            idx,
            caster_wire,
            actor.team,
            actor.position(),
            aim_pos,
            dir,
            tick,
            child_spec,
            None,
        );
    }

    // Rings are anchored to the child when it is actually declared.
    // 3b. Explicit `0x0419` server-emitted PFX whitelist & Adagio A burn visual (verified `#76`/`#187`/`#244`).
    match slot_spec.ability_id {
        "Ability__Adagio__A" => {
            for e in world.entities.iter_views() {
                let ep = e.position();
                if e.team != actor.team
                    && e.hp() > 0.0
                    && (ep.x - aim_pos.x).hypot(ep.y - aim_pos.y) <= 4.2
                {
                    let inst = state.alloc_buff();
                    if let Some(m) = packets::apply_buff(
                        u32::from(wire_id(e.id)),
                        caster_wire,
                        inst,
                        BuffDefinition::AdagioArcaneFire,
                        3.0,
                    ) {
                        batch.push(m);
                    }
                }
            }
        }
        "Ability__Grace__A" => {
            batch.push(packets::play_pfx(
                EFFECT_GRACE_AA_IMPACT,
                caster_wire,
                aim_pos,
                packets::GROUND_Y,
                heading_from_dir(dir),
            ));
        }
        "Ability__Silvernail__A" => {
            let stake_pfx = resolve_pfx_hash(
                actor.type_id,
                slot,
                PfxRole::Trap,
                PfxArchetype::TrapTrigger,
            );
            batch.push(packets::play_pfx(
                stake_pfx,
                caster_wire,
                aim_pos,
                packets::GROUND_Y,
                heading_from_dir(dir),
            ));
        }
        "Ability__Silvernail__B" => {
            batch.push(packets::play_pfx(
                EFFECT_SILVERNAIL_B_WARNING,
                caster_wire,
                aim_pos,
                packets::GROUND_Y,
                heading_from_dir(dir),
            ));
        }
        "Ability__Shin__C" if recast_active => {
            batch.push(packets::play_pfx(
                EFFECT_SHIN_C2_CAST,
                caster_wire,
                aim_pos,
                packets::GROUND_Y,
                heading_from_dir(dir),
            ));
        }
        "Ability__Churnwalker__C" => {
            // Churnwalker C consumes every active tether; cancel each chain cleanly while
            // the Churnwalker hero owner is alive (`0xc9eb64` safety invariant).
            let broken: Vec<(u32, u32)> = state
                .churnwalker_chains
                .keys()
                .copied()
                .filter(|(owner, _)| *owner == source)
                .collect();
            for key in broken {
                if let Some(chain) = state.churnwalker_chains.remove(&key)
                    && let Some(m) = packets::end_buff(chain.target_wire, chain.instance, false)
                {
                    batch.push(m);
                }
            }
        }
        "Ability__Reim__B" => {
            // Official server-emitted Reim B Chill Winds AoE ring PFX (`Effect_Reim_B_AOE_Range`).
            let chill_pfx =
                resolve_pfx_hash(actor.type_id, slot, PfxRole::Zone, PfxArchetype::GroundZone);
            batch.push(packets::play_pfx(
                chill_pfx,
                caster_wire,
                actor.position(),
                packets::GROUND_Y,
                heading_from_dir(dir),
            ));
        }
        _ => {}
    }

    // 4. Legacy non-6-hero buffs (6 vertical-slice heroes use authoritative `CombatEvent::BuffApplied`).
    emit_legacy_cast_buffs(
        &mut batch,
        state,
        source,
        caster_wire,
        actor.type_id,
        actor.team,
        tid,
        tidx,
        tick,
        &world.entities,
        buff_specs,
    );

    // The ARAL client starts its own timer on 0415/0416 and the resource
    // debit was already sent. Overrides and charge updates use their events.
    // Barrage and Imperial Sigil own their timers until the channel
    // closes or the detonation becomes unavailable.
    if scope == ProjectileScope::Aral
        || (slot == AbilitySlot::A
            && matches!(
                EntityTemplate::from_raw(actor.type_id),
                Some(EntityTemplate::Skye | EntityTemplate::Lyra)
            ))
    {
        if !batch.is_empty() {
            frames.cast_and_launch.push((
                TargetedDelivery::VisibleTo {
                    source,
                    target: tid,
                },
                batch,
            ));
        }
        return;
    }

    // 5. Recast override lifecycle & cooldown emission (`0x041A`/`0x041B`/`0x0428`).
    if recast_active {
        // Warhawk can aim multiple missiles in a single window. An intermediate
        // release neither clears the override nor starts a new cooldown.
        if world.actor_ability_recast_stage(source, slot).is_none() {
            if let Some(pos) = state
                .recasts
                .iter()
                .position(|r| r.caster_id == source && r.slot == slot)
            {
                let rec = state.recasts.remove(pos);
                batch.extend(rec.clear_message());
            }
            batch.push(packets::modify_cooldown(
                caster_wire,
                fnv1a_32(ability_id),
                cd_seconds,
                CooldownMode::Set,
            ));
        }
    } else if let Some(rec) = slot_spec.recast
        // Only an empowered Shin cast spends Heat and opens a second action.
        && (actor.type_id != EntityTemplate::Shin.as_raw()
            || world.actor_ability_recast_stage(source, slot).is_some())
        && !(actor.type_id == EntityTemplate::Anka.as_raw()
            && slot == AbilitySlot::A
            && sim_spawned_projectile)
    {
        let active = ActiveRecast {
            caster_id: source,
            caster_wire,
            slot,
            primary_selector,
            override_selector: rec.override_selector,
            ability_id,
            cd_seconds,
            cd_on_recast: rec.cd_on_recast,
            expires_tick: tick + seconds_to_ticks(rec.window_seconds),
        };
        batch.extend(active.open_message());
        state.recasts.push(active);
        if !rec.cd_on_recast {
            batch.push(packets::modify_cooldown(
                caster_wire,
                fnv1a_32(ability_id),
                cd_seconds,
                CooldownMode::Set,
            ));
        }
    } else {
        batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(ability_id),
            cd_seconds,
            CooldownMode::Set,
        ));
    }

    for &reset_slot in slot_spec.resets_slots {
        let reset_id = ability_id_for_hero_slot(actor.type_id, reset_slot, new_form);
        batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(reset_id),
            0.0,
            CooldownMode::Set,
        ));
    }

    let observed_resets: &[AbilitySlot] = match (EntityTemplate::from_raw(actor.type_id), slot) {
        (Some(EntityTemplate::Kinetic), AbilitySlot::B) => &[AbilitySlot::A],
        _ => &[],
    };
    if !observed_resets.is_empty()
        && let Some(cooldowns) = world.actor_cooldowns(source)
    {
        for &reset in observed_resets {
            if cooldowns[sim_slot_idx(reset)] == tick {
                let ability = ability_id_for_hero_slot(actor.type_id, data_slot(reset), new_form);
                batch.push(packets::modify_cooldown(
                    caster_wire,
                    fnv1a_32(ability),
                    0.0,
                    CooldownMode::Set,
                ));
            }
        }
    }

    if let Some(ammo) = ammo_now {
        let slot_idx = sim_slot_idx(slot) as u8;
        let prev = state.last_ammo.insert((source, slot_idx), ammo);
        // Official CE 4.13.4 Kestrel A (`Glimmershot`) decrements arrows locally on `0x0416`
        // and only receives `0x0429 (slot=0, operand=4, mode=1)` when reloading to full.
        let suppress_kestrel_cast_decrement =
            actor.type_id == EntityTemplate::Kestrel.as_raw() && slot == AbilitySlot::A;
        if !suppress_kestrel_cast_decrement && prev != Some(ammo) {
            batch.push(packets::modify_charges(
                caster_wire,
                u32::from(primary_selector),
                u32::from(ammo),
            ));
        }
    }

    sync_dual_form_override(
        &mut batch,
        state,
        source,
        caster_wire,
        actor.type_id,
        new_form,
    );

    if actor.type_id != EntityTemplate::Rona.as_raw()
        && world.actor_secondary_resource(source).is_none()
        && actor.max_energy() > 0.0
        && (slot == AbilitySlot::C || actor.energy() < actor.max_energy())
    {
        batch.push(packets::resource_set(
            caster_wire,
            halcyon_protocol::ActorResource::Energy,
            actor.energy(),
        ));
    }

    if !batch.is_empty() {
        frames.cast_and_launch.push((
            TargetedDelivery::VisibleTo {
                source,
                target: tid,
            },
            batch,
        ));
    }
}

fn collect_cancel_cleanup(
    world: &World,
    state: &mut AbilityWireState,
    caster_id: u32,
    slot: Option<AbilitySlot>,
    frames: &mut AbilityTickFrames,
) {
    if let Some(slot) = slot {
        state.cast_started.remove(&(caster_id, data_slot(slot)));
    }
    let mut batch = Vec::new();
    let caster_wire = u32::from(wire_id(caster_id));
    if slot.is_none_or(|slot| slot == AbilitySlot::B) {
        arc_recursion::interrupt(state, caster_id, world.tick, &mut batch);
    }
    let whirlwind_tail = world.rona_whirlwind_buffs(caster_id);
    if state.rona_whirlwinds.contains_key(&caster_id) {
        sync_rona_whirlwind(state, &mut batch, caster_id, whirlwind_tail);
    }
    let mut keep_recasts = Vec::with_capacity(state.recasts.len());
    for rec in state.recasts.drain(..) {
        if rec.caster_id == caster_id && slot.is_none_or(|slot| rec.slot == slot) {
            batch.extend(rec.clear_message());
            if rec.cd_on_recast {
                batch.push(packets::modify_cooldown(
                    caster_wire,
                    fnv1a_32(rec.ability_id),
                    recast_expiry_cooldown(world, caster_id, rec.slot, rec.cd_seconds, world.tick),
                    CooldownMode::Set,
                ));
            }
        } else {
            keep_recasts.push(rec);
        }
    }
    state.recasts = keep_recasts;

    if !batch.is_empty() {
        frames.impact_and_cleanup.push((
            TargetedDelivery::VisibleTo {
                source: caster_id,
                target: None,
            },
            batch,
        ));
    }
}

fn expire_children(tick: u64, state: &mut AbilityWireState, frames: &mut AbilityTickFrames) {
    let mut keep_children = Vec::with_capacity(state.active_children.len());
    for mut c in std::mem::take(&mut state.active_children) {
        if c.expires_tick <= tick {
            let mut destroy_batch = Vec::with_capacity(3);
            if c.template == CombatChildTemplate::ArdanArenaWarningIndicator {
                // ARAL 04 sends neither a cancel nor a destroy for 378.
                continue;
            }
            if c.template == CombatChildTemplate::ArdanArena {
                let delivery = c.delivery();
                if ring::expire(state, &mut c, tick, &mut destroy_batch) {
                    keep_children.push(c);
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            if let Some(ring) = c.ring {
                destroy_batch.extend(packets::zone_destroy(ring.id));
            }
            if c.template == CombatChildTemplate::SkaarfGoop {
                let delivery = c.delivery();
                if skaarf::expire(state, &mut c, tick, &mut destroy_batch) {
                    keep_children.push(c);
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            if let Some(delay) = field::corpse_ticks(c.template) {
                let delivery = c.delivery();
                match c.stage {
                    field::Stage::Live | field::Stage::Supernova => {
                        field::end(c.actor_id, state, &mut destroy_batch, c.stage);
                        c.stage = field::Stage::Dead;
                        c.simulation_id = None;
                        c.expires_tick = tick + delay;
                        keep_children.push(c);
                    }
                    field::Stage::Dead => field::remove(c.actor_id, &mut destroy_batch),
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            if !matches!(
                c.template,
                CombatChildTemplate::LyraSigil | CombatChildTemplate::LyraBulwark
            ) && let Some((_, inst)) = c.primary_buff
                && let Some(m) = packets::end_buff(c.actor_id, inst, false)
            {
                destroy_batch.push(m);
            }
            if c.template != CombatChildTemplate::LyraBulwark
                && let Some((_, inst)) = c.secondary_buff
                && let Some(m) = packets::end_buff(c.actor_id, inst, false)
            {
                destroy_batch.push(m);
            }
            if let Some(inst) = c.sigil_recast {
                destroy_batch.extend(packets::end_buff(c.owner.wire, inst, false));
            }
            destroy_batch.push(packets::destroy_entity(c.actor_id));
            frames
                .impact_and_cleanup
                .push((c.delivery(), destroy_batch));
        } else {
            keep_children.push(c);
        }
    }
    state.active_children = keep_children;
}

fn collect_housekeeping(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    frames: &mut AbilityTickFrames,
) {
    let tick = world.tick;
    let entities = &world.entities;
    let mut per_source_cleanup: BTreeMap<u32, Vec<Message>> = BTreeMap::new();

    // 1. Legacy untracked projectiles reaching end of flight (sim-tracked projectiles ONLY
    //    detonate via `CombatEvent::ProjectileEnded`).
    let mut keep_untracked = Vec::with_capacity(state.untracked_projectiles.len());
    for p in state.untracked_projectiles.drain(..) {
        if p.end_tick <= tick {
            let end_pos = if p.returning {
                entities
                    .iter_views()
                    .find(|e| e.id == p.caster_id)
                    .map_or(p.origin, |e| e.position())
            } else {
                Position {
                    x: p.origin.x + p.dir.0 * p.range,
                    y: p.origin.y + p.dir.1 * p.range,
                }
            };
            if let Some(m) = packets::detonate_projectile(
                p.wire_id,
                end_pos,
                packets::LAUNCH_Y,
                u8::from(!p.returning),
            ) {
                p.audience.finish(seats, frames, p.caster_id, None, m);
            }
        } else {
            keep_untracked.push(p);
        }
    }
    state.untracked_projectiles = keep_untracked;

    // 2. Ring-arena zone teardowns (`0x0423`), combat child-entity removals (`0x0445` + `0x040B`),
    //    and tether snapshot expiry.
    expire_children(tick, state, frames);
    state
        .churnwalker_chains
        .retain(|_, c| c.expires_tick > tick);
    // 3. Legacy timed buffs & temporary stat reversions (no `0x0446` on natural expiry).
    let mut keep_legacy_buffs = Vec::with_capacity(state.legacy_buffs.len());
    for b in state.legacy_buffs.drain(..) {
        if b.expires_tick <= tick {
            if let Some((actor, stat, delta)) = b.stat_undo {
                per_source_cleanup
                    .entry(b.target_id)
                    .or_default()
                    .push(packets::attribute_delta(actor, actor, stat, delta));
            }
        } else {
            keep_legacy_buffs.push(b);
        }
    }
    state.legacy_buffs = keep_legacy_buffs;

    // 4. Rona whirlwind channel/fortification sync.
    collect_rona_whirlwinds(world, state, &mut per_source_cleanup);
    arc_recursion::tick(world, state, &mut per_source_cleanup);

    // 5. Recast window expirations.
    let mut keep_recasts = Vec::with_capacity(state.recasts.len());
    for rec in state.recasts.drain(..) {
        if rec.expires_tick <= tick {
            let batch = per_source_cleanup.entry(rec.caster_id).or_default();
            batch.extend(rec.clear_message());
            if rec.cd_on_recast {
                batch.push(packets::modify_cooldown(
                    rec.caster_wire,
                    fnv1a_32(rec.ability_id),
                    recast_expiry_cooldown(world, rec.caster_id, rec.slot, rec.cd_seconds, tick),
                    CooldownMode::Set,
                ));
            }
        } else {
            keep_recasts.push(rec);
        }
    }
    state.recasts = keep_recasts;

    // 6. Malene dual-form overrides & charge regen deltas.
    for e in entities.iter_views() {
        if e.kind != Kind::Hero {
            continue;
        }
        let actor_wire = u32::from(wire_id(e.id));
        if e.type_id == EntityTemplate::Malene.as_raw() && e.hp() > 0.0 {
            let form = world.kit_form(e.id);
            let batch = per_source_cleanup.entry(e.id).or_default();
            sync_dual_form_override(batch, state, e.id, actor_wire, e.type_id, form);
        }
        if e.type_id == EntityTemplate::Amael.as_raw() && world.is_5v5_enabled() {
            let current = world.amael_empower_meter(e.id);
            let previous = state.amael_meters.entry(e.id).or_default();
            if current != *previous {
                *previous = current;
                per_source_cleanup.entry(e.id).or_default().push(
                    crate::modes::scene::hero_passives::meter_update(e.id, current),
                );
            }
        }
        // ARAL 01: permanent path markers survive death. Inventory
        // changes while dead still update the path (29307 and 57723).
        if e.type_id == EntityTemplate::Idris.as_raw() {
            let (wp_unlocked, cp_unlocked) = world.idris_unlocked_paths(e.id);
            let batch = per_source_cleanup.entry(e.id).or_default();
            sync_idris_divergent_paths(batch, state, e.id, actor_wire, wp_unlocked, cp_unlocked);
        }
        if e.type_id == EntityTemplate::Gwen.as_raw() {
            let ready = world.gwen_boomstick_ready(e.id) && e.hp() > 0.0;
            match (ready, state.gwen_boomstick.get(&e.id).copied()) {
                (true, None) => {
                    let inst = state.alloc_buff();
                    let batch = per_source_cleanup.entry(e.id).or_default();
                    if let Some(m) = packets::apply_buff(
                        actor_wire,
                        actor_wire,
                        inst,
                        BuffDefinition::GwenPerkReady,
                        -1.0,
                    ) {
                        batch.push(m);
                    }
                    EmpoweredAaOverride::uniform(actor_wire, [8, 9, 10], 0).emit_apply(batch);
                    state.gwen_boomstick.insert(e.id, inst);
                }
                (false, Some(inst)) => {
                    state.gwen_boomstick.remove(&e.id);
                    let batch = per_source_cleanup.entry(e.id).or_default();
                    if let Some(m) = packets::end_buff(actor_wire, inst, false) {
                        batch.push(m);
                    }
                    EmpoweredAaOverride::uniform(actor_wire, [8, 9, 10], 0).emit_clear(batch);
                }
                _ => {}
            }
        }
        if let Some(profile) = hero_wire_profile(e.type_id) {
            for slot in ALL_SLOTS {
                if profile.slot(data_slot(slot), 0).has_charges
                    && multiple_charges(world, e.id, slot)
                    && let Some(sel) = catalog::primary_selector(e.type_id, slot)
                {
                    let slot_idx = sim_slot_idx(slot) as u8;
                    let ammo = world.kit_ammo(e.id, slot);
                    if let Some(&prev) = state.last_ammo.get(&(e.id, slot_idx)) {
                        if prev != ammo {
                            state.last_ammo.insert((e.id, slot_idx), ammo);
                            // Official Kestrel A emits `0x0429 (slot=0, operand=4)` only on full
                            // reload, never on intermediate single-arrow ticks or cast decrements.
                            let is_kestrel_a = e.type_id == EntityTemplate::Kestrel.as_raw()
                                && slot == AbilitySlot::A;
                            if !is_kestrel_a || (ammo > prev && ammo >= 4) {
                                per_source_cleanup.entry(e.id).or_default().push(
                                    packets::modify_charges(
                                        actor_wire,
                                        u32::from(sel),
                                        u32::from(ammo),
                                    ),
                                );
                            }
                        }
                    } else {
                        state.last_ammo.insert((e.id, slot_idx), ammo);
                    }
                }
            }
        }
    }

    for (source, batch) in per_source_cleanup {
        if !batch.is_empty() {
            frames.impact_and_cleanup.push((
                TargetedDelivery::VisibleTo {
                    source,
                    target: None,
                },
                batch,
            ));
        }
    }

    // 8. Legacy stealth sync (skips actors managed via authoritative `CombatEvent::BuffApplied`).
    stealth::collect(world, state, seats, frames);
}

const fn is_negative_debuff(kind: SimBuffKind) -> bool {
    matches!(
        kind,
        SimBuffKind::Slow
            | SimBuffKind::Root
            | SimBuffKind::Stun
            | SimBuffKind::Silence
            | SimBuffKind::Fear
            | SimBuffKind::Sleep
            | SimBuffKind::Taunt
            | SimBuffKind::MortalWound
    )
}

/// Pure, causally staged tick projector for Track 2's single-flush `FrameFlush`.
///
/// Consumes authoritative simulation events and returns Stage 3 (`cast_and_launch`) and
/// Stage 4/5 (`impact_and_cleanup`) frames without calling `peer.send()` or mutating `Room`.
pub(crate) fn collect_tick_frames(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    events: &[Event],
) -> AbilityTickFrames {
    collect_tick_frames_for_seats(world, state, seats, views, events, &[])
}

pub(crate) fn collect_tick_frames_for_seats(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    events: &[Event],
    deliveries: &[crate::replication::SeatTickFrame],
) -> AbilityTickFrames {
    collect_tick_frames_with_scope(
        world,
        state,
        seats,
        views,
        events,
        ProjectileScope::FullMap,
        deliveries,
    )
}

pub(crate) fn has_stormguard_hit(events: &[Event], actor: u32) -> bool {
    events.iter().any(|event| {
        matches!(event,
            Event::Combat(CombatEvent::Damage {
                source,
                effect: halcyon_sim::ImpactEffect::StormguardHit,
                ..
            }) if *source == actor
        )
    })
}

// The original ARAL release path owns the play (including recasts), its
// cost, and several hero-specific followups. Project the rest centrally,
// with the same instance and child lifetimes used by Fold and Rise.
fn aral_handled_separately(world: &World, event: &Event) -> bool {
    use EntityTemplate as Hero;
    let hero = |source| {
        world
            .entities
            .gameplay_index(source)
            .and_then(|i| Hero::from_raw(world.entities[i].type_id))
    };
    match *event {
        Event::Combat(CombatEvent::CastStarted { .. }) => true,
        Event::Combat(
            CombatEvent::Cast { source, slot, .. }
            | CombatEvent::CastReleased { source, slot, .. }
            | CombatEvent::ProjectileSpawned {
                source,
                slot: Some(slot),
                ..
            },
        ) => matches!(
            (hero(source), slot),
            (Some(Hero::Idris), AbilitySlot::B)
                | (Some(Hero::Reim), AbilitySlot::A | AbilitySlot::B)
                | (Some(Hero::Rona), AbilitySlot::C)
        ),
        Event::Combat(CombatEvent::BuffApplied { buff }) => {
            matches!(
                buff.kind,
                SimBuffKind::Stun
                    | SimBuffKind::SawSpinUp
                    | SimBuffKind::TravelSpeed
                    | SimBuffKind::SpawnStageMatchStartSpeedBoost
                    | SimBuffKind::SpawnStageRechargeAndSpeed
                    | SimBuffKind::RecallChannel
            ) || (buff.kind == SimBuffKind::Root && hero(buff.source) == Some(Hero::Reim))
        }
        Event::Combat(CombatEvent::AbilityOverrideChanged {
            source,
            slot: AbilitySlot::B,
            ..
        }) if hero(source) == Some(Hero::Varya) => true,
        Event::HeroAbility(
            HeroAbilityEvent::AlphaDash { .. }
            | HeroAbilityEvent::AlphaSelfDestruct { .. }
            | HeroAbilityEvent::RebootStarted { .. }
            | HeroAbilityEvent::VaryaDash { .. }
            | HeroAbilityEvent::VaryaSpearHit { .. },
        ) => true,
        _ => false,
    }
}

pub(crate) fn collect_aral(
    room: &mut Room,
    events: &[Event],
    seats: &mut [crate::replication::SeatTickFrame],
) {
    let frames = collect_tick_frames_with_scope(
        &room.world,
        &mut room.ability_wire,
        &room.seats,
        &room.scene_views,
        events,
        ProjectileScope::Aral,
        seats,
    );
    for event in events {
        if let Event::HeroAbility(
            HeroAbilityEvent::IdrisBlink { source, .. }
            | HeroAbilityEvent::IdrisDetach {
                source,
                aim: Some(_),
                ..
            },
        ) = *event
            && let Some(seat) = room
                .world
                .entities
                .gameplay_index(source)
                .and_then(|i| room.seats.get_mut(i))
        {
            seat.native_abilities
                .catalog_cast
                .take_if(|p| p.source == source && p.slot == AbilitySlot::C);
        }
    }
    room.route_ability_tick_frames(frames, seats);
}

fn collect_tick_frames_with_scope(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    events: &[Event],
    scope: ProjectileScope,
    deliveries: &[crate::replication::SeatTickFrame],
) -> AbilityTickFrames {
    state.maybe_reset_for_tick(world.tick);
    let mut frames = AbilityTickFrames::default();
    inara::collect(world, state, views, deliveries, &mut frames);
    // Index current contacts before projecting the shared movement status.
    // The same-tick generic Slow otherwise leaks alongside 577 and 658.
    field::contacts(world, state, events, &mut frames);
    bloodsong::collect(world, state, events, &mut frames);
    shimmer_strike::collect(world, state, events, seats, views, scope, &mut frames);
    frames = collect_event_frames(
        world, state, seats, views, events, scope, deliveries, frames,
    );
    dash_projectile::collect(world, state, events, views, seats, scope, &mut frames);
    chakram::collect(world, state, events, &mut frames);
    baptiste::advance(world, state, &mut frames);
    skye_volley::advance(world, state, &mut frames);
    varya::advance_storm(world.tick, state, &mut frames);
    field::launch(world, state, views, seats, scope, &mut frames);
    skye::collect(world, state, views, events, scope, &mut frames);
    if scope == ProjectileScope::FullMap && world.is_5v5_enabled() {
        reveal::collect(world, state, views, events, deliveries, &mut frames);
    }
    scout_devices::collect(world, state, views, events, &mut frames);
    sync_combat_children(world, events, state, seats, views, &mut frames);
    collect_housekeeping(world, state, seats, &mut frames);
    frames
}

#[allow(clippy::too_many_arguments)]
fn collect_event_frames(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    views: &[View],
    events: &[Event],
    scope: ProjectileScope,
    deliveries: &[crate::replication::SeatTickFrame],
    mut frames: AbilityTickFrames,
) -> AbilityTickFrames {
    let mut sim_spawned_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut cast_released_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut churnwalker_cast_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut same_tick_attacker: BTreeMap<u32, u32> = BTreeMap::new();
    let mut impact_slows: BTreeSet<_> = state
        .field_contacts
        .iter()
        .filter_map(|c| c.movement_instance.map(|instance| (c.target, instance)))
        .collect();
    let mut grace_slam_pfx_emitted: BTreeSet<u32> = BTreeSet::new();
    let mut varya_dashes = BTreeMap::new();
    state.lyra_slows.retain(|slow| slow.expires > world.tick);
    varya::expire(state, world.tick);
    let mut vox_volleys = BTreeSet::new();
    let mut cast_projectiles = BTreeMap::new();

    // Pre-scan which `(source, slot)` emitted authoritative `ProjectileSpawned` or Churnwalker
    // cast releases this tick so legacy `Cast` never double-fires and Churnwalker A/B/C chain
    // events stay independent of intra-tick event order; also index same-tick opposing attackers
    // so CC debuffs emitted with `source == target` attribute cleanly to the real enemy hero.
    for event in events {
        // CastReleased normally comes first. Its paired Cast owns the
        // projectile IDs filled in by the simulation after the release.
        if let Event::Combat(CombatEvent::Cast {
            source,
            slot,
            projectiles,
            ..
        }) = event
            && !projectiles.is_empty()
        {
            cast_projectiles.insert((*source, data_slot(*slot)), projectiles.as_slice());
        }
        match *event {
            Event::Combat(CombatEvent::CaineImpact {
                target,
                effect:
                    halcyon_sim::CaineImpact::Slow {
                        movement_instance: instance,
                        ..
                    },
                ..
            })
            | Event::HeroAbility(
                HeroAbilityEvent::BaronMortarSlow {
                    target, instance, ..
                }
                | HeroAbilityEvent::BaptisteMojoHit {
                    target,
                    movement_instance: Some(instance),
                    ..
                }
                | HeroAbilityEvent::LyraHeavySlow {
                    target,
                    movement_instance: Some(instance),
                    ..
                },
            ) => {
                impact_slows.insert((target, instance));
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaDash { source, phase, .. }) => {
                let key = (source, DataAbilitySlot::B);
                varya_dashes.insert(key, phase);
                // Movement orders and explicit recasts share the same dash. Its
                // override closing below owns the cooldown on both paths.
                cast_released_slots.insert(key);
                state.cast_started.remove(&key);
            }
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                slot: Some(slot),
                ..
            }) => {
                sim_spawned_slots.insert((source, data_slot(slot)));
            }
            Event::Combat(
                CombatEvent::CastReleased { source, slot, .. }
                | CombatEvent::Cast { source, slot, .. },
            ) if world
                .entities
                .iter_views()
                .any(|e| e.id == source && e.type_id == EntityTemplate::Churnwalker.as_raw()) =>
            {
                churnwalker_cast_slots.insert((source, data_slot(slot)));
            }
            Event::Combat(CombatEvent::Damage { source, target, .. }) if source != target => {
                if let (Some(src_e), Some(tgt_e)) = (
                    world.entities.iter_views().find(|e| e.id == source),
                    world.entities.iter_views().find(|e| e.id == target),
                ) && src_e.team != tgt_e.team
                    && (src_e.kind == Kind::Hero || !same_tick_attacker.contains_key(&target))
                {
                    same_tick_attacker.insert(target, source);
                }
            }
            _ => {}
        }
    }

    for event in events {
        if shimmer_strike::owns(world, events, event)
            || scope == ProjectileScope::Aral && aral_handled_separately(world, event)
        {
            continue;
        }
        match *event {
            Event::Lifecycle(LifecycleEvent::Move { id, position }) => {
                if let Some(prev) = state.last_pos.insert(id, position) {
                    let dx = position.x - prev.x;
                    let dy = position.y - prev.y;
                    let d = dx.hypot(dy);
                    if d > 1e-3 {
                        state.last_dir.insert(id, (dx / d, dy / d));
                    }
                }
            }
            // Solo c65272bb at 48.629 s: the shared cooldown precedes the
            // strike. Only the actual proc adds the short hit marker.
            Event::Item(halcyon_sim::ItemEvent::ItemCooldownUpdated {
                actor,
                key: halcyon_sim::STORMGUARD_COOLDOWN_KEY,
                remaining_seconds,
            }) if world.is_5v5_enabled() && has_stormguard_hit(events, actor) => {
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source: actor,
                        target: None,
                    },
                    vec![packets::modify_cooldown(
                        u32::from(wire_id(actor)),
                        halcyon_sim::STORMGUARD_COOLDOWN_KEY,
                        remaining_seconds,
                        CooldownMode::Set,
                    )],
                ));
            }
            Event::Combat(CombatEvent::Damage {
                source: actor,
                target,
                effect: halcyon_sim::ImpactEffect::StormguardHit,
                ..
            }) if world.is_5v5_enabled() => {
                const HIT_PFX_SECONDS: f32 = 0.1;
                if let Some(hit) = packets::apply_buff(
                    u32::from(wire_id(target)),
                    u32::from(wire_id(actor)),
                    state.alloc_buff(),
                    BuffDefinition::ItemStormguardBannerHitPfx,
                    HIT_PFX_SECONDS,
                ) {
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source: actor,
                            target: Some(target),
                        },
                        vec![hit],
                    ));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
                source,
                health_cost,
            }) => {
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    alpha::charge_start(state, source, health_cost),
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::RebootStarted {
                actor, instance, ..
            }) => {
                if let Some(batch) =
                    crate::abilities::legacy::reboot::start_messages(actor, instance)
                {
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source: actor,
                            target: None,
                        },
                        batch,
                    ));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaDash { source, target }) => {
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: Some(target),
                    },
                    vec![Message::ability_target_used(
                        u32::from(wire_id(source)),
                        u32::from(wire_id(target)),
                        AlphaAction::Dash as u8,
                    )],
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source }) => {
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    alpha::detonate(state, source, world.tick),
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::TakedownCooldownReset { source, slot }) => {
                let Some(idx) = world.entities.gameplay_index(source) else {
                    continue;
                };
                let ability = ability_id_for_hero_slot(
                    world.entities[idx].type_id,
                    data_slot(slot),
                    world.kit_form(source),
                );
                if !ability.is_empty() {
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![packets::modify_cooldown(
                            u32::from(wire_id(source)),
                            fnv1a_32(ability),
                            0.,
                            CooldownMode::Set,
                        )],
                    ));
                }
            }
            Event::HeroAbility(ref ev @ HeroAbilityEvent::SkyeVolleyStarted { .. }) => {
                skye_volley::begin(world, state, views, &mut frames, ev);
            }
            Event::HeroAbility(HeroAbilityEvent::SkyeVolleyHit { source, target }) => {
                skye_volley::hit(state, &mut frames, source, target);
            }
            Event::HeroAbility(ref ev @ HeroAbilityEvent::SkyeStrikeStarted { .. }) => {
                skye::strike_started(world, state, &mut frames, ev);
            }
            Event::HeroAbility(HeroAbilityEvent::SkyeStrikeLanded { source }) => {
                skye::strike_landed(world, state, &mut frames, source);
            }
            Event::HeroAbility(HeroAbilityEvent::SkyeBarrageCooldownReduced {
                source,
                ready_tick,
            }) => {
                // Match the live timer to the same deadline as the 048A
                // checkpoint. ARAL 08 #28610 and #40440 use set mode on landing.
                let remaining = ready_tick.saturating_sub(world.tick) as f32 / TICK_HZ as f32;
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    vec![packets::modify_cooldown(
                        u32::from(wire_id(source)),
                        fnv1a_32("Ability__Skye__A"),
                        remaining,
                        CooldownMode::Set,
                    )],
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::VoxDash {
                source,
                point,
                has_target,
            }) => {
                let coordinates = state
                    .primary_aim
                    .remove(&source)
                    .unwrap_or([point.x, 0.0, point.y]);
                let action = if has_target {
                    SonicZoomAction::DashWithTarget
                } else {
                    SonicZoomAction::Dash
                };
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    vec![Message::ability_point_used(
                        u32::from(wire_id(source)),
                        coordinates,
                        action as u8,
                    )],
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::GauntletContact {
                source,
                target,
                stun,
                immunity,
            }) => {
                field::wall_contact(
                    state,
                    world.tick,
                    source,
                    target,
                    stun,
                    immunity,
                    &mut frames,
                );
            }
            Event::HeroAbility(HeroAbilityEvent::CelesteSupernova { source, position }) => {
                celeste::detonate(world, state, views, source, position, &mut frames);
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaStormStarted { source, cost }) => {
                varya::storm(world, state, source, cost, &mut frames);
            }
            Event::HeroAbility(
                HeroAbilityEvent::VaryaStrikeHit { .. }
                | HeroAbilityEvent::VaryaBasicHit { .. }
                | HeroAbilityEvent::VaryaBeamRefresh { .. }
                | HeroAbilityEvent::VaryaFallenPrimary { .. }
                | HeroAbilityEvent::VaryaSpearHit { .. }
                | HeroAbilityEvent::VaryaSpeed { .. },
            )
            | Event::Combat(CombatEvent::BuffApplied {
                buff:
                    halcyon_sim::ActiveSimBuff {
                        kind:
                            SimBuffKind::VaryaChainBeamPrimary | SimBuffKind::VaryaChainBeamSecondary,
                        ..
                    },
            }) => {
                varya::collect(world, state, views, scope, event, deliveries, &mut frames);
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaDash {
                source,
                point,
                phase,
            }) => {
                let mut batch = varya_dash_messages(source, point, phase);
                arc_recursion::dash(world, state, source, phase, &mut batch);
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    batch,
                ));
            }
            Event::Combat(CombatEvent::CastStarted {
                source,
                slot,
                selector_override,
                target,
                ..
            }) => {
                if varya_dashes.contains_key(&(source, data_slot(slot))) {
                    continue;
                }
                if let Some(actor) = world.entities.iter_views().find(|e| e.id == source) {
                    if (slot == AbilitySlot::C && actor.type_id == EntityTemplate::Varya.as_raw())
                        || plays_on_release(actor.type_id, slot, target)
                    {
                        continue;
                    }
                    let msg = if selector_override.is_none() {
                        seats
                            .iter()
                            .enumerate()
                            .find(|(i, _)| world.entities.get(*i).is_some_and(|e| e.id == source))
                            .and_then(|(_, seat)| {
                                seat.native_abilities
                                    .catalog_cast
                                    .as_ref()
                                    .filter(|p| p.source == source && p.slot == slot)
                                    .map(|p| p.reply.clone())
                            })
                            .or_else(|| {
                                state.automated_cast_message(
                                    world,
                                    source,
                                    actor.type_id,
                                    slot,
                                    target,
                                )
                            })
                    } else {
                        catalog::cast_message_with_selector(
                            world,
                            source,
                            actor.type_id,
                            slot,
                            selector_override,
                            target,
                        )
                    };
                    if let Some(msg) = msg {
                        let target_id = match target {
                            CastTarget::Entity(id) => Some(id),
                            CastTarget::Point(_) | CastTarget::SelfCast => None,
                        };
                        if let Some(selector) = catalog::reply_selector(&msg) {
                            state
                                .cast_started
                                .insert((source, data_slot(slot)), selector);
                        }
                        if matches!(
                            (EntityTemplate::from_raw(actor.type_id), slot),
                            (
                                Some(EntityTemplate::Vox | EntityTemplate::Baptiste),
                                AbilitySlot::A
                            )
                        ) && msg.is(crate::Opcode::PlayPointAbility)
                            && let Ok(play) =
                                halcyon_protocol::PlayPointAbilityBody::read_body(&msg.body)
                        {
                            state.primary_aim.insert(source, play.coordinates);
                        }
                        let followup = point_sub_ability(world, source, actor.type_id, slot, &msg);
                        let mut batch = vec![msg];
                        // Bad Mojo's release can follow one frame later. The
                        // position and 61 always accompany 0416 (ARAL 06).
                        if slot == AbilitySlot::A
                            && actor.type_id == EntityTemplate::Baptiste.as_raw()
                        {
                            baptiste::cast(source, actor.position(), state, &mut batch);
                        }
                        if let Some(child) = followup {
                            batch.push(child);
                            if actor.type_id == EntityTemplate::Varya.as_raw()
                                && slot == AbilitySlot::A
                                && let Ok(play) = halcyon_protocol::PlayPointAbilityBody::read_body(
                                    &batch[1].body,
                                )
                            {
                                varya::begin_spear(state, source, world.tick, play, &mut batch);
                            }
                        }
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: target_id,
                            },
                            batch,
                        ));
                    }
                }
            }
            Event::Combat(
                ref launch @ CombatEvent::ProjectileSpawned {
                    def_override: Some(halcyon_sim::ProjectileDefinition::BaptisteFearsomeShade),
                    ..
                },
            ) => {
                baptiste::launch(world, state, &mut frames, seats, views, scope, launch);
            }
            Event::Combat(CombatEvent::ProjectileSpawned {
                projectile,
                source,
                slot,
                kind,
                origin_actor,
                def_override,
            }) => {
                // These shots use per-recipient, hit-only stops shared with ARAL.
                if matches!(
                    def_override,
                    Some(
                        halcyon_sim::ProjectileDefinition::BaptisteBadMojo
                            | halcyon_sim::ProjectileDefinition::BaptisteBadMojoEmpowered
                            | halcyon_sim::ProjectileDefinition::CaineTripleTap
                            | halcyon_sim::ProjectileDefinition::CaineExecution
                            | halcyon_sim::ProjectileDefinition::VaryaSpear
                    )
                ) {
                    continue;
                }
                let Some(actor) = world.entities.iter_views().find(|e| e.id == source) else {
                    continue;
                };
                let Some(profile) = hero_wire_profile(actor.type_id) else {
                    continue;
                };
                let Some(operand) =
                    def_override
                        .map(|definition| definition as u16)
                        .or_else(|| {
                            slot.and_then(|slot| profile.slot_projectile_def_idx(data_slot(slot)))
                        })
                else {
                    continue;
                };
                let form = world.kit_form(source);
                let slot_spec = slot.map(|slot| profile.slot(data_slot(slot), form));
                use halcyon_sim::ProjectileDefinition;
                // One 0415 per two-shot volley, using the actual target at launch.
                // Resonance bounces (117/118) must not trigger another play.
                if def_override == Some(ProjectileDefinition::VoxSonicZoom)
                    && let ProjectileLaunchKind::Tracked { target } = kind
                    && vox_volleys.insert((source, target))
                {
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: Some(target),
                        },
                        vec![Message::ability_target_used(
                            u32::from(wire_id(source)),
                            u32::from(wire_id(target)),
                            SonicZoomAction::Volley as u8,
                        )],
                    ));
                }
                let primary_muzzle = match def_override {
                    _ if origin_actor.is_some() => fnv1a_32_const("CenterBody"),
                    Some(ProjectileDefinition::CelesteTrailStar) => {
                        let offset = match kind {
                            ProjectileLaunchKind::Directed {
                                origin, direction, ..
                            } => {
                                let center = actor.position();
                                (origin.y - center.y) * direction[0]
                                    - (origin.x - center.x) * direction[1]
                            }
                            _ => 0.0,
                        };
                        const TRAIL_MUZZLES: [&str; 7] =
                            ["C_L3", "C_L2", "C_L1", "C_Lead", "C_R1", "C_R2", "C_R3"];
                        let lane = ((offset / 2.2).round() as i32 + 3).clamp(0, 6);
                        fnv1a_32_const(TRAIL_MUZZLES[lane as usize])
                    }
                    Some(ProjectileDefinition::SawMadCannon) => {
                        fnv1a_32_const("GunMuzzleTip_Attack")
                    }
                    Some(ProjectileDefinition::KineticTracer) => fnv1a_32_const("Aemit"),
                    Some(ProjectileDefinition::SilvernailDoubleShot) => {
                        fnv1a_32_const("BasicAttack_RightHand")
                    }
                    Some(ProjectileDefinition::YlvaChargingShot) => {
                        halcyon_data::YlvaAttack::Charging
                            .projectile()
                            .muzzle_primary
                    }
                    Some(ProjectileDefinition::YlvaChargedShot) => {
                        halcyon_data::YlvaAttack::Charged
                            .projectile()
                            .muzzle_primary
                    }
                    Some(ProjectileDefinition::AdagioEmpoweredBolt) => {
                        fnv1a_32_const("BasicAttack_RightHand")
                    }
                    Some(ProjectileDefinition::KrulHellrazor) => fnv1a_32_const("ThrowSword"),
                    Some(ProjectileDefinition::PhinnForcedAccord) => fnv1a_32_const("C_Hook_Start"),
                    Some(ProjectileDefinition::YatesWolfHands) => fnv1a_32_const("HookLocator"),
                    Some(ProjectileDefinition::BaptisteFearsomeShade) => {
                        fnv1a_32_const("ZombieForwardLeft")
                    }
                    Some(
                        ProjectileDefinition::BaptisteSoulFragment
                        | ProjectileDefinition::BaptisteBadMojoEmpowered
                        | ProjectileDefinition::CatherineReflectShot
                        | ProjectileDefinition::ChurnwalkerChainHook
                        | ProjectileDefinition::YatesWolfHandsReturn
                        | ProjectileDefinition::ShinFireShot
                        | ProjectileDefinition::ShinFireShotEmpowered,
                    ) => fnv1a_32_const("CenterBody"),
                    _ => slot_spec.map_or(fnv1a_32_const("CenterBody"), |spec| spec.muzzle_hash()),
                };
                let strike = (def_override == Some(ProjectileDefinition::SkyeSuriStrike))
                    .then(|| skye::strike_projectile(state, source));
                let primary_muzzle = strike.as_ref().map_or(primary_muzzle, |shot| shot.0);
                let (profile_word, baron_tube_instance) =
                    state.projectile_muzzle(source, operand, primary_muzzle);
                let proj_id = state.projectile_ids.allocate();
                let (origin, payload) = match kind {
                    ProjectileLaunchKind::Tracked { target } => (
                        origin_actor
                            .and_then(|id| world.entities.iter_views().find(|e| e.id == id))
                            .map_or(actor.position(), |origin| origin.position()),
                        PendingProjectilePayload::Tracked {
                            origin_actor,
                            target_id: if operand == GLAIVE_A_PROJ_DEF {
                                Some(source)
                            } else {
                                Some(target)
                            },
                            speed: 0.0,
                        },
                    ),
                    ProjectileLaunchKind::Point {
                        destination,
                        radius,
                    } => (
                        actor.position(),
                        PendingProjectilePayload::Point {
                            height: if strike.is_some() {
                                0.
                            } else {
                                packets::GROUND_Y
                            },
                            destination,
                            param: strike
                                .as_ref()
                                .map_or_else(|| wire_point_param(operand, radius), |s| s.1),
                        },
                    ),
                    ProjectileLaunchKind::Directed {
                        origin, direction, ..
                    } if skaarf::fireball(operand) => (
                        origin,
                        PendingProjectilePayload::Oriented {
                            origin,
                            height: crate::replication::messages::movement_point(world, origin)[1],
                            facing: world.actor_motion_direction(source).unwrap_or(direction),
                            direction,
                        },
                    ),
                    ProjectileLaunchKind::Directed {
                        origin, direction, ..
                    } if def_override == Some(ProjectileDefinition::SkyeForwardBarrage) => {
                        skye::begin_barrage(world, state, &mut frames, source, direction);
                        (
                            origin,
                            PendingProjectilePayload::Oriented {
                                origin,
                                height: crate::replication::messages::movement_point(world, origin)
                                    [1],
                                facing: direction,
                                direction,
                            },
                        )
                    }
                    ProjectileLaunchKind::Directed {
                        origin,
                        direction,
                        speed,
                        ..
                    } => (
                        origin,
                        PendingProjectilePayload::Directed {
                            origin,
                            direction,
                            speed_override: wire_speed_override_for_directed(operand, speed),
                        },
                    ),
                };
                let returning = def_override == Some(ProjectileDefinition::KrulHellrazor)
                    || matches!(
                        slot_spec.and_then(|spec| spec.projectile).map(|p| p.kind),
                        Some(ProjectileKind::Directed {
                            returning: true,
                            ..
                        })
                    );
                let audience = emit_projected_projectile(
                    &mut frames,
                    views,
                    seats,
                    world,
                    scope,
                    PendingProjectileFire {
                        source,
                        proj_id,
                        profile_word,
                        baron_tube_instance,
                        operand,
                        payload,
                    },
                );
                if let Some((_, _, Some(dash))) = strike {
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![dash],
                    ));
                }
                state.track_projectile(projectile, operand, proj_id, origin, returning, audience);
            }
            Event::Combat(CombatEvent::ChannelPulse {
                source,
                slot,
                origin,
                direction,
            }) => {
                let dslot = data_slot(slot);
                let Some(actor) = world.entities.iter_views().find(|e| e.id == source) else {
                    continue;
                };
                let Some(profile) = hero_wire_profile(actor.type_id) else {
                    continue;
                };
                if let Some(operand) = profile.slot_projectile_def_idx(dslot) {
                    if cast_released_slots.contains(&(source, dslot)) {
                        continue;
                    }
                    let form = world.kit_form(source);
                    let slot_spec = profile.slot(dslot, form);
                    let profile_word = slot_spec.muzzle_hash();
                    let speed = slot_spec.projectile.map_or(28.0, |p| p.speed);
                    let range = slot_spec.projectile.map_or(10.5, |p| p.range);
                    let proj_id = state.projectile_ids.allocate();
                    let audience = emit_projected_projectile(
                        &mut frames,
                        views,
                        seats,
                        world,
                        scope,
                        PendingProjectileFire {
                            source,
                            proj_id,
                            profile_word,
                            baron_tube_instance: None,
                            operand,
                            payload: PendingProjectilePayload::Directed {
                                origin,
                                direction,
                                speed_override: wire_speed_override_for_directed(operand, speed),
                            },
                        },
                    );
                    let flight_ticks = seconds_to_ticks((range / speed.max(1.0)).clamp(0.15, 1.0));
                    state.untracked_projectiles.push(ActiveUntrackedProjectile {
                        audience,
                        wire_id: proj_id,
                        caster_id: source,
                        origin,
                        dir: (direction[0], direction[1]),
                        range,
                        end_tick: world.tick + flight_ticks,
                        returning: false,
                    });
                } else if actor.type_id == EntityTemplate::Joule.as_raw() && slot == AbilitySlot::C
                {
                    // Joule C (`Big Red Button`) is a 1.5s `ChannelBeam`: emit verified
                    // `Effect_Joule_ProtonCannon_Beam` once per beam channel (1.60s gate)
                    // with non-degenerate facing so multiple overlapping static beams never
                    // linger after the channel ends.
                    let key = (source, source);
                    if !state
                        .channel_debuff_until
                        .get(&key)
                        .is_some_and(|&until| until > world.tick)
                    {
                        let beam_pfx = resolve_pfx_hash(
                            actor.type_id,
                            slot,
                            PfxRole::Zone,
                            PfxArchetype::GroundZone,
                        );
                        let caster_wire = u32::from(wire_id(source));
                        let beam_dir = if direction[0].hypot(direction[1]) > 1e-4 {
                            (direction[0], direction[1])
                        } else {
                            state.last_dir.get(&source).copied().unwrap_or((1.0, 0.0))
                        };
                        state
                            .channel_debuff_until
                            .insert(key, world.tick + seconds_to_ticks(1.60));
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: None,
                            },
                            vec![packets::play_pfx(
                                beam_pfx,
                                caster_wire,
                                origin,
                                packets::LAUNCH_Y,
                                heading_from_dir(beam_dir),
                            )],
                        ));
                    }
                }
            }
            Event::Combat(CombatEvent::CastReleased {
                source,
                slot,
                target,
                ..
            }) => {
                let dslot = data_slot(slot);
                if cast_released_slots.insert((source, dslot)) {
                    let emit_play = state.cast_started.remove(&(source, dslot)).is_none();
                    collect_cast_release_followup(
                        world,
                        state,
                        seats,
                        views,
                        scope,
                        source,
                        slot,
                        target,
                        None,
                        cast_projectiles
                            .get(&(source, dslot))
                            .copied()
                            .unwrap_or_default(),
                        sim_spawned_slots.contains(&(source, dslot)),
                        emit_play,
                        &mut frames,
                    );
                }
            }
            Event::Combat(CombatEvent::Cast {
                source,
                slot,
                target,
                ref projectiles,
            }) => {
                let dslot = data_slot(slot);
                if cast_released_slots.insert((source, dslot)) {
                    let emit_play = state.cast_started.remove(&(source, dslot)).is_none();
                    collect_cast_release_followup(
                        world,
                        state,
                        seats,
                        views,
                        scope,
                        source,
                        slot,
                        target,
                        None,
                        projectiles,
                        sim_spawned_slots.contains(&(source, dslot)),
                        emit_play,
                        &mut frames,
                    );
                }
            }
            Event::Combat(CombatEvent::CastCancelled { source, slot }) => {
                if slot == AbilitySlot::C {
                    varya::cancel_storm(state, source, &mut frames);
                }
                if slot == AbilitySlot::A {
                    state.primary_aim.remove(&source);
                    state.spear_casts.remove(&source);
                }
                let started = state.cast_started.remove(&(source, data_slot(slot)));
                if let Some(actor) = world.entities.iter_views().find(|e| e.id == source) {
                    let actor_wire = u32::from(wire_id(source));
                    let selector = started
                        .or_else(|| catalog::primary_selector(actor.type_id, slot))
                        .unwrap_or(sim_slot_idx(slot) as u8);
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![packets::cancel_ability(actor_wire, selector, false)],
                    ));
                }
                collect_cancel_cleanup(world, state, source, Some(slot), &mut frames);
            }
            // `CombatEvent::ForcedMove` is encoded exclusively by Track 2 `phase2_movement`
            // (which also suppresses same-tick `0x042E`) to prevent duplicate `0x0403`/`0x0409`/`0x0402`.
            Event::HeroAbility(
                ref effect @ (HeroAbilityEvent::LyraSigilHeal { source, target }
                | HeroAbilityEvent::LyraSigilHarm { source, target }),
            ) => {
                let definition = if matches!(effect, HeroAbilityEvent::LyraSigilHeal { .. }) {
                    BuffDefinition::LyraSpiritFlameHeal
                } else {
                    BuffDefinition::LyraSpiritFlameHarm
                };
                if let Some(sigil) = state
                    .active_children
                    .iter()
                    .find(|c| c.owner_id == source && c.template == CombatChildTemplate::LyraSigil)
                    .map(|c| c.actor_id)
                {
                    let msg = lyra::sigil_pulse(
                        u32::from(wire_id(target)),
                        u32::from(wire_id(source)),
                        state.alloc_buff(),
                        sigil,
                        definition,
                    );
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source: target,
                            target: Some(source),
                        },
                        vec![msg],
                    ));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::LyraSigilCooldown {
                source,
                seconds,
                on_death,
            }) => {
                lyra::close_sigil(state, &mut frames, source, seconds, on_death);
            }
            Event::HeroAbility(HeroAbilityEvent::LyraSigilDrain {
                source,
                spent_ticks,
            }) => {
                if let Some(sigil) = state.active_children.iter().find(|child| {
                    child.template == CombatChildTemplate::LyraSigil && child.owner_id == source
                }) {
                    frames.impact_and_cleanup.push((
                        sigil.delivery(),
                        vec![lyra::sigil_drain(sigil.actor_id, spent_ticks)],
                    ));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::LyraHeavySlow {
                source,
                target,
                movement_instance,
                seconds,
            }) => {
                let slow = lyra::Marker {
                    source,
                    target,
                    movement_instance,
                    wire_instance: state.alloc_buff(),
                    expires: world.tick + seconds_to_ticks(seconds),
                };
                frames
                    .impact_and_cleanup
                    .push((slow.delivery(), vec![slow.application(world.tick, true)]));
                state.lyra_slows.push(slow);
            }
            Event::HeroAbility(HeroAbilityEvent::BaptisteMojoHit {
                source,
                target,
                instance,
                movement_instance: Some(movement),
                seconds,
                ..
            }) => {
                // The combat stream applies 938 between HP and the soul projectile.
                // Keep its identity for reconnects and early cleanses.
                state.sim_buffs.insert(
                    (target, movement),
                    ActiveSimBuffWire {
                        target_wire: u32::from(wire_id(target)),
                        source_wire: u32::from(wire_id(source)),
                        wire_instance: instance + u32::from(wire_id(0)),
                        definition: BuffDefinition::BaptisteACc,
                        baron_slow_amount: None,
                        initial_seconds: seconds,
                        expires_tick: sim_buff_expiry_tick(world.tick, seconds),
                        last_sent_remaining: seconds,
                        last_sent_tick: world.tick,
                        last_sent_stacks: 1,
                    },
                );
            }
            Event::HeroAbility(HeroAbilityEvent::BaronMortarSlow {
                source,
                target,
                instance,
                seconds,
                amount,
            }) => {
                // Each shell gets a new application, including hits during an
                // existing slow. The sim's shared Slow key owns cancellation.
                let wire_instance = state.alloc_buff();
                let source_wire = u32::from(wire_id(source));
                let target_wire = u32::from(wire_id(target));
                state.sim_buffs.insert(
                    (target, instance),
                    ActiveSimBuffWire {
                        target_wire,
                        source_wire,
                        wire_instance,
                        definition: BuffDefinition::BaronASlow,
                        baron_slow_amount: Some(amount),
                        initial_seconds: seconds,
                        expires_tick: sim_buff_expiry_tick(world.tick, seconds),
                        last_sent_remaining: seconds,
                        last_sent_tick: world.tick,
                        last_sent_stacks: 1,
                    },
                );
                frames.impact_and_cleanup.push((
                    TargetedDelivery::VisibleTo {
                        source: target,
                        target: Some(source),
                    },
                    vec![packets::baron_mortar_slow(
                        target_wire,
                        source_wire,
                        wire_instance,
                        seconds,
                        amount,
                        true,
                    )],
                ));
            }
            Event::Combat(CombatEvent::BuffApplied { buff }) => {
                if impact_slows.contains(&(buff.target, buff.instance)) {
                    continue;
                }
                // The semantic status snapshot includes the visibility window
                // of an attack. The live release already emits its own 61
                // (and optional 66). Keep the snapshot for a later rejoin.
                if buff.kind == SimBuffKind::Revealed
                    && buff.source == buff.target
                    && world
                        .entities
                        .gameplay_index(buff.target)
                        .is_some_and(|index| world.attack_revealed_this_tick(index))
                {
                    continue;
                }
                // Skye's 602 owns a paired indicator and two caster markers.
                if buff.kind == SimBuffKind::SkyeTargetLock {
                    continue;
                }
                // Recall channel buffs (`def=25` + `def=26`) are emitted atomically alongside
                // `0x0415(withdraw_selector)` and `0x03FB` by Track 2 on `LifecycleEvent::RecallStarted`.
                if buff.kind == SimBuffKind::RecallChannel {
                    continue;
                }
                // Gwen B (`Skedaddle`) already publishes its native `(806, 813)` buff pair via
                // `legacy::skedaddle`; skip the generic `Unstoppable`/`Cleanse` (`def=56`) duplicate.
                if matches!(buff.kind, SimBuffKind::Unstoppable | SimBuffKind::Cleanse)
                    && world
                        .entities
                        .iter_views()
                        .any(|e| e.id == buff.target && e.type_id == EntityTemplate::Gwen.as_raw())
                {
                    continue;
                }
                let effective_source =
                    if buff.source == buff.target && is_negative_debuff(buff.kind) {
                        same_tick_attacker
                            .get(&buff.target)
                            .copied()
                            .unwrap_or(buff.source)
                    } else {
                        buff.source
                    };
                let Some(def) =
                    resolve_sim_buff_for_actor(world, buff.target, effective_source, buff.kind)
                else {
                    continue;
                };
                // `Buff_Churnwalker_ChainTether (775)` dereferences its owner actor on the client
                // (`libGameKindred.so` `0xc9eb64`): require a living Churnwalker source hero.
                if def == BuffDefinition::ChurnwalkerChainTether
                    && !world.entities.iter_views().any(|e| {
                        e.id == effective_source
                            && e.type_id == EntityTemplate::Churnwalker.as_raw()
                            && e.hp() > 0.0
                    })
                {
                    continue;
                }
                let target_wire = u32::from(wire_id(buff.target));
                let source_wire = u32::from(wire_id(effective_source));
                let wire_instance = if buff.instance != 0 {
                    buff.instance
                } else {
                    state.alloc_buff()
                };
                let mut batch = Vec::new();
                // c65272bb Tony 1517 at 48.629s and 49.627s: declare the
                // new stage at full duration, then trim it to the shared window.
                let follow_up = matches!(
                    def,
                    BuffDefinition::TonyAChargedAttack2 | BuffDefinition::TonyAChargedAttack3
                );
                let initial_seconds = if matches!(
                    def,
                    BuffDefinition::BlackfeatherUltBonusDefense | BuffDefinition::BlockDebuffs
                ) {
                    // 04 #17562..64: both grants show 0.9, the pool drops at +0.8.
                    buff.remaining_seconds + 0.1
                } else if def == BuffDefinition::TonyPerkBarrierControl {
                    // The initial declaration uses the unquantized level curve.
                    world.entities.gameplay_index(buff.target).map_or(
                        buff.remaining_seconds,
                        |idx| {
                            halcyon_data::ability_profiles::tony_barrier_cooldown(
                                world.entities.level(idx),
                            )
                        },
                    )
                } else if follow_up {
                    state
                        .sim_buffs
                        .values()
                        .find(|b| {
                            b.target_wire == target_wire
                                && b.definition == BuffDefinition::TonyASpeedBoostAndDamage
                        })
                        .map_or(buff.remaining_seconds, |b| b.initial_seconds)
                } else {
                    buff.remaining_seconds
                };
                if let Some(m) = packets::apply_buff(
                    target_wire,
                    source_wire,
                    wire_instance,
                    def,
                    initial_seconds,
                ) {
                    if matches!(
                        def,
                        BuffDefinition::IdrisAEmpoweredAttackAvailable
                            | BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                    ) && buff.source == buff.target
                        && !world.idris_unlocked_paths(buff.target).0
                    {
                        idris::shroudstep(state, world.tick, buff.target, def, m, &mut batch);
                    } else if def != BuffDefinition::BaptisteBTetherTarget {
                        // 939 accompanies the impact. Track its lifetime here
                        // for early cancels and reconnects.
                        batch.push(m);
                    }
                    if buff.stacks > 1
                        && let Some(stack_msg) =
                            packets::update_buff_stack(target_wire, wire_instance, buff.stacks)
                    {
                        batch.push(stack_msg);
                    }
                    if let Some(pairs) = empowered_aa_override(def) {
                        let mut ov = EmpoweredAaOverride::mapped(target_wire, pairs);
                        ov.afterburn = def == BuffDefinition::GlaiveAfterburnKnockbackWindUp;
                        if follow_up || def == BuffDefinition::TonyAChargedAttack1 {
                            ov.punch_keys = &[1, 2, 3];
                        }
                        ov.emit_apply(&mut batch);
                        state.aa_overrides.insert((buff.target, wire_instance), ov);
                    }
                    if follow_up
                        && let Some(m) = packets::update_buff_duration(
                            target_wire,
                            wire_instance,
                            buff.remaining_seconds,
                        )
                    {
                        batch.push(m);
                    }
                    state.sim_buffs.insert(
                        (buff.target, buff.instance),
                        ActiveSimBuffWire {
                            target_wire,
                            source_wire,
                            wire_instance,
                            definition: def,
                            baron_slow_amount: None,
                            initial_seconds,
                            expires_tick: sim_buff_expiry_tick(world.tick, buff.remaining_seconds),
                            last_sent_remaining: buff.remaining_seconds,
                            last_sent_tick: world.tick,
                            last_sent_stacks: buff.stacks.max(1),
                        },
                    );
                }
                // Official Grace empowered AA slam (`Effect_Grace_AA_Impact = 0x8a575b41`):
                // Grace's heroic perk `Retribution` slows nearby enemies on every 2nd basic attack
                // (her only kit slow); emit at most once per slam tick.
                if buff.kind == SimBuffKind::Slow
                    && effective_source != buff.target
                    && world.entities.iter_views().any(|e| {
                        e.id == effective_source && e.type_id == EntityTemplate::Grace.as_raw()
                    })
                    && grace_slam_pfx_emitted.insert(effective_source)
                    && let Some(target_pos) = world
                        .entities
                        .iter_views()
                        .find(|e| e.id == buff.target)
                        .map(|e| e.position())
                {
                    batch.push(packets::play_pfx(
                        EFFECT_GRACE_AA_IMPACT,
                        source_wire,
                        target_pos,
                        packets::GROUND_Y,
                        0.0,
                    ));
                }
                if !batch.is_empty() {
                    // In c65272bb all 32 Dance of Leaves slows follow both
                    // damage components for their victim on the same tick.
                    let delivery = if follow_up
                        || def == BuffDefinition::LanceImmobilize
                        || packets::is_kit_mark(def)
                        || (world.is_5v5_enabled() && def == BuffDefinition::InaraASlow)
                    {
                        &mut frames.impact_and_cleanup
                    } else {
                        &mut frames.cast_and_launch
                    };
                    delivery.push((
                        TargetedDelivery::VisibleTo {
                            source: buff.target,
                            target: (effective_source != buff.target).then_some(effective_source),
                        },
                        batch,
                    ));
                }
            }
            Event::Combat(CombatEvent::BuffUpdated {
                target,
                instance,
                remaining_seconds,
                stacks,
            }) => {
                if impact_slows.contains(&(target, instance)) {
                    continue;
                }
                if let Some(seconds) = remaining_seconds
                    && let Some(pair) =
                        skaarf::refresh(state, (target, instance), world.tick, seconds)
                {
                    frames.impact_and_cleanup.push((pair.0, vec![pair.1]));
                    continue;
                }
                if state
                    .sim_buffs
                    .get(&(target, instance))
                    .is_some_and(|b| alpha::is_overload(b.definition))
                {
                    let batch = alpha::refresh(
                        state,
                        (target, instance),
                        world.tick,
                        remaining_seconds,
                        stacks,
                    );
                    if !batch.is_empty() {
                        frames.impact_and_cleanup.push((
                            TargetedDelivery::VisibleTo {
                                source: target,
                                target: None,
                            },
                            batch,
                        ));
                    }
                    continue;
                }
                if let Some(active) = state.sim_buffs.get_mut(&(target, instance)) {
                    let mut batch = Vec::new();
                    if let Some(secs) = remaining_seconds {
                        active.expires_tick = sim_buff_expiry_tick(world.tick, secs);
                    }
                    if let Some(secs) = remaining_seconds
                        && !is_vision_reveal_buff(active.definition)
                    {
                        let elapsed_ticks = world.tick.saturating_sub(active.last_sent_tick);
                        let elapsed = elapsed_ticks as f32 / TICK_HZ as f32;
                        let expected_remaining = (active.last_sent_remaining - elapsed).max(0.0);
                        let delta = secs - expected_remaining;
                        // Match official VG (`#266`): never send `0x0441` to top up a buff while
                        // plenty of local client duration remains (e.g. Taka 6s /
                        // Kestrel 6s refreshed every 2s); emit only when nearing expiry (`<= 0.6s`
                        // remaining after `>= 2s` elapsed) or on a large abrupt cut (`delta <= -2s`).
                        let near_expiry_refresh = expected_remaining <= 0.6
                            && delta >= 1.0
                            && elapsed_ticks >= 2 * TICK_HZ;
                        let large_duration_cut = delta <= -2.0;
                        if (near_expiry_refresh || large_duration_cut)
                            && let Some(m) = packets::update_buff_duration(
                                active.target_wire,
                                active.wire_instance,
                                secs,
                            )
                        {
                            active.last_sent_remaining = secs;
                            active.last_sent_tick = world.tick;
                            batch.push(m);
                        }
                    }
                    if let Some(count) = stacks
                        && count != active.last_sent_stacks
                        && let Some(m) = packets::update_buff_stack(
                            active.target_wire,
                            active.wire_instance,
                            count,
                        )
                    {
                        active.last_sent_stacks = count;
                        batch.push(m);
                    }
                    if !batch.is_empty() {
                        frames.impact_and_cleanup.push((
                            TargetedDelivery::VisibleTo {
                                source: target,
                                target: None,
                            },
                            batch,
                        ));
                    }
                }
            }
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out,
            }) => {
                // The movement effect can end early on cleanse. A marker with
                // zero slow does not own any of the target's control effects.
                field::remove_movement(state, target, instance, timed_out, &mut frames);
                state.lyra_slows.retain(|slow| {
                    if slow.target != target || slow.movement_instance != Some(instance) {
                        return true;
                    }
                    if let Some(message) =
                        packets::end_buff(u32::from(wire_id(target)), slow.wire_instance, timed_out)
                    {
                        frames
                            .impact_and_cleanup
                            .push((slow.delivery(), vec![message]));
                    }
                    false
                });
                if let Some(active) = state.sim_buffs.remove(&(target, instance)) {
                    if timed_out && active.definition == BuffDefinition::SkaarfBurn {
                        continue;
                    }
                    // In c65272bb, Varya's two-second Vanguard (15917/15918)
                    // expires locally. An interruption can still cancel it.
                    if timed_out
                        && active.definition == BuffDefinition::ArdanBarrier
                        && active.source_wire != active.target_wire
                        && active.expires_tick.is_some_and(|end| world.tick >= end)
                    {
                        continue;
                    }
                    if active.definition == BuffDefinition::BaptisteBTetherTarget
                        && (timed_out || active.expires_tick.is_some_and(|end| world.tick >= end))
                    {
                        continue;
                    }
                    // Ordinary death at 99.435s clears both effects locally.
                    // Reboot at 53.826s leaves Alpha alive and sends both 0445s.
                    if (alpha::is_overload(active.definition)
                        || active.definition == BuffDefinition::GlaiveAfterburnKnockbackWindUp)
                        && world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|i| world.entities.hp(i) <= 0.)
                    {
                        continue;
                    }
                    let mut batch = Vec::new();
                    let consumed_pair = active.definition
                        == BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                        && state
                            .idris_shroudsteps
                            .get_mut(&target)
                            .is_some_and(|step| {
                                step.finish_attack(active.target_wire, world.tick, &mut batch)
                            });
                    if let Some(m) = packets::end_buff_for_def(
                        active.target_wire,
                        active.wire_instance,
                        active.definition,
                        active.initial_seconds,
                        timed_out
                            && !consumed_pair
                            && !(matches!(
                                active.definition,
                                BuffDefinition::LanceGuard
                                    | BuffDefinition::LanceEmpoweredAutoattackAvailable
                                    | BuffDefinition::LanceImmobilize
                                    | BuffDefinition::GlaiveAfterburnKnockbackWindUp
                            ) && active.expires_tick.is_some_and(|end| world.tick < end)),
                    ) {
                        batch.push(m);
                    }
                    // Rona's second-hit window owns its AA replacements. ARAL-06
                    // cancels 578 on B2 (otherwise expires locally), with no 041B.
                    if let Some(ov) = state.aa_overrides.remove(&(target, active.wire_instance))
                        && active.definition != BuffDefinition::RonaSecondHitAvailable
                    {
                        ov.emit_clear(&mut batch);
                    }
                    if !batch.is_empty() {
                        // 752 is reused when a second dash cancels the first
                        // pause. Cancel before applying its replacement.
                        let delivery = if active.definition == BuffDefinition::LanceStaminaPause {
                            &mut frames.cast_and_launch
                        } else {
                            &mut frames.impact_and_cleanup
                        };
                        delivery.push((
                            TargetedDelivery::VisibleTo {
                                source: target,
                                target: None,
                            },
                            batch,
                        ));
                    }
                }
            }
            Event::Combat(CombatEvent::AbilityOverrideChanged {
                source,
                slot,
                stage,
                remaining_seconds,
            }) => {
                let caster_wire = u32::from(wire_id(source));
                if stage > 0 {
                    if slot == AbilitySlot::B
                        && stage == 1
                        && let Some(batch) = arc_recursion::start(world, state, source)
                    {
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: None,
                            },
                            batch,
                        ));
                    }
                    let expires_tick = world.tick + seconds_to_ticks(remaining_seconds);
                    if let Some(existing) = state
                        .recasts
                        .iter_mut()
                        .find(|r| r.caster_id == source && r.slot == slot)
                    {
                        existing.expires_tick = expires_tick;
                        // Three-Ring Circus advances A1 -> A2 -> A3 in one window.
                        if stage == 2
                            && existing.ability_id == "Ability__Ozo__A1"
                            && let Some(next) =
                                lookup_hero_ability_slots_by_raw(EntityTemplate::Ozo.as_raw())
                                    .and_then(|slots| slots.index_of("Ability__Ozo__A3"))
                            && existing.override_selector != next
                        {
                            existing.override_selector = next;
                            frames.cast_and_launch.push((
                                TargetedDelivery::VisibleTo {
                                    source,
                                    target: None,
                                },
                                vec![packets::override_ability(
                                    caster_wire,
                                    u32::from(existing.primary_selector),
                                    u32::from(next),
                                    0,
                                )],
                            ));
                        }
                    } else if let Some(actor) = world.entities.iter_views().find(|e| e.id == source)
                        && let Some(profile) = hero_wire_profile(actor.type_id)
                        && let Some(primary_selector) =
                            catalog::primary_selector(actor.type_id, slot)
                    {
                        let form = world.kit_form(source);
                        let slot_spec = profile.slot(data_slot(slot), form);
                        if let Some(rec) = slot_spec.recast {
                            let rank = world
                                .entities
                                .iter()
                                .position(|e| e.id == source)
                                .map_or(1, |idx| {
                                    world.entities.ability_ranks(idx)[sim_slot_idx(slot)]
                                });
                            let cd_seconds = effective_wire_cooldown(
                                world,
                                source,
                                actor.type_id,
                                slot,
                                form,
                                rank,
                                world.tick,
                            );
                            let ability_id =
                                ability_id_for_hero_slot(actor.type_id, data_slot(slot), form);
                            let active = ActiveRecast {
                                caster_id: source,
                                caster_wire,
                                slot,
                                primary_selector,
                                override_selector: rec.override_selector,
                                ability_id,
                                cd_seconds,
                                cd_on_recast: rec.cd_on_recast,
                                expires_tick,
                            };
                            if let Some(message) = active.open_message() {
                                frames.cast_and_launch.push((
                                    TargetedDelivery::VisibleTo {
                                        source,
                                        target: None,
                                    },
                                    vec![message],
                                ));
                            }
                            state.recasts.push(active);
                        }
                    }
                } else if let Some(pos) = state
                    .recasts
                    .iter()
                    .position(|r| r.caster_id == source && r.slot == slot)
                {
                    let rec = state.recasts.remove(pos);
                    let mut batch = Vec::new();
                    batch.extend(rec.clear_message());
                    let mut window = if slot == AbilitySlot::B {
                        state.arc_recursions.remove(&source)
                    } else {
                        None
                    };
                    if let Some(window) = &mut window {
                        window.close_control(world.tick, &mut batch);
                    }
                    if rec.cd_on_recast
                        && !events.contains(
                            &HeroAbilityEvent::TakedownCooldownReset { source, slot }.into(),
                        )
                    {
                        batch.push(packets::modify_cooldown(
                            caster_wire,
                            fnv1a_32(rec.ability_id),
                            recast_expiry_cooldown(
                                world,
                                source,
                                rec.slot,
                                rec.cd_seconds,
                                world.tick,
                            ),
                            CooldownMode::Set,
                        ));
                    }
                    if let Some(window) = window {
                        window.close_buttons(&mut batch);
                    }
                    // ARAL 01 ff8a37e1: all seven redashes close Arc Recursion
                    // with B's 0428 then 043C for the spear queue, never a play.
                    if matches!(
                        varya_dashes.get(&(source, data_slot(slot))),
                        Some(halcyon_sim::ArcRecursionPhase::Redash)
                    ) {
                        let queue =
                            lookup_hero_ability_slots_by_raw(EntityTemplate::Varya.as_raw())
                                .and_then(|slots| slots.index_of("Ability__Varya__A_Queue"))
                                .expect("Varya spear queue");
                        batch.push(packets::cancel_ability(caster_wire, queue, false));
                    }
                    if !batch.is_empty() {
                        frames.impact_and_cleanup.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: None,
                            },
                            batch,
                        ));
                    }
                }
            }
            Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                source,
                instance,
                attack_target,
            }) => {
                let actor_wire = u32::from(wire_id(source));
                let wire_instance = instance.saturating_add(1499);
                let ov = EmpoweredAaOverride {
                    standalone_buff: Some(BuffDefinition::RingoDoubleDownCritNext),
                    ..EmpoweredAaOverride::uniform(actor_wire, [8, 9, 10], 3)
                };
                if attack_target.is_some() {
                    let mut batch = Vec::new();
                    if let Some(m) = packets::end_buff(actor_wire, wire_instance, false) {
                        batch.push(m);
                    }
                    state.aa_overrides.remove(&(source, wire_instance));
                    ov.emit_clear(&mut batch);
                    if !batch.is_empty() {
                        frames.impact_and_cleanup.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: attack_target,
                            },
                            batch,
                        ));
                    }
                } else {
                    let mut batch = Vec::new();
                    if let Some(m) = packets::apply_buff(
                        actor_wire,
                        actor_wire,
                        wire_instance,
                        BuffDefinition::RingoDoubleDownCritNext,
                        -1.0,
                    ) {
                        batch.push(m);
                    }
                    ov.emit_apply(&mut batch);
                    state.aa_overrides.insert((source, wire_instance), ov);
                    if !batch.is_empty() {
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source,
                                target: None,
                            },
                            batch,
                        ));
                    }
                }
            }
            Event::Combat(CombatEvent::ProjectileEnded {
                projectile,
                source,
                target,
                position,
                reason,
            }) => {
                if let Some(active) = state.active_projectiles.remove(&projectile)
                    && reason != ProjectileEnd::CancelledBeforeLaunch
                    && (active.finish != ProjectileFinish::Spitfire || target.is_some())
                    && let Some(m) = packets::detonate_projectile(
                        active.wire_id,
                        position.unwrap_or(active.origin),
                        if active.finish == ProjectileFinish::Spitfire {
                            skaarf::flight_height(world, active.origin)
                        } else if active.finish == ProjectileFinish::Afterburn {
                            crate::replication::messages::movement_point(
                                world,
                                position.unwrap_or(active.origin),
                            )[1]
                        } else {
                            packets::LAUNCH_Y
                        },
                        u8::from(!matches!(
                            active.finish,
                            ProjectileFinish::Returning | ProjectileFinish::Afterburn
                        )),
                    )
                {
                    active
                        .audience
                        .finish(seats, &mut frames, source, target, m);
                }
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                let mut batch = Vec::new();
                state.idris_shroudsteps.remove(&id);
                state.idris_swings.remove(&id);
                state.alpha_terminations.remove(&id);
                arc_recursion::interrupt(state, id, world.tick, &mut batch);
                batch.extend(varya::consume_quick_spear(state, id));
                let mut keep_buffs = Vec::with_capacity(state.legacy_buffs.len());
                for b in state.legacy_buffs.drain(..) {
                    if b.target_id == id {
                        if let Some(instance) = b.instance
                            && let Some(m) = packets::end_buff(b.target_wire, instance, false)
                        {
                            batch.push(m);
                        }
                        if let Some((actor, stat, delta)) = b.stat_undo {
                            batch.push(packets::attribute_delta(actor, actor, stat, delta));
                        }
                    } else {
                        keep_buffs.push(b);
                    }
                }
                state.legacy_buffs = keep_buffs;

                let mut keep_recasts = Vec::with_capacity(state.recasts.len());
                for r in state.recasts.drain(..) {
                    if r.caster_id == id {
                        batch.extend(r.clear_message());
                    } else {
                        keep_recasts.push(r);
                    }
                }
                state.recasts = keep_recasts;

                let dead_aa_keys: Vec<_> = state
                    .aa_overrides
                    .keys()
                    .copied()
                    .filter(|(actor, _)| *actor == id)
                    .collect();
                for key in dead_aa_keys {
                    if let Some(ov) = state.aa_overrides.remove(&key) {
                        if ov.standalone_buff.is_some()
                            && let Some(m) = packets::end_buff(ov.actor_wire, key.1, false)
                        {
                            batch.push(m);
                        }
                        ov.emit_clear(&mut batch);
                    }
                }
                if let Some(inst) = state.gwen_boomstick.remove(&id) {
                    let actor_wire = u32::from(wire_id(id));
                    if let Some(m) = packets::end_buff(actor_wire, inst, false) {
                        batch.push(m);
                    }
                    EmpoweredAaOverride::uniform(actor_wire, [8, 9, 10], 0).emit_clear(&mut batch);
                }
                if state.last_form.get(&id).is_some_and(|&form| form != 0) {
                    let actor_wire = u32::from(wire_id(id));
                    sync_dual_form_override(
                        &mut batch,
                        state,
                        id,
                        actor_wire,
                        EntityTemplate::Malene.as_raw(),
                        0,
                    );
                }
                if let Some(previous) = state.rona_whirlwinds.remove(&id) {
                    let actor_wire = u32::from(wire_id(id));
                    if previous.channeling
                        && let Some(m) = packets::end_buff(actor_wire, previous.whirlwind, false)
                    {
                        batch.push(m);
                    }
                    if let Some(m) = packets::end_buff(actor_wire, previous.fortification, false) {
                        batch.push(m);
                    }
                }
                state.idris_lockouts.remove(&id);
                state.lyra_slows.retain(|slow| slow.target != id);
                let dead_sim_buff_keys: Vec<(u32, u32)> = state
                    .sim_buffs
                    .keys()
                    .copied()
                    .filter(|(target, _)| *target == id)
                    .collect();
                for key in dead_sim_buff_keys {
                    if let Some(active) = state.sim_buffs.remove(&key)
                        && let Some(m) =
                            packets::end_buff(active.target_wire, active.wire_instance, false)
                    {
                        batch.push(m);
                    }
                }
                let dead_chain_keys: Vec<(u32, u32)> = state
                    .churnwalker_chains
                    .keys()
                    .copied()
                    .filter(|(owner, victim)| *owner == id || *victim == id)
                    .collect();
                for key in dead_chain_keys {
                    if let Some(chain) = state.churnwalker_chains.remove(&key)
                        && let Some(m) = packets::end_buff(chain.target_wire, chain.instance, false)
                    {
                        batch.push(m);
                    }
                }
                state.cast_started.retain(|(caster, _), _| *caster != id);
                state.primary_aim.remove(&id);
                state.spear_casts.remove(&id);

                if !batch.is_empty() {
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source: id,
                            target: None,
                        },
                        batch,
                    ));
                }
            }
            Event::Combat(CombatEvent::Damage {
                source,
                target,
                presentation: Some(pres),
                ..
            }) if source != target
                && pres.origin == halcyon_sim::DamageOrigin::Ability
                && pres.school == halcyon_sim::DamageSchool::Crystal
                && world
                    .entities
                    .iter_views()
                    .any(|e| e.id == source && e.type_id == EntityTemplate::Petal.as_raw()) =>
            {
                // Petal's summoned Munions bite continuously via `KitEffectKind::SummonPet`
                // without emitting per-bite casts/projectiles; apply official hero-safe
                // `Buff_Petal_Yummy (422)` (`f24=1, f2d=1`) once per 2.5s on the victim so
                // players see active Munion-bite feedback instead of silent damage.
                let key = (source, target);
                if !state
                    .channel_debuff_until
                    .get(&key)
                    .is_some_and(|&until| until > world.tick)
                {
                    let inst = state.alloc_buff();
                    if let Some(m) = packets::apply_buff(
                        u32::from(wire_id(target)),
                        u32::from(wire_id(source)),
                        inst,
                        BuffDefinition::PetalYummy,
                        3.0,
                    ) {
                        state
                            .channel_debuff_until
                            .insert(key, world.tick + seconds_to_ticks(2.5));
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source: target,
                                target: Some(source),
                            },
                            vec![m],
                        ));
                    }
                }
            }
            Event::Combat(CombatEvent::Damage {
                source,
                target,
                presentation: Some(pres),
                ..
            }) if source != target
                && pres.origin == halcyon_sim::DamageOrigin::Ability
                && pres.school == halcyon_sim::DamageSchool::Crystal
                && world.entities.iter_views().any(|e| {
                    e.id == source
                        && e.type_id == EntityTemplate::Churnwalker.as_raw()
                        && e.hp() > 0.0
                }) =>
            {
                // Official Churnwalker chain tether visuals (`#253` binary spec):
                // - A hit (`Hook & Chain`): `Buff_Churnwalker_ChainTether (775)` (8.0s)
                // - B pull (`Torment`) on an already-chained target: `Buff_Churnwalker_ChainTetherPull (777)` (0.8s)
                // `source` is guaranteed to be a living Churnwalker hero wire ID (`0xc9eb64` safety).
                let target_wire = u32::from(wire_id(target));
                let source_wire = u32::from(wire_id(source));
                let key = (source, target);
                let has_sim_chain = state.sim_buffs.iter().any(|((t, _), active)| {
                    *t == target
                        && active.source_wire == source_wire
                        && active.definition == BuffDefinition::ChurnwalkerChainTether
                });
                if churnwalker_cast_slots.contains(&(source, DataAbilitySlot::A)) {
                    let already_active = has_sim_chain
                        || state
                            .churnwalker_chains
                            .get(&key)
                            .is_some_and(|c| c.expires_tick > world.tick);
                    if !already_active {
                        let inst = state.alloc_buff();
                        if let Some(m) = packets::apply_buff(
                            target_wire,
                            source_wire,
                            inst,
                            BuffDefinition::ChurnwalkerChainTether,
                            8.0,
                        ) {
                            state.churnwalker_chains.insert(
                                key,
                                ActiveChurnwalkerChain {
                                    target_wire,
                                    source_wire,
                                    instance: inst,
                                    expires_tick: world.tick + seconds_to_ticks(8.0),
                                },
                            );
                            frames.cast_and_launch.push((
                                TargetedDelivery::VisibleTo {
                                    source: target,
                                    target: Some(source),
                                },
                                vec![m],
                            ));
                        }
                    }
                } else if churnwalker_cast_slots.contains(&(source, DataAbilitySlot::B))
                    && (has_sim_chain
                        || state
                            .churnwalker_chains
                            .get(&key)
                            .is_some_and(|c| c.expires_tick > world.tick))
                {
                    let inst = state.alloc_buff();
                    if let Some(m) = packets::apply_buff(
                        target_wire,
                        source_wire,
                        inst,
                        BuffDefinition::ChurnwalkerChainTetherPull,
                        0.8,
                    ) {
                        frames.cast_and_launch.push((
                            TargetedDelivery::VisibleTo {
                                source: target,
                                target: Some(source),
                            },
                            vec![m],
                        ));
                    }
                }
            }
            // Authoritative projector intentionally ignores all other `CombatEvent::Damage` and
            // `CombatEvent::Heal`: zero speculative hit windows, zero fake CC/knockback/bounce,
            // zero `0x4FD88F29` heal spam.
            _ => {}
        }
    }

    frames
}

// ---------------------------------------------------------------------------
// Legacy Room-mutating bridge helpers (kept compiling until Track 2 switches
// `Room::tick_inner` over to `collect_tick_frames` + single-flush `FrameFlush`)
// ---------------------------------------------------------------------------

fn deliver_targeted(room: &mut Room, delivery: TargetedDelivery, batch: &[Message]) {
    if batch.is_empty() {
        return;
    }
    match delivery {
        TargetedDelivery::PrivateSeat(seat_idx) => {
            if let Some(seat) = room.seats.get(seat_idx)
                && seat.scene_events_ready()
                && let Some(peer) = seat.gameplay_peer()
            {
                room.scene_views[seat_idx]
                    .mirror
                    .observe_child_lifecycle(batch);
                peer.send(Delivery::Private(batch.to_vec()));
            }
        }
        TargetedDelivery::DeclaredChild { slot, actor } => {
            for (seat, view) in room.seats.iter().zip(&mut room.scene_views) {
                if seat.scene_events_ready()
                    && view.mirror.knows_child(slot, actor)
                    && let Some(peer) = seat.gameplay_peer()
                {
                    view.mirror.observe_child_lifecycle(batch);
                    peer.send(Delivery::Private(batch.to_vec()));
                }
            }
            room.project_all_observers(|view| {
                if let Some(v) = view {
                    if !v.mirror.knows_child(slot, actor) {
                        return None;
                    }
                    v.mirror.observe_child_lifecycle(batch);
                }
                Some(batch.to_vec())
            });
        }
        TargetedDelivery::AllDeclared { actor } | TargetedDelivery::AfterBasicHit { actor, .. } => {
            let team_batch = TeamBatch::new(batch.to_vec());
            for (seat, view) in room.seats.iter().zip(&mut room.scene_views) {
                if seat.scene_events_ready()
                    && view.knows(actor)
                    && let Some(peer) = seat.gameplay_peer()
                {
                    view.mirror.observe_child_lifecycle(batch);
                    peer.send(Delivery::Team(team_batch.clone()));
                }
            }
            room.project_all_observers(|view| {
                if let Some(v) = view {
                    if !v.knows(actor) {
                        return None;
                    }
                    v.mirror.observe_child_lifecycle(batch);
                }
                Some(batch.to_vec())
            });
        }
        TargetedDelivery::VisibleTo { source, target } => {
            deliver_hero_batch(room, source, target, batch);
        }
        TargetedDelivery::Observers { source, target }
        | TargetedDelivery::ProjectileEnd { source, target, .. } => {
            if let TargetedDelivery::ProjectileEnd { recipients, .. } = delivery {
                for index in 0..room.seats.len() {
                    if recipients & (1u16 << index) != 0 {
                        deliver_targeted(room, TargetedDelivery::PrivateSeat(index), batch);
                    }
                }
            }
            room.project_observer_scenes(|view| {
                if !view.knows(source) || target.is_some_and(|id| !view.knows(id)) {
                    return None;
                }
                view.mirror.observe_child_lifecycle(batch);
                Some(batch.to_vec())
            });
        }
    }
}

fn deliver_frames_to_room(room: &mut Room, frames: AbilityTickFrames) {
    for (delivery, batch) in &frames.cast_and_launch {
        deliver_targeted(room, *delivery, batch);
    }
    if !frames.observer_launches.is_empty() || !frames.observer_beams.is_empty() {
        room.project_observer_scenes(|view| {
            let msgs = frames.project_observer_launches(view);
            (!msgs.is_empty()).then_some(msgs)
        });
    }
    for (delivery, batch) in frames.impact_and_cleanup {
        deliver_targeted(room, delivery, &batch);
    }
}

fn deliver_hero_batch(room: &mut Room, source: u32, target: Option<u32>, batch: &[Message]) {
    if batch.is_empty() {
        return;
    }
    let needs_zone_gate = batch.iter().any(|m| {
        matches!(
            m.known_opcode(),
            Some(crate::Opcode::CreateZoneOfControl | crate::Opcode::CreateRectZoneOfControl)
        )
    });
    let caster_idx = room.world.entities.iter().position(|e| e.id == source);
    let mut hidden_teardowns = None;
    let mut send_hidden_teardowns = |seat: &Seat| {
        if let Some(peer) = seat.gameplay_peer() {
            let teardowns = hidden_teardowns.get_or_insert_with(|| {
                batch
                    .iter()
                    .filter(|m| m.is(crate::Opcode::DestroyZoneOfControl))
                    .cloned()
                    .collect::<Vec<_>>()
            });
            if !teardowns.is_empty() {
                peer.send(Delivery::Private(teardowns.clone()));
            }
        }
    };
    let filter_for_view = |view: Option<&View>| -> Vec<Message> {
        if !needs_zone_gate {
            return batch.to_vec();
        }
        let knows_source = view.is_some_and(|v| v.knows(source));
        batch
            .iter()
            .filter(|m| {
                knows_source
                    || !matches!(
                        m.known_opcode(),
                        Some(
                            crate::Opcode::CreateZoneOfControl
                                | crate::Opcode::CreateRectZoneOfControl
                        )
                    )
            })
            .cloned()
            .collect()
    };

    if let Some(idx) = caster_idx
        && let Some(seat) = room.seats.get(idx)
        && seat.scene_events_ready()
        && let Some(peer) = seat.gameplay_peer()
    {
        let msgs = filter_for_view(room.scene_views.get(idx));
        if !msgs.is_empty() {
            peer.send(Delivery::Private(msgs));
        }
    }
    for (seat_idx, (seat, actor)) in room.seats.iter().zip(&room.world.entities).enumerate() {
        if actor.id == source || !seat.scene_events_ready() {
            continue;
        }
        let visible = &room.visible[usize::from(actor.team)];
        if !visible.contains(&source) || !target.is_none_or(|id| visible.contains(&id)) {
            send_hidden_teardowns(seat);
            continue;
        }
        if let Some(peer) = seat.gameplay_peer() {
            let msgs = filter_for_view(room.scene_views.get(seat_idx));
            if !msgs.is_empty() {
                peer.send(Delivery::Private(msgs));
            }
        }
    }
    if needs_zone_gate {
        room.project_observer_scenes(|view| {
            let msgs = filter_for_view(Some(view));
            (!msgs.is_empty()).then_some(msgs)
        });
    } else {
        room.publish_observers(batch);
    }
}

pub(crate) fn plays_on_release(hero: u16, slot: AbilitySlot, target: CastTarget) -> bool {
    // Keep 0416 and the position anchor on the same frame as the field,
    // portal pair or projectile windup. A cancelled cast creates none of them.
    matches!(
        (EntityTemplate::from_raw(hero), slot, target),
        (
            Some(EntityTemplate::Lyra),
            AbilitySlot::A | AbilitySlot::C,
            CastTarget::Point(_)
        ) | (Some(EntityTemplate::Lorelai), _, _)
            | (Some(EntityTemplate::Idris), AbilitySlot::C, _)
    )
}

/// Legacy bridge: returns `true` if `CastStarted` already emitted `0x0415`/`0x0416` for `(source, slot)`.
pub(crate) fn take_cast_started(room: &mut Room, source: u32, slot: AbilitySlot) -> bool {
    room.ability_wire.take_cast_started(source, slot)
}

/// Legacy bridge: emit HeroKit follow-up frames on cast release through `room.ability_wire`.
pub(super) fn on_cast(
    room: &mut Room,
    _idx: usize,
    source: u32,
    slot: AbilitySlot,
    target: CastTarget,
    role: Option<CatalogSlotRole>,
    projectiles: &[halcyon_sim::CastProjectile],
) {
    let mut state = std::mem::take(&mut room.ability_wire);
    state.maybe_reset_for_tick(room.world.tick);
    let mut frames = AbilityTickFrames::default();
    collect_cast_release_followup(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        ProjectileScope::InSight,
        source,
        slot,
        target,
        role,
        projectiles,
        false,
        false,
        &mut frames,
    );
    room.ability_wire = state;
    deliver_frames_to_room(room, frames);
}

/// Legacy bridge: handle explicit player cast/channel cancellation (`0x0414`).
pub(crate) fn on_cancel(room: &mut Room, caster_id: u32, slot: Option<AbilitySlot>) {
    let mut state = std::mem::take(&mut room.ability_wire);
    state.maybe_reset_for_tick(room.world.tick);
    let mut frames = AbilityTickFrames::default();
    collect_cancel_cleanup(&room.world, &mut state, caster_id, slot, &mut frames);
    room.ability_wire = state;
    deliver_frames_to_room(room, frames);
}

/// Legacy bridge: handle authoritative combat/lifecycle events via the pure projector.
pub(crate) fn on_combat_event(room: &mut Room, event: &Event) {
    let mut state = std::mem::take(&mut room.ability_wire);
    let frames = collect_tick_frames_with_scope(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        std::slice::from_ref(event),
        ProjectileScope::InSight,
        &[],
    );
    room.ability_wire = state;
    deliver_frames_to_room(room, frames);
}

/// Casual ARAL uses its own ability publisher. Only Red Mist uses this tracker there.
pub(super) fn publish_rona_whirlwinds(room: &mut Room) {
    let mut batches = BTreeMap::new();
    let state = &mut room.ability_wire;
    state.maybe_reset_for_tick(room.world.tick);
    collect_rona_whirlwinds(&room.world, state, &mut batches);
    for (source, batch) in batches {
        deliver_hero_batch(room, source, None, &batch);
    }
}

/// Restore a visible Rona's active Red Mist buffs from a room-level [`AbilityWireState`].
pub(crate) fn rona_whirlwind_opening_from_state(
    world: &World,
    state: &AbilityWireState,
    hero: u32,
    batch: &mut Vec<Message>,
) {
    let Some((stacks, tail)) = world.rona_whirlwind_buffs(hero) else {
        return;
    };
    let Some(active) = state.rona_whirlwinds.get(&hero) else {
        return;
    };
    let wire = u32::from(wire_id(hero));
    if active.channeling
        && let Some(m) = packets::apply_buff(
            wire,
            wire,
            active.whirlwind,
            BuffDefinition::RonaWhirlwind,
            -1.0,
        )
    {
        batch.push(m);
    }
    if let Some(m) = packets::apply_buff(
        wire,
        wire,
        active.fortification,
        BuffDefinition::RonaWhirlwindFortification,
        tail.unwrap_or(-1.0),
    ) {
        batch.push(m);
    }
    if let Ok(m) = (BuffStack {
        target: wire,
        instance: active.fortification,
        count: stacks,
        suffix: &[],
    })
    .to_message()
    {
        batch.push(m);
    }
}

/// Legacy bridge: expire timed zones/buffs/recasts and synchronize form/ammo/stealth.
pub(crate) fn end_of_tick(room: &mut Room) {
    let mut state = std::mem::take(&mut room.ability_wire);
    state.maybe_reset_for_tick(room.world.tick);
    let mut frames = AbilityTickFrames::default();
    collect_housekeeping(&room.world, &mut state, &room.seats, &mut frames);
    room.ability_wire = state;
    deliver_frames_to_room(room, frames);
}
