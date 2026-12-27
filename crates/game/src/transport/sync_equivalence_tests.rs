//! Reconnect and observer equivalence oracle.
//!
//! Two rooms run the same seeded match. One keeps its first connection and the
//! other drops and rejoins the same seat, so private fields are comparable too.
//! Both sides are judged only by the packets they receive.
use super::{Delivery, Viewer, recording::keyframe};
use crate::host::manager::{Rooms, Shared};
use crate::modes::scene::{hero_passives, spawn_stage::periodic_instance};
use crate::protocol_invariants_tests::confirm_seeded_solo_room;
use crate::replication::{Batch, messages::wire_id};
use crate::{Message, Opcode, Room, RoomPhase};
use halcyon_data::{EntityTemplate, GameData};
use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    ActorBounceBody, ActorDeadBody, ActorFlagChange, ActorResource, ActorRespawnBody,
    AnnouncementBody, AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffExtras,
    BuffPrefix, CampVisibilityBody, CampVisibilityState, CancelAbilityBody,
    ClearAbilityOverrideBody, ClockSyncBody, ConfirmSceneOwnerBody, ConsumeItemBody, DeathBody,
    DecrementBuffStackBody, DestroyEntityBody, DowngradeAbilityBody, EndMatchBody, EntitySpawnBody,
    EquippedTalent, FaceDirBody, Fields, Flyout, ForcedMove, GrantAbilityBody, HeroDeathState,
    HeroSpawnBody, ImpactBody, InitCooldownBody, InvalidateTalentBody, ItemAction, ItemGrantBody,
    ItemStack, ItemStacks, LevelUpBody, MatchSettingsBody, MinimapSpawnPhase,
    ModifyAbilityChargesBody, ModifyBasicAttackTargetBody, ModifyBuffMaxStacksBody,
    ModifyCooldownBody, ModifyGameModeVarBody, ModifyVisibilityBody, MoveAndFaceBody, MoveToBody,
    NativeBuffFlags, OrbitAction, OverrideAbilityBody, PauseTutorialBody, PlayPointAbilityBody,
    PlayTargetAbilityBody, PlayerInfoBody, PlayerInfoPrefix, PositionBody, ProjectileAction,
    RecommendedBuildPath, ResourceChange, RespawnTimerBody, SendAggroStateBody, ServerMoveBody,
    SetMinimapSpawnPhaseBody, SetPlayerAsSpectatorBody, SetRecommendedBuildPathBody,
    SetSimulationSpeedBody, StaticActionLayout, StaticValue, StopActorBody, SurrenderPhase,
    TalentSelection, TeleportToBody, UnequipTalentBody, WorldClockBody, ZoneAction,
};
use halcyon_sim::{
    AbilitySlot, CainePerk, CastTarget, CombatEvent, Command, Kind, NativeItemStat, Position,
    TICK_HZ,
};
use halcyon_types::{MatchHost, Reservation};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, OnceLock},
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

const POSITION_XZ_EPSILON: f32 = 0.25;
const ELEVATION_Y_EPSILON: f32 = 0.05;
const RESOURCE_EPSILON: f32 = 1.0;
const SHIELD_EPSILON: f32 = 0.5;
/// Larger positive changes are heals, which a snapshot must include.
const REGENERATION_PULSE_LIMIT: f32 = 15.;
/// Zone auras such as the ARAL shop are renewed before this runs out. A rejoined
/// client gets them with the next renewal.
const BRIEF_SECONDS: f32 = 1.5;
const RESPAWN_APPROACH: u8 = 1;
const SURRENDER_TEAM_OFFSET: usize = 148;
const SURRENDER_PHASE_OFFSET: usize = SURRENDER_TEAM_OFFSET + 1;
const PAUSE_COOLDOWN_FLAG_OFFSET: usize = 8;
const PLAY_ABILITY_SELECTOR_OFFSET: usize = 20;
const MODIFY_ITEM_STACK_COUNT_OFFSET: usize = 8;
/// Kestrel A in `0x0416` and `0x0429`.
const GLIMMERSHOT_SELECTOR: u8 = 0;
/// `StatBlock.stat[29]` (`0x1d`) unspent skill points checked by `0x043A` (`0xc02fa4`)
/// and incremented by `0x0434` (`0xc56aa4`).
const ATTRIBUTE_SKILL_POINTS: u8 = 29;
const MAX_HERO_LEVEL: f32 = 12.;
const LOW_TWO_BITS_MASK: u8 = 0x03;
const LOCAL_TEAM_MASK: u8 = 0x0f;
/// Remaining durations are binary16, so expiry is known to about two ticks.
const EXPIRY_SLACK_TICKS: u64 = 2;
const FIRST_SEED: u64 = 0x5eed_0000;
const FIRST_HERO_ACTOR: u32 = 1500;
const DELIVERY_DEPTH: usize = 4096;
const RALLY_DISTANCE: f32 = 7.;
const RALLY_LIMIT_TICKS: u64 = 60 * TICK_HZ;
/// Live ticks replayed after a rejoin before the second comparison.
const SETTLE_TICKS: u64 = 5;

/// Every attack grants another short overlapping sight instance. A snapshot
/// keeps only the newest one, which gives the client the same vision.
const SIGHT_REFRESHES: [BuffDefinition; 4] = [
    BuffDefinition::Revealed,
    BuffDefinition::RevealToBestowersTeam,
    BuffDefinition::RevealToBestowersTeamTrueSight,
    BuffDefinition::GloballyVisible,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClientLifeState {
    Alive,
    /// Native state 3. `0x0430` enters it, and so does a dead `0x03F3`.
    Dying,
    /// Native state 4. Only `0x0431` enters it, and only from `Dying`.
    Dead,
}

impl ClientLifeState {
    fn is_alive(self) -> bool {
        self == Self::Alive
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveWireBuff {
    prefix: BuffPrefix,
    extras: Option<BuffExtras>,
    /// Compact handle actually sent to this seat. Allocators are room-local.
    wire_instance: u32,
    stacks: u32,
    /// `None` persists until a cancellation.
    expires: Option<u64>,
    /// A Core Charge renewal and its increment can arrive in separate deliveries.
    refreshed_at: Option<u64>,
    /// Limit from `0x0442 ModifyBuffMaxStacks`. `None` until that packet arrives.
    max_stacks: Option<u16>,
    /// Granted for at most `BRIEF_SECONDS`.
    brief: bool,
}

impl ActiveWireBuff {
    fn persistent_controller(&self) -> bool {
        // Only the opening tube grant is stored. The production helper
        // identifies it by an internal instance unavailable after rewriting.
        self.prefix.definition == BuffDefinition::BaronPerkAAlternateTubes.as_raw()
            || hero_passives::persists_through_death(self.prefix)
    }

    fn in_dead_checkpoint(&self, queue: KnownQueue) -> bool {
        if matches!(queue, KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold) {
            // A dead Blitz hero is masked. Even grants that survive death
            // on the live client cannot restore another caster's effects here.
            if self.prefix.source != self.prefix.target {
                return false;
            }
            if crate::abilities::hero_wire::idris::permanent_paths(self.prefix).is_some() {
                return false;
            }
            // These intrinsic counters are also restored from observed history
            // on masked declarations. Bloodsong is already independent of passives.
            if self.expires.is_none()
                && matches!(
                    BuffDefinition::from_raw(self.prefix.definition),
                    Some(
                        BuffDefinition::AmaelEmpowerMeter | BuffDefinition::BaptistePerkSoulStacks
                    )
                )
            {
                return true;
            }
        }
        !self.persistent_controller()
    }

    /// The client keeps a refreshed buff, and one that waits for its `0x0445`.
    fn outlasts_timeout(&self, tick: u64) -> bool {
        let refreshed = self.refreshed_at.is_some()
            && self
                .expires
                .is_some_and(|at| at > tick + EXPIRY_SLACK_TICKS);
        // Recall sets bit 9 of the runtime flags and waits for its `0x0445`.
        refreshed
            || BuffDefinition::from_raw(self.prefix.definition) == Some(BuffDefinition::Withdraw)
            || NativeBuffFlags::from_raw(self.prefix.definition)
                .is_some_and(|flags| !flags.client_expires_on_timeout())
    }

    fn survives_death(&self) -> bool {
        let prefix = self.prefix;
        let Some(flags) = NativeBuffFlags::from_raw(prefix.definition) else {
            // An unknown extension outside the native table needs an explicit end.
            return true;
        };
        // Controllers and timers observed across deaths in recording::keyframe
        // can outlive the ordinary native death cleanup.
        self.persistent_controller()
            || crate::abilities::hero_wire::idris::permanent_paths(prefix).is_some()
            || crate::replication::rise_map::survives_death(prefix)
            || (prefix.target == prefix.source
                && match BuffDefinition::from_raw(prefix.definition) {
                    Some(BuffDefinition::RebootCooldown) => self.expires.is_some(),
                    Some(BuffDefinition::GlaiveAbilityPerkBloodsong) => {
                        self.expires.is_none()
                            && prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
                    }
                    _ => false,
                })
            || flags.survives_death()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ComparedBuff {
    definition: u16,
    stacks: u32,
    instance: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Resources {
    hp: f32,
    energy: f32,
}

/// One native stat: base, flat, amplification, percentage of flat.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct StatLayers([f32; 4]);

impl StatLayers {
    const BASE: usize = 0;
    const AMPLIFICATION: usize = 2;

    fn maximum(self) -> f32 {
        let [base, flat, amplification, flat_percent] = self.0;
        (1. + amplification) * flat.mul_add(1. + flat_percent, base)
    }

    /// `0x041C`: a positive delta keeps the filled share of the pool. A loss or
    /// an absolute write only clamps the current value to the new maximum.
    fn modify(&mut self, current: &mut f32, change: AttributeChange) {
        let layer = usize::from(change.layer);
        let old_maximum = self.maximum();
        let [base, flat, amplification, _] = self.0;
        let Some(slot) = self.0.get_mut(layer) else {
            return;
        };
        if change.set_mode != 0 {
            *slot = change.value;
        } else {
            *slot += change.value;
            if change.value > 0. {
                let gained = if layer == Self::AMPLIFICATION {
                    (base + flat) * change.value
                } else {
                    (1. + amplification) * change.value
                };
                if *current > 0. && old_maximum > 0. {
                    *current += *current * (gained / old_maximum);
                }
                return;
            }
        }
        *current = current.min(self.maximum()).max(0.);
    }
}

/// Layers behind the health and energy maxima.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PoolLayers {
    health: StatLayers,
    energy: StatLayers,
}

impl PoolLayers {
    fn maximum(self) -> Resources {
        Resources {
            hp: self.health.maximum(),
            energy: self.energy.maximum(),
        }
    }
}

/// Per-level growth of a hero template, read from the client's own data.
fn hero_growth(template: u32) -> Resources {
    static TABLE: OnceLock<BTreeMap<u32, Resources>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let data = GameData::builtin();
        data.manifest
            .iter()
            .filter_map(|entry| {
                data.unit(entry.name.trim_matches('*')).map(|unit| {
                    let growth = Resources {
                        hp: unit.hp_per_level,
                        energy: unit.energy_per_level,
                    };
                    (u32::from(entry.entity_type_id), growth)
                })
            })
            .collect()
    });
    table.get(&template).copied().unwrap_or_default()
}

/// One `0x048A` cooldown slot.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WireCooldown {
    /// `None` once the slot is ready.
    ends_at: Option<u64>,
    /// Set when the slot is first created and kept by later records.
    max_duration: f32,
    /// Raw preset bytes. Which of them count charges is not decoded.
    flags: [u8; 6],
}

/// Active `0x0402 AutoActorBounce` vertical bounce component (`0xbfeeec` -> `0xc57dd0`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct WireBounce {
    height: f32,
    duration: f32,
    started_at: u64,
}

/// Anchor mode of `0x0406 AutoOrbit` (`0xc000a4` -> `0xc57e60`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum WireOrbitAnchor {
    Actor(u32),
    Point([f32; 3]),
}

/// Active `0x0406 AutoOrbit` component (`0x30a9680`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct WireOrbit {
    anchor: WireOrbitAnchor,
    parameters: [u32; 2],
    parameter: u32,
}

/// Active cast initiated by `0x0415 PlayTargetAbility` or `0x0416 PlayPointAbility` (`0xbfdd94`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WireActiveCast {
    selector: u8,
    target: Option<u32>,
    started_at: u64,
}

/// Active `0x0421 CreateZoneOfControl` entry (`0xc00e64`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WireZone {
    source: u32,
    anchor: Option<u32>,
    parameters: [u32; 3],
    flags: u8,
}

/// Active projectile registered by `0x040D` / `0x040E` / `0x040F` (`0xc02c18`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WireProjectile {
    source_slot: u8,
    caster_slot: u8,
    target_slot: Option<u8>,
    operand: u16,
}

#[derive(Clone, Debug)]
struct WireActorView {
    template: u32,
    /// Zero unless `hero` is set.
    team: u32,
    hero: bool,
    declared_at: u64,
    /// `[x, elevation, z]`
    position: [f32; 3],
    /// Tick of the last absolute position.
    fixed_at: u64,
    /// A forced move is in flight, so corrections still show its start.
    dashing: bool,
    /// No movement order followed the last absolute position.
    settled: bool,
    hp: f32,
    alt_hp: f32,
    max_alt_hp: f32,
    rebooting: bool,
    energy: f32,
    level: f32,
    /// `StatBlock.stat[29]` (`0x1d`) unspent ability upgrade points.
    skill_points: f32,
    /// Ordered ability slot indices from `HeroSpawnBody` (`[A, B, C]`).
    ability_slots: Vec<u32>,
    /// Current rank per wire ability operand (`HeroSpawnBody` + `0x043A GrantAbility`).
    ability_ranks: BTreeMap<u32, u32>,
    /// Active `0x0433 ActorRespawnTimer` / `HeroSpawnBody.respawn_seconds` expiry tick.
    respawn_ends_at: Option<u64>,
    /// Active `0x0402 AutoActorBounce` vertical displacement.
    bounce: Option<WireBounce>,
    /// Active `0x0406 AutoOrbit` attachment (`None` when not orbiting).
    orbit: Option<WireOrbit>,
    /// Active ability cast from `0x0415` / `0x0416`, cleared by `0x043C` or death/respawn.
    active_cast: Option<WireActiveCast>,
    /// Equipped ARAL/Blitz talent from `0x0481 EquipTalent`.
    equipped_talent: Option<(TalentSelection, u8)>,
    /// `0x0483 InvalidateTalent` switched the effect off. The talent stays equipped.
    talent_disabled: bool,
    /// Last direction from `0x0401 FaceDir` that the client applied. [`compare`] does
    /// not check it, because movement also turns an actor.
    facing: Option<[f32; 3]>,
    /// Current target actor from `0x048C SendAggroState`.
    aggro_target: Option<u32>,
    /// Attached parent actor from `0x0408 AttachToActor`.
    attached_to: Option<u32>,
    /// Cooldown keys paused by `0x0427 PauseCooldown`.
    paused_cooldowns: BTreeSet<u32>,
    /// Recommended build path from `0x0488 SetRecommendedBuildPath`.
    recommended_build_path: Option<RecommendedBuildPath>,
    /// Last sold item instance echoed by `0x044D SellItem`.
    last_sold_item: Option<u32>,
    /// Base, flat and percentage layers from 03F3 and subsequent 041C deltas.
    move_speed: [f32; 3],
    /// Regeneration stops at these maxima. Only a hero declaration has them.
    pools: Option<PoolLayers>,
    /// Last positive pulse. A snapshot is current, but regeneration is sent
    /// once per second, so either side can lead by one pulse.
    pulse: Resources,
    barrier: f32,
    fortified: f32,
    life: ClientLifeState,
    buffs: BTreeMap<u32, ActiveWireBuff>,
    ability_overrides: BTreeMap<u32, u32>,
    cooldowns: BTreeMap<u32, WireCooldown>,
    /// Available charges by ability slot. The hero declaration sets the first
    /// value of each.
    charges: BTreeMap<u32, u32>,
    /// Slots that `0x0429` has set. The declaration also marks an ability
    /// without charges as ready, and no later record updates that.
    counted_slots: BTreeSet<u32>,
    items: ItemStacks,
    /// Last `0x042B` state and masks for each visibility index.
    visibility: BTreeMap<u8, (u8, [u8; 2])>,
    gold: f32,
    /// Lifetime gold. The client also adds each positive gold delta here.
    earned_gold: f32,
}

impl WireActorView {
    fn full(&self) -> Option<Resources> {
        self.pools.map(PoolLayers::maximum)
    }

    fn running_cooldowns(&self, tick: u64) -> Vec<(u32, u64)> {
        self.cooldowns
            .iter()
            .filter_map(|(&key, slot)| Some((key, slot.ends_at?)))
            .filter(|&(_, at)| at > tick + EXPIRY_SLACK_TICKS)
            .collect()
    }

    /// Item template to total count. Twin rooms can number instances differently.
    fn inventory(&self) -> BTreeMap<u32, u32> {
        let mut counts = BTreeMap::new();
        for stack in self.items.values() {
            *counts.entry(stack.template).or_default() += stack.count;
        }
        counts
    }

    /// `0x0434`: raise both bases, add gained skill points (`0x1d`), and keep
    /// the filled share of each pool (`0xc56aa4`).
    fn level_up(&mut self, levels: u32) {
        let gained = (levels as f32).min(MAX_HERO_LEVEL - self.level).max(0.);
        self.level += gained;
        self.skill_points += gained;
        let growth = hero_growth(self.template);
        let Some(pools) = &mut self.pools else {
            return;
        };
        // ActorUndead repurposes the displayed HP for the reboot body.
        // LevelUp still grows the primary capacity used after recovery.
        for (layers, current, growth, resize_current) in [
            (&mut pools.health, &mut self.hp, growth.hp, !self.rebooting),
            (&mut pools.energy, &mut self.energy, growth.energy, true),
        ] {
            let old_maximum = layers.maximum();
            let share = if old_maximum > 0. {
                *current / old_maximum
            } else {
                1.
            };
            let amplification = layers.0[StatLayers::AMPLIFICATION];
            layers.0[StatLayers::BASE] += growth * gained;
            if resize_current {
                *current += growth * (1. + amplification) * share * gained;
            }
        }
    }

    /// Required hero level for the next rank of `operand` (`0xc5134c`).
    /// Standard ultimates (index 2 in `ability_slots`, `[def + 0x8d] != 0`): levels 6, 9, 12
    /// (max rank 3). Basic abilities and Malene's C (`ult_from_level_one`, `[def + 0x8d] == 0`):
    /// levels 1, 2, 4, 6, 8 (max rank 5).
    fn required_level_for_next_rank(&self, operand: u32) -> Option<u32> {
        let next_rank = self.ability_ranks.get(&operand).copied().unwrap_or(0) + 1;
        let is_ultimate = self.ability_slots.get(2) == Some(&operand)
            && self.template != u32::from(EntityTemplate::Malene.as_raw());
        if is_ultimate {
            match next_rank {
                1 => Some(6),
                2 => Some(9),
                3 => Some(12),
                _ => None,
            }
        } else {
            match next_rank {
                1 => Some(1),
                2 => Some(2),
                3 => Some(4),
                4 => Some(6),
                5 => Some(8),
                _ => None,
            }
        }
    }

    /// `0x043A GrantAbility` (`0xc02fa4`): requires `skill_points > 0` (`stat[29]`)
    /// and `level >= required_level_for_next_rank(operand)`. On success, increments
    /// the rank and decrements `skill_points` by 1.
    fn grant_ability(&mut self, operand: u32) -> bool {
        if self.skill_points <= 0. {
            return false;
        }
        let Some(required) = self.required_level_for_next_rank(operand) else {
            return false;
        };
        if self.level < required as f32 {
            return false;
        }
        *self.ability_ranks.entry(operand).or_default() += 1;
        self.skill_points = (self.skill_points - 1.).max(0.);
        true
    }

    /// Native `0x043B DowngradeAbility` (`0xc01370`): lowers a non-zero rank by one.
    /// The `stat[29]` refund is behind `IsServer()` (`0xbeab48`), so the client's skill
    /// points change only through a separate attribute packet.
    fn downgrade_ability(&mut self, slot: u32) {
        if let Some(rank) = self.ability_ranks.get_mut(&slot) {
            *rank = rank.saturating_sub(1);
        }
    }

    fn non_zero_ability_ranks(&self) -> BTreeMap<u32, u32> {
        self.ability_ranks
            .iter()
            .filter_map(|(&slot, &rank)| (rank > 0).then_some((slot, rank)))
            .collect()
    }

    /// Lance (ff8a37e1, b98d3255) and Rona (ARAL 06) lose these
    /// replacements with the buff, without a ClearAbilityOverride.
    fn client_owned_override_keys(definition: u16) -> Option<&'static [u32]> {
        match BuffDefinition::from_raw(definition) {
            Some(BuffDefinition::LanceEmpoweredAutoattackAvailable) => Some(&[8, 9, 10]),
            Some(BuffDefinition::RonaSecondHitAvailable) => Some(&[10, 11, 12]),
            _ => None,
        }
    }

    fn retain_buffs(&mut self, keep: impl Fn(&ActiveWireBuff) -> bool) {
        self.buffs.retain(|_, buff| {
            if keep(buff) {
                return true;
            }
            if BuffDefinition::from_raw(buff.prefix.definition) == Some(BuffDefinition::Rebooting) {
                self.rebooting = false;
                return false;
            }
            if let Some(keys) = Self::client_owned_override_keys(buff.prefix.definition) {
                for key in keys {
                    self.ability_overrides.remove(key);
                }
            }
            false
        });
    }

    /// Omit client-owned attack replacements whose owning timed buff is already
    /// within the same expiry-slack window ignored by [`Self::definitions`].
    fn comparable_ability_overrides(&self, tick: u64) -> BTreeMap<u32, u32> {
        let mut overrides = self.ability_overrides.clone();
        for buff in self.buffs.values() {
            let Some(keys) = Self::client_owned_override_keys(buff.prefix.definition) else {
                continue;
            };
            let expiring = buff
                .expires
                .is_some_and(|at| at <= tick + 2 * EXPIRY_SLACK_TICKS);
            if !expiring {
                continue;
            }
            let renewed = self.buffs.values().any(|other| {
                other.prefix.definition == buff.prefix.definition
                    && other
                        .expires
                        .is_none_or(|at| at > tick + 2 * EXPIRY_SLACK_TICKS)
            });
            if !renewed {
                for key in keys {
                    overrides.remove(key);
                }
            }
        }
        overrides
    }

    fn place(&mut self, position: [f32; 3], tick: u64) {
        self.position = position;
        self.fixed_at = tick;
        self.settled = true;
        self.dashing = false;
    }

    /// The client absorbs damage itself. In official Rise c65272bb, actor 1517
    /// holds 90 barrier at 49.21 s and 70.8 at the 50.04 s checkpoint with no
    /// `0x041D` between them.
    fn impact(&mut self, operand: f32) {
        if self.hp <= 0. {
            return;
        }
        let mut damage = -operand;
        if damage > 0. {
            let blocked = self.barrier.min(damage);
            self.barrier -= blocked;
            damage -= blocked;
            let fortified = self.fortified.min(self.hp).min(damage * 0.5);
            self.fortified -= fortified;
            damage -= fortified;
        }
        // Heals carry their full amount even when the bar cannot take it.
        let limit = if self.rebooting {
            self.max_alt_hp
        } else {
            self.full().map_or(f32::MAX, |full| full.hp)
        };
        self.hp = (self.hp - damage).min(limit).max(0.);
    }

    /// The client receives no separate `0x041D` for a changed maximum.
    fn attribute(&mut self, change: AttributeChange) {
        if self.hero
            && change.index == NativeItemStat::MoveSpeedFlat.wire_index()
            && let Some(layer) = self.move_speed.get_mut(usize::from(change.layer))
        {
            if change.set_mode == 0 {
                *layer += change.value;
            } else {
                *layer = change.value;
            }
        }
        let Some(pools) = &mut self.pools else {
            return;
        };
        if change.index == NativeItemStat::Health.wire_index() {
            pools.health.modify(&mut self.hp, change);
        } else if change.index == NativeItemStat::Energy.wire_index() {
            pools.energy.modify(&mut self.energy, change);
        }
    }

    /// Persistent instances must match one for one. A timed aura is renewed by
    /// overlapping instances, so only its presence and stacks are comparable.
    fn definitions(&self, tick: u64) -> BTreeSet<ComparedBuff> {
        self.buffs
            .iter()
            .filter_map(|(&instance, buff)| {
                let definition = buff.prefix.definition;
                // Either side may already have dropped a timed buff on its last ticks.
                if let Some(at) = buff.expires
                    && (buff.brief
                        || at <= tick + 2 * EXPIRY_SLACK_TICKS
                        || SIGHT_REFRESHES
                            .iter()
                            .any(|sight| sight.as_raw() == definition))
                {
                    return None;
                }
                Some(ComparedBuff {
                    definition,
                    stacks: buff.stacks,
                    instance: buff.expires.is_none().then_some(instance),
                })
            })
            .collect()
    }

    /// A snapshot advertises only remaining time. A short grant can satisfy
    /// a longer timed effect from the other stream without itself requiring one.
    fn has_brief_grant(&self, effect: &ComparedBuff) -> bool {
        effect.instance.is_none()
            && self.buffs.values().any(|buff| {
                buff.brief
                    && buff.prefix.definition == effect.definition
                    && buff.stacks == effect.stacks
            })
    }
}

/// Client state reconstructed from the wire alone.
#[derive(Clone, Default)]
struct WireClientModel {
    solo_rise: bool,
    actors: BTreeMap<u32, WireActorView>,
    slots: BTreeMap<u8, u32>,
    /// The hero this connection controls.
    owner: Option<u32>,
    /// Local team ID from `0x03E9 MatchSettings` (`team & 0x0f`), used by `0x042C`.
    local_team: Option<u8>,
    /// Global game mode variables mutated by `0x041F ModifyGameModeVar` (`0xc05074`).
    game_mode_vars: BTreeMap<u32, u32>,
    /// Active zones of control created by `0x0421` and removed by `0x0423`.
    zones: BTreeMap<u32, WireZone>,
    /// Active projectiles registered by `0x040D`..=`0x040F` and removed by `0x0410`.
    projectiles: BTreeMap<u32, WireProjectile>,
    /// Minimap camp visibility states updated by `0x042C CampVisibility` (`0x8844dc`).
    camp_visibility: BTreeMap<u32, CampVisibilityState>,
    /// Minimap objective spawn phases updated by `0x0478 SetMinimapSpawnPhase` (`0x8a5de8`).
    minimap_spawn_phases: BTreeMap<u32, (MinimapSpawnPhase, Option<u64>)>,
    /// Pause state set by `0x0475 PauseTutorial` (`0xc05f68`: non-zero pauses, 0 resumes).
    paused: bool,
    /// Last `0x045B DraftRosterRanked` snapshot received by the client.
    ranked_draft: Option<halcyon_protocol::draft::RankedDraftStatePacket>,
    /// Last `0x0000 ClockSync` offset seconds (`0x842840`).
    clock_sync: Option<f32>,
    /// Number of `0x0006 ServerHelloAck` frames accepted (`0x84273c`).
    server_hello_acks: u32,
    /// Last `0x0451 SyncWorldClock` elapsed seconds (`0x82b300`).
    world_clock: Option<f32>,
    /// Actors marked AFK (`0x03EA` `0xbec410`, cleared by `0x03EC` `0x82b05c`).
    afk_actors: BTreeSet<u32>,
    /// Actors marked deserter (`0x03EB` `0xbec4f0`, cleared by `0x03EC` `0x82b05c`).
    deserter_actors: BTreeSet<u32>,
    /// Actors confirmed as scene owners (`0x0471` `0xbec5d0`).
    scene_owners: BTreeSet<u32>,
    /// Decoded `0x03EE PlayerInfo` headers keyed by wire actor (`0x8298c8`).
    player_infos: BTreeMap<u32, PlayerInfoPrefix>,
    /// `0x03EF StartMatch`, `0x03F0 ShowMatchPrepSequence`, `0x03F1 EndMatch`,
    /// `0x0452 CrystalShattered`, `0x046C DraftTransitionToLoading`, `0x0470 SceneLoadedDismiss`.
    match_started: bool,
    match_prep_shown: bool,
    match_ended: Option<EndMatchBody>,
    crystal_shattered: bool,
    draft_loading: bool,
    scene_dismissed: bool,
    /// `0x0476 SetSimulationSpeed` (`0xc06e00`) and `0x0477 SetPlayerAsSpectator` (`0xc06eb8`).
    simulation_speed: Option<f32>,
    spectator_target: Option<(u32, u8)>,
    /// `0x0425 ModifyBasicAttackTarget` (`0x8843d0`).
    basic_attack_target: Option<u32>,
    /// Latest `(team, phase)` from `0x0473 TeamSurrenderStateChanged` (`0xc07a14`).
    surrender_board: Option<(u8, SurrenderPhase)>,
    /// `0x0435 MakeAnnouncement` (`0xc04674`), `0x0440 ShowFlyoutText` (`0xc071a8`),
    /// `0x0418 PlayVoiceOver`, and `0x0419 PlayPfxAtLocation` records received by this client.
    announcements: Vec<AnnouncementBody>,
    flyouts: Vec<Flyout>,
    voice_overs: Vec<(u32, u32)>,
    pfx_events: Vec<(u32, u32)>,
    /// Only this team is always visible. Each side can hold older facts about
    /// an enemy that the fog hides.
    fog: Option<u32>,
    /// Enemies out of sight right now. A rejoining ARAL client gets full bars
    /// for them on purpose, so their state is not comparable.
    hidden: BTreeSet<u32>,
    /// A live shield delta that would leave a negative balance.
    underflow: Option<(u32, Field, f32)>,
    /// Forced moves, respawns and shield grants seen so far.
    moments: u32,
}

/// A negative or unbounded duration waits for a cancellation.
fn expiry(seconds: f32, tick: u64) -> Option<u64> {
    (seconds.is_finite() && seconds >= 0.).then(|| tick + (seconds * TICK_HZ as f32).ceil() as u64)
}

fn caine_ammo_capacity(definition: u16) -> Option<u32> {
    let perk = match BuffDefinition::from_raw(definition)? {
        BuffDefinition::CaineAmmoPerk => CainePerk::Standard,
        BuffDefinition::CaineAmmoPerkTalent => CainePerk::DoubleBullets,
        _ => return None,
    };
    Some(u32::from(perk.capacity()))
}

impl WireClientModel {
    fn ingest(&mut self, batch: &[Message], tick: u64) {
        for message in batch {
            self.apply(message, tick);
        }
        for actor in self.actors.values_mut() {
            actor.retain_buffs(|buff| {
                buff.expires
                    .is_none_or(|at| at + EXPIRY_SLACK_TICKS >= tick)
            });
        }
    }

    /// Only replay deltas witnessed by the spectator and missing from the
    /// seat while the enemy was hidden. Later visible packets still have
    /// to account for every change, including clamping at full energy.
    fn track_fog_bars(
        &mut self,
        seat: &Self,
        delivered: &[Message],
        observed: &[Message],
        hidden: &BTreeSet<u32>,
        tick: u64,
    ) {
        if !self.actors.is_empty() {
            for message in delivered {
                self.apply_actor(message, tick);
            }
            self.actors
                .retain(|_, actor| actor.life == ClientLifeState::Alive);
        }
        for message in observed {
            let id = if message.is(Opcode::HealthImpact) {
                ImpactBody::read_body(&message.body).unwrap().target
            } else if let Some(change) = ResourceChange::read(message)
                && change.set_mode == 0
                && matches!(change.resource(), ActorResource::Hp | ActorResource::Energy)
            {
                change.actor
            } else {
                continue;
            };
            if hidden.contains(&id)
                && !delivered.contains(message)
                && let Some(actor) = seat.actors.get(&id)
                && actor.life == ClientLifeState::Alive
            {
                self.actors.entry(id).or_insert_with(|| actor.clone());
                self.apply_actor(message, tick);
            }
        }
    }

    /// Twin rooms can allocate different compact IDs. Compare the grant keys
    /// across rooms, and the actual wire handles across connections to one room.
    fn ingest_delivery(&mut self, batch: &[Message], wire: &[Message], tick: u64) {
        self.ingest(batch, tick);
        for (original, sent) in batch.iter().zip(wire) {
            if !matches!(
                original.known_opcode(),
                Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended)
            ) {
                continue;
            }
            if let (Ok(Fields::BuffApplication(grant)), Ok(Fields::BuffApplication(encoded))) =
                (original.fields(), sent.fields())
                && let Some(buff) = self.buff_mut(grant.prefix.target, grant.prefix.instance)
            {
                buff.wire_instance = encoded.prefix.instance;
            }
        }
    }

    fn assert_restored_handles(&self, previous: &Self) {
        for (&actor, view) in &self.actors {
            let Some(old) = previous.actors.get(&actor) else {
                continue;
            };
            for (&instance, buff) in &view.buffs {
                if let Some(prior) = old.buffs.get(&instance)
                    && prior.prefix.definition == buff.prefix.definition
                    && prior.expires.is_none()
                    && buff.expires.is_none()
                {
                    assert_eq!(
                        prior.wire_instance, buff.wire_instance,
                        "rejoined actor {actor} changed handle for {:?}",
                        buff.prefix
                    );
                }
            }
        }
    }

    fn unsettle(&mut self, slot: u8) {
        if let Some(actor) = self.slots.get(&slot).and_then(|id| self.actors.get_mut(id)) {
            actor.settled = false;
            actor.dashing = false;
        }
    }

    fn apply(&mut self, message: &Message, tick: u64) {
        let body = &message.body;
        if message.is(Opcode::HeroSpawn) {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(body).unwrap();
            self.slots.insert(spawn.slot, spawn.actor);
            // A second declaration does not replace the client's inventory.
            let items = self.actors.get(&spawn.actor).map_or_else(
                || spawn.inventory_stacks().unwrap(),
                |actor| actor.items.clone(),
            );
            let ability_count = (spawn.ability_count as usize).min(spawn.ability_slots.len());
            self.actors.insert(
                spawn.actor,
                WireActorView {
                    template: spawn.template,
                    team: spawn.team,
                    move_speed: [
                        spawn.move_speed,
                        spawn.move_speed_bonus,
                        spawn.move_speed_pct,
                    ],
                    hero: true,
                    declared_at: tick,
                    position: spawn.position,
                    fixed_at: tick,
                    settled: true,
                    dashing: false,
                    hp: spawn.hp,
                    alt_hp: spawn.alt_hp,
                    max_alt_hp: (spawn.max_alt_hp + spawn.max_alt_hp_bonus)
                        * (1. + spawn.max_alt_hp_pct),
                    rebooting: false,
                    energy: spawn.energy,
                    level: spawn.level,
                    skill_points: spawn.skill_points,
                    ability_slots: spawn.ability_slots[..ability_count].to_vec(),
                    ability_ranks: spawn
                        .ability_slots
                        .into_iter()
                        .zip(spawn.ability_levels)
                        .take(ability_count)
                        .collect(),
                    respawn_ends_at: expiry(spawn.respawn_seconds, tick).filter(|&at| at > tick),
                    bounce: None,
                    orbit: None,
                    active_cast: None,
                    equipped_talent: None,
                    talent_disabled: false,
                    facing: None,
                    aggro_target: None,
                    attached_to: None,
                    paused_cooldowns: BTreeSet::new(),
                    recommended_build_path: None,
                    last_sold_item: None,
                    pools: Some(PoolLayers {
                        health: StatLayers([
                            spawn.max_hp,
                            spawn.max_hp_bonus,
                            spawn.max_hp_pct,
                            0.,
                        ]),
                        energy: StatLayers([
                            spawn.max_energy,
                            spawn.max_energy_bonus,
                            spawn.max_energy_pct,
                            0.,
                        ]),
                    }),
                    pulse: Resources::default(),
                    barrier: spawn.barrier,
                    fortified: spawn.fortified_health,
                    life: match spawn.death_state {
                        HeroDeathState::Alive => ClientLifeState::Alive,
                        _ => ClientLifeState::Dying,
                    },
                    buffs: BTreeMap::new(),
                    ability_overrides: BTreeMap::new(),
                    cooldowns: BTreeMap::new(),
                    charges: spawn
                        .ability_slots
                        .into_iter()
                        .zip(spawn.ability_cooldown_flags.map(u32::from))
                        .take(ability_count)
                        .collect(),
                    counted_slots: BTreeSet::new(),
                    items,
                    visibility: BTreeMap::new(),
                    gold: 0.,
                    earned_gold: 0.,
                },
            );
        } else if message.is(Opcode::EntitySpawn) {
            let (spawn, _) = EntitySpawnBody::read_padded(body).unwrap();
            self.slots.insert(spawn.slot, spawn.actor);
            self.actors.insert(
                spawn.actor,
                WireActorView {
                    template: spawn.template,
                    team: 0,
                    hero: false,
                    move_speed: [0.; 3],
                    declared_at: tick,
                    position: spawn.position,
                    fixed_at: tick,
                    settled: true,
                    dashing: false,
                    hp: spawn.hp,
                    alt_hp: 0.,
                    max_alt_hp: 0.,
                    rebooting: false,
                    energy: 0.,
                    level: 0.,
                    skill_points: 0.,
                    ability_slots: Vec::new(),
                    ability_ranks: BTreeMap::new(),
                    respawn_ends_at: None,
                    bounce: None,
                    orbit: None,
                    active_cast: None,
                    equipped_talent: None,
                    talent_disabled: false,
                    facing: None,
                    aggro_target: None,
                    attached_to: None,
                    paused_cooldowns: BTreeSet::new(),
                    recommended_build_path: None,
                    last_sold_item: None,
                    pools: None,
                    pulse: Resources::default(),
                    barrier: 0.,
                    fortified: 0.,
                    life: ClientLifeState::Alive,
                    buffs: BTreeMap::new(),
                    ability_overrides: BTreeMap::new(),
                    cooldowns: BTreeMap::new(),
                    charges: BTreeMap::new(),
                    counted_slots: BTreeSet::new(),
                    items: ItemStacks::new(),
                    visibility: BTreeMap::new(),
                    gold: 0.,
                    earned_gold: 0.,
                },
            );
        } else if message.is(Opcode::MatchSettings) {
            if let Ok((settings, _)) = MatchSettingsBody::read_padded(body) {
                self.local_team = Some(settings.team & LOCAL_TEAM_MASK);
            }
        } else if message.is(Opcode::DestroyEntity) {
            let actor = DestroyEntityBody::read_body(body).unwrap().actor;
            self.actors.remove(&actor);
            self.slots.retain(|_, bound| *bound != actor);
            self.zones.retain(|_, zone| zone.anchor != Some(actor));
        } else if message.is(Opcode::ModifyGameModeVar) {
            let var = ModifyGameModeVarBody::read_exact_or_padded(body).unwrap();
            self.game_mode_vars.insert(var.key, var.value);
        } else if let Some(zone) = message.zone_action() {
            match zone {
                ZoneAction::Create {
                    id,
                    source,
                    anchor,
                    parameters,
                    flag,
                    ..
                } => {
                    let anchor_actor = (anchor != u32::MAX).then_some(anchor);
                    if anchor_actor.is_none_or(|target| self.actors.contains_key(&target)) {
                        self.zones.insert(
                            id,
                            WireZone {
                                source,
                                anchor: anchor_actor,
                                parameters,
                                flags: flag & LOW_TWO_BITS_MASK,
                            },
                        );
                    }
                }
                ZoneAction::Destroy { id, .. } => {
                    self.zones.remove(&id);
                }
                ZoneAction::Rectangle { .. } => {}
            }
        } else if let Some(opcode) = message.known_opcode()
            && let Some(action) = ProjectileAction::read_body(opcode, body)
        {
            match action {
                ProjectileAction::FireTracked(fire) => {
                    let [source_slot, caster_slot, target_slot] = fire.slots;
                    if self.slots.contains_key(&source_slot)
                        && self.slots.contains_key(&caster_slot)
                        && self.slots.contains_key(&target_slot)
                    {
                        self.projectiles.insert(
                            fire.projectile,
                            WireProjectile {
                                source_slot,
                                caster_slot,
                                target_slot: Some(target_slot),
                                operand: fire.operand,
                            },
                        );
                    }
                }
                ProjectileAction::FirePoint(fire) => {
                    let [source_slot, caster_slot] = fire.slots;
                    if self.slots.contains_key(&source_slot)
                        && self.slots.contains_key(&caster_slot)
                    {
                        self.projectiles.insert(
                            fire.projectile,
                            WireProjectile {
                                source_slot,
                                caster_slot,
                                target_slot: None,
                                operand: fire.operand,
                            },
                        );
                    }
                }
                ProjectileAction::FireDirected(fire) => {
                    let [source_slot, caster_slot] = fire.slots;
                    if self.slots.contains_key(&source_slot)
                        && self.slots.contains_key(&caster_slot)
                    {
                        self.projectiles.insert(
                            fire.projectile,
                            WireProjectile {
                                source_slot,
                                caster_slot,
                                target_slot: None,
                                operand: fire.operand,
                            },
                        );
                    }
                }
                ProjectileAction::Detonate { projectile, .. } => {
                    self.projectiles.remove(&projectile);
                }
            }
        } else if message.is(Opcode::CampVisibility) {
            let vis = CampVisibilityBody::read_body(body).unwrap();
            if self.local_team.is_none_or(|team| team == vis.index) {
                self.camp_visibility.insert(
                    vis.actor,
                    CampVisibilityState::from_wire(vis.state.raw() & LOW_TWO_BITS_MASK),
                );
            }
        } else if message.is(Opcode::SetMinimapSpawnPhase) {
            let update = SetMinimapSpawnPhaseBody::read_exact_or_padded(body).unwrap();
            let phase = MinimapSpawnPhase::from_wire(update.phase.raw() & LOW_TWO_BITS_MASK);
            let ends_at = (phase == MinimapSpawnPhase::Countdown)
                .then(|| expiry(update.duration_seconds, tick).filter(|&at| at > tick))
                .flatten();
            self.minimap_spawn_phases
                .insert(update.actor, (phase, ends_at));
        } else if message.is(Opcode::SendAggroState) {
            let aggro = SendAggroStateBody::read_exact_or_padded(body).unwrap();
            if let Some(&tower_id) = self.slots.get(&aggro.tower_slot) {
                let target = (aggro.target_slot != u8::MAX)
                    .then(|| self.slots.get(&aggro.target_slot).copied())
                    .flatten();
                if let Some(tower) = self.actors.get_mut(&tower_id) {
                    tower.aggro_target = target;
                }
            }
        } else if message.is(Opcode::PauseTutorial) {
            let pause = PauseTutorialBody::read_exact_or_padded(body).unwrap();
            self.paused = pause.state != 0;
        } else if message.is(Opcode::DraftRosterRanked) {
            let state = halcyon_protocol::draft::RankedDraftStatePacket::decode(body).unwrap();
            self.ranked_draft = Some(state);
        } else if message.is(Opcode::ClockSync) {
            if let Ok(sync) = ClockSyncBody::read_exact_or_padded(body) {
                self.clock_sync = Some(sync.seconds);
            }
        } else if message.is(Opcode::ServerHelloAck) {
            self.server_hello_acks += 1;
        } else if message.is(Opcode::SyncWorldClock) {
            if let Ok(clock) = WorldClockBody::read_exact_or_padded(body) {
                self.world_clock = Some(clock.seconds);
            }
        } else if let Some(flags) = message.actor_flags() {
            match flags.change {
                ActorFlagChange::Afk => {
                    self.afk_actors.insert(flags.actor);
                }
                ActorFlagChange::Deserter => {
                    self.deserter_actors.insert(flags.actor);
                }
                ActorFlagChange::Reconnected => {
                    self.afk_actors.remove(&flags.actor);
                    self.deserter_actors.remove(&flags.actor);
                }
            }
        } else if message.is(Opcode::ConfirmSceneOwner) {
            if let Ok(owner) = ConfirmSceneOwnerBody::read_prefix(body)
                && owner.flag != 0
            {
                self.scene_owners.insert(owner.actor);
            }
        } else if message.is(Opcode::PlayerInfo) {
            if let Ok(info) = PlayerInfoBody::read_body(body) {
                let prefix = match info {
                    PlayerInfoBody::Compact(p) | PlayerInfoBody::Full { info: p, .. } => p,
                };
                self.player_infos.insert(prefix.actor_id, prefix);
            }
        } else if message.is(Opcode::StartMatch) {
            self.match_started = true;
        } else if message.is(Opcode::ShowMatchPrepSequence) {
            self.match_prep_shown = true;
        } else if message.is(Opcode::EndMatch) {
            if let Ok(end) = EndMatchBody::read_exact_or_padded(body) {
                self.match_ended = Some(end);
            }
        } else if message.is(Opcode::CrystalShattered) {
            self.crystal_shattered = true;
        } else if message.is(Opcode::DraftTransitionToLoading) {
            self.draft_loading = true;
        } else if message.is(Opcode::SceneLoadedDismiss) {
            self.scene_dismissed = true;
        } else if message.is(Opcode::SetSimulationSpeed) {
            if let Ok(speed) = SetSimulationSpeedBody::read_exact_or_padded(body) {
                self.simulation_speed = Some(speed.speed);
            }
        } else if message.is(Opcode::SetPlayerAsSpectator) {
            if let Ok(spec) = SetPlayerAsSpectatorBody::read_exact_or_padded(body) {
                self.spectator_target = Some((spec.target, spec.mode));
            }
        } else if message.is(Opcode::ModifyBasicAttackTarget) {
            if let Ok(target) = ModifyBasicAttackTargetBody::read_exact_or_padded(body) {
                self.basic_attack_target = target.target;
            }
        } else if message.is(Opcode::TeamSurrenderStateChanged) {
            if body.len() > SURRENDER_PHASE_OFFSET {
                self.surrender_board = Some((
                    body[SURRENDER_TEAM_OFFSET],
                    SurrenderPhase::from_wire(body[SURRENDER_PHASE_OFFSET]),
                ));
            }
        } else if message.is(Opcode::MakeAnnouncement) {
            if let Ok(announcement) = AnnouncementBody::read_exact_or_padded(body) {
                self.announcements.push(announcement);
            }
        } else if let Some(flyout) = message.flyout() {
            self.flyouts.push(flyout);
        } else if message.is(Opcode::PlayVoiceOver) {
            if let Some(action) = StaticActionLayout::for_opcode(Opcode::PlayVoiceOver.raw())
                .and_then(|layout| layout.read(body))
            {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                if let (Some(actor), Some(line)) = (words.next(), words.next())
                    && self.actors.contains_key(&actor)
                {
                    self.voice_overs.push((actor, line));
                }
            }
        } else if let Some(pfx) = message.play_pfx_at_location() {
            self.pfx_events.push((pfx.actor, pfx.effect_key));
        } else if message.is(Opcode::MoveTo) {
            self.unsettle(MoveToBody::read_body(body).unwrap().selector);
        } else if message.is(Opcode::MoveToServerAuthoritative) {
            self.unsettle(ServerMoveBody::read_body(body).unwrap().selector);
        } else if matches!(
            message.known_opcode(),
            Some(Opcode::MoveToPredictive | Opcode::MoveToAuthoritative)
        ) {
            if let Some(&slot) = body.first() {
                self.unsettle(slot);
            }
        } else if matches!(
            message.known_opcode(),
            Some(Opcode::ResetMovement | Opcode::StopAuthoritative | Opcode::StopNavigating)
        ) {
            if let Some(&slot) = body.first()
                && let Some(actor) = self.slots.get(&slot).and_then(|id| self.actors.get_mut(id))
            {
                actor.settled = true;
                actor.dashing = false;
            }
        } else if matches!(
            message.known_opcode(),
            Some(Opcode::AutoMoveToActorResponse | Opcode::AutoMoveToLocation)
        ) {
            if let Some(&slot) = body.first()
                && let Some(actor) = self.slots.get(&slot).and_then(|id| self.actors.get_mut(id))
            {
                actor.settled = false;
                actor.dashing = true;
            }
        } else if message.is(Opcode::Teleport) {
            if let Some(&slot) = body.first()
                && let Some(action) = StaticActionLayout::for_opcode(Opcode::Teleport.raw())
                    .and_then(|layout| layout.read(body))
                && let Some(actor) = self.slots.get(&slot).and_then(|id| self.actors.get_mut(id))
            {
                let coords: Vec<f32> = action
                    .primitives()
                    .filter_map(|(_, v)| match v {
                        StaticValue::BeFloatBits(bits) => Some(f32::from_bits(bits)),
                        _ => None,
                    })
                    .collect();
                if coords.len() >= 3 {
                    actor.place([coords[0], coords[1], coords[2]], tick);
                }
            }
        } else {
            self.apply_actor(message, tick);
        }
    }

    /// Records addressed to one declared actor. Others are ignored by the client.
    fn apply_actor(&mut self, message: &Message, tick: u64) {
        let body = &message.body;
        if message.is(Opcode::MoveToCorrection) {
            let fix = PositionBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&fix.actor) {
                // The correction is planar and does not end the current order.
                // A forced move ignores it.
                if !actor.dashing {
                    actor.position = [fix.x, actor.position[1], fix.y];
                    actor.fixed_at = tick;
                }
            }
        } else if message.is(Opcode::StopActor) {
            let stop = StopActorBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&stop.actor)
                && actor.life.is_alive()
            {
                actor.place(stop.values, tick);
            }
        } else if message.is(Opcode::TeleportTo) {
            let teleport = TeleportToBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&teleport.actor) {
                let [x, y, z] = teleport.position;
                // Official respawn approaches have flag 1 and y=0 on raised
                // ground, so they do not carry an elevation.
                let height = if teleport.flag == RESPAWN_APPROACH {
                    actor.position[1]
                } else {
                    y
                };
                actor.place([x, height, z], tick);
            }
        } else if message.is(Opcode::MoveAndFace) {
            if let Some(actor) = self
                .actors
                .get_mut(&MoveAndFaceBody::read_body(body).unwrap().actor)
            {
                actor.settled = false;
            }
        } else if message.is(Opcode::AutoActorBounce) {
            let bounce = ActorBounceBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&bounce.actor) {
                // `0xbfeeec` -> `0xc57dd0` ignores `enabled`, stops active navigation (`0xca2cc4`),
                // and replaces any existing bounce component with `(height, duration)`.
                actor.settled = false;
                actor.dashing = false;
                actor.bounce = Some(WireBounce {
                    height: bounce.height,
                    duration: bounce.duration,
                    started_at: tick,
                });
            }
        } else if let Some(orbit) = message.orbit_action() {
            match orbit {
                OrbitAction::Start {
                    actor: actor_id,
                    unknown,
                    center,
                    parameter,
                    position,
                    ..
                } => {
                    let has_center = self.actors.contains_key(&center);
                    if let Some(actor) = self.actors.get_mut(&actor_id) {
                        // `0xc57e60` always calls `0xca2cc4` (stop movement), then returns
                        // early without replacing if an orbit component (`0x30a9680`) exists.
                        actor.settled = false;
                        actor.dashing = false;
                        if actor.orbit.is_none() {
                            let anchor = if has_center {
                                WireOrbitAnchor::Actor(center)
                            } else {
                                WireOrbitAnchor::Point([
                                    f32::from_bits(position.x_bits),
                                    f32::from_bits(position.y_bits),
                                    f32::from_bits(position.z_bits),
                                ])
                            };
                            actor.orbit = Some(WireOrbit {
                                anchor,
                                parameters: unknown,
                                parameter,
                            });
                        }
                    }
                }
                OrbitAction::Cancel {
                    actor: actor_id,
                    position,
                    ..
                } => {
                    if let Some(actor) = self.actors.get_mut(&actor_id)
                        && actor.orbit.is_some()
                    {
                        // `0xc00908` checks `is_orbiting` (`0xc57d58`) and returns early
                        // without snapping position when no orbit component is attached.
                        actor.orbit = None;
                        actor.place(
                            [
                                f32::from_bits(position.x_bits),
                                f32::from_bits(position.y_bits),
                                f32::from_bits(position.z_bits),
                            ],
                            tick,
                        );
                    }
                }
            }
        } else if message.is(Opcode::AutoMoveTo) {
            if let Some(actor) = self
                .actors
                .get_mut(&ForcedMove::read_body(body).unwrap().actor)
            {
                actor.settled = false;
                actor.dashing = true;
                self.moments += 1;
            }
        } else if let Some(change) = ResourceChange::read(message) {
            self.resource(change);
        } else if message.is(Opcode::HealthImpact) {
            let impact = ImpactBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&impact.target) {
                actor.impact(impact.operand);
            }
        } else if message.is(Opcode::ActorUndead) {
            let undead = halcyon_protocol::ActorUndeadBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&undead.actor)
                && actor.life.is_alive()
                && !actor.rebooting
                && actor.max_alt_hp > 0.
            {
                // A declaration can carry a damaged reboot body even when the
                // undead transition arrives in a later delivery. Legacy ARAL
                // declarations instead put that body in HP and leave slot 1 empty.
                if actor.alt_hp > 0. {
                    actor.hp = actor.alt_hp;
                } else if actor.declared_at != tick || actor.hp <= 0. {
                    actor.hp = actor.max_alt_hp;
                }
                actor.rebooting = true;
            }
        } else if message.is(Opcode::ActorDeath) {
            let victim = DeathBody::read_body(body).unwrap().victim;
            if let Some(actor) = self.actors.get_mut(&victim)
                && actor.life.is_alive()
            {
                actor.life = ClientLifeState::Dying;
                actor.alt_hp = actor.max_alt_hp;
                actor.rebooting = false;
                actor.active_cast = None;
                actor.orbit = None;
                actor.bounce = None;
                actor.retain_buffs(ActiveWireBuff::survives_death);
                (actor.hp, actor.barrier, actor.fortified) = (0., 0., 0.);
            }
        } else if message.is(Opcode::ActorDead) {
            let victim = ActorDeadBody::read_body(body).unwrap().actor;
            if let Some(actor) = self.actors.get_mut(&victim)
                && actor.life == ClientLifeState::Dying
            {
                actor.life = ClientLifeState::Dead;
            }
        } else if message.is(Opcode::ActorRespawn) {
            let respawn = ActorRespawnBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&respawn.actor) {
                actor.life = ClientLifeState::Alive;
                actor.respawn_ends_at = None;
                actor.active_cast = None;
                actor.orbit = None;
                actor.bounce = None;
                // The client refills both pools without an absolute 041D.
                if let Some(full) = actor.full() {
                    actor.hp = full.hp;
                    actor.energy = full.energy;
                }
                actor.place(respawn.position, tick);
                self.moments += 1;
            }
        } else if message.is(Opcode::ActorRespawnTimer) {
            let timer = RespawnTimerBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&timer.actor) {
                actor.respawn_ends_at = expiry(timer.seconds, tick).filter(|&at| at > tick);
            }
        } else if message.is(Opcode::GrantAbility) {
            let grant = GrantAbilityBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&grant.actor) {
                actor.grant_ability(grant.operand);
            }
        } else if message.is(Opcode::DowngradeAbility) {
            // The native handler dereferences its actor lookup unchecked, so an
            // undeclared actor would crash a stock client. The model ignores it.
            let downgrade = DowngradeAbilityBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&downgrade.actor) {
                actor.downgrade_ability(downgrade.ability_slot);
            }
        } else if message.is(Opcode::FaceDir) {
            // Native `0xc02954` returns early for `LifeState` 3 (dying) and 4 (dead).
            let face = FaceDirBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&face.actor)
                && actor.life.is_alive()
            {
                actor.facing = Some(face.direction);
            }
        } else if message.is(Opcode::CancelAbility) {
            let cancel = CancelAbilityBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&cancel.actor)
                && actor.life.is_alive()
            {
                // Native `0x82a5ec` -> `0xc00774` -> `0xc007b8` -> `0xc5a0ac` (and
                // `Vainglory.exe` `0x94a240` / `0x94ce50`): byte 8 is `cancel_shared`
                // (`w2` / `[esi+0x18]`), and byte 9 is `is_item` (`w3` / `[esi+0x19]`).
                let native_is_item = cancel.is_item != 0;
                let native_cancel_shared = cancel.cancel_shared != 0;
                if !native_is_item
                    && actor.active_cast.is_some_and(|cast| {
                        u32::from(cast.selector) == cancel.reference || native_cancel_shared
                    })
                {
                    actor.active_cast = None;
                }
            }
        } else if message.is(Opcode::EquipTalent) {
            let talent = EquippedTalent::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&talent.actor) {
                actor.equipped_talent = (talent.selection != TalentSelection::NoTalent)
                    .then_some((talent.selection, talent.level));
                actor.talent_disabled = false;
            }
        } else if message.is(Opcode::UnequipTalent) {
            // `0xc07ec4 -> 0xc7b938` clears the talent's handle, id and level. Buff
            // removal is server-only, so its buffs wait for their own cancellation.
            let unequip = UnequipTalentBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&unequip.actor) {
                actor.equipped_talent = None;
                actor.talent_disabled = false;
            }
        } else if message.is(Opcode::InvalidateTalent) {
            // `0xc019d0 -> 0xc7b9f0` only clears the effect's enabled byte.
            let invalidate = InvalidateTalentBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&invalidate.actor) {
                actor.talent_disabled = actor.equipped_talent.is_some();
            }
        } else if message.is(Opcode::LevelUp) {
            let level = LevelUpBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&level.actor) {
                actor.level_up(level.operand);
            }
        } else if message.is(Opcode::ModifyActorAttribute) {
            if let Some(change) = AttributeChange::read(message)
                && let Some(actor) = self.actors.get_mut(&change.actor)
            {
                if change.index == crate::replication::hero_progress::ATTRIBUTE_MAX_ALT_HP {
                    actor.max_alt_hp += change.value;
                    if !actor.rebooting {
                        actor.alt_hp = actor.max_alt_hp;
                    }
                } else if change.index == ATTRIBUTE_SKILL_POINTS {
                    actor.skill_points = if change.set_mode != 0 {
                        change.value.max(0.)
                    } else {
                        (actor.skill_points + change.value).max(0.)
                    };
                } else {
                    actor.attribute(change);
                }
            }
        } else if message.is(Opcode::InitCooldown) {
            let init = InitCooldownBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&init.owner) {
                actor
                    .cooldowns
                    .entry(init.key)
                    .or_insert(WireCooldown {
                        ends_at: None,
                        max_duration: init.config_value,
                        flags: init.flags,
                    })
                    .ends_at = expiry(init.value, tick).filter(|&at| at > tick);
            }
        } else if message.is(Opcode::ModifyCooldown) {
            let change = ModifyCooldownBody::read_exact_or_padded(body).unwrap();
            if change.value.is_finite()
                && let Some(actor) = self.actors.get_mut(&change.owner)
                && let Some(slot) = actor.cooldowns.get_mut(&change.key)
            {
                let next = if change.mode != 0 {
                    change.value
                } else {
                    let remaining = slot
                        .ends_at
                        .map_or(0., |at| at.saturating_sub(tick) as f32 / TICK_HZ as f32);
                    let sum = remaining + change.value;
                    if slot.max_duration > 0. {
                        sum.clamp(0., slot.max_duration)
                    } else {
                        sum.max(0.)
                    }
                };
                slot.ends_at = expiry(next, tick).filter(|&at| at > tick);
            }
        } else if message.is(Opcode::ModifyAbilityCharges) {
            let change = ModifyAbilityChargesBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&change.owner) {
                actor.counted_slots.insert(change.ability_slot);
                let charges = actor.charges.entry(change.ability_slot).or_default();
                *charges = if change.mode == 0 {
                    charges.saturating_add_signed(change.operand as i32)
                } else {
                    change.operand
                };
            }
        } else if message.is(Opcode::PlayTargetAbility) {
            let cast = PlayTargetAbilityBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&cast.actor)
                && actor.life.is_alive()
            {
                actor.active_cast = Some(WireActiveCast {
                    selector: cast.selector,
                    target: (cast.target != u32::MAX).then_some(cast.target),
                    started_at: tick,
                });
            }
        } else if message.is(Opcode::PlayPointAbility) {
            let cast = PlayPointAbilityBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&cast.actor)
                && actor.life.is_alive()
            {
                actor.active_cast = Some(WireActiveCast {
                    selector: cast.selector,
                    target: None,
                    started_at: tick,
                });
                // The client spends a Glimmershot arrow itself. CE 4.13.4 only
                // records the reload to a full quiver.
                if cast.selector == GLIMMERSHOT_SELECTOR
                    && actor.template == u32::from(EntityTemplate::Kestrel.as_raw())
                    && let Some(arrows) = actor.charges.get_mut(&u32::from(cast.selector))
                {
                    *arrows = arrows.saturating_sub(1);
                }
            }
        } else if message.is(Opcode::ModifyVisibility) {
            let change = ModifyVisibilityBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&change.actor) {
                actor
                    .visibility
                    .insert(change.index, (change.state, change.masks));
            }
        } else if message.is(Opcode::ItemGrant) {
            let grant = ItemGrantBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&grant.actor) {
                grant.apply_to(&mut actor.items);
            }
        } else if message.is(Opcode::ConsumeItem) {
            let consumed = ConsumeItemBody::read_exact_or_padded(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&consumed.actor) {
                consumed.apply_to(&mut actor.items);
            }
        } else if let Some((owner, instance)) = message.self_targeted_item() {
            if let Some(actor) = self.actors.get_mut(&owner) {
                ItemStack::consume_self_targeted(&mut actor.items, instance);
            }
        } else if message.is(Opcode::OverrideAbility) {
            let change = OverrideAbilityBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&change.actor) {
                actor
                    .ability_overrides
                    .insert(change.key, change.replacement);
            }
        } else if message.is(Opcode::ClearAbilityOverride) {
            let change = ClearAbilityOverrideBody::read_body(body).unwrap();
            if let Some(actor) = self.actors.get_mut(&change.actor) {
                actor.ability_overrides.remove(&change.key);
            }
        } else if message.is(Opcode::AttachToActor) {
            if let Some(action) = StaticActionLayout::for_opcode(Opcode::AttachToActor.raw())
                .and_then(|layout| layout.read(body))
                && let Some((_, StaticValue::Be32(target))) = action.primitives().next()
                && let Some(owner) = self.owner
                && let Some(actor) = self.actors.get_mut(&owner)
            {
                actor.attached_to = (target != u32::MAX).then_some(target);
            }
        } else if message.is(Opcode::PauseCooldown) {
            if let Some(action) = StaticActionLayout::for_opcode(Opcode::PauseCooldown.raw())
                .and_then(|layout| layout.read(body))
            {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                if let (Some(actor_id), Some(key)) = (words.next(), words.next())
                    && let Some(actor) = self.actors.get_mut(&actor_id)
                {
                    let paused = body.get(PAUSE_COOLDOWN_FLAG_OFFSET).copied().unwrap_or(1) != 0;
                    if paused {
                        actor.paused_cooldowns.insert(key);
                    } else {
                        actor.paused_cooldowns.remove(&key);
                    }
                }
            }
        } else if message.is(Opcode::PlayAbility) {
            if let Some(action) = StaticActionLayout::for_opcode(Opcode::PlayAbility.raw())
                .and_then(|layout| layout.read(body))
            {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                if let (Some(actor_id), Some(target)) = (words.next(), words.next())
                    && let Some(actor) = self.actors.get_mut(&actor_id)
                    && actor.life.is_alive()
                {
                    let selector = body.get(PLAY_ABILITY_SELECTOR_OFFSET).copied().unwrap_or(0);
                    actor.active_cast = Some(WireActiveCast {
                        selector,
                        target: (target != u32::MAX).then_some(target),
                        started_at: tick,
                    });
                }
            }
        } else if message.is(Opcode::ModifyItemStack) {
            if let Some(action) = StaticActionLayout::for_opcode(Opcode::ModifyItemStack.raw())
                .and_then(|layout| layout.read(body))
            {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                if let (Some(actor_id), Some(instance)) = (words.next(), words.next())
                    && let Some(actor) = self.actors.get_mut(&actor_id)
                    && let Some(stack) = actor.items.get_mut(&instance)
                    && let Some(&count) = body.get(MODIFY_ITEM_STACK_COUNT_OFFSET)
                {
                    stack.count = u32::from(count);
                }
            }
        } else if let Ok(Fields::Live(halcyon_protocol::LiveFields::Item(ItemAction::Sell {
            actor: actor_id,
            instance,
            ..
        }))) = message.fields()
        {
            if let Some(actor) = self.actors.get_mut(&actor_id) {
                actor.last_sold_item = Some(instance);
            }
        } else if message.is(Opcode::SetRecommendedBuildPath) {
            if let Ok(path) = SetRecommendedBuildPathBody::read_exact_or_padded(body)
                && let Some(actor) = self.actors.get_mut(&path.actor)
            {
                actor.recommended_build_path = Some(path.path);
            }
        } else {
            self.buff(message, tick);
        }
    }

    fn resource(&mut self, change: ResourceChange) {
        let Some(actor) = self.actors.get_mut(&change.actor) else {
            return;
        };
        let resource = change.resource();
        let delta = change.set_mode == 0;
        // A dead actor accepts absolute health and energy, but no deltas.
        let pool = matches!(resource, ActorResource::Hp | ActorResource::Energy);
        let empty = matches!(resource, ActorResource::Hp) && actor.hp <= 0.;
        if delta && (empty || pool && !actor.life.is_alive()) {
            return;
        }
        let full = actor.full().unwrap_or(Resources {
            hp: f32::MAX,
            energy: f32::MAX,
        });
        let mut ignored = 0.;
        let (value, limit, pulse, shield) = match resource {
            ActorResource::Hp => {
                if change.set_mode != 0 {
                    // Termination clears only the primary pool. Recovery sets it.
                    if actor.rebooting && change.value < 0. {
                        return;
                    }
                    if change.value > 0. {
                        actor.alt_hp = actor.max_alt_hp;
                        actor.rebooting = false;
                    }
                    actor.hp = change.value.max(0.);
                    return;
                }
                let cap = if actor.rebooting {
                    actor.max_alt_hp
                } else {
                    full.hp
                };
                (&mut actor.hp, cap, &mut actor.pulse.hp, None)
            }
            ActorResource::AlternateHp => (&mut actor.alt_hp, actor.max_alt_hp, &mut ignored, None),
            ActorResource::Energy => (
                &mut actor.energy,
                full.energy,
                &mut actor.pulse.energy,
                None,
            ),
            ActorResource::Barrier => (
                &mut actor.barrier,
                f32::MAX,
                &mut ignored,
                Some(Field::Barrier),
            ),
            ActorResource::FortifiedHealth => (
                &mut actor.fortified,
                f32::MAX,
                &mut ignored,
                Some(Field::Fortified),
            ),
            ActorResource::SpendableGold => {
                if delta {
                    actor.gold = (actor.gold + change.value).max(0.);
                    actor.earned_gold += change.value.max(0.);
                } else {
                    actor.gold = change.value.max(0.);
                }
                return;
            }
            _ => return,
        };
        if delta {
            *value = (*value + change.value).min(limit);
            if (0. ..=REGENERATION_PULSE_LIMIT).contains(&change.value) {
                *pulse = change.value;
            }
        } else {
            *value = change.value.min(limit);
        }
        if let Some(field) = shield {
            if *value < -SHIELD_EPSILON {
                self.underflow.get_or_insert((change.actor, field, *value));
            }
            self.moments += u32::from(change.value > 0.);
        }
        *value = value.max(0.);
    }

    fn buff(&mut self, message: &Message, tick: u64) {
        if let Some(stack) = message.buff_stack() {
            if let Some(actor) = self.actors.get_mut(&stack.target)
                && let Some(buff) = actor.buffs.get_mut(&stack.instance)
            {
                // Native `0x82d760 -> 0xc048bc` passes hardcoded `w4 = 1` (absolute set)
                // and ignores the 2-byte zero transport padding on 16-byte wire frames.
                let requested = stack.count;
                // The setter `0xc67518` clamps every write to the stored limit.
                buff.stacks = buff
                    .max_stacks
                    .map_or(requested, |max| requested.min(max.into()));
                // Native `0xc049cc -> 0xc6b0e0 -> 0xc67218`: when the requested count is
                // zero, definition byte `+0x2e` decides whether the buff ends.
                if requested == 0
                    && NativeBuffFlags::from_raw(buff.prefix.definition)
                        .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                {
                    actor.retain_buffs(|b| b.prefix.instance != stack.instance);
                }
            }
        } else if message.is(Opcode::ModifyBuffMaxStacks) {
            // Native `0xc047cc -> 0xc67c30` keeps the low 16 bits of the limit and lowers
            // the current stacks to it through `0xc67218`. It never raises them.
            let limit = ModifyBuffMaxStacksBody::read_exact_or_padded(&message.body).unwrap();
            if let Some(actor) = self.actors.get_mut(&limit.target)
                && let Some(buff) = actor.buffs.get_mut(&limit.instance)
            {
                buff.max_stacks = Some(limit.native_max_stacks());
                let max = u32::from(limit.native_max_stacks());
                if buff.stacks > max {
                    buff.stacks = max;
                    // Native `0xc67218` checks definition byte `+0x2e` when stacks reach zero.
                    if max == 0
                        && NativeBuffFlags::from_raw(buff.prefix.definition)
                            .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                    {
                        actor.retain_buffs(|b| b.prefix.instance != limit.instance);
                    }
                }
            }
        } else if message.is(Opcode::DecrementBuffStack) {
            // Native `0xc01108 -> 0xc6b080 -> 0xc671f8 -> 0xc67218`: subtracts clamped at
            // zero, then checks definition byte `+0x2e` when the new count is zero.
            let dec = DecrementBuffStackBody::read_exact_or_padded(&message.body).unwrap();
            if let Some(actor) = self.actors.get_mut(&dec.target)
                && let Some(buff) = actor.buffs.get_mut(&dec.instance)
            {
                buff.stacks = buff.stacks.saturating_sub(dec.count);
                if buff.stacks == 0
                    && NativeBuffFlags::from_raw(buff.prefix.definition)
                        .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                {
                    actor.retain_buffs(|b| b.prefix.instance != dec.instance);
                }
            }
        } else if let Some(mutation) = message.buff_mutation() {
            match mutation.change {
                BuffChange::Duration(seconds) => {
                    if let Some(buff) = self.buff_mut(mutation.target, mutation.instance) {
                        buff.expires = expiry(seconds, tick);
                        buff.refreshed_at = Some(tick);
                    }
                }
                BuffChange::Timeout
                    if self
                        .buff_mut(mutation.target, mutation.instance)
                        .is_some_and(|buff| buff.outlasts_timeout(tick)) => {}
                BuffChange::Cancel | BuffChange::Timeout => {
                    if let Some(actor) = self.actors.get_mut(&mutation.target) {
                        // c65272bb #11004-11005: target death ends the pair with
                        // just the indicator cancellation. A live retarget ends both.
                        let dropped_lock = actor
                            .buffs
                            .get(&mutation.instance)
                            .filter(|buff| {
                                !actor.life.is_alive()
                                    && buff.prefix.definition
                                        == BuffDefinition::SkyeHardLockIndicator.as_raw()
                            })
                            .map(|buff| buff.prefix.source);
                        actor.retain_buffs(|buff| {
                            buff.prefix.instance != mutation.instance
                                && !(dropped_lock == Some(buff.prefix.source)
                                    && buff.prefix.definition
                                        == BuffDefinition::SkyeLockedOnTarget.as_raw())
                        });
                    }
                }
            }
        } else if let Ok(Fields::BuffApplication(application)) = message.fields()
            && let Some(actor) = self.actors.get_mut(&application.prefix.target)
        {
            use crate::abilities::hero_wire::Reapply;
            let prefix = application.prefix;
            // The first indefinite extended self grant at declaration is Baron's
            // controller. Bare observers miss it, so even their first later
            // extended grant is just an alternate shot.
            if prefix.definition == BuffDefinition::BaronPerkAAlternateTubes.as_raw()
                && (tick != actor.declared_at
                    || prefix.target != prefix.source
                    || prefix.duration_bits != BuffApplication::INFINITE_DURATION_BITS
                    || application.extras.is_none()
                    || actor
                        .buffs
                        .values()
                        .any(|b| b.prefix.definition == prefix.definition))
            {
                return;
            }
            // Compact increments carry fresh handles, but resets address the
            // original extended controller.
            if let Some(capacity) = hero_passives::increment_capacity(&application) {
                if let Some(counter) = actor.buffs.values_mut().find(|buff| {
                    buff.prefix.definition == prefix.definition
                        && buff.prefix.source == prefix.source
                        && buff.extras.is_some()
                }) {
                    counter.stacks = counter.stacks.saturating_add(1).min(capacity);
                }
                return;
            }
            // Once More and nonempty reloads carry fresh handles, but the
            // next stack update still addresses the first live grant.
            if let Some(capacity) = caine_ammo_capacity(prefix.definition)
                && prefix.target == prefix.source
                && let Some(extras) = application.extras
                && extras.words == [0; 4]
                && let Some(active) = actor.buffs.values_mut().find(|buff| {
                    buff.prefix.definition == prefix.definition
                        && buff.prefix.source == prefix.source
                        && buff.extras.is_some()
                })
            {
                let rounds = u32::from(extras.stacks);
                if crate::replication::caine::recordable_increment(application) {
                    active.stacks = active.stacks.saturating_add(rounds).min(capacity);
                    return;
                }
                if prefix.duration() == -1. && rounds == capacity {
                    active.stacks = capacity;
                    return;
                }
            }
            // ARAL 00 #9001..9008. Each compact increment belongs to the
            // renewed instance of its own half of Core Overload.
            if application.extras.is_none()
                && prefix.target == prefix.source
                && BuffDefinition::from_raw(prefix.definition)
                    .is_some_and(crate::abilities::hero_wire::alpha::is_overload)
                && let Some(active) = actor.buffs.values_mut().find(|buff| {
                    buff.refreshed_at == Some(tick)
                        && buff.prefix.definition == prefix.definition
                        && buff.prefix.source == prefix.source
                        && buff.prefix.instance != prefix.instance
                })
            {
                const OVERLOAD_LIMIT: u32 = 4;
                active.stacks = active.stacks.saturating_add(1).min(OVERLOAD_LIMIT);
                return;
            }
            let expires = expiry(prefix.duration(), tick);
            let stacks = application
                .extras
                .map_or(1, |extras| u32::from(extras.stacks));
            // Forward Barrage pulses an existing lock without renewing its timer.
            if prefix.definition == BuffDefinition::SkyeLockedOnTarget.as_raw()
                && prefix.duration() == 0.
                && stacks == 0
            {
                return;
            }
            // Refreshes keep the original handle. Replacements move subsequent
            // mutations and cancellations to the new grant.
            let policy = Reapply::observed(prefix, application.extras, self.solo_rise);
            if policy != Reapply::Independent
                && let Some((&key, active)) = actor.buffs.iter_mut().find(|(_, buff)| {
                    buff.prefix.definition == prefix.definition
                        && buff.prefix.source == prefix.source
                        && buff.expires.is_none_or(|end| end > tick)
                        && (prefix.definition != BuffDefinition::RiverBonus.as_raw()
                            || buff.extras == application.extras)
                        && Reapply::observed(buff.prefix, buff.extras, self.solo_rise) == policy
                })
            {
                if policy == Reapply::Refresh {
                    active.expires = expires;
                    active.extras = application.extras;
                    active.stacks = stacks;
                    return;
                }
                actor.buffs.remove(&key);
            }
            actor.buffs.insert(
                prefix.instance,
                ActiveWireBuff {
                    prefix,
                    extras: application.extras,
                    wire_instance: prefix.instance,
                    stacks,
                    expires,
                    refreshed_at: None,
                    max_stacks: None,
                    brief: (0. ..=BRIEF_SECONDS).contains(&prefix.duration()),
                },
            );
        }
    }

    fn buff_mut(&mut self, actor: u32, instance: u32) -> Option<&mut ActiveWireBuff> {
        self.actors.get_mut(&actor)?.buffs.get_mut(&instance)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Declared(ClientLifeState),
    Life,
    Position,
    Elevation,
    Hp,
    Energy,
    Barrier,
    Fortified,
    Buff(u16),
    AbilityOverrides,
    AbilityRanks,
    RespawnTimer,
    Cooldowns,
    Charges,
    Inventory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The uninterrupted stream on its own.
    Continuous,
    PostReconnectSnapshot,
    PostReconnectLive,
    Observer,
    ObserverWithoutScene,
    KeyframeSeek,
}

impl Phase {
    /// Whether this kind of consumer is sent the field at all.
    fn carries(self, field: Field) -> bool {
        match self {
            Self::Continuous | Self::PostReconnectSnapshot | Self::PostReconnectLive => true,
            // Official checkpoints have no 0x041A: c65272bb has 195 live rows
            // and none in its 14 checkpoints.
            Self::KeyframeSeek => field != Field::AbilityOverrides,
            // The test spectator starts from hero declarations only, without the
            // buffs and shields that a production spectator opening adds.
            Self::Observer => {
                matches!(
                    field,
                    Field::Declared(_) | Field::Life | Field::Position | Field::Elevation
                )
            }
            // Compared with the other spectator, which has the same opening.
            Self::ObserverWithoutScene => true,
        }
    }
}

#[derive(Debug)]
struct Mismatch {
    actor: u32,
    template: u32,
    field: Field,
    expected: String,
    actual: String,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = u16::try_from(self.template)
            .ok()
            .and_then(EntityTemplate::from_raw);
        write!(
            f,
            "actor={}({name:?}) field={:?} expected={} actual={}",
            self.actor, self.field, self.expected, self.actual
        )
    }
}

fn compare(expected: &WireClientModel, actual: &WireClientModel, tick: u64) -> Vec<Mismatch> {
    let mut out = Vec::new();
    let visible = |id: u32, actor: &WireActorView| {
        expected.fog.is_none_or(|team| team == actor.team) && !expected.hidden.contains(&id)
    };
    for (&id, a) in expected
        .actors
        .iter()
        .filter(|(id, actor)| actor.hero && visible(**id, actor))
    {
        let mut push = |field: Field, expected: String, actual: String| {
            out.push(Mismatch {
                actor: id,
                template: a.template,
                field,
                expected,
                actual,
            });
        };
        let Some(b) = actual.actors.get(&id) else {
            push(Field::Declared(a.life), "declared".into(), "missing".into());
            continue;
        };
        // A declaration restores a corpse as `Dying`, and `0x0431` is not repeated.
        if a.life.is_alive() != b.life.is_alive() {
            push(
                Field::Life,
                format!("{:?}", a.life),
                format!("{:?}", b.life),
            );
            continue;
        }
        // Moving clients can receive corrections on different ticks. Neither
        // packet model predicts motion between absolute positions.
        // The owner predicts its own hero, and the server does not echo that order.
        let comparable = a.life == ClientLifeState::Alive
            && (a.settled || a.fixed_at == tick)
            && (b.settled || b.fixed_at == tick)
            && Some(id) != expected.owner;
        let planar = (a.position[0] - b.position[0])
            .abs()
            .max((a.position[2] - b.position[2]).abs());
        if comparable && planar > POSITION_XZ_EPSILON {
            push(
                Field::Position,
                format!("{:.2?}", a.position),
                format!("{:.2?}", b.position),
            );
        }
        let rise = (a.position[1] - b.position[1]).abs();
        if (a.position[1] != 0. && b.position[1] == 0.)
            || (comparable && planar <= ELEVATION_Y_EPSILON && rise > ELEVATION_Y_EPSILON)
        {
            push(
                Field::Elevation,
                format!("{:.3?}", a.position),
                format!("{:.3?}", b.position),
            );
        }
        for (field, left, right, epsilon) in [
            (
                Field::Hp,
                a.hp,
                b.hp,
                RESOURCE_EPSILON + a.pulse.hp.max(b.pulse.hp),
            ),
            (
                Field::Energy,
                a.energy,
                b.energy,
                RESOURCE_EPSILON + a.pulse.energy.max(b.pulse.energy),
            ),
            (Field::Barrier, a.barrier, b.barrier, SHIELD_EPSILON),
            (Field::Fortified, a.fortified, b.fortified, SHIELD_EPSILON),
        ] {
            // Without a maximum, neither side can clamp regeneration.
            // Official streams keep sending energy pulses to dead heroes, 14 times
            // in c65272bb, although the respawn restores the pool.
            let pool = matches!(field, Field::Hp | Field::Energy);
            let unknown = pool && (a.pools.is_none() || !a.life.is_alive());
            if !unknown && (left - right).abs() > epsilon {
                push(
                    field,
                    format!("{left:.2}"),
                    format!("{right:.2} (epsilon {epsilon})"),
                );
            }
        }
        let (left, right) = (a.definitions(tick), b.definitions(tick));
        for buff in left
            .difference(&right)
            .filter(|buff| !b.has_brief_grant(buff))
        {
            push(
                Field::Buff(buff.definition),
                format!("{buff:?}"),
                "absent".into(),
            );
        }
        for buff in right
            .difference(&left)
            .filter(|buff| !a.has_brief_grant(buff))
        {
            push(
                Field::Buff(buff.definition),
                "absent".into(),
                format!("{buff:?}"),
            );
        }
        let (left_overrides, right_overrides) = (
            a.comparable_ability_overrides(tick),
            b.comparable_ability_overrides(tick),
        );
        if left_overrides != right_overrides {
            push(
                Field::AbilityOverrides,
                format!("{left_overrides:?}"),
                format!("{right_overrides:?}"),
            );
        }
        let (left, right) = (a.running_cooldowns(tick), b.running_cooldowns(tick));
        // The client starts most timers itself from a cast, and only a snapshot
        // repeats those. Every timer the live stream did set must be restored.
        let agree = left.iter().all(|(key, at)| {
            right
                .iter()
                .any(|(other, end)| key == other && at.abs_diff(*end) <= 2 * EXPIRY_SLACK_TICKS)
        });
        if !agree {
            push(Field::Cooldowns, format!("{left:?}"), format!("{right:?}"));
        }
        let counted: BTreeSet<_> = a.counted_slots.union(&b.counted_slots).collect();
        let charges = |view: &WireActorView| -> BTreeMap<u32, Option<u32>> {
            counted
                .iter()
                .map(|slot| (**slot, view.charges.get(slot).copied()))
                .collect()
        };
        let (left, right) = (charges(a), charges(b));
        if left != right {
            push(Field::Charges, format!("{left:?}"), format!("{right:?}"));
        }
        let (left, right) = (a.inventory(), b.inventory());
        if left != right {
            push(Field::Inventory, format!("{left:?}"), format!("{right:?}"));
        }
        let (left_ranks, right_ranks) = (a.non_zero_ability_ranks(), b.non_zero_ability_ranks());
        if left_ranks != right_ranks {
            push(
                Field::AbilityRanks,
                format!("{left_ranks:?}"),
                format!("{right_ranks:?}"),
            );
        }
        let respawn = |view: &WireActorView| {
            view.respawn_ends_at
                .filter(|&at| at > tick + 2 * EXPIRY_SLACK_TICKS)
        };
        let (left_respawn, right_respawn) = (respawn(a), respawn(b));
        let respawn_agree = match (left_respawn, right_respawn) {
            (None, None) => true,
            (Some(l), Some(r)) => l.abs_diff(r) <= 2 * EXPIRY_SLACK_TICKS,
            _ => false,
        };
        if !respawn_agree {
            push(
                Field::RespawnTimer,
                format!("{left_respawn:?}"),
                format!("{right_respawn:?}"),
            );
        }
    }
    out
}

/// Sebastiano Vigna's SplitMix64, so a seed names one exact run.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    fn offset(&mut self, radius: f32) -> f32 {
        (self.below(2001) as f32 / 1000. - 1.) * radius
    }
}

/// One seat of one seeded room, seen through its connection.
pub(super) struct Client {
    queue: KnownQueue,
    rooms: Rooms,
    pub(super) room: Shared,
    player: Uuid,
    generation: u64,
    rx: mpsc::Receiver<Delivery>,
    model: WireClientModel,
    pub(super) history: Vec<(u64, Batch)>,
    // Opt in when one logical mutation expands into multiple packets on the wire.
    pub(super) wire_history: Option<Vec<(u64, Batch)>>,
}

impl Client {
    fn open(queue: KnownQueue, seed: u64) -> Self {
        let (rooms, room) = if queue == KnownQueue::CasualAral {
            aral_room(seed)
        } else {
            let roster = matches!(queue, KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold)
                .then(|| {
                    std::array::from_fn(|seat| HEROES[(seed as usize + seat * 3) % HEROES.len()])
                });
            let (rooms, _, room, _, _) =
                confirm_seeded_solo_room(queue.as_str(), roster, None, Some(seed));
            (rooms, room)
        };
        Self::from_room(queue, rooms, room)
    }

    pub(super) fn from_room(queue: KnownQueue, rooms: Rooms, room: Shared) -> Self {
        let player = {
            let mut room = room.lock().unwrap();
            if let Some(generation) = room.seats[0].gameplay_peer().map(|peer| peer.generation) {
                room.detach(0, 0, generation);
            }
            room.players[0]
        };
        let mut client = Self {
            queue,
            rooms,
            room,
            player,
            generation: 0,
            rx: mpsc::channel(1).1,
            model: WireClientModel::default(),
            history: Vec::new(),
            wire_history: None,
        };
        client.connect();
        client
    }

    /// Complete the same handshake as a rejoining game client.
    fn connect(&mut self) {
        let mut room = self.room.lock().unwrap();
        let (tx, rx) = mpsc::channel(DELIVERY_DEPTH);
        let (seat, channel, generation, mut batch) = room
            .attach(self.player, tx, watch::channel(false).0)
            .unwrap();
        assert_eq!((seat, channel), (0, 0));
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            halcyon_protocol::ConfirmSceneOwnerBody {
                actor: wire_id(room.world.entities[0].id).into(),
                flag: 1,
            }
            .encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            batch.extend(room.receive(seat, channel, frame).unwrap());
        }
        room.seats[seat].world_actor_written = true;
        room.world_connected(seat, channel);
        let tick = room.world.tick;
        let reservation = room
            .wire_buff_instances
            .reserve_for(Viewer::Peer(generation), &batch);
        drop(room);
        (self.generation, self.rx) = (generation, rx);
        let previous = std::mem::replace(
            &mut self.model,
            WireClientModel {
                solo_rise: self.queue == KnownQueue::SoloBots,
                owner: Some(FIRST_HERO_ACTOR),
                ..Default::default()
            },
        );
        self.model
            .ingest_delivery(&batch, &reservation.rewritten(&batch).unwrap(), tick);
        if matches!(
            self.queue,
            KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold
        ) {
            self.model.fog = self
                .model
                .actors
                .get(&FIRST_HERO_ACTOR)
                .map(|owner| owner.team);
        }
        self.history.push((tick, batch));
        self.drain(tick);
        self.model.assert_restored_handles(&previous);
    }

    fn keyframe_models(&self) -> (WireClientModel, WireClientModel) {
        let (tick, frame) = {
            let room = self.room.lock().unwrap();
            let tick = room.world.tick;
            let snapshot = keyframe::Snapshot::capture(&room, 0, tick);
            (tick, snapshot.render_timeline(&self.history))
        };
        let mut model = WireClientModel {
            solo_rise: self.queue == KnownQueue::SoloBots,
            ..Default::default()
        };
        model.ingest(&frame, tick);
        let mut expected = self.model.clone();
        if matches!(
            self.queue,
            KnownQueue::CasualAral | KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold
        ) {
            for actor in expected.actors.values_mut() {
                if actor.hero && !actor.life.is_alive() {
                    actor.retain_buffs(|buff| buff.in_dead_checkpoint(self.queue));
                }
            }
        }
        (expected, model)
    }

    fn disconnect(&mut self) {
        self.room.lock().unwrap().detach(0, 0, self.generation);
        self.rx = mpsc::channel(1).1;
    }

    pub(super) fn step(&mut self, orders: &[(u32, Command)]) {
        let mut room = self.room.lock().unwrap();
        let mut learned = Vec::new();
        for &(actor, order) in orders {
            // A refused order is an ordinary input, and both rooms refuse it.
            if room.world.command(actor, order).is_ok()
                && let Command::Learn(slot) = order
            {
                // Route direct learns through the same tick as bot upgrades,
                // including the owner's rank, passive deltas and recharge state.
                let event = halcyon_sim::ProgressionEvent::Learned {
                    source: actor,
                    slot,
                }
                .into();
                if room.legacy_aral() {
                    crate::abilities::publish_before_impacts(&mut room, &[event]);
                } else {
                    learned.push(event);
                }
            }
        }
        room.tick_with_command_events(learned);
        let tick = room.world.tick;
        drop(room);
        self.drain(tick);
    }

    pub(super) fn drain(&mut self, tick: u64) {
        let mut batch = Batch::new();
        while let Ok(delivery) = self.rx.try_recv() {
            let messages = delivery.messages();
            let wire = match delivery.reservation() {
                Some(reservation) => reservation.rewritten(messages),
                None => self
                    .room
                    .lock()
                    .unwrap()
                    .wire_buff_instances
                    .rewritten(messages),
            }
            .unwrap();
            self.model.ingest_delivery(messages, &wire, tick);
            if let Some(history) = &mut self.wire_history {
                history.push((tick, wire.into_owned()));
            }
            batch.extend(delivery.into_records());
        }
        // Advance local expiry even on ticks without packets.
        self.model.ingest(&[], tick);
        self.history.push((tick, batch));
    }
}

/// Heroes with dashes, shields, marks, forms and ability overrides.
const HEROES: [&str; 10] = [
    "Lance",
    "Idris",
    "Ardan",
    "Malene",
    "Gwen",
    "Baron",
    "Tony",
    "Catherine",
    "Alpha",
    "Lyra",
];

fn aral_room(seed: u64) -> (Rooms, Shared) {
    // Consecutive seeds rotate every hero through the observed seat.
    aral_room_with_heroes(
        seed,
        std::array::from_fn(|seat| HEROES[(seed as usize + seat * 3) % HEROES.len()]),
    )
}

pub(super) fn aral_room_with_heroes(seed: u64, heroes: [&str; 6]) -> (Rooms, Shared) {
    let data = GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        Some(Arc::clone(data)),
    );
    let match_id = Uuid::from_u128(u128::from(seed));
    rooms
        .reserve(Reservation {
            match_id,
            players: (1..=6)
                .map(|seat| Uuid::from_u128(seat << 64 | u128::from(seed)))
                .collect(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: KnownQueue::CasualAral.as_str().into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    {
        let mut room = shared.lock().unwrap();
        room.admitted = true;
        for (seat, hero) in heroes.into_iter().enumerate() {
            room.world.select_hero(seat, hero, data).unwrap();
            room.picks[seat].name = hero.into();
        }
        room.world.enable_builtin_hero_kits();
        room.phase(RoomPhase::Running);
    }
    (rooms, shared)
}

fn heroes(room: &Room) -> impl Iterator<Item = usize> + '_ {
    (0..room.world.entities.len()).filter(|&i| room.world.entities[i].kind == Kind::Hero)
}

/// Walk both teams to the middle of the map, where they can fight.
fn rally_orders(room: &Room) -> Option<Vec<(u32, Command)>> {
    let entities = &room.world.entities;
    let seats: Vec<_> = heroes(room).collect();
    let rival = seats
        .iter()
        .copied()
        .find(|&i| entities[i].team != entities[0].team)
        .unwrap();
    let (a, b) = (entities.position(0), entities.position(rival));
    if (a.x - b.x).hypot(a.y - b.y) < RALLY_DISTANCE {
        return None;
    }
    let center = Position {
        x: (a.x + b.x) / 2.,
        y: (a.y + b.y) / 2.,
    };
    Some(
        seats
            .into_iter()
            .map(|i| (entities[i].id, Command::MoveTo(center)))
            .collect(),
    )
}

fn random_orders(room: &Room, rng: &mut SplitMix64) -> Vec<(u32, Command)> {
    let entities = &room.world.entities;
    let living: Vec<_> = heroes(room).filter(|&i| entities.hp(i) > 0.).collect();
    let mut orders = Vec::new();
    for &i in &living {
        // Leave time between orders for casts, dashes and attacks to land.
        if rng.below(5) != 0 {
            continue;
        }
        let rivals: Vec<_> = living
            .iter()
            .copied()
            .filter(|&j| entities[j].team != entities[i].team)
            .collect();
        let anchor = if rivals.is_empty() {
            i
        } else {
            rng.pick(&rivals)
        };
        let near = entities.position(anchor);
        let point = Position {
            x: near.x + rng.offset(3.),
            y: near.y + rng.offset(3.),
        };
        let slot = rng.pick(&[AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]);
        let order = match rng.below(12) {
            0..3 => Command::Attack(entities[anchor].id),
            3..5 => Command::MoveTo(point),
            5..7 => Command::Learn(slot),
            7 => Command::Cast {
                slot,
                target: CastTarget::SelfCast,
            },
            8 => Command::Cast {
                slot,
                target: CastTarget::Point(point),
            },
            9..11 => Command::Cast {
                slot,
                target: CastTarget::Entity(entities[anchor].id),
            },
            _ => Command::Stop,
        };
        orders.push((entities[i].id, order));
    }
    orders
}

/// The twin rooms must hold the same world before packets can be blamed.
fn assert_same_world(a: &Client, b: &Client) {
    let state = |client: &Client| {
        let room = client.room.lock().unwrap();
        let entities = &room.world.entities;
        let rows: Vec<_> = (0..entities.len())
            .map(|i| {
                let point = entities.position(i);
                (
                    entities[i].id,
                    entities.hp(i).to_bits(),
                    point.x.to_bits(),
                    point.y.to_bits(),
                )
            })
            .collect();
        (room.world.tick, rows)
    };
    assert_eq!(state(a), state(b), "the twin simulations diverged");
}

struct Failure {
    queue: KnownQueue,
    seed: u64,
    tick: u64,
    phase: Phase,
    mismatch: Mismatch,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SYNC_EQUIVALENCE_FAILURE mode={:?} seed={:#x} tick={} phase={:?} {}",
            self.queue, self.seed, self.tick, self.phase, self.mismatch
        )
    }
}

/// A spectator that joined the continuous room at its first tick.
struct Spectator {
    rx: mpsc::Receiver<Batch>,
    model: WireClientModel,
}

impl Spectator {
    fn open(room: &mut Room, actors: &[usize], native_scene: bool) -> Self {
        let (rx, declarations) = room.test_spectator_with(actors, native_scene);
        let mut model = WireClientModel {
            solo_rise: room.known_queue == Some(KnownQueue::SoloBots),
            ..Default::default()
        };
        model.ingest(&declarations, room.world.tick);
        Self { rx, model }
    }

    fn drain(&mut self, tick: u64) -> Batch {
        let batch: Batch = std::iter::from_fn(|| self.rx.try_recv().ok())
            .flatten()
            .collect();
        self.model.ingest(&batch, tick);
        batch
    }
}

struct Run {
    spectators: Vec<Spectator>,
    queue: KnownQueue,
    seed: u64,
    rng: SplitMix64,
    continuous: Client,
    rejoining: Client,
    failures: Vec<Failure>,
    /// ARAL can withhold impacts in fog. Keep a separate
    /// projection for reconnects so the live seat and replay stay wire-only.
    aral_bars: WireClientModel,
    /// First combat tick, after the walk to the middle.
    start: u64,
}

impl Run {
    fn new(queue: KnownQueue, seed: u64) -> Self {
        let continuous = Client::open(queue, seed);
        let spectators = {
            let mut room = continuous.room.lock().unwrap();
            let actors: Vec<_> = heroes(&room).collect();
            [true, false]
                .map(|native_scene| Spectator::open(&mut room, &actors, native_scene))
                .into()
        };
        let mut run = Self {
            spectators,
            queue,
            seed,
            rng: SplitMix64(seed),
            continuous,
            rejoining: Client::open(queue, seed),
            failures: Vec::new(),
            aral_bars: WireClientModel::default(),
            start: 0,
        };
        while run.tick() < RALLY_LIMIT_TICKS {
            let orders = rally_orders(&run.continuous.room.lock().unwrap());
            let Some(orders) = orders else { break };
            for order in std::iter::once(orders).chain(std::iter::repeat_n(Vec::new(), 9)) {
                run.advance(&order);
            }
        }
        run.start = run.tick();
        run
    }

    fn tick(&self) -> u64 {
        self.continuous.room.lock().unwrap().world.tick
    }

    fn step(&mut self) {
        let orders = random_orders(&self.continuous.room.lock().unwrap(), &mut self.rng);
        self.advance(&orders);
    }

    fn advance(&mut self, orders: &[(u32, Command)]) {
        self.continuous.step(orders);
        self.rejoining.step(orders);
        let tick = self.tick();
        let native = self.spectators[0].drain(tick);
        self.spectators[1].drain(tick);
        if self.queue == KnownQueue::CasualAral {
            let (_, seat) = self.continuous.history.last().unwrap();
            self.aral_bars.track_fog_bars(
                &self.continuous.model,
                seat,
                &native,
                &self.hidden_aral_enemies(),
                tick,
            );
        }
    }

    /// Compare the spectator with the seat, then the two spectators.
    fn observe(&mut self) {
        let seat = self.continuous.model.clone();
        let [native, bare] = [0, 1].map(|i| self.spectators[i].model.clone());
        self.check(Phase::Observer, &seat, &native);
        self.check(Phase::ObserverWithoutScene, &native, &bare);
    }

    fn check(&mut self, phase: Phase, expected: &WireClientModel, actual: &WireClientModel) {
        let tick = self.tick();
        for mismatch in compare(expected, actual, tick) {
            if phase.carries(mismatch.field) {
                self.fail(phase, mismatch);
            }
        }
    }

    fn fail(&mut self, phase: Phase, mismatch: Mismatch) {
        let tick = self.tick();
        self.failures.push(Failure {
            queue: self.queue,
            seed: self.seed,
            tick,
            phase,
            mismatch,
        });
    }

    /// Miss `gap` ticks, rejoin, then follow the live stream.
    fn rejoin(&mut self, gap: u64) {
        self.rejoining.disconnect();
        for _ in 0..gap {
            self.step();
        }
        assert_same_world(&self.continuous, &self.rejoining);
        self.rejoining.connect();
        let snapshot = self.rejoining.model.clone();
        let hidden = self.hidden_aral_enemies();
        let mut expected = self.continuous.model.clone();
        for (&id, bars) in &self.aral_bars.actors {
            if let Some(actor) = expected.actors.get_mut(&id) {
                (actor.hp, actor.energy) = (bars.hp, bars.energy);
            }
        }
        expected.hidden = hidden.clone();
        self.check(Phase::PostReconnectSnapshot, &expected, &snapshot);
        // Report one lost change once, and learn maxima raised since the last spawn.
        for (id, actor) in &mut self.continuous.model.actors {
            if !hidden.contains(id)
                && let Some(current) = snapshot.actors.get(id)
            {
                (actor.hp, actor.energy) = (current.hp, current.energy);
                (actor.level, actor.pools) = (current.level, current.pools);
                self.aral_bars.actors.remove(id);
            }
        }
    }

    fn settle(&mut self) {
        for _ in 0..SETTLE_TICKS {
            self.step();
        }
        let live = self.rejoining.model.clone();
        let mut expected = self.continuous.model.clone();
        expected.hidden = self.hidden_aral_enemies();
        self.check(Phase::PostReconnectLive, &expected, &live);
    }

    /// Wire actors of enemy heroes that the owner cannot see on this tick.
    fn hidden_aral_enemies(&self) -> BTreeSet<u32> {
        if self.queue != KnownQueue::CasualAral {
            return BTreeSet::new();
        }
        let room = self.continuous.room.lock().unwrap();
        let team = room.world.entities[0].team;
        let visible = &room.visible[usize::from(team)];
        room.world
            .entities
            .iter_views()
            .filter(|e| e.kind == Kind::Hero && e.team != team && !visible.contains(&e.id))
            .map(|e| u32::from(wire_id(e.id)))
            .collect()
    }

    fn seek(&mut self) {
        let (expected, model) = self.continuous.keyframe_models();
        self.check(Phase::KeyframeSeek, &expected, &model);
    }

    /// Play up to `limit` ticks, but stop early inside a dash, just after a
    /// shield grant or just after a respawn.
    fn play(&mut self, limit: u64) -> bool {
        for played in 0..limit {
            let before = self.continuous.model.moments;
            self.step();
            if played > SETTLE_TICKS && self.continuous.model.moments > before {
                return true;
            }
        }
        false
    }

    fn fuzz(&mut self, ticks: u64) {
        while self.tick() < self.start + ticks {
            let limit = 15 + self.rng.below(20);
            // A short gap keeps the dash, shield or respawn current.
            let longest = if self.play(limit) { 3 } else { 20 };
            let gap = 1 + self.rng.below(longest);
            self.rejoin(gap);
            self.settle();
            self.seek();
            self.observe();
        }
    }

    /// Rejoin twice in a row without letting the stream settle.
    fn stress(&mut self, ticks: u64) {
        while self.tick() < self.start + ticks {
            self.play(40);
            self.rejoin(1);
            self.rejoin(2);
        }
        self.settle();
    }

    fn finish(mut self) -> Vec<Failure> {
        if let Some((actor, field, balance)) = self.continuous.model.underflow {
            let template = self.continuous.model.actors[&actor].template;
            self.fail(
                Phase::Continuous,
                Mismatch {
                    actor,
                    template,
                    field,
                    expected: "a balance of at least 0".into(),
                    actual: format!("{balance:.2}"),
                },
            );
        }
        self.failures
    }
}

/// Fields that never differ for a rejoining seat are asserted without
/// exceptions. The others are limited to the exact cases below, so a new hero
/// or definition fails the suite. A listed case is an observed difference that
/// still needs an explanation. It can be an engine bug or a gap in this model.
fn listed(failure: &Failure) -> bool {
    let Mismatch {
        template, field, ..
    } = failure.mismatch;
    match field {
        Field::Declared(_) | Field::Life | Field::Position | Field::Elevation | Field::Buff(_) => {
            false
        }
        _ => LISTED_HEROES
            .iter()
            .any(|&(hero, listed)| listed == field && u32::from(hero as u16) == template),
    }
}

/// Resource pools that differ after a rejoin (empty — all known hero sync bugs are fixed).
const LISTED_HEROES: &[(EntityTemplate, Field)] = &[];

fn failures(queue: KnownQueue, seeds: u64, drive: impl Fn(&mut Run)) -> Vec<Failure> {
    (FIRST_SEED..FIRST_SEED + seeds)
        .flat_map(|seed| {
            let mut run = Run::new(queue, seed);
            drive(&mut run);
            run.finish()
        })
        .collect()
}

const REPORT_LIMIT: usize = 200;
const ARAL_TICKS: u64 = 300;
const SOLO_TICKS: u64 = 240;

/// Print each failure on one line, followed by the command that repeats it.
fn report(test: &str, failures: &[&Failure]) {
    let lines: Vec<_> = failures
        .iter()
        .take(REPORT_LIMIT)
        .map(|failure| failure.to_string())
        .collect();
    assert!(
        failures.is_empty(),
        "{} mismatches
{}
repro: cargo test --locked -p halcyon-game --lib {test} -- --include-ignored --nocapture",
        failures.len(),
        lines.join(
            "
"
        ),
    );
}

fn assert_equivalent(test: &str, failures: &[Failure]) {
    let mut seen = BTreeSet::new();
    let unlisted: Vec<_> = failures
        .iter()
        .filter(|failure| !listed(failure))
        .filter(|failure| seen.insert((failure.mismatch.field, failure.mismatch.template)))
        .collect();
    report(test, &unlisted);
}

fn declared_hero() -> WireClientModel {
    let mut model = WireClientModel::default();
    let mut spawn = HeroSpawnBody::new(
        EntityTemplate::Idris.as_raw().into(),
        0,
        FIRST_HERO_ACTOR,
        1,
        16,
    );
    spawn.hp = 100.;
    spawn.max_hp = 100.;
    model.ingest(&[spawn.encode()], 0);
    model
}

#[test]
fn a_hidden_enemy_is_skipped_but_a_visible_one_is_still_compared() {
    let mut expected = WireClientModel::default();
    let enemies = [FIRST_HERO_ACTOR + 1, FIRST_HERO_ACTOR + 3];
    for (slot, actor) in (17..).zip(enemies) {
        let mut spawn =
            HeroSpawnBody::new(EntityTemplate::Baron.as_raw().into(), 0, actor, 2, slot);
        (spawn.hp, spawn.max_hp) = (100., 100.);
        (spawn.energy, spawn.max_energy) = (100., 100.);
        expected.ingest(&[spawn.encode()], 0);
    }
    let mut actual = expected.clone();
    for actor in actual.actors.values_mut() {
        (actor.hp, actor.energy) = (40., 30.);
    }
    let [hidden, visible] = enemies;
    expected.hidden.insert(hidden);
    let found: Vec<_> = compare(&expected, &actual, 0)
        .iter()
        .map(|mismatch| (mismatch.actor, mismatch.field))
        .collect();
    assert_eq!(found, [(visible, Field::Hp), (visible, Field::Energy)]);
}

fn grant(definition: BuffDefinition, instance: u32, seconds: f32) -> Message {
    grant_with_extras(definition, instance, seconds, None)
}

fn grant_with_extras(
    definition: BuffDefinition,
    instance: u32,
    seconds: f32,
    extras: Option<BuffExtras>,
) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(FIRST_HERO_ACTOR, instance, definition, seconds),
        extras,
        suffix: &[],
    }
    .to_message()
    .unwrap()
}

#[test]
fn fog_replay_accounts_only_for_unseen_changes_and_preserves_visible_drift() {
    let actor = FIRST_HERO_ACTOR;
    let hidden = BTreeSet::from([actor]);
    let mut seat = declared_hero();
    let mut bars = WireClientModel::default();
    let hit = |amount| {
        Message::health_impact(
            actor,
            actor + 1,
            amount,
            crate::replication::impact::STANDARD_PRESENTATION,
            halcyon_protocol::HealthImpactType::Weapon.raw(),
            0,
        )
    };
    let delivered = [hit(-10.)];
    seat.ingest(&delivered, 1);
    bars.track_fog_bars(&seat, &delivered, &[hit(-10.), hit(-20.)], &hidden, 1);
    assert_eq!(seat.actors[&actor].hp, 90.);
    assert_eq!(bars.actors[&actor].hp, 70.);
    // An additional hit missed in plain sight must still fail comparison.
    seat.ingest(&delivered, 2);
    bars.track_fog_bars(
        &seat,
        &delivered,
        &[hit(-10.), hit(-5.)],
        &BTreeSet::new(),
        2,
    );
    assert_eq!(bars.actors[&actor].hp, 60.);
    let death = [Message::actor_death(actor, actor + 1)];
    bars.track_fog_bars(&seat, &death, &[], &hidden, 3);
    assert!(bars.actors.is_empty());
}

#[test]
fn alpha_reboot_undead_hp_survives_explosion_and_partial_reconnect() {
    let actor = FIRST_HERO_ACTOR;
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, actor, 1, 16);
    (spawn.hp, spawn.max_hp, spawn.max_alt_hp) = (100., 800., 600.);
    let undead = halcyon_protocol::ActorUndeadBody { actor }.encode();
    let effect = grant(BuffDefinition::Rebooting, 2000, 3.5);
    let hp = |value| {
        ResourceChange {
            actor,
            value,
            index: ActorResource::Hp.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message()
    };
    let hit = |amount| {
        Message::health_impact(
            actor,
            actor + 1,
            amount,
            crate::replication::impact::STANDARD_PRESENTATION,
            halcyon_protocol::HealthImpactType::Weapon.raw(),
            0,
        )
    };
    let mut model = WireClientModel::default();
    model.ingest(&[spawn.encode()], 0);
    model.ingest(
        &[
            hit(-200.),
            undead.clone(),
            effect.clone(),
            hp(-10_000.),
            hit(-50.),
        ],
        1,
    );
    assert_eq!(model.actors[&actor].hp, 550.);
    let mut restored = WireClientModel::default();
    spawn.hp = 550.;
    restored.ingest(&[spawn.encode(), undead, effect], 2);
    assert_eq!(model.actors[&actor].hp, restored.actors[&actor].hp);
    model.ingest(&[hp(750.), hit(100.)], 3);
    assert_eq!(model.actors[&actor].hp, 800.);
    assert!(!model.actors[&actor].rebooting);
    model.ingest(&[hp(-10_000.)], 4);
    assert_eq!(model.actors[&actor].hp, 0.);
}

#[test]
fn positive_health_impact_clamps_to_full_hp() {
    const HEAL: f32 = 35.;
    let mut model = declared_hero();
    model.actors.get_mut(&FIRST_HERO_ACTOR).unwrap().hp = 90.;
    let mut heal = [0; ImpactBody::BODY_LEN];
    ImpactBody {
        target: FIRST_HERO_ACTOR,
        source: FIRST_HERO_ACTOR,
        operand: HEAL,
        word: 0,
        byte: 0,
        flag: 0,
    }
    .write_body(&mut heal)
    .unwrap();
    model.ingest(&[Message::known(Opcode::HealthImpact, heal)], 1);
    assert_eq!(model.actors[&FIRST_HERO_ACTOR].hp, 100.);
}

#[test]
fn item_health_and_energy_attribute_deltas_raise_both_pool_and_maximum() {
    const START: PoolLayers = PoolLayers {
        health: StatLayers([100., 0., 0., 0.]),
        energy: StatLayers([200., 0., 0., 0.]),
    };
    let change = |stat: NativeItemStat, value: f32| {
        let mut body = [0; AttributeChange::BODY_LEN];
        AttributeChange {
            actor: FIRST_HERO_ACTOR,
            source: FIRST_HERO_ACTOR,
            value,
            index: stat.wire_index(),
            layer: stat.layer(),
            set_mode: 0,
        }
        .write_body(&mut body)
        .unwrap();
        Message::known(Opcode::ModifyActorAttribute, body)
    };
    let items = [
        change(NativeItemStat::Health, 200.),
        change(NativeItemStat::Energy, 150.),
    ];
    for (life, old_hp, old_energy, hp, energy) in [
        (ClientLifeState::Alive, 60., 40., 180., 70.),
        (ClientLifeState::Dying, 0., 0., 0., 0.),
    ] {
        let mut model = declared_hero();
        let actor = model.actors.get_mut(&FIRST_HERO_ACTOR).unwrap();
        (actor.life, actor.hp, actor.energy) = (life, old_hp, old_energy);
        actor.pools = Some(START);
        model.ingest(&items, 1);
        let actor = &model.actors[&FIRST_HERO_ACTOR];
        let full = actor.full().unwrap();
        assert_eq!((full.hp, full.energy), (300., 350.));
        assert_eq!((actor.hp, actor.energy), (hp, energy));
        let sold = [
            change(NativeItemStat::Health, -50.),
            change(NativeItemStat::Energy, -300.),
        ];
        model.ingest(&sold, 2);
        let actor = &model.actors[&FIRST_HERO_ACTOR];
        // A loss never subtracts the bonus. It clamps to the new maximum.
        assert_eq!((actor.hp, actor.energy), (hp, energy.min(50.)));
    }
}

#[test]
fn respawn_refills_both_pools_without_an_absolute_resource_change() {
    const FULL: Resources = Resources {
        hp: 100.,
        energy: 200.,
    };
    let mut spawn = HeroSpawnBody::new(
        EntityTemplate::Idris.as_raw().into(),
        0,
        FIRST_HERO_ACTOR,
        1,
        16,
    );
    (spawn.hp, spawn.max_hp) = (60., FULL.hp);
    (spawn.energy, spawn.max_energy) = (40., FULL.energy);
    let mut death = [0; DeathBody::BODY_LEN];
    DeathBody {
        victim: FIRST_HERO_ACTOR,
        source: FIRST_HERO_ACTOR + 1,
    }
    .write_body(&mut death)
    .unwrap();
    let respawn = ActorRespawnBody {
        actor: FIRST_HERO_ACTOR,
        position: [1., 0., 2.],
    };
    let mut model = WireClientModel::default();
    let pools = |model: &WireClientModel| {
        let actor = &model.actors[&FIRST_HERO_ACTOR];
        (actor.life, actor.hp, actor.energy)
    };
    model.ingest(&[spawn.encode()], 0);
    model.ingest(&[Message::known(Opcode::ActorDeath, death)], 1);
    assert_eq!(pools(&model), (ClientLifeState::Dying, 0., 40.));
    model.ingest(&[respawn.encode_padded()], 2);
    assert_eq!(
        pools(&model),
        (ClientLifeState::Alive, FULL.hp, FULL.energy)
    );
}

#[test]
fn skaarf_burn_replacement_moves_the_grant_to_the_new_wire_instance() {
    let mut model = declared_hero();
    let burn = BuffDefinition::SkaarfBurn;
    let refresh = Some(BuffExtras {
        stacks: 0,
        words: [0; 4],
    });
    model.ingest(&[grant(burn, 100, 4.)], 0);
    model.ingest(&[grant_with_extras(burn, 101, 4., refresh)], 6);
    let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
    assert_eq!(buffs.len(), 1);
    assert_eq!(buffs[&101].wire_instance, 101);
    assert_eq!(buffs[&101].stacks, 0);
}

#[test]
fn core_charge_increments_follow_the_renewed_handle_across_deliveries() {
    use halcyon_protocol::BuffMutation;
    let mut model = declared_hero();
    let cost = BuffDefinition::AlphaCoreOverloadStacksDebuff;
    let change = |change| {
        BuffMutation {
            target: FIRST_HERO_ACTOR,
            instance: 9189,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    model.ingest(&[grant(cost, 9189, 8.)], 0);
    model.ingest(&[change(BuffChange::Duration(8.))], 8 * TICK_HZ);
    model.ingest(&[grant(cost, 9422, 8.)], 8 * TICK_HZ);
    let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
    assert_eq!(buffs.len(), 1);
    assert_eq!(buffs[&9189].stacks, 2);
    model.ingest(&[change(BuffChange::Cancel)], 8 * TICK_HZ + 4);
    assert!(model.actors[&FIRST_HERO_ACTOR].buffs.is_empty());
}

#[test]
fn baron_shots_leave_only_the_periodic_tube_controller() {
    let mut model = declared_hero();
    let tubes = BuffDefinition::BaronPerkAAlternateTubes;
    let controller = periodic_instance(tubes, 1);
    let extended = Some(BuffExtras {
        stacks: 1,
        words: [0, 0, 1, 0],
    });
    model.ingest(
        &[
            grant_with_extras(tubes, controller, -1., extended),
            grant(tubes, 30_000, -1.),
            grant_with_extras(tubes, 30_001, -1., extended),
        ],
        0,
    );
    let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
    assert_eq!(buffs.len(), 1);
    assert_eq!(buffs[&controller].extras, extended);
    let mut bare = declared_hero();
    bare.ingest(&[grant_with_extras(tubes, 30_001, -1., extended)], 1);
    assert!(bare.actors[&FIRST_HERO_ACTOR].buffs.is_empty());
}

#[test]
fn compact_increments_stack_on_the_original_controller_up_to_capacity() {
    for (definition, capacity) in [
        (
            BuffDefinition::BaptistePerkSoulStacks,
            u32::from(halcyon_sim::REAP_CAPACITY),
        ),
        (
            BuffDefinition::AmaelEmpowerMeter,
            halcyon_data::ability_profiles::AMAEL_PUMP_HITS,
        ),
    ] {
        let mut model = declared_hero();
        let controller = periodic_instance(definition, 1);
        let empty = Some(BuffExtras {
            stacks: 0,
            words: [0; 4],
        });
        model.ingest(&[grant_with_extras(definition, controller, -1., empty)], 0);
        for count in 1..=capacity + 1 {
            model.ingest(&[grant(definition, 30_000 + count, -1.)], u64::from(count));
            let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
            assert_eq!(buffs.len(), 1);
            assert_eq!(buffs[&controller].stacks, count.min(capacity));
        }
    }
}

#[test]
fn peacemaker_keeps_the_first_grant_until_the_clip_is_empty() {
    for (definition, capacity, increment) in [
        (BuffDefinition::CaineAmmoPerk, 6, 3),
        (BuffDefinition::CaineAmmoPerkTalent, 12, 6),
    ] {
        let mut model = declared_hero();
        let ammo = |instance, duration, stacks| {
            grant_with_extras(
                definition,
                instance,
                duration,
                Some(BuffExtras {
                    stacks,
                    words: [0; 4],
                }),
            )
        };
        let balance = |count| {
            halcyon_protocol::BuffStack {
                target: FIRST_HERO_ACTOR,
                instance: 2000,
                count,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let check = |model: &WireClientModel, anchor, rounds: u16| {
            let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
            assert_eq!(buffs.len(), 1);
            assert_eq!(buffs[&anchor].stacks, u32::from(rounds));
            assert_eq!(buffs[&anchor].expires, None);
        };
        model.ingest(&[ammo(2000, -1., capacity)], 0);
        model.ingest(&[ammo(2001, f32::INFINITY, increment)], 1);
        check(&model, 2000, capacity);
        model.ingest(&[balance(2), ammo(2002, f32::INFINITY, increment)], 2);
        check(&model, 2000, 2 + increment);
        model.ingest(&[ammo(2003, -1., capacity)], 3);
        check(&model, 2000, capacity);
        model.ingest(&[balance(0)], 4);
        assert!(model.actors[&FIRST_HERO_ACTOR].buffs.is_empty());
        model.ingest(&[ammo(2004, f32::INFINITY, increment)], 5);
        check(&model, 2004, increment);
    }
}

#[tokio::test]
async fn baron_spectator_keeps_the_rewritten_opening_controller_across_shots() {
    let (rooms, id, shared, _, _) = confirm_seeded_solo_room(
        KnownQueue::SoloBots.as_str(),
        Some(["Baron", "Idris", "Sanfeng", "Ringo", "Ardan", "Gwen"]),
        None,
        Some(FIRST_SEED),
    );
    let (_socket, history) = rooms.attach_test_spectator(id).await;
    let tubes = BuffDefinition::BaronPerkAAlternateTubes;
    let mut model = WireClientModel::default();
    let handles = |model: &WireClientModel| {
        model.actors[&FIRST_HERO_ACTOR]
            .buffs
            .values()
            .filter(|b| b.prefix.definition == tubes.as_raw())
            .map(|b| b.prefix.instance)
            .collect::<Vec<_>>()
    };
    model.ingest(&history.lock().unwrap().frames[0].batch, 0);
    let [controller] = handles(&model)[..] else {
        panic!("missing spectator tube controller")
    };
    assert_ne!(controller, periodic_instance(tubes, 1));
    let mut room = shared.lock().unwrap();
    room.world.tick += 1;
    room.publish_observers(&[
        grant(tubes, 30_000, -1.),
        grant_with_extras(
            tubes,
            30_001,
            -1.,
            Some(BuffExtras {
                stacks: 1,
                words: [0, 0, 1, 0],
            }),
        ),
    ]);
    let history = history.lock().unwrap();
    let shots = &history.frames.back().unwrap().batch;
    assert_eq!(shots.len(), 2);
    model.ingest(shots, room.world.tick);
    assert_eq!(handles(&model), [controller]);
    model.ingest(
        &[Message::actor_death(FIRST_HERO_ACTOR, FIRST_HERO_ACTOR)],
        room.world.tick,
    );
    assert_eq!(handles(&model), [controller]);
}

#[tokio::test]
async fn modern_learn_delivers_glaive_rank_and_crit_delta_to_the_owner() {
    for queue in [KnownQueue::BlitzBotsSolo, KnownQueue::SoloBots] {
        let (rooms, _, shared, _, _) = confirm_seeded_solo_room(
            queue.as_str(),
            Some(["Glaive", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]),
            None,
            Some(FIRST_SEED),
        );
        let mut client = Client::from_room(queue, rooms, shared);
        let source = {
            let mut room = client.room.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [0; 3]);
            room.world.entities.set_skill_points(0, 1);
            room.world.entities[0].id
        };
        client.step(&[(source, Command::Learn(AbilitySlot::B))]);
        let operand = crate::abilities::catalog::learn_operand(
            EntityTemplate::Glaive.as_raw(),
            AbilitySlot::B,
        )
        .unwrap();
        let rank = Message::ability_learned(FIRST_HERO_ACTOR, operand.into());
        let batch = &client.history.last().unwrap().1;
        assert_eq!(batch.iter().filter(|m| **m == rank).count(), 1, "{queue:?}");
        let index = batch.iter().position(|m| *m == rank).unwrap();
        let delta = &batch[index + 1];
        assert!(delta.is(Opcode::ModifyActorAttribute));
        let crit = AttributeChange::read_exact_or_padded(&delta.body).unwrap();
        assert_eq!(crit.actor, FIRST_HERO_ACTOR);
        assert_eq!(
            crit.index,
            halcyon_sim::NativeItemStat::CritChance.wire_index()
        );
        assert_eq!(crit.value, 0.1);
    }
}

#[tokio::test]
async fn aral_learning_skedaddle_replaces_gwens_travel_controller_across_seek_and_rejoin() {
    let seed = HEROES.iter().position(|&hero| hero == "Gwen").unwrap() as u64;
    let mut client = Client::open(KnownQueue::CasualAral, seed);
    let source = client.room.lock().unwrap().world.entities[0].id;
    let mut bare = Spectator::open(&mut client.room.lock().unwrap(), &[0], false);
    let travel = |model: &WireClientModel| {
        model.actors[&FIRST_HERO_ACTOR]
            .buffs
            .values()
            .filter(|b| {
                matches!(
                    BuffDefinition::from_raw(b.prefix.definition),
                    Some(BuffDefinition::GwenBTravel | BuffDefinition::GwenTravel)
                )
            })
            .map(|b| (b.prefix.definition, b.prefix.instance))
            .collect::<Vec<_>>()
    };
    let controller = |def: BuffDefinition| [(def.as_raw(), periodic_instance(def, source))];
    assert_eq!(
        travel(&client.model),
        controller(BuffDefinition::GwenBTravel)
    );
    client.step(&[(source, Command::Learn(AbilitySlot::B))]);
    let learned = controller(BuffDefinition::GwenTravel);
    assert_eq!(travel(&client.model), learned);
    bare.drain(client.room.lock().unwrap().world.tick);
    assert_eq!(travel(&bare.model), learned);
    let (_, seek) = client.keyframe_models();
    assert_eq!(travel(&seek), learned);
    client.disconnect();
    client.connect();
    assert_eq!(travel(&client.model), learned);
}

#[test]
fn impact_spends_barrier_then_fortifies_half_the_remainder() {
    for (barrier, fortified, remaining) in [
        (0., 40., (0., 30., 90.)),
        (8., 40., (0., 34., 94.)),
        (8., 3., (0., 0., 91.)),
        (25., 40., (5., 40., 100.)),
    ] {
        let mut model = declared_hero();
        let actor = model.actors.get_mut(&FIRST_HERO_ACTOR).unwrap();
        (actor.barrier, actor.fortified) = (barrier, fortified);
        actor.impact(-20.);
        assert_eq!((actor.barrier, actor.fortified, actor.hp), remaining);
    }
}

#[test]
fn death_clears_local_effects_but_preserves_respawn_grants() {
    for (death, remaining) in [
        (
            Message::actor_death(FIRST_HERO_ACTOR, FIRST_HERO_ACTOR + 1),
            vec![3, 4],
        ),
        // `0x0431` alone does nothing to a living actor.
        (
            ActorDeadBody {
                actor: FIRST_HERO_ACTOR,
            }
            .encode_padded(),
            vec![1, 2, 3, 4],
        ),
    ] {
        let mut model = declared_hero();
        model.ingest(
            &[
                grant(BuffDefinition::Stunned, 1, 3.),
                grant(BuffDefinition::IdrisABarrier, 2, -1.),
                grant(BuffDefinition::Invulnerable, 3, 5.),
                grant(BuffDefinition::IdrisPerkWeaponPath, 4, -1.),
                death,
            ],
            1,
        );
        assert_eq!(
            model.actors[&FIRST_HERO_ACTOR]
                .buffs
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            remaining
        );
    }
}

#[tokio::test]
async fn sanfeng_fortified_health_survives_rejoin_and_spectator_attach_without_a_husk_buff() {
    let queue = KnownQueue::SoloBots;
    let (rooms, id, room, _, _) = confirm_seeded_solo_room(
        queue.as_str(),
        Some(["Sanfeng", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]),
        None,
        Some(FIRST_SEED),
    );
    let mut client = Client::from_room(queue, rooms, room);
    {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let actor = room.world.entities[0].id;
        room.world
            .command(
                actor,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
    }
    for _ in 0..TICK_HZ {
        client.step(&[]);
        if client.model.actors[&FIRST_HERO_ACTOR].fortified > 0. {
            break;
        }
    }
    let fortified = client.model.actors[&FIRST_HERO_ACTOR].fortified;
    assert!(fortified > 0.);
    let check = |batch: &[Message]| {
        let mut snapshot = WireClientModel::default();
        snapshot.ingest(batch, 0);
        assert_eq!(snapshot.actors[&FIRST_HERO_ACTOR].fortified, fortified);
        assert!(!batch.iter().any(|m| matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.target == FIRST_HERO_ACTOR
                && b.prefix.definition == BuffDefinition::ItemSlumberingHuskFortifiedHealth.as_raw()
        )));
    };
    client.disconnect();
    let opening = client.history.len();
    client.connect();
    check(&client.history[opening].1);
    let (_socket, history) = client.rooms.attach_test_spectator(id).await;
    check(&history.lock().unwrap().frames[0].batch);
}

#[tokio::test]
async fn blackfeather_spectator_restores_rose_offensive_until_early_cancellation() {
    let (rooms, room) = aral_room(FIRST_SEED);
    let (id, actor) = {
        let mut room = room.lock().unwrap();
        room.world
            .select_hero(0, "Blackfeather", GameData::builtin())
            .unwrap();
        room.picks[0].name = "Blackfeather".into();
        room.world.enable_builtin_hero_kits();
        (room.id, room.world.entities[0].id)
    };
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world.entities.set_ability_ranks(0, [3, 3, 1]);
        room.world.entities.set_energy(0, 400.);
        room.world
            .command(
                actor,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 4., y: 4. }),
                },
            )
            .unwrap();
    }
    let defense = BuffDefinition::BlackfeatherUltBonusDefense.as_raw();
    let live = (0..TICK_HZ)
        .find_map(|_| {
            client.step(&[]);
            client.model.actors[&FIRST_HERO_ACTOR]
                .buffs
                .values()
                .find(|b| b.prefix.definition == defense)
                .copied()
        })
        .expect("Rose Offensive must grant bonus defense");
    client.step(&[]);
    let (_socket, history) = client.rooms.attach_test_spectator(id).await;
    {
        let history = history.lock().unwrap();
        let grants: Vec<_> = history.frames[0]
            .batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == FIRST_HERO_ACTOR && b.prefix.definition == defense =>
                {
                    Some(b.prefix)
                }
                _ => None,
            })
            .collect();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].instance, live.wire_instance);
        assert!(grants[0].duration() > 0. && grants[0].duration() < live.prefix.duration());
    }
    // Spending the pool before its deadline must cancel the same grant.
    {
        let mut room = client.room.lock().unwrap();
        let pool = room.world.entities.shield_state(0).fortified_health;
        assert!(pool > 0.);
        room.world.apply_true_damage(actor, pool * 2.);
    }
    client.step(&[]);
    assert!(
        history
            .lock()
            .unwrap()
            .frames
            .iter()
            .skip(1)
            .flat_map(|f| &f.batch)
            .any(|m| {
                m.is(Opcode::CancelBuff)
                    && m.buff_mutation().is_some_and(|cancel| {
                        cancel.target == FIRST_HERO_ACTOR && cancel.instance == live.wire_instance
                    })
            })
    );
}

#[tokio::test]
async fn skye_barrage_hit_preserves_the_running_target_lock() {
    let (_rooms, _, shared, _player, _) = crate::protocol_invariants_tests::confirm_solo_room(
        "5v5_bots_solo",
        Some(["Skye", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]),
        None,
    );
    let mut room = shared.lock().unwrap();
    room.world.tick = 30 * TICK_HZ;
    let (source, target) = room.setup_skye_duel(5);
    let victim = u32::from(wire_id(target));
    let is_lock = |p: BuffPrefix| {
        p.definition == BuffDefinition::SkyeLockedOnTarget.as_raw()
            && p.source == u32::from(wire_id(source))
            && p.target == victim
    };
    let mut spectator = Spectator::open(&mut room, &[0, 5], true);
    room.world.command(source, Command::Attack(target)).unwrap();
    let lock = (0..TICK_HZ)
        .find_map(|_| {
            room.tick_capturing_events();
            spectator.drain(room.world.tick);
            spectator.model.actors[&victim]
                .buffs
                .values()
                .find(|b| is_lock(b.prefix))
                .copied()
        })
        .expect("basic attack must grant the lock");
    room.world.command(source, Command::Stop).unwrap();
    let aim = room.world.entities.position(5);
    room.world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let hit = (0..TICK_HZ).any(|_| {
        room.tick_capturing_events();
        let batch = spectator.drain(room.world.tick);
        batch.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if is_lock(b.prefix) && b.prefix.duration() == 0. && b.extras.is_some_and(|e| e.stacks == 0)))
    });
    assert!(hit, "Forward Barrage must hit the locked target");
    let active = &spectator.model.actors[&victim].buffs[&lock.prefix.instance];
    assert!(lock.expires.is_some_and(|end| end > room.world.tick));
    assert_eq!(active.expires, lock.expires);
    assert_eq!(active.stacks, lock.stacks);
    assert_eq!(active.extras, lock.extras);
}

#[test]
fn skye_refresh_keeps_the_first_lock_until_the_dead_targets_indicator_is_cancelled() {
    use BuffDefinition::{SkyeHardLockIndicator, SkyeLockedOnTarget};
    let mut model = declared_hero();
    let lock = 9154;
    let indicator = 9156;
    let cancel = halcyon_protocol::BuffMutation {
        target: FIRST_HERO_ACTOR,
        instance: indicator,
        change: BuffChange::Cancel,
        padding: &[],
    }
    .to_message()
    .unwrap();
    model.ingest(
        &[
            grant(SkyeLockedOnTarget, lock, 4.),
            grant(SkyeHardLockIndicator, indicator, -1.),
        ],
        0,
    );
    model.ingest(&[grant(SkyeLockedOnTarget, 9200, 4.)], TICK_HZ);
    let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
    assert_eq!(buffs.len(), 2);
    assert_eq!(buffs[&lock].expires, Some(5 * TICK_HZ));
    let mut living = model.clone();
    living.ingest(std::slice::from_ref(&cancel), 2 * TICK_HZ);
    assert!(living.actors[&FIRST_HERO_ACTOR].buffs.contains_key(&lock));
    model.ingest(
        &[
            Message::actor_death(FIRST_HERO_ACTOR, FIRST_HERO_ACTOR + 1),
            cancel,
        ],
        2 * TICK_HZ,
    );
    assert!(model.actors[&FIRST_HERO_ACTOR].buffs.is_empty());
}

#[test]
fn client_owned_attack_replacements_end_with_their_buff() {
    for (definition, keys) in [
        (
            BuffDefinition::LanceEmpoweredAutoattackAvailable,
            [8, 9, 10],
        ),
        (BuffDefinition::RonaSecondHitAvailable, [10, 11, 12]),
    ] {
        let mut live = declared_hero();
        let instance = 42;
        let mut opening = vec![grant(definition, instance, 1.)];
        let recast_key = 1;
        opening.extend(keys.into_iter().chain([recast_key]).map(|key| {
            OverrideAbilityBody {
                actor: FIRST_HERO_ACTOR,
                key,
                replacement: 3,
                flag: 0,
            }
            .encode_padded()
        }));
        live.ingest(&opening, 0);
        let end = |change| {
            halcyon_protocol::BuffMutation {
                target: FIRST_HERO_ACTOR,
                instance,
                change,
                padding: &[],
            }
            .to_message()
            .unwrap()
        };
        for (tick, batch) in [
            (1, vec![end(BuffChange::Cancel)]),
            (1, vec![end(BuffChange::Timeout)]),
            (
                1,
                vec![Message::actor_death(FIRST_HERO_ACTOR, FIRST_HERO_ACTOR + 1)],
            ),
            (TICK_HZ + EXPIRY_SLACK_TICKS + 1, vec![]),
        ] {
            let mut model = live.clone();
            model.ingest(&batch, tick);
            assert_eq!(
                model.actors[&FIRST_HERO_ACTOR].ability_overrides,
                BTreeMap::from([(recast_key, 3)]),
                "{definition:?} at tick {tick}"
            );
        }

        // During the expiry-slack window after a natural timeout, compare() must
        // not flag the still-retained client-owned overrides against a fresh rejoin,
        // while active grants and unrelated overrides must still fail if missing.
        let mut active_only = live.clone();
        active_only
            .actors
            .get_mut(&FIRST_HERO_ACTOR)
            .unwrap()
            .ability_overrides
            .remove(&recast_key);
        let rejoin = declared_hero();
        assert!(
            compare(&active_only, &rejoin, 1)
                .iter()
                .any(|m| m.field == Field::AbilityOverrides),
            "{definition:?}: missing active overrides must be flagged"
        );
        let mut after_timeout = active_only.clone();
        after_timeout.ingest(&[], TICK_HZ + EXPIRY_SLACK_TICKS);
        assert!(
            compare(&after_timeout, &rejoin, TICK_HZ + EXPIRY_SLACK_TICKS).is_empty(),
            "{definition:?}: expired client-owned overrides within slack must match rejoin"
        );
        assert!(
            compare(&live, &rejoin, TICK_HZ + EXPIRY_SLACK_TICKS)
                .iter()
                .any(|m| m.field == Field::AbilityOverrides),
            "{definition:?}: unrelated override key must still be flagged"
        );
    }
}

#[test]
fn a_short_remaining_duration_still_matches_the_original_grant() {
    let mut live = declared_hero();
    let mut restored = live.clone();
    let tick = 2 * TICK_HZ;
    live.ingest(&[grant(BuffDefinition::SawRoadieRun, 1, 3.)], 0);
    assert_eq!(compare(&live, &restored, tick).len(), 1);
    restored.ingest(&[grant(BuffDefinition::SawRoadieRun, 1, 1.)], tick);
    assert!(compare(&live, &restored, tick).is_empty());
}

#[test]
fn persistent_grants_require_the_same_instance_but_timed_auras_can_overlap() {
    let mut live = declared_hero();
    let mut restored = live.clone();
    let aura = |id, seconds| grant(BuffDefinition::Slow, id, seconds);
    live.ingest(&[aura(1, 5.), aura(2, 4.)], 1);
    restored.ingest(&[aura(3, 5.)], 1);
    assert!(compare(&live, &restored, 1).is_empty());
    live.ingest(&[aura(4, -1.)], 1);
    restored.ingest(&[aura(5, -1.)], 1);
    assert!(
        compare(&live, &restored, 1)
            .iter()
            .any(|m| m.field == Field::Buff(BuffDefinition::Slow.as_raw()))
    );
}

#[test]
#[should_panic(expected = "changed handle")]
fn reconnect_rejects_a_remapped_persistent_wire_handle() {
    let mut live = declared_hero();
    let mut restored = live.clone();
    let effect = |id| grant(BuffDefinition::IdrisPerkWeaponPath, id, -1.);
    let internal = [effect(100_000)];
    live.ingest_delivery(&internal, &[effect(7000)], 1);
    restored.ingest_delivery(&internal, &[effect(7001)], 2);
    restored.assert_restored_handles(&live);
}

#[tokio::test]
async fn lance_strafe_rejoin_and_spectator_attach_keep_the_first_live_handle_until_loss() {
    let seed = HEROES.iter().position(|&hero| hero == "Lance").unwrap() as u64;
    let mut client = Client::open(KnownQueue::CasualAral, seed);
    let (id, source, target) = {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(1, Position { x: 1.5, y: 4. });
        (
            room.id,
            room.world.entities[0].id,
            room.world.entities[1].id,
        )
    };
    let stance = |model: &WireClientModel| {
        model.actors[&FIRST_HERO_ACTOR]
            .buffs
            .values()
            .find(|b| b.prefix.definition == BuffDefinition::LanceCircleStrafing.as_raw())
            .copied()
    };
    let stance_id = |m: &Message| match m.fields() {
        Ok(Fields::BuffApplication(b))
            if b.prefix.target == FIRST_HERO_ACTOR
                && b.prefix.definition == BuffDefinition::LanceCircleStrafing.as_raw() =>
        {
            Some(b.prefix.instance)
        }
        _ => None,
    };
    client.step(&[(source, Command::Attack(target))]);
    let first = (0..TICK_HZ)
        .find_map(|_| {
            client.step(&[]);
            stance(&client.model)
        })
        .expect("Lance must establish the stance");
    // A refresh advertises a new handle, but interruptions still use the first
    // one even after the initial application would have expired.
    for _ in client.history.last().unwrap().0..first.expires.unwrap() + TICK_HZ {
        client.step(&[]);
    }
    client.step(&[(source, Command::Stop)]);
    let mut grants = BTreeSet::new();
    for instance in client
        .history
        .iter()
        .flat_map(|(_, batch)| batch)
        .filter_map(stance_id)
    {
        assert!(
            grants.insert(instance),
            "reused live Lance grant {instance}"
        );
    }
    assert!(grants.len() > 1);
    let live = stance(&client.model).expect("basic attacks must refresh the stance");
    assert_eq!(live.wire_instance, first.wire_instance);
    assert!(live.expires > first.expires);
    assert_eq!(
        live.extras.unwrap().words,
        [0, 0, wire_id(target).into(), 0]
    );
    client.disconnect();
    client.connect();
    let (_socket, history) = client.rooms.attach_test_spectator(id).await;
    let mut observer = WireClientModel::default();
    {
        let history = history.lock().unwrap();
        let opening = &history.frames[0];
        observer.ingest(&opening.batch, opening.tick);
    }
    for model in [&client.model, &observer] {
        let restored = stance(model).expect("snapshot must restore Lance's stance");
        assert_eq!(restored.wire_instance, first.wire_instance);
        assert_eq!(restored.extras, live.extras);
        assert_eq!(restored.expires, live.expires);
        assert!(restored.prefix.duration() < first.prefix.duration());
    }
    // The spectator keeps watching while the seat reconnects with the
    // target in fog. Restore sight before the next range check.
    client.disconnect();
    {
        let mut room = client.room.lock().unwrap();
        room.world
            .entities
            .set_position(1, Position { x: 50., y: 4. });
        room.world.clear_attack_reveal(target);
        assert!(!room.world.visible_index(room.world.entities[0].team, 1));
    }
    client.connect();
    assert!(stance(&client.model).is_none());
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 1.5, y: 4. });
    client.step(&[(source, Command::Attack(target))]);
    for _ in 0..2 * TICK_HZ {
        if stance(&client.model).is_some() {
            break;
        }
        client.step(&[]);
    }
    let resumed = stance(&client.model).expect("first visible swing must restore the stance");
    assert_eq!(resumed.wire_instance, first.wire_instance);
    assert!(resumed.expires > live.expires);
    {
        let history = history.lock().unwrap();
        let refresh = history
            .frames
            .iter()
            .skip(1)
            .flat_map(|f| &f.batch)
            .find_map(stance_id);
        assert_ne!(
            refresh.expect("spectator must see the refresh"),
            first.wire_instance
        );
    }
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 12., y: 4. });
    // Lance checks lock range on the 100 ms update.
    for _ in 0..TICK_HZ / 10 {
        client.step(&[]);
    }
    assert!(stance(&client.model).is_none());
    assert!(
        client
            .history
            .iter()
            .rev()
            .take((TICK_HZ / 10) as usize)
            .flat_map(|(_, batch)| batch)
            .any(|m| {
                m.is(Opcode::CancelBuff)
                    && m.buff_mutation().is_some_and(|cancel| {
                        cancel.target == FIRST_HERO_ACTOR
                            && cancel.instance == resumed.prefix.instance
                    })
            })
    );
    let history = history.lock().unwrap();
    for frame in history.frames.iter().skip(1) {
        observer.ingest(&frame.batch, frame.tick);
    }
    assert!(stance(&observer).is_none());
}

fn blitz_client_with_dead_hero(hero: &str) -> Client {
    let queue = KnownQueue::BlitzBotsSolo;
    let roster = [hero, "Gwen", "Catherine", "Lance", "Malene", "Tony"];
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(1));
    let mut client = Client::from_room(queue, rooms, room);
    let (killer, victim) = {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        let enemy = heroes(&room)
            .find(|&i| room.world.entities[i].team != room.world.entities[0].team)
            .unwrap();
        let actors = &mut room.world.entities;
        for seat in 0..6 {
            actors[seat].bot = false;
        }
        actors.set_position(0, Position { x: 0., y: 0. });
        actors.set_position(enemy, Position { x: 1., y: 0. });
        actors.set_hp(0, 1.);
        (actors[enemy].id, actors[0].id)
    };
    client.step(&[(killer, Command::Attack(victim))]);
    for _ in 0..3 * TICK_HZ {
        if !client.model.actors[&FIRST_HERO_ACTOR].life.is_alive() {
            break;
        }
        client.step(&[]);
    }
    assert!(!client.model.actors[&FIRST_HERO_ACTOR].life.is_alive());
    client
}

#[tokio::test]
async fn blitz_seek_declares_dead_idris_with_zero_hp() {
    let mut client = blitz_client_with_dead_hero("Idris");
    client.step(&[]);
    let room = client.room.lock().unwrap();
    let frame =
        keyframe::Snapshot::capture(&room, 0, room.world.tick).render_timeline(&client.history);
    let mut declarations = frame
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .filter(|hero| hero.actor == FIRST_HERO_ACTOR);
    let idris = declarations.next().expect("dead Idris in Blitz checkpoint");
    assert_ne!(idris.death_state, HeroDeathState::Alive);
    assert_eq!(idris.hp, 0.);
    assert!(declarations.next().is_none());
}

#[tokio::test]
async fn blitz_seek_requires_dead_amaels_observed_meter() {
    let mut client = blitz_client_with_dead_hero("Amael");
    client.step(&[]);
    let tick = client.room.lock().unwrap().world.tick;
    let meter = BuffDefinition::AmaelEmpowerMeter.as_raw();
    let (expected, mut actual) = client.keyframe_models();
    let check_meter = |model: &WireClientModel| {
        compare(&expected, model, tick)
            .into_iter()
            .find(|m| m.actor == FIRST_HERO_ACTOR && m.field == Field::Buff(meter))
    };
    let actor = &actual.actors[&FIRST_HERO_ACTOR];
    assert!(!actor.life.is_alive());
    assert!(actor.buffs.values().any(|b| b.prefix.definition == meter));
    assert!(check_meter(&actual).is_none());
    actual
        .actors
        .get_mut(&FIRST_HERO_ACTOR)
        .unwrap()
        .retain_buffs(|b| b.prefix.definition != meter);
    assert!(check_meter(&actual).is_some());
}

#[tokio::test]
async fn blitz_dead_idris_rejoins_with_the_same_passive_controllers() {
    use BuffDefinition as Def;
    let mut client = blitz_client_with_dead_hero("Idris");
    let controllers = |client: &Client| {
        let actor = &client.model.actors[&FIRST_HERO_ACTOR];
        assert!(!actor.life.is_alive());
        [
            Def::IdrisPassiveBehaviors,
            Def::IdrisStamina,
            Def::IdrisPathHandler,
            Def::ItemTravel,
            Def::BlitzRegeneration,
        ]
        .map(|def| {
            let mut buffs = actor
                .buffs
                .values()
                .filter(|b| b.prefix.definition == def.as_raw());
            let buff = buffs.next().unwrap_or_else(|| panic!("missing {def:?}"));
            assert!(hero_passives::persists_through_death(buff.prefix));
            assert!(buffs.next().is_none(), "duplicate {def:?}");
            (buff.prefix, buff.wire_instance)
        })
    };
    let live = controllers(&client);
    client.disconnect();
    client.connect();
    assert_eq!(controllers(&client), live);
}

#[tokio::test]
async fn blitz_rejoin_declares_tonys_live_barrier_cooldown_once() {
    let seed = HEROES.iter().position(|&hero| hero == "Tony").unwrap() as u64;
    let mut client = Client::open(KnownQueue::BlitzBotsSolo, seed);
    let (attacker, tony) = {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        let enemy = heroes(&room)
            .find(|&i| room.world.entities[i].team != room.world.entities[0].team)
            .unwrap();
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        room.world
            .entities
            .set_position(enemy, Position { x: 1., y: 0. });
        (room.world.entities[enemy].id, room.world.entities[0].id)
    };
    let cooldown = |client: &Client| {
        client.model.actors[&FIRST_HERO_ACTOR]
            .buffs
            .values()
            .filter(|b| b.prefix.definition == BuffDefinition::TonyPerkBarrierControl.as_raw())
            .map(|b| b.wire_instance)
            .collect::<Vec<_>>()
    };
    client.step(&[(attacker, Command::Attack(tony))]);
    for _ in 0..3 * TICK_HZ {
        if !cooldown(&client).is_empty() {
            break;
        }
        client.step(&[]);
    }
    let live = cooldown(&client);
    assert_eq!(live.len(), 1);
    client.disconnect();
    let opening = client.history.len();
    client.connect();
    let grants = client.history[opening]
        .1
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == FIRST_HERO_ACTOR
                    && b.prefix.definition == BuffDefinition::TonyPerkBarrierControl.as_raw() =>
            {
                Some(b.prefix.instance)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1);
    assert_eq!(cooldown(&client), live);
}

/// An allied Baron watches Idris in seat 2 throw the Chakram.
fn aral_ally_of_throwing_idris() -> (Client, u32) {
    let seed = HEROES.iter().position(|&hero| hero == "Baron").unwrap() as u64;
    let mut client = Client::open(KnownQueue::CasualAral, seed);
    let idris = client.room.lock().unwrap().world.entities[2].id;
    assert_eq!(
        client.model.actors[&u32::from(wire_id(idris))].template,
        u32::from(EntityTemplate::Idris as u16)
    );
    client.step(&[(idris, Command::Learn(AbilitySlot::B))]);
    for _ in 0..2 * TICK_HZ {
        if stamina_pause(&client, idris).is_some() {
            break;
        }
        let position = client.room.lock().unwrap().world.entities.position(2);
        let target = CastTarget::Point(Position {
            x: position.x + 3.,
            y: position.y,
        });
        let slot = AbilitySlot::B;
        client.step(&[(idris, Command::Cast { slot, target })]);
    }
    (client, idris)
}

fn stamina_pause(client: &Client, idris: u32) -> Option<(u32, f32)> {
    client.model.actors[&u32::from(wire_id(idris))]
        .buffs
        .values()
        .find(|b| b.prefix.definition == BuffDefinition::IdrisStaminaPaused.as_raw())
        .map(|b| (b.wire_instance, b.prefix.duration()))
}

#[tokio::test]
async fn aral_ally_rejoins_with_the_rest_of_idris_stamina_pause() {
    let (mut client, idris) = aral_ally_of_throwing_idris();
    let (instance, granted) = stamina_pause(&client, idris).unwrap();
    assert!((granted - 2.2).abs() < 0.001, "{granted}");
    for _ in 0..TICK_HZ / 2 {
        client.step(&[]);
    }
    client.disconnect();
    client.connect();
    let (resumed, left) = stamina_pause(&client, idris).unwrap();
    assert_eq!(resumed, instance);
    assert!((left - 1.7).abs() < 0.06, "{left}");
    for _ in 0..2 * TICK_HZ {
        client.step(&[]);
    }
    client.disconnect();
    client.connect();
    assert_eq!(stamina_pause(&client, idris), None);
}

#[tokio::test]
async fn aral_ally_rejoin_omits_the_stamina_pause_of_a_dead_idris() {
    let (mut client, idris) = aral_ally_of_throwing_idris();
    assert!(stamina_pause(&client, idris).is_some());
    let enemy = {
        let mut room = client.room.lock().unwrap();
        let entities = &mut room.world.entities;
        entities.set_position(2, Position { x: 0., y: 0. });
        entities.set_position(1, Position { x: 1., y: 0. });
        entities.set_hp(2, 1.);
        entities[1].id
    };
    client.step(&[(enemy, Command::Attack(idris))]);
    let actor = u32::from(wire_id(idris));
    // The grant would otherwise last 44 ticks.
    for _ in 0..3 * TICK_HZ / 2 {
        if !client.model.actors[&actor].life.is_alive() {
            break;
        }
        client.step(&[]);
    }
    assert!(!client.model.actors[&actor].life.is_alive());
    client.disconnect();
    client.connect();
    assert_eq!(stamina_pause(&client, idris), None);
}

fn observed_bars(client: &Client) -> [f32; 2] {
    let actor = &client.model.actors[&FIRST_HERO_ACTOR];
    [actor.hp, actor.energy]
}

fn server_bars(client: &Client) -> [f32; 2] {
    let vitals = client.room.lock().unwrap().world.entities.vitals(0);
    [vitals.hp, vitals.energy]
}

fn assert_same_bars(actual: [f32; 2], expected: [f32; 2]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }
}

#[tokio::test]
async fn rise_rejoin_inside_a_second_counts_each_regeneration_once() {
    let open = || {
        let mut client = Client::open(KnownQueue::SoloBots, FIRST_SEED);
        {
            let mut room = client.room.lock().unwrap();
            for index in heroes(&room).collect::<Vec<_>>() {
                room.world.entities[index].bot = false;
            }
            let entities = &mut room.world.entities;
            entities.set_position(0, Position { x: 0., y: 0. });
        }
        client.step(&[]);
        while !client
            .room
            .lock()
            .unwrap()
            .world
            .tick
            .is_multiple_of(TICK_HZ)
        {
            client.step(&[]);
        }
        {
            let mut room = client.room.lock().unwrap();
            let vitals = room.world.entities.vitals(0);
            room.world.entities.set_hp(0, vitals.max_hp / 2.);
            room.world.entities.set_energy(0, vitals.max_energy / 2.);
        }
        // Setting the bars directly sends nothing, so start from a snapshot.
        client.disconnect();
        client.connect();
        client
    };
    let (mut continuous, mut rejoined) = (open(), open());
    assert_same_bars(observed_bars(&continuous), server_bars(&continuous));
    for _ in 0..TICK_HZ / 2 {
        continuous.step(&[]);
        rejoined.step(&[]);
    }
    rejoined.disconnect();
    rejoined.connect();
    // 5v5 Sovereign's Rise applies natural regeneration directly at 1 Hz
    // (matching retail c65272bb), so mid-second rejoined and continuous clients
    // both match the server exactly before receiving the whole-second pulse once.
    assert_same_bars(observed_bars(&rejoined), server_bars(&rejoined));
    assert_same_bars(observed_bars(&rejoined), observed_bars(&continuous));
    for _ in 0..TICK_HZ / 2 {
        continuous.step(&[]);
        rejoined.step(&[]);
    }
    assert_same_bars(observed_bars(&rejoined), server_bars(&rejoined));
    assert_same_bars(observed_bars(&continuous), server_bars(&continuous));
}

/// Run one tick as if a command had just produced `event`.
fn inject(client: &mut Client, event: CombatEvent) {
    let mut room = client.room.lock().unwrap();
    room.tick_with_command_events(vec![event.into()]);
    let tick = room.world.tick;
    drop(room);
    client.drain(tick);
}

/// A cast sends the absolute energy and the pulse follows in the same frame.
#[tokio::test]
async fn blitz_cast_on_a_regeneration_tick_counts_the_pulse_once() {
    const COST: f32 = 3.;
    let seed = HEROES.iter().position(|&hero| hero == "Baron").unwrap() as u64;
    for fountain in [false, true] {
        let mut client = Client::open(KnownQueue::BlitzBotsSolo, seed);
        let source = {
            let mut room = client.room.lock().unwrap();
            room.world.tick = 30 * TICK_HZ;
            for seat in 0..6 {
                room.world.entities[seat].bot = false;
            }
            let entities = &mut room.world.entities;
            if !fountain {
                entities.set_position(0, Position { x: 0., y: 0. });
            }
            entities.set_energy(0, entities.max_energy(0) / 2.);
            entities[0].id
        };
        client.disconnect();
        client.connect();
        let mut pulses = 0;
        for _ in 0..TICK_HZ {
            let paid = server_bars(&client)[1] - COST;
            client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .set_energy(0, paid);
            let released = CombatEvent::CastReleased {
                source,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 4., y: 0. }),
                energy_spent: Some(COST),
            };
            inject(&mut client, released);
            let [observed, server] = [observed_bars(&client)[1], server_bars(&client)[1]];
            assert!((observed - server).abs() < 0.01, "{observed} != {server}");
            pulses += u32::from(server > paid);
        }
        assert!(pulses > u32::from(fountain), "{fountain}: {pulses}");
    }
}

/// Blitz kits currently pay on release, so the paid windup is injected.
#[tokio::test]
async fn blitz_cancelled_paid_windup_sends_the_absolute_energy() {
    let seed = HEROES.iter().position(|&hero| hero == "Baron").unwrap() as u64;
    let mut client = Client::open(KnownQueue::BlitzBotsSolo, seed);
    let source = {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        room.world.entities[0].id
    };
    client.step(&[]);
    let [_, full] = observed_bars(&client);
    let (slot, target) = (AbilitySlot::A, CastTarget::Point(Position { x: 4., y: 0. }));
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_energy(0, full - 40.);
    let started = CombatEvent::CastStarted {
        source,
        slot,
        selector_override: None,
        target,
        windup_ticks: 10,
        aim_height: None,
        energy_spent: Some(40.),
    };
    inject(&mut client, started);
    assert_eq!(observed_bars(&client)[1], full);
    inject(&mut client, CombatEvent::CastCancelled { source, slot });
    assert_eq!(observed_bars(&client)[1], full - 40.);
    assert_same_bars(observed_bars(&client), server_bars(&client));
    client.disconnect();
    client.connect();
    assert_eq!(observed_bars(&client)[1], full - 40.);
}

#[tokio::test]
async fn running_aral_opening_and_first_tick_share_one_boomstick_grant() {
    let seed = HEROES.iter().position(|&hero| hero == "Gwen").unwrap() as u64;
    let mut client = Client::open(KnownQueue::CasualAral, seed);
    let ready = BuffDefinition::GwenPerkReady;
    let source = client.room.lock().unwrap().world.entities[0].id;
    let check = |model: &WireClientModel| {
        let gwen = &model.actors[&FIRST_HERO_ACTOR];
        let grants: Vec<_> = gwen
            .buffs
            .values()
            .filter(|buff| buff.prefix.definition == ready.as_raw())
            .map(|buff| buff.prefix.instance)
            .collect();
        assert_eq!(grants, [periodic_instance(ready, source)]);
        assert_eq!(
            gwen.ability_overrides,
            BTreeMap::from([(8, 0), (9, 0), (10, 0)])
        );
    };
    check(&client.model);
    client.step(&[]);
    check(&client.model);
}

#[tokio::test]
async fn running_blitz_opening_restores_boomstick_before_first_tick() {
    let client = Client::open(KnownQueue::BlitzBotsSolo, FIRST_SEED + 2);
    let room = client.room.lock().unwrap();
    assert_eq!((room.phase, room.world.tick), (RoomPhase::Running, 0));
    let gwen = client
        .model
        .actors
        .values()
        .find(|actor| {
            actor.template == u32::from(EntityTemplate::Gwen.as_raw())
                && Some(actor.team) == client.model.fog
        })
        .unwrap();
    assert!(
        gwen.buffs
            .values()
            .any(|buff| buff.prefix.definition == BuffDefinition::GwenPerkReady.as_raw())
    );
    assert_eq!(
        gwen.ability_overrides,
        BTreeMap::from([(8, 0), (9, 0), (10, 0)])
    );
}

#[tokio::test]
async fn blitz_spectators_start_with_their_own_slots_and_see_both_teams() {
    let client = Client::open(KnownQueue::BlitzBotsSolo, FIRST_SEED);
    let mut room = client.room.lock().unwrap();
    let actors: Vec<_> = heroes(&room).collect();
    for native_scene in [true, false] {
        let model = Spectator::open(&mut room, &actors, native_scene).model;
        assert_eq!(model.slots[&16], FIRST_HERO_ACTOR);
        assert_eq!(model.owner, None);
        assert_eq!(model.fog, None);
        assert!(model.actors.values().all(|actor| actor.buffs.is_empty()));
        assert_eq!(
            compare(&model, &WireClientModel::default(), room.world.tick).len(),
            actors.len()
        );
    }
}

#[test]
fn missing_heroes_are_never_listed_in_any_phase() {
    assert!(LISTED_HEROES.is_empty());
    let mut model = declared_hero();
    for life in [
        ClientLifeState::Alive,
        ClientLifeState::Dying,
        ClientLifeState::Dead,
    ] {
        model.actors.get_mut(&FIRST_HERO_ACTOR).unwrap().life = life;
        let mismatch = compare(&model, &WireClientModel::default(), 1)
            .pop()
            .unwrap();
        let mut failure = Failure {
            queue: KnownQueue::BlitzBotsSolo,
            seed: FIRST_SEED,
            tick: 1,
            phase: Phase::KeyframeSeek,
            mismatch,
        };
        for queue in [
            KnownQueue::BlitzBotsSolo,
            KnownQueue::SoloBotsFold,
            KnownQueue::CasualAral,
            KnownQueue::SoloBots,
        ] {
            failure.queue = queue;
            for phase in [
                Phase::Continuous,
                Phase::PostReconnectSnapshot,
                Phase::PostReconnectLive,
                Phase::Observer,
                Phase::ObserverWithoutScene,
                Phase::KeyframeSeek,
            ] {
                failure.phase = phase;
                assert!(!listed(&failure), "{queue:?} {phase:?} {life:?}");
            }
        }
    }
}

#[tokio::test]
async fn sync_equivalence_aral_multi_seed() {
    let failures = failures(KnownQueue::CasualAral, 8, |run| run.fuzz(ARAL_TICKS));
    assert_equivalent("sync_equivalence_aral_multi_seed", &failures);
}

#[tokio::test]
async fn sync_equivalence_solo_rise_multi_seed() {
    let failures = failures(KnownQueue::SoloBots, 4, |run| run.fuzz(SOLO_TICKS));
    assert_equivalent("sync_equivalence_solo_rise_multi_seed", &failures);
}

#[tokio::test]
async fn sync_equivalence_blitz_multi_seed() {
    let failures = failures(KnownQueue::BlitzBotsSolo, 4, |run| run.fuzz(SOLO_TICKS));
    assert_equivalent("sync_equivalence_blitz_multi_seed", &failures);
}

#[tokio::test]
async fn sync_equivalence_halcyon_fold_multi_seed() {
    let failures = failures(KnownQueue::SoloBotsFold, 4, |run| run.fuzz(SOLO_TICKS));
    assert_equivalent("sync_equivalence_halcyon_fold_multi_seed", &failures);
}

#[tokio::test]
async fn sync_equivalence_back_to_back_reconnect_stress() {
    for queue in [
        KnownQueue::CasualAral,
        KnownQueue::SoloBots,
        KnownQueue::SoloBotsFold,
    ] {
        let failures = failures(queue, 2, |run| run.stress(200));
        assert_equivalent("sync_equivalence_back_to_back_reconnect_stress", &failures);
    }
}

/// Run one recorded seed and show every failure of one field.
fn repeat(test: &str, queue: KnownQueue, seed: u64, field: Field) {
    let mut run = Run::new(queue, seed);
    run.fuzz(if queue == KnownQueue::CasualAral {
        ARAL_TICKS
    } else {
        SOLO_TICKS
    });
    let failures = run.finish();
    let failures: Vec<_> = failures
        .iter()
        .filter(|failure| failure.mismatch.field == field)
        .collect();
    report(test, &failures);
}

#[tokio::test]
async fn sync_equivalence_repro_elevation() {
    repeat(
        "sync_equivalence_repro_elevation",
        KnownQueue::CasualAral,
        FIRST_SEED,
        Field::Elevation,
    );
}

#[tokio::test]
async fn sync_equivalence_repro_shop_icon() {
    repeat(
        "sync_equivalence_repro_shop_icon",
        KnownQueue::CasualAral,
        FIRST_SEED,
        Field::Buff(BuffDefinition::ShopCanShopIcon as u16),
    );
}

#[tokio::test]
async fn sync_equivalence_repro_saw_roadie_run() {
    repeat(
        "sync_equivalence_repro_saw_roadie_run",
        KnownQueue::SoloBots,
        FIRST_SEED + 3,
        Field::Buff(BuffDefinition::SawRoadieRun as u16),
    );
}

#[tokio::test]
async fn sync_equivalence_repro_sanfeng_fortified() {
    repeat(
        "sync_equivalence_repro_sanfeng_fortified",
        KnownQueue::SoloBots,
        FIRST_SEED,
        Field::Fortified,
    );
}

#[tokio::test]
async fn sync_equivalence_repro_ability_overrides() {
    repeat(
        "sync_equivalence_repro_ability_overrides",
        KnownQueue::BlitzBotsSolo,
        FIRST_SEED + 2,
        Field::AbilityOverrides,
    );
}

#[test]
fn a_lower_stack_limit_truncates_to_sixteen_bits_and_caps_later_writes() {
    const INSTANCE: u32 = 2000;
    let extras = |stacks| {
        Some(BuffExtras {
            stacks,
            words: [0; 4],
        })
    };
    let limit = |max_stacks| {
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: INSTANCE,
            max_stacks,
        }
        .encode()
    };
    let write = |count: u32, suffix: &[u8]| {
        halcyon_protocol::BuffStack {
            target: FIRST_HERO_ACTOR,
            instance: INSTANCE,
            count,
            suffix,
        }
        .to_message()
        .unwrap()
    };
    let stacks = |model: &WireClientModel| {
        let buff = model.actors[&FIRST_HERO_ACTOR].buffs[&INSTANCE];
        (buff.stacks, buff.max_stacks)
    };
    let mut model = declared_hero();
    let definition = BuffDefinition::SkyeLockedOnTarget;
    model.ingest(
        &[grant_with_extras(definition, INSTANCE, -1., extras(8))],
        0,
    );
    assert_eq!(stacks(&model), (8, None));
    // A higher limit never raises the current count.
    model.ingest(&[limit(10)], 1);
    assert_eq!(stacks(&model), (8, Some(10)));
    // The client keeps only the low half of the word.
    model.ingest(&[limit(0x0001_0003)], 2);
    assert_eq!(stacks(&model), (3, Some(3)));
    model.ingest(&[write(7, &[])], 3);
    assert_eq!(stacks(&model), (3, Some(3)));
    // Native `0x82d760 -> 0xc048bc` always sets absolute stacks; `[0, 0]` is transport padding.
    model.ingest(&[write(1, &[]), write(2, &[0, 0])], 4);
    assert_eq!(stacks(&model), (2, Some(3)));
    model.ingest(&[write(9, &[0, 0])], 5);
    assert_eq!(stacks(&model), (3, Some(3)));

    // Native byte `+0x2e` decides whether reaching zero stacks ends the buff across
    // `0x0442`, `0x0443`, and `0x0447` (`0xc67218`), not only for Caine's ammunition.
    for def in [
        BuffDefinition::CaineAmmoPerk,
        BuffDefinition::CaineAmmoPerkTalent,
        BuffDefinition::SkyeLockedOnTarget,
        BuffDefinition::Stunned,
    ] {
        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(6));
        model.ingest(&[granted, limit(0)], 0);
        assert!(
            model.actors[&FIRST_HERO_ACTOR].buffs.is_empty(),
            "{def:?} (f2e=1) must end when 0x0442 lowers stacks to zero"
        );

        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(2));
        model.ingest(&[granted, write(0, &[])], 0);
        assert!(
            model.actors[&FIRST_HERO_ACTOR].buffs.is_empty(),
            "{def:?} (f2e=1) must end when 0x0443 sets stacks to zero"
        );

        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(2));
        let dec = DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: INSTANCE,
            count: 2,
        }
        .encode();
        model.ingest(&[granted, dec], 0);
        assert!(
            model.actors[&FIRST_HERO_ACTOR].buffs.is_empty(),
            "{def:?} (f2e=1) must end when 0x0447 decrements stacks to zero"
        );
    }

    // Native `0xc67c30` skips `0xc67218` when current stacks are already `<= limit`,
    // so an `f2e=1` buff already at zero stacks survives `0x0442(0)`.
    let mut model = declared_hero();
    let granted = grant_with_extras(BuffDefinition::Stunned, INSTANCE, -1., extras(0));
    model.ingest(&[granted, limit(0)], 0);
    assert_eq!(stacks(&model), (0, Some(0)));

    // Definitions with `f2e=0` stay active at zero stacks across `0x0442`, `0x0443`, `0x0447`.
    for def in [
        BuffDefinition::AmaelEmpowerMeter,
        BuffDefinition::BaptistePerkSoulStacks,
        BuffDefinition::GlaiveAbilityPerkBloodsong,
        BuffDefinition::SawHeroicPerkSpinUp,
    ] {
        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(4));
        model.ingest(&[granted, limit(0)], 0);
        assert_eq!(
            stacks(&model),
            (0, Some(0)),
            "{def:?} (f2e=0) must persist at zero stacks after 0x0442(0)"
        );

        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(4));
        model.ingest(&[granted, write(0, &[])], 0);
        assert_eq!(
            stacks(&model),
            (0, None),
            "{def:?} (f2e=0) must persist at zero stacks after 0x0443(0)"
        );

        let mut model = declared_hero();
        let granted = grant_with_extras(def, INSTANCE, -1., extras(4));
        let dec = DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: INSTANCE,
            count: 4,
        }
        .encode();
        model.ingest(&[granted, dec], 0);
        assert_eq!(
            stacks(&model),
            (0, None),
            "{def:?} (f2e=0) must persist at zero stacks after 0x0447(4)"
        );
    }
}

#[test]
fn a_dying_or_dead_actor_ignores_face_dir() {
    let face = |x| {
        FaceDirBody {
            actor: FIRST_HERO_ACTOR,
            direction: [x, 0., 0.],
        }
        .encode()
    };
    let facing = |model: &WireClientModel| {
        let actor = &model.actors[&FIRST_HERO_ACTOR];
        (actor.life, actor.facing.map(|direction| direction[0]))
    };
    let mut death = [0; DeathBody::BODY_LEN];
    DeathBody {
        victim: FIRST_HERO_ACTOR,
        source: FIRST_HERO_ACTOR + 1,
    }
    .write_body(&mut death)
    .unwrap();
    let dead = ActorDeadBody {
        actor: FIRST_HERO_ACTOR,
    };
    let respawn = ActorRespawnBody {
        actor: FIRST_HERO_ACTOR,
        position: [1., 0., 2.],
    };
    let mut model = declared_hero();
    model.ingest(&[face(1.)], 0);
    assert_eq!(facing(&model), (ClientLifeState::Alive, Some(1.)));
    model.ingest(&[Message::known(Opcode::ActorDeath, death), face(2.)], 1);
    assert_eq!(facing(&model), (ClientLifeState::Dying, Some(1.)));
    model.ingest(&[dead.encode_padded(), face(3.)], 2);
    assert_eq!(facing(&model), (ClientLifeState::Dead, Some(1.)));
    model.ingest(&[respawn.encode_padded(), face(4.)], 3);
    assert_eq!(facing(&model), (ClientLifeState::Alive, Some(4.)));
}

#[test]
fn a_downgrade_lowers_the_rank_without_a_client_side_refund() {
    const SLOT: u32 = 1;
    let mut spawn = HeroSpawnBody::new(
        EntityTemplate::Idris.as_raw().into(),
        0,
        FIRST_HERO_ACTOR,
        1,
        16,
    );
    spawn.ability_slots = [SLOT, 2, 3];
    spawn.ability_levels = [1, 0, 0];
    spawn.ability_count = 3;
    spawn.skill_points = 2.;
    let downgrade = DowngradeAbilityBody {
        actor: FIRST_HERO_ACTOR,
        ability_slot: SLOT,
    }
    .encode();
    let mut model = WireClientModel::default();
    model.ingest(&[spawn.encode()], 0);
    // The second packet meets rank zero, which the client leaves alone.
    for _ in 0..2 {
        model.ingest(std::slice::from_ref(&downgrade), 1);
        let actor = &model.actors[&FIRST_HERO_ACTOR];
        assert_eq!(actor.ability_ranks[&SLOT], 0);
        assert_eq!(actor.skill_points, 2.);
    }
}

#[test]
fn unequip_clears_a_talent_while_invalidate_only_disables_it() {
    const INSTANCE: u32 = 2000;
    let actor = FIRST_HERO_ACTOR;
    let selection = TalentSelection::Slot1;
    let equip = EquippedTalent {
        actor,
        selection,
        level: 4,
    }
    .encode();
    let talent = |model: &WireClientModel| {
        let view = &model.actors[&FIRST_HERO_ACTOR];
        assert!(view.buffs.contains_key(&INSTANCE));
        (view.equipped_talent, view.talent_disabled)
    };
    let mut model = declared_hero();
    let buff = grant(BuffDefinition::SkyeLockedOnTarget, INSTANCE, -1.);
    model.ingest(&[buff, equip.clone()], 0);
    assert_eq!(talent(&model), (Some((selection, 4)), false));
    model.ingest(&[InvalidateTalentBody { actor }.encode()], 1);
    assert_eq!(talent(&model), (Some((selection, 4)), true));
    model.ingest(&[equip], 2);
    assert_eq!(talent(&model), (Some((selection, 4)), false));
    // The talent's buffs stay until the server cancels them.
    model.ingest(&[UnequipTalentBody { actor }.encode()], 3);
    assert_eq!(talent(&model), (None, false));
    model.ingest(&[InvalidateTalentBody { actor }.encode()], 4);
    assert_eq!(talent(&model), (None, false));
}

#[tokio::test]
async fn halcyon_fold_spectator_attach_dead_seek_and_mid_second_rejoin_stay_equivalent() {
    let queue = KnownQueue::SoloBotsFold;
    let roster = ["Idris", "Gwen", "Catherine", "Lance", "Malene", "Tony"];
    let (rooms, id, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    {
        let mut room = client.room.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        // Leave fountain so HP regeneration is active and mid-second pending_hp_regen accumulates.
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        let max_hp = room.world.entities.max_hp(0);
        room.world.entities.set_hp(0, max_hp / 2.);
    }
    client.disconnect();
    client.connect();
    // Advance mid-second (not on a 1 Hz boundary) so pending_hp_regen > 0 on Halcyon Fold.
    for _ in 0..TICK_HZ / 2 {
        client.step(&[]);
    }
    let live_before_rejoin = client.model.clone();
    assert!(
        live_before_rejoin.actors[&FIRST_HERO_ACTOR]
            .buffs
            .values()
            .any(|b| b.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw()),
        "Halcyon Fold owner must hold ShopCanShopIcon before reconnect"
    );

    // Mid-second reconnect must preserve ShopCanShopIcon and match live HP without regen drift.
    client.disconnect();
    client.connect();
    let tick = client.room.lock().unwrap().world.tick;
    let mismatches = compare(&live_before_rejoin, &client.model, tick);
    assert!(
        mismatches.is_empty(),
        "Halcyon Fold mid-second reconnect mismatches: {mismatches:?}"
    );

    // Live spectator attach on Halcyon Fold sees all 6 heroes cleanly.
    let (_socket, history) = client.rooms.attach_test_spectator(id).await;
    let mut observer = WireClientModel::default();
    {
        let history = history.lock().unwrap();
        let opening = &history.frames[0];
        observer.ingest(&opening.batch, opening.tick);
    }
    assert_eq!(
        observer.actors.values().filter(|a| a.hero).count(),
        6,
        "Halcyon Fold spectator opening must declare all 6 heroes"
    );

    // Kill Idris and verify KeyframeSeek declares the dead hero with 0 HP on Halcyon Fold.
    let (killer, victim) = {
        let mut room = client.room.lock().unwrap();
        let enemy = heroes(&room)
            .find(|&i| room.world.entities[i].team != room.world.entities[0].team)
            .unwrap();
        room.world
            .entities
            .set_position(enemy, Position { x: 1., y: 0. });
        room.world.entities.set_hp(0, 1.);
        (room.world.entities[enemy].id, room.world.entities[0].id)
    };
    client.step(&[(killer, Command::Attack(victim))]);
    for _ in 0..3 * TICK_HZ {
        if !client.model.actors[&FIRST_HERO_ACTOR].life.is_alive() {
            break;
        }
        client.step(&[]);
    }
    assert!(!client.model.actors[&FIRST_HERO_ACTOR].life.is_alive());
    let (expected, seek) = client.keyframe_models();
    let dead_tick = client.room.lock().unwrap().world.tick;
    let dead_hero = &seek.actors[&FIRST_HERO_ACTOR];
    assert!(!dead_hero.life.is_alive());
    assert_eq!(dead_hero.hp, 0.);
    let seek_mismatches: Vec<_> = compare(&expected, &seek, dead_tick)
        .into_iter()
        .filter(|m| Phase::KeyframeSeek.carries(m.field))
        .collect();
    assert!(
        seek_mismatches.is_empty(),
        "Halcyon Fold dead-hero keyframe seek mismatches: {seek_mismatches:?}"
    );
}

#[tokio::test]
async fn practice_downgrade_ability_043b_refunds_owner_and_preserves_rank_across_reconnect_and_seek()
 {
    let queue = KnownQueue::Practice;
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), None, None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    let hero_type = client.room.lock().unwrap().world.entities[0].type_id;
    let slot_a =
        crate::abilities::catalog::learn_operand(hero_type, AbilitySlot::A).map_or(0u32, u32::from);
    {
        let mut room = client.room.lock().unwrap();
        let mut prog = room.world.entities.progression(0);
        prog.level = 4;
        prog.ability_ranks = [2, 1, 0];
        prog.skill_points = 0;
        room.world.entities.set_progression(0, prog);
    }
    client.disconnect();
    client.connect();
    assert_eq!(
        client.model.actors[&FIRST_HERO_ACTOR].ability_ranks[&slot_a],
        2
    );
    assert_eq!(client.model.actors[&FIRST_HERO_ACTOR].skill_points, 0.);

    // Stock client sends `(slot, 0)`; room must reply with real non-null `actor_id` + stat[29] +1.
    let request = DowngradeAbilityBody {
        actor: 0,
        ability_slot: 0,
    }
    .encode();
    let (ack, tick) = {
        let mut room = client.room.lock().unwrap();
        let ack = room.receive(0, 0, request).unwrap();
        (ack, room.world.tick)
    };
    assert_eq!(
        ack.len(),
        2,
        "0x043B must reply with downgrade + stat[29] refund"
    );
    let downgrade = DowngradeAbilityBody::read_exact(&ack[0].body).unwrap();
    assert_eq!(downgrade.actor, FIRST_HERO_ACTOR);
    assert_ne!(downgrade.actor, 0);
    assert_eq!(downgrade.ability_slot, slot_a);
    let refund = AttributeChange::read(&ack[1]).expect("paired 0x041C stat[29] refund");
    assert_eq!(
        (refund.actor, refund.index, refund.set_mode, refund.value),
        (FIRST_HERO_ACTOR, ATTRIBUTE_SKILL_POINTS, 0, 1.0)
    );

    client.model.ingest(&ack, tick);
    client.history.push((tick, ack));
    assert_eq!(
        client.model.actors[&FIRST_HERO_ACTOR].ability_ranks[&slot_a],
        1
    );
    assert_eq!(client.model.actors[&FIRST_HERO_ACTOR].skill_points, 1.);

    // Reconnect and keyframe seek must both preserve downgraded rank (1) and refunded skill point (1).
    let expected_live = client.model.clone();
    client.disconnect();
    client.connect();
    assert_eq!(
        client.model.actors[&FIRST_HERO_ACTOR].ability_ranks[&slot_a],
        1
    );
    assert_eq!(client.model.actors[&FIRST_HERO_ACTOR].skill_points, 1.);
    let rejoin_mismatches = compare(&expected_live, &client.model, tick);
    assert!(
        rejoin_mismatches.is_empty(),
        "0x043B reconnect mismatches: {rejoin_mismatches:?}"
    );

    let (expected_seek, seek_model) = client.keyframe_models();
    assert_eq!(
        seek_model.actors[&FIRST_HERO_ACTOR].ability_ranks[&slot_a],
        1
    );
    assert_eq!(seek_model.actors[&FIRST_HERO_ACTOR].skill_points, 1.);
    let seek_mismatches: Vec<_> = compare(&expected_seek, &seek_model, tick)
        .into_iter()
        .filter(|m| Phase::KeyframeSeek.carries(m.field))
        .collect();
    assert!(
        seek_mismatches.is_empty(),
        "0x043B keyframe seek mismatches: {seek_mismatches:?}"
    );
}

#[tokio::test]
async fn modify_buff_max_stacks_0442_f2e_survival_matches_across_keyframe_seek() {
    const PERSISTENT_INSTANCE: u32 = 40_000;
    const TERMINATING_INSTANCE: u32 = 40_001;
    let mut client = Client::open(KnownQueue::SoloBotsFold, FIRST_SEED);
    client.step(&[]);
    let tick = client.room.lock().unwrap().world.tick;

    let batch = vec![
        grant_with_extras(
            BuffDefinition::SawHeroicPerkSpinUp,
            PERSISTENT_INSTANCE,
            -1.,
            Some(BuffExtras {
                stacks: 4,
                words: [0; 4],
            }),
        ),
        grant_with_extras(
            BuffDefinition::Stunned,
            TERMINATING_INSTANCE,
            5.,
            Some(BuffExtras {
                stacks: 3,
                words: [0; 4],
            }),
        ),
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: PERSISTENT_INSTANCE,
            max_stacks: 0,
        }
        .encode(),
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: TERMINATING_INSTANCE,
            max_stacks: 0,
        }
        .encode(),
    ];
    client.model.ingest(&batch, tick);
    client.history.push((tick, batch));

    let (expected, mut seek) = client.keyframe_models();
    let mismatches: Vec<_> = compare(&expected, &seek, tick)
        .into_iter()
        .filter(|m| Phase::KeyframeSeek.carries(m.field))
        .collect();
    assert!(
        mismatches.is_empty(),
        "0x0442 f2e=0/f2e=1 keyframe seek mismatches: {mismatches:?}"
    );

    // `f2e=0` persistent meter survives at (0, Some(0)); `f2e=1` Stunned terminated on both sides.
    for (label, model) in [("live", &expected), ("seek", &seek)] {
        let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
        let meter = buffs
            .get(&PERSISTENT_INSTANCE)
            .unwrap_or_else(|| panic!("{label}: f2e=0 meter must survive 0x0442(0)"));
        assert_eq!((meter.stacks, meter.max_stacks), (0, Some(0)), "{label}");
        assert!(
            !buffs.contains_key(&TERMINATING_INSTANCE),
            "{label}: f2e=1 buff must terminate at 0x0442(0)"
        );
    }

    // Restored `max_stacks = 0` must keep clamping follow-up `0x0443` writes after seek.
    let write_five = halcyon_protocol::BuffStack {
        target: FIRST_HERO_ACTOR,
        instance: PERSISTENT_INSTANCE,
        count: 5,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    seek.ingest(&[write_five], tick + 1);
    assert_eq!(
        seek.actors[&FIRST_HERO_ACTOR].buffs[&PERSISTENT_INSTANCE].stacks,
        0
    );
}

#[tokio::test]
async fn blitz_talent_invalidate_0483_and_unequip_0482_survive_reconnect_equivalence() {
    use halcyon_data::TalentLevels;
    use std::num::NonZeroU8;

    let queue = KnownQueue::BlitzBotsSolo;
    let data = GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        Some(Arc::clone(data)),
    );
    let match_id = Uuid::new_v4();
    let player = Uuid::new_v4();
    let mut grants = TalentLevels::default();
    grants.insert(EntityTemplate::Amael.as_raw(), NonZeroU8::new(5).unwrap());
    rooms
        .reserve(Reservation {
            match_id,
            players: vec![player],
            teams: Vec::new(),
            mode: queue.as_str().into(),
            difficulty: None,
            talent_levels: vec![grants],
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    {
        let mut room = shared.lock().unwrap();
        room.admitted = true;
        crate::modes::fold_blitz::prepare_world(&mut room).unwrap();
        for (seat, hero) in ["Amael", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]
            .into_iter()
            .enumerate()
        {
            room.world.select_hero(seat, hero, data).unwrap();
            room.picks[seat].name = hero.into();
        }
        room.world.enable_builtin_hero_kits();
        room.seats[0].locked = true;
        room.seats[0].control_world = true;
        room.phase(RoomPhase::Running);
    }

    let mut client = Client::from_room(queue, rooms, shared);
    let talent_state = |model: &WireClientModel| {
        let view = &model.actors[&FIRST_HERO_ACTOR];
        (view.equipped_talent, view.talent_disabled)
    };

    let receive = |client: &mut Client, msg: Message| -> (Batch, u64) {
        let (out, reservation, tick) = {
            let mut room = client.room.lock().unwrap();
            let out = room.receive(0, 0, msg).unwrap();
            let reservation = room
                .wire_buff_instances
                .reserve_for(Viewer::Peer(client.generation), &out);
            (out, reservation, room.world.tick)
        };
        client
            .model
            .ingest_delivery(&out, &reservation.rewritten(&out).unwrap(), tick);
        (out, tick)
    };

    // 1. Equip Slot1 -> active and preserved across reconnect.
    let (_equip_reply, _) = receive(&mut client, TalentSelection::Slot1.request());
    let equipped = talent_state(&client.model).0.expect("Slot1 equipped");
    assert_eq!(talent_state(&client.model), (Some(equipped), false));
    client.disconnect();
    client.connect();
    assert_eq!(talent_state(&client.model), (Some(equipped), false));

    // 2. `0x0483 InvalidateTalent` disables the effect while keeping the talent equipped across reconnect.
    let (inv_reply, tick) = receive(&mut client, InvalidateTalentBody { actor: 0 }.encode());
    assert_eq!(
        inv_reply[0],
        InvalidateTalentBody {
            actor: FIRST_HERO_ACTOR
        }
        .encode()
    );
    assert!(!inv_reply.iter().any(|m| m.is(Opcode::UnequipTalent)));
    assert_eq!(talent_state(&client.model), (Some(equipped), true));
    let expected_invalidated = client.model.clone();
    client.disconnect();
    client.connect();
    assert_eq!(
        talent_state(&client.model),
        (Some(equipped), true),
        "disabled talent must stay equipped-but-invalidated across reconnect"
    );
    assert!(compare(&expected_invalidated, &client.model, tick).is_empty());

    // 3. Re-equipping restores the enabled talent across reconnect.
    let (_reequip_reply, _) = receive(&mut client, TalentSelection::Slot1.request());
    assert_eq!(talent_state(&client.model), (Some(equipped), false));
    client.disconnect();
    client.connect();
    assert_eq!(talent_state(&client.model), (Some(equipped), false));

    // 4. `0x0482 UnequipTalent` clears the talent completely across reconnect.
    let (unequip_reply, _) = receive(&mut client, UnequipTalentBody { actor: 0 }.encode());
    assert_eq!(
        unequip_reply[0],
        UnequipTalentBody {
            actor: FIRST_HERO_ACTOR
        }
        .encode()
    );
    assert_eq!(talent_state(&client.model), (None, false));
    client.disconnect();
    client.connect();
    assert_eq!(talent_state(&client.model), (None, false));
}

#[tokio::test]
async fn practice_pause_tutorial_0475_is_idempotent_across_room_client_and_observer() {
    use halcyon_protocol::SpectatorTimelineControl;

    let queue = KnownQueue::Practice;
    let (rooms, id, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), None, None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    let (_socket, observer_history) = client.rooms.attach_test_spectator(id).await;

    // Repeated `0x0475 PauseTutorial(1)` must keep room, WireClientModel, and observer paused.
    for attempt in 1..=2 {
        let (reply, tick, room_paused) = {
            let mut room = client.room.lock().unwrap();
            let out = room
                .receive(0, 0, PauseTutorialBody::pause().encode())
                .unwrap();
            (out, room.world.tick, room.tutorial_paused)
        };
        assert_eq!(reply, [PauseTutorialBody::pause().encode()]);
        client.model.ingest(&reply, tick);
        assert!(room_paused, "attempt {attempt}: room must stay paused");
        assert!(
            client.model.paused,
            "attempt {attempt}: WireClientModel must stay paused"
        );
        let mut history = observer_history.lock().unwrap();
        assert!(
            history.apply_timeline_control(SpectatorTimelineControl::Pause(
                PauseTutorialBody::pause()
            ))
        );
        assert!(
            history.paused,
            "attempt {attempt}: observer must stay paused"
        );
    }

    // Repeated `0x0475 PauseTutorial(0)` resumes and stays resumed.
    for attempt in 1..=2 {
        let (reply, tick, room_paused) = {
            let mut room = client.room.lock().unwrap();
            let out = room
                .receive(0, 0, PauseTutorialBody::resume().encode())
                .unwrap();
            (out, room.world.tick, room.tutorial_paused)
        };
        assert_eq!(reply, [PauseTutorialBody::resume().encode()]);
        client.model.ingest(&reply, tick);
        assert!(!room_paused, "attempt {attempt}: room must stay resumed");
        assert!(
            !client.model.paused,
            "attempt {attempt}: WireClientModel must stay resumed"
        );
        let mut history = observer_history.lock().unwrap();
        assert!(
            history.apply_timeline_control(SpectatorTimelineControl::Pause(
                PauseTutorialBody::resume()
            ))
        );
        assert!(
            !history.paused,
            "attempt {attempt}: observer must stay resumed"
        );
    }
}

#[tokio::test]
async fn ranked_draft_045b_reconnect_preserves_actor_wire_id_hero_template_phase_and_turn() {
    use halcyon_protocol::draft::{DraftAction, RankedDraftPhase};

    let data = GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        Some(Arc::clone(data)),
    );
    let match_id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            match_id,
            players: players.clone(),
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            mode: KnownQueue::PvpRankedFive.as_str().into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();

    let mut live_seat0 = WireClientModel::default();
    let mut seat0_gen = 0u64;
    for (seat, &pid) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(256);
        let (_, ch, generation, initial) = room.attach(pid, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 0);
        if seat == 0 {
            seat0_gen = generation;
            live_seat0.ingest(&initial, 0);
        }
    }
    let opening = live_seat0
        .ranked_draft
        .clone()
        .expect("ranked attach must deliver 0x045B");
    assert_eq!(opening.phase, RankedDraftPhase::Ban);
    assert_eq!(opening.active_turn, 1);

    // Advance through all 4 bans (alternating captains 0, 5, 0, 5) into Pick phase and lock seat 0.
    let ban_heroes = [
        EntityTemplate::Ringo,
        EntityTemplate::Gwen,
        EntityTemplate::Baron,
        EntityTemplate::Lance,
    ];
    for (turn, hero) in ban_heroes.into_iter().enumerate() {
        let captain = if turn % 2 == 0 { 0 } else { 5 };
        let mut room = shared.lock().unwrap();
        room.receive(
            captain,
            0,
            DraftAction::SelectBan {
                hero_id: u32::from(hero.as_raw()),
            }
            .encode(),
        )
        .unwrap();
        let out = room
            .receive(captain, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
            .unwrap();
        live_seat0.ingest(&out, turn as u64 + 1);
    }
    let pick_hero = u32::from(EntityTemplate::Idris.as_raw());
    {
        let mut room = shared.lock().unwrap();
        room.receive(
            0,
            0,
            DraftAction::SelectHero {
                hero_id: pick_hero,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
        let out = room
            .receive(0, 0, DraftAction::LockHero { confirm: 1 }.encode())
            .unwrap();
        live_seat0.ingest(&out, 10);
    }
    let live_state = live_seat0
        .ranked_draft
        .expect("live seat 0 must have post-pick 0x045B");
    assert_eq!(live_state.phase, RankedDraftPhase::Pick);
    assert_eq!(live_state.active_turn, 1);
    assert_eq!(live_state.seats[0].actor_wire_id, FIRST_HERO_ACTOR as u16);
    assert_eq!(live_state.seats[0].hero_template, pick_hero as u16);
    assert!(live_state.seats[0].locked);

    // Detach and reconnect seat 0 during ranked draft: 0x045B must roundtrip identically.
    let reconnect_batch = {
        let mut room = shared.lock().unwrap();
        room.detach(0, 0, seat0_gen);
        let (tx, _rx) = mpsc::channel(256);
        let (_, ch, _, batch) = room
            .attach(players[0], tx, watch::channel(false).0)
            .unwrap();
        assert_eq!(ch, 0);
        batch
    };
    let mut rejoined_seat0 = WireClientModel::default();
    rejoined_seat0.ingest(&reconnect_batch, 11);
    let rejoined_state = rejoined_seat0
        .ranked_draft
        .expect("reconnected seat 0 must receive 0x045B");
    assert_eq!(rejoined_state.phase, live_state.phase);
    assert_eq!(rejoined_state.active_turn, live_state.active_turn);
    assert_eq!(rejoined_state.ban_teams, live_state.ban_teams);
    assert_eq!(rejoined_state.bans, live_state.bans);
    assert_eq!(rejoined_state.ban_locked, live_state.ban_locked);
    assert_eq!(rejoined_state.seats, live_state.seats);
}

#[test]
fn native_buff_flags_death_clear_distinguishes_compact_stances_from_persistent_passives_and_unknown_ids()
 {
    const IDRIS_POST_ABILITY_BONUSES_RAW: u16 = 825;
    const UNKNOWN_EXTENSION_RAW: u16 = u16::MAX;

    let compact_self = |def: u16, instance: u32, duration: f32| {
        let mut prefix = BuffPrefix {
            target: FIRST_HERO_ACTOR,
            source: FIRST_HERO_ACTOR,
            duration_bits: 0,
            instance,
            definition: def,
        };
        prefix.set_duration(duration);
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let extended_self = |def: BuffDefinition, instance: u32| {
        grant_with_extras(
            def,
            instance,
            -1.,
            Some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
        )
    };

    // Compact self-applied combat stances with native f24=1 && f2c=0 clear on death.
    let cleared_stances = [
        BuffDefinition::ViolaHarmonyNotes,
        BuffDefinition::ViolaDiscordNotes,
        BuffDefinition::ViolaGrantTempesta,
        BuffDefinition::ViolaGrantBallata,
        BuffDefinition::ViolaGrantDissonanza,
        BuffDefinition::ViolaGrantLullaby,
        BuffDefinition::AmaelACharged,
        BuffDefinition::AmaelPowerReady,
        BuffDefinition::YlvaACharged,
        BuffDefinition::LanceGuardOverdrive,
    ];
    for def in cleared_stances {
        let flags = def.native_flags();
        assert!(
            flags.client_expires_on_timeout() && flags.cleared_by_death(),
            "{def:?} must have native f24=1 && f2c=0"
        );
    }
    let idris_flags = NativeBuffFlags::from_raw(IDRIS_POST_ABILITY_BONUSES_RAW)
        .expect("raw native buff 825 must exist in NATIVE_BUFF_FLAGS");
    assert!(idris_flags.client_expires_on_timeout() && idris_flags.cleared_by_death());
    assert!(NativeBuffFlags::from_raw(UNKNOWN_EXTENSION_RAW).is_none());

    let mut model = declared_hero();
    let mut batch = Vec::new();
    for (idx, def) in cleared_stances.into_iter().enumerate() {
        batch.push(compact_self(def.as_raw(), 100 + idx as u32, -1.));
    }
    // Raw native ID 825 (absent from BuffDefinition enum) must consult NATIVE_BUFF_FLAGS and clear.
    batch.push(compact_self(IDRIS_POST_ABILITY_BONUSES_RAW, 200, 4.));
    // Persistent passives (`0x043F` hero passives / `f24=0` controllers) and unknown extensions survive.
    batch.push(extended_self(BuffDefinition::ViolaMusicNotePlacement1, 300));
    batch.push(extended_self(BuffDefinition::IshtarOnDeath, 301));
    batch.push(extended_self(BuffDefinition::BlitzRegeneration, 302));
    batch.push(extended_self(
        BuffDefinition::GlaiveAbilityPerkBloodsong,
        303,
    ));
    batch.push(compact_self(UNKNOWN_EXTENSION_RAW, 304, -1.));

    model.ingest(&batch, 1);
    assert_eq!(model.actors[&FIRST_HERO_ACTOR].buffs.len(), 16);

    model.ingest(
        &[Message::actor_death(FIRST_HERO_ACTOR, FIRST_HERO_ACTOR + 1)],
        2,
    );
    let remaining: Vec<u32> = model.actors[&FIRST_HERO_ACTOR]
        .buffs
        .keys()
        .copied()
        .collect();
    assert_eq!(
        remaining,
        vec![300, 301, 302, 303, 304],
        "only persistent passives/controllers and unknown extensions must survive death"
    );
}

#[tokio::test]
async fn modify_buff_max_stacks_0442_and_decrement_0447_enforce_native_f2e_across_blitz_reconnect_and_seek()
 {
    let mut client = Client::open(KnownQueue::BlitzBotsSolo, FIRST_SEED);
    client.step(&[]);
    let tick = client.room.lock().unwrap().world.tick;
    let extras = |stacks: u16| {
        Some(BuffExtras {
            stacks,
            words: [0; 4],
        })
    };

    let f2e_zero = [
        (41_000, BuffDefinition::AmaelEmpowerMeter),
        (41_001, BuffDefinition::BaptistePerkSoulStacks),
        (41_002, BuffDefinition::SawHeroicPerkSpinUp),
    ];
    let f2e_one = [
        (41_010, BuffDefinition::CaineAmmoPerk),
        (41_011, BuffDefinition::SkyeLockedOnTarget),
        (41_012, BuffDefinition::Stunned),
    ];
    for (_, def) in f2e_zero {
        assert!(!def.native_flags().ends_on_zero_stacks());
    }
    for (_, def) in f2e_one {
        assert!(def.native_flags().ends_on_zero_stacks());
    }

    let mut batch = Vec::new();
    for (inst, def) in f2e_zero {
        batch.push(grant_with_extras(def, inst, -1., extras(5)));
    }
    for (inst, def) in f2e_one {
        batch.push(grant_with_extras(def, inst, -1., extras(4)));
    }
    // High-word truncation (`0x0007_0002` -> cap 2), zero cap (`0x0442`), and decrement (`0x0447`).
    batch.push(
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_000,
            max_stacks: 0x0007_0002,
        }
        .encode(),
    );
    batch.push(
        DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_000,
            count: 5,
        }
        .encode(),
    );
    batch.push(
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_001,
            max_stacks: 0,
        }
        .encode(),
    );
    batch.push(
        DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_002,
            count: 5,
        }
        .encode(),
    );
    // `f2e=1`: 41_010 ends via `0x0442(0)`, 41_011 ends via exact `0x0447(4)`, 41_012 ends via over-decrement `0x0447(9)`.
    batch.push(
        ModifyBuffMaxStacksBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_010,
            max_stacks: 0,
        }
        .encode(),
    );
    batch.push(
        DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_011,
            count: 4,
        }
        .encode(),
    );
    batch.push(
        DecrementBuffStackBody {
            target: FIRST_HERO_ACTOR,
            instance: 41_012,
            count: 9,
        }
        .encode(),
    );

    client.model.ingest(&batch, tick);
    client.history.push((tick, batch));

    let (expected, seek) = client.keyframe_models();
    for (label, model) in [("live", &expected), ("seek", &seek)] {
        let buffs = &model.actors[&FIRST_HERO_ACTOR].buffs;
        assert_eq!(
            (buffs[&41_000].stacks, buffs[&41_000].max_stacks),
            (0, Some(2)),
            "{label}"
        );
        assert_eq!(
            (buffs[&41_001].stacks, buffs[&41_001].max_stacks),
            (0, Some(0)),
            "{label}"
        );
        assert_eq!(
            (buffs[&41_002].stacks, buffs[&41_002].max_stacks),
            (0, None),
            "{label}"
        );
        for (inst, _) in f2e_one {
            assert!(
                !buffs.contains_key(&inst),
                "{label}: f2e=1 buff {inst} must end at 0 stacks"
            );
        }
    }
    let mismatches: Vec<_> = compare(&expected, &seek, tick)
        .into_iter()
        .filter(|m| Phase::KeyframeSeek.carries(m.field))
        .collect();
    assert!(
        mismatches.is_empty(),
        "Blitz 0x0442/0x0447 keyframe seek mismatches: {mismatches:?}"
    );
}

#[test]
fn aral_same_tick_reim_c_slow_precedes_stunned_while_celeste_core_hit_trails_in_client_oracle() {
    use crate::replication::SeatTickFrame;

    const CAINE: u32 = FIRST_HERO_ACTOR;
    const REIM: u32 = FIRST_HERO_ACTOR + 1;
    const CELESTE: u32 = FIRST_HERO_ACTOR + 2;
    const TARGET_TWO: u32 = FIRST_HERO_ACTOR + 3;

    let buff = |target: u32, source: u32, instance: u32, def: BuffDefinition| {
        BuffApplication {
            prefix: BuffPrefix {
                target,
                source,
                duration_bits: BuffPrefix::truncated_duration_bits(1.5),
                instance,
                definition: def.as_raw(),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let cancel = |actor: u32| {
        CancelAbilityBody {
            actor,
            reference: 0,
            cancel_shared: 1,
            is_item: 0,
        }
        .encode()
    };

    let mut frame = SeatTickFrame::default();
    frame.phase4_impacts_health.push(Message::health_impact(
        CAINE,
        REIM,
        -40.0,
        0x0005,
        halcyon_protocol::HealthImpactType::Crystal.raw(),
        0,
    ));
    frame
        .phase4_impacts_health
        .push(buff(CAINE, REIM, 8380, BuffDefinition::Stunned));
    frame
        .phase4_impacts_health
        .push(Message::position(CAINE as u16, 4.0, 2.0));
    frame.phase4_impacts_health.push(cancel(CAINE));
    frame
        .phase4_impacts_health
        .push(buff(CAINE, REIM, 8379, BuffDefinition::ReimCSlow));

    frame
        .phase4_impacts_health
        .push(buff(TARGET_TWO, CELESTE, 4823, BuffDefinition::Stunned));
    frame
        .phase4_impacts_health
        .push(Message::position(TARGET_TWO as u16, 6.0, 1.0));
    frame.phase4_impacts_health.push(cancel(TARGET_TWO));
    frame.phase4_impacts_health.push(buff(
        TARGET_TWO,
        CELESTE,
        4824,
        BuffDefinition::CelesteCoreHit,
    ));

    let delivered = frame.into_combined();
    let buff_pos = |target: u32, def: BuffDefinition| {
        delivered
            .iter()
            .position(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.target == target && b.prefix.definition == def.as_raw()
                )
            })
            .expect("expected buff in flattened frame")
    };
    assert!(
        buff_pos(CAINE, BuffDefinition::ReimCSlow) < buff_pos(CAINE, BuffDefinition::Stunned),
        "ReimCSlow (658) must precede same-tick Stunned (22)"
    );
    assert!(
        buff_pos(TARGET_TWO, BuffDefinition::Stunned)
            < buff_pos(TARGET_TWO, BuffDefinition::CelesteCoreHit),
        "CelesteCoreHit (535) must trail same-tick Stunned (22)"
    );

    // Feed through WireClientModel and verify active casts cancel, positions snap, and both buffs register.
    let mut model = declared_hero();
    let mut second =
        HeroSpawnBody::new(EntityTemplate::Ringo.as_raw().into(), 0, TARGET_TWO, 2, 18);
    second.hp = 200.;
    second.max_hp = 200.;
    model.ingest(
        &[
            second.encode(),
            Message::ability_target_used(CAINE, REIM, 1),
            Message::ability_target_used(TARGET_TWO, CELESTE, 0),
        ],
        1,
    );
    assert!(model.actors[&CAINE].active_cast.is_some());
    assert!(model.actors[&TARGET_TWO].active_cast.is_some());

    model.ingest(&delivered, 2);
    let caine = &model.actors[&CAINE];
    assert_eq!(caine.active_cast, None);
    assert_eq!((caine.position[0], caine.position[2]), (4.0, 2.0));
    assert!((caine.hp - 60.0).abs() < 0.01);
    assert!(caine.buffs.contains_key(&8379) && caine.buffs.contains_key(&8380));

    let other = &model.actors[&TARGET_TWO];
    assert_eq!(other.active_cast, None);
    assert_eq!((other.position[0], other.position[2]), (6.0, 1.0));
    assert!(other.buffs.contains_key(&4823) && other.buffs.contains_key(&4824));
}

#[tokio::test]
async fn same_tick_flask_pulse_energy_ordering_matches_pre_cast_and_post_payment_in_room_and_client()
 {
    use halcyon_sim::{Event, ItemEvent};

    const COST: f32 = 45.0;
    const PULSE: f32 = 7.5;

    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED + 31,
        ["Phinn", "Ringo", "Gwen", "Baron", "Idris", "Lance"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let (phinn_id, max_energy) = {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        room.world.entities.set_max_energy(0, 400.0);
        room.world.entities.set_energy(0, 400.0);
        (room.world.entities[0].id, room.world.entities.max_energy(0))
    };
    client.disconnect();
    client.connect();
    assert!((observed_bars(&client)[1] - max_energy).abs() < 0.01);

    // Case 1: FlaskPulse precedes CastStarted payment while full -> clamps at max_energy, then debits COST.
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_energy(0, max_energy - COST);
        room.tick_with_command_events(vec![
            Event::Item(ItemEvent::FlaskPulse {
                actor: phinn_id,
                energy: PULSE,
                heal: 0.0,
                shields: None,
            }),
            Event::Combat(CombatEvent::CastStarted {
                source: phinn_id,
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
                windup_ticks: 0,
                energy_spent: Some(COST),
                selector_override: None,
                aim_height: None,
            }),
        ]);
    }
    let tick1 = client.room.lock().unwrap().world.tick;
    client.drain(tick1);
    assert!(
        (observed_bars(&client)[1] - (max_energy - COST)).abs() < 0.1,
        "pre-cast flask at full energy must clamp before cast debit: observed={} expected={}",
        observed_bars(&client)[1],
        max_energy - COST
    );

    // Case 2: CastStarted paid before FlaskPulse while full -> debit precedes pulse, so client keeps PULSE.
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_energy(0, max_energy);
    }
    client.disconnect();
    client.connect();
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_energy(0, max_energy - COST + PULSE);
        room.tick_with_command_events(vec![
            Event::Combat(CombatEvent::CastStarted {
                source: phinn_id,
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
                windup_ticks: 0,
                energy_spent: Some(COST),
                selector_override: None,
                aim_height: None,
            }),
            Event::Item(ItemEvent::FlaskPulse {
                actor: phinn_id,
                energy: PULSE,
                heal: 0.0,
                shields: None,
            }),
        ]);
    }
    let tick2 = client.room.lock().unwrap().world.tick;
    client.drain(tick2);
    let expected_post_paid = max_energy - COST + PULSE;
    assert!(
        (observed_bars(&client)[1] - expected_post_paid).abs() < 0.1,
        "post-payment flask must remain after cast debit: observed={} expected={}",
        observed_bars(&client)[1],
        expected_post_paid
    );

    // Reconnect must agree with live client energy after post-payment flask.
    let live = client.model.clone();
    client.disconnect();
    client.connect();
    let mismatches = compare(&live, &client.model, tick2);
    assert!(
        mismatches.is_empty(),
        "post-payment flask reconnect mismatches: {mismatches:?}"
    );
}

#[tokio::test]
async fn rise_varya_unwitnessed_arc_energy_refund_reaches_seat_and_observer_equivalently() {
    use halcyon_sim::{Event, HeroAbilityEvent};

    const REFUND: f32 = 87.5;

    let queue = KnownQueue::SoloBots;
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), None, None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    let (varya_id, enemy_id, start_energy, mut observer) = {
        let mut room = client.room.lock().unwrap();
        let data = GameData::builtin();
        room.world.select_hero(0, "Varya", data).unwrap();
        room.picks[0].name = "Varya".into();
        room.world.tick = 30 * TICK_HZ;
        for seat in 0..10 {
            room.world.entities[seat].bot = false;
        }
        // Place seat 0 away from fountain and place enemy 5 far in fog so contact is unwitnessed.
        room.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        room.world
            .entities
            .set_position(5, Position { x: 80.0, y: 80.0 });
        room.world.entities.set_energy(0, 100.0);
        let max_energy = room.world.entities.max_energy(0);
        let actors: Vec<_> = heroes(&room).collect();
        let mut obs = Spectator::open(&mut room, &actors, false);
        // `test_spectator_with` seeds HP only; restore Varya's energy pool on the observer oracle.
        if let Some(view) = obs.model.actors.get_mut(&FIRST_HERO_ACTOR) {
            view.energy = 100.0;
            if let Some(pools) = view.pools.as_mut() {
                pools.energy = StatLayers([max_energy, 0.0, 0.0, 0.0]);
            }
        }
        (
            room.world.entities[0].id,
            room.world.entities[5].id,
            100.0f32,
            obs,
        )
    };
    client.disconnect();
    client.connect();
    assert!((observed_bars(&client)[1] - start_energy).abs() < 0.01);

    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_energy(0, start_energy + REFUND);
        room.tick_with_command_events(vec![Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
            source: varya_id,
            target: enemy_id,
            energy: REFUND,
            barrier: 0.0,
            charges: 0,
        })]);
    }
    let tick = client.room.lock().unwrap().world.tick;
    client.drain(tick);
    let obs_batch = observer.drain(tick);
    assert!(
        obs_batch.iter().any(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == FIRST_HERO_ACTOR
                    && r.resource() == ActorResource::Energy
                    && (r.value - REFUND).abs() < 0.05
            })
        }),
        "Rise observer stream must carry 0x041D Varya arc energy refund: {obs_batch:?}"
    );

    let seat_energy = client.model.actors[&FIRST_HERO_ACTOR].energy;
    let obs_energy = observer.model.actors[&FIRST_HERO_ACTOR].energy;
    assert!(
        (seat_energy - (start_energy + REFUND)).abs() < 1.0,
        "Rise seat must receive unwitnessed Varya arc refund: seat={seat_energy}"
    );
    assert!(
        (obs_energy - (start_energy + REFUND)).abs() < 1.0,
        "Rise observer must receive unwitnessed Varya arc refund: obs={obs_energy}"
    );

    let live_energy = client.model.actors[&FIRST_HERO_ACTOR].energy;
    client.disconnect();
    client.connect();
    let rejoined_energy = client.model.actors[&FIRST_HERO_ACTOR].energy;
    assert!(
        (rejoined_energy - live_energy).abs() < 1.0,
        "Rise Varya reconnect energy must match live refund: live={live_energy} rejoined={rejoined_energy}"
    );
}

#[tokio::test]
async fn halcyon_fold_mid_leap_basic_attack_defers_042e_and_lands_without_client_snap() {
    use halcyon_sim::{Event, ForcedMoveKind};

    let queue = KnownQueue::SoloBotsFold;
    let roster = ["Baron", "Idris", "Ardan", "Ringo", "Gwen", "Lance"];
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    let (baron_id, enemy_id, origin, airborne, landing) = {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        let origin = Position { x: 0.0, y: 0.0 };
        let airborne = Position { x: 2.6, y: 0.0 };
        let landing = Position { x: 6.5, y: 0.0 };
        room.world.entities.set_position(0, origin);
        room.world
            .entities
            .set_position(1, Position { x: 3.0, y: 0.0 });
        (
            room.world.entities[0].id,
            room.world.entities[1].id,
            origin,
            airborne,
            landing,
        )
    };
    client.disconnect();
    client.connect();

    // 1. Announce a 0.5s Jump Jets leap (`ForcedMoveKind::Bounce` -> `0x0403 ForcedMove`) to `landing`.
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_position(0, landing);
        room.tick_with_command_events(vec![Event::Combat(CombatEvent::ForcedMove {
            actor: baron_id,
            source: baron_id,
            kind: ForcedMoveKind::Bounce,
            origin,
            destination: landing,
            speed: 13.0,
            height: 2.0,
            duration_seconds: 0.5,
            lock: None,
        })]);
    }
    let leap_tick = client.room.lock().unwrap().world.tick;
    client.drain(leap_tick);
    assert!(
        client.model.actors[&FIRST_HERO_ACTOR].dashing,
        "client model must mark Baron dashing after 0x0403 leap"
    );

    // 2. At `leap_tick + 4` (0.2s at 20 Hz, `13.0 * 0.2 = 2.6u`), release a mid-leap basic
    // attack at `airborne` along the flight path: Fold must defer the airborne `0x042E` until landing.
    for _ in 0..3 {
        client.step(&[]);
    }
    let before_history_len = client.history.len();
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_position(0, airborne);
        room.tick_with_command_events(vec![Event::Combat(CombatEvent::Attack {
            projectile: None,
            source: baron_id,
            target: enemy_id,
        })]);
    }
    let mid_tick = client.room.lock().unwrap().world.tick;
    client.drain(mid_tick);
    let mid_batch: Vec<&Message> = client.history[before_history_len..]
        .iter()
        .flat_map(|(_, b)| b.iter())
        .collect();
    assert!(
        !mid_batch.iter().any(|m| {
            m.is(Opcode::MoveToCorrection)
                && PositionBody::read_body(&m.body)
                    .is_ok_and(|p| p.actor == FIRST_HERO_ACTOR && (p.x - airborne.x).abs() < 0.25)
        }),
        "mid-leap basic attack on Fold must defer airborne 0x042E"
    );
    assert!(client.model.actors[&FIRST_HERO_ACTOR].dashing);

    // 3. Complete flight at `landing` and verify reconnect equivalence matches the landing coordinate.
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_position(0, landing);
    }
    for _ in 0..8 {
        client.step(&[]);
    }
    let land_tick = client.room.lock().unwrap().world.tick;
    client.disconnect();
    client.connect();
    let landed_pos = client.model.actors[&FIRST_HERO_ACTOR].position;
    assert!(
        (landed_pos[0] - landing.x).abs() < 0.5,
        "landed Fold hero must rest at landing x={}, got {landed_pos:?}",
        landing.x
    );
    let (expected, seek) = client.keyframe_models();
    let seek_mismatches: Vec<_> = compare(&expected, &seek, land_tick)
        .into_iter()
        .filter(|m| Phase::KeyframeSeek.carries(m.field))
        .collect();
    assert!(
        seek_mismatches.is_empty(),
        "Fold mid-leap keyframe seek mismatches: {seek_mismatches:?}"
    );
}

#[tokio::test]
async fn halcyon_fold_knockback_holds_walk_clock_until_announced_landing_across_reconnect() {
    let queue = KnownQueue::SoloBotsFold;
    let roster = ["Fortress", "Lance", "Ardan", "Ringo", "Gwen", "Baron"];
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(FIRST_SEED));
    let mut client = Client::from_room(queue, rooms, room);
    let (fortress_id, lance_id, origin) = {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        let mut prog = room.world.entities.progression(1);
        prog.level = 4;
        prog.ability_ranks = [1, 1, 0];
        room.world.entities.set_progression(1, prog);
        room.world.entities.set_energy(1, 500.0);
        let origin = Position { x: -4.0, y: 0.0 };
        let from = Position { x: -5.5, y: 0.0 };
        room.world.entities.set_position(0, origin);
        room.world.entities.set_position(1, from);
        (room.world.entities[0].id, room.world.entities[1].id, origin)
    };
    client.disconnect();
    client.connect();

    // Lance B (`Gythian Wall`) knocks Fortress away on Halcyon Fold (`0x0403 ForcedMove`).
    let before_len = client.history.len();
    client.step(&[(
        lance_id,
        Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::Point(origin),
        },
    )]);
    let mut landing = None;
    for _ in 0..10 {
        let saw_kb = client.history[before_len..].iter().any(|(_, b)| {
            b.iter().any(|m| {
                m.is(Opcode::AutoMoveTo)
                    && ForcedMove::read_body(&m.body).is_ok_and(|f| f.actor == FIRST_HERO_ACTOR)
            })
        });
        if saw_kb {
            landing = Some(client.room.lock().unwrap().world.entities.position(0));
            break;
        }
        client.step(&[]);
    }
    let landing = landing.expect("Lance B on Fold must emit 0x0403 knockback on Fortress");
    assert!(
        landing.x > origin.x + 1.0,
        "knockback must displace Fortress away from Lance: {landing:?} vs {origin:?}"
    );

    // Issue a walk-back order during knockback flight: Fold must hold the hero at `landing`
    // while the slide runs, then allow walking back once the slide finishes.
    client.step(&[(fortress_id, Command::MoveTo(origin))]);
    let held_pos = client.room.lock().unwrap().world.entities.position(0);
    assert!(
        (held_pos.x - landing.x).abs() < 0.05,
        "Fold hero must stay held at landing during knockback flight: {held_pos:?} vs {landing:?}"
    );

    // After flight ends, the hero resumes walking back toward `origin`, and reconnect stays equivalent.
    for _ in 0..12 {
        client.step(&[]);
    }
    let after_pos = client.room.lock().unwrap().world.entities.position(0);
    assert!(
        after_pos.x < landing.x - 0.1,
        "hero must resume walking after knockback flight ends: {after_pos:?} vs {landing:?}"
    );
    let live = client.model.clone();
    let tick = client.room.lock().unwrap().world.tick;
    client.disconnect();
    client.connect();
    let mismatches = compare(&live, &client.model, tick);
    assert!(
        mismatches.is_empty(),
        "Fold knockback walk-hold reconnect mismatches: {mismatches:?}"
    );
}

#[tokio::test]
async fn aral_yates_flail_pull_and_overwatch_blink_emit_forced_moves_and_survive_reconnect() {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED + 41,
        ["Yates", "Ringo", "Gwen", "Baron", "Idris", "Lance"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let (yates_id, enemy_id, enemy_wire) = {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        let mut prog = room.world.entities.progression(0);
        prog.level = 6;
        prog.ability_ranks = [2, 2, 1];
        room.world.entities.set_progression(0, prog);
        let max_energy = room.world.entities.max_energy(0);
        room.world.entities.set_energy(0, max_energy);
        room.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        room.world
            .entities
            .set_position(1, Position { x: 5.0, y: 0.0 });
        room.world
            .entities
            .set_position(2, Position { x: 8.0, y: 0.0 });
        let enemy_id = room.world.entities[1].id;
        (
            room.world.entities[0].id,
            enemy_id,
            u32::from(wire_id(enemy_id)),
        )
    };
    client.disconnect();
    client.connect();

    // 1. Cast Yates A (`Wolf's Maw`) toward enemy 1 -> flail pull emits `0x0403 ForcedMove` on enemy.
    let before_moments = client.model.moments;
    let before_len = client.history.len();
    client.step(&[(
        yates_id,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 5.0, y: 0.0 }),
        },
    )]);
    for _ in 0..25 {
        client.step(&[]);
    }
    let saw_pull = client.history[before_len..].iter().any(|(_, b)| {
        b.iter().any(|m| {
            m.is(Opcode::AutoMoveTo)
                && ForcedMove::read_body(&m.body).is_ok_and(|f| f.actor == enemy_wire)
        })
    });
    assert!(
        saw_pull && client.model.moments > before_moments,
        "Yates A flail pull must deliver 0x0403 ForcedMove on hooked enemy {enemy_wire} (sim {enemy_id})"
    );

    // 2. Cast Yates C (`Iron Mandate`) targeting ally 2's point at x=8 ->
    // `ForcedMoveKind::Blink` emits `0x0409 TeleportTo` relocating Yates to x=8.
    let before_c = client.history.len();
    client.step(&[(
        yates_id,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position { x: 8.0, y: 0.0 }),
        },
    )]);
    for _ in 0..45 {
        client.step(&[]);
    }
    let saw_blink = client.history[before_c..].iter().any(|(_, b)| {
        b.iter().any(|m| {
            (m.is(Opcode::TeleportTo)
                && TeleportToBody::read_body(&m.body).is_ok_and(|t| t.actor == FIRST_HERO_ACTOR))
                || (m.is(Opcode::AutoMoveTo)
                    && ForcedMove::read_body(&m.body).is_ok_and(|f| f.actor == FIRST_HERO_ACTOR))
        })
    });
    assert!(
        saw_blink,
        "Yates C Overwatch leap must deliver 0x0409 TeleportTo (Blink) or 0x0403 ForcedMove on Yates"
    );
    assert!(
        (client.model.actors[&FIRST_HERO_ACTOR].position[0] - 8.0).abs() < 1.5,
        "Yates client position must relocate to ally x=8.0, got {:?}",
        client.model.actors[&FIRST_HERO_ACTOR].position
    );

    let live = client.model.clone();
    let tick = client.room.lock().unwrap().world.tick;
    client.disconnect();
    client.connect();
    let mismatches = compare(&live, &client.model, tick);
    assert!(
        mismatches.is_empty(),
        "Yates pull/blink reconnect mismatches: {mismatches:?}"
    );
}

#[tokio::test]
async fn aral_friendly_team_fogged_hero_damage_streams_041e_while_enemy_fog_damage_stays_hidden() {
    use halcyon_sim::{Event, ImpactEffect};

    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED + 51,
        ["Reim", "Ringo", "Gwen", "Baron", "Idris", "Lance"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let (ally_id, enemy_id, other_enemy_id, enemy_wire, initial_hp) = {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        // Seat 0 (team 0) and Seat 1 (team 1): start visible so reconnect restores exact HP=500,
        // then move enemy team into fog before injecting fogged damage.
        room.world
            .entities
            .set_position(0, Position { x: -20.0, y: 0.0 });
        room.world
            .entities
            .set_position(2, Position { x: -20.0, y: 0.0 });
        room.world
            .entities
            .set_position(4, Position { x: -20.0, y: 0.0 });
        room.world
            .entities
            .set_position(1, Position { x: -18.0, y: 0.0 });
        room.world
            .entities
            .set_position(3, Position { x: 40.0, y: 0.0 });
        room.world
            .entities
            .set_position(5, Position { x: 40.0, y: 0.0 });
        room.world.entities.set_hp(1, 500.0);
        let enemy_id = room.world.entities[1].id;
        (
            room.world.entities[0].id,
            enemy_id,
            room.world.entities[3].id,
            u32::from(wire_id(enemy_id)),
            500.0f32,
        )
    };
    client.disconnect();
    client.connect();
    let start_client_hp = client.model.actors[&enemy_wire].hp;
    assert!((start_client_hp - initial_hp).abs() < 1.0);

    // Move enemy 1 deep into fog before the damage tick.
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 40.0, y: 0.0 });

    let before_len = client.history.len();
    {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_hp(1, initial_hp - 50.0 - 77.0);
        room.tick_with_command_events(vec![
            Event::Combat(CombatEvent::Damage {
                source: ally_id,
                target: enemy_id,
                amount: 50.0,
                hp: initial_hp - 50.0,
                effect: ImpactEffect::Standard,
                projectile: None,
                presentation: None,
            }),
            Event::Combat(CombatEvent::Damage {
                source: other_enemy_id,
                target: enemy_id,
                amount: 77.0,
                hp: initial_hp - 127.0,
                effect: ImpactEffect::Standard,
                projectile: None,
                presentation: None,
            }),
        ]);
    }
    let tick = client.room.lock().unwrap().world.tick;
    client.drain(tick);

    let impacts: Vec<(u32, f32)> = client.history[before_len..]
        .iter()
        .flat_map(|(_, b)| b.iter())
        .filter(|m| m.is(Opcode::HealthImpact))
        .filter_map(|m| ImpactBody::read_body(&m.body).ok())
        .filter(|i| i.target == enemy_wire)
        .map(|i| (i.source, i.operand))
        .collect();
    assert!(
        impacts
            .iter()
            .any(|&(src, amt)| src == FIRST_HERO_ACTOR && (amt + 50.0).abs() < 0.05),
        "ARAL must stream friendly-team 0x041E through fog: {impacts:?}"
    );
    assert!(
        !impacts.iter().any(|&(_, amt)| (amt + 77.0).abs() < 0.05),
        "ARAL must keep enemy-vs-enemy fog 0x041E hidden: {impacts:?}"
    );
    assert!(
        (client.model.actors[&enemy_wire].hp - (start_client_hp - 50.0)).abs() < 1.0,
        "client model must apply only the friendly-team fogged damage"
    );
}

#[tokio::test]
async fn aral_quick_buy_and_sell_item_0437_044d_roundtrip_inventory_and_gold_across_reconnect() {
    let weapon_blade_template = halcyon_sim::BasicItem::WeaponBlade.template();

    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED + 61,
        ["Ringo", "Gwen", "Baron", "Idris", "Lance", "Ardan"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    {
        let mut room = client.room.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
        }
        let mut prog = room.world.entities.progression(0);
        prog.gold = 2000;
        room.world.entities.set_progression(0, prog);
    }
    client.disconnect();
    client.connect();

    // 1. Send C->S `0x0437 QuickBuyItem` for Weapon Blade.
    let quick_buy = Message::known(Opcode::QuickBuyItem, weapon_blade_template.to_be_bytes());
    let (buy_out, tick1) = {
        let mut room = client.room.lock().unwrap();
        let out = room.receive(0, 0, quick_buy).unwrap();
        (out, room.world.tick)
    };
    client.model.ingest(&buy_out, tick1);
    client.history.push((tick1, buy_out));
    client.step(&[]);

    let (&instance, _) = client.model.actors[&FIRST_HERO_ACTOR]
        .items
        .iter()
        .find(|(_, stack)| stack.template == weapon_blade_template)
        .expect("QuickBuyItem must grant Weapon Blade into WireClientModel inventory");
    let gold_after_buy = client.model.actors[&FIRST_HERO_ACTOR].gold;

    // 2. Send C->S `0x044D SellItem` for that instance and verify `0x044D` + `0x044B` + gold refund.
    let sell = ItemAction::Sell {
        actor: FIRST_HERO_ACTOR,
        instance,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let (sell_out, tick2) = {
        let mut room = client.room.lock().unwrap();
        let out = room.receive(0, 0, sell).unwrap();
        (out, room.world.tick)
    };
    client.model.ingest(&sell_out, tick2);
    client.history.push((tick2, sell_out));
    client.step(&[]);

    let actor = &client.model.actors[&FIRST_HERO_ACTOR];
    assert_eq!(actor.last_sold_item, Some(instance));
    assert!(!actor.items.contains_key(&instance));
    assert!(actor.gold > gold_after_buy);

    let live = client.model.clone();
    let tick3 = client.room.lock().unwrap().world.tick;
    client.disconnect();
    client.connect();
    let mismatches = compare(&live, &client.model, tick3);
    assert!(
        mismatches.is_empty(),
        "QuickBuy + SellItem reconnect mismatches: {mismatches:?}"
    );
}

#[tokio::test]
async fn aral_play_voice_over_0418_enforces_rate_limit_and_delivers_to_visible_allies_and_observers()
 {
    const VOICE_LINE_ID: u32 = 42;

    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED + 71,
        ["Ringo", "Gwen", "Baron", "Idris", "Lance", "Ardan"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let mut observer = {
        let mut room = client.room.lock().unwrap();
        let actors: Vec<_> = heroes(&room).collect();
        Spectator::open(&mut room, &actors, false)
    };

    let mut body = [0u8; 8];
    body[0..4].copy_from_slice(&FIRST_HERO_ACTOR.to_be_bytes());
    body[4..8].copy_from_slice(&VOICE_LINE_ID.to_be_bytes());
    let vo_req = Message::known(Opcode::PlayVoiceOver, body);

    // Wrong actor ID is dropped.
    let mut wrong_body = [0u8; 8];
    wrong_body[0..4].copy_from_slice(&(FIRST_HERO_ACTOR + 1).to_be_bytes());
    wrong_body[4..8].copy_from_slice(&VOICE_LINE_ID.to_be_bytes());
    let wrong_reply = client
        .room
        .lock()
        .unwrap()
        .receive(0, 0, Message::known(Opcode::PlayVoiceOver, wrong_body))
        .unwrap();
    assert!(wrong_reply.is_empty());

    // First valid request is echoed to sender and published to observers.
    let (first_reply, tick) = {
        let mut room = client.room.lock().unwrap();
        let out = room.receive(0, 0, vo_req.clone()).unwrap();
        (out, room.world.tick)
    };
    assert_eq!(first_reply.len(), 1);
    assert!(first_reply[0].is(Opcode::PlayVoiceOver));
    client.model.ingest(&first_reply, tick);
    observer.drain(tick);
    assert_eq!(
        client.model.voice_overs,
        vec![(FIRST_HERO_ACTOR, VOICE_LINE_ID)]
    );
    assert_eq!(
        observer.model.voice_overs,
        vec![(FIRST_HERO_ACTOR, VOICE_LINE_ID)]
    );

    // Immediate back-to-back request within 300ms is rate-limited.
    let second_reply = client.room.lock().unwrap().receive(0, 0, vo_req).unwrap();
    assert!(
        second_reply.is_empty(),
        "0x0418 PlayVoiceOver must enforce the 300ms per-seat rate limit"
    );
}

#[tokio::test]
async fn ranked_draft_skip_ban_0466_uses_little_endian_payload_and_advances_turn_across_reconnect()
{
    use halcyon_protocol::draft::{DraftAction, RankedDraftPhase};

    let skip = DraftAction::SkipBan { flags: 0x0102_0304 }.encode();
    assert_eq!(skip.opcode, Opcode::DraftSkipBan.raw());
    // Binary-verified LE u32 payload (Android `0x82648c`, Windows `0x4d6360`).
    assert_eq!(&skip.body[0..4], &0x0102_0304u32.to_le_bytes());
    assert_eq!(
        DraftAction::decode(&skip),
        Some(DraftAction::SkipBan { flags: 0x0102_0304 })
    );

    let data = GameData::builtin();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        Some(Arc::clone(data)),
    );
    let match_id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            match_id,
            players: players.clone(),
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            mode: KnownQueue::PvpRankedFive.as_str().into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();

    let mut live_seat0 = WireClientModel::default();
    let mut seat0_gen = 0u64;
    for (seat, &pid) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(256);
        let (_, _, generation, initial) = room.attach(pid, tx, watch::channel(false).0).unwrap();
        if seat == 0 {
            seat0_gen = generation;
            live_seat0.ingest(&initial, 0);
        }
    }
    assert_eq!(
        live_seat0.ranked_draft.as_ref().unwrap().phase,
        RankedDraftPhase::Ban
    );
    assert_eq!(live_seat0.ranked_draft.as_ref().unwrap().active_turn, 1);

    // Captain 0 skips ban 1 via LE `0x0466 DraftSkipBan`; slot 0 stays empty (`0`) and `active_turn` advances to 2.
    let out = shared.lock().unwrap().receive(0, 0, skip).unwrap();
    live_seat0.ingest(&out, 1);
    let after_skip = live_seat0.ranked_draft.clone().unwrap();
    assert_eq!(after_skip.phase, RankedDraftPhase::Ban);
    assert_eq!(after_skip.active_turn, 2);
    assert_eq!(after_skip.bans[0], 0);
    assert!(!after_skip.ban_locked[0]);

    // Reconnect seat 0 and verify exact `0x045B` parity.
    let reconnect_batch = {
        let mut room = shared.lock().unwrap();
        room.detach(0, 0, seat0_gen);
        let (tx, _rx) = mpsc::channel(256);
        room.attach(players[0], tx, watch::channel(false).0)
            .unwrap()
            .3
    };
    let mut rejoined = WireClientModel::default();
    rejoined.ingest(&reconnect_batch, 2);
    let rejoined_state = rejoined
        .ranked_draft
        .expect("reconnected seat 0 must receive 0x045B after SkipBan");
    assert_eq!(rejoined_state.phase, after_skip.phase);
    assert_eq!(rejoined_state.active_turn, after_skip.active_turn);
    assert_eq!(rejoined_state.ban_teams, after_skip.ban_teams);
    assert_eq!(rejoined_state.bans, after_skip.bans);
    assert_eq!(rejoined_state.ban_locked, after_skip.ban_locked);
    assert_eq!(rejoined_state.seats, after_skip.seats);
}

mod continuity;
mod handler_rules;
