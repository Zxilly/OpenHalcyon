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
use crate::modes::aral::stun::Interruptions;
use crate::replication::messages::{surface_point, wire_id};
use crate::replication::slots::tower_aggro::View;
use crate::transport::{Delivery, TeamBatch};
use crate::{Room, Seat};

pub(crate) mod afterburn;
pub(crate) mod alpha;
pub(crate) mod amael;
pub(in crate::abilities) mod arc_recursion;
pub(crate) mod ardan_vanguard;
pub(crate) mod baptiste;
pub(crate) mod bloodsong;
mod buff_clock;
pub(crate) use buff_clock::Reapply;
mod buff_stats;
pub(crate) mod bulwark;
pub(crate) mod celeste;
pub(in crate::abilities) mod chakram;
pub(crate) mod child;
pub(crate) mod contacts;
use child::ChildPresentation;
mod dash_projectile;
pub(crate) mod displacement;
pub(in crate::abilities) mod field;
pub(crate) use field::append_reim_frost;
pub(crate) mod idris;
pub(crate) mod impact_update;
pub(crate) mod inara;
pub(crate) mod lance;
pub(crate) mod lorelai;
mod lyra;
pub(crate) mod packets;
pub(crate) mod point_flights;
pub(crate) mod profiles;
mod projectile;
use projectile::{Finish as ProjectileFinish, Placement};
mod recast;
pub(crate) mod red_mist;
mod reveal;
pub(crate) use reveal::impact_sight;
pub(in crate::abilities) mod karas;
pub(crate) mod magnus;
pub(crate) mod ring;
pub(crate) mod scout_devices;
pub(crate) mod shimmer_strike;
pub(crate) mod skaarf;
pub(crate) mod skye;
mod skye_volley;
mod stealth;
#[cfg(test)]
mod tests;
pub(crate) mod treant;
pub(in crate::abilities) mod varya;
pub(in crate::abilities) mod vox;
pub(crate) mod ylva;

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
        SimBuffKind::LanceGuardOverdrive => BuffDefinition::LanceGuardOverdrive,
        SimBuffKind::LanceReinforcedWalls => BuffDefinition::LanceReinforcedWallsBarrier,
        SimBuffKind::SprintBootsSprint => BuffDefinition::ItemSprintBootsSprint,
        SimBuffKind::BootsSprint => BuffDefinition::ItemTravelBootsSprint,
        SimBuffKind::JourneyBootsSprint => BuffDefinition::ItemJourneyBootsSprint,
        SimBuffKind::HalcyonChargersSprint => BuffDefinition::ItemHalcyonChargersSprint,
        SimBuffKind::WarTreadsSpeed => BuffDefinition::ItemWarTreadsSpeed,
        SimBuffKind::Stun => BuffDefinition::Stunned,
        SimBuffKind::Root => BuffDefinition::Rooted,
        SimBuffKind::Slow => BuffDefinition::Slow,
        SimBuffKind::LyraHeavySlow => BuffDefinition::LyraHeavyAttackSlow,
        SimBuffKind::KineticA2Slow => BuffDefinition::KineticA2Slow,
        SimBuffKind::SkyeBarrageSlow => BuffDefinition::SkyeBarrageHit,
        // Mortar needs the accepted strength carried by BaronMortarSlow.
        SimBuffKind::BaronMortarSlow => return None,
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
        SimBuffKind::AmaelChargeControl => BuffDefinition::AmaelAChargeControl,
        SimBuffKind::AmaelCharging => BuffDefinition::AmaelACharging,
        SimBuffKind::AmaelCharged => BuffDefinition::AmaelACharged,
        SimBuffKind::AmaelPowerPoseDamage => BuffDefinition::AmaelPowerPoseDamage,
        SimBuffKind::AmaelPowerReady => BuffDefinition::AmaelPowerReady,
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
        SimBuffKind::ArdanVanguardSlow => BuffDefinition::ArdanASlow,
        SimBuffKind::RingoAchillesSlow => BuffDefinition::RingoAchillesShotSlow,
        SimBuffKind::RingoTwirlingSilver => BuffDefinition::RingoTwirlingSilver,
        SimBuffKind::AlphaTerminationSpeed => BuffDefinition::AlphaSelfDestructSelfSpeedBoost,
        SimBuffKind::AlphaTerminationSlow => BuffDefinition::AlphaSelfDestructSelfSlow,
        SimBuffKind::GwenBuckshotSlow => BuffDefinition::GwenSlow,
        SimBuffKind::InaraDanceSlow => BuffDefinition::InaraASlow,
        SimBuffKind::InaraRally => BuffDefinition::InaraCSpeedBoostControl,
        SimBuffKind::InaraRallySpeed => BuffDefinition::InaraCSpeedBoost,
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
    /// A seat-specific response to damage, appended to phase 4 as a unit.
    PrivateImpact(usize),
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
    /// Both actors must be declared, even on a connection without a native scene.
    DeclaredObservers {
        source: u32,
        target: u32,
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
    pending_beams: Vec<reveal::Pending>,
    rise_hits: Vec<reveal::Hit>,
    shimmer: Vec<shimmer_strike::Placement>,
    solar_stops: Vec<celeste::Stop>,
    dash_starts: Vec<dash_projectile::Start>,
    alpha_charge_starts: Vec<u32>,
    pub(crate) reboot_start_prior_hits: BTreeMap<u32, usize>,
    pub(crate) reboot_recovery_prior_impacts: BTreeMap<u32, usize>,
    interruptions: Interruptions,
}

impl AbilityTickFrames {
    pub(crate) fn place_alpha_charge_dashes(
        &self,
        world: &World,
        frames: &mut [crate::replication::SeatTickFrame],
    ) {
        use halcyon_protocol::{
            Fields, ForcedMoveMode, Opcode, PlayTargetAbilityBody, StopActorBody,
        };

        for &source in &self.alpha_charge_starts {
            let actor = u32::from(wire_id(source));
            let was_walking = world
                .entities
                .gameplay_index(source)
                .filter(|&i| {
                    world
                        .entities
                        .movement_step(i, world.tick.saturating_sub(1))
                        .is_some()
                })
                .map(|i| world.entities.position(i));
            for frame in &mut *frames {
                let Some(thruster_pos) = frame.phase3_cast_launch.iter().position(|m| {
                    matches!(
                        m.fields(),
                        Ok(Fields::BuffApplication(b))
                            if b.prefix.target == actor
                                && b.prefix.definition == BuffDefinition::AlphaThrusterPfx.as_raw()
                    )
                }) else {
                    continue;
                };
                if let Some(dash_idx) = frame.phase2_movement.iter().position(|m| {
                    m.forced_move()
                        .is_some_and(|d| d.actor == actor && d.mode == ForcedMoveMode::Dash)
                }) {
                    let dash = frame.phase2_movement.remove(dash_idx);
                    frame.phase3_cast_launch.insert(thruster_pos + 1, dash);
                }
                if let Some(origin) = was_walking {
                    let has_stop = |slice: &[Message]| {
                        slice.iter().any(|m| {
                            m.is(Opcode::StopActor)
                                && StopActorBody::read_exact_or_padded(&m.body)
                                    .is_ok_and(|s| s.actor == actor)
                        })
                    };
                    if !has_stop(&frame.phase2_movement)
                        && !has_stop(&frame.phase3_cast_launch)
                        && let Some(play_pos) = frame.phase3_cast_launch.iter().position(|m| {
                            m.is(Opcode::PlayTargetAbility)
                                && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                                    .is_ok_and(|p| p.actor == actor)
                        })
                    {
                        frame.phase3_cast_launch.insert(
                            play_pos,
                            crate::replication::slots::point_move::stop(world, source, origin),
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn has_view_dependent_launches(&self) -> bool {
        !self.observer_launches.is_empty() || !self.observer_beams.is_empty()
    }

    /// Projects view-dependent projectile fire frames (`0x040D`/`0x040E`/`0x040F`) for an observer
    /// scene view using its own slot table.
    #[allow(dead_code)]
    pub(crate) fn project_observer_launches(&self, view: &View) -> Vec<Message> {
        self.observer_launches
            .iter()
            .flat_map(|launch| {
                launch.for_view(view).flat_map(|message| {
                    self.dash_marker(&message)
                        .into_iter()
                        .chain(std::iter::once(message))
                })
            })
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
    fn recipients(&self, seats: &[Seat]) -> u16 {
        let mut recipients = 0;
        for &(index, generation) in &self.0 {
            if seats
                .get(index)
                .and_then(Seat::gameplay_peer)
                .is_some_and(|peer| peer.generation == generation)
            {
                recipients |= 1u16 << index;
            }
        }
        recipients
    }

    fn finish(
        self,
        seats: &[Seat],
        frames: &mut AbilityTickFrames,
        source: u32,
        target: Option<u32>,
        message: Message,
    ) {
        frames.impact_and_cleanup.push((
            TargetedDelivery::ProjectileEnd {
                source,
                target,
                recipients: self.recipients(seats),
            },
            vec![message],
        ));
    }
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
    mine: Option<ylva::Mine>,
    wait_target: Option<Position>,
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
    fn projects_mine(&self, queue: Option<KnownQueue>) -> bool {
        self.mine.is_some()
            || (ylva::mine(self.template) && queue.is_some_and(|q| q.mode().is_halcyon_fold()))
    }

    fn orbiting(&self) -> bool {
        self.ring.is_some_and(|r| r.orbiting)
    }

    fn declaration(&self, world: &World, out: &mut Vec<Message>) {
        let tick = world.tick;
        let c = self;
        let presentation = ChildPresentation::for_template(c.template);
        let position = presentation.position(world, c.pos);
        let mut body = packets::child_body(
            c.template, c.actor_id, c.owner, c.slot, c.team, position, c.dir,
        );
        if c.wait_target.is_some() {
            vox::wait_locator(&mut body);
        }
        out.push(body.encode());
        let rem = ((c.expires_tick - tick) as f32 / TICK_HZ as f32).max(0.05);
        for (buff_def, inst) in [c.primary_buff, c.secondary_buff].into_iter().flatten() {
            if let Some(aim) = c.wait_target {
                out.push(vox::locator_buff(c.actor_id, c.owner.wire, inst, aim));
                continue;
            }
            let rem = presentation.marker_seconds(buff_def, rem, c.armed_at, tick, false);
            if let Some(m) = packets::apply_buff_raw(c.actor_id, c.owner.wire, inst, buff_def, rem)
            {
                out.push(m);
            }
        }
        if let Some(mine) = c.mine {
            mine.resume(c, tick, out);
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
        if let Some(instance) = c.sigil_recast
            && world
                .entities
                .gameplay_index(c.owner_id)
                .is_some_and(|idx| world.entities.hp(idx) > 0.)
        {
            out.extend(lyra::detonate_available(c.owner.wire, instance));
        }
        if c.template == CombatChildTemplate::LyraSigil {
            let balance = c.simulation_id.and_then(|id| world.sigil_charge(id));
            out.push(lyra::sigil_remaining(c.actor_id, rem, balance));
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

/// The client clears these icons on death (f2c=0 in the native table).
/// Attribute deltas owned by the grant still need to be reversed.
pub(crate) const fn cleared_by_death(def: BuffDefinition) -> bool {
    def.native_flags().cleared_by_death()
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

const BOOMSTICK_ATTACKS: [(u32, u32); 3] = [(8, 0), (9, 0), (10, 0)];

/// Official CE 4.13.4 empowered basic-attack `0x041A OverrideAbility` mappings.
///
/// Every entry is verified against Layer A official captures or OBB CFF0 hero ability tables
/// (`ba_start = active_count + 4`). Heroes confirmed to have NO standalone AA override slot
/// (`Grace`, `Kestrel`, `Celeste`, `Ishtar`, `Leo`, `Sayoc`, `Yates`, `Ylva`) intentionally
/// return `None` and must never emit `0x041A` for basic attacks.
pub(crate) const fn empowered_aa_override(def: BuffDefinition) -> Option<[(u32, u32); 3]> {
    match def {
        // Observed directly in official captures
        BuffDefinition::BaronBQuickAttackAvailable | BuffDefinition::GwenPerkReady => {
            Some(BOOMSTICK_ATTACKS)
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
pub(crate) fn is_empowered_aa_override_selector(type_id: u16, selector: u8) -> bool {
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
    attribute: Option<buff_stats::Attribute>,
    target_wire: u32,
    source_wire: u32,
    wire_instance: u32,
    definition: BuffDefinition,
    baron_slow_amount: Option<f32>,
    initial_seconds: f32,
    timer: buff_clock::Timer,
    last_sent_stacks: u32,
}

impl ActiveSimBuffWire {
    fn source_id(&self) -> Option<u32> {
        self.source_wire.checked_sub(u32::from(wire_id(0)))
    }

    // A masked roster slot alone cannot authorize a third-party caster.
    fn can_disclose(&self, source_visible: impl Fn(u32) -> bool) -> bool {
        self.source_wire == self.target_wire
            || self.source_wire == u32::MAX
            || self.source_wire == u32::from(wire_id(0))
            || self.source_id().is_some_and(source_visible)
    }

    /// Special grants carry their own stack state and have no attack overlay.
    fn snapshot(
        &self,
        rem: f32,
        overlay: Option<&EmpoweredAaOverride>,
        aral: bool,
        out: &mut Vec<Message>,
    ) {
        if self.definition == BuffDefinition::SkaarfBurn && self.last_sent_stacks == 0 {
            out.push(skaarf::burn_snapshot(self, rem));
            return;
        }
        if alpha::is_overload(self.definition) {
            out.push(alpha::overload_snapshot(
                self.target_wire,
                self.wire_instance,
                self.definition,
                rem,
                self.last_sent_stacks,
            ));
            return;
        }
        let prefix = packets::buff_prefix(
            self.target_wire,
            self.source_wire,
            self.wire_instance,
            self.definition,
            rem,
        );
        if let Some((m, count)) = packets::initial_grant(prefix, self.last_sent_stacks.max(1), aral)
        {
            out.push(m);
            if let Some(stacks) = count
                && let Some(stack_msg) =
                    packets::update_buff_stack(self.target_wire, self.wire_instance, stacks)
            {
                out.push(stack_msg);
            }
            if let Some(overlay) = overlay {
                overlay.emit_apply(out);
            }
        }
    }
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
    // False when the client drops the replacements with the buff itself.
    clear_on_end: bool,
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
    const fn boomstick(actor_wire: u32) -> Self {
        Self::mapped(actor_wire, BOOMSTICK_ATTACKS)
    }

    const fn uniform(actor_wire: u32, keys: [u32; 3], replacement: u32) -> Self {
        Self {
            actor_wire,
            punch_keys: &[],
            afterburn: false,
            clear_on_end: true,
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
            clear_on_end: true,
            pairs,
            standalone_buff: None,
        }
    }

    const fn primary_replacement(self) -> u32 {
        self.pairs[0].1
    }

    fn emit_apply(self, batch: &mut Vec<Message>) {
        self.emit_snapshot(true, batch);
    }

    fn emit_snapshot(self, include_ability_bar: bool, batch: &mut Vec<Message>) {
        if self.afterburn {
            batch.push(attack_range_change(
                self.actor_wire,
                halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS,
            ));
        }
        if include_ability_bar {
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
    signal: recast::Signal,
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

fn self_reveal(message: &Message, actor: u32) -> bool {
    message.is(crate::Opcode::ApplyBuffCompact)
        && matches!(message.fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
            if b.prefix.target == actor && b.prefix.source == actor
                && b.prefix.definition == BuffDefinition::Revealed.as_raw())
}

fn is_actor_energy_debit(message: &Message, actor: u32) -> bool {
    halcyon_protocol::ResourceChange::read(message).is_some_and(|rc| {
        rc.actor == actor
            && rc.resource() == halcyon_protocol::ActorResource::Energy
            && rc.set_mode == 0
            && rc.value < 0.0
    })
}

fn has_cast_debit_before_play(batch: &[Message], actor: u32, dash: usize, play: usize) -> bool {
    let mut cursor = play;
    if cursor > dash + 1
        && batch[cursor - 1].is(crate::Opcode::MoveToCorrection)
        && halcyon_protocol::PositionBody::read_body(&batch[cursor - 1].body)
            .is_ok_and(|pos| pos.actor == actor)
    {
        cursor -= 1;
    }
    if cursor > dash + 1
        && batch[cursor - 1].is(crate::Opcode::StopActor)
        && halcyon_protocol::StopActorBody::read_exact_or_padded(&batch[cursor - 1].body)
            .is_ok_and(|stop| stop.actor == actor)
    {
        cursor -= 1;
    }
    cursor > dash + 1 && is_actor_energy_debit(&batch[cursor - 1], actor)
}

fn has_actor_level_up_between(batch: &[Message], actor: u32, dash: usize, play: usize) -> bool {
    batch[dash + 1..play].iter().any(|m| {
        m.is(crate::Opcode::LevelUp)
            && halcyon_protocol::LevelUpBody::read_exact_or_padded(&m.body)
                .is_ok_and(|lvl| lvl.actor == actor)
    })
}

fn play_before_dash(batch: &mut [Message], actor: u32, dash: usize, play: usize) {
    // When `play` is preceded by its own cast energy debit (or was deferred
    // past a same-tick `0x0434 LevelUp` for the same actor), swapping `play`
    // ahead of `dash` would split `0x041D -> play` or move the cast back
    // ahead of `LevelUp`. Move `0x0403` after `play` (+ optional reveal) instead.
    if has_cast_debit_before_play(batch, actor, dash, play)
        || has_actor_level_up_between(batch, actor, dash, play)
    {
        let end = if batch.get(play + 1).is_some_and(|m| self_reveal(m, actor)) {
            play + 1
        } else {
            play
        };
        batch[dash..=end].rotate_left(1);
        return;
    }
    batch.swap(dash, play);
    if batch.get(play + 1).is_some_and(|m| self_reveal(m, actor)) {
        // Keep the reveal with its play, preserving intervening messages in order.
        batch[dash + 1..=play + 1].rotate_right(1);
    }
}

/// The hero that a treant's death orb was granted to.
fn treant_orb_owner(message: &Message) -> Option<u32> {
    if !message.is(crate::Opcode::ApplyBuffCompact) {
        return None;
    }
    match message.fields() {
        Ok(halcyon_protocol::Fields::BuffApplication(grant))
            if [
                BuffDefinition::JungleCrystalOrb5v5,
                BuffDefinition::JungleWeaponOrb5v5,
            ]
            .iter()
            .any(|orb| orb.as_raw() == grant.prefix.definition) =>
        {
            Some(grant.prefix.target)
        }
        _ => None,
    }
}

/// The first index after a death and its corpse reveal.
pub(crate) fn after_death_reveal(batch: &[Message], death: usize, victim: u32) -> usize {
    let next = death + 1;
    next + usize::from(batch.get(next).is_some_and(|m| self_reveal(m, victim)))
}

fn is_recovery_orb(message: &Message) -> bool {
    use halcyon_protocol::{ProjectileAction, TreantOrbSelector};

    message
        .known_opcode()
        .and_then(|opcode| ProjectileAction::read_body(opcode, &message.body))
        .is_some_and(|action| {
            matches!(action, ProjectileAction::FireTracked(fire)
                if fire.operand == TreantOrbSelector::Recovery as u16)
        })
}

/// Solo Rise c65272bb #23484..23487 and #35341..35344: 0430, the corpse's
/// 043E/61, the last hitter's 043E/1066, then the recovery projectile. Buff
/// grants are collected with the casts, so move the orb behind the death.
/// Observers receive the grant last instead, so move it back to the death.
pub(crate) fn order_treant_orbs(batch: &mut [Message]) {
    let mut cursor = batch.len();
    while cursor > 0 {
        cursor -= 1;
        let orb = cursor;
        let Some(hero) = treant_orb_owner(&batch[orb]) else {
            continue;
        };
        if batch.get(orb + 1).is_some_and(is_recovery_orb) {
            continue;
        }
        // The first index behind each of this hero's kills.
        let after_kill = |index: usize| {
            if !batch[index].is(crate::Opcode::ActorDeath) {
                return None;
            }
            let death = halcyon_protocol::DeathBody::read_body(&batch[index].body).ok()?;
            (death.source == hero).then(|| after_death_reveal(batch, index, death.victim))
        };
        // The same hero may finish another unit on this tick. Only the
        // treant's own death is followed by the recovery projectile.
        let treant = |next: &usize| batch.get(*next).is_some_and(is_recovery_orb);
        let mut later = (orb + 1..batch.len()).filter_map(after_kill);
        let own = later.clone().find(treant);
        let earlier = (0..orb).rev().filter_map(after_kill).find(treant);
        match (own, earlier, later.next_back()) {
            (Some(next), ..) | (None, None, Some(next)) => batch[orb..next].rotate_left(1),
            (None, Some(next), _) => {
                batch[next..=orb].rotate_right(1);
                // An unvisited record moved into the orb's old position.
                cursor += 1;
            }
            (None, None, None) => {}
        }
    }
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
                play_before_dash(batch, motion.actor, i, i + 1 + offset);
            }
            continue;
        }
        // c65272bb: Tony Jawbreaker first punch (sel=1, #11389..11391) and
        // Alpha Core Charge (sel=1) emit 0415, self-reveal, then 0403 Dash.
        if matches!(
            EntityTemplate::from_raw(actor.type_id),
            Some(EntityTemplate::Tony | EntityTemplate::Alpha)
        ) {
            let expected = if actor.type_id == EntityTemplate::Tony.as_raw() {
                lookup_hero_ability_slots_by_raw(actor.type_id)
                    .and_then(|slots| slots.index_of("Ability__Tony__A1"))
            } else {
                catalog::primary_selector(actor.type_id, AbilitySlot::B)
            };
            if let Some(selector) = expected
                && let Some(offset) = batch[i + 1..].iter().position(|message| {
                    message.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&message.body).is_ok_and(
                            |play| {
                                play.actor == motion.actor
                                    && play.target != motion.actor
                                    && play.selector == selector
                            },
                        )
                })
            {
                play_before_dash(batch, motion.actor, i, i + 1 + offset);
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
                    play_before_dash(batch, motion.actor, i, j);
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
                let cast_start = primary.unwrap_or(j);
                if has_cast_debit_before_play(batch, motion.actor, i, cast_start)
                    || has_actor_level_up_between(batch, motion.actor, i, cast_start)
                {
                    let end = if world.is_aral_lane()
                        && batch
                            .get(j + 1)
                            .is_some_and(|m| m.is(Opcode::MoveToCorrection))
                        && batch
                            .get(j + 2)
                            .is_some_and(|m| self_reveal(m, motion.actor))
                    {
                        j + 2
                    } else {
                        j
                    };
                    batch[i..=end].rotate_left(1);
                    break;
                }
                if world.is_aral_lane() && vox::order_dash(batch, motion.actor, i, j) {
                    break;
                }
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

/// The ARAL opening uses the live attack grant. Keep its periodic handle
/// and padding, but resume the current recharge instead of starting one.
fn restore_boomstick_timers(world: &World, opening: &mut [Message]) {
    for message in opening {
        if message.is(crate::Opcode::ApplyBuffCompact)
            && let Ok(halcyon_protocol::Fields::BuffApplication(mut grant)) = message.fields()
            && grant.prefix.definition == BuffDefinition::GwenPerkTimer.as_raw()
            && let Some(id) = grant.prefix.target.checked_sub(u32::from(wire_id(0)))
            && let Some(ticks) = world.gwen_boomstick_remaining_ticks(id)
        {
            grant.prefix.set_duration(ticks as f32 / TICK_HZ as f32);
            *message = grant.to_message().expect("resumed Boomstick timer");
        }
    }
}

struct RonaWhirlwindWire {
    whirlwind: u32,
    fortification: u32,
    stacks: u32,
    channeling: bool,
    exhausted: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveChurnwalkerChain {
    target_wire: u32,
    source_wire: u32,
    instance: u32,
    expires_tick: u64,
}

/// Legacy ARAL cast batch deferred past a same-tick `ProgressionEvent::Level`
/// for the same actor so the client scales energy before debiting the cast cost.
pub(crate) struct DeferredLegacyCast {
    pub(crate) event_index: usize,
    pub(crate) seat_batches: Vec<(usize, Vec<Message>)>,
    pub(crate) observer_batches: Vec<(uuid::Uuid, Vec<Message>)>,
}

/// Room-wide authoritative ability wire state (decoupled from `seats[0]`).
pub(crate) struct AbilityWireState {
    queue: Option<KnownQueue>,
    pub(crate) projectile_ids: crate::replication::npc_projectile::ProjectileIds,
    pub(crate) reservations: crate::replication::npc_projectile::Reservations,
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
    ylva: ylva::State,
    // Preserve the actual 0x0415/0x0416 selector across a windup for 0x043C.
    cast_started: BTreeMap<(u32, DataAbilitySlot), u8>,
    // Rise energy spent by a cast whose play has not been sent yet.
    cast_payments: BTreeMap<(u32, DataAbilitySlot), f32>,
    // Paid casts outside Rise and ARAL. Their release sends the absolute energy,
    // so a cancelled windup has to send it instead.
    blitz_paid_casts: BTreeSet<(u32, DataAbilitySlot)>,
    // Energy pulses sent after the abilities of the tick being collected. An
    // absolute energy record leaves them out, or the client adds them twice.
    restored_energy: BTreeMap<u32, f32>,
    pub(in crate::abilities) primary_aim: BTreeMap<u32, [f32; 3]>,
    channel_debuff_until: BTreeMap<(u32, u32), u64>,
    churnwalker_chains: BTreeMap<(u32, u32), ActiveChurnwalkerChain>,
    fallen_last_rites: Vec<halcyon_sim::CaineMarker>,
    skye: BTreeMap<u32, skye::Perk>,
    active_projectiles: HashMap<ProjectileId, projectile::Active>,
    untracked_projectiles: Vec<ActiveUntrackedProjectile>,
    active_children: Vec<ActiveReconnectChild>,
    pub(crate) retired_children: Vec<u32>,
    lyra_portals: Vec<lyra::PortalPair>,
    shades: Vec<baptiste::Wave>,
    volleys: Vec<skye_volley::Volley>,
    pools: BTreeMap<u64, lorelai::Pool>,
    water_sources: BTreeMap<u32, lorelai::WaterSource>,
    fish_snaps: Vec<lorelai::Snap>,
    field_launches: Vec<field::Launch>,
    field_contacts: Vec<field::Contact>,
    scouts: BTreeMap<u32, scout_devices::ScoutDevice>,
    inara_observers: BTreeMap<(u32, u32), inara::Observer>,
    treant_fields: Vec<treant::Field>,
    treant_controls: BTreeMap<u32, treant::Control>,
    sim_buffs: BTreeMap<(u32, u32), ActiveSimBuffWire>,
    lyra_slows: Vec<lyra::Marker>,
    varya_pulses: Vec<varya::Pulse>,
    varya_passives: Vec<(u32, u32)>,
    vanguard_hits: Vec<ardan_vanguard::Hit>,
    vox_effects: Vec<vox::Active>,
    magnus_marks: Vec<magnus::Mark>,
    karas: karas::State,
    pub(in crate::abilities) spear_casts: BTreeMap<u32, varya::Spear>,
    arc_recursions: BTreeMap<u32, arc_recursion::Window>,
    alpha_terminations: BTreeMap<u32, alpha::Window>,
    alpha_scans: BTreeMap<u32, alpha::Window>,
    alpha_blasts: BTreeMap<u32, Vec<Message>>,
    rise_reveals: Vec<reveal::Active>,
    aa_overrides: BTreeMap<(u32, u32), EmpoweredAaOverride>,
    gwen_boomstick: BTreeMap<u32, u32>,
    pub(in crate::abilities) skedaddle: BTreeMap<u32, super::legacy::skedaddle::Speed>,
    malene_dark_form_buff: BTreeMap<u32, u32>,
    idris_paths: BTreeMap<u32, IdrisPathWireState>,
    idris_swings: BTreeMap<u32, halcyon_data::IdrisBasicAttack>,
    idris_lockouts: BTreeMap<u32, idris::BarrierLockout>,
    idris_shroudsteps: BTreeMap<u32, idris::Shroudstep>,
    shimmer: BTreeMap<u32, shimmer_strike::Orbit>,
    shimmer_detach_stamina: BTreeMap<u32, (u32, u64)>,
    idris_bonuses: BTreeMap<u32, chakram::PostAbility>,
    pub(in crate::abilities) chakram_stamina: BTreeMap<u32, chakram::ChakramStamina>,
    dash_projectiles: Vec<dash_projectile::Active>,
    legacy_buffs: Vec<ActiveLegacyBuff>,
    stealth_buffs: BTreeMap<u32, stealth::WireStealth>,
    bloodsong: BTreeMap<u32, bloodsong::Bloodsong>,
    lance_strafing: BTreeMap<u32, lance::Strafe>,
    rona_whirlwinds: BTreeMap<u32, RonaWhirlwindWire>,
    recasts: Vec<ActiveRecast>,
    global_reveal_until: BTreeMap<u32, u64>,
    global_true_sight_until: BTreeMap<u32, u64>,
    pub(in crate::abilities) defer_legacy_event: Option<usize>,
    pub(crate) deferred_legacy_casts: Vec<DeferredLegacyCast>,
}

impl Default for AbilityWireState {
    fn default() -> Self {
        Self {
            queue: None,
            projectile_ids: Default::default(),
            reservations: Default::default(),
            next_child_actor_id: 40_000,
            next_child_slot: crate::replication::slots::actor_slots::FIRST_CHILD_SLOT,
            next_zone_id: 20_000,
            next_buff_instance: 30_000,
            last_tick: 0,
            last_dir: BTreeMap::new(),
            last_pos: BTreeMap::new(),
            last_form: BTreeMap::new(),
            last_ammo: BTreeMap::new(),
            baron_tube_alt: BTreeMap::new(),
            amael_meters: BTreeMap::new(),
            ylva: ylva::State::default(),
            cast_started: BTreeMap::new(),
            cast_payments: BTreeMap::new(),
            blitz_paid_casts: BTreeSet::new(),
            restored_energy: BTreeMap::new(),
            primary_aim: BTreeMap::new(),
            channel_debuff_until: BTreeMap::new(),
            churnwalker_chains: BTreeMap::new(),
            fallen_last_rites: Vec::new(),
            skye: BTreeMap::new(),
            active_projectiles: HashMap::new(),
            untracked_projectiles: Vec::new(),
            active_children: Vec::new(),
            retired_children: Vec::new(),
            lyra_portals: Vec::new(),
            shades: Vec::new(),
            volleys: Vec::new(),
            pools: BTreeMap::new(),
            water_sources: BTreeMap::new(),
            fish_snaps: Vec::new(),
            field_launches: Vec::new(),
            field_contacts: Vec::new(),
            scouts: BTreeMap::new(),
            inara_observers: BTreeMap::new(),
            treant_fields: Vec::new(),
            treant_controls: BTreeMap::new(),
            sim_buffs: BTreeMap::new(),
            lyra_slows: Vec::new(),
            varya_pulses: Vec::new(),
            varya_passives: Vec::new(),
            vanguard_hits: Vec::new(),
            vox_effects: Vec::new(),
            magnus_marks: Vec::new(),
            karas: karas::State::default(),
            spear_casts: BTreeMap::new(),
            arc_recursions: BTreeMap::new(),
            alpha_terminations: BTreeMap::new(),
            alpha_scans: BTreeMap::new(),
            alpha_blasts: BTreeMap::new(),
            rise_reveals: Vec::new(),
            aa_overrides: BTreeMap::new(),
            gwen_boomstick: BTreeMap::new(),
            skedaddle: BTreeMap::new(),
            malene_dark_form_buff: BTreeMap::new(),
            idris_paths: BTreeMap::new(),
            idris_swings: BTreeMap::new(),
            idris_lockouts: BTreeMap::new(),
            idris_shroudsteps: BTreeMap::new(),
            shimmer: BTreeMap::new(),
            shimmer_detach_stamina: BTreeMap::new(),
            idris_bonuses: BTreeMap::new(),
            chakram_stamina: BTreeMap::new(),
            dash_projectiles: Vec::new(),
            legacy_buffs: Vec::new(),
            stealth_buffs: BTreeMap::new(),
            bloodsong: BTreeMap::new(),
            lance_strafing: BTreeMap::new(),
            rona_whirlwinds: BTreeMap::new(),
            recasts: Vec::new(),
            global_reveal_until: BTreeMap::new(),
            global_true_sight_until: BTreeMap::new(),
            defer_legacy_event: None,
            deferred_legacy_casts: Vec::new(),
        }
    }
}

impl AbilityWireState {
    /// Records an active `BuffDefinition::GloballyVisible` (`def = 66`) window for `actor`
    /// so non-team `0x042B` viewer rows (`0, 3..=7`) carry `VISIBILITY_BIT_NORMAL` (`0x01`)
    /// alongside attack reveal (`0x02`).
    pub(crate) fn record_global_reveal(&mut self, actor: u32, until: u64) {
        self.global_reveal_until
            .entry(actor)
            .and_modify(|prev| *prev = (*prev).max(until))
            .or_insert(until);
    }

    /// Records an active `BuffDefinition::GloballyVisibleTrueSight` (`def = 67`) window for
    /// `actor` so non-team `0x042B` viewer rows (`0, 3..=7`) carry `MASK_TRUE_SIGHT` (`0x07`).
    pub(crate) fn record_global_true_sight(&mut self, actor: u32, until: u64) {
        self.global_true_sight_until
            .entry(actor)
            .and_modify(|prev| *prev = (*prev).max(until))
            .or_insert(until);
    }

    /// Returns whether `actor` currently holds a live `GloballyVisible` reveal window at `tick`.
    pub(crate) fn has_global_reveal(&self, actor: u32, tick: u64) -> bool {
        self.global_reveal_until
            .get(&actor)
            .is_some_and(|&until| until > tick)
    }

    /// Returns whether `actor` currently holds a live `GloballyVisibleTrueSight` reveal window
    /// at `tick`.
    pub(crate) fn has_global_true_sight(&self, actor: u32, tick: u64) -> bool {
        self.global_true_sight_until
            .get(&actor)
            .is_some_and(|&until| until > tick)
    }

    /// Clears tracked global reveal windows when `actor` dies or is removed from the scene.
    pub(crate) fn clear_global_reveals(&mut self, actor: u32) {
        self.global_reveal_until.remove(&actor);
        self.global_true_sight_until.remove(&actor);
    }
}

impl AbilityWireState {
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
            EmpoweredAaOverride::boomstick(u32::from(wire_id(id))).emit_apply(out);
        }
    }

    fn append_boomstick_snapshot(
        &self,
        actor_id: u32,
        include_ability_bar: bool,
        out: &mut Vec<Message>,
    ) {
        let Some(&instance) = self.gwen_boomstick.get(&actor_id) else {
            return;
        };
        let actor_wire = u32::from(wire_id(actor_id));
        if let Some(m) = packets::apply_buff(
            actor_wire,
            actor_wire,
            instance,
            BuffDefinition::GwenPerkReady,
            -1.0,
        ) {
            out.push(m);
        }
        if include_ability_bar {
            EmpoweredAaOverride::boomstick(actor_wire).emit_apply(out);
        }
    }

    /// Gwen can spend and recharge Boomstick in fog. Retire only the grant
    /// this viewer saw, even when Gwen is ready again on reveal.
    pub(crate) fn reconcile_boomstick(
        &self,
        actor_id: u32,
        sent: &crate::replication::mirror::MirroredActor,
        out: &mut Vec<Message>,
    ) {
        let current = self.gwen_boomstick.get(&actor_id).copied();
        if sent.gwen_boomstick == current {
            return;
        }
        let actor_wire = u32::from(wire_id(actor_id));
        if let Some(old) = sent.gwen_boomstick {
            out.extend(packets::end_buff(actor_wire, old, false));
        }
        if current.is_some() {
            self.append_boomstick_snapshot(actor_id, true, out);
        } else {
            EmpoweredAaOverride::boomstick(actor_wire).emit_clear(out);
        }
    }

    pub(crate) fn malene_dark_form(&self, actor_id: u32) -> Option<u32> {
        self.malene_dark_form_buff.get(&actor_id).copied()
    }

    /// A viewer can miss both a return to Light and a new Dark grant in fog.
    /// Retire only the instance this viewer received.
    fn append_malene_form_snapshot(
        &self,
        actor_id: u32,
        seen_dark: Option<u32>,
        include_ability_bar: bool,
        out: &mut Vec<Message>,
    ) {
        const FORM_SLOTS: [(u32, u32); 3] = [(0, 1), (2, 3), (4, 5)];
        let current_dark = self.malene_dark_form(actor_id);
        if seen_dark == current_dark {
            return;
        }
        let actor = u32::from(wire_id(actor_id));
        if let Some(old) = seen_dark {
            out.extend(packets::end_buff(actor, old, false));
        }
        if let Some(instance) = current_dark {
            out.extend(packets::apply_buff(
                actor,
                actor,
                instance,
                BuffDefinition::MaleneDarkForm,
                -1.0,
            ));
            if include_ability_bar {
                for (light, dark) in FORM_SLOTS {
                    out.push(packets::override_ability(actor, light, dark, 0));
                }
            }
        } else if include_ability_bar {
            for (light, _) in FORM_SLOTS {
                out.push(packets::clear_override(actor, light));
            }
        }
    }

    /// The caster gets only the payment live. A replay joining
    /// mid-cast has no local cast history to drive the remaining speed.
    pub(crate) fn skedaddle_on_seek(&self, id: u32, tick: u64) -> Option<Message> {
        self.skedaddle.get(&id)?.resume(id, tick, None)
    }

    pub(crate) fn skedaddle_on_reveal(
        &self,
        id: u32,
        sent: &crate::replication::mirror::MirroredActor,
        tick: u64,
        viewer_team: u8,
    ) -> Option<Message> {
        let speed = self.skedaddle.get(&id)?;
        if sent
            .active_buffs
            .get(&speed.instance)
            .is_some_and(|&end| end > tick)
        {
            return None;
        }
        speed.resume(id, tick, Some(viewer_team))
    }

    /// Either endpoint can be the last to enter sight. Only restore a
    /// third-party grant once this seat can see the target and name the source.
    pub(crate) fn reconcile_revealed_buffs(
        &self,
        world: &World,
        view: &View,
        viewer_team: u8,
        actor_id: u32,
        sent: &crate::replication::mirror::MirroredActor,
        out: &mut Vec<Message>,
    ) {
        let tick = world.tick;
        let missing = |instance| {
            sent.active_buffs
                .get(&instance)
                .is_none_or(|&end| end <= tick)
        };
        if let Some(step) = self.idris_shroudsteps.get(&actor_id) {
            step.snapshot_missing(actor_id, tick, missing, out);
        }
        if let Some(&(instance, until)) = self.shimmer_detach_stamina.get(&actor_id)
            && tick < until
            && missing(instance)
        {
            let remaining = (until - tick) as f32 / TICK_HZ as f32;
            out.push(shimmer_strike::grant(
                actor_id,
                instance,
                BuffDefinition::IdrisStaminaPaused,
                remaining,
            ));
        }

        // Slot replacements and additive range outlive the icon. Retire
        // the witnessed overlay before installing a new one on the same keys.
        if let Some((instance, def)) = sent.attack_override
            && !self.aa_overrides.contains_key(&(actor_id, instance))
            && let Some(overlay) = EmpoweredAaOverride::for_buff(actor_id, def)
            && overlay.clear_on_end
        {
            overlay.emit_clear(out);
        }

        let visible = |id| {
            view.knows(id)
                && world
                    .entities
                    .gameplay_index(id)
                    .is_some_and(|idx| world.visible_index(viewer_team, idx))
        };
        let source_visible = |id| visible(id) || declared_dead_hero(world, view, id);
        for (&(target, _), active) in &self.sim_buffs {
            if target != actor_id && (active.source_id() != Some(actor_id) || !visible(target)) {
                continue;
            }
            // Sight, form attacks, tethers and mortar slows have separate wire paths.
            if is_vision_reveal_buff(active.definition)
                || matches!(
                    active.definition,
                    BuffDefinition::MaleneLightEmpAttack
                        | BuffDefinition::MaleneDarkEmpAttack
                        | BuffDefinition::BaptisteBTetherTarget
                        | BuffDefinition::ChurnwalkerChainTether
                )
                || active.baron_slow_amount.is_some()
                || !active.can_disclose(source_visible)
            {
                continue;
            }
            let Some(target_view) = view.mirror.get(target) else {
                continue;
            };
            let Some(rem) = active.timer.remaining(tick) else {
                continue;
            };
            let instance = active.wire_instance;
            if let Some(&end) = target_view.active_buffs.get(&instance)
                && end > tick
            {
                if active.timer.expires().is_some_and(|until| end < until) {
                    out.extend(packets::update_buff_duration(
                        active.target_wire,
                        instance,
                        rem,
                    ));
                }
                continue;
            }
            let overlay = self
                .aa_overrides
                .get(&(target, instance))
                .filter(|_| target_view.attack_override != Some((instance, active.definition)));
            active.snapshot(rem, overlay, world.is_aral_lane(), out);
            // Unlike reconnect there is no HeroSpawn carrying this bonus.
            out.extend(
                active
                    .attribute
                    .map(|change| change.apply(active.target_wire)),
            );
        }
    }

    /// The form and the next empowered attack have independent lifetimes.
    /// Match the same active attack and remaining timer used on reconnect.
    pub(crate) fn reconcile_malene(
        &self,
        id: u32,
        sent: &crate::replication::mirror::MirroredActor,
        tick: u64,
        out: &mut Vec<Message>,
    ) {
        let attack = self
            .sim_buffs
            .range((id, 0)..=(id, u32::MAX))
            .filter(|(_, buff)| {
                matches!(
                    buff.definition,
                    BuffDefinition::MaleneLightEmpAttack | BuffDefinition::MaleneDarkEmpAttack
                )
            })
            .find_map(|(_, buff)| {
                let overlay = self.aa_overrides.get(&(id, buff.wire_instance))?;
                Some((buff, overlay, buff.timer.remaining(tick)?))
            });
        let current = attack.map(|(buff, _, _)| (buff.wire_instance, buff.definition));
        let deadline = sent
            .malene_attack
            .and_then(|(instance, _)| sent.active_buffs.get(&instance).copied());
        let active = deadline.is_some_and(|end| end > tick);
        if current != sent.malene_attack || (current.is_some() && !active) {
            if let Some((instance, def)) = sent.malene_attack {
                let actor = u32::from(wire_id(id));
                if active {
                    out.extend(packets::end_buff(actor, instance, false));
                }
                if let Some(pairs) = empowered_aa_override(def) {
                    EmpoweredAaOverride::mapped(actor, pairs).emit_clear(out);
                }
            }
            if let Some((buff, overlay, remaining)) = attack {
                out.extend(packets::apply_buff(
                    buff.target_wire,
                    buff.source_wire,
                    buff.wire_instance,
                    buff.definition,
                    remaining,
                ));
                overlay.emit_apply(out);
            }
        } else if let Some((buff, _, remaining)) = attack
            && deadline != buff.timer.expires()
        {
            // A hidden BuffUpdated extended the same, still-live grant.
            out.extend(packets::update_buff_duration(
                buff.target_wire,
                buff.wire_instance,
                remaining,
            ));
        }
        self.append_malene_form_snapshot(id, sent.malene_dark_form, true, out);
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
        treant::resume_controls(world, self, view, out);
        treant::resume(world, self, view, viewer_team, out);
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
            if c.projects_mine(self.queue) {
                if viewer_team.is_none_or(|team| ylva::visible(world, c, team)) {
                    c.declaration(world, out);
                    if c.mine.is_some() {
                        skye::mine_snapshot(&self.skye, c.actor_id, view, tick, out);
                    }
                }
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
        out.extend(
            self.vanguard_hits
                .iter()
                .filter_map(|hit| hit.resume(world, view, viewer_team)),
        );
        self.resume_volleys(world, view, out);
        self.resume_pools(world, view, out);
        for pair in &self.lyra_portals {
            if view.knows(pair.owner) {
                pair.reconnect(world, view, out);
            }
        }
    }

    pub(crate) fn resume_lance_strafing(
        &self,
        tick: u64,
        visible: &impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        lance::resume_strafing(self, tick, visible, out);
    }

    pub(crate) fn resume_skye(
        &self,
        tick: u64,
        visible: &impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        for (&source, perk) in &self.skye {
            perk.snapshot(source, tick, visible, out);
        }
    }

    fn movement_instances(&self, tick: u64) -> impl Iterator<Item = (u32, u32)> {
        self.field_contacts
            .iter()
            .filter_map(move |c| c.movement_key(tick))
            .chain(self.lyra_slows.iter().filter_map(move |slow| {
                (slow.expires > tick).then_some((slow.target, slow.movement_instance?))
            }))
    }

    /// The actor snapshot contains the simulation's fallback applications.
    /// A live ability can own that very instance, or use a native marker
    /// for a shared movement status. Keep one application and its own stack
    /// update. Anything untracked (e.g. an opening item) stays in place.
    pub(crate) fn append_reconnect_frames(
        &self,
        world: &World,
        viewer_team: u8,
        opening: &mut Vec<Message>,
    ) {
        // Use a temporary view. The persistent mirror must observe only
        // what will actually be sent after substituting native grants.
        let snapshot_view = |batch: &[Message]| {
            let mut view = View::default();
            view.declarations_at(batch, world.tick);
            if world.is_aral_lane() {
                view.mirror.mask_aral_roster(viewer_team);
            }
            view
        };
        if world.is_aral_lane() {
            restore_boomstick_timers(world, opening);
        }
        let frames = self.reconnect_frames(world, &snapshot_view(opening), viewer_team);
        self.replace_and_extend(world.tick, opening, frames);
        // A native replacement may itself be hidden. Count only the grants
        // that survived both source filtering and instance substitution.
        snapshot_view(opening).mirror.reconcile_pace(world, opening);
        for reboot in super::legacy::reboot::Resume::capture(world, Some(viewer_team)) {
            reboot.append(opening);
        }
    }

    /// Return the size of the appended tail even when it replaces earlier grants.
    pub(crate) fn append_observer_frames(
        &self,
        world: &World,
        view: &View,
        opening: &mut Vec<Message>,
    ) -> usize {
        let mut frames = Vec::new();
        let declared = |id| view.knows(id);
        self.collect_active_state_frames(world, view, &declared, &declared, None, &mut frames);
        self.replace_and_extend(world.tick, opening, frames)
    }

    fn replace_and_extend(
        &self,
        tick: u64,
        opening: &mut Vec<Message>,
        frames: Vec<Message>,
    ) -> usize {
        use halcyon_protocol::{Fields, Opcode};
        let application_key = |m: &Message| match m.known_opcode()? {
            Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
                let Fields::BuffApplication(b) = m.fields().ok()? else {
                    return None;
                };
                Some((b.prefix.target, b.prefix.instance))
            }
            _ => None,
        };
        let frame_keys: BTreeSet<_> = frames.iter().filter_map(application_key).collect();
        let replaced = self
            .movement_instances(tick)
            // A per-hit grant can supersede a different simulation handle.
            // Remove only the fallback slot, including its stack update.
            .chain(bloodsong::aggregate_slots(self))
            .chain(self.sim_buffs.iter().filter_map(|(&key, active)| {
                // Keep the fallback if visibility suppressed the native grant.
                (key.1 != active.wire_instance
                    && !active.timer.elapsed(tick)
                    && frame_keys.contains(&(active.target_wire, active.wire_instance)))
                .then_some(key)
            }))
            .map(|(target, instance)| (u32::from(wire_id(target)), instance))
            .chain(frame_keys.iter().copied())
            .collect::<BTreeSet<_>>();
        if !replaced.is_empty() {
            opening.retain(|m| {
                let key =
                    application_key(m).or_else(|| m.buff_stack().map(|s| (s.target, s.instance)));
                key.is_none_or(|key| !replaced.contains(&key))
            });
        }
        let added = frames.len();
        opening.extend(frames);
        added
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
        let mut out = Vec::new();
        // Allies can retain effects through death. Solo Rise also broadcasts
        // effects for living opponents outside the viewer's sight.
        let solo_rise = self.queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled();
        let actor_visible = |actor_id: u32| -> bool {
            if view.slot(actor_id).is_none() {
                return false;
            }
            world.entities.gameplay_index(actor_id).is_some_and(|idx| {
                world.visible_index(viewer_team, idx) || (solo_rise && world.entities.hp(idx) > 0.0)
            })
        };

        // A public death can identify a caster without making it a new target.
        let source_visible = |id| actor_visible(id) || declared_dead_hero(world, view, id);
        crate::replication::aral_towers::resume(world, view, &actor_visible, &mut out);
        self.resume_children(world, view, Some(viewer_team), &mut out);
        self.collect_active_state_frames(
            world,
            view,
            &actor_visible,
            &source_visible,
            Some(viewer_team),
            &mut out,
        );
        out
    }

    fn collect_active_state_frames(
        &self,
        world: &World,
        view: &View,
        actor_visible: &impl Fn(u32) -> bool,
        source_visible: &impl Fn(u32) -> bool,
        viewer_team: Option<u8>,
        out: &mut Vec<Message>,
    ) {
        let tick = world.tick;
        let include_ability_bar = viewer_team.is_some();
        lorelai::resume_power(self, tick, actor_visible, out);
        bloodsong::resume(self, view, out);
        shimmer_strike::resume(world, self, actor_visible, out);
        chakram::resume(world, self, actor_visible, out);
        if let Some(team) = viewer_team {
            self.resume_lance_strafing(tick, actor_visible, out);
            self.append_inara_reconnect(world, view, team, out);
            self.append_scout_devices(world, view, viewer_team, out);
        }
        for (&source, active) in &self.alpha_scans {
            if actor_visible(source) {
                out.extend(active.snapshot(source, tick));
            }
        }
        for (&source, active) in &self.alpha_terminations {
            if actor_visible(source)
                && let Some(message) = active.snapshot(source, tick)
            {
                out.push(message);
                if world.is_aral_lane() {
                    out.push(alpha::regen(source, true));
                }
            }
        }
        for (&source, window) in &self.arc_recursions {
            if actor_visible(source) {
                window.snapshot(tick, out);
            }
        }
        for slow in &self.lyra_slows {
            if slow.expires > tick && source_visible(slow.source) && actor_visible(slow.target) {
                out.push(slow.application(tick, false));
            }
        }
        for contact in &self.field_contacts {
            // A dead roster slot cannot stand in for the mobile wall.
            // Require this contact's own child in the new player opening.
            if viewer_team.is_some()
                && let Some((slot, actor)) = contact.mobile_wall
                && declared_dead_hero(world, view, contact.source)
                && !crate::replication::mirror::ClientActorMirror::declares_child(out, slot, actor)
            {
                continue;
            }
            if source_visible(contact.source) && actor_visible(contact.target) {
                out.extend(contact.message(tick));
            }
        }
        for effect in &self.vox_effects {
            out.extend(effect.resume(tick, actor_visible));
        }
        self.karas.resume(tick, actor_visible, out);
        for mark in &self.magnus_marks {
            if mark.until > tick && source_visible(mark.source) && actor_visible(mark.target) {
                out.push(mark.message(tick));
            }
        }
        for &(source, instance) in &self.varya_passives {
            if actor_visible(source) {
                out.extend(varya::passive(source, instance));
            }
        }
        for pulse in &self.varya_pulses {
            if pulse.visible(actor_visible)
                && let Some(message) = pulse.reconnect(tick)
            {
                out.push(message);
            }
        }
        if viewer_team.is_some() {
            self.resume_sight(world, view, viewer_team, out);
            self.resume_skye(tick, actor_visible, out);
        }
        // HeroSpawn already includes active weapon power and attack speed.
        // Restore handles and stacks here. Only live transitions send deltas.
        for (&actor, step) in &self.idris_shroudsteps {
            if actor_visible(actor) {
                step.snapshot(actor, tick, out);
            }
        }
        for (&(target_id, _), active) in &self.sim_buffs {
            if !actor_visible(target_id) {
                continue;
            }
            if !active.can_disclose(source_visible) {
                continue;
            }
            let source = active.source_id();
            if active.definition == BuffDefinition::ChurnwalkerChainTether
                && !source.is_some_and(|id| living_churnwalker(world, id))
            {
                continue;
            }
            let Some(rem) = active.timer.remaining(tick) else {
                continue;
            };
            if active.definition == BuffDefinition::BaptisteBTetherTarget {
                if let Some(caster) = source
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
            // Reconnect emits all attack overlays together after the grants.
            active.snapshot(rem, None, world.is_aral_lane(), out);
        }
        // Active Churnwalker chain tethers (`775`) require a living Churnwalker owner in view
        // to satisfy the `libGameKindred.so` `0xc9eb64` owner-actor crash invariant.
        for (&(owner_id, target_id), chain) in &self.churnwalker_chains {
            if chain.expires_tick <= tick
                || !actor_visible(owner_id)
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

        // Observers already receive public recast markers with registered statuses.
        if include_ability_bar {
            for r in &self.recasts {
                if actor_visible(r.caster_id) {
                    out.extend(r.open_message(tick));
                }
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
                idris::restore_path(
                    out,
                    actor_wire,
                    include_ability_bar && paths.wp_unlocked,
                    paths.cp_unlocked,
                );
            }
        }
        for (&(actor_id, instance), &ov) in &self.aa_overrides {
            if !actor_visible(actor_id) {
                continue;
            }
            if let Some(def) = ov.standalone_buff {
                if let Some(m) =
                    packets::apply_buff(ov.actor_wire, ov.actor_wire, instance, def, -1.0)
                {
                    out.push(m);
                }
            } else if !self.sim_buffs.iter().any(|(&(target, _), active)| {
                target == actor_id
                    && active.wire_instance == instance
                    && active.timer.remaining(tick).is_some()
            }) {
                continue;
            }
            ov.emit_snapshot(include_ability_bar, out);
        }
        for &actor_id in self.gwen_boomstick.keys() {
            if actor_visible(actor_id) {
                self.append_boomstick_snapshot(actor_id, include_ability_bar, out);
            }
        }
        for (&source, speed) in &self.skedaddle {
            if actor_visible(source) {
                out.extend(speed.resume(source, tick, viewer_team));
            }
        }
        for (&source, pause) in &self.chakram_stamina {
            if actor_visible(source) {
                out.extend(pause.resume(source, tick, viewer_team));
            }
        }
        for &actor_id in self.malene_dark_form_buff.keys() {
            if actor_visible(actor_id) {
                self.append_malene_form_snapshot(actor_id, None, include_ability_bar, out);
            }
        }
    }

    fn alloc_child_actor(&mut self) -> u32 {
        let id = self.next_child_actor_id;
        self.next_child_actor_id = self.next_child_actor_id.saturating_add(1).max(40_000);
        id
    }

    fn alloc_child_slot(&mut self) -> Option<u8> {
        // Long-lived TreantObservers survive several passes through the child slot pool.
        use crate::replication::slots::actor_slots::{
            CHILD_SLOT_RANGE, FIRST_CHILD_SLOT, LAST_CHILD_SLOT,
        };
        for _ in CHILD_SLOT_RANGE {
            let slot = self.next_child_slot;
            self.next_child_slot = if slot >= LAST_CHILD_SLOT {
                FIRST_CHILD_SLOT
            } else {
                slot + 1
            };
            if !self.inara_observers.values().any(|o| o.slot == slot)
                && !self.treant_fields.iter().any(|f| f.slot() == slot)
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

    fn restored(&self, actor: u32) -> f32 {
        self.restored_energy.get(&actor).copied().unwrap_or(0.)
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
        let selector = self.automated_selector(world, source, type_id, slot);
        catalog::cast_message_with_selector(world, source, type_id, slot, selector, target)
    }

    fn automated_selector(
        &self,
        world: &World,
        source: u32,
        type_id: u16,
        slot: AbilitySlot,
    ) -> Option<u8> {
        if type_id == EntityTemplate::Malene.as_raw()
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
        }
    }

    /// Costs held for a play that has not yet been projected.
    pub(crate) fn deferred_energy(&self, source: u32) -> f32 {
        self.cast_payments
            .iter()
            .filter_map(|(&(actor, _), &cost)| (actor == source).then_some(cost))
            .sum()
    }

    /// The 041D that c65272bb sends right before each paid play. Whoever
    /// sends the play takes it, so no cast can be charged twice.
    pub(super) fn take_payment(&mut self, source: u32, slot: AbilitySlot) -> Option<Message> {
        self.cast_payments
            .remove(&(source, data_slot(slot)))
            .map(|cost| super::legacy::energy::payment(source, cost))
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

pub(crate) fn slot_cooldown_key(world: &World, source: u32, slot: AbilitySlot) -> Option<u32> {
    let index = world.entities.gameplay_index(source)?;
    let id = ability_id_for_hero_slot(
        world.entities[index].type_id,
        data_slot(slot),
        world.kit_form(source),
    );
    (!id.is_empty()).then(|| fnv1a_32(id))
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

fn sends_charge_updates(
    world: &World,
    actor: halcyon_sim::ActorView<'_>,
    slot: AbilitySlot,
    spec: &SlotWireSpec,
) -> bool {
    // Rise c65272bb has no 0429 for Baron. Blitz declares the two
    // Ability__Baron__A charges on selector 1 and needs explicit counts
    // for both release and reload, independent of the 586 tube visual.
    let blitz_mortar = actor.type_id == EntityTemplate::Baron.as_raw()
        && slot == AbilitySlot::A
        && world.blitz_state().is_some();
    (spec.has_charges || blitz_mortar) && multiple_charges(world, actor.id, slot)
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
            let remaining = ready_tick - tick;
            return world
                .cast_cooldown_seconds(source, slot, remaining)
                .unwrap_or(remaining as f32 / TICK_HZ as f32);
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
    VoxShockwave {
        actor: u32,
        slot: u8,
        destination: Position,
    },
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
            PendingProjectilePayload::VoxShockwave {
                actor,
                slot,
                destination,
            } => {
                if !view.mirror.child_declared(slot, actor, &[]) {
                    return None;
                }
                halcyon_protocol::ProjectileAction::FirePoint(halcyon_protocol::ProjectileFire {
                    projectile: self.proj_id,
                    profile_word: 0,
                    values: [destination.x, 1.5, destination.y, 0.],
                    operand: self.operand,
                    slots: [caster_slot, slot],
                    padding: &[],
                })
                .message()
            }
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
        PendingProjectilePayload::Point { destination, .. }
        | PendingProjectilePayload::VoxShockwave { destination, .. } => {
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

impl PendingProjectileFire {
    fn visible_to(&self, world: &World, seat: usize, scope: ProjectileScope) -> bool {
        let source_idx = world.entities.gameplay_index(self.source);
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
            || matches!(self.payload, PendingProjectilePayload::Tracked { origin_actor, target_id, .. }
            if origin_actor.is_some_and(stealthed) || target_id.is_some_and(stealthed));
        if require_sight
            && let Some(src_idx) = source_idx
            && let Some(viewer) = world.entities.get(seat)
            && viewer.id != self.source
            && viewer.team != world.entities[src_idx].team
        {
            return world.visible_index(viewer.team, src_idx)
                || projectile_visible_to_team(world, viewer.team, &self.payload);
        }
        true
    }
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
    for (seat_idx, view) in views.iter().enumerate() {
        let eligible = seats
            .get(seat_idx)
            .is_none_or(|seat| seat.scene_events_ready());
        if !eligible || !pending.visible_to(world, seat_idx, scope) {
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
    // Baron A copies all three play coordinates. Only the fourth value is fixed.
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
    // ECS handle bits can run in reverse after a slot is recycled.
    // ARAL 08 #8324 retires the first of the two Shattered Fang actors.
    let mut fangs = world
        .active_combat_children()
        .filter(|c| c.template == Child::YlvaShatteredFangTrap);
    for child in children.into_values() {
        let child = if world.is_aral_lane() && child.template == Child::YlvaShatteredFangTrap {
            fangs.next().unwrap_or(child)
        } else {
            child
        };
        let Some(spec) = ChildPresentation::from_world(child, world.tick) else {
            continue;
        };
        let definition = spec.primary_buff;
        if let Some(index) = state
            .active_children
            .iter()
            .position(|c| c.simulation_id == Some(child.id))
        {
            // The mobile anchor was just declared at its contact
            // boundary. Promotion of the owner's mask starts next tick.
            if state.active_children[index].orbiting()
                && events.iter().any(|ev| {
                    matches!(ev, Event::HeroAbility(HeroAbilityEvent::MobileBulwarkStart {
                    field: Some(id), ..
                }) if *id == child.id)
                })
            {
                continue;
            }
            let old_buff = state.active_children[index].primary_buff;
            let mut batch = Vec::new();
            if state.active_children[index].mine.is_some() {
                ylva::advance(state, index, world.tick, &child, &mut batch);
            }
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
                    active.wait_target.is_some(),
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
                        position: child_position(world, active.template, active.pos),
                        flag: 0,
                    }
                    .encode_padded(),
                );
            }
            if active.projects_mine(state.queue) {
                ylva::project(world, active, seats, views, frames, batch, &state.skye);
            } else if !batch.is_empty() {
                frames.impact_and_cleanup.push((active.delivery(), batch));
            }
            continue;
        }
        let Some(idx) = world
            .entities
            .iter_views()
            .position(|actor| actor.id == child.owner)
        else {
            continue;
        };
        emit_child_entity(
            frames,
            world,
            seats,
            views,
            state,
            ChildBirth::from_world(idx, child, spec, world.tick),
        );
    }
}

fn child_position(world: &World, template: CombatChildTemplate, point: Position) -> [f32; 3] {
    ChildPresentation::for_template(template).position(world, point)
}

struct ChildBirth {
    source_idx: usize,
    pos: Position,
    dir: (f32, f32),
    tick: u64,
    spec: ChildEntityWireSpec,
    simulation: Option<halcyon_sim::ActiveCombatChild>,
}

impl ChildBirth {
    fn from_world(
        source_idx: usize,
        child: halcyon_sim::ActiveCombatChild,
        spec: ChildEntityWireSpec,
        tick: u64,
    ) -> Self {
        let pos = child.position;
        let dir = if child.template == CombatChildTemplate::CelesteStar {
            (0., 1.)
        } else if let Some(heading) = child.motion_heading {
            (heading.cos(), heading.sin())
        } else {
            child
                .cast_origin
                .map_or((1., 0.), |origin| (pos.x - origin.x, pos.y - origin.y))
        };
        Self {
            source_idx,
            pos,
            dir,
            tick,
            spec,
            simulation: Some(child),
        }
    }
}

/// Allocate one scene identity and its reconnect state. The caller owns
/// the declaration boundary, which may lie inside a contact group.
fn prepare_child<'s>(
    world: &World,
    views: &[View],
    state: &'s mut AbilityWireState,
    birth: ChildBirth,
) -> Option<(&'s ActiveReconnectChild, Vec<Message>)> {
    let ChildBirth {
        source_idx,
        pos,
        dir,
        tick,
        spec,
        simulation,
    } = birth;
    let actor = &world.entities[source_idx];
    let source = actor.id;
    let caster_wire = u32::from(wire_id(source));
    let caster_team = actor.team;
    let armed_at = simulation.and_then(|child| child.armed_at);
    let child_slot = state.alloc_child_slot()?;
    let child_actor = simulation
        .filter(|c| ylva::mine(c.template))
        .and_then(|c| world.ylva_mine_actor(c.id))
        .map_or_else(|| state.alloc_child_actor(), |id| u32::from(wire_id(id)));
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
        child_batch.push(Message::ability_target_used(
            caster_wire,
            u32::MAX,
            ylva::shattered_fang(),
        ));
    }
    let owner = packets::ChildOwner::declared(views, source);
    let wait_target = vox::wait_target(state, source, simulation);
    let presentation = ChildPresentation::for_template(spec.template);
    let position = presentation.position(world, pos);
    let mut body = packets::child_body(
        spec.template,
        child_actor,
        owner,
        child_slot,
        caster_team,
        position,
        dir,
    );
    if wait_target.is_some() {
        vox::wait_locator(&mut body);
    }
    child_batch.push(body.encode());
    let mut primary_buff = None;
    let mut secondary_buff = None;
    if let Some(buff_def) = spec.primary_buff {
        let inst = state.alloc_buff();
        let seconds = presentation.marker_seconds(
            buff_def,
            spec.duration_seconds,
            armed_at,
            tick,
            state.queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled(),
        );
        if let Some(point) = wait_target {
            child_batch.push(vox::locator_buff(child_actor, caster_wire, inst, point));
            primary_buff = Some((buff_def, inst));
        } else if let Some(m) =
            packets::apply_buff_raw(child_actor, caster_wire, inst, buff_def, seconds)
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
            presentation.marker_seconds(buff_def, spec.duration_seconds, armed_at, tick, false),
        ) {
            child_batch.push(m);
            secondary_buff = Some((buff_def, inst));
        }
    }
    if world.is_aral_lane() && ylva::mine(spec.template) {
        child_batch.push(ylva::lifetime(child_actor, spec.duration_seconds));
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
        || spec.template == CombatChildTemplate::GenericLocator
        || presentation.field_visibility())
    .then(|| {
        field::masks(
            world,
            spec.template,
            caster_team,
            pos,
            true,
            &timed,
            wait_target.is_some(),
        )
    });
    state.active_children.push(ActiveReconnectChild {
        mine: (world.is_aral_lane() && ylva::mine(spec.template)).then(|| ylva::Mine::new(until)),
        wait_target,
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
    }
    Some((state.active_children.last().unwrap(), child_batch))
}

fn emit_child_entity(
    frames: &mut AbilityTickFrames,
    world: &World,
    seats: &[Seat],
    views: &[View],
    state: &mut AbilityWireState,
    birth: ChildBirth,
) {
    let source_idx = birth.source_idx;
    let queue = state.queue;
    let Some((active, child_batch)) = prepare_child(world, views, state, birth) else {
        return;
    };
    let source = active.owner_id;
    let caster_team = active.team;
    let pos = active.pos;
    if active.visibility.is_some() {
        if active.orbiting() {
            bulwark::project(world, active, seats, views, frames, Some(child_batch));
            return;
        }
        frames
            .cast_and_launch
            .push((TargetedDelivery::AllDeclared { actor: source }, child_batch));
        return;
    }
    let stealthed_trap = is_stealthed_trap_template(active.template);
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
        let can_see = if active.projects_mine(queue) {
            ylva::visible(world, active, viewer.team)
        } else {
            viewer.id == source
                || viewer.team == caster_team
                || world.visible_index(viewer.team, source_idx)
                || (!stealthed_trap && point_visible_to_team(world, viewer.team, pos))
        };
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

fn declared_dead_hero(world: &World, view: &View, id: u32) -> bool {
    view.knows(id)
        && world
            .entities
            .gameplay_index(id)
            .is_some_and(|i| world.entities[i].kind == Kind::Hero && world.entities.hp(i) <= 0.)
}

// The native tether dereferences its owner (libGameKindred.so 0xc9eb64).
fn living_churnwalker(world: &World, id: u32) -> bool {
    world.entities.gameplay_index(id).is_some_and(|i| {
        world.entities[i].type_id == EntityTemplate::Churnwalker.as_raw()
            && world.entities.hp(i) > 0.
    })
}

/// Resolve the definition and display source together for live and snapshot grants.
pub(crate) fn resolve_sim_buff_for_actor(
    world: &World,
    buff: &mut halcyon_sim::ActiveSimBuff,
) -> Option<BuffDefinition> {
    let (target_id, source_id, kind) = (buff.target, buff.source, buff.kind);
    if kind == SimBuffKind::ChurnwalkerChain && !living_churnwalker(world, source_id) {
        return None;
    }
    if inara::local_jump_check(world, kind) {
        return None;
    }
    if kind == SimBuffKind::Barrier && source_id == 0 {
        // The recipient displays an unattributed barrier, but their kit
        // cannot tell us which effect created it.
        buff.source = target_id;
        return sim_buff_to_wire(kind);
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
    // Official captures carry no buff for the slow on a crystal's basic attack.
    if kind == SimBuffKind::Slow
        && world
            .entities
            .iter_views()
            .any(|actor| actor.id == source_id && actor.kind == Kind::Crystal)
    {
        return None;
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
        // Frostguard is a permanent controller declared with the hero scene.
        // Its pool travels as a fortified health delta, so a hit must neither
        // grant a second controller nor refresh its timer.
        if hero == Some(EntityTemplate::Reim)
            && kind == SimBuffKind::FortifiedHealth
            && target_id == source_id
            && world.is_5v5_enabled()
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
                (EntityTemplate::HealingTreant, SimBuffKind::Root) if world.is_solo_rise() => {
                    return Some(BuffDefinition::TreeEntImmobilize);
                }
                (EntityTemplate::Ylva, SimBuffKind::Root) if world.is_aral_lane() => {
                    return Some(BuffDefinition::YlvaMineRoot);
                }
                (EntityTemplate::Reim, SimBuffKind::Slow) => {
                    return Some(BuffDefinition::ReimFrostSlow);
                }
                (EntityTemplate::Lance, SimBuffKind::Root) => {
                    return Some(BuffDefinition::LanceImmobilize);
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
                (EntityTemplate::Ardan, SimBuffKind::Slow) if !world.is_aral_lane() => {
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
                && let Some(m) = packets::flyout(recv_wire, profiles::to_flyout(fly))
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
    let previous = state.malene_dark_form_buff.remove(&actor_id);
    if current_form != 0 {
        let inst = state.alloc_buff();
        state.malene_dark_form_buff.insert(actor_id, inst);
    }
    state.append_malene_form_snapshot(actor_id, previous, true, batch);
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
                exhausted: false,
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
    world: &World,
    source: u32,
    point: Position,
    phase: halcyon_sim::ArcRecursionPhase,
    pending: Option<&catalog::PendingCatalogCast>,
) -> Vec<Message> {
    use halcyon_sim::ArcRecursionPhase;
    let slots = lookup_hero_ability_slots_by_raw(EntityTemplate::Varya.as_raw()).unwrap();
    let coordinates = pending
        .filter(|p| p.reply.is(crate::Opcode::PlayPointAbility))
        .and_then(|p| halcyon_protocol::PlayPointAbilityBody::read_body(&p.reply.body).ok())
        .map_or_else(|| surface_point(world, point), |p| p.coordinates);
    let play = |ability| {
        Message::ability_point_used(
            u32::from(wire_id(source)),
            coordinates,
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

/// Match the capture-verified action on the emitted play, since a slot
/// can have both point and target forms and independently revealing children.
pub(in crate::abilities) fn cast_start_reveals(hero: EntityTemplate, msg: &Message) -> bool {
    use crate::Opcode::{PlayPointAbility as Point, PlayTargetAbility as Target};
    use DataAbilitySlot::{A, B, C};
    use EntityTemplate::{Amael, Idris, Inara, Lance, Tony, Varya};
    use halcyon_data::AbilityAction::*;

    let (Some(opcode), Some(selector)) = (msg.known_opcode(), catalog::reply_selector(msg)) else {
        return false;
    };
    let Some(action) = halcyon_data::lookup_hero_ability_slots(hero)
        .and_then(|slots| slots.entry(selector))
        .and_then(halcyon_data::AbilitySetEntry::action)
    else {
        return false;
    };
    matches!(
        (hero, opcode, action),
        (Idris, Point, Primary(A | B) | IdrisDash)
            | (Lance, Point, Primary(A | B))
            | (Lance, Target, LanceEmpoweredAttack)
            | (
                Varya,
                Point,
                Primary(A) | VaryaDefaultSpear | VaryaQuickSpear
            )
            | (
                Tony,
                Target,
                Primary(A) | TonyFirstPunch | TonySecondPunch | TonyThirdPunch
            )
            | (Inara | Amael, Target, Primary(A | C))
            | (Inara | Amael, Point, Primary(B))
            | (Inara, Point, InaraSecondCast)
    )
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

fn append_blitz_energy_set(
    world: &World,
    actor: halcyon_sim::ActorView<'_>,
    caster_wire: u32,
    slot: AbilitySlot,
    restored: f32,
    batch: &mut Vec<Message>,
) {
    // Rise sends the debit alone: c65272bb never sets the energy bar.
    if !world.is_5v5_enabled()
        && actor.type_id != EntityTemplate::Rona.as_raw()
        && world.actor_secondary_resource(actor.id).is_none()
        && actor.max_energy() > 0.0
        && (slot == AbilitySlot::C || actor.energy() < actor.max_energy())
    {
        batch.push(packets::resource_set(
            caster_wire,
            halcyon_protocol::ActorResource::Energy,
            (actor.energy() - restored).max(0.),
        ));
    }
}

/// Duration and radius of the Arcane Fire buff. The 3v3 kit burns for the
/// ranked `BurnDuration`, so a shorter buff would leave damage without a cause.
fn arcane_fire_burn(world: &World, rank: u8) -> (f32, f32) {
    use halcyon_data::AbilityParameter;
    const FIXED_SECONDS: f32 = 3.0;
    const FIXED_RADIUS: f32 = 4.2;
    if world.is_aral_lane() || world.is_5v5_enabled() {
        return (FIXED_SECONDS, FIXED_RADIUS);
    }
    let ranked = |parameter: AbilityParameter| {
        halcyon_data::GameData::builtin()
            .ability_ranks_for_slot(
                EntityTemplate::Adagio,
                DataAbilitySlot::A,
                parameter.as_str(),
            )
            .and_then(|ranks| ranks.get(usize::from(rank.saturating_sub(1))).copied())
    };
    (
        ranked(AbilityParameter::ArcaneFireDuration).unwrap_or(FIXED_SECONDS),
        ranked(AbilityParameter::BurnRadius).unwrap_or(FIXED_RADIUS),
    )
}

/// Phase 4 sends the same pulses with the same lower limit.
/// Non-legacy modes stage pre-cast `EnergyRestored` (at or before a hero's
/// pre-cast `Level` event) into `phase2b_pre_cast_progress` before Phase 3,
/// while `ItemEvent::FlaskPulse` energy lands in Phase 4 after Phase 3.
fn restored_energy(events: &[Event]) -> BTreeMap<u32, f32> {
    let mut pre_cast_level_cutoff: BTreeMap<u32, usize> = BTreeMap::new();
    let mut last_level: BTreeMap<u32, usize> = BTreeMap::new();
    for (idx, event) in events.iter().enumerate() {
        match *event {
            Event::Progression(halcyon_sim::ProgressionEvent::Level { id, .. }) => {
                last_level.insert(id, idx);
            }
            Event::Combat(
                CombatEvent::CastStarted { source, .. }
                | CombatEvent::CastReleased { source, .. }
                | CombatEvent::Cast { source, .. },
            )
            | Event::HeroAbility(
                HeroAbilityEvent::HellfireStarted { source, .. }
                | HeroAbilityEvent::VaryaSpearStarted { source, .. }
                | HeroAbilityEvent::VaryaStormStarted { source, .. },
            ) => {
                if let Some(&lvl_idx) = last_level.get(&source) {
                    pre_cast_level_cutoff.insert(source, lvl_idx);
                }
            }
            _ => {}
        }
    }

    let mut restored = BTreeMap::new();
    for (idx, event) in events.iter().enumerate() {
        match *event {
            Event::Progression(halcyon_sim::ProgressionEvent::EnergyRestored {
                id,
                amount,
                ..
            }) if amount >= crate::replication::hero_progress::MIN_INCREMENTAL_RESOURCE_DELTA
                && !pre_cast_level_cutoff
                    .get(&id)
                    .is_some_and(|&lvl_idx| idx <= lvl_idx) =>
            {
                *restored.entry(id).or_default() += amount;
            }
            Event::Item(halcyon_sim::ItemEvent::FlaskPulse { actor, energy, .. })
                if energy > 0. =>
            {
                *restored.entry(actor).or_default() += energy;
            }
            // The chain debit is a later delta in this tick, not part of the
            // absolute energy sent with the cast.
            Event::HeroAbility(HeroAbilityEvent::VaryaChainSpent { source, amount }) => {
                *restored.entry(source).or_default() -= amount;
            }
            _ => {}
        }
    }
    restored
}

fn aral_paid_cast_delivery(
    scope: ProjectileScope,
    world: &World,
    source: u32,
    target: Option<u32>,
    paid: bool,
) -> TargetedDelivery {
    // Retail ARAL captures (ff8a37e1/8033dd36/b98d3255) stream paid enemy hero
    // casts (0x041D energy debit + 0x0415/0x0416 play) through fog whenever the
    // caster (and any hero target) is already declared on the client.
    let target_is_declared_hero = target.is_none_or(|id| {
        world
            .entities
            .gameplay_index(id)
            .is_some_and(|i| world.entities[i].kind == Kind::Hero)
    });
    if scope == ProjectileScope::Aral && paid && target_is_declared_hero {
        TargetedDelivery::AllDeclared { actor: source }
    } else {
        TargetedDelivery::VisibleTo { source, target }
    }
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
    state.blitz_paid_casts.remove(&(source, data_slot(slot)));
    let Some(idx) = world.entities.iter().position(|e| e.id == source) else {
        state.cast_payments.remove(&(source, data_slot(slot)));
        return;
    };
    let Some(actor) = world.entities.get_view(idx) else {
        state.cast_payments.remove(&(source, data_slot(slot)));
        return;
    };
    if actor.type_id == EntityTemplate::Rona.as_raw()
        && slot == AbilitySlot::C
        && !world.rona_whirlwind_active(source)
    {
        collect_cancel_cleanup(world, state, source, slot, frames);
        return;
    }
    let payment = state.take_payment(source, slot);
    let paid = payment.is_some();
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
    let ammo_now =
        sends_charge_updates(world, actor, slot, slot_spec).then(|| world.kit_ammo(source, slot));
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

    let mut batch = Vec::from_iter(payment);
    if emit_play_animation && scope != ProjectileScope::Aral {
        let pending_reply = seats.get(idx).and_then(|seat| {
            seat.native_abilities
                .catalog_cast
                .as_ref()
                .filter(|p| p.matches(source, slot, target))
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
            if actor.type_id == EntityTemplate::Ardan.as_raw()
                && slot == AbilitySlot::A
                && world.is_5v5_enabled()
            {
                field::reveal(source, state, &mut batch);
            } else if actor.type_id == EntityTemplate::Celeste.as_raw() && slot == AbilitySlot::C {
                celeste::storm_cast(state, source, actor.position(), &mut batch);
            } else if actor.type_id == EntityTemplate::Lorelai.as_raw()
                || actor.type_id == EntityTemplate::Celeste.as_raw()
            {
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
            Some(
                EntityTemplate::Warhawk
                    | EntityTemplate::Karas
                    | EntityTemplate::Baptiste
                    | EntityTemplate::Celeste
                    | EntityTemplate::Vox
            )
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
    // Gust and Bad Mojo own their projectile identities at launch.
    let scheduled_primary = slot == AbilitySlot::A
        && ((world.halcyon_fold_state().is_some()
            && actor.type_id == EntityTemplate::Karas.as_raw())
            || (world.is_aral_lane() && actor.type_id == EntityTemplate::Baptiste.as_raw()));
    if !scheduled_projectile
        && !scheduled_primary
        && field_spell.is_none()
        && actor.type_id != EntityTemplate::Caine.as_raw()
        && actor.type_id != EntityTemplate::Varya.as_raw()
        && !(scope == ProjectileScope::Aral
            && matches!(
                EntityTemplate::from_raw(actor.type_id),
                Some(EntityTemplate::Magnus | EntityTemplate::Karas)
            ))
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
                    source,
                    ProjectileFinish::select(scope == ProjectileScope::Aral, operand, returning),
                    proj_id,
                    actor.position(),
                    audience,
                );
            }
        }
    }

    // 2. Combat child entities (`0x03F2`: Baron A/C, Kestrel B, Lance A, Celeste A/B, etc.).
    if let Some(child_spec) = slot_spec.child_entity.filter(ChildPresentation::on_cast) {
        emit_child_entity(
            frames,
            world,
            seats,
            views,
            state,
            ChildBirth {
                source_idx: idx,
                pos: if child_spec.self_anchored {
                    actor.position()
                } else {
                    aim_pos
                },
                dir,
                tick,
                spec: child_spec,
                simulation: None,
            },
        );
    }

    // Rings are anchored to the child when it is actually declared.
    // 3b. Explicit `0x0419` server-emitted PFX whitelist & Adagio A burn visual (verified `#76`/`#187`/`#244`).
    match slot_spec.ability_id {
        "Ability__Adagio__A" => {
            let (burn_seconds, burn_radius) =
                arcane_fire_burn(world, actor.ability_ranks()[sim_slot_idx(slot)]);
            for e in world.entities.iter_views() {
                let ep = e.position();
                if e.team != actor.team
                    && e.hp() > 0.0
                    && (ep.x - aim_pos.x).hypot(ep.y - aim_pos.y) <= burn_radius
                {
                    let inst = state.alloc_buff();
                    if let Some(m) = packets::apply_buff(
                        u32::from(wire_id(e.id)),
                        caster_wire,
                        inst,
                        BuffDefinition::AdagioArcaneFire,
                        burn_seconds,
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
        if scope == ProjectileScope::Aral
            && matches!(
                (EntityTemplate::from_raw(actor.type_id), slot),
                (Some(EntityTemplate::Karas), _) | (Some(EntityTemplate::Ringo), AbilitySlot::B)
            )
        {
            &[]
        } else {
            buff_specs
        },
    );

    // The ARAL client starts its own timer on 0415/0416 and the resource
    // debit was already sent. Overrides and charge updates use their events.
    // Barrage and Imperial Sigil own their timers until the channel
    // closes or the detonation becomes unavailable.
    if scope == ProjectileScope::Aral
        || (slot == AbilitySlot::A
            && matches!(
                EntityTemplate::from_raw(actor.type_id),
                Some(EntityTemplate::Skye | EntityTemplate::Lyra | EntityTemplate::Amael)
            ))
    {
        if scope != ProjectileScope::Aral {
            append_blitz_energy_set(
                world,
                actor,
                caster_wire,
                slot,
                state.restored(actor.id),
                &mut batch,
            );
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
        return;
    }

    // Keep the mortar's cooldown, energy, tube marker and launch contiguous.
    let before_cooldown = batch.len();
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
                batch.extend(rec.clear_message(tick));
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
            signal: recast::Signal::select(ability_id, scope, state),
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
        batch.extend(active.open_message(tick));
        state.recasts.push(active);
        if !rec.cd_on_recast {
            batch.push(packets::modify_cooldown(
                caster_wire,
                fnv1a_32(ability_id),
                cd_seconds,
                CooldownMode::Set,
            ));
        }
    } else if !world.cooldown_follows_effect(idx, slot) {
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
            let update =
                packets::modify_charges(caster_wire, u32::from(primary_selector), u32::from(ammo));
            if actor.type_id == EntityTemplate::Baron.as_raw() && slot == AbilitySlot::A {
                batch.insert(before_cooldown, update);
            } else {
                batch.push(update);
            }
        }
    }

    sync_dual_form_override(&mut batch, state, source, actor.type_id, new_form);

    append_blitz_energy_set(
        world,
        actor,
        caster_wire,
        slot,
        state.restored(actor.id),
        &mut batch,
    );

    if !batch.is_empty() {
        frames.cast_and_launch.push((
            aral_paid_cast_delivery(scope, world, source, tid, paid),
            batch,
        ));
    }
}

fn collect_cancel_cleanup(
    world: &World,
    state: &mut AbilityWireState,
    caster_id: u32,
    slot: AbilitySlot,
    frames: &mut AbilityTickFrames,
) {
    state.cast_started.remove(&(caster_id, data_slot(slot)));
    // The energy is gone even when the play was still waiting for a release.
    if let Some(payment) = state.take_payment(caster_id, slot) {
        let delivery = if world.is_aral_lane() {
            TargetedDelivery::AllDeclared { actor: caster_id }
        } else {
            TargetedDelivery::VisibleTo {
                source: caster_id,
                target: None,
            }
        };
        frames.impact_and_cleanup.push((delivery, vec![payment]));
    }
    if state.blitz_paid_casts.remove(&(caster_id, data_slot(slot)))
        && let Some(actor) = world.entities.iter_views().find(|e| e.id == caster_id)
        && actor.hp() > 0.
        && actor.max_energy() > 0.
        && world.actor_secondary_resource(caster_id).is_none()
    {
        frames.impact_and_cleanup.push((
            TargetedDelivery::VisibleTo {
                source: caster_id,
                target: None,
            },
            vec![packets::resource_set(
                u32::from(wire_id(caster_id)),
                halcyon_protocol::ActorResource::Energy,
                actor.energy(),
            )],
        ));
    }
    if slot == AbilitySlot::C {
        varya::cancel_storm(state, caster_id, frames);
    }
    if slot == AbilitySlot::A {
        state.primary_aim.remove(&caster_id);
        state.spear_casts.remove(&caster_id);
    }
    // Aborting the next press leaves a still-open recast available.
    if world.actor_ability_recast_stage(caster_id, slot).is_some() {
        return;
    }
    let mut batch = Vec::new();
    let caster_wire = u32::from(wire_id(caster_id));
    if slot == AbilitySlot::B {
        arc_recursion::interrupt(state, caster_id, world.tick, &mut batch);
    }
    if state.queue == Some(KnownQueue::CasualAral) {
        if slot == AbilitySlot::C {
            red_mist::cancel(world, state, caster_id, &mut batch);
        }
    } else if state.rona_whirlwinds.contains_key(&caster_id) {
        let whirlwind_tail = world.rona_whirlwind_buffs(caster_id);
        sync_rona_whirlwind(state, &mut batch, caster_id, whirlwind_tail);
    }
    let mut keep_recasts = Vec::with_capacity(state.recasts.len());
    for rec in state.recasts.drain(..) {
        if rec.caster_id == caster_id && rec.slot == slot {
            batch.extend(rec.clear_message(world.tick));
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

fn expire_children(world: &World, state: &mut AbilityWireState, frames: &mut AbilityTickFrames) {
    use child::End;
    let tick = world.tick;
    let solo_rise = state.queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled();
    let mut keep_children = Vec::with_capacity(state.active_children.len());
    for mut c in std::mem::take(&mut state.active_children) {
        if c.expires_tick <= tick {
            let mut destroy_batch = Vec::with_capacity(3);
            if let Some(mine) = c.mine {
                // The replacement or five-second tail ends at 040B
                // without a second cancellation of the trap's markers.
                let delivery = c.delivery();
                if mine.deplete(&c, tick, state, frames, &mut destroy_batch) {
                    c.stage = field::Stage::Dead;
                    c.expires_tick = tick + TICK_HZ / 10;
                    keep_children.push(c);
                } else {
                    state.retired_children.push(c.actor_id);
                    destroy_batch.push(packets::destroy_entity(c.actor_id));
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            let end =
                ChildPresentation::for_template(c.template).end(solo_rise, c.wait_target.is_some());
            // The arena replaces its warning. A caster displaced or killed
            // before the ring forms leaves nothing to replace it.
            if end == End::Silent
                && world.active_combat_children().any(|arena| {
                    arena.template == CombatChildTemplate::ArdanArena
                        && u32::from(wire_id(arena.owner)) == c.owner.wire
                })
            {
                state.retired_children.push(c.actor_id);
                continue;
            }
            if c.template == CombatChildTemplate::ArdanArena {
                let delivery = c.delivery();
                if ring::expire(state, &mut c, tick, &mut destroy_batch) {
                    keep_children.push(c);
                } else {
                    state.retired_children.push(c.actor_id);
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
                } else {
                    state.retired_children.push(c.actor_id);
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            if let End::Corpse(delay) = end {
                let delivery = c.delivery();
                match c.stage {
                    field::Stage::Live | field::Stage::Supernova => {
                        field::end(c.actor_id, state, &mut destroy_batch, c.stage);
                        c.stage = field::Stage::Dead;
                        c.simulation_id = None;
                        c.expires_tick = tick + delay;
                        keep_children.push(c);
                    }
                    field::Stage::Dead => {
                        state.retired_children.push(c.actor_id);
                        field::remove(c.actor_id, &mut destroy_batch);
                    }
                }
                frames.impact_and_cleanup.push((delivery, destroy_batch));
                continue;
            }
            if end == End::CancelBoth
                && let Some((_, inst)) = c.primary_buff
                && let Some(m) = packets::end_buff(c.actor_id, inst, false)
            {
                destroy_batch.push(m);
            }
            if matches!(end, End::CancelBoth | End::CancelSecondary)
                && let Some((_, inst)) = c.secondary_buff
                && let Some(m) = packets::end_buff(c.actor_id, inst, false)
            {
                destroy_batch.push(m);
            }
            if let Some(inst) = c.sigil_recast {
                destroy_batch.extend(packets::end_buff(c.owner.wire, inst, false));
            }
            state.retired_children.push(c.actor_id);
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
    expire_children(world, state, frames);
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
    if state.queue == Some(KnownQueue::CasualAral) {
        red_mist::finish_tick(world, state);
        state.alpha_blasts.clear();
    } else {
        collect_rona_whirlwinds(world, state, &mut per_source_cleanup);
    }
    arc_recursion::tick(world, state, &mut per_source_cleanup);

    // 5. Recast window expirations.
    let mut keep_recasts = Vec::with_capacity(state.recasts.len());
    for rec in state.recasts.drain(..) {
        if rec.expires_tick <= tick {
            let batch = per_source_cleanup.entry(rec.caster_id).or_default();
            batch.extend(rec.clear_message(tick));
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
            sync_dual_form_override(batch, state, e.id, e.type_id, form);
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
                    state.gwen_boomstick.insert(e.id, inst);
                    state.append_boomstick_snapshot(e.id, true, batch);
                }
                (false, Some(inst)) => {
                    state.gwen_boomstick.remove(&e.id);
                    let batch = per_source_cleanup.entry(e.id).or_default();
                    if let Some(m) = packets::end_buff(actor_wire, inst, false) {
                        batch.push(m);
                    }
                    EmpoweredAaOverride::boomstick(actor_wire).emit_clear(batch);
                }
                _ => {}
            }
        }
        if let Some(profile) = hero_wire_profile(e.type_id) {
            for slot in ALL_SLOTS {
                if sends_charge_updates(world, e, slot, profile.slot(data_slot(slot), 0))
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
        Event::Combat(CombatEvent::BuffApplied { buff, .. }) => {
            buff_stats::strike_grant(&buff)
                || matches!(
                    buff.kind,
                    SimBuffKind::Stun
                    // ARAL sends 259 with 044C before the barrier. The
                    // client clears it on expiry and on death.
                    | SimBuffKind::HealingFlask
                    | SimBuffKind::RingoTwirlingSilver
                    | SimBuffKind::GwenBuckshotSlow
                    | SimBuffKind::AlphaCoreOverload
                    | SimBuffKind::AlphaCoreOverloadCost
                    | SimBuffKind::VoxResonance
                    | SimBuffKind::MagnusArcaneMark
                    | SimBuffKind::SawSpinUp
                    | SimBuffKind::TravelSpeed
                )
        }
        Event::Combat(CombatEvent::AbilityOverrideChanged {
            source,
            slot: AbilitySlot::B,
            ..
        }) if hero(source) == Some(Hero::Varya) => true,
        Event::HeroAbility(
            HeroAbilityEvent::AlphaDash { .. }
            | HeroAbilityEvent::AlphaCoreChargeStarted { .. }
            | HeroAbilityEvent::AlphaSelfDestruct { .. }
            | HeroAbilityEvent::VaryaDash { .. }
            | HeroAbilityEvent::VaryaStrikeHit { .. }
            | HeroAbilityEvent::VaryaSpearHit { .. },
        ) => true,
        _ => false,
    }
}

/// Shared reactions that require the complete impact stream. Build only
/// once, whether there are zero, one or several live observers.
pub(crate) struct AralFrame<'a> {
    plan: &'a contacts::Plan<'a>,
    pub(crate) contacts: lance::Contacts,
    abilities: AbilityTickFrames,
}

impl<'a> AralFrame<'a> {
    pub(crate) fn new(
        room: &mut Room,
        plan: &'a contacts::Plan<'a>,
        abilities: AbilityTickFrames,
    ) -> Self {
        Self {
            plan,
            contacts: lance::Contacts::collect(&mut room.ability_wire, plan.events()),
            abilities,
        }
    }

    pub(crate) fn interruptions(&self) -> &Interruptions {
        &self.abilities.interruptions
    }
}

pub(crate) fn prepare_aral<'a>(
    room: &mut Room,
    plan: &'a contacts::Plan<'a>,
    seats: &[crate::replication::SeatTickFrame],
) -> AralFrame<'a> {
    let events = plan.events();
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
        // A new swing advertises its own ID while extending the first
        // stance. Keep that original wire handle alive for late viewers.
        if let Event::Combat(CombatEvent::Attack { source, .. }) = *event
            && let Some(stance) = room.ability_wire.lance_strafing.get(&source)
        {
            room.wire_buff_instances.extend_expiry(
                wire_id(source).into(),
                stance.instance,
                stance.end,
            );
        }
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
    AralFrame::new(room, plan, frames)
}

#[cfg(test)]
pub(crate) fn collect_aral(
    room: &mut Room,
    events: &[Event],
    seats: &mut [crate::replication::SeatTickFrame],
) {
    let plan = contacts::Plan::prepare(room, events);
    let frame = prepare_aral(room, &plan, seats);
    route_aral(room, frame, seats);
}

pub(crate) fn route_aral(
    room: &mut Room,
    frame: AralFrame<'_>,
    seats: &mut [crate::replication::SeatTickFrame],
) -> Interruptions {
    let AralFrame {
        plan,
        contacts,
        mut abilities,
    } = frame;
    let interruptions = std::mem::take(&mut abilities.interruptions);
    room.route_ability_projections(abilities, &[], Some(plan), seats);
    let events = plan.events();
    for (i, seat) in seats.iter_mut().enumerate() {
        let Some(view) = room.scene_views.get(i) else {
            continue;
        };
        let Some(actor) = room.world.entities.get(i) else {
            continue;
        };
        let visible = |id| view.knows(id) && room.visible[usize::from(actor.team)].contains(&id);
        stealth::retain_witnessed_cancels(view, room.world.tick, seat);
        // Death removes the source from ARAL sight before VisibleTo routes
        // its cleanup. The owner still gets that batch directly.
        for event in events {
            if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *event
                && id != actor.id
                && let Some(sent) = view.mirror.get(id)
            {
                if sent.gwen_boomstick.is_some() {
                    // ActorDeath removes the ready buff but leaves the attack
                    // slots installed on clients that witnessed the grant.
                    EmpoweredAaOverride::boomstick(u32::from(wire_id(id)))
                        .emit_clear(&mut seat.phase5_cleanup_clock);
                }
                if sent.malene_dark_form.is_some() || sent.malene_attack.is_some() {
                    room.ability_wire.reconcile_malene(
                        id,
                        sent,
                        room.world.tick,
                        &mut seat.phase5_cleanup_clock,
                    );
                }
            }
        }
        contacts.place(
            Some(&mut seat.phase2_movement),
            &mut seat.phase4_impacts_health,
            visible,
        );
        lance::place_guards(
            &room.world,
            events,
            &mut seat.phase4_impacts_health,
            visible,
        );
        ardan_vanguard::place(
            &room.world,
            &room.ability_wire,
            events,
            &mut seat.phase4_impacts_health,
            view,
            Some(actor.team),
            visible,
        );
        ylva::place_fangs(
            events,
            Some(&mut seat.phase3_cast_launch),
            &mut seat.phase4_impacts_health,
        );
        ylva::place_mines(
            &room.ability_wire,
            &mut seat.phase4_impacts_health,
            view,
            Some(actor.team),
            visible,
        );
        lorelai::place_snaps(&room.ability_wire, view, &mut seat.phase4_impacts_health);
        lorelai::place_waterwall(
            &room.world,
            events,
            &mut seat.phase4_impacts_health,
            visible,
        );
    }
    varya::arc::settle(&room.ability_wire, room.world.tick, seats);
    interruptions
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
    state.restored_energy = restored_energy(events);
    let mut frames = AbilityTickFrames::default();
    treant::controls(world, state, events, &mut frames);
    inara::collect(world, state, views, deliveries, &mut frames);
    // Index current contacts before projecting the shared movement status.
    // The same-tick generic Slow otherwise leaks alongside 577 and 658.
    field::contacts(world, state, events, scope, &mut frames);
    lorelai::power(world, state, events, &mut frames);
    bloodsong::collect(world, state, events, &mut frames);
    shimmer_strike::collect(world, state, events, seats, views, scope, &mut frames);
    frames = collect_event_frames(
        world, state, seats, views, events, scope, deliveries, frames,
    );
    dash_projectile::collect(world, state, events, views, seats, scope, &mut frames);
    if scope == ProjectileScope::Aral {
        lance::strafing(world, state, events, views, deliveries, &mut frames);
    }
    chakram::collect(world, state, events, &mut frames);
    baptiste::advance(world, state, &mut frames);
    skye_volley::advance(world, state, &mut frames);
    varya::advance_storm(world, state, &mut frames);
    field::launch(world, state, views, seats, scope, &mut frames);
    ylva::attacks(world, events, state, &mut frames);
    skye::collect(world, state, views, events, scope, &mut frames);
    if scope == ProjectileScope::FullMap && world.is_5v5_enabled() || scope == ProjectileScope::Aral
    {
        reveal::collect(world, state, views, deliveries, &mut frames);
    }
    if scope == ProjectileScope::Aral {
        for (source, batch) in arc_recursion::land(world, state) {
            frames.impact_and_cleanup.push((
                TargetedDelivery::VisibleTo {
                    source,
                    target: None,
                },
                batch,
            ));
        }
    }
    scout_devices::collect(world, state, views, events, &mut frames);
    sync_combat_children(world, events, state, seats, views, &mut frames);
    ylva::detonations(world.tick, state, events);
    collect_housekeeping(world, state, seats, &mut frames);
    treant::collect(world, state, views, &mut frames);
    for (&(target, _), active) in &mut state.sim_buffs {
        if let Some(renewal) = active.flush_due(target, world.tick) {
            frames.impact_and_cleanup.push(renewal);
        }
    }
    state.restored_energy.clear();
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
    // Dead minions leave the world before their buff removals are encoded.
    let dead_actors: BTreeSet<u32> = events
        .iter()
        .filter_map(|event| match event {
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => Some(*id),
            _ => None,
        })
        .collect();
    let is_dead = |actor| {
        dead_actors.contains(&actor)
            || world
                .entities
                .gameplay_index(actor)
                .is_some_and(|i| !world.entities.lifecycle(i).alive || world.entities.hp(i) <= 0.)
    };
    let mut sim_spawned_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut cast_released_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut churnwalker_cast_slots: BTreeSet<(u32, DataAbilitySlot)> = BTreeSet::new();
    let mut impact_slows: BTreeSet<_> = state.movement_instances(world.tick).collect();
    let mut grace_slam_pfx_emitted: BTreeSet<u32> = BTreeSet::new();
    let mut varya_dashes = BTreeMap::new();
    state.lyra_slows.retain(|slow| slow.expires > world.tick);
    state.skedaddle.retain(|_, speed| speed.until > world.tick);
    state
        .chakram_stamina
        .retain(|_, pause| pause.until > world.tick);
    state.alpha_scans.retain(|_, scan| scan.active(world.tick));
    varya::expire(state, world.tick);
    state.vanguard_hits.retain(|hit| hit.until > world.tick);
    vox::expire(state, world.tick);
    state.magnus_marks.retain(|m| m.until > world.tick);
    state.karas.retain(world);
    let mut vox_volleys = BTreeSet::new();
    let mut fang_recoveries = BTreeMap::new();
    let mut feint_recoveries = BTreeMap::new();
    let mut combat_roll_resets = Vec::new();
    let mut cast_projectiles = BTreeMap::new();
    let mut shroudstep_cooldowns = BTreeMap::new();

    // Pre-scan which `(source, slot)` emitted authoritative `ProjectileSpawned` or Churnwalker
    // cast releases this tick so legacy `Cast` never double-fires and Churnwalker A/B/C chain
    // events stay independent of intra-tick event order.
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
            Event::HeroAbility(HeroAbilityEvent::EffectCooldownStarted {
                source,
                slot: AbilitySlot::A,
                seconds,
            }) => {
                // The timer belongs between the two Crystal Path cancels,
                // or after the death row if the client drops the buffs.
                shroudstep_cooldowns.insert(source, idris::cooldown(source, seconds));
            }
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
            Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted { source, cost, .. })
                if scope != ProjectileScope::Aral && cost > 0.0 =>
            {
                state
                    .cast_payments
                    .insert((source, DataAbilitySlot::A), cost);
            }
            Event::HeroAbility(HeroAbilityEvent::VoxPulse { ref slowed, .. }) => {
                impact_slows.extend(slowed.iter().copied());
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
            _ => {}
        }
    }

    // A semantic instance can change owner without changing its slot. If
    // its cancellation is queued for phase four, a later grant on that
    // same slot must follow it even if its normal phase would be earlier.
    let mut retired_after_impact = BTreeSet::new();
    let mut removed_slots = BTreeSet::new();
    for (ev_idx, event) in events.iter().enumerate() {
        // ARAL 01 #6306..6326. Only divert charge cleanup *after* the
        // effective stun. A shot already fired in this tick keeps its own
        // release order, and blocked or downgraded stuns cannot claim it.
        if scope == ProjectileScope::Aral
            && let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = *event
            && buff.kind == SimBuffKind::Stun
            && world.entities.gameplay_index(buff.target).is_some_and(|i| {
                matches!(
                    EntityTemplate::from_raw(world.entities[i].type_id),
                    Some(EntityTemplate::Ylva | EntityTemplate::Amael)
                )
            })
        {
            frames.interruptions.open(buff);
        }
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
            Event::HeroAbility(HeroAbilityEvent::AlphaScan { source, seconds }) => {
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    vec![alpha::scan(state, source, world.tick, seconds)],
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
                source,
                health_cost,
            }) => {
                frames.alpha_charge_starts.push(source);
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    alpha::charge_start(state, source, health_cost),
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::VanguardHit {
                source, instance, ..
            }) => {
                state.vanguard_hits.push(ardan_vanguard::Hit {
                    source,
                    instance,
                    until: world.tick + TICK_HZ,
                });
            }
            Event::HeroAbility(HeroAbilityEvent::RebootStarted {
                actor, instance, ..
            }) => {
                let is_alpha = world.entities.gameplay_index(actor).is_some_and(|i| {
                    let e = &world.entities[i];
                    e.kind == Kind::Hero && e.type_id == EntityTemplate::Alpha.as_raw()
                });
                if is_alpha
                    && let Some(mut batch) =
                        crate::abilities::legacy::reboot::start_messages(actor, instance)
                {
                    if scope == ProjectileScope::Aral {
                        alpha::end_overload(state, actor, &mut batch);
                    }
                    let prior_hits = events[..ev_idx]
                        .iter()
                        .filter(|ev| {
                            matches!(
                                ev,
                                Event::Combat(CombatEvent::Damage {
                                    target,
                                    amount,
                                    presentation,
                                    ..
                                }) if *target == actor
                                    && presentation
                                        .map_or(*amount, |d| world.impact_damage(d, *amount))
                                        > 0.0
                            )
                        })
                        .count();
                    frames
                        .reboot_start_prior_hits
                        .insert(u32::from(wire_id(actor)), prior_hits);
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source: actor,
                            target: None,
                        },
                        batch,
                    ));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::RebootRecovered {
                actor,
                instance,
                cooldown_seconds,
                hp,
            }) => {
                let is_alpha = world.entities.gameplay_index(actor).is_some_and(|i| {
                    let e = &world.entities[i];
                    e.kind == Kind::Hero && e.type_id == EntityTemplate::Alpha.as_raw()
                });
                if is_alpha
                    && let Some(batch) = crate::abilities::legacy::reboot::recovery_messages(
                        actor,
                        instance,
                        cooldown_seconds,
                        hp,
                    )
                {
                    let prior_impacts = events[..ev_idx]
                        .iter()
                        .filter(|ev| {
                            matches!(
                                ev,
                                Event::Combat(CombatEvent::Damage {
                                    target,
                                    amount,
                                    presentation,
                                    ..
                                }) if *target == actor
                                    && presentation
                                        .map_or(*amount, |d| world.impact_damage(d, *amount))
                                        > 0.0
                            ) || matches!(
                                ev,
                                Event::Combat(CombatEvent::Heal {
                                    target,
                                    amount,
                                    ..
                                }) if *target == actor && *amount > 0.0
                            )
                        })
                        .count();
                    frames
                        .reboot_recovery_prior_impacts
                        .insert(u32::from(wire_id(actor)), prior_impacts);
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
                if let Some(key) = slot_cooldown_key(world, source, slot) {
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![packets::modify_cooldown(
                            u32::from(wire_id(source)),
                            key,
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
            Event::HeroAbility(
                ref e @ (HeroAbilityEvent::VoxPulse { .. }
                | HeroAbilityEvent::VoxResonance {
                    trigger: halcyon_sim::VoxResonanceTrigger::Pulse,
                    ..
                }),
            ) => {
                vox::collect(state, world.tick, e, &mut frames);
            }
            Event::HeroAbility(HeroAbilityEvent::VoxDash {
                source,
                point,
                has_target,
            }) => {
                let coordinates = state
                    .primary_aim
                    .remove(&source)
                    .unwrap_or_else(|| surface_point(world, point));
                let action = if has_target {
                    SonicZoomAction::DashWithTarget
                } else {
                    SonicZoomAction::Dash
                };
                let mut batch = vec![Message::ability_point_used(
                    u32::from(wire_id(source)),
                    coordinates,
                    action as u8,
                )];
                if scope == ProjectileScope::Aral {
                    vox::dash(events, state, source, &mut batch);
                }
                frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    batch,
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::GauntletContact {
                source,
                target,
                stun,
                immunity,
            }) if scope != ProjectileScope::Aral => {
                let batch = field::wall_contact(state, world.tick, source, target, stun, immunity);
                frames.impact_and_cleanup.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: Some(target),
                    },
                    batch,
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::CelesteSupernova { source, position }) => {
                celeste::detonate(world, state, views, source, position, &mut frames);
            }
            Event::HeroAbility(HeroAbilityEvent::LanceCombatRollReset { source }) => {
                combat_roll_resets.push(source);
            }
            Event::HeroAbility(HeroAbilityEvent::CelesteHeliogenesisRecovery {
                source,
                seconds,
            }) => {
                frames.impact_and_cleanup.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    vec![buff_stats::recovery(wire_id(source).into(), seconds)],
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaStormStarted { source, cost }) => {
                let before = frames.cast_and_launch.len();
                varya::storm(world, state, source, cost, &mut frames);
                if scope == ProjectileScope::Aral && cost > 0.0 {
                    for (delivery, _) in &mut frames.cast_and_launch[before..] {
                        if *delivery
                            == (TargetedDelivery::VisibleTo {
                                source,
                                target: None,
                            })
                        {
                            *delivery = TargetedDelivery::AllDeclared { actor: source };
                        }
                    }
                }
            }
            Event::HeroAbility(HeroAbilityEvent::EffectCooldownStarted {
                source,
                slot: AbilitySlot::C,
                seconds,
            }) => {
                varya::finish_storm(world, source, seconds, &mut frames);
            }
            Event::HeroAbility(
                HeroAbilityEvent::VaryaStrikeHit { .. }
                | HeroAbilityEvent::VaryaArcHit { .. }
                | HeroAbilityEvent::VaryaBasicHit { .. }
                | HeroAbilityEvent::VaryaBeamRefresh { .. }
                | HeroAbilityEvent::VaryaFallenPrimary { .. }
                | HeroAbilityEvent::VaryaSpearHit { .. }
                | HeroAbilityEvent::VaryaSpeed { .. },
            )
            | Event::Combat(CombatEvent::Damage {
                effect: halcyon_sim::ImpactEffect::VaryaSpearHop { .. },
                ..
            })
            | Event::Combat(CombatEvent::BuffApplied {
                buff:
                    halcyon_sim::ActiveSimBuff {
                        kind:
                            SimBuffKind::VaryaChainBeamPrimary | SimBuffKind::VaryaChainBeamSecondary,
                        ..
                    },
                ..
            }) => {
                varya::collect(world, state, views, scope, event, deliveries, &mut frames);
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaDash {
                source,
                point,
                phase,
                ..
            }) => {
                let pending = world
                    .entities
                    .gameplay_index(source)
                    .and_then(|i| seats.get(i))
                    .and_then(|seat| seat.native_abilities.catalog_cast.as_ref())
                    .filter(|p| p.matches(source, AbilitySlot::B, CastTarget::Point(point)));
                let mut batch = varya_dash_messages(world, source, point, phase, pending);
                let payment = state.take_payment(source, AbilitySlot::B);
                let paid = payment.is_some();
                if let Some(payment) = payment {
                    batch.insert(0, payment);
                }
                arc_recursion::dash(world, state, source, phase, &mut batch);
                frames.cast_and_launch.push((
                    aral_paid_cast_delivery(scope, world, source, None, paid),
                    batch,
                ));
            }
            Event::Combat(CombatEvent::CastStarted {
                source,
                slot,
                selector_override,
                target,
                aim_height,
                energy_spent,
                ..
            }) => {
                if let Some(cost) = energy_spent {
                    let key = (source, data_slot(slot));
                    if world.is_5v5_enabled() || world.is_aral_lane() {
                        state.cast_payments.insert(key, cost);
                    } else {
                        state.blitz_paid_casts.insert(key);
                    }
                }
                if varya_dashes.contains_key(&(source, data_slot(slot))) {
                    continue;
                }
                if let Some(actor) = world.entities.iter_views().find(|e| e.id == source) {
                    if (slot == AbilitySlot::C && actor.type_id == EntityTemplate::Varya.as_raw())
                        || plays_on_release(actor.type_id, slot, target)
                    {
                        continue;
                    }
                    let pending = if selector_override.is_none() {
                        seats
                            .iter()
                            .enumerate()
                            .find(|(i, _)| world.entities.get(*i).is_some_and(|e| e.id == source))
                            .and_then(|(_, seat)| {
                                seat.native_abilities
                                    .catalog_cast
                                    .as_ref()
                                    .filter(|p| p.matches(source, slot, target))
                                    .map(|p| p.reply.clone())
                            })
                    } else {
                        None
                    };
                    let msg = pending.or_else(|| {
                        let selector = selector_override.or_else(|| {
                            state.automated_selector(world, source, actor.type_id, slot)
                        });
                        catalog::resolved_cast_message(
                            world,
                            source,
                            actor.type_id,
                            slot,
                            selector,
                            target,
                            aim_height,
                        )
                    });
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
                                Some(
                                    EntityTemplate::Vox
                                        | EntityTemplate::Baptiste
                                        | EntityTemplate::Baron
                                ),
                                AbilitySlot::A
                            ) | (Some(EntityTemplate::Gwen), AbilitySlot::C)
                        ) && msg.is(crate::Opcode::PlayPointAbility)
                            && let Ok(play) =
                                halcyon_protocol::PlayPointAbilityBody::read_body(&msg.body)
                        {
                            state.primary_aim.insert(source, play.coordinates);
                        }
                        let followup = point_sub_ability(world, source, actor.type_id, slot, &msg);
                        let hero = EntityTemplate::from_raw(actor.type_id);
                        let reveal = hero.is_some_and(|h| cast_start_reveals(h, &msg))
                            || (matches!(
                                hero,
                                Some(EntityTemplate::Ardan | EntityTemplate::Baron)
                            ) && slot == AbilitySlot::A
                                && world.is_5v5_enabled());
                        let mut batch = vec![msg];
                        if reveal {
                            field::reveal(source, state, &mut batch);
                        }
                        // Bad Mojo's release can follow one frame later. The
                        // position and 61 always accompany 0416 (ARAL 06).
                        if slot == AbilitySlot::A
                            && actor.type_id == EntityTemplate::Baptiste.as_raw()
                        {
                            baptiste::cast(source, actor.position(), state, &mut batch);
                        }
                        if let Some(child) = followup {
                            let reveal = hero.is_some_and(|h| cast_start_reveals(h, &child));
                            let spear = if hero == Some(EntityTemplate::Varya)
                                && slot == AbilitySlot::A
                            {
                                halcyon_protocol::PlayPointAbilityBody::read_body(&child.body).ok()
                            } else {
                                None
                            };
                            batch.push(child);
                            if reveal {
                                field::reveal(source, state, &mut batch);
                            }
                            if let Some(play) = spear {
                                varya::begin_spear(state, source, world.tick, play, &mut batch);
                            }
                        }
                        let payment = state.take_payment(source, slot);
                        let paid = payment.is_some();
                        if let Some(payment) = payment {
                            batch.insert(0, payment);
                        }
                        frames.cast_and_launch.push((
                            aral_paid_cast_delivery(scope, world, source, target_id, paid),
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
                // The contact plan owns the launch and stop as a pair.
                if def_override.and_then(point_flights::recipe).is_some() {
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
                    && (scope != ProjectileScope::Aral || vox::first_shot(events, source))
                    && vox_volleys.insert((source, target))
                {
                    let mut batch = vec![Message::ability_target_used(
                        u32::from(wire_id(source)),
                        u32::from(wire_id(target)),
                        SonicZoomAction::Volley as u8,
                    )];
                    if scope == ProjectileScope::Aral {
                        field::reveal(source, state, &mut batch);
                    }
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: Some(target),
                        },
                        batch,
                    ));
                }
                let returning = matches!(
                    slot_spec.and_then(|spec| spec.projectile).map(|p| p.kind),
                    Some(ProjectileKind::Directed {
                        returning: true,
                        ..
                    })
                );
                let fallback =
                    slot_spec.map_or(fnv1a_32_const("CenterBody"), |spec| spec.muzzle_hash());
                let Some(mut policy) = projectile::Policy::resolve(
                    scope,
                    def_override,
                    operand,
                    origin_actor,
                    kind,
                    fallback,
                    returning,
                ) else {
                    continue;
                };
                if world.halcyon_fold_state().is_some() {
                    policy.fold_wind(def_override);
                }
                // The contact plan already emitted this flight at its event,
                // using each recipient's own slots and a single projectile ID.
                if policy.placement == Placement::AfterContact {
                    continue;
                }
                let strike = (def_override == Some(ProjectileDefinition::SkyeSuriStrike))
                    .then(|| skye::strike_projectile(state, source));
                let primary_muzzle = strike.as_ref().map_or(policy.muzzle, |shot| shot.0);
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
                            speed: policy.tracked_parameter(),
                        },
                    ),
                    ProjectileLaunchKind::Point {
                        destination,
                        radius,
                    } => (
                        actor.position(),
                        PendingProjectilePayload::Point {
                            height: if operand == BARON_A_PROJ_DEF {
                                state
                                    .primary_aim
                                    .remove(&source)
                                    .map_or(packets::GROUND_Y, |aim| aim[1])
                            } else {
                                packets::GROUND_Y
                            },
                            destination,
                            param: strike
                                .as_ref()
                                .map_or_else(|| wire_point_param(operand, radius), |s| s.1),
                        },
                    ),
                    ProjectileLaunchKind::SolarStorm {
                        origin, direction, ..
                    } => (
                        origin,
                        PendingProjectilePayload::Oriented {
                            origin,
                            height: crate::replication::messages::movement_point(world, origin)[1],
                            facing: direction,
                            direction,
                        },
                    ),
                    ProjectileLaunchKind::Directed {
                        origin,
                        direction,
                        speed,
                        ..
                    } => {
                        let start = crate::replication::messages::movement_point(world, origin);
                        let oriented = |facing| PendingProjectilePayload::Oriented {
                            origin,
                            height: start[1],
                            facing,
                            direction,
                        };
                        use projectile::Direction;
                        let payload = match policy.facing {
                            Direction::Aim => {
                                oriented(field::projectile_facing(state, source, start, direction))
                            }
                            Direction::Heading => oriented(direction),
                            Direction::Motion => {
                                oriented(world.actor_motion_direction(source).unwrap_or(direction))
                            }
                            Direction::Barrage => {
                                skye::begin_barrage(world, state, &mut frames, source, direction);
                                oriented(direction)
                            }
                            Direction::Shockwave => {
                                let Some(wave) = vox::shockwave(state, source) else {
                                    continue;
                                };
                                wave
                            }
                            Direction::Directed => PendingProjectilePayload::Directed {
                                origin,
                                direction,
                                speed_override: wire_speed_override_for_directed(operand, speed),
                            },
                        };
                        (origin, payload)
                    }
                };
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
                if policy.cue == projectile::Cue::Dust
                    && let Some(extension) = karas::extension(state, source, world.tick)
                {
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![extension],
                    ));
                }
                if let Some((_, _, Some(dash))) = strike {
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![dash],
                    ));
                }
                if policy.cue == projectile::Cue::Reveal {
                    let actor = u32::from(wire_id(source));
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        vec![packets::grant_effect(
                            actor,
                            actor,
                            state.alloc_buff(),
                            BuffDefinition::Revealed,
                            3.,
                            None,
                        )],
                    ));
                }
                state.track_projectile(
                    projectile,
                    source,
                    policy.finish,
                    proj_id,
                    origin,
                    audience,
                );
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
                energy_spent,
            }) => {
                let dslot = data_slot(slot);
                if cast_released_slots.insert((source, dslot)) {
                    if world.is_5v5_enabled()
                        && let Some(cost) = energy_spent.filter(|&cost| cost > 0.0)
                    {
                        state.cast_payments.insert((source, dslot), cost);
                    }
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
            Event::Combat(CombatEvent::WindupRemoved { source, slot }) => {
                collect_cancel_cleanup(world, state, source, slot, &mut frames);
            }
            Event::Combat(CombatEvent::CastCancelled { source, slot }) => {
                let started = state.cast_started.get(&(source, data_slot(slot))).copied();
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
                collect_cancel_cleanup(world, state, source, slot, &mut frames);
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
                        attribute: None,
                        baron_slow_amount: None,
                        initial_seconds: seconds,
                        timer: buff_clock::Timer::new(world.tick, seconds, seconds),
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
                        attribute: None,
                        baron_slow_amount: Some(amount),
                        initial_seconds: seconds,
                        timer: buff_clock::Timer::new(world.tick, seconds, seconds),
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
            Event::HeroAbility(HeroAbilityEvent::YlvaFangRecovery {
                source,
                attack_speed,
                seconds,
                ..
            }) if scope == ProjectileScope::Aral => {
                let attribute = buff_stats::Attribute::attack_speed(attack_speed);
                fang_recoveries.insert(source, (attribute, seconds));
            }
            // 8454884c #7172..75. The impact flash belongs to the victim
            // just marked, the speed and shared attack timer to the caster.
            Event::HeroAbility(HeroAbilityEvent::AttackRecoveryOnGrant {
                source,
                grant: SimBuffKind::MoveSpeedBoost,
                seconds,
            }) if scope == ProjectileScope::Aral => {
                feint_recoveries.insert(source, seconds);
                let contact = match events[..ev_idx].last() {
                    Some(Event::Combat(CombatEvent::BuffApplied { buff, .. }))
                        if buff.kind == SimBuffKind::BlackfeatherHeartthrob
                            && buff.source == source =>
                    {
                        Some((buff.target, buff.stacks))
                    }
                    Some(Event::Combat(CombatEvent::BuffUpdated {
                        target, instance, ..
                    })) => state
                        .sim_buffs
                        .get(&(*target, *instance))
                        .filter(|b| {
                            b.definition == BuffDefinition::BlackfeatherHeartThrob
                                && b.source_wire == u32::from(wire_id(source))
                        })
                        .map(|b| (*target, b.last_sent_stacks)),
                    _ => None,
                };
                if let Some((target, stacks)) = contact {
                    let flash = packets::feint_impact(
                        wire_id(target).into(),
                        wire_id(source).into(),
                        state.alloc_buff(),
                        stacks,
                    );
                    frames.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: Some(target),
                        },
                        vec![flash],
                    ));
                }
            }
            Event::Combat(CombatEvent::BuffApplied { buff, .. }) => {
                if buff.kind == SimBuffKind::ArdanVanguardSlow
                    && world.entities.gameplay_index(buff.target).is_none()
                {
                    // Stationary scout devices have no movement to restore.
                    continue;
                }
                if buff.kind == SimBuffKind::LorelaiInPool
                    && state.water_sources.contains_key(&buff.source)
                {
                    continue;
                }
                // Each Barrage impact emits its own 608. The simulation slot
                // retains the remaining slow for a mid-barrage reconnect.
                if buff.kind == SimBuffKind::SkyeBarrageSlow
                    || impact_slows.contains(&(buff.target, buff.instance))
                {
                    continue;
                }
                // The semantic status snapshot includes the visibility window
                // of an attack. The live release already emits its own 61
                // (and optional 66). Keep the snapshot for a later rejoin.
                if buff.kind == SimBuffKind::Revealed
                    && buff.source == buff.target
                    && (world
                        .entities
                        .gameplay_index(buff.target)
                        .is_some_and(|index| world.attack_revealed_this_tick(index))
                        || reveal::native_sight(world, events, buff.target))
                {
                    continue;
                }
                // Skye's 602 owns a paired indicator and two caster markers.
                if buff.kind == SimBuffKind::SkyeTargetLock {
                    continue;
                }
                // Spawn-stage and recall handlers own their respective instances.
                // Keep original event indices across all projectors.
                // Recall channel buffs (`def=25` + `def=26`) are emitted atomically alongside
                // `0x0415(withdraw_selector)` and `0x03FB` by Track 2 on `LifecycleEvent::RecallStarted`.
                if matches!(
                    buff.kind,
                    SimBuffKind::RecallChannel
                        | SimBuffKind::SpawnStageMatchStartSpeedBoost
                        | SimBuffKind::SpawnStageRechargeAndSpeed
                ) {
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
                let mut buff = buff;
                let Some(def) = resolve_sim_buff_for_actor(world, &mut buff) else {
                    continue;
                };
                let source = buff.source;
                let target_wire = u32::from(wire_id(buff.target));
                let source_wire = u32::from(wire_id(source));
                let timing = if scope == ProjectileScope::Aral {
                    buff_clock::GrantAt::aral(buff)
                } else {
                    buff_clock::GrantAt::Status
                };
                // A silent retirement followed by a new application can still
                // name a live client grant (rounded duration, or an intervening
                // slow with no wire effect). An explicit cancel already splits
                // the two generations in the room's instance table.
                let recycled = matches!(
                    buff.kind,
                    SimBuffKind::Slow
                        | SimBuffKind::Stun
                        | SimBuffKind::GraceHolyShield
                        | SimBuffKind::MoveSpeedBoost
                ) && removed_slots.remove(&(buff.target, buff.instance));
                // Resonance keeps the first grant's simulation handle. Each
                // later contact replaces the live mark rather than extending it.
                let replaces_mark = def == BuffDefinition::VoxResonance
                    && state.sim_buffs.contains_key(&(buff.target, buff.instance));
                let wire_instance = if buff.instance != 0
                    && !replaces_mark
                    && !recycled
                    && Reapply::for_definition(def) != Reapply::Replace
                {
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
                let grant = packets::buff_prefix(
                    target_wire,
                    source_wire,
                    wire_instance,
                    def,
                    initial_seconds,
                );
                if let Some((m, count)) = packets::initial_grant(
                    grant,
                    buff.stacks.max(1),
                    scope == ProjectileScope::Aral,
                ) {
                    let mut attribute = None;
                    if matches!(
                        def,
                        BuffDefinition::IdrisAEmpoweredAttackAvailable
                            | BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                    ) && buff.source == buff.target
                        && !world.idris_unlocked_paths(buff.target).0
                    {
                        idris::shroudstep(state, world.tick, buff.target, def, m, &mut batch);
                    } else if def != BuffDefinition::BaptisteBTetherTarget
                        && matches!(
                            timing,
                            buff_clock::GrantAt::Status | buff_clock::GrantAt::Pulse
                        )
                    {
                        // 939 has its own tether. Grants owned by a
                        // contact or shield still need the timer below.
                        batch.push(m);
                        if def == BuffDefinition::AmaelPowerPoseDamage {
                            batch.push(amael::power_delta(target_wire, true));
                        }
                    }
                    if let Some(stacks) = count
                        && let Some(stack_msg) =
                            packets::update_buff_stack(target_wire, wire_instance, stacks)
                    {
                        batch.push(stack_msg);
                    }
                    state.grant_attack_override(buff.target, wire_instance, def, &mut batch);
                    if def == BuffDefinition::BlackfeatherSpeedBoost
                        && let Some(seconds) = feint_recoveries.remove(&buff.target)
                    {
                        batch.push(buff_stats::recovery(target_wire, seconds));
                    }
                    if buff.kind == SimBuffKind::YlvaAdrenaline
                        && let Some((change, seconds)) = fang_recoveries.remove(&buff.target)
                    {
                        attribute = Some(change);
                        batch.push(change.apply(target_wire));
                        batch.push(buff_stats::recovery(target_wire, seconds));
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
                            attribute,
                            baron_slow_amount: None,
                            initial_seconds,
                            timer: buff_clock::Timer::new(
                                world.tick,
                                buff.remaining_seconds,
                                if follow_up {
                                    buff.remaining_seconds
                                } else {
                                    grant.duration()
                                },
                            ),
                            last_sent_stacks: buff.stacks.max(1),
                        },
                    );
                }
                // Mine contacts are presented by blast, including overlapping
                // roots. Keep the live instance for cleanse and reconnect.
                if def == BuffDefinition::YlvaMineRoot
                    || scope == ProjectileScope::Aral
                        && def == BuffDefinition::RingoHellfireBrewBurn
                {
                    continue;
                }
                // Official Grace empowered AA slam (`Effect_Grace_AA_Impact = 0x8a575b41`):
                // Grace's heroic perk `Retribution` slows nearby enemies on every 2nd basic attack
                // (her only kit slow); emit at most once per slam tick.
                if buff.kind == SimBuffKind::Slow
                    && source != buff.target
                    && world
                        .entities
                        .iter_views()
                        .any(|e| e.id == source && e.type_id == EntityTemplate::Grace.as_raw())
                    && grace_slam_pfx_emitted.insert(source)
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
                    if def == BuffDefinition::TreeEntImmobilize {
                        treant::announce(
                            world,
                            views,
                            &mut frames,
                            source,
                            treant::Cue::Root(buff.target),
                            batch,
                        );
                        continue;
                    }
                    // In c65272bb all 32 Dance of Leaves slows follow both
                    // damage components for their victim on the same tick.
                    let delivery = if timing == buff_clock::GrantAt::Pulse
                        || retired_after_impact.contains(&(buff.target, buff.instance))
                        || follow_up
                        || (scope == ProjectileScope::Aral
                            && def == BuffDefinition::BlackfeatherSpeedBoost)
                        || def == BuffDefinition::LanceImmobilize
                        || buff.kind == SimBuffKind::RingoAchillesSlow
                        // #5017..22: 578 follows the attack reward, but
                        // its natural timeout is still handled locally.
                        || def == BuffDefinition::RonaSecondHitAvailable
                        || packets::is_kit_mark(def)
                        || (world.is_5v5_enabled() && def == BuffDefinition::InaraASlow)
                    {
                        &mut frames.impact_and_cleanup
                    } else {
                        &mut frames.cast_and_launch
                    };
                    let audience = TargetedDelivery::VisibleTo {
                        source: buff.target,
                        target: (source != buff.target).then_some(source),
                    };
                    if def == BuffDefinition::SkaarfBurn {
                        skaarf::push_burn(&mut frames, audience, batch);
                    } else {
                        delivery.push((audience, batch));
                    }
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
                    skaarf::push_burn(&mut frames, pair.0, vec![pair.1]);
                    continue;
                }
                if state
                    .sim_buffs
                    .get(&(target, instance))
                    .is_some_and(|b| alpha::is_overload(b.definition))
                {
                    if scope == ProjectileScope::Aral {
                        continue;
                    }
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
                if let Some(active) = state.sim_buffs.get_mut(&(target, instance))
                    && let Some(update) = active.update(
                        target,
                        world.tick,
                        remaining_seconds,
                        stacks,
                        scope == ProjectileScope::Aral,
                    )
                {
                    frames.impact_and_cleanup.push(update);
                }
            }
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out,
            }) => {
                removed_slots.insert((target, instance));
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
                if scope == ProjectileScope::Aral
                    && state
                        .sim_buffs
                        .get(&(target, instance))
                        .is_some_and(|b| alpha::is_overload(b.definition))
                    && matches!(
                        world.alpha_reboot_timer(target),
                        Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                    )
                {
                    // The reboot presentation owns both cancellations and
                    // the attack speed reversal after 042F and 043E/683.
                    continue;
                }
                if let Some(active) = state.sim_buffs.remove(&(target, instance)) {
                    if timed_out && active.definition == BuffDefinition::SkaarfBurn {
                        continue;
                    }
                    if active.definition == BuffDefinition::BaptisteBTetherTarget
                        && (timed_out || active.timer.elapsed(world.tick))
                    {
                        continue;
                    }
                    // Ordinary death at 99.435s clears both effects locally.
                    // Reboot at 53.826s leaves Alpha alive and sends both 0445s.
                    // Idris's attack window also ends without a 0445 on death.
                    let dead = is_dead(target);
                    if dead
                        && (alpha::is_overload(active.definition)
                            || idris::is_attack_window(active.definition)
                            || active.definition == BuffDefinition::GlaiveAfterburnKnockbackWindUp)
                    {
                        continue;
                    }
                    let cleared_by_death = dead && cleared_by_death(active.definition);
                    let mut batch = Vec::new();
                    let consumed_pair = active.definition
                        == BuffDefinition::IdrisRangedEmpoweredAttackAvailable
                        && state
                            .idris_shroudsteps
                            .get_mut(&target)
                            .is_some_and(|step| step.finish_attack(world, target, &mut batch));
                    if consumed_pair {
                        batch.extend(shroudstep_cooldowns.remove(&target));
                    }
                    if !cleared_by_death
                        && !active.ended_locally(world.tick)
                        && !(timed_out && active.expires_with_attribute())
                        && let Some(m) = packets::end_buff_for_def(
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
                                ) && active
                                    .timer
                                    .remaining(world.tick)
                                    .is_some_and(|s| s > 0.)),
                        )
                    {
                        // Cancelling a rebound handle only retires that handle.
                        // The original grant can still be live when a third
                        // source takes the slot (Rise 52f37ff4, 1509.20 s).
                        if active.wire_instance == instance {
                            removed_slots.remove(&(target, instance));
                        }
                        batch.push(m);
                    }
                    if !consumed_pair && idris::is_attack_window(active.definition) {
                        batch.extend(shroudstep_cooldowns.remove(&target));
                    }
                    if active.definition == BuffDefinition::AmaelPowerPoseDamage {
                        batch.push(amael::power_delta(active.target_wire, false));
                    } else if active.definition == BuffDefinition::AmaelPowerReady
                        && world.is_aral_lane()
                    {
                        state.amael_meters.remove(&target);
                        batch.insert(
                            0,
                            crate::modes::scene::hero_passives::meter_update(target, 0),
                        );
                    }
                    active.undo_attribute(&mut batch);
                    // Rona's second-hit window owns its AA replacements. ARAL-06
                    // cancels 578 on B2 (otherwise expires locally), with no 041B.
                    // Lance's 739 does the same: 39/39 in ff8a37e1 and b98d3255.
                    if let Some(ov) = state.aa_overrides.remove(&(target, active.wire_instance))
                        && ov.clear_on_end
                    {
                        ov.emit_clear(&mut batch);
                    }
                    if !batch.is_empty() {
                        if matches!(
                            active.definition,
                            BuffDefinition::YlvaAChargeControl
                                | BuffDefinition::YlvaACharging
                                | BuffDefinition::YlvaACharged
                                | BuffDefinition::AmaelAChargeControl
                                | BuffDefinition::AmaelACharging
                                | BuffDefinition::AmaelACharged
                        ) && let Some(interrupt) = frames.interruptions.active(target)
                        {
                            interrupt.extend(batch);
                            continue;
                        }
                        // 752 is reused when a second dash cancels the first
                        // pause. Cancel before applying its replacement.
                        let delivery = if matches!(
                            active.definition,
                            BuffDefinition::LanceStaminaPause
                                | BuffDefinition::AmaelAChargeControl
                                | BuffDefinition::AmaelACharging
                                | BuffDefinition::AmaelACharged
                        ) {
                            &mut frames.cast_and_launch
                        } else {
                            retired_after_impact.insert((target, instance));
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
                    let Some(idx) = world.entities.gameplay_index(source) else {
                        continue;
                    };
                    let hero = world.entities[idx].type_id;
                    let form = world.kit_form(source);
                    let Some(buttons) = catalog::RecastButtons::for_slot(hero, slot, form) else {
                        continue;
                    };
                    let override_selector = buttons.selector(stage);
                    if let Some(existing) = state
                        .recasts
                        .iter_mut()
                        .find(|r| r.caster_id == source && r.slot == slot)
                    {
                        existing.expires_tick = expires_tick;
                        if existing.override_selector != override_selector {
                            existing.override_selector = override_selector;
                            if let Some(message) = existing.open_message(world.tick) {
                                frames.cast_and_launch.push((
                                    TargetedDelivery::VisibleTo {
                                        source,
                                        target: None,
                                    },
                                    vec![message],
                                ));
                            }
                        }
                    } else if let Some(primary_selector) = catalog::primary_selector(hero, slot) {
                        let rank = world.entities.ability_ranks(idx)[sim_slot_idx(slot)];
                        let cd_seconds = effective_wire_cooldown(
                            world, source, hero, slot, form, rank, world.tick,
                        );
                        let ability_id = ability_id_for_hero_slot(hero, data_slot(slot), form);
                        let active = ActiveRecast {
                            signal: recast::Signal::select(ability_id, scope, state),
                            caster_id: source,
                            caster_wire,
                            slot,
                            primary_selector,
                            override_selector,
                            ability_id,
                            cd_seconds,
                            cd_on_recast: buttons.spec.cd_on_recast,
                            expires_tick,
                        };
                        if let Some(message) = active.open_message(world.tick) {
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
                } else if let Some(pos) = state
                    .recasts
                    .iter()
                    .position(|r| r.caster_id == source && r.slot == slot)
                {
                    let rec = state.recasts.remove(pos);
                    let mut batch = Vec::new();
                    let source_dead = is_dead(source);
                    if !(source_dead && rec.is_cleared_by_death()) {
                        batch.extend(rec.clear_message(world.tick));
                    }
                    let mut window = if slot == AbilitySlot::B {
                        state
                            .arc_recursions
                            .remove(&source)
                            .filter(|_| !source_dead)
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
                        if matches!(rec.ability_id, "Ability__Ylva__A" | "Ability__Amael__A")
                            && let Some(interrupt) = frames.interruptions.active(source)
                            && !interrupt.is_empty()
                        {
                            interrupt.extend(batch);
                            continue;
                        }
                        let delivery = if rec.closes_before_launch(world.tick) {
                            &mut frames.cast_and_launch
                        } else {
                            &mut frames.impact_and_cleanup
                        };
                        delivery.push((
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
                // ARAL sends both transitions through the contact plan.
                // Keep the override for reconnect and the next swing.
                if scope == ProjectileScope::Aral {
                    if attack_target.is_some() {
                        state.aa_overrides.remove(&(source, wire_instance));
                    } else {
                        state.aa_overrides.insert((source, wire_instance), ov);
                    }
                    continue;
                }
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
                if let Some((wire, active)) =
                    state.take_shared(projectile, source, projectile::EndAt::Cleanup)
                    && reason != ProjectileEnd::CancelledBeforeLaunch
                    && let Some(m) = active.finish.message(
                        world,
                        wire,
                        active.origin,
                        position,
                        target.is_some(),
                    )
                {
                    if active.finish == ProjectileFinish::CelesteTrail {
                        celeste::track_stop(&mut frames, events, projectile, wire);
                    }
                    active
                        .audience
                        .finish(seats, &mut frames, source, target, m);
                }
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                let mut batch = Vec::new();
                state.idris_shroudsteps.remove(&id);
                state.skedaddle.remove(&id);
                state.chakram_stamina.remove(&id);
                batch.extend(shroudstep_cooldowns.remove(&id));
                state.idris_swings.remove(&id);
                state.alpha_terminations.remove(&id);
                state.alpha_scans.remove(&id);
                state.vanguard_hits.retain(|hit| hit.source != id);
                state.arc_recursions.remove(&id);
                varya::clear_on_death(state, &mut frames, id);
                lyra::clear_on_death(state, id);
                // Contacts can be granted earlier in this same tick.
                state
                    .field_contacts
                    .retain(|contact| contact.target != id || contact.survives_death());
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
                        if !r.is_cleared_by_death() {
                            batch.extend(r.clear_message(world.tick));
                        }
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
                        if ov.clear_on_end {
                            ov.emit_clear(&mut batch);
                        }
                    }
                }
                if let Some(inst) = state.gwen_boomstick.remove(&id) {
                    let actor_wire = u32::from(wire_id(id));
                    if let Some(m) = packets::end_buff(actor_wire, inst, false) {
                        batch.push(m);
                    }
                    EmpoweredAaOverride::boomstick(actor_wire).emit_clear(&mut batch);
                }
                if state.last_form.get(&id).is_some_and(|&form| form != 0) {
                    sync_dual_form_override(
                        &mut batch,
                        state,
                        id,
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
                // ActorDeath clears the recast on Lyra, but her field keeps pulsing.
                for child in &mut state.active_children {
                    if child.owner_id == id && child.template == CombatChildTemplate::LyraSigil {
                        child.sigil_recast = None;
                    }
                }
                let dead_sim_buff_keys: Vec<(u32, u32)> = state
                    .sim_buffs
                    .keys()
                    .copied()
                    .filter(|(target, _)| *target == id)
                    .collect();
                for key in dead_sim_buff_keys {
                    if let Some(active) = state.sim_buffs.remove(&key) {
                        if !cleared_by_death(active.definition)
                            && !active.ended_locally(world.tick)
                            && let Some(m) =
                                packets::end_buff(active.target_wire, active.wire_instance, false)
                        {
                            batch.push(m);
                        }
                        if active.definition == BuffDefinition::AmaelPowerPoseDamage {
                            batch.push(amael::power_delta(active.target_wire, false));
                        }
                        active.undo_attribute(&mut batch);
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
                state.blitz_paid_casts.retain(|(caster, _)| *caster != id);
                state.cast_payments.retain(|(caster, _), cost| {
                    if *caster != id {
                        return true;
                    }
                    batch.push(super::legacy::energy::payment(id, *cost));
                    false
                });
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

    // The tick's status diff follows its ability events, and the recorded
    // resets follow every Impale root.
    for source in combat_roll_resets {
        frames.impact_and_cleanup.push((
            TargetedDelivery::VisibleTo {
                source,
                target: None,
            },
            vec![lance::combat_roll_reset(wire_id(source).into())],
        ));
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
        TargetedDelivery::PrivateSeat(seat_idx) | TargetedDelivery::PrivateImpact(seat_idx) => {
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
        TargetedDelivery::DeclaredObservers { source, target } => {
            room.project_observer_views(|view, _| {
                (view.knows(source) && view.knows(target)).then(|| batch.to_vec())
            });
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
    if frames.has_view_dependent_launches() {
        room.project_observer_scenes(|view| {
            let msgs = frames.project_observer_launches(view);
            (!msgs.is_empty()).then_some(msgs)
        });
    }
    for (delivery, batch) in &frames.impact_and_cleanup {
        deliver_targeted(room, *delivery, batch);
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
        room.project_observer_views(|view, _| {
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
        ) | (
            Some(EntityTemplate::Lorelai | EntityTemplate::Celeste),
            _,
            _
        ) | (Some(EntityTemplate::Idris), AbilitySlot::C, _)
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
pub(crate) fn on_cancel(room: &mut Room, caster_id: u32, slot: AbilitySlot) {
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
