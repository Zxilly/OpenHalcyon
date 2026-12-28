use super::actors::Actors;
use super::components::{
    ActorDeltaBatch, ActorIdentity, ActorNavigation, ActorProgression, ActorTransform,
    ActorVisibilityState, ActorVitals, LaneStep,
};
use super::rules::{Layout, WorldRules};
use super::score::{DamageSchool, PlayerScore, StructureDamage, TeamScore};
use crate::Event;
use crate::combat::shot::{HeroWindup, Launch, Payload, WeaponPlay};
use crate::combat::{AbilityBook, AbilitySlot, CastTarget, SpellEffect};
use crate::items::actives::ItemTarget;
use crate::items::aral_inventory::AralInventory;
use crate::items::shop::{BasicItem, HeldItem, ItemStats};
use crate::{CombatEvent, HeroAbilityEvent, ItemEvent, LifecycleEvent, ProgressionEvent};
use bevy_ecs::change_detection::DetectChangesMut;
use halcyon_data::{EntityTemplate, GameData, RULES_VERSION, Unit};
use serde::{Deserialize, Serialize};

/// Manual federation compatibility version covering the embedded data and simulation rules.
pub fn rules_version() -> &'static str {
    RULES_VERSION
}

/// Federation compatibility key returned as an owned `String` for queue configuration.
pub fn rules_digest(_data: Option<&GameData>) -> String {
    RULES_VERSION.to_owned()
}

/// Maximum finite horizontal world coordinate accepted from client aim/target requests.
/// Covers Halcyon Fold 3v3, Sovereign's Rise 5v5, and generous off-edge minimap taps
/// while rejecting malformed extreme floats (`f32::MAX`, `1e35`) that overflow vector norms.
pub const MAX_CLIENT_AIM_COORD: f32 = 1_000.0;
/// Maximum finite elevation coordinate accepted from client 3D aim vectors.
pub const MAX_CLIENT_AIM_HEIGHT: f32 = 250.0;

pub fn is_valid_client_point(p: Position) -> bool {
    p.x.is_finite()
        && p.y.is_finite()
        && p.x.abs() <= MAX_CLIENT_AIM_COORD
        && p.y.abs() <= MAX_CLIENT_AIM_COORD
}

pub fn is_valid_client_vector(vector: [f32; 3]) -> bool {
    is_valid_client_point(Position {
        x: vector[0],
        y: vector[2],
    }) && vector[1].is_finite()
        && vector[1].abs() <= MAX_CLIENT_AIM_HEIGHT
}

pub const TICK_HZ: u64 = 20;
pub(crate) const BASIC_ATTACK_WINDUP_TICKS: u64 = 3;
// c65272bb: no 040D. Of 30 observed 0415→961 pairs, 18 span zero
// 10 Hz resource updates and 12 span one. Estimate one simulation tick.
const VARYA_BEAM_TICKS: u64 = 1;

pub(crate) fn basic_attack_travel_ticks(distance: f32) -> u64 {
    (distance * TICK_HZ as f32 / 18.0).ceil() as u64
}

pub(crate) const SIGHT: f32 = 14.;
pub(crate) const LANE: f32 = 60.;
pub(crate) const RESPAWN: u64 = 240;
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}
impl Position {
    /// Planar progress of a fixed-duration move. The speed displayed by
    /// a client can include elevation, but the simulation lands on this tick.
    pub fn timed_step(self, goal: Self, elapsed: u64, span: u64) -> Self {
        if elapsed >= span {
            return goal;
        }
        let fraction = elapsed as f32 / span as f32;
        Self {
            x: self.x + (goal.x - self.x) * fraction,
            y: self.y + (goal.y - self.y) * fraction,
        }
    }

    pub(crate) fn dist(self, b: Self) -> f32 {
        (self.x - b.x).hypot(self.y - b.y)
    }
    pub(crate) fn advance(self, b: Self, speed: f32) -> Self {
        let d = self.dist(b);
        if d <= speed {
            return b;
        }
        let t = speed / d;
        Self {
            x: self.x + (b.x - self.x) * t,
            y: self.y + (b.y - self.y) * t,
        }
    }
}
/// The strongest active flat speed boost when it is a known linear ramp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlatSpeedDecay {
    pub start: u64,
    pub until: u64,
    pub amount: f32,
    /// Upper bound on other active, fixed or decreasing boosts in the same MAX group.
    pub runner_up: f32,
}

/// Which independently refreshing slow a viewer may have received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlowOrigin {
    Buff(crate::SimBuffKind),
    Equipment(crate::ItemSlow),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MoveSpeedSnapshot {
    pub base: f32,
    pub flat_bonus: f32,
    /// Permanent percentage amp only. Slow and haste are client-local and appear
    /// only in `effective`.
    pub pct_amp: f32,
    pub effective: f32,
    /// Replication metadata only. The instantaneous amount is already in `flat_bonus`.
    #[serde(skip)]
    pub flat_decay: Option<FlatSpeedDecay>,
}

impl MoveSpeedSnapshot {
    // Reserve 5e-4 headroom below 7.5 for accumulated f32 0x041C[18] wire deltas.
    pub const MAX_HERO_SPEED: f32 = 7.499_5;
}

/// Three-layer stat breakdown for hero replication (`0x03F3 HeroSpawn` & `0x041C` deltas).
///
/// Layer 0 holds pure hero base plus linear level growth; layer 1/2 fields hold
/// equipment, infusion, passive-skill, and talent bonuses without mutating base stats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeroStatLayers {
    pub max_hp: f32,
    pub max_energy: f32,
    pub wp: f32,
    pub armor: f32,
    pub shield: f32,
    pub attack_speed: f32,
    pub crit_damage: f32,
    pub max_hp_bonus: f32,
    pub max_energy_bonus: f32,
    pub wp_bonus: f32,
    #[serde(default)]
    pub wp_pct: f32,
    pub cp_bonus: f32,
    pub armor_bonus: f32,
    pub shield_bonus: f32,
    pub attack_speed_bonus: f32,
    pub cdr: f32,
    pub crit_chance: f32,
    pub crit_damage_bonus: f32,
    pub armor_pierce: f32,
    pub shield_pierce: f32,
}

/// Authoritative wire snapshot of one equipped item slot for `0x03F3 HeroSpawn`
/// embedded inventory encoding (keyframe / mid-match reconnect).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeroWireItemSlot {
    pub item_id: u32,
    pub handle: u32,
    pub stacks: u8,
    pub cooldown_remaining: f32,
    pub charges: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Hero,
    Minion,
    Tower,
    Crystal,
    Armory,
    Neutral,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Command {
    MoveTo(Position),
    Attack(u32),
    Cast {
        slot: AbilitySlot,
        target: CastTarget,
    },
    Learn(AbilitySlot),
    Buy(BasicItem),
    Sell {
        instance: u32,
    },
    DeployVisionTotem {
        instance: u32,
        point: Position,
    },
    DeployScoutTrap {
        instance: u32,
    },
    HitScoutCam {
        device: u32,
    },
    ConsumeInfusion {
        instance: u32,
    },
    ActivateReflexBlock {
        instance: u32,
    },
    ActivateHealingFlask {
        instance: u32,
    },
    ActivateSprintBoots {
        instance: u32,
    },
    ActivateItem {
        instance: u32,
        target: ItemTarget,
    },
    Recall,
    EmoteTaunt,
    Stop,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Stats {
    pub(crate) id: u16,
    pub(crate) hp: f32,
    pub(crate) weapon: f32,
    pub(crate) armor: f32,
    pub(crate) range: f32,
    pub(crate) speed: f32,
    pub(crate) energy: f32,
    pub(crate) shield: f32,
    /// Level-one template value, before growth and equipment.
    #[serde(skip)]
    pub(crate) base_shield: f32,
    pub(crate) growth: Growth,
    pub(crate) physiology: Option<Physiology>,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Physiology {
    pub(crate) hp_regen: f32,
    pub(crate) hp_regen_growth: f32,
    pub(crate) energy_regen: f32,
    pub(crate) energy_regen_growth: f32,
    pub(crate) attack_speed: f32,
    pub(crate) attack_speed_growth: f32,
    /// Official `stat_308` attack-speed scaling weight (`1.0` default; Baron `0.90`, Lance `0.75`, Grace `0.50`).
    #[serde(skip)]
    pub(crate) as_scale_weight: f32,
    /// Official `attack_delay_312` base attack delay seconds (`0.3` default; Amael `0.4`, Baron/Leo/Yates `0.5`, Lance `0.6`).
    #[serde(skip)]
    pub(crate) attack_delay: f32,
    pub(crate) collision_radius: f32,
    pub(crate) sight: f32,
    pub(crate) gold_bounty: f32,
    pub(crate) xp_bounty: f32,
}

pub(crate) fn basic_attack_collision_radius(actor: &Entity) -> f32 {
    const HERO_RADIUS: f32 = 0.7;
    const UNIT_RADIUS: f32 = 0.5;
    const TOWER_RADIUS: f32 = 2.15;
    const CRYSTAL_RADIUS: f32 = 2.5;
    actor
        .stats
        .physiology
        .map(|p| p.collision_radius)
        .filter(|radius| *radius > 0.)
        .unwrap_or(match actor.kind {
            Kind::Hero => HERO_RADIUS,
            Kind::Minion | Kind::Neutral => UNIT_RADIUS,
            Kind::Tower | Kind::Armory => TOWER_RADIUS,
            Kind::Crystal => CRYSTAL_RADIUS,
        })
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct Growth {
    pub(crate) hp: f32,
    pub(crate) energy: f32,
    pub(crate) weapon: f32,
    pub(crate) armor: f32,
    pub(crate) shield: f32,
}
pub(crate) const NAMES: [&str; 8] = [
    "Ringo",
    "OuterTurret5v5",
    "VainCrystal_Home_5v5",
    "VainCrystal_Away_5v5",
    "5v5_Minion_Melee",
    "5v5_Minion_Range",
    "5v5_Minion_Siege",
    "5v5_Minion_Captain",
];
impl Stats {
    pub(crate) const fn new(
        template: EntityTemplate,
        hp: f32,
        weapon: f32,
        armor: f32,
        range: f32,
        speed: f32,
    ) -> Self {
        let shield = if matches!(template, EntityTemplate::Ringo) {
            20.
        } else {
            armor
        };
        Self {
            id: template.as_raw(),
            hp,
            weapon,
            armor,
            range,
            speed,
            energy: if matches!(template, EntityTemplate::Ringo) {
                163.
            } else {
                0.
            },
            shield,
            base_shield: shield,
            physiology: None,
            growth: if matches!(template, EntityTemplate::Ringo) {
                Growth {
                    hp: 127.64,
                    energy: 23.,
                    weapon: 6.,
                    armor: 4.546,
                    shield: 3.182,
                }
            } else {
                let (hp, weapon) = match template {
                    EntityTemplate::MinionRange5v5 => (30., 5.),
                    EntityTemplate::MinionMelee5v5 => (53., 4.),
                    EntityTemplate::MinionSiege5v5 => (142., 5.),
                    EntityTemplate::MinionCaptain5v5 => (169., 5.),
                    _ => (0., 0.),
                };
                Growth {
                    hp,
                    energy: 0.,
                    weapon,
                    armor: 0.,
                    shield: 0.,
                }
            },
        }
    }
}
impl Stats {
    pub(crate) fn sight(self) -> f32 {
        self.physiology.map_or(SIGHT, |p| p.sight)
    }
    pub(crate) fn load(id: u16, u: &Unit, data: &GameData) -> Self {
        Self {
            id,
            physiology: data
                .full_unit(&u.name)
                .filter(|unit| unit.entity_type_id == Some(id))
                .map(|unit| Physiology {
                    hp_regen: unit.hp_regen,
                    hp_regen_growth: unit.hp_regen_per_level,
                    energy_regen: unit.energy_regen,
                    energy_regen_growth: unit.energy_regen_per_level,
                    attack_speed: unit.attack_speed,
                    attack_speed_growth: unit.attack_speed_per_level,
                    as_scale_weight: if unit.stat_308 > 0.0 {
                        unit.stat_308
                    } else {
                        1.0
                    },
                    attack_delay: if unit.attack_delay_312 > 0.0 {
                        unit.attack_delay_312
                    } else {
                        0.3
                    },
                    collision_radius: unit.collision_radius,
                    sight: unit.vision_range,
                    gold_bounty: unit.gold_bounty,
                    xp_bounty: unit.xp_bounty,
                }),
            hp: u.hp,
            energy: u.energy,
            weapon: u.weapon,
            armor: u.armor,
            shield: u.shield,
            base_shield: u.shield,
            range: u.range,
            speed: u.move_speed,
            growth: Growth {
                hp: u.hp_per_level,
                energy: u.energy_per_level,
                weapon: u.weapon_per_level,
                armor: u.armor_per_level,
                shield: u.shield_per_level,
            },
        }
    }
}
#[derive(bevy_ecs::component::Component, Debug, Clone, Serialize)]
pub struct Entity {
    pub id: u32,
    pub team: u8,
    pub kind: Kind,
    pub type_id: u16,
    pub bot: bool,
    /// Summoning hero actor ID for independent summoned pet entities (Petal Munions,
    /// Fortress Wolves, Ishtar Blades); `None` for normal heroes/minions/structures/neutrals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<u32>,
    pub inventory: Vec<HeldItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aral_inventory: Option<Box<AralInventory>>,
    pub item_stats: ItemStats,
    #[serde(skip)]
    pub(crate) stats: Stats,
}
impl Entity {
    /// Basic attacks and range-dependent equipment use the same attack
    /// form. Lance's 4.5-unit spear is melee (ARAL 02 #4442, +30 HP).
    /// Varya is ranged despite firing a beam without a tracked projectile.
    fn ranged_basic_at(&self, range: f32) -> bool {
        self.kind == Kind::Hero
            && range >= 4.
            && self.type_id != EntityTemplate::Lance.as_raw()
            && self.type_id != EntityTemplate::LanceBallLance.as_raw()
    }

    pub(crate) fn base_weapon(&self) -> f32 {
        (self.stats.weapon - self.item_stats.bonus_weapon).max(0.0)
    }

    /// The level-scaled attack speed before equipment and temporary effects.
    pub fn base_attack_speed(&self, level: u8) -> Option<f32> {
        self.stats
            .physiology
            .filter(|p| p.attack_speed > 0.)
            .map(|p| p.attack_speed + f32::from(level.saturating_sub(1)) * p.attack_speed_growth)
    }
}

/// An owned room at the host boundary. Fixed-tick systems borrow the same actors and state.
pub type World = Room<'static>;
pub struct Room<'w> {
    pub entities: Actors<'w>,
    pub(crate) state: super::fixed_tick::StateSlot<'w>,
    /// Scoped to a synchronous impact, never persisted between ECS systems.
    pub(crate) impact_projectile: Option<crate::ProjectileId>,
}
impl std::ops::Deref for Room<'_> {
    type Target = RoomState;
    fn deref(&self) -> &RoomState {
        &self.state
    }
}
impl std::ops::DerefMut for Room<'_> {
    fn deref_mut(&mut self) -> &mut RoomState {
        &mut self.state
    }
}
pub struct RoomState {
    pub tick: u64,
    pub winner: Option<u8>,
    pub(crate) stats: [Stats; 8],
    pub(crate) layout: super::rules::Layout,
    pub(crate) aral_units: crate::maps::aral::Units,
    pub(crate) aral_settlement: crate::maps::aral::Settlement,
    pub(crate) independent_bonesaw_stacks: bool,
    pub(crate) solo_inner_towers: [Stats; 2],
    pub(crate) solo_lane_rewards: Option<halcyon_data::SoloLaneRewards>,
    pub(crate) next_id: u32,
    hero_projectiles: u64,
    effect_instances: u32,
    pub(crate) captain_instances: u32,
    pub(crate) vision_device_ids: Vec<bevy_ecs::entity::Entity>,
    pub(crate) vision_charges: [crate::items::vision_devices::Charges; 6],
    pub(crate) next_item: u32,
    pub(crate) pending_item_events: Vec<Event>,
    pub(crate) seed: u64,
    pub(crate) crit_rng: u64,
    pub(crate) bot_difficulty: Option<halcyon_data::BotDifficulty>,
    pub(crate) bot_shop_deferred_until: [u64; 10],
    pub(crate) modern_ai_override: Option<bool>,
    pub(crate) bot_brains: crate::ai::BotBrains,
    pub(crate) first_wave: u64,
    pub(crate) wave_interval: u64,
    pub(crate) abilities: std::sync::Arc<AbilityBook>,
    pub(crate) ability_intents: std::sync::Arc<crate::ai::utility::HeroIntentCatalog>,
    pub(crate) shop: crate::items::shop::Shop,
    pub(crate) nav_budget: u8,
    pub(crate) steering_override: Option<bool>,
    pub(crate) external_bot_driver: bool,
    pub(crate) native_navigation: Option<Box<crate::nav::native_navigation::NativeNavigation>>,
    pub(crate) native_camps: Option<Vec<crate::maps::native_camps::NativeCampUnit>>,
    pub(crate) halcyon_fold: Option<Box<crate::maps::fold_3v3::FoldState>>,
    pub(crate) blitz: Option<Box<crate::maps::blitz::BlitzState>>,
    pub(crate) map_5v5: Option<Box<crate::maps::sovereigns_5v5::Map5v5State>>,
    pub(crate) first_blood: bool,
    pub(crate) scores: [PlayerScore; 10],
    pub(crate) ambient_gold: std::collections::BTreeMap<u32, crate::AmbientGold>,
    pub(crate) team_scores: [TeamScore; 2],
    pub(crate) structure_damage: StructureDamage,
    pub(crate) rally: [Option<Position>; 2],
    pub(crate) actor_deltas: ActorDeltaBatch,
    pub(crate) true_sight_active: bool,
    pub(crate) recall_states: [Option<crate::maps::sovereigns_5v5::RecallState>; 10],
    pub(crate) emote_taunts: super::emotes::EmoteTaunts,
    /// In ARAL, once a hero leaves their spawn platform alive, the shop stays
    /// locked until they die and respawn.
    pub(crate) aral_left_spawn: [bool; 6],
    pub(crate) active_buff_cache: super::buffs::Ledger,
}

/// Stable snapshot slot for an aggregate simulation status.
pub const fn sim_buff_instance(target: u32, kind: crate::SimBuffKind) -> u32 {
    0x40_0000 + ((target & 0x0FFF) << 8) + (kind as u32)
}
impl Entity {
    pub fn weapon_power(&self) -> f32 {
        self.stats.weapon
    }
    pub fn armor(&self) -> f32 {
        self.stats.armor
    }
    pub fn shield(&self) -> f32 {
        self.stats.shield
    }
}

pub(crate) fn base(team: u8) -> Position {
    Position {
        x: if team == 0 { 0. } else { LANE },
        y: 0.,
    }
}
impl Room<'_> {
    pub fn uses_baron_rocket_impact(&self) -> bool {
        self.hero_kit_enabled()
            && (self.is_5v5_enabled()
                || self
                    .blitz_state()
                    .is_some_and(|mode| mode.variant == crate::maps::blitz::BlitzVariant::Standard))
    }

    /// Tick spacing between rapid Jump Jets follow-up rockets (`3 ticks = 0.15s` at 20 Hz).
    pub const BARON_QUICK_VOLLEY_SPACING_TICKS: u64 = 3;

    /// Remaining rapid-volley rockets queued or armed by Baron's Jump Jets (B).
    ///
    /// Returns `2` on base Jump Jets landing, `3` when `Talent_Baron_TurboJets` is equipped,
    /// decrements on each launched volley rocket (`3 -> 2 -> 1 -> 0`), and returns `0` when
    /// inactive or expired.
    pub fn baron_quick_attack_charges(&self, actor_id: u32) -> u8 {
        let Some(index) = self.index(actor_id) else {
            return 0;
        };
        let e = &self.entities[index];
        if e.type_id != EntityTemplate::Baron.as_raw() || self.entities.hp(index) <= 0.0 {
            return 0;
        }
        self.entities
            .hero_kit(index)
            .filter(|kit| kit.empowered_attacks > 0 && kit.empowered_until > self.tick)
            .map_or(0, |kit| kit.empowered_attacks)
    }

    /// Whether Baron currently has an armed or in-progress Jump Jets rapid-volley window
    /// (`SimBuffKind::BaronJumpJetsHaste` / `0x041A [8, 9, 10] -> 0`).
    pub fn is_baron_quick_attack_active(&self, actor_id: u32) -> bool {
        self.baron_quick_attack_charges(actor_id) > 0
    }

    fn step_baron_quick_volley(&mut self, i: usize, events: &mut Vec<Event>) {
        let Some((remaining_before, locked_target, shot_mult)) =
            self.entities.hero_kit(i).and_then(|k| {
                (k.counters[0] > 0 && self.tick >= k.timers[0]).then_some((
                    k.counters[0],
                    k.counters[1],
                    if k.values[0] > 0.0 { k.values[0] } else { 1.0 },
                ))
            })
        else {
            return;
        };
        let source = self.entities[i].id;
        let team = self.entities[i].team;
        let e_pos = self.entities.position(i);
        let max_range = self.entity_attack_range(i) + 3.5;

        let target_idx = self
            .index(locked_target)
            .filter(|&j| {
                self.entities[j].team != team
                    && self.entities.hp(j) > 0.0
                    && !self.is_untargetable(j)
                    && self.visible_index(team, j)
                    && e_pos.dist(self.entities.position(j)) <= max_range
            })
            .or_else(|| {
                let mut best: Option<(u8, f32, u32, usize)> = None;
                for (j, cand) in self.entities.iter().enumerate() {
                    if cand.team == team
                        || self.entities.hp(j) <= 0.0
                        || self.is_untargetable(j)
                        || !self.visible_index(team, j)
                        || self.structure_protected(cand)
                    {
                        continue;
                    }
                    let d = e_pos.dist(self.entities.position(j));
                    if d > max_range {
                        continue;
                    }
                    let tier = match cand.kind {
                        Kind::Hero => 0,
                        Kind::Minion => 1,
                        Kind::Tower | Kind::Armory | Kind::Crystal => 2,
                        Kind::Neutral => 3,
                    };
                    if best.is_none_or(|(bt, bd, bid, _)| {
                        tier.cmp(&bt)
                            .then_with(|| d.total_cmp(&bd))
                            .then_with(|| cand.id.cmp(&bid))
                            == std::cmp::Ordering::Less
                    }) {
                        best = Some((tier, d, cand.id, j));
                    }
                }
                best.map(|(_, _, _, j)| j)
            });

        let Some(j) = target_idx else {
            if let Some(kit) = self.entities.hero_kit_mut(i) {
                kit.counters[0] = 0;
                kit.counters[1] = 0;
                kit.timers[0] = 0;
                kit.values[0] = 0.0;
                kit.empowered_attacks = 0;
                kit.empowered_until = 0;
                kit.buffs
                    .retain(|b| b.represented_by != Some(crate::SimBuffKind::BaronJumpJetsHaste));
            }
            self.emit_sim_buff_removed(
                source,
                crate::SimBuffKind::BaronJumpJetsHaste,
                false,
                events,
            );
            return;
        };

        let target_id = self.entities[j].id;
        let target_kind = self.entities[j].kind;
        let target_team = self.entities[j].team;
        let t_pos = self.entities.position(j);
        let kit_atk = self.kit_bonus_stats(i);
        let kit_def = self.kit_bonus_stats(j);
        let e = &self.entities[i];
        let t = &self.entities[j];
        let e_rt = self.entities.item_runtime(i);
        let t_rt = self.entities.item_runtime(j);
        let base_wp = (e.stats.weapon + kit_atk.weapon_flat) * (1.0 + kit_atk.weapon_pct);
        let eff_wp = base_wp * 1.25;
        let base_armor = crate::items::actives::armor_with_shred(t, t_rt, self.tick);
        let eff_armor = ((base_armor + kit_def.armor_flat) * (1.0 + kit_def.armor_pct)).max(0.0);
        let item_stats = e.item_stats;
        let armor_pierce = item_stats.armor_pierce + kit_atk.armor_pierce;
        let impact_basic = item_stats.has_attack_passives() || e_rt.is_some() || t_rt.is_some();
        let multiplier = if matches!(target_kind, Kind::Hero | Kind::Minion) {
            if kit_atk.crit_chance == 0.0 && kit_atk.crit_damage == 0.0 {
                crate::items::shop::weapon_multiplier(&mut self.state.crit_rng, item_stats)
            } else {
                let mut items = item_stats;
                items.crit_chance = (items.crit_chance + kit_atk.crit_chance).min(1.0);
                items.crit_damage += kit_atk.crit_damage;
                crate::items::shop::weapon_multiplier(&mut self.state.crit_rng, items)
            }
        } else {
            1.0
        };
        let buff_mult = self.hero_5v5_weapon_multiplier(source, target_kind);
        let raw = eff_wp * multiplier * buff_mult * (1.0 + kit_atk.damage_amp) * shot_mult;
        let damage = self.weapon_after_armor(e, raw, eff_armor, armor_pierce);
        let nominal =
            (self.is_aral_lane() && t.type_id == EntityTemplate::Rona.as_raw()).then_some(raw);
        let was_crit = multiplier > 1.01;
        let baron_splash = base_wp * 0.9 * shot_mult;
        let travel = basic_attack_travel_ticks(e_pos.dist(t_pos));
        let proj_id = self.next_hero_projectile();

        events.push(
            CombatEvent::Attack {
                projectile: Some(proj_id),
                source,
                target: target_id,
            }
            .into(),
        );
        self.reveal_attacker_to_team(i, target_team);

        let impact = if impact_basic {
            SpellEffect::basic_impact
        } else {
            SpellEffect::impact
        };
        if self.uses_baron_rocket_impact() {
            self.entities.spawn_spell(
                impact(
                    self.tick + 1,
                    source,
                    team,
                    target_id,
                    damage,
                    DamageSchool::Weapon,
                )
                .with_attack_damage(was_crit, nominal)
                .with_kit_basic_hit()
                .with_baron_splash(Some(baron_splash))
                .defer_hero_projectile(proj_id, self.tick, HeroWindup::Baron, 0.0),
            );
        } else {
            self.entities.spawn_spell(
                impact(
                    self.tick + travel.max(1),
                    source,
                    team,
                    target_id,
                    damage,
                    DamageSchool::Weapon,
                )
                .with_attack_damage(was_crit, nominal)
                .with_kit_basic_hit()
                .launched(proj_id, target_id)
                .with_basic_projectile_release(self.tick)
                .with_baron_splash(Some(baron_splash)),
            );
        }

        if kit_atk.lifesteal > 0.0
            && damage > 0.0
            && matches!(target_kind, Kind::Hero | Kind::Minion | Kind::Neutral)
        {
            let mut vitals = self.entities.vitals(i);
            if vitals.hp > 0.0 {
                let healed = (damage * kit_atk.lifesteal).min(vitals.max_hp - vitals.hp);
                if healed > 0.0 {
                    vitals.hp += healed;
                    self.entities.set_vitals_accounted(
                        i,
                        vitals,
                        crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                    );
                    events.push(
                        CombatEvent::Heal {
                            source,
                            target: source,
                            amount: healed,
                            hp: vitals.hp,
                            kind: crate::HealKind::Lifesteal,
                        }
                        .into(),
                    );
                }
            }
        }
        self.kit_on_basic_attack_started(i, target_id);

        let remaining = remaining_before.saturating_sub(1);
        let now_tick = self.tick;
        if let Some(kit) = self.entities.hero_kit_mut(i) {
            kit.counters[0] = remaining;
            kit.empowered_attacks = remaining as u8;
            if remaining > 0 {
                kit.counters[1] = target_id;
                kit.timers[0] = now_tick + Self::BARON_QUICK_VOLLEY_SPACING_TICKS;
                kit.empowered_until = kit.empowered_until.max(
                    now_tick + u64::from(remaining) * Self::BARON_QUICK_VOLLEY_SPACING_TICKS + 4,
                );
            } else {
                kit.counters[1] = 0;
                kit.timers[0] = 0;
                kit.values[0] = 0.0;
                kit.empowered_until = 0;
                kit.buffs
                    .retain(|b| b.represented_by != Some(crate::SimBuffKind::BaronJumpJetsHaste));
            }
        }
        if remaining > 0 {
            let rem_ticks = self
                .entities
                .hero_kit(i)
                .map_or(0, |k| k.empowered_until.saturating_sub(now_tick));
            self.emit_sim_buff_applied(
                crate::ActiveSimBuff {
                    instance: sim_buff_instance(source, crate::SimBuffKind::BaronJumpJetsHaste),
                    target: source,
                    source,
                    kind: crate::SimBuffKind::BaronJumpJetsHaste,
                    remaining_seconds: rem_ticks as f32 / TICK_HZ as f32,
                    stacks: remaining,
                },
                events,
            );
        } else {
            self.emit_sim_buff_removed(
                source,
                crate::SimBuffKind::BaronJumpJetsHaste,
                false,
                events,
            );
        }
    }

    /// Returns the native `.navmesh` ground height (`y`) at world horizontal coordinates `p`, if loaded.
    pub fn ground_height(&self, p: Position) -> Option<f32> {
        self.state
            .native_navigation
            .as_ref()
            .and_then(|map| map.height_at(p))
    }

    /// Walkable surface height for stationary spawns, including impacts
    /// beyond a walkable edge. Does not displace the actor or its target.
    pub fn placement_height(&self, p: Position) -> Option<f32> {
        self.state.native_navigation.as_ref()?.placement_height(p)
    }

    /// Enables or disables external virtual-player bot driving (`Room` submits AI hero
    /// commands through the unified `World::command` pipeline instead of `World::step`
    /// running hero bot brains inline). Defaults to `false` for standalone `halcyon-sim` tests.
    pub fn set_external_bot_driver(&mut self, enabled: bool) {
        self.state.external_bot_driver = enabled;
    }

    /// Returns whether hero bots are driven externally via [`Self::plan_virtual_player_commands`].
    pub fn external_bot_driver(&self) -> bool {
        self.state.external_bot_driver
    }

    /// Returns Idris's unlocked Divergent Paths `(wp_path_blink, cp_path_ranged)` for `actor_id`.
    /// Both paths unlock immediately when `Talent_Idris_PathOfTheSeeker` (`IdrisBothPaths`) is
    /// equipped; otherwise WP unlocks at `>= 100` bonus WP and CP unlocks at `>= 100` CP.
    pub fn idris_unlocked_paths(&self, actor_id: u32) -> (bool, bool) {
        let Some(i) = self.index(actor_id) else {
            return (false, false);
        };
        self.idris_unlocked_paths_index(i)
    }

    pub(crate) fn idris_unlocked_paths_index(&self, index: usize) -> (bool, bool) {
        crate::heroes::kits::idris_unlocked_paths_for_room(self, index)
    }

    /// Shroudstep's Delay From Damage and LOCKOUT_WEAPON_RATIO. The
    /// replicated 826 and the barrier eligibility check share one interval.
    pub fn idris_barrier_lockout_ticks(&self, index: usize) -> u64 {
        let bonus = self.entities[index].item_stats.bonus_weapon;
        crate::heroes::engine::seconds_to_ticks((7.0 - bonus * 0.03).max(1.5))
    }

    /// Drain and return the reactive actor deltas collected during the most recent `FixedTick`.
    pub fn take_actor_deltas(&mut self) -> ActorDeltaBatch {
        std::mem::take(&mut self.state.actor_deltas)
    }

    /// Borrow the reactive actor deltas collected during the most recent `FixedTick`.
    pub fn actor_deltas(&self) -> &ActorDeltaBatch {
        &self.state.actor_deltas
    }

    pub(crate) fn equipment_defenses(&self, hero: &Entity) -> (f32, f32) {
        let mut armor = 0.;
        let mut shield = 0.;
        for held in &hero.inventory {
            for (stat, value) in self.item_modifiers(held.kind) {
                match stat {
                    crate::NativeItemStat::Armor => armor += value,
                    crate::NativeItemStat::Shield => shield += value,
                    _ => {}
                }
            }
        }
        let (inf_armor, inf_shield) =
            crate::items::infusions::active_defenses(hero, &self.state.shop);
        (armor + inf_armor, shield + inf_shield)
    }

    /// Three-layer stat breakdown for the hero at `index` (`0x03F3` / `0x041C` replication).
    pub fn hero_stat_layers(&self, index: usize) -> HeroStatLayers {
        let Some(e) = self.entities.get(index) else {
            return HeroStatLayers::default();
        };
        let level = self.entities.level(index).clamp(1, 12);
        let extra = f32::from(level - 1);
        let vitals = self.entities.vitals(index);
        let kit_bonus = if self.hero_kit_enabled() || self.entities.hero_kit(index).is_some() {
            self.hero_effect_bonuses(index)
        } else {
            crate::heroes::engine::KitStatBonus::default()
        };

        let raw_base_hp = if self.is_aral_lane() {
            crate::maps::aral::base_health(&e.stats, level)
        } else {
            e.stats.hp + extra * e.stats.growth.hp
        };
        let max_hp = raw_base_hp.min(vitals.max_hp).max(0.0);
        let max_hp_bonus = (vitals.max_hp - max_hp).max(0.0);

        let raw_base_energy = e.stats.energy + extra * e.stats.growth.energy;
        let max_energy = raw_base_energy.min(vitals.max_energy).max(0.0);
        let max_energy_bonus = (vitals.max_energy - max_energy).max(0.0);

        let (item_armor, item_shield) = self.equipment_defenses(e);

        let wp = e.base_weapon();
        let armor = (e.stats.armor - item_armor).max(0.0);
        let shield = if self.is_aral_lane() && e.kind == Kind::Hero {
            crate::maps::aral::base_shield(&e.stats, level)
        } else {
            (e.stats.shield - item_shield).max(0.0)
        };
        let attack_speed = e.base_attack_speed(level).unwrap_or(1.0);

        let total_wp_flat = e.item_stats.bonus_weapon + kit_bonus.weapon_flat;
        let wp_bonus = total_wp_flat + (wp + total_wp_flat) * kit_bonus.weapon_pct;

        let total_cp_flat = e.item_stats.crystal + kit_bonus.crystal_flat;
        let cp_bonus = total_cp_flat + total_cp_flat * kit_bonus.crystal_pct;

        let total_armor_flat = item_armor + kit_bonus.armor_flat;
        let mut armor_bonus = total_armor_flat + (armor + total_armor_flat) * kit_bonus.armor_pct;

        let total_shield_flat = item_shield + kit_bonus.shield_flat;
        let shield_bonus = total_shield_flat + (shield + total_shield_flat) * kit_bonus.shield_pct;

        let mut attack_speed_bonus = e.item_stats.attack_speed + kit_bonus.attack_speed;
        if let Some(rt) = self.entities.item_runtime(index) {
            if self.state.tick < rt.armor_shred_until && rt.armor_shred_stacks > 0 {
                let shred_pct =
                    (f32::from(rt.armor_shred_stacks) * rt.armor_shred_per_stack).clamp(0.0, 0.9);
                armor_bonus -= (armor + armor_bonus).max(0.0) * shred_pct;
            }
            if self.state.tick < rt.atlas_debuff_until && rt.atlas_as_slow > 0.0 {
                let total_as = (attack_speed + attack_speed_bonus).max(1.0);
                attack_speed_bonus -= total_as * rt.atlas_as_slow.clamp(0.0, 0.9);
            }
        }
        let cdr = (e.item_stats.cooldown + kit_bonus.cooldown_accel).max(0.0);
        let crit_chance = (e.item_stats.crit_chance + kit_bonus.crit_chance).max(0.0);
        let crit_damage_bonus = e.item_stats.crit_damage + kit_bonus.crit_damage;
        let armor_pierce = (e.item_stats.armor_pierce + kit_bonus.armor_pierce).clamp(0.0, 1.0);
        let shield_pierce = (e.item_stats.shield_pierce + kit_bonus.shield_pierce).clamp(0.0, 1.0);

        HeroStatLayers {
            max_hp,
            max_energy,
            wp,
            armor,
            shield,
            attack_speed,
            crit_damage: 0.5,
            max_hp_bonus,
            max_energy_bonus,
            wp_bonus,
            wp_pct: self.solo_rise_weapon_pct(e),
            cp_bonus,
            armor_bonus,
            shield_bonus,
            attack_speed_bonus,
            cdr,
            crit_chance,
            crit_damage_bonus,
            armor_pierce,
            shield_pierce,
        }
    }

    /// Alternate health pool `(current_alt_hp, max_alt_hp)` for heroes with a secondary HP bar
    /// (`stat[44] max_alt_hp` / `res[1] alt_hp`, currently Alpha's Reboot pool).
    pub fn actor_alt_hp(&self, actor_id: u32) -> Option<(f32, f32)> {
        let index = self.index(actor_id)?;
        let e = &self.entities[index];
        if e.kind != Kind::Hero || e.type_id != EntityTemplate::Alpha.as_raw() {
            return None;
        }
        let max_alt_hp = crate::heroes::native::reboot::max_reboot_hp(&self.entities, index);
        if self.is_5v5_enabled() || self.is_aral_lane() {
            // In Solo c65272bb resource 1 starts empty. Its level-two SET
            // persists at 110/120/130 s despite the 85 s cooldown at 56.5 s.
            // ARAL ff8a37e1 starts at level four with zero in the same
            // pool. The first level-up (#11578..11580) fills it.
            // The active reboot body's health is tracked by resource 0.
            let initial = if self.is_aral_lane() {
                crate::maps::aral::START_LEVEL
            } else {
                1
            };
            let current = if self.entities.level(index) == initial {
                0.
            } else {
                max_alt_hp
            };
            return Some((current, max_alt_hp));
        }
        let current_alt_hp = match self.entities.reboot(index) {
            Some(crate::heroes::native::reboot::Phase::Rebooting { .. }) => {
                self.entities.hp(index).clamp(0.0, max_alt_hp)
            }
            Some(crate::heroes::native::reboot::Phase::Recharging { until, .. })
                if self.state.tick < until =>
            {
                0.0
            }
            _ => max_alt_hp,
        };
        Some((current_alt_hp, max_alt_hp))
    }

    /// Owner hero actor ID if `actor_id` is an independent summoned pet entity.
    pub fn actor_owner(&self, actor_id: u32) -> Option<u32> {
        let index = self.index(actor_id)?;
        self.entities[index].owner
    }

    /// Authoritative equipped item wire slots for `0x03F3 HeroSpawn` embedded inventory
    /// population (mid-match keyframe / reconnect with active cooldowns and charges).
    pub fn hero_item_wire_slots(&self, index: usize) -> Vec<HeroWireItemSlot> {
        let Some(e) = self.entities.get(index) else {
            return Vec::new();
        };
        if e.kind != Kind::Hero {
            return Vec::new();
        }
        let tick = self.state.tick;
        let rt = self.entities.item_runtime(index);
        let active_rules = &self.state.shop.effect_rules.active;
        let rem_secs =
            |ready_tick: u64| -> f32 { ready_tick.saturating_sub(tick) as f32 / TICK_HZ as f32 };
        let slot_state = |template: u32| -> (f32, u8) {
            if template == crate::AralStarter::HealingFlask.grant().template {
                let remaining = rem_secs(e.item_stats.flask_ready);
                return (
                    remaining,
                    u8::from(self.is_5v5_enabled() && remaining == 0.),
                );
            }
            if template == crate::AralStarter::VisionTotem.grant().template {
                let (avail, rem) = self.cam_charge_snapshot(index);
                return (rem as f32 / TICK_HZ as f32, avail);
            }
            let Some(kind) = BasicItem::from_template(template) else {
                return (0.0, 0);
            };
            match kind {
                BasicItem::SprintBoots if self.is_5v5_enabled() => {
                    let remaining = rem_secs(e.item_stats.sprint_ready);
                    (remaining, u8::from(remaining == 0.))
                }
                BasicItem::SprintBoots
                | BasicItem::TravelBoots
                | BasicItem::JourneyBoots
                | BasicItem::HalcyonChargers => (rem_secs(e.item_stats.sprint_ready), 0),
                BasicItem::WarTreads => (rem_secs(rt.map_or(0, |r| r.war_treads_ready)), 0),
                BasicItem::StormguardBanner | BasicItem::Stormcrown if self.is_5v5_enabled() => {
                    (rem_secs(rt.map_or(0, |r| r.stormguard_ready)), 0)
                }
                BasicItem::TeleportBoots => (rem_secs(rt.map_or(0, |r| r.teleport_ready)), 0),
                BasicItem::ReflexBlock | BasicItem::Aegis => {
                    (rem_secs(e.item_stats.reflex_ready.unwrap_or(0)), 0)
                }
                BasicItem::Crucible => (rem_secs(rt.map_or(0, |r| r.crucible_ready)), 0),
                BasicItem::FountainOfRenewal => (rem_secs(rt.map_or(0, |r| r.fountain_ready)), 0),
                BasicItem::AtlasPauldron => (rem_secs(rt.map_or(0, |r| r.atlas_ready)), 0),
                BasicItem::Shiversteel => (rem_secs(rt.map_or(0, |r| r.shiversteel_ready)), 0),
                BasicItem::ProtectorContract => (rem_secs(rt.map_or(0, |r| r.protector_ready)), 0),
                BasicItem::DragonbloodContract => {
                    (rem_secs(rt.map_or(0, |r| r.dragonblood_ready)), 0)
                }
                BasicItem::NullwaveGauntlet => (rem_secs(rt.map_or(0, |r| r.nullwave_ready)), 0),
                BasicItem::HalcyonPotion => (rem_secs(rt.map_or(0, |r| r.halcyon_potion_ready)), 1),
                BasicItem::Flare | BasicItem::ScoutTrap => (0.0, 1),
                BasicItem::Flaregun | BasicItem::Contraption | BasicItem::FlareLoader => {
                    let max_c = match kind {
                        BasicItem::Contraption => active_rules.contraption_charges,
                        BasicItem::FlareLoader => active_rules.flare_loader_charges,
                        _ => active_rules.flaregun_charges,
                    };
                    let spent = rt.map_or(0, |r| r.flare_spent);
                    let avail = max_c.saturating_sub(spent);
                    let cd =
                        rem_secs(rt.map_or(0, |r| r.flare_cast_ready.max(r.flare_recharge_at)));
                    (cd, avail)
                }
                BasicItem::ScoutPak | BasicItem::ScoutTuff | BasicItem::SuperScout2000 => {
                    let (avail, rem) = self.cam_charge_snapshot(index);
                    (rem as f32 / TICK_HZ as f32, avail)
                }
                _ => (0.0, 0),
            }
        };

        if let Some(aral) = &e.aral_inventory {
            aral.slots()
                .iter()
                .flatten()
                .map(|item| {
                    let (cooldown_remaining, charges) = slot_state(item.template);
                    HeroWireItemSlot {
                        item_id: item.template,
                        handle: item.instance,
                        stacks: item.stacks,
                        cooldown_remaining,
                        charges,
                    }
                })
                .collect()
        } else {
            e.inventory
                .iter()
                .map(|held| {
                    let item_id = held.kind.template();
                    let (cooldown_remaining, charges) = slot_state(item_id);
                    HeroWireItemSlot {
                        item_id,
                        handle: held.instance,
                        stacks: 1,
                        cooldown_remaining,
                        charges,
                    }
                })
                .collect()
        }
    }

    /// Whether the turret/crystal at `index` currently has official Backdoor Protection
    /// (`Buff_Turret_BackdoorBarrier`) active because no living enemy minions are within
    /// its protection radius.
    pub fn turret_backdoor_active(&self, index: usize) -> bool {
        // In ARAL 00 #93888 the closest attacking lane unit's last 042E
        // is 23 units away. Lance still deals 178.5 / 1.58 to the exposed
        // Vain Turret. The separate guard chain continues to block inner towers.
        // Solo Rise structures carry the measured 041D barrier instead. Scaling
        // the hit as well would protect them twice.
        if self.is_solo_rise() || matches!(self.layout, Layout::Validation | Layout::Aral { .. }) {
            return false;
        }
        let Some(t) = self.entities.get(index) else {
            return false;
        };
        if t.kind != Kind::Tower || self.entities.hp(index) <= 0.0 {
            return false;
        }
        !self.enemy_lane_minion_in_range(index)
    }

    pub(crate) fn enemy_lane_minion_in_range(&self, index: usize) -> bool {
        let structure = &self.entities[index];
        let pos = self.entities.position(index);
        let radius = structure.stats.range.max(8.5);
        self.entities.iter().enumerate().any(|(j, other)| {
            other.kind == Kind::Minion
                && other.owner.is_none()
                && other.team != structure.team
                && self.entities.hp(j) > 0.0
                && self.entities.position(j).dist(pos) <= radius
        })
    }

    /// Remaining time for a live Rise Homeguard, including its combat lockout.
    pub fn homeguard_remaining_ticks_5v5(&self, actor_id: u32) -> u64 {
        if self.homeguard_5v5_speed(actor_id) <= 0. {
            return 0;
        }
        self.hero_buffs_5v5(actor_id)
            .map_or(0, |buffs| buffs.homeguard_until.saturating_sub(self.tick))
    }

    // Only the rules-free versions of Twirl and water use percentage haste.
    // With ability data, both bonuses already contribute to the flat layer.
    fn fallback_haste(&self, index: usize) -> f32 {
        let status = self.entities.status(index);
        if (status.water_speed_until > self.tick && status.water_speed_bonus.is_none())
            || (status.haste_until > self.tick
                && (self.state.abilities.ringo_b.is_none() || status.twirl_rank.is_none()))
        {
            1.25
        } else {
            1.
        }
    }

    /// Defer layer 2 until the seat's actual slow grants are known.
    pub fn actor_has_pace(&self, index: usize) -> bool {
        self.entities.status(index).active_slow_factor(self.tick) < 1.
            || self.fallback_haste(index) != 1.
    }

    /// Compensate only the part of the strongest slow missing from this view.
    /// A weaker, visible slow may still be running under a hidden one.
    pub fn actor_unrepresented_pace(
        &self,
        index: usize,
        mut received: impl FnMut(u32, SlowOrigin) -> bool,
    ) -> f32 {
        let status = self.entities.status(index);
        let mut strongest = 1_f32;
        let mut visible = 1_f32;
        let mut consider = |source, kind, factor: f32| {
            // Vain Crystal hits affect simulation only. Including them in
            // either minimum can hide a weaker, unreported hero slow.
            if self
                .entities
                .gameplay_index(source)
                .is_some_and(|i| self.entities[i].kind == Kind::Crystal)
            {
                return false;
            }
            strongest = strongest.min(factor);
            if factor < visible && received(source, kind) {
                visible = factor;
            }
            true
        };
        // Ordinary slows share a single buff slot. Use its strongest
        // non-crystal source, even while a stronger crystal hit is active.
        for slow in status.generic_slows(self.tick) {
            if consider(
                slow.source,
                SlowOrigin::Buff(crate::SimBuffKind::Slow),
                slow.factor,
            ) {
                break;
            }
        }
        for slow in status.ability_slows.iter().filter(|s| s.until > self.tick) {
            consider(slow.source, SlowOrigin::Buff(slow.rule.kind()), slow.factor);
        }
        for slow in status.item_slows.iter().filter(|s| s.until > self.tick) {
            consider(slow.source, SlowOrigin::Equipment(slow.item), slow.factor);
        }
        strongest / visible * self.fallback_haste(index)
    }

    /// Authoritative movement speed breakdown for the actor at `index`.
    pub fn actor_move_speed_snapshot(&self, index: usize) -> MoveSpeedSnapshot {
        self.actor_move_speed_for_view(index, false)
    }

    /// Remote ARAL clients account for Ylva's charge through its control
    /// grant. Exclude only that contribution before clipping wire layers.
    /// The authoritative walk always uses the full kit bonus.
    pub fn actor_move_speed_for_view(&self, index: usize, remote_aral: bool) -> MoveSpeedSnapshot {
        let Some(e) = self.entities.get(index) else {
            return MoveSpeedSnapshot::default();
        };
        if e.stats.speed <= 0. {
            return MoveSpeedSnapshot::default();
        }
        let status = self.entities.status(index);
        let kit_bonus = if self.hero_kit_enabled() || self.entities.hero_kit(index).is_some() {
            self.kit_bonus_stats(index)
        } else {
            crate::heroes::engine::KitStatBonus::default()
        };
        let river_5v5 = self.river_speed_5v5_bonus(e.id);
        // Solo #8189 and subsequent river pulses carry the signed buff
        // directly. No matching flat stat[18] changes appear in c65272bb.
        let (river_flat, river_action) = if self.is_solo_rise() {
            (0., river_5v5)
        } else {
            (river_5v5, 0.)
        };
        let homeguard_5v5 = self.homeguard_5v5_speed(e.id);
        let blitz_spawn = self.blitz_spawn_stage_speed(e.id);
        let blitz_travel = self.blitz_travel_speed(e.id);
        let rt = self.entities.item_runtime(index);
        let boot_travel =
            crate::items::actives::boot_travel_move_speed(e, rt, &self.state.shop, self.state.tick);
        let in_standard_blitz = self
            .blitz_state()
            .is_some_and(|b| b.variant == crate::maps::blitz::BlitzVariant::Standard);
        // Official Standard Blitz captures (`shadow-policy-visibility1128/reference`,
        // `OFF_NEXT_1125`, `OFF_PREV_1125`) emit 0 boot `0x041C[18]` deltas even with T3
        // boots equipped: StatBlock[18] L1 tracks `blitz_travel` (`3 x +0.1667 = +0.500`
        // OOC, `0.0` in combat); OpenHalcyon Standard Blitz omits `274..277` controllers,
        // so `bucket 0` stays `0.0` to match the wire 1:1.
        // ARAL follows the same rule on `StatBlock[18]`: in the retail streams `ff8a37e1`,
        // `8033dd36` and `b98d3255` every Sprint, Travel, Halcyon Chargers and War Treads
        // grant carries only its controller buffs (`274/275/276/277`), never a `+0.3`/`+0.5`
        // `0x041C[18]` delta (`Buff_Item_Travel` 273 is gated by `IsServer()` at `Vainglory.exe
        // 0x8f3310`, whereas `274/275/276/277` run client-side without `IsServer()` at
        // `0x8f25e0`/`0x8f3480`/`0x8f0040`/`0x8efcd0`, installing `ActionSpeedBoost(bucket=0)`).
        // Sovereign's Rise emits `Buff_Item_SprintBoots (274)` for `SprintBoots` (matching
        // retail `c65272bb` #5975..5977 and #38034..38036 with 0 `0x041C[18]`), so `SprintBoots`
        // moves into `bucket 0` (`+0.3` outside `StatBlock[18]`). T2/T3 boots in Rise and all
        // boots in Halcyon Fold / Blitz Revamp currently emit no `274..277` controllers and
        // replicate permanent boot speed through `StatBlock[18]`.
        let (boot_and_travel, boot_bucket0) = if in_standard_blitz {
            (blitz_travel, 0.)
        } else if let Layout::Aral { stage, .. } = &self.state.layout {
            // `libGameKindred.so 0xc772c8` (`ComputeSpeedBoosts`) takes MAX over `bucket 0`
            // permanent boot controllers (`274`/`275` = +0.3, `276`/`277` = +0.5; War Treads
            // grants controller `275`, which hardcodes `*Item_TravelBoots*.MOVE` = +0.3 at
            // `Vainglory.exe 0x8f3480`), then `0xc9ee8c` adds `bucket 0` + `bucket 1` outside
            // `StatBlock[18]` before multiplying by `(1 - slow)`.
            let bucket0 = e
                .inventory
                .iter()
                .map(|held| match held.kind {
                    crate::BasicItem::SprintBoots
                    | crate::BasicItem::TravelBoots
                    | crate::BasicItem::WarTreads => self
                        .state
                        .shop
                        .item_boot_move(crate::BasicItem::TravelBoots),
                    crate::BasicItem::JourneyBoots | crate::BasicItem::HalcyonChargers => {
                        self.state.shop.item_boot_move(held.kind)
                    }
                    _ => 0.,
                })
                .fold(0.0_f32, f32::max);
            (
                stage.travel.speed(e.id) + self.aral_gwen_travel_speed(e.id).unwrap_or_default(),
                bucket0,
            )
        } else if self.is_5v5_enabled() {
            // Retail Solo Rise (`c65272bb`) emits `BUFF 274` (`ItemSprintBoots`) with 0
            // `0x041C[18]` for Sprint Boots (`Vainglory.exe 0x8f25e0`, `+0.3` in `bucket 0`).
            // Keep `SprintBoots` off `StatBlock[18]` so the client never double-counts
            // `bucket 0 + StatBlock[18]`. Any higher-tier boots (which currently replicate
            // via `StatBlock[18]` without `275..277`) contribute only their net excess above
            // active `bucket 0` if held simultaneously.
            let bucket0 = if e.kind == Kind::Hero && e.has_item(crate::BasicItem::SprintBoots) {
                self.state
                    .shop
                    .item_boot_move(crate::BasicItem::TravelBoots)
            } else {
                0.
            };
            let flat_boot = (e.item_stats.boot_speed - bucket0).max(0.);
            (flat_boot + blitz_travel.max(boot_travel), bucket0)
        } else {
            (e.item_stats.boot_speed + blitz_travel.max(boot_travel), 0.)
        };
        let sprint_bonus = e.item_stats.active_sprint_speed(self.state.tick);
        let skedaddle_speed = crate::heroes::native::skedaddle::speed(status, self.state.tick);
        let pursuit_speed = status
            .captain_effects
            .read()
            .pursuit
            .filter(|p| self.state.tick < p.speed_until)
            .map_or(0., |p| p.speed);
        let sigil = status.sigil_speed * status.sigil_speed_until.saturating_sub(self.tick) as f32
            / status.sigil_speed_duration.max(1) as f32;
        // Client MovementComponent (0xc47700 / 0xc774fc) applies ActionSpeedBoost buffs
        // (254/253/278..282, Catherine A Pursuit, Gwen B Skedaddle) locally via MAX()
        // outside StatBlock[18]. Keep them out of `flat_bonus` so 0x041C[18] never
        // double-counts or emits spurious +2.75/-2.75 deltas.
        let action_speed_boost = blitz_spawn
            .max(self.aral_stage_speed(e.id))
            .max(homeguard_5v5)
            .max(sprint_bonus)
            .max(pursuit_speed)
            .max(skedaddle_speed)
            .max(kit_bonus.action_speed)
            .max(sigil);
        let item_active_ms =
            crate::items::actives::item_active_move_speed(e.stats.speed, rt, self.state.tick);
        let twirl = self.state.abilities.ringo_b.as_ref().zip(
            status
                .twirl_rank
                .filter(|_| status.haste_until > self.state.tick),
        );
        let pace = status.active_slow_factor(self.state.tick) * self.fallback_haste(index);
        let mut flat_bonus = river_flat
            + self.ace_minion_bonus(index, crate::AceBuff::MOVE_SPEED)
            + boot_and_travel
            + status
                .water_speed_bonus
                .filter(|_| status.water_speed_until > self.state.tick)
                .unwrap_or(0.)
            + twirl.map_or(0., |(b, r)| b.move_speed[r])
            + item_active_ms
            + kit_bonus.move_speed_flat;
        let base_amp = e.item_stats.move_speed_amp + kit_bonus.move_speed_pct;
        // The client derives slow and haste locally from the buff it was sent, so
        // `pace` stays out of the replicated layers. Folding it into `pct_amp`
        // emitted a 0x041C(attr=18, layer=2) delta on every slow edge and applied
        // the slow twice on the client.
        let mut pct_amp = if remote_aral && let Some((slow, true)) = self.ylva_charge_slow(index) {
            base_amp + slow
        } else {
            base_amp
        };
        let mut flat_decay = kit_bonus.flat_decay;
        // Cap the authoritative product once. The unslowed wire layers below
        // may need clipping even when the slowed movement is below the cap.
        let mut stat18_effective = ((e.stats.speed + flat_bonus) * (1. + base_amp) * pace).max(0.);
        if e.kind == Kind::Hero {
            // Permanent boot controllers contribute to ordinary walking even
            // though the client adds them outside StatBlock[18]. Reserve room
            // for that contribution in both the walk and the unslowed layers.
            // Temporary action boosts still apply separately below.
            let walk_cap = MoveSpeedSnapshot::MAX_HERO_SPEED.max(e.stats.speed);
            stat18_effective = stat18_effective.min((walk_cap - boot_bucket0 * pace).max(0.));
            let cap = (walk_cap - boot_bucket0).max(e.stats.speed);
            let mult = 1. + pct_amp;
            // Cap `flat_bonus` using `mult.max(1.0)` so `base + flat_bonus <= cap`
            // holds even when the permanent amp is negative (`mult < 1.0`); otherwise
            // replication emitting `sub=1` before `sub=2` spikes mid-tick StatBlock[18].
            if e.stats.speed + flat_bonus > cap || (e.stats.speed + flat_bonus) * mult > cap {
                flat_decay = None;
                let eff_mult = mult.max(1.0);
                let mut max_flat = ((cap / eff_mult) - e.stats.speed).max(0.);
                while max_flat > 0. && (e.stats.speed + max_flat) * eff_mult > cap {
                    max_flat = f32::from_bits(max_flat.to_bits() - 1);
                }
                flat_bonus = flat_bonus.min(max_flat);
                if (e.stats.speed + flat_bonus) * mult > cap && e.stats.speed + flat_bonus > 0. {
                    let mut capped_pct = (cap / (e.stats.speed + flat_bonus)) - 1.;
                    while (e.stats.speed + flat_bonus) * (1. + capped_pct) > cap {
                        capped_pct -= 1e-5;
                    }
                    pct_amp = capped_pct;
                }
            }
        }
        // Windup movement is scoped to the pending cast. Interruption and
        // release drop it without installing a dispellable slow or a buff timer.
        let startup_slow = self
            .entities
            .cast(index)
            .and_then(|cast| cast.startup_slow)
            .unwrap_or_default();
        let effective =
            (stat18_effective + boot_bucket0 * pace + action_speed_boost + river_action).max(0.)
                * (1. - startup_slow);
        MoveSpeedSnapshot {
            base: e.stats.speed,
            flat_bonus,
            pct_amp,
            effective,
            flat_decay,
        }
    }

    /// Tick at which `actor_id`'s active Recall (`Withdraw`) channel completes, if channeling.
    pub fn hero_recalling_until(&self, actor_id: u32) -> Option<u64> {
        let seat = actor_id
            .checked_sub(1)
            .and_then(|s| usize::try_from(s).ok())?;
        self.state
            .recall_states
            .get(seat)?
            .map(|recall| recall.complete_at)
    }

    /// Snapshot of active semantic buffs on `actor_id` with current remaining duration.
    pub fn active_actor_buffs(&self, actor_id: u32) -> Vec<crate::ActiveSimBuff> {
        use crate::{ActiveSimBuff, SimBuffKind, StealthKind};
        let Some(index) = self.index(actor_id) else {
            return Vec::new();
        };
        if self.entities.hp(index) <= 0. {
            return Vec::new();
        }
        let e = &self.entities[index];
        let tick = self.state.tick;
        let mut out = Vec::new();
        let push_timed = |out: &mut Vec<ActiveSimBuff>,
                          kind: SimBuffKind,
                          source: u32,
                          remaining_ticks: u64,
                          stacks: u32| {
            if remaining_ticks > 0 {
                if matches!(kind, SimBuffKind::MortalWound | SimBuffKind::HealingFlask)
                    && self.is_aral_lane()
                    && let Some(current) = self.state.active_buff_cache.single(actor_id, kind)
                {
                    out.push(ActiveSimBuff {
                        remaining_seconds: remaining_ticks as f32 / TICK_HZ as f32,
                        ..current
                    });
                    return;
                }
                out.push(ActiveSimBuff {
                    instance: sim_buff_instance(actor_id, kind),
                    target: actor_id,
                    source,
                    kind,
                    remaining_seconds: if kind == SimBuffKind::AmaelPowerReady {
                        -1.
                    } else {
                        remaining_ticks as f32 / TICK_HZ as f32
                    },
                    stacks,
                });
            }
        };

        if let Some(kit) = self.entities.hero_kit(index) {
            use crate::heroes::engine::MusicalNote;
            if e.type_id == EntityTemplate::Lance.as_raw() {
                push_timed(
                    &mut out,
                    SimBuffKind::LanceStaminaPause,
                    actor_id,
                    kit.timers[crate::heroes::kits::LANCE_STAMINA_PAUSE].saturating_sub(tick),
                    1,
                );
            }
            for (note, kind) in [
                (MusicalNote::Harmony, SimBuffKind::ViolaHarmonyNotes),
                (MusicalNote::Discord, SimBuffKind::ViolaDiscordNotes),
            ] {
                let stacks = kit.count_notes(note) as u32;
                if stacks > 0 {
                    out.push(ActiveSimBuff {
                        instance: sim_buff_instance(actor_id, kind),
                        target: actor_id,
                        source: actor_id,
                        kind,
                        remaining_seconds: -1.0,
                        stacks,
                    });
                }
            }
            if kit.musical_note_count == 3 {
                let kind = match kit.count_notes(MusicalNote::Discord) {
                    0 => SimBuffKind::ViolaTempestaReady,
                    1 => SimBuffKind::ViolaBallataReady,
                    2 => SimBuffKind::ViolaDissonanzaReady,
                    _ => SimBuffKind::ViolaLullabyReady,
                };
                out.push(ActiveSimBuff {
                    instance: sim_buff_instance(actor_id, kind),
                    target: actor_id,
                    source: actor_id,
                    kind,
                    remaining_seconds: -1.0,
                    stacks: 1,
                });
            }
            for (&mark, state) in &kit.marks {
                if let Some(kind) = crate::heroes::engine::mark_buff(mark) {
                    push_timed(
                        &mut out,
                        kind,
                        state.source_id,
                        state.until.saturating_sub(tick),
                        u32::from(state.stacks),
                    );
                }
            }
        }

        let spawn_speed_rem = self.blitz_spawn_speed_remaining_ticks(actor_id);
        push_timed(
            &mut out,
            SimBuffKind::SpawnStageMatchStartSpeedBoost,
            actor_id,
            spawn_speed_rem,
            1,
        );
        let spawn_recharge_rem = self.blitz_spawn_recharge_remaining_ticks(actor_id);
        push_timed(
            &mut out,
            SimBuffKind::SpawnStageRechargeAndSpeed,
            actor_id,
            spawn_recharge_rem,
            1,
        );
        if e.kind == Kind::Hero
            && let Some(buffs) = self.hero_buffs_5v5(actor_id)
        {
            // The inventory is authoritative for non-stacking passives. A recipe
            // consumes its components before reconciliation in this tick.
            for (item, kind) in [
                (BasicItem::SprintBoots, SimBuffKind::SprintBootsEquipped),
                (
                    BasicItem::StormguardBanner,
                    SimBuffKind::StormguardBannerEquipped,
                ),
                (BasicItem::Stormcrown, SimBuffKind::StormcrownEquipped),
            ] {
                if e.has_item(item) {
                    out.push(ActiveSimBuff {
                        instance: sim_buff_instance(actor_id, kind),
                        target: actor_id,
                        source: actor_id,
                        kind,
                        remaining_seconds: -1.,
                        stacks: 1,
                    });
                }
            }
            for (kind, until) in [
                (SimBuffKind::CrystalTreantOrb, buffs.crystal_treant_until),
                (SimBuffKind::WeaponTreantOrb, buffs.weapon_treant_until),
            ] {
                push_timed(&mut out, kind, actor_id, until.saturating_sub(tick), 1);
            }
        }
        let travel_stacks = self.blitz_travel_stacks(actor_id);
        if travel_stacks > 0 {
            out.push(ActiveSimBuff {
                instance: sim_buff_instance(actor_id, SimBuffKind::TravelSpeed),
                target: actor_id,
                source: actor_id,
                kind: SimBuffKind::TravelSpeed,
                remaining_seconds: -1.0,
                stacks: u32::from(travel_stacks),
            });
        }
        if let Some(runtime) = self.entities.item_runtime(index) {
            for sprint in &runtime.sprints {
                push_timed(
                    &mut out,
                    sprint.kind,
                    sprint.source,
                    sprint.until.saturating_sub(tick),
                    1,
                );
            }
        }

        let status = self.entities.status(index);
        push_timed(
            &mut out,
            SimBuffKind::HealingFlask,
            actor_id,
            status.flask_until.saturating_sub(tick),
            1,
        );
        status.stun.snapshot(actor_id, tick, &mut out);
        push_timed(
            &mut out,
            SimBuffKind::Root,
            status.root.source().unwrap_or(actor_id),
            status.root.remaining(tick),
            1,
        );
        if let Some(slow) = status.generic_slow(tick) {
            push_timed(
                &mut out,
                SimBuffKind::Slow,
                slow.source,
                slow.until - tick,
                1,
            );
        }
        for slow in &status.ability_slows {
            push_timed(
                &mut out,
                slow.rule.kind(),
                slow.source,
                slow.until.saturating_sub(tick),
                1,
            );
        }
        push_timed(
            &mut out,
            SimBuffKind::Silence,
            status.silence.source().unwrap_or(actor_id),
            status.silence.remaining(tick),
            1,
        );
        let reveal_rem = status
            .reveal_until
            .max(status.attack_reveal_until[0])
            .max(status.attack_reveal_until[1])
            .saturating_sub(tick);
        push_timed(&mut out, SimBuffKind::Revealed, actor_id, reveal_rem, 1);
        // Waterwall (ARAL 04 #22193), Vanguard, Arc Recursion and Reinforced
        // Walls and Healing Treants own their barrier marks. Keep independent, longer-lived
        // barriers in the ordinary status stream.
        // Towers and armories already expose their backdoor barrier as a resource.
        if !matches!(e.kind, Kind::Tower | Kind::Armory)
            && status.barrier_until > tick
            && status.barrier > 0.0
            && status.waterwall_until != Some(status.barrier_until)
            && !self.active_treant_buffs(actor_id).any(|grant| {
                grant.buff == crate::map_5v5::TreantBuff::Barrier
                    && tick + grant.remaining_ticks == status.barrier_until
            })
            && !self.entities.hero_kit(index).is_some_and(|kit| {
                use crate::heroes::engine::marks;
                [
                    marks::VANGUARD_GUARDED,
                    marks::VARYA_ARC_BARRIER,
                    marks::LANCE_REINFORCED_WALLS,
                ]
                .iter()
                .any(|key| {
                    kit.marks
                        .get(key)
                        .is_some_and(|mark| mark.until == status.barrier_until)
                })
            })
        {
            push_timed(
                &mut out,
                SimBuffKind::Barrier,
                status
                    .ability_barrier
                    .filter(|grant| grant.until == status.barrier_until)
                    .map_or(0, |grant| grant.caster),
                status.barrier_until.saturating_sub(tick),
                1,
            );
        }
        if status.haste_until > tick {
            let haste_rem = status.haste_until.saturating_sub(tick);
            push_timed(
                &mut out,
                SimBuffKind::AttackSpeedBoost,
                actor_id,
                haste_rem,
                1,
            );
            push_timed(
                &mut out,
                SimBuffKind::MoveSpeedBoost,
                actor_id,
                haste_rem,
                1,
            );
        }
        if let Some(recall_until) = self.hero_recalling_until(actor_id)
            && recall_until > tick
        {
            push_timed(
                &mut out,
                SimBuffKind::RecallChannel,
                actor_id,
                recall_until.saturating_sub(tick),
                1,
            );
        }

        // Keep the owner and duration from the same application. Damage
        // arriving later in the tick cannot reassign a debuff to its attacker.
        let (wound_until, wound_owner) =
            self.entities.item_runtime(index).map_or((0, None), |rt| {
                (rt.mortal_wounds_until, rt.mortal_wounds_source)
            });
        let (wound_until, wound_owner) = self
            .entities
            .hero_kit(index)
            .filter(|kit| kit.mortal_wound_until > wound_until)
            .map_or((wound_until, wound_owner), |kit| {
                (kit.mortal_wound_until, kit.mortal_wound_source)
            });

        if let Some(kit) = self.entities.hero_kit(index) {
            push_timed(
                &mut out,
                SimBuffKind::Fear,
                kit.fear_source,
                kit.fear_until.saturating_sub(tick),
                1,
            );
            push_timed(
                &mut out,
                SimBuffKind::Sleep,
                if kit.sleep_source != 0 {
                    kit.sleep_source
                } else {
                    actor_id
                },
                kit.sleep_until.saturating_sub(tick),
                1,
            );
            push_timed(
                &mut out,
                SimBuffKind::Taunt,
                kit.taunt_target,
                kit.taunt_until.saturating_sub(tick),
                1,
            );
            push_timed(
                &mut out,
                SimBuffKind::MortalWound,
                wound_owner.unwrap_or(actor_id),
                wound_until.saturating_sub(tick),
                1,
            );
            if kit.stealth_until > tick {
                let (kind, source) = match kit.stealth_source {
                    Some(src) => {
                        let k = match src.kind {
                            StealthKind::TakaSmokeBomb => SimBuffKind::SayocKakuStealth,
                            StealthKind::KestrelCamouflage => SimBuffKind::KestrelActiveCamo,
                            _ => SimBuffKind::Stealth,
                        };
                        (k, src.actor)
                    }
                    None => (SimBuffKind::Stealth, actor_id),
                };
                push_timed(
                    &mut out,
                    kind,
                    source,
                    kit.stealth_until.saturating_sub(tick),
                    1,
                );
            }
            push_timed(
                &mut out,
                SimBuffKind::Untargetable,
                actor_id,
                kit.untargetable_until.saturating_sub(tick),
                1,
            );

            // Six vertical-slice hero semantic buffs
            if let Some(ki) = kit.marks.get(&crate::heroes::engine::marks::KI)
                && ki.until > tick
                && ki.stacks > 0
                && e.type_id == EntityTemplate::Sayoc.as_raw()
            {
                push_timed(
                    &mut out,
                    SimBuffKind::SayocHouseKamuhaStack,
                    ki.source_id,
                    ki.until.saturating_sub(tick),
                    u32::from(ki.stacks),
                );
            }
            if e.type_id == EntityTemplate::Baron.as_raw()
                && kit.empowered_attacks > 0
                && kit.empowered_until > tick
            {
                push_timed(
                    &mut out,
                    SimBuffKind::BaronJumpJetsHaste,
                    actor_id,
                    kit.empowered_until.saturating_sub(tick),
                    u32::from(kit.empowered_attacks),
                );
            }
            if let Some(adr) = kit.marks.get(&crate::heroes::engine::marks::ADRENALINE)
                && adr.until > tick
                && adr.stacks > 0
                && e.type_id == EntityTemplate::Kestrel.as_raw()
            {
                push_timed(
                    &mut out,
                    SimBuffKind::KestrelAdrenaline,
                    adr.source_id,
                    adr.until.saturating_sub(tick),
                    u32::from(adr.stacks),
                );
            }
            if e.type_id == EntityTemplate::Sanfeng.as_raw() && kit.timers[0] > tick {
                push_timed(
                    &mut out,
                    SimBuffKind::SanfengCounterStance,
                    actor_id,
                    kit.timers[0].saturating_sub(tick),
                    1,
                );
            }
            if e.type_id == EntityTemplate::Glaive.as_raw()
                && kit.empowered_attacks > 0
                && kit.empowered_until > tick
                && kit.empowered_knockback > 0.0
            {
                push_timed(
                    &mut out,
                    SimBuffKind::GlaiveAfterburnEmpower,
                    actor_id,
                    kit.empowered_until.saturating_sub(tick),
                    u32::from(kit.empowered_attacks),
                );
            }
            if let Some(bs) = kit.marks.get(&crate::heroes::engine::marks::BLOODSONG)
                && bs.until > tick
                && bs.stacks > 0
                && e.type_id == EntityTemplate::Glaive.as_raw()
            {
                let kind = SimBuffKind::GlaiveBloodsongStack;
                out.push(ActiveSimBuff {
                    instance: sim_buff_instance(actor_id, kind),
                    target: actor_id,
                    source: bs.source_id,
                    kind,
                    remaining_seconds: -1.,
                    stacks: u32::from(bs.stacks),
                });
            }
            out.extend(self.live_hero_fortification(index));
            if kit.unstoppable_until > tick {
                use crate::heroes::engine::BuffStatKind;
                let guard = self.is_aral_lane()
                    && kit.buffs.iter().any(|b| {
                        b.stat == BuffStatKind::LanceGuard && b.until == kit.unstoppable_until
                    });
                push_timed(
                    &mut out,
                    if guard {
                        SimBuffKind::LanceGuardOverdrive
                    } else {
                        SimBuffKind::Unstoppable
                    },
                    actor_id,
                    kit.unstoppable_until.saturating_sub(tick),
                    1,
                );
            }
            if kit.empowered_attacks > 0
                && kit.empowered_until > tick
                && e.type_id != EntityTemplate::Baron.as_raw()
                && !(e.type_id == EntityTemplate::Glaive.as_raw() && kit.empowered_knockback > 0.0)
            {
                push_timed(
                    &mut out,
                    SimBuffKind::EmpowerAttacks,
                    actor_id,
                    kit.empowered_until.saturating_sub(tick),
                    u32::from(kit.empowered_attacks),
                );
            }
            let mut max_as_rem = 0u64;
            let mut max_ms_rem = 0u64;
            let mut max_dr_rem = 0u64;
            let mut max_stat_rem = 0u64;
            for b in &kit.buffs {
                use crate::heroes::engine::BuffStatKind;
                // ARAL Lance checks the incoming direction per hit. The
                // stance is active with zero unconditional mitigation.
                if b.owner_mark.is_some()
                    || b.represented_by.is_some()
                    || b.until <= tick
                    || (b.amount <= 0.0 && b.stat != BuffStatKind::LanceGuard)
                {
                    continue;
                }
                let rem = b.until.saturating_sub(tick);
                // Skip permanent passive-tier entries (duration > 5 min).
                if rem > 300 * TICK_HZ {
                    continue;
                }
                match b.stat {
                    BuffStatKind::AttackSpeed => max_as_rem = max_as_rem.max(rem),
                    // Cooldown bonuses (including Viola's notes and Ballata) have
                    // no generic stat visual and must not prolong another grant.
                    BuffStatKind::AttackRecoverySpeed
                    | BuffStatKind::ActionSpeed
                    | BuffStatKind::CooldownReduction => {}
                    BuffStatKind::MoveSpeedFlat | BuffStatKind::MoveSpeedPct => {
                        max_ms_rem = max_ms_rem.max(rem);
                    }
                    BuffStatKind::RoseOffensiveSpeed => push_timed(
                        &mut out,
                        SimBuffKind::BlackfeatherMoveSpeedAfterUlt,
                        actor_id,
                        rem,
                        1,
                    ),
                    BuffStatKind::LanceGuard => {
                        push_timed(&mut out, SimBuffKind::LanceGuard, actor_id, rem, 1)
                    }
                    BuffStatKind::DamageReduction => max_dr_rem = max_dr_rem.max(rem),
                    BuffStatKind::FortifiedHealth => {}
                    BuffStatKind::Armor
                    | BuffStatKind::Shield
                    | BuffStatKind::WeaponPowerFlat
                    | BuffStatKind::WeaponPowerPct
                    | BuffStatKind::CrystalPowerFlat
                    | BuffStatKind::CrystalPowerPct
                    | BuffStatKind::Lifesteal
                    | BuffStatKind::AttackRange
                    | BuffStatKind::CritChance
                    | BuffStatKind::DamageAmp => max_stat_rem = max_stat_rem.max(rem),
                }
            }
            if max_as_rem > 0 && !out.iter().any(|b| b.kind == SimBuffKind::AttackSpeedBoost) {
                push_timed(
                    &mut out,
                    SimBuffKind::AttackSpeedBoost,
                    actor_id,
                    max_as_rem,
                    1,
                );
            }
            if max_ms_rem > 0 && !out.iter().any(|b| b.kind == SimBuffKind::MoveSpeedBoost) {
                push_timed(
                    &mut out,
                    SimBuffKind::MoveSpeedBoost,
                    actor_id,
                    max_ms_rem,
                    1,
                );
            }
            if max_dr_rem > 0 {
                push_timed(
                    &mut out,
                    SimBuffKind::DamageReduction,
                    actor_id,
                    max_dr_rem,
                    1,
                );
            }
            if max_stat_rem > 0 {
                push_timed(&mut out, SimBuffKind::StatBoost, actor_id, max_stat_rem, 1);
            }
        } else if wound_until > tick {
            push_timed(
                &mut out,
                SimBuffKind::MortalWound,
                wound_owner.unwrap_or(actor_id),
                wound_until - tick,
                1,
            );
        }

        if e.type_id == EntityTemplate::Phinn.as_raw() && self.hero_kit_enabled() {
            out.push(ActiveSimBuff {
                instance: sim_buff_instance(actor_id, SimBuffKind::PhinnUnstoppable),
                target: actor_id,
                source: actor_id,
                kind: SimBuffKind::PhinnUnstoppable,
                remaining_seconds: -1.0,
                stacks: 1,
            });
        }

        out
    }

    pub(crate) fn record_pending_sim_buff(&mut self, buff: crate::ActiveSimBuff) {
        let mut events = Vec::new();
        self.emit_sim_buff_applied(buff, &mut events);
        self.state.pending_item_events.extend(events);
    }

    /// The individual mark's contribution, independent of other buffs,
    /// all item bonuses and the actor's total attack speed.
    pub fn active_attack_speed_grant(
        &self,
        actor: u32,
        kind: crate::SimBuffKind,
    ) -> Option<(crate::ActiveSimBuff, f32)> {
        use crate::heroes::engine::{BuffStatKind, mark_buff};
        let buff = self.state.active_buff_cache.single(actor, kind)?;
        let kit = self.entities.hero_kit(self.index(actor)?)?;
        let entry = kit.buffs.iter().find(|b| {
            b.stat == BuffStatKind::AttackSpeed
                && b.until > self.tick
                && b.owner_mark.and_then(mark_buff) == Some(kind)
        })?;
        Some((buff, entry.amount))
    }

    /// Hash both visible and hidden authoritative state for same-build replay checkpoints.
    pub fn state_digest(&self) -> String {
        #[derive(Serialize)]
        struct EntityDigest<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            attack_health: Option<&'a crate::heroes::engine::summon::AttackHealth>,
            mobile_bulwark_bonus: Option<f32>,
            long_shot: Option<crate::combat::native_combat::LongShot>,
            #[serde(skip_serializing_if = "Option::is_none")]
            speed_loader: Option<std::num::NonZeroU8>,
            #[serde(skip_serializing_if = "Option::is_none")]
            reboot: Option<crate::heroes::native::reboot::Phase>,
            #[serde(skip_serializing_if = "Option::is_none")]
            hero_kit: Option<&'a crate::heroes::engine::HeroKitState>,
            id: u32,
            team: u8,
            kind: Kind,
            type_id: u16,
            position: Position,
            hp: f32,
            max_hp: f32,
            gold: u32,
            bot: bool,
            energy: f32,
            max_energy: f32,
            level: u8,
            xp: f32,
            skill_points: u8,
            inventory: &'a [HeldItem],
            #[serde(skip_serializing_if = "Option::is_none")]
            aral_inventory: Option<&'a AralInventory>,
            item_stats: ItemStats,
            #[serde(skip_serializing_if = "Option::is_none")]
            item_runtime: Option<&'a crate::items::actives::ItemRuntimeState>,
            ability_ranks: [u8; 3],
        }
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                self.tick,
                self.winner,
                (self.seed, self.crit_rng),
                self.next_id,
                self.next_item,
                self.first_wave,
                self.wave_interval,
                (&self.stats, &self.layout, &self.aral_units),
                &self.abilities,
                &self.shop,
                self.first_blood,
                (&self.scores, &self.team_scores, &self.structure_damage),
                self.rally,
                self.nav_budget,
                (
                    self.entities.spell_snapshot::<SpellEffect>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::chakram::Chakram>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::lorelai::Water>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::sigil::Field>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::twister::Dash>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::arcane_fire::Pulse>(),
                    self.entities
                        .spell_snapshot::<crate::heroes::native::bulwark::Field>(),
                ),
            ),
        )
        .expect("finite simulation state");
        let frost = self
            .entities
            .spell_snapshot::<crate::heroes::native::reim::Frost>();
        if !frost.is_empty() {
            hash.update(b"frost");
            serde_json::to_writer(&mut hash, &frost).expect("finite frost state");
        }
        serde_json::to_writer(
            &mut hash,
            &(
                self.vision_devices().collect::<Vec<_>>(),
                &self.vision_charges,
            ),
        )
        .expect("finite vision device state");
        if self.hero_projectiles != 0 {
            hash.update(self.hero_projectiles.to_le_bytes());
        }
        if self.effect_instances != 0 {
            hash.update(b"effect");
            hash.update(self.effect_instances.to_le_bytes());
        }
        if self.captain_instances != 0 {
            hash.update(b"captain");
            hash.update(self.captain_instances.to_le_bytes());
        }
        let kit_effects = self
            .entities
            .spell_snapshot::<crate::heroes::engine::KitEffect>();
        if !kit_effects.is_empty() {
            serde_json::to_writer(&mut hash, &kit_effects).expect("finite hero kit effect state");
        }
        if let Some(rewards) = self.solo_lane_rewards {
            serde_json::to_writer(&mut hash, &rewards).expect("finite unit rewards");
        }
        if let Some(map) = &self.native_navigation {
            map.digest(&mut hash);
        }
        if let Some(camps) = &self.native_camps {
            serde_json::to_writer(&mut hash, camps).expect("finite camp placements");
        }
        if let Some(fold) = &self.halcyon_fold {
            serde_json::to_writer(&mut hash, fold).expect("finite halcyon fold state");
        }
        if let Some(blitz) = &self.blitz {
            serde_json::to_writer(&mut hash, blitz).expect("finite blitz state");
        }
        if let Some(map_5v5) = &self.map_5v5 {
            map_5v5.digest(&mut hash);
        }
        if !matches!(
            self.aral_settlement,
            crate::maps::aral::Settlement::Immediate
        ) {
            serde_json::to_writer(&mut hash, &self.aral_settlement).expect("ARAL settlement");
        }
        if !self.ambient_gold.is_empty() {
            hash.update(b"lane-gold");
            serde_json::to_writer(&mut hash, &self.ambient_gold).expect("lane gold");
        }
        if let Some(difficulty) = self.bot_difficulty {
            hash.update(difficulty.as_str().as_bytes());
        }
        if self.bot_shop_deferred_until.iter().any(|&tick| tick != 0) {
            hash.update(b"bot-shop-deferred");
            for tick in self.bot_shop_deferred_until {
                hash.update(tick.to_le_bytes());
            }
        }
        if let Some(modern) = self.modern_ai_override {
            hash.update([u8::from(modern)]);
        }
        if !self.bot_brains.is_empty() {
            serde_json::to_writer(&mut hash, &self.bot_brains).expect("finite bot brain state");
        }
        if self.steering_active() {
            self.entities.steering_digest(&mut hash);
        }
        for (i, e) in self.entities.iter().enumerate() {
            let nav = self.entities.navigation(i);
            let clock = self.entities.combat_clock(i);
            let ability = self.entities.ability_runtime(i);
            let bonus_hp = self.entities.bonus_hp(i);
            let position = self.entities.position(i);
            let vitals = self.entities.vitals(i);
            let prog = self.entities.progression(i);
            let order = self.entities.order(i);
            let lifecycle = self.entities.lifecycle(i);
            let digest = EntityDigest {
                attack_health: self.entities.component(i),
                mobile_bulwark_bonus: self.entities.mobile_bulwark(i),
                long_shot: self.entities.long_shot(i),
                speed_loader: self.entities.speed_loader(i),
                reboot: self.entities.reboot(i),
                hero_kit: self.entities.hero_kit(i),
                id: e.id,
                team: e.team,
                kind: e.kind,
                type_id: e.type_id,
                position,
                hp: vitals.hp,
                max_hp: vitals.max_hp,
                gold: prog.gold,
                bot: e.bot,
                energy: vitals.energy,
                max_energy: vitals.max_energy,
                level: prog.level,
                xp: prog.xp,
                skill_points: prog.skill_points,
                inventory: &e.inventory,
                aral_inventory: e.aral_inventory.as_deref(),
                item_stats: e.item_stats,
                item_runtime: self.entities.item_runtime(i),
                ability_ranks: prog.ability_ranks,
            };
            serde_json::to_writer(
                &mut hash,
                &(
                    digest,
                    e.stats,
                    order,
                    clock.next_attack,
                    clock.winding,
                    lifecycle.respawn_tick,
                    ability.cast,
                    ability.cooldown,
                    &ability.status,
                    &nav.path,
                    self.entities.last_seen(i),
                    bonus_hp,
                ),
            )
            .expect("finite simulation entity");
            if clock.displaced_until > self.tick {
                hash.update(b"displaced until");
                hash.update(clock.displaced_until.to_be_bytes());
            }
            if clock.pending_hp_regen > 0. {
                hash.update(b"pending health regen");
                hash.update(clock.pending_hp_regen.to_be_bytes());
            }
            if clock.pending_energy_regen > 0. {
                hash.update(b"pending energy regen");
                hash.update(clock.pending_energy_regen.to_be_bytes());
            }
            if clock.dashing_until > self.tick {
                hash.update(b"dashing until");
                hash.update(clock.dashing_until.to_be_bytes());
            }
            if let Some(peer) = clock.tank_peer {
                hash.update(b"tank peer");
                hash.update(peer.id.to_be_bytes());
                if let Some(started) = peer
                    .approach_started
                    .filter(|&at| self.tick - at <= crate::maps::blitz::LANE_MOVEMENT_TICKS)
                {
                    hash.update(started.to_be_bytes());
                }
            }
            if let Some(phase) = clock.opening_tank_phase {
                hash.update(b"opening tank phase");
                hash.update(phase.to_be_bytes());
            }
            if let Some(swing) = clock.tank_hero_swing {
                hash.update(b"tank hero swing");
                hash.update(swing.target.to_be_bytes());
                hash.update(swing.tick.to_be_bytes());
                hash.update(swing.position.x.to_bits().to_be_bytes());
                hash.update(swing.position.y.to_bits().to_be_bytes());
            }
            if let Some(start) = clock.lane_march_start {
                hash.update(start.to_be_bytes());
            }
            if let Some((due, target)) = clock.opening_contact {
                hash.update(b"opening ranged contact");
                hash.update(due.to_be_bytes());
                hash.update(target.to_be_bytes());
            }
            if let Some(contributors) = clock.lane_contributors {
                hash.update(b"lane-contributors");
                hash.update(contributors);
            }
            if let Some(aid) = clock.lane_assist.filter(|aid| self.tick < aid.until) {
                hash.update(aid.requested.to_be_bytes());
                hash.update(aid.until.to_be_bytes());
                hash.update(aid.attacker.to_be_bytes());
                hash.update(aid.victim.to_be_bytes());
                if let Some(contact) = clock.interrupted_contact {
                    hash.update(b"interrupted tank contact");
                    hash.update(contact.peer.to_be_bytes());
                    if let Some(tick) = contact.entered_reach {
                        hash.update(tick.to_be_bytes());
                    }
                }
            }
            if let Some(target) = clock
                .baron_followup_target
                .filter(|_| self.tick <= clock.next_attack + BASIC_ATTACK_WINDUP_TICKS)
            {
                hash.update(target.to_be_bytes());
            }
            if e.type_id == EntityTemplate::Catherine.as_raw()
                && self.uses_standard_blitz_basic_attack_phases()
                && let Some((_, Some(target))) = self.entities.movement_step(i, self.tick)
            {
                hash.update(target.to_be_bytes());
            }
            if let Some(until) = clock.visibility_grace.filter(|&until| self.tick < until) {
                hash.update(until.to_be_bytes());
            }
            if nav.solo_side != 0 {
                hash.update(nav.solo_side.to_be_bytes());
            }
            if let Some(turn) = nav.lane_turn {
                hash.update(turn.x.to_bits().to_be_bytes());
                hash.update(turn.y.to_bits().to_be_bytes());
            }
            if nav.solo_route_index != 0 {
                hash.update([nav.solo_route_index]);
            }
        }
        format!("{:x}", hash.finalize())
    }
    pub fn set_bot_difficulty(&mut self, difficulty: Option<halcyon_data::BotDifficulty>) {
        self.bot_difficulty = difficulty;
    }

    /// Holds a hero bot's autonomous shopping until the given world tick.
    /// Explicit purchase commands and all other decisions still run normally.
    pub fn defer_bot_auto_shop(&mut self, actor: u32, until_tick: u64) -> Result<(), &'static str> {
        if self.tick != 0 {
            return Err("bot shopping policy requires an unstarted world");
        }
        let seat = actor
            .checked_sub(1)
            .filter(|&seat| seat < 10)
            .ok_or("bot shopping policy requires a roster actor")? as usize;
        if !self.index(actor).is_some_and(|index| {
            self.entities[index].kind == Kind::Hero && self.entities[index].bot
        }) {
            return Err("bot shopping policy requires a hero bot");
        }
        self.bot_shop_deferred_until[seat] = until_tick;
        Ok(())
    }

    /// Explicitly enable or disable deterministic Layer-2 ORCA steering.
    /// By default, steering is active on `SoloMid`, `Aral`, and native maps,
    /// while `Layout::Validation` stays on the legacy baseline unless opted in.
    pub fn set_steering(&mut self, enabled: bool) {
        self.steering_override = Some(enabled);
    }

    pub(crate) fn steering_active(&self) -> bool {
        self.steering_override.unwrap_or_else(|| {
            !matches!(self.layout, Layout::Validation) || self.native_navigation.is_some()
        })
    }

    pub(crate) fn decision_interval(&self, entity: &Entity) -> u64 {
        if entity.bot && entity.kind == Kind::Hero {
            self.bot_difficulty
                .map_or(5, halcyon_data::BotDifficulty::decision_ticks)
        } else {
            5
        }
    }

    pub fn new(seed: u64, human_seats: u8) -> Self {
        super::rules::BUILTIN.world(seed, human_seats)
    }
    pub fn from_data(seed: u64, human_seats: u8, data: &GameData) -> Result<Self, String> {
        Ok(WorldRules::load(data)?.world(seed, human_seats))
    }
    /// Remove the synthetic hero slots from a full six-human roster. Stable
    /// actor IDs for the humans and structures remain unchanged.
    pub fn use_six_human_roster(&mut self) -> Result<(), String> {
        if self.tick != 0
            || !matches!(self.layout, Layout::Validation)
            || self
                .entities
                .iter()
                .filter(|actor| actor.kind == Kind::Hero && !actor.bot)
                .count()
                != 6
        {
            return Err("six-human roster required before simulation".into());
        }
        self.entities
            .retain(|actor| actor.kind != Kind::Hero || !actor.bot);
        Ok(())
    }

    /// Apply team slots from the reserved roster before the first simulation step.
    pub fn assign_teams(&mut self, human_teams: &[u8]) -> Result<(), String> {
        if self.tick != 0 || !matches!(self.layout, Layout::Validation) {
            return Err("team assignment closed".into());
        }
        let heroes = self
            .entities
            .iter()
            .take_while(|e| e.kind == Kind::Hero)
            .count();
        let humans = self.entities.iter().take(heroes).filter(|e| !e.bot).count();
        let team_capacity = heroes / 2;
        let mut teams = [0u8; 10];
        let mut counts = [0usize; 2];
        if !human_teams.is_empty() && human_teams.len() != humans {
            return Err("incorrect human team count".into());
        }
        for (i, team) in teams.iter_mut().take(heroes).enumerate() {
            let requested = human_teams.get(i).copied().unwrap_or((i % 2) as u8);
            if requested > 1 {
                return Err("unknown team".into());
            }
            let selected = if counts[requested as usize] < team_capacity {
                requested
            } else if i >= humans {
                1 - requested
            } else {
                return Err("too many players on team".into());
            };
            *team = selected;
            counts[selected as usize] += 1;
        }
        for (idx, team) in teams.into_iter().take(heroes).enumerate() {
            let mut view = self.entities.mut_view(idx);
            view.entity_mut().team = team;
            let mut pos = view.position();
            pos.x = base(team).x;
            view.set_position(pos);
        }
        Ok(())
    }
    /// Select the catalog hero for a zero-based roster seat during draft.
    pub fn select_hero(&mut self, seat: usize, name: &str, data: &GameData) -> Result<(), String> {
        if self.tick != 0 {
            return Err("draft has ended".into());
        }
        if self.entities.get(seat).is_none_or(|e| e.kind != Kind::Hero) {
            return Err("invalid roster seat".into());
        }
        if !(data.hero_names.iter().any(|h| h == name)
            || (data.hero_names.is_empty() && name == "Ringo"))
        {
            return Err(format!("unknown hero {name}"));
        }
        let unit = data
            .unit(name)
            .ok_or_else(|| format!("missing unit {name}"))?;
        let id = data
            .type_id(name)
            .ok_or_else(|| format!("missing manifest entry {name}"))?;
        self.entities.set_mobile_bulwark(seat, None);
        self.entities.set_long_shot(seat, None);
        self.entities.set_speed_loader(seat, None);
        self.entities.set_reboot(seat, None);
        self.entities.clear_item_runtime(seat);
        self.entities.status_mut(seat).spell_shield_up = false;
        self.entities.clear_hero_kit(seat);
        let tick = self.state.tick;
        self.entities.sync_shield_state(seat, tick);
        self.entities.sync_visibility_flags(seat, tick);
        let level = self.entities.level(seat);
        let aral_start = self.is_aral_lane() && level == crate::maps::aral::START_LEVEL;
        let hero_id = {
            let mut view = self.entities.mut_view(seat);
            let hero = view.entity_mut();
            hero.stats = Stats::load(id, unit, data);
            hero.type_id = id;
            let hero_id = hero.id;
            view.set_vitals_accounted(
                ActorVitals {
                    hp: unit.hp,
                    max_hp: unit.hp,
                    energy: unit.energy,
                    max_energy: unit.energy,
                },
                crate::ecs::actors::SilentVitalsReason::SpawnInit,
            );
            if aral_start {
                view.apply_aral_starting_levels();
            } else {
                view.apply_growth(level - 1);
            }
            hero_id
        };
        self.state.bot_brains.remove(hero_id);
        Ok(())
    }
    pub(crate) fn next_hero_projectile(&mut self) -> crate::ProjectileId {
        self.hero_projectiles += 1;
        crate::ProjectileId::Hero(self.hero_projectiles)
    }

    /// A transient grant which never becomes an actor must not change
    /// future spawn ids or decisions that break ties on actor identity.
    /// Keep the sequence across rejoin and independent of the viewer count.
    pub(crate) fn next_effect_instance(&mut self) -> u32 {
        const FIRST_EFFECT: u32 = 0x3400_0000;
        let id = FIRST_EFFECT
            .checked_add(self.effect_instances)
            .expect("effect instance limit");
        self.effect_instances += 1;
        id
    }

    pub(crate) fn build(seed: u64, human_seats: u8, rules: &WorldRules) -> Self {
        let mut w = Self {
            entities: Actors::default(),
            impact_projectile: None,
            state: super::fixed_tick::StateSlot::owned(RoomState {
                tick: 0,
                winner: None,
                next_id: 1,
                hero_projectiles: 0,
                effect_instances: 0,
                captain_instances: 0,
                layout: Layout::default(),
                aral_units: rules.aral_units,
                aral_settlement: Default::default(),
                independent_bonesaw_stacks: false,
                solo_lane_rewards: rules.solo_lane_rewards,
                solo_inner_towers: rules.solo_inner_towers,
                vision_device_ids: Vec::new(),
                vision_charges: Default::default(),
                next_item: 40000,
                stats: rules.stats,
                seed,
                crit_rng: seed,
                bot_difficulty: None,
                bot_shop_deferred_until: [0; 10],
                modern_ai_override: None,
                bot_brains: crate::ai::BotBrains::default(),
                first_wave: rules.first_wave,
                wave_interval: rules.wave_interval,
                abilities: rules.abilities.clone(),
                ability_intents: rules.ability_intents.clone(),
                shop: rules.shop.clone(),
                pending_item_events: Vec::new(),
                nav_budget: 0,
                steering_override: None,
                external_bot_driver: false,
                native_navigation: None,
                native_camps: None,
                halcyon_fold: None,
                blitz: None,
                map_5v5: None,
                first_blood: false,
                scores: Default::default(),
                ambient_gold: Default::default(),
                team_scores: Default::default(),
                structure_damage: Default::default(),
                rally: [None; 2],
                actor_deltas: ActorDeltaBatch::default(),
                true_sight_active: false,
                recall_states: [None; 10],
                emote_taunts: Default::default(),
                aral_left_spawn: [false; 6],
                active_buff_cache: super::buffs::Ledger::default(),
            }),
        };
        for seat in 0..10 {
            let team = seat % 2;
            let jitter = ((seed.rotate_left(seat as u32 * 5) % 21) as f32 - 10.) / 20.;
            let mut p = base(team);
            p.y = seat as f32 / 3. - 1.5 + jitter;
            w.spawn(team, Kind::Hero, 0, p, seat >= human_seats);
        }
        for team in 0..2 {
            let p = base(team);
            w.spawn(team, Kind::Crystal, 2 + team as usize, p, false);
            w.spawn(
                team,
                Kind::Tower,
                1,
                Position {
                    x: if team == 0 { 12. } else { 48. },
                    y: 0.,
                },
                false,
            );
        }
        w
    }
    pub(crate) fn spawn(
        &mut self,
        team: u8,
        kind: Kind,
        slot: usize,
        position: Position,
        bot: bool,
    ) -> u32 {
        self.spawn_with_stats(team, kind, self.stats[slot], position, bot)
    }

    pub(crate) fn spawn_with_stats(
        &mut self,
        team: u8,
        kind: Kind,
        s: Stats,
        position: Position,
        bot: bool,
    ) -> u32 {
        let id = self.next_actor_id();
        self.next_id = id + 1;
        let starting_gold = 0;
        if kind == Kind::Hero {
            self.scores[(id - 1) as usize].gold_income.starting_balance = starting_gold;
        }
        let in_brush = self.in_brush(position);
        self.entities.spawn_actor(
            Entity {
                id,
                team,
                kind,
                type_id: s.id,
                bot,
                owner: None,
                inventory: Vec::new(),
                aral_inventory: None,
                item_stats: ItemStats::default(),
                stats: s,
            },
            ActorTransform { position },
            ActorVitals {
                hp: s.hp,
                max_hp: s.hp,
                energy: s.energy,
                max_energy: s.energy,
            },
            ActorProgression {
                gold: starting_gold,
                level: 1,
                xp: 0.,
                skill_points: u8::from(kind == Kind::Hero),
                ability_ranks: [0; 3],
            },
            ActorNavigation::default(),
            ActorVisibilityState {
                in_brush,
                ..Default::default()
            },
        );
        id
    }
    pub(crate) fn index(&self, id: u32) -> Option<usize> {
        self.entities.gameplay_index(id)
    }
    /// Check that every actor's replicated shield equals what its live sources add up to.
    ///
    /// Holds after every tick; an error names an actor whose source changed
    /// without `sync_shield_state`.
    pub fn verify_shield_states_synced(&self) -> Result<(), String> {
        for index in 0..self.entities.len() {
            let stored = self.entities.shield_state(index);
            let live = self.entities.shield_state_from_sources(index, self.tick);
            if stored.barrier.to_bits() != live.barrier.to_bits()
                || stored.fortified_health.to_bits() != live.fortified_health.to_bits()
            {
                return Err(format!(
                    "tick {}: actor {} stores {stored:?} but its sources give {live:?}",
                    self.tick, self.entities[index].id
                ));
            }
        }
        Ok(())
    }

    pub fn sees_position(&self, team: u8, p: Position) -> bool {
        (self.device_sight(team, p) || self.sigil_sight(team, p))
            || self.entities.any_unordered(|(e, tf, vitals)| {
                e.team == team
                    && vitals.hp > 0.
                    && tf.position.dist(p) <= e.stats.sight()
                    && (self.map_5v5.is_some() || self.layout.clear(tf.position, p))
                    && self
                        .native_navigation
                        .as_ref()
                        .is_none_or(|map| map.can_see(tf.position, p))
            })
    }
    pub fn in_brush(&self, p: Position) -> bool {
        self.native_navigation
            .as_ref()
            .is_some_and(|nav| nav.in_brush(p))
    }

    pub fn is_stealthed(&self, idx: usize) -> bool {
        self.entities
            .component::<ActorVisibilityState>(idx)
            .is_some_and(|state| state.stealthed)
    }

    pub(crate) fn is_untargetable(&self, idx: usize) -> bool {
        self.entities.visibility_state(idx).untargetable
    }

    pub fn any_ally_within_sight(&self, team: u8, pos: Position) -> bool {
        self.entities.any_unordered(|(a, tf, vitals)| {
            a.team == team && vitals.hp > 0. && tf.position.dist(pos) <= a.stats.sight() + 1.0
        })
    }

    /// Last movement heading for projectiles whose muzzle and flight
    /// vectors are independent (ARAL 07 #3176, #4377).
    pub fn actor_motion_direction(&self, actor: u32) -> Option<[f32; 2]> {
        let i = self.entities.gameplay_index(actor)?;
        self.entities
            .status(i)
            .motion_heading
            .map(|angle| [angle.cos(), angle.sin()])
    }

    pub fn entity_attack_range(&self, idx: usize) -> f32 {
        let e = &self.entities[idx];
        let bonus = if self.hero_kit_enabled() || self.entities.hero_kit(idx).is_some() {
            self.kit_bonus_stats(idx).attack_range
        } else {
            0.0
        };
        e.stats.range + bonus
    }

    pub fn uses_ranged_basic(&self, idx: usize) -> bool {
        self.entities[idx].ranged_basic_at(self.entity_attack_range(idx))
    }

    pub(crate) fn armed_pursuit(
        &self,
        attacker: usize,
        target: Kind,
    ) -> Option<crate::heroes::native::pursuit::PursuitAttack> {
        self.entities
            .status(attacker)
            .captain_effects
            .read()
            .pursuit
            .filter(|p| {
                p.armed_until > self.tick
                    && matches!(target, Kind::Hero | Kind::Minion | Kind::Neutral)
            })
    }

    /// Both the policy and the fixed tick must agree whether an attack
    /// turns the actor around or can be made from the current position.
    pub(crate) fn basic_attack_needs_approach(
        &self,
        attacker: usize,
        target: &Entity,
        distance: f32,
        range: f32,
    ) -> bool {
        let actor = &self.entities[attacker];
        let edge = distance - self.basic_attack_collision_allowance(actor, target);
        if actor.kind != Kind::Hero
            || matches!(self.layout, Layout::Validation)
            // A ready attack clock cannot release a basic during Forward
            // Barrage. Retain the recovery chase margin until the channel
            // ends, or a retreating target repeatedly stops and restarts it.
            || (self.tick >= self.entities.combat_clock(attacker).next_attack
                && !(actor.bot && actor.type_id == EntityTemplate::Skye.as_raw()
                    && self.skye_barrage_remaining_ticks(actor.id).is_some()))
        {
            return edge > range;
        }
        // Keep closing during recovery if already walking. A stationary
        // attacker can wait for a slightly wider gap before resuming pursuit.
        if self
            .entities
            .walked_position(attacker, self.tick.saturating_sub(1))
            .is_some()
        {
            edge > (range - 0.55).max(0.25)
        } else {
            edge > range + 0.45
        }
    }

    pub(crate) fn basic_attack_collision_allowance(
        &self,
        attacker: &Entity,
        target: &Entity,
    ) -> f32 {
        if attacker.kind != Kind::Hero || matches!(self.layout, Layout::Validation) {
            return 0.;
        }
        let target_radius = basic_attack_collision_radius(target);
        if attacker.stats.range < 4.
            && target.kind == Kind::Hero
            && self.uses_standard_blitz_basic_attack_phases()
        {
            // The native stop sample can be one 100 ms movement interval
            // outside the center-to-hitbox threshold.
            const NATIVE_MOVEMENT_SAMPLE_SECONDS: f32 = 0.1;
            return target_radius + attacker.stats.speed * NATIVE_MOVEMENT_SAMPLE_SECONDS;
        }
        // A melee hero reaches the edge of a neutral camp target from its own
        // collision edge, as witnessed in two native Standard Blitz recordings.
        if attacker.stats.range < 4.
            && target.kind == Kind::Neutral
            && matches!(
                EntityTemplate::from_raw(target.type_id),
                Some(
                    EntityTemplate::NeutralJungleMinionDefaultBig
                        | EntityTemplate::JungleMinionTreeEnt
                        | EntityTemplate::NeutralJungleMinionDefaultSmall
                )
            )
            && self
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == crate::map_blitz::BlitzVariant::Standard)
        {
            return target_radius + basic_attack_collision_radius(attacker);
        }
        target_radius
    }

    pub(crate) fn reveal_attacker_to_team(&mut self, attacker_idx: usize, victim_team: u8) {
        self.reveal_attacker_for(
            attacker_idx,
            victim_team,
            crate::combat::ATTACK_REVEAL_TICKS,
        );
    }

    pub(crate) fn reveal_attacker_for(
        &mut self,
        attacker_idx: usize,
        victim_team: u8,
        duration: u64,
    ) {
        if victim_team >= 2 || attacker_idx >= self.entities.len() {
            return;
        }
        if self.entities[attacker_idx].team == victim_team {
            return;
        }
        let until = self.state.tick + duration;
        let reveal_slot = &mut self.entities.status_mut(attacker_idx).attack_reveal_until
            [usize::from(victim_team)];
        *reveal_slot = (*reveal_slot).max(until);
        self.break_stealth(attacker_idx, false);
        self.entities
            .sync_visibility_flags(attacker_idx, self.state.tick);
    }

    pub fn active_stealth(&self, idx: usize) -> Option<crate::ActiveStealth> {
        if !self.is_stealthed(idx) {
            return None;
        }
        let kit = self.entities.hero_kit(idx)?;
        Some(crate::ActiveStealth {
            source: kit.stealth_source?,
            until: kit.stealth_until,
            speed_bonus: kit.stealth_speed,
        })
    }

    pub(crate) fn break_stealth(&mut self, idx: usize, by_damage: bool) {
        let tick = self.state.tick;
        if let Some(kit) = self.entities.hero_kit_mut(idx)
            && tick < kit.stealth_until
            && tick >= kit.stealth_grace_until
            && !(by_damage
                && kit
                    .stealth_source
                    .is_some_and(|source| source.kind == crate::StealthKind::KestrelCamouflage))
        {
            kit.stealth_source = None;
            kit.stealth_until = 0;
            kit.stationary_ticks = 0;
            self.entities.sync_visibility_flags(idx, tick);
        }
    }

    pub fn attack_revealed_this_tick(&self, idx: usize) -> bool {
        if idx >= self.entities.len() {
            return false;
        }
        let expected_until = self.state.tick + crate::combat::ATTACK_REVEAL_TICKS;
        let reveal = self.entities.status(idx).attack_reveal_until;
        reveal[0] == expected_until || reveal[1] == expected_until
    }

    pub fn clear_attack_reveal(&mut self, id: u32) {
        if let Some(idx) = self.index(id) {
            self.entities.status_mut(idx).attack_reveal_until = [0; 2];
            self.entities.sync_visibility_flags(idx, self.state.tick);
        }
    }

    pub(crate) fn apply_true_sight_reveal(&mut self, idx: usize, until: u64) {
        if idx >= self.entities.len() {
            return;
        }
        {
            let status = self.entities.status_mut(idx);
            status.reveal_until = status.reveal_until.max(until);
        }
        let mask = self.compute_true_sight_mask(idx);
        let mut vis = self.entities.visibility_state(idx);
        vis.true_sight_mask = mask;
        self.entities.set_visibility_state(idx, vis);
    }

    pub(crate) fn compute_true_sight_mask(&self, idx: usize) -> u8 {
        let e = &self.entities[idx];
        if self.entities.hp(idx) <= 0.0 {
            return 0;
        }
        let pos = self.entities.position(idx);
        let tick = self.state.tick;
        let reveal_active = self.entities.status(idx).reveal_until > tick;
        let mut mask = 0u8;
        for team in 0..2u8 {
            if e.team != team
                && (reveal_active
                    || self.device_sight(team, pos)
                    || self.sigil_sight(team, pos)
                    || self.has_5v5_true_sight_at(team, pos, e.id))
            {
                mask |= 1 << team;
            }
        }
        mask
    }

    pub(crate) fn sync_expirations_and_map_visibility(&mut self) {
        let tick = self.state.tick;
        let has_nav = self.state.native_navigation.is_some();
        let has_devices = !self.state.vision_device_ids.is_empty();
        let has_sigils = self
            .entities
            .spells::<crate::heroes::native::sigil::Field>()
            .any(|field| field.active(tick));
        let has_5v5 = self.state.map_5v5.is_some();
        let any_true_sight_sources = has_devices || has_sigils || has_5v5;
        let check_true_sight = any_true_sight_sources || self.state.true_sight_active;
        self.state.true_sight_active = any_true_sight_sources;

        let n = self.entities.len();
        for i in 0..n {
            let mut vis = self.entities.visibility_state(i);
            let mut vis_dirty = false;

            if has_nav {
                let in_brush = self.in_brush(self.entities.position(i));
                if vis.in_brush != in_brush {
                    vis.in_brush = in_brush;
                    vis_dirty = true;
                }
            }

            if check_true_sight || self.entities.status(i).reveal_until > 0 {
                let computed_ts = self.compute_true_sight_mask(i);
                if vis.true_sight_mask != computed_ts {
                    vis.true_sight_mask = computed_ts;
                    vis_dirty = true;
                }
            }

            if vis_dirty {
                self.entities.set_visibility_state(i, vis);
            }

            let shield = self.entities.shield_state(i);
            if shield.barrier.to_bits() != 0 || shield.fortified_health.to_bits() != 0 {
                let ability = self.entities.ability_runtime(i);
                let kit = self.entities.hero_kit(i);
                let rt = self.entities.item_runtime(i);
                let has_expiry = (ability.status.barrier_until > 0
                    && tick >= ability.status.barrier_until)
                    || (ability.status.flask_until > 0 && tick >= ability.status.flask_until)
                    || ability.status.reflex.is_some_and(|r| tick >= r.until)
                    || rt.is_some_and(|r| {
                        r.slumbering_fortify_until > 0 && tick >= r.slumbering_fortify_until
                    })
                    || kit.is_some_and(|k| k.fortified_until > 0 && tick >= k.fortified_until)
                    || ability
                        .status
                        .alpha_detonation
                        .is_some_and(|detonation| tick >= detonation.release_tick)
                    || kit
                        .and_then(|k| k.rona_whirlwind_fortification.as_ref())
                        .is_some_and(|fortification| fortification.expired(tick));
                if has_expiry {
                    self.entities.sync_shield_state(i, tick);
                }
            }
        }
    }

    fn visible_raw(
        &self,
        team: u8,
        actor: ActorIdentity,
        pos: Position,
        hp: f32,
        actor_idx: Option<usize>,
    ) -> bool {
        if actor.team == team {
            return true;
        }
        if hp <= 0. {
            return false;
        }
        let revealed = self.device_sight(team, pos)
            || self.sigil_sight(team, pos)
            || self.has_5v5_true_sight_at(team, pos, actor.id)
            || actor_idx.is_some_and(|idx| {
                // A command or a restored room may query vision at the new
                // tick before the visibility change detector updates its mask.
                let status = self.entities.status(idx);
                status.reveal_until > self.tick
                    || status
                        .attack_reveal_until
                        .get(usize::from(team))
                        .is_some_and(|&until| until > self.tick)
            });
        if actor_idx.is_some_and(|idx| self.is_stealthed(idx)) {
            return revealed;
        }
        let target_radius = actor_idx.map_or(0.0, |idx| {
            basic_attack_collision_radius(&self.entities[idx])
        });
        revealed
            || self.entities.any_unordered(|(a, a_tf, a_vitals)| {
                let reach = a.stats.sight() + basic_attack_collision_radius(a) + target_radius;
                a.team == team
                    && a_vitals.hp > 0.
                    && (a_tf.position.x - pos.x).abs() <= reach
                    && a_tf.position.dist(pos) <= reach
                    && (self.map_5v5.is_some()
                        || self.combat_clear(a.kind, a_tf.position, actor.kind, pos))
                    && self
                        .native_navigation
                        .as_ref()
                        .is_none_or(|map| map.can_see(a_tf.position, pos))
            })
    }

    /// Stock basic attacks may separate the play action, launch and impact in Standard Blitz.
    pub fn uses_standard_blitz_basic_attack_phases(&self) -> bool {
        self.blitz_state()
            .is_some_and(|mode| mode.variant == crate::map_blitz::BlitzVariant::Standard)
    }

    /// Standard Blitz uses stock Gwen's separate attack animation and muzzle release.
    pub fn uses_deferred_gwen_projectile(&self) -> bool {
        self.hero_kit_enabled()
            && self
                .blitz_state()
                .is_some_and(|mode| mode.variant == crate::map_blitz::BlitzVariant::Standard)
    }

    pub fn visible_index(&self, team: u8, idx: usize) -> bool {
        let e = &self.entities[idx];
        let pos = self.entities.position(idx);
        let hp = self.entities.hp(idx);
        self.visible_raw(team, ActorIdentity::from_entity(e), pos, hp, Some(idx))
    }

    /// Returns all living actor IDs currently visible to `team`.
    pub fn visible_actors_for_team(&self, team: u8) -> std::collections::HashSet<u32> {
        let mut out = std::collections::HashSet::new();
        for idx in 0..self.entities.len() {
            if self.entities.hp(idx) > 0.0 && self.visible_index(team, idx) {
                out.insert(self.entities[idx].id);
            }
        }
        out
    }

    /// Canonical CFF0 `GameplaySettings[+0x00]` opening countdown duration (`matchStartDelay`)
    /// in simulation ticks: Blitz Standard / ARAL = `300` (`15.0s`), 3v3 Halcyon Fold /
    /// 5v5 Sovereign's Rise / Blitz Revamp = `200` (`10.0s`).
    pub fn match_prep_ticks(&self) -> Option<u64> {
        if let Some(blitz) = self.state.blitz.as_ref() {
            return Some(blitz.variant.prep_ticks());
        }
        if self.map_5v5.is_some() {
            return Some(crate::maps::sovereigns_5v5::SOVEREIGNS_5V5_PREP_TICKS);
        }
        match self.layout {
            Layout::Blitz { .. } => Some(crate::maps::blitz::BLITZ_PREP_TICKS),
            Layout::Aral { .. } => Some(crate::maps::aral::ARAL_PREP_TICKS),
            Layout::HalcyonFold { .. } => Some(crate::maps::fold_3v3::FOLD_3V3_PREP_TICKS),
            Layout::SoloMid { .. } => Some(crate::maps::sovereigns_5v5::SOVEREIGNS_5V5_PREP_TICKS),
            Layout::Validation => None,
        }
    }

    pub fn visible(&self, team: u8, e: &Entity) -> bool {
        if e.team == team {
            return true;
        }
        let Some(idx) = self.index(e.id) else {
            return false;
        };
        let pos = self.entities.position(idx);
        let hp = self.entities.hp(idx);
        self.visible_raw(
            team,
            ActorIdentity::from_entity(e),
            pos,
            hp,
            (self.entities[idx].team == e.team).then_some(idx),
        )
    }
    pub fn command(&mut self, id: u32, cmd: Command) -> Result<(), &'static str> {
        self.human_command(id, cmd, None)
    }

    /// Submit an already resolved [X, elevation, Z] play point. Ordinary bot
    /// orders only supply X/Z and must not acquire a height from the navmesh.
    pub fn command_cast_point(
        &mut self,
        id: u32,
        slot: AbilitySlot,
        [x, height, y]: [f32; 3],
    ) -> Result<(), &'static str> {
        let i = self.command_actor(id)?;
        let target = CastTarget::Point(Position { x, y });
        self.validate_order(i, Command::Cast { slot, target })?;
        if !is_valid_client_vector([x, height, y]) {
            return Err("invalid cast target");
        }
        self.issue_cast(i, slot, target, Some(height))?;
        self.record_interaction(i);
        Ok(())
    }

    fn issue_cast(
        &mut self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        aim_height: Option<f32>,
    ) -> Result<(), &'static str> {
        self.begin_cast(i, slot, target, aim_height)?;
        self.cancel_active_channel_beams_pending(self.entities[i].id, false);
        self.lower_lance_guard(i);
        if self.entities[i].type_id == EntityTemplate::Lance.as_raw() && self.is_aral_lane() {
            self.clear_lance_lock(i);
        }
        Ok(())
    }

    /// Apply a human attack request while the owning client is still displaying
    /// the target during its replication visibility hold.
    pub fn command_attack_with_visibility_hold(
        &mut self,
        id: u32,
        target: u32,
        visible_until: u64,
    ) -> Result<(), &'static str> {
        self.human_command(id, Command::Attack(target), Some(visible_until))
    }

    fn human_command(
        &mut self,
        id: u32,
        cmd: Command,
        visibility_grace: Option<u64>,
    ) -> Result<(), &'static str> {
        let i = self.command_actor(id)?;
        // Bot planners resubmit their standing order every few ticks. Holding
        // an order is not a new interaction.
        let standing = matches!(cmd, Command::MoveTo(_) | Command::Attack(_) | Command::Stop)
            && self.entities.order(i) == cmd;
        self.order_with_visibility_grace(i, cmd, visibility_grace)?;
        // `sell_item` counts its own sales, including those sent directly.
        if !standing && !matches!(cmd, Command::Sell { .. }) {
            self.record_interaction(i);
        }
        Ok(())
    }

    /// Count one accepted player action. Dead heroes can still shop, but the
    /// 048D rate covers only time alive.
    pub(crate) fn record_interaction(&mut self, i: usize) {
        if self.entities[i].kind != Kind::Hero || self.entities.hp(i) <= 0. {
            return;
        }
        let seat = (self.entities[i].id as usize).wrapping_sub(1);
        if let Some(score) = self.state.scores.get_mut(seat) {
            score.interactions = score.interactions.saturating_add(1);
        }
    }

    /// Advance the 048D time-alive denominator by one match tick.
    pub(crate) fn tally_alive_ticks(&mut self) {
        for i in 0..self.entities.len() {
            if self.entities[i].kind != Kind::Hero || self.entities.hp(i) <= 0. {
                continue;
            }
            let seat = (self.entities[i].id as usize).wrapping_sub(1);
            if let Some(score) = self.state.scores.get_mut(seat) {
                score.alive_ticks += 1;
            }
        }
    }

    pub(crate) fn command_actor(&self, id: u32) -> Result<usize, &'static str> {
        if self.winner.is_some() {
            return Err("finished");
        }
        let i = self.index(id).ok_or("unknown entity")?;
        if self.entities[i].kind != Kind::Hero {
            return Err("not a hero seat");
        }
        Ok(i)
    }

    pub(crate) fn order(&mut self, i: usize, cmd: Command) -> Result<(), &'static str> {
        self.order_with_visibility_grace(i, cmd, None)
    }

    pub(crate) fn validate_order(&self, i: usize, cmd: Command) -> Result<(), &'static str> {
        let e = &self.entities[i];
        if self.entities.hp(i) <= 0. && !matches!(cmd, Command::Buy(_) | Command::Sell { .. }) {
            return Err("dead");
        }
        if self.entities.is_rebooting(i) {
            return Err("hero is rebooting");
        }
        if e.kind == Kind::Hero
            && self.blitz_prep_active()
            && matches!(
                cmd,
                Command::MoveTo(_) | Command::Attack(_) | Command::Cast { .. } | Command::Recall
            )
        {
            return Err("blitz prep active");
        }
        if self
            .entities
            .hero_kit(i)
            .is_some_and(|k| k.shimmer_strike.is_some())
            && matches!(
                cmd,
                Command::MoveTo(_)
                    | Command::Attack(_)
                    | Command::Recall
                    | Command::EmoteTaunt
                    | Command::Cast {
                        slot: AbilitySlot::A | AbilitySlot::B,
                        ..
                    }
            )
        {
            return Err("shimmer strike in progress");
        }
        if self.lance_recovering(i)
            && matches!(
                cmd,
                Command::MoveTo(_)
                    | Command::Attack(_)
                    | Command::Cast { .. }
                    | Command::Recall
                    | Command::EmoteTaunt
            )
        {
            return Err("recovering");
        }
        if (self.entities.status(i).stun.active(self.tick)
            || self.entities.hero_kit(i).is_some_and(|k| {
                self.tick < k.sleep_until || self.tick < k.fear_until || self.tick < k.taunt_until
            }))
            && matches!(
                cmd,
                Command::MoveTo(_) | Command::Attack(_) | Command::Cast { .. }
            )
            && !(matches!(
                cmd,
                Command::Cast {
                    slot: AbilitySlot::C,
                    ..
                }
            ) && self.fleeting_song_prepared(i))
        {
            return Err("stunned");
        }
        Ok(())
    }

    fn order_with_visibility_grace(
        &mut self,
        i: usize,
        cmd: Command,
        visibility_grace: Option<u64>,
    ) -> Result<(), &'static str> {
        self.validate_order(i, cmd)?;
        let e = &self.entities[i];
        match cmd {
            Command::MoveTo(p)
                if !(self.map_5v5.is_some() && crate::maps::sovereigns_5v5::in_5v5_bounds(p))
                    && !self.layout.walkable(p)
                    && !self
                        .native_navigation
                        .as_ref()
                        .is_some_and(|map| map.can_project(p)) =>
            {
                return Err("outside lane");
            }
            Command::Recall => return self.begin_recall(i),
            Command::EmoteTaunt => return self.begin_emote_taunt(i),
            Command::Buy(item) => return self.buy(i, item).map(|_| ()),
            Command::Sell { instance } => {
                return self.sell_item(self.entities[i].id, instance).map(|_| ());
            }
            Command::DeployVisionTotem { instance, point } => {
                return self
                    .deploy_device(i, instance, Some(point))
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::DeployScoutTrap { instance } => {
                return self
                    .deploy_device(i, instance, None)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::HitScoutCam { device } => {
                return self
                    .hit_device(i, device)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::ConsumeInfusion { instance } => {
                return self
                    .consume_infusion(i, instance)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::ActivateReflexBlock { instance } => {
                return self
                    .activate_reflex(i, instance)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::ActivateHealingFlask { instance } => {
                return self
                    .activate_healing_flask(self.entities[i].id, instance)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::ActivateSprintBoots { instance } => {
                return self
                    .activate_sprint_boots(self.entities[i].id, instance)
                    .inspect(|_| self.interrupt_recall_from_command(i));
            }
            Command::ActivateItem { instance, target } => {
                return self.activate_item(i, instance, target);
            }
            Command::Learn(slot) => return self.learn(i, slot),
            Command::Cast { slot, target } => return self.issue_cast(i, slot, target, None),
            Command::Attack(id) => {
                if let Some(j) = self.index(id) {
                    let t = &self.entities[j];
                    if t.team == e.team
                        || self.entities.hp(j) <= 0.
                        || !self.visible_index(e.team, j)
                            && (self.is_stealthed(j)
                                || !visibility_grace.is_some_and(|until| self.tick < until))
                        || self.is_untargetable(j)
                    {
                        return Err("invalid target");
                    }
                    let tank = self.entities[i].type_id == EntityTemplate::TankMinion.as_raw();
                    let approaching_minion = self.entities[j].kind == Kind::Minion;
                    let tick = self.tick;
                    let clock = self.entities.combat_clock_mut(i);
                    if let Some(born) = clock.lane_march_start.take() {
                        let period = crate::maps::blitz::LANE_MOVEMENT_TICKS;
                        if approaching_minion {
                            clock.opening_path_refresh = Some((tick + period, id));
                        }
                        if tank {
                            clock.opening_tank_phase = Some(born % period);
                        }
                    }
                } else {
                    self.attackable_scout_cam(i, id)
                        .or_else(|| self.attackable_ylva_mine(i, id))
                        .ok_or("unknown target")?;
                }
                let actor_id = self.entities[i].id;
                self.interrupt_recall_from_command(i);
                self.cancel_active_channel_beams_pending(actor_id, true);
            }
            Command::MoveTo(_) => {
                let actor_id = self.entities[i].id;
                self.interrupt_recall_from_command(i);
                self.cancel_active_channel_beams_pending(actor_id, true);
            }
            Command::Stop => {}
        }
        if matches!(cmd, Command::MoveTo(_) | Command::Attack(_)) {
            self.lower_lance_guard(i);
        }
        if !self
            .entities
            .cast(i)
            .is_some_and(|c| c.survives_order(cmd, self.tick))
        {
            self.cancel_pending_cast(i);
            let status = self.entities.status_mut(i);
            status.channel = 0;
            status.channel_until = 0;
        }
        crate::items::actives::cancel_teleport_channel(&mut self.entities, i);
        if self.entities.order(i) != cmd {
            self.entities.combat_clock_mut(i).interrupt_attack();
        }
        self.entities.combat_clock_mut(i).visibility_grace = visibility_grace;
        self.entities.combat_clock_mut(i).opening_contact = None;
        self.entities.set_order(i, cmd);
        Ok(())
    }
    #[inline]
    pub(crate) fn walk_diagnosed<const DIAG: bool>(
        &mut self,
        i: usize,
        goal: Position,
        events: &mut Vec<Event>,
        diagnostics: Option<&mut crate::ai::BotDiagnostics>,
    ) {
        if DIAG && self.entities[i].kind == Kind::Hero && self.entities[i].bot {
            let before = self.entities.position(i);
            self.walk(i, goal, events);
            diagnostics.unwrap().walk(
                &self.entities[i],
                self.entities.position(i),
                self.tick,
                before,
                goal,
            );
        } else {
            self.walk(i, goal, events);
        }
    }

    pub(crate) fn walk(&mut self, i: usize, p: Position, events: &mut Vec<Event>) {
        self.walk_to(i, p, events, false);
    }

    fn walk_to(&mut self, i: usize, p: Position, events: &mut Vec<Event>, contact: bool) {
        if self.entities[i].kind == Kind::Hero && self.blitz_prep_active() {
            return;
        }
        // Keep the latest order, including a redirect request. The active
        // motion owns the position until it releases the walk clock.
        if self.forced_motion_active(i) {
            return;
        }
        let manual_hero_chase = self.uses_standard_blitz_basic_attack_phases()
            && self.entities[i].kind == Kind::Hero
            && matches!(self.entities.order(i), Command::Attack(id) if self.index(id).is_some_and(|j| self.entities[j].kind == Kind::Hero));
        // Lead minions walk the last fraction of their approach to a lane
        // opponent. The paired native correction and stop never exceed a
        // movement update in the observed first wave.
        let lead_peer_approach = contact
            && self.entities[i].type_id == EntityTemplate::LeadMinion.as_raw()
            && matches!(self.entities.order(i), Command::Attack(id) if self.index(id).is_some_and(|j| self.entities[j].kind == Kind::Minion));
        let move_speed = self.actor_move_speed_snapshot(i).effective;
        let has_bulwark_5 = self.entities.mobile_bulwark(i) == Some(5.0);
        let hero_navmesh_direct = self.entities[i].kind == Kind::Hero
            && self.state.native_navigation.is_some()
            && self.state.steering_override != Some(true);
        let steering_active = self.steering_active() && !hero_navmesh_direct;
        if steering_active {
            self.entities.prepare_steering_if_needed(self.state.tick);
        }
        let state = &mut *self.state;
        let (e, mut tf, ord, mut nav, ability, steering) = self.entities.get_mut_with_steering(i);
        let e_pos = tf.position;
        let e_order = ord.0;
        let status = &mut ability.status;
        if e.stats.speed <= 0. || status.root.active(state.tick) {
            return;
        }
        let exact_player_destination =
            matches!(e_order, Command::MoveTo(destination) if destination == p);
        let next = if e.kind == Kind::Hero
            && let Some(map) = &mut state.native_navigation
        {
            map.next(
                e.id,
                e_pos,
                state.tick,
                p,
                &mut state.nav_budget,
                exact_player_destination,
            )
        } else {
            match &state.layout {
                Layout::Validation => nav.path.next(e_pos, p, &mut state.nav_budget),
                Layout::SoloMid { .. }
                    if e.kind == Kind::Minion
                        && e_order == Command::MoveTo(p)
                        && p == state.layout.objective(1 - e.team) =>
                {
                    let marker = if nav.solo_side == 0 {
                        crate::nav::solo_route::march(e.team, e_pos, &mut nav, p)
                    } else {
                        crate::maps::solo_side::march(e.team, e_pos, &mut nav, p)
                    };
                    // Avoidance can move a unit past the edge of the legacy
                    // corridor. Route on the same mesh used for its feet.
                    if state.map_5v5.is_some()
                        && let Some(map) = &mut state.native_navigation
                    {
                        map.next_unit(e.id, e_pos, state.tick, marker, &mut state.nav_budget)
                    } else if nav.solo_side == 0 {
                        Some(marker)
                    } else {
                        crate::maps::solo_side::steer(e_pos, marker)
                    }
                }
                Layout::SoloMid { .. } if state.map_5v5.is_some() => {
                    if e.kind == Kind::Minion
                        && let Some(map) = &mut state.native_navigation
                    {
                        map.next_unit(e.id, e_pos, state.tick, p, &mut state.nav_budget)
                    } else {
                        Some(p)
                    }
                }
                Layout::SoloMid { .. } => crate::maps::solo_side::steer(e_pos, p),
                Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::Blitz { .. } => {
                    let goal = if e.kind == Kind::Minion
                        && e_order == Command::MoveTo(p)
                        && p == state.layout.objective(1 - e.team)
                    {
                        if state.blitz.as_ref().is_some_and(|blitz| {
                            blitz.variant == crate::maps::blitz::BlitzVariant::Standard
                        }) {
                            crate::maps::blitz::standard_lane_march_goal(e.team, e_pos, p)
                        } else {
                            crate::maps::aral::march_goal(e.team, e_pos, p)
                        }
                    } else {
                        p
                    };
                    if let Some(map) = &mut state.native_navigation {
                        map.next_unit(e.id, e_pos, state.tick, goal, &mut state.nav_budget)
                    } else {
                        state.layout.clear(e_pos, goal).then_some(goal)
                    }
                }
            }
        };
        let Some(waypoint) = next else {
            return;
        };
        // Standard Blitz holds a recent lane heading through a short reversal.
        // Steering can turn an admissible waypoint into a backwards step.
        let lane_heading = nav.walked.filter(|prev| {
            e.kind == Kind::Minion
                && state
                    .blitz
                    .as_ref()
                    .is_some_and(|mode| mode.variant == crate::maps::blitz::BlitzVariant::Standard)
                && state.tick.saturating_sub(prev.tick) <= 10
        });
        if lane_heading.is_some_and(|prev| prev.turns_back(e_pos, waypoint, -0.25)) {
            return;
        }
        let step_dist = move_speed / TICK_HZ as f32;
        let old_pos = e_pos;
        let mut ground_ok = |pt: Position| -> bool {
            if let Some(map) = &state.native_navigation {
                map.has_ground(pt)
            } else if state.map_5v5.is_some() {
                crate::maps::sovereigns_5v5::in_5v5_bounds(pt)
            } else {
                state.layout.walkable(pt)
            }
        };
        let lane_march = e.kind == Kind::Minion
            && e_order == Command::MoveTo(p)
            && state
                .blitz
                .as_ref()
                .is_some_and(|mode| mode.variant == crate::maps::blitz::BlitzVariant::Standard)
            && crate::maps::blitz::is_standard_lane_waypoint(e.team, p);
        let direct = if lane_march && waypoint == p {
            crate::maps::blitz::advance_lane_march(e.team, &mut nav, old_pos, waypoint, step_dist)
        } else {
            if nav.lane_turn.is_some() {
                nav.lane_turn = None;
            }
            old_pos.advance(waypoint, step_dist)
        };
        let pos = if contact
            && !lead_peer_approach
            && waypoint == p
            && crate::maps::blitz::combat_cell(old_pos) == p
            && old_pos.dist(p) <= step_dist
            && ground_ok(p)
        {
            p
        } else if (contact
            || (manual_hero_chase && waypoint == p)
            || lane_march
            || (exact_player_destination
                && e.kind == Kind::Hero
                && waypoint == p
                && state.blitz.as_ref().is_some_and(|mode| {
                    mode.variant == crate::maps::blitz::BlitzVariant::Standard
                })))
            && ground_ok(direct)
        {
            direct
        } else if steering_active {
            let candidate = steering.steer(
                crate::nav::steering::SteerRequest {
                    id: e.id,
                    position: old_pos,
                    waypoint,
                    speed: move_speed,
                    radius: crate::nav::steering::agent_radius(e),
                    responsibility: crate::nav::steering::agent_responsibility(e),
                    attack_target: match e_order {
                        Command::Attack(id) => Some(id),
                        _ => None,
                    },
                    attack_range: e.stats.range,
                },
                &mut ground_ok,
            );
            if ground_ok(candidate) {
                candidate
            } else {
                let unsteered = old_pos.advance(waypoint, step_dist);
                if ground_ok(unsteered) {
                    unsteered
                } else if let Some(map) = &state.native_navigation {
                    map.project_within(candidate, 0.5)
                        .or_else(|| map.project_within(unsteered, 0.5))
                        .unwrap_or(old_pos)
                } else {
                    old_pos
                }
            }
        } else if hero_navmesh_direct {
            if ground_ok(direct) {
                direct
            } else if let Some(map) = &state.native_navigation {
                let projected = map.project_within(direct, 0.5).unwrap_or(old_pos);
                let wx = waypoint.x - old_pos.x;
                let wy = waypoint.y - old_pos.y;
                let w_len = wx.hypot(wy);
                let px = projected.x - old_pos.x;
                let py = projected.y - old_pos.y;
                let forward = if w_len > 1e-4 {
                    (px * wx + py * wy) / w_len
                } else {
                    0.0
                };
                if forward >= (step_dist * 0.35).min(0.08) {
                    projected
                } else {
                    old_pos
                }
            } else {
                old_pos
            }
        } else {
            old_pos.advance(waypoint, step_dist)
        };
        let (waypoint, pos) = if hero_navmesh_direct
            && pos == old_pos
            && old_pos.dist(p) > 0.1
            && let Some(map) = &mut state.native_navigation
        {
            // Blocked against a navmesh wall/seam: clear the stale cached route and
            // attempt one fresh Detour replan before giving up (never emit a bogus WalkStep).
            map.forget_route(e.id);
            if let Some(retry_wp) = map.next(
                e.id,
                old_pos,
                state.tick,
                p,
                &mut state.nav_budget,
                exact_player_destination,
            ) {
                let retry_direct = old_pos.advance(retry_wp, step_dist);
                if map.has_ground(retry_direct) {
                    (retry_wp, retry_direct)
                } else {
                    let retry_proj = map.project_within(retry_direct, 0.5).unwrap_or(old_pos);
                    let wx = retry_wp.x - old_pos.x;
                    let wy = retry_wp.y - old_pos.y;
                    let w_len = wx.hypot(wy);
                    let px = retry_proj.x - old_pos.x;
                    let py = retry_proj.y - old_pos.y;
                    let forward = if w_len > 1e-4 {
                        (px * wx + py * wy) / w_len
                    } else {
                        0.0
                    };
                    if forward >= (step_dist * 0.35).min(0.08) {
                        (retry_wp, retry_proj)
                    } else {
                        (waypoint, old_pos)
                    }
                }
            } else {
                (waypoint, old_pos)
            }
        } else {
            (waypoint, pos)
        };
        if steering_active && let Some(prev) = lane_heading {
            // A sidestep can also reverse the published leg over several
            // smaller turns, even if no single turn reverses the previous step.
            let forward = (pos.x - old_pos.x) * (waypoint.x - old_pos.x)
                + (pos.y - old_pos.y) * (waypoint.y - old_pos.y);
            if forward < 0. || prev.turns_back(old_pos, pos, -0.25) {
                return;
            }
        }
        if pos != old_pos {
            if steering_active {
                steering.record_move(e.id, old_pos, pos);
            }
            if e.type_id == EntityTemplate::Reim.as_raw()
                || (e.type_id == EntityTemplate::Lyra.as_raw() && has_bulwark_5)
                // Core Collapse inherits the caster's last motion. Varya's
                // warning can copy the heading of any enemy hero.
                || (e.kind==Kind::Hero && state.abilities.hero_kits.is_some())
            {
                status.motion_heading = Some((pos.y - old_pos.y).atan2(pos.x - old_pos.x));
            }
            let followed = match e_order {
                Command::Attack(id) => Some(id),
                _ => None,
            };
            let step = LaneStep(Some((waypoint, followed)));
            nav.reborrow()
                .map_unchanged(|nav| &mut nav.route_goal)
                .set_if_neq(Some(p));
            nav.reborrow()
                .map_unchanged(|nav| &mut nav.walked)
                .set_if_neq(Some(crate::ecs::components::WalkStep {
                    tick: state.tick,
                    route: step,
                    goal: p,
                    origin: old_pos,
                    position: pos,
                }));
            if e.kind == Kind::Minion {
                nav.map_unchanged(|nav| &mut nav.lane_step).set_if_neq(step);
            }
            tf.set_if_neq(ActorTransform { position: pos });
            if let Some(map) = &mut state.native_navigation {
                map.moved(e.id, pos);
            }
            events.push(
                LifecycleEvent::Move {
                    id: e.id,
                    position: pos,
                }
                .into(),
            )
        }
    }
    /// Both teams' impacts in delivery order. Summing the two rounded team
    /// totals at settlement loses the low bits of the native damage columns.
    pub fn structure_damage(&self) -> StructureDamage {
        self.structure_damage
    }

    pub fn team_scores(&self) -> &[TeamScore; 2] {
        &self.team_scores
    }

    pub(crate) fn spawn_lane_minion(
        &mut self,
        team: u8,
        stats: Stats,
        position: Position,
        events: &mut Vec<Event>,
    ) {
        let id = self.spawn_with_stats(team, Kind::Minion, stats, position, false);
        let idx = self.entities.len() - 1;
        let level_step = 120 * TICK_HZ;
        let standard_blitz = self
            .blitz_state()
            .is_some_and(|blitz| blitz.variant == crate::maps::blitz::BlitzVariant::Standard);
        let level = if standard_blitz {
            // Official Blitz_3v3_MinionSettings: startLv=4, capLv=6.
            (4 + self.state.tick / level_step).min(6)
        } else if matches!(self.state.layout, Layout::Aral { .. }) {
            u64::from(crate::maps::aral::lane_level(self.state.tick))
        } else if matches!(self.state.layout, Layout::HalcyonFold { .. }) {
            // Official Standard_3v3_MinionSettings: startLv=2, scaleStart=240s, step=165s, capLv=6.
            let scale_start = 240 * TICK_HZ;
            let fold_step = 165 * TICK_HZ;
            let extra = self
                .state
                .tick
                .checked_sub(scale_start)
                .map_or(0, |dt| 1 + dt / fold_step);
            (2 + extra).min(6)
        } else if matches!(self.state.layout, Layout::SoloMid { .. }) {
            u64::from(crate::maps::rise_lane::lane_level(self.state.tick))
        } else {
            (2 + self.state.tick.saturating_sub(level_step) / level_step).min(12)
        } as u8;
        let extra = f32::from(level - 1);
        let growth = self.entities[idx].stats.growth;
        let mut vitals = self.entities.vitals(idx);
        vitals.max_hp += growth.hp * extra;
        vitals.hp = vitals.max_hp;
        self.entities.set_vitals_accounted(
            idx,
            vitals,
            crate::ecs::actors::SilentVitalsReason::SpawnInit,
        );
        self.entities.set_level_accounted(
            idx,
            level,
            crate::ecs::actors::SilentProgressionReason::SpawnInit,
        );
        self.entities[idx].stats.weapon += growth.weapon * extra;
        if matches!(self.state.layout, Layout::Aral { .. }) {
            self.entities[idx].stats.speed += crate::maps::aral::aral_lane_move_bonus(level);
        }
        if standard_blitz {
            self.entities[idx].stats.speed += crate::maps::blitz::blitz_lane_move_bonus(level);
            let first_goal = self.aral_march_goal(idx);
            self.entities.set_order(idx, Command::MoveTo(first_goal));
            // The birth declares a path at its origin. Integration starts on
            // the following tick, once time has elapsed since that declaration.
            let route = LaneStep(Some((first_goal, None)));
            let tick = self.tick;
            self.entities.combat_clock_mut(idx).lane_march_start = Some(tick);

            let nav = self.entities.navigation_mut(idx);
            nav.lane_step = route;
            nav.route_goal = Some(first_goal);
            nav.walked = Some(crate::ecs::components::WalkStep {
                tick,
                route,
                goal: first_goal,
                origin: position,
                position,
            });
        }
        events.push(LifecycleEvent::Spawn { id }.into());
    }
    pub(crate) fn spawn_tick_waves(&mut self, events: &mut Vec<Event>) {
        if matches!(self.layout, Layout::Aral { .. }) {
            self.advance_aral_stage(events);
            self.spawn_aral_wave(events);
        } else if matches!(self.layout, Layout::HalcyonFold { .. }) {
            self.advance_halcyon_fold(events);
        } else if matches!(self.layout, Layout::Blitz { .. }) {
            self.advance_blitz(events);
        } else if matches!(self.layout, Layout::SoloMid { .. }) {
            self.spawn_native_camps(events);
            self.spawn_solo_mid_wave(events);
        } else if self.tick >= self.first_wave
            && (self.tick - self.first_wave).is_multiple_of(self.wave_interval)
        {
            let wave = (self.tick - self.first_wave) / self.wave_interval + 1;
            for team in 0..2 {
                for (j, slot) in [4, 4, 5, if wave.is_multiple_of(4) { 7 } else { 6 }]
                    .into_iter()
                    .enumerate()
                {
                    self.spawn_lane_minion(
                        team,
                        self.stats[slot],
                        self.layout.wave(team, j),
                        events,
                    );
                }
            }
        }
    }
    pub(crate) fn team_upkeep(&mut self, events: &mut Vec<Event>) {
        self.native_passive_income(events);
        if self.tick.is_multiple_of(TICK_HZ) {
            self.update_rally();
        }
    }
    pub(crate) fn resolve_actor_turns<const DIAG: bool>(
        &mut self,
        events: &mut Vec<Event>,
        mut diagnostics: Option<&mut crate::ai::BotDiagnostics>,
    ) {
        self.tick_hero_kits(events);
        self.advance_blitz_tank_contacts();
        let n = self.entities.len();
        let steering_active = self.steering_active();
        if steering_active {
            self.entities.begin_steering_step(self.state.tick);
        }
        // Rotate priority when actions coincide. Stable indices and the match seed determine all ties.
        let first = (self.tick.wrapping_add(self.seed) % n as u64) as usize;
        for offset in 0..n {
            let i = (first + offset) % n;
            if self.entities[i].kind == Kind::Hero {
                let hero_level = self.entities.level(i);
                let aral = self.is_aral_lane();
                if crate::items::infusions::needs_update(
                    &self.entities[i],
                    hero_level,
                    self.state.tick,
                    aral,
                ) {
                    crate::items::infusions::update(
                        &mut self.entities[i],
                        hero_level,
                        self.state.tick,
                        &self.state.shop,
                        aral,
                        events,
                    );
                    self.refresh_aral_shield(i);
                }
                crate::heroes::native::reflex::advance(
                    &mut self.entities,
                    i,
                    self.state.tick,
                    events,
                );
                self.detonate_alpha(i, self.entities[i].id, events);
                if let Some(phase) = self.entities.reboot(i)
                    && (self.is_aral_lane() || self.is_5v5_enabled())
                {
                    phase.pulse(self.entities[i].id, self.state.tick, events);
                }
                if crate::heroes::native::reboot::advance(
                    &mut self.entities,
                    i,
                    self.state.tick,
                    events,
                ) {
                    continue;
                }
            }
            if self.entities[i].kind == Kind::Minion
                && self.entities.movement_step(i, self.tick).is_some()
            {
                continue;
            }
            self.entities.set_lane_step(i, None);
            if self.entities[i].kind == Kind::Armory {
                self.advance_armory(i, events);
                continue;
            }
            if self.entities.hp(i) <= 0. {
                let respawn = self.entities.respawn_tick(i);
                let e = &self.entities[i];
                if e.kind == Kind::Hero
                    && respawn.checked_sub(self.state.tick) == Some(TICK_HZ * 3 / 10)
                {
                    events.push(
                        LifecycleEvent::RespawnApproach {
                            id: e.id,
                            team: e.team,
                            home: self.state.layout.home(e.id, e.team, e.kind),
                        }
                        .into(),
                    );
                }
                if e.kind == Kind::Hero && respawn <= self.state.tick {
                    let home = self.state.layout.home(e.id, e.team, e.kind);
                    let id = e.id;
                    {
                        let mut view = self.entities.mut_view(i);
                        let max_hp = view.max_hp();
                        let max_energy = view.max_energy();
                        view.set_hp_accounted(
                            max_hp,
                            crate::ecs::actors::SilentVitalsReason::SpawnInit,
                        );
                        view.set_energy_accounted(
                            max_energy,
                            crate::ecs::actors::SilentVitalsReason::SpawnInit,
                        );
                        view.set_position(home);
                    }
                    self.entities.ability_runtime_mut(i).status = Default::default();
                    self.entities.combat_clock_mut(i).reset_for_spawn();
                    if let Some(seat) = id
                        .checked_sub(1)
                        .and_then(|s| usize::try_from(s).ok())
                        .filter(|&s| s < 6)
                    {
                        self.state.aral_left_spawn[seat] = false;
                    }
                    self.reset_secondary_resource_on_respawn(i, events);
                    crate::items::actives::clear_ephemeral_on_death(self, i, events);
                    self.entities.sync_shield_state(i, self.state.tick);
                    self.entities.sync_visibility_flags(i, self.state.tick);
                    let in_brush = self.in_brush(home);
                    let mut vis = self.entities.visibility_state(i);
                    vis.in_brush = in_brush;
                    self.entities.set_visibility_state(i, vis);
                    self.entities.navigation_mut(i).path = Default::default();
                    if let Some(map) = &mut self.state.native_navigation {
                        map.forget_route(id);
                    }
                    events.push(LifecycleEvent::Spawn { id }.into());
                    events.push(LifecycleEvent::Respawn { id, position: home }.into());
                    self.state.bot_brains.reset_hero(id, home);
                    if steering_active {
                        self.entities.forget_steering(id);
                    }
                }
                continue;
            }
            let mut vitals = self.entities.vitals(i);
            let flask_until = self.entities.status(i).flask_until;
            if flask_until >= self.state.tick && flask_until != 0 {
                self.advance_flask(i, &mut vitals, events);
            }
            let e_pos = self.entities.position(i);
            let level = self.entities.level(i);
            let e = &self.entities[i];
            let is_hero = e.kind == Kind::Hero;
            let levels = f32::from(level.saturating_sub(1));
            let regen = e
                .stats
                .physiology
                .map_or(0., |p| p.hp_regen + levels * p.hp_regen_growth);
            let standard_blitz = self
                .state
                .blitz
                .as_deref()
                .is_some_and(|blitz| blitz.variant == crate::map_blitz::BlitzVariant::Standard);
            let five_v_five_hero = is_hero && self.is_5v5_enabled();
            // The client learns passive regeneration from one report a second.
            // Halcyon Fold and SoloMid heroes gain it on that same tick, so damage,
            // casts and item resizes inside a second start from the pools it shows.
            // 5v5 shares the layout but pulses through its own path.
            let lane_pulse = is_hero
                && !five_v_five_hero
                && self.hero_kit_enabled()
                && self.state.blitz.is_none()
                && matches!(
                    self.state.layout,
                    Layout::HalcyonFold { .. } | Layout::SoloMid { .. }
                );
            if is_hero && (standard_blitz || lane_pulse) {
                let pulse = if standard_blitz { regen + 20. } else { regen };
                if self.state.tick > 0
                    && self.state.tick.is_multiple_of(TICK_HZ)
                    && pulse > 0.
                    && vitals.hp < vitals.max_hp
                {
                    let before = vitals.hp;
                    vitals.hp = (vitals.hp + pulse).min(vitals.max_hp);
                    events.push(
                        ProgressionEvent::HealthRegenerated {
                            id: e.id,
                            delta: vitals.hp - before,
                        }
                        .into(),
                    );
                }
            } else if !five_v_five_hero
                && (e.kind == Kind::Minion || (is_hero && !self.uses_aral_regen()))
            {
                vitals.hp = (vitals.hp + regen / TICK_HZ as f32).min(vitals.max_hp);
            }
            let e = &self.entities[i];
            let fountain = is_hero
                && self.state.native_navigation.as_ref().map_or_else(
                    || self.state.layout.at_base(e.team, e_pos, false),
                    |map| map.at_fountain(e.team, e_pos),
                );
            let aral_leave_seat = (is_hero && matches!(self.state.layout, Layout::Aral { .. }))
                .then(|| {
                    e.id.checked_sub(1)
                        .and_then(|s| usize::try_from(s).ok())
                        .filter(|&s| s < 6)
                })
                .flatten();
            let fountain_active =
                fountain && !aral_leave_seat.is_some_and(|seat| self.state.aral_left_spawn[seat]);
            let validation_layout = matches!(self.state.layout, Layout::Validation);
            // Official spawn fountain pulses every 0.30s (6 ticks) for +5.4% max HP
            // (18%/s) via positive CombatEvent::Heal(Fountain) and +5.4% max Energy
            // via ProgressionEvent::EnergyRestored. Keep Layout::Validation on its
            // legacy checkpoint curve.
            const FOUNTAIN_PULSE_TICKS: u64 = 6;
            const FOUNTAIN_PULSE_FRACTION: f32 = 0.054;
            if validation_layout {
                if fountain_active {
                    vitals.hp = (vitals.hp + vitals.max_hp * 0.003).min(vitals.max_hp);
                }
            } else if fountain_active && self.state.tick.is_multiple_of(FOUNTAIN_PULSE_TICKS) {
                let hp_before = vitals.hp;
                vitals.hp =
                    (vitals.hp + vitals.max_hp * FOUNTAIN_PULSE_FRACTION).min(vitals.max_hp);
                if vitals.hp > hp_before {
                    events.push(
                        CombatEvent::Heal {
                            source: e.id,
                            target: e.id,
                            amount: vitals.hp - hp_before,
                            hp: vitals.hp,
                            kind: crate::HealKind::Fountain,
                        }
                        .into(),
                    );
                }
                let en_before = vitals.energy;
                vitals.energy = (vitals.energy + vitals.max_energy * FOUNTAIN_PULSE_FRACTION)
                    .min(vitals.max_energy);
                if vitals.energy > en_before {
                    events.push(
                        ProgressionEvent::EnergyRestored {
                            id: e.id,
                            amount: vitals.energy - en_before,
                            energy: vitals.energy,
                        }
                        .into(),
                    );
                }
            }
            if is_hero && !self.uses_aral_regen() && !five_v_five_hero {
                let energy_before = vitals.energy;
                let energy_regen_per_sec = e.item_stats.energy_regen
                    + e.stats
                        .physiology
                        .map_or(2.0, |p| p.energy_regen + levels * p.energy_regen_growth);
                let report = self.state.tick > 0 && self.state.tick.is_multiple_of(TICK_HZ);
                // These modes restore both bars once a second. A cast reports
                // its absolute energy, so hidden partial gains would count twice.
                let energy_pulse = standard_blitz || lane_pulse;
                let restored = if !energy_pulse {
                    energy_regen_per_sec / TICK_HZ as f32
                } else if report {
                    energy_regen_per_sec
                } else {
                    0.
                };
                vitals.energy = (vitals.energy
                    + restored
                    + if validation_layout && fountain_active {
                        1.1
                    } else {
                        0.
                    })
                .min(vitals.max_energy);
                // Account for the actual clamped gain, even when the entire
                // pool is one point. A zero-capacity pool gains nothing.
                if self.hero_kit_enabled() && !validation_layout {
                    let id = e.id;
                    let gained = (vitals.energy - energy_before).max(0.);
                    let delta = if energy_pulse {
                        gained
                    } else {
                        if gained > 0. {
                            self.entities.combat_clock_mut(i).pending_energy_regen += gained;
                        }
                        if report {
                            std::mem::take(
                                &mut self.entities.combat_clock_mut(i).pending_energy_regen,
                            )
                        } else {
                            0.
                        }
                    };
                    if delta > 0. {
                        events.push(
                            ProgressionEvent::EnergyRestored {
                                id,
                                amount: delta,
                                energy: vitals.energy,
                            }
                            .into(),
                        );
                    }
                }
            }
            let reason = if validation_layout {
                crate::ecs::actors::SilentVitalsReason::ValidationLayoutFountain
            } else {
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted
            };
            self.entities.set_vitals_accounted(i, vitals, reason);
            if let Some(seat) = aral_leave_seat
                && !self.state.aral_left_spawn[seat]
                && !self.in_item_shop_zone(i)
            {
                self.state.aral_left_spawn[seat] = true;
            }
            if is_hero
                && self.tick >= 35 * TICK_HZ
                && self.tick.is_multiple_of(TICK_HZ)
                && matches!(self.layout, Layout::Validation)
            {
                self.award_xp(i, 0.45, events);
            }
            if self
                .entities
                .status(i)
                .captain_effects
                .read()
                .stormguard
                .is_some()
            {
                self.advance_stormguard(i, events);
            }
            if self
                .entities
                .status(i)
                .captain_effects
                .read()
                .flail
                .is_some()
            {
                self.advance_flail(i, events);
            }
            if self
                .entities
                .status(i)
                .captain_effects
                .read()
                .overwhelm
                .is_some()
                && !self.yates_is_leaping(i)
            {
                self.advance_overwhelm(i, events);
            }
            let landing = self.entities.combat_clock(i).displaced_until;
            if landing != 0 && landing <= self.tick {
                self.finish_displacement(i, events);
            }
            // A hero's existing attack order can still play during a
            // slide (ARAL 04 #66615..25). Walks and AI redirects use the
            // movement clock. Lane units suspend pursuit until landing.
            if (landing > self.tick && self.entities[i].kind != Kind::Hero)
                || self.lance_recovering(i)
            {
                continue;
            }
            let hero = &self.entities[i];
            if self.entities.status(i).stun.active(self.tick)
                || self
                    .entities
                    .hero_kit(i)
                    .is_some_and(|k| self.tick < k.sleep_until)
                || (hero.type_id == EntityTemplate::Karas.as_raw()
                    && self
                        .entities
                        .spells::<crate::heroes::native::twister::Dash>()
                        .any(|d| d.source == hero.id))
            {
                // Do not resume normal orders during stun. Only the prepared
                // cleanse can advance, using the same cadence as a virtual seat.
                if self.fleeting_song_prepared(i) {
                    if self
                        .entities
                        .cast(i)
                        .is_some_and(|c| c.slot == AbilitySlot::C)
                    {
                        self.advance_cast(i, events);
                    } else if hero.bot
                        && !self.state.external_bot_driver
                        && self.virtual_player_action_due(hero.id).is_some()
                        && let Some(song) = self.fleeting_song_response(i)
                    {
                        let _ = self.order(i, song);
                    }
                }
                continue;
            }
            if hero.type_id == EntityTemplate::Baron.as_raw() {
                self.step_baron_quick_volley(i, events);
                if self.winner.is_some() {
                    break;
                }
            }
            if let Some(kit) = self
                .entities
                .hero_kit(i)
                .filter(|k| self.tick < k.fear_until)
            {
                if self.tick < kit.forced_move_lock_until {
                    continue;
                }
                let fear_src = kit.fear_source;
                let hpos = self.entities.position(i);
                let hteam = self.entities[i].team;
                let away = self
                    .index(fear_src)
                    .map(|fi| self.entities.position(fi))
                    .filter(|p| *p != hpos)
                    .map_or_else(
                        || base(hteam),
                        |p| Position {
                            x: hpos.x + (hpos.x - p.x),
                            y: hpos.y + (hpos.y - p.y),
                        },
                    );
                self.walk_diagnosed::<DIAG>(i, away, events, diagnostics.as_deref_mut());
                continue;
            }
            let taunted = self.entities.hero_kit(i).and_then(|k| {
                (self.tick < k.taunt_until && k.taunt_target != 0).then_some(k.taunt_target)
            });
            if let Some(tt) = taunted {
                if let Some(event) = self.interrupt_cast(i) {
                    events.push(event);
                }
                self.entities.set_order(i, Command::Attack(tt));
            }
            let hero = &self.entities[i];
            let hero_vitals = self.entities.vitals(i);
            let cancel_cast_on_low_hp = !self.uses_modern_ai();
            if taunted.is_none()
                && hero.bot
                && hero_vitals.hp < hero_vitals.max_hp * 0.14
                && (cancel_cast_on_low_hp || self.entities.cast(i).is_none())
                && ((cancel_cast_on_low_hp && self.entities.cast(i).is_some())
                    || self.entities.combat_clock(i).winding.is_some()
                    || self.entities.status(i).channel_until >= self.tick)
            {
                let home = self.layout.home(hero.id, hero.team, hero.kind);
                if cancel_cast_on_low_hp && let Some(event) = self.interrupt_cast(i) {
                    events.push(event);
                }
                let _ = self.order(i, Command::MoveTo(home));
            }
            if self.entities.status(i).channel_until >= self.tick {
                continue;
            }
            if self.entities.cast(i).is_some() {
                self.advance_cast(i, events);
                if let Some(c) = self.entities.cast(i)
                    && c.hero_kit_rank.is_some()
                    && self
                        .active_ability_spec(i, c.slot)
                        .is_some_and(|ab| ab.castable_during_movement)
                    && let Command::MoveTo(p) = self.entities.order(i)
                {
                    self.walk_diagnosed::<DIAG>(i, p, events, diagnostics.as_deref_mut());
                }
                continue;
            }
            let e = &self.entities[i];
            if e.owner.is_some() {
                // Independent summoned pets are driven by KitEffectKind::SummonPet.
                continue;
            }
            let mut turret_aggro_dropped = false;
            if e.kind == Kind::Tower
                && let Some(aggro_id) = self.entities.combat_clock(i).turret_hero_aggro
            {
                let tower_pos = self.entities.position(i);
                let tower_range = e.stats.range.min(e.stats.sight());
                let still_valid = self.index(aggro_id).is_some_and(|ai| {
                    self.entities[ai].team != e.team
                        && self.entities.hp(ai) > 0.0
                        && !self.is_untargetable(ai)
                        && self.visible_index(e.team, ai)
                        && tower_pos.dist(self.entities.position(ai)) <= tower_range
                        && self.layout.clear(tower_pos, self.entities.position(ai))
                });
                if !still_valid {
                    self.entities.combat_clock_mut(i).turret_hero_aggro = None;
                    turret_aggro_dropped = true;
                }
            }
            let e = &self.entities[i];
            let e_vitals = self.entities.vitals(i);
            let automated = taunted.is_none()
                && e.kind != Kind::Neutral
                && self.entities.combat_clock(i).winding.is_none()
                && ((e.bot && !self.state.external_bot_driver) || e.kind != Kind::Hero);
            let pending_contact = self.entities.combat_clock(i).opening_contact;
            let due_contact = pending_contact.filter(|(due, _)| self.tick >= *due);
            let offset = self.tick + u64::from(e.id);
            // First contact occurs on the same update for opposing units born together.
            const BLITZ_MARCH_SCAN_TICKS: u64 = 3 * TICK_HZ / 10;
            let decide = automated
                && (e.kind != Kind::Hero || !self.bot_prep_active())
                && (turret_aggro_dropped
                    || self.entities.combat_clock(i).lane_march_start.map_or_else(
                        || offset.is_multiple_of(self.decision_interval(e)),
                        |born| (self.tick - born).is_multiple_of(BLITZ_MARCH_SCAN_TICKS),
                    ));
            let modern_hero_bot = self.uses_modern_ai() && e.kind == Kind::Hero && e.bot;
            if decide
                && !modern_hero_bot
                && e.bot
                && e.kind == Kind::Hero
                && e_vitals.hp < 0.3 * e_vitals.max_hp
                && self.flask_available(i)
            {
                let id = e.id;
                if let Some(instance) = self.flask_instance(i)
                    && self.activate_healing_flask(id, instance).is_ok()
                {
                    events.append(&mut self.pending_item_events);
                }
            }
            let e = &self.entities[i];
            if automated && e.bot {
                if self.bot_shop_due(offset)
                    && let Some(item) = self.bot_shop_intent(i)
                    && let Ok(receipt) = self.buy(i, item)
                {
                    events.push(ItemEvent::Purchase(receipt).into());
                }
                if self.bot_learn_due(offset)
                    && let Some(slot) = self.bot_learn_intent(i)
                    && self.learn(i, slot).is_ok()
                {
                    events.push(
                        ProgressionEvent::Learned {
                            source: self.entities[i].id,
                            slot,
                        }
                        .into(),
                    );
                }
            }
            if decide
                && !modern_hero_bot
                && self.entities[i].kind == Kind::Hero
                && self.entities[i].bot
                && self.tick >= self.entities[i].item_stats.sprint_ready
                && matches!(
                    self.entities.order(i),
                    Command::MoveTo(goal) if self.entities.position(i).dist(goal) > 8.
                )
                && let Some(boot) = self.entities[i]
                    .inventory
                    .iter()
                    .find(|item| item.kind == BasicItem::SprintBoots)
            {
                let _ = self.activate_sprint_boots(self.entities[i].id, boot.instance);
            }
            if decide || (automated && due_contact.is_some()) {
                let started = if DIAG && self.entities[i].kind == Kind::Hero && self.entities[i].bot
                {
                    Some(std::time::Instant::now())
                } else {
                    None
                };
                let order = if let Some((_, target)) = due_contact {
                    self.entities.combat_clock_mut(i).opening_contact = None;
                    Command::Attack(target)
                } else if modern_hero_bot {
                    let (cmd, active_item) = self.modern_hero_policy_order(i);
                    if let Some(item_cmd) = active_item
                        && self.order(i, item_cmd).is_ok()
                    {
                        events.append(&mut self.pending_item_events);
                    }
                    cmd
                } else {
                    let proposed = self.decide(i);
                    self.confirm_blitz_peer(i, proposed)
                };
                let elapsed = started.map(|start| start.elapsed());
                let delayed_target = match order {
                    Command::Attack(id)
                        if due_contact.is_none()
                            && self.opening_ranged_march(i)
                            && self.index(id).is_some_and(|j| {
                                self.entities[j].type_id == EntityTemplate::TankMinion.as_raw()
                            }) =>
                    {
                        Some(id)
                    }
                    _ => None,
                };
                let result = if let Some(id) = delayed_target {
                    self.entities.combat_clock_mut(i).opening_contact =
                        Some((self.tick + crate::maps::blitz::LANE_MOVEMENT_TICKS, id));
                    Ok(())
                } else {
                    self.order(i, order)
                };
                if result.is_ok()
                    && delayed_target.is_none()
                    && let Command::Attack(id)
                    | Command::Cast {
                        target: CastTarget::Entity(id),
                        ..
                    } = order
                    && let Some(j) = self.index(id)
                    && self.entities[j].team != self.entities[i].team
                {
                    let position = self.entities.position(j);
                    self.entities.remember_target(i, id, position, self.tick);
                }
                if DIAG && let Some(elapsed) = elapsed {
                    diagnostics.as_deref_mut().unwrap().decision(
                        &self.entities[i],
                        elapsed,
                        order,
                        result,
                    );
                }
            }
            if self
                .entities
                .hero_kit(i)
                .is_some_and(|k| k.shimmer_strike.is_some())
            {
                continue;
            }
            match self.entities.order(i) {
                Command::Stop
                | Command::Recall
                | Command::EmoteTaunt
                | Command::Buy(_)
                | Command::Sell { .. }
                | Command::DeployVisionTotem { .. }
                | Command::DeployScoutTrap { .. }
                | Command::HitScoutCam { .. }
                | Command::ConsumeInfusion { .. }
                | Command::ActivateReflexBlock { .. }
                | Command::ActivateHealingFlask { .. }
                | Command::ActivateSprintBoots { .. }
                | Command::ActivateItem { .. }
                | Command::Learn(_)
                | Command::Cast { .. } => {}
                Command::MoveTo(p) => {
                    // A lane waypoint is a movement transition. Waiting for
                    // the next staggered target scan makes a unit overshoot it.
                    let p = if self.entities[i].kind == Kind::Minion
                        && self.blitz_state().is_some_and(|blitz| {
                            blitz.variant == crate::maps::blitz::BlitzVariant::Standard
                        })
                        && crate::maps::blitz::reached_standard_lane_waypoint(
                            self.entities[i].team,
                            self.entities.position(i),
                            p,
                        ) {
                        let next = self.aral_march_goal(i);
                        self.entities.set_order(i, Command::MoveTo(next));
                        next
                    } else {
                        p
                    };
                    self.walk_diagnosed::<DIAG>(i, p, events, diagnostics.as_deref_mut());
                }
                Command::Attack(id) => {
                    let Some(j) = self.index(id) else {
                        if !self.advance_ylva_mine_attack(i, id, events) {
                            self.advance_scout_attack(i, id, events);
                        }
                        continue;
                    };
                    self.track_blitz_tank_peer(i, j);
                    if self.entities[i].type_id == EntityTemplate::Inara.as_raw()
                        && self.hero_kit_enabled()
                    {
                        crate::heroes::kits::inara_treant_leap(
                            &mut crate::heroes::engine::HeroKitContext::new(self, events, i),
                            j,
                        );
                    }
                    let kit_active = self.hero_kit_enabled()
                        || self.entities.hero_kit(i).is_some()
                        || self.entities.hero_kit(j).is_some()
                        || self.solo_rise_weapon_pct(&self.entities[i]) > 0.0;
                    let kit_atk = if kit_active {
                        self.kit_bonus_stats(i)
                    } else {
                        crate::heroes::engine::KitStatBonus::default()
                    };
                    let kit_def = if kit_active {
                        self.kit_bonus_stats(j)
                    } else {
                        crate::heroes::engine::KitStatBonus::default()
                    };
                    let e = &self.entities[i];
                    let t = &self.entities[j];
                    let e_pos = self.entities.position(i);
                    let t_pos = self.entities.position(j);
                    let t_vitals = self.entities.vitals(j);
                    let e_status = self.entities.status(i);
                    let e_clock = self.entities.combat_clock(i);
                    let e_rt = self.entities.item_runtime(i);
                    let t_rt = self.entities.item_runtime(j);
                    if (e.kind != Kind::Neutral
                        && !self.visible_index(e.team, j)
                        && (self.is_stealthed(j)
                            || !e_clock
                                .visibility_grace
                                .is_some_and(|until| self.tick < until)))
                        || t_vitals.hp <= 0.
                        || self.is_untargetable(j)
                    {
                        self.entities.set_order(i, Command::Stop);
                        self.entities.combat_clock_mut(i).winding = None;
                        continue;
                    }
                    let pursuit = self.armed_pursuit(i, t.kind);
                    let catherine_hero_approach = e.type_id == EntityTemplate::Catherine.as_raw()
                        && t.kind == Kind::Hero
                        && pursuit.is_none()
                        && self.blitz_state().is_some_and(|blitz| {
                            blitz.variant == crate::maps::blitz::BlitzVariant::Standard
                        });
                    let eff_range =
                        e.stats.range + kit_atk.attack_range + pursuit.map_or(0., |p| p.range);
                    let outside_range =
                        self.basic_attack_needs_approach(i, t, e_pos.dist(t_pos), eff_range);
                    // A target leaving reach does not break Principle Arcanum.
                    // Hold the original order until release or interruption.
                    if e_clock.holds_target(id) {
                        continue;
                    }
                    // Rise d8f6ff75: Fortress stopped to swing at 47.25,
                    // restarted pursuit at 47.40 and hit at 47.45. Finish
                    // the committed swing before chasing a retreating hero.
                    // A new order or control effect can still interrupt it.
                    if e_clock.swinging()
                        && self.tick < e_clock.next_attack
                        && t.kind == Kind::Hero
                        && self.is_5v5_enabled()
                    {
                        continue;
                    }
                    use crate::maps::blitz::LaneContact;
                    let contact_goal = match self.blitz_lane_contact_goal(i, j) {
                        LaneContact::Cell(goal) => Some(goal),
                        LaneContact::Unrestricted => None,
                        LaneContact::Wait => {
                            self.entities.combat_clock_mut(i).winding = None;
                            continue;
                        }
                    }
                    .filter(|&goal| {
                        if goal == e_pos {
                            return true;
                        }
                        let dx = goal.x - e_pos.x;
                        let retreats_from_target = goal.dist(t_pos) > e_pos.dist(t_pos) + 1e-3;
                        let backward_cell_settle = goal == crate::maps::blitz::combat_cell(e_pos)
                            && ((e.team == 0 && dx < -0.15) || (e.team == 1 && dx > 0.15));
                        let reverses_walk = self
                            .entities
                            .navigation(i)
                            .walked
                            .filter(|w| self.tick.saturating_sub(w.tick) <= 10)
                            .is_some_and(|w| w.turns_back(e_pos, goal, -0.1));
                        !backward_cell_settle
                            && !(reverses_walk && (retreats_from_target || !outside_range))
                    });
                    if contact_goal.map_or(outside_range, |goal| e_pos != goal)
                        || !self.combat_clear(e.kind, e_pos, t.kind, t_pos)
                    {
                        self.entities.combat_clock_mut(i).winding = None;
                        if let Some(goal) = contact_goal {
                            self.walk_to(i, goal, events, true);
                        } else {
                            self.walk_diagnosed::<DIAG>(
                                i,
                                t_pos,
                                events,
                                diagnostics.as_deref_mut(),
                            );
                        }
                        continue;
                    }
                    // Forward Barrage allows movement and keeps the selected
                    // target. The first new basic can start at channel end.
                    if self.tick < e_clock.next_attack
                        || e.type_id == EntityTemplate::Skye.as_raw()
                            && self.skye_barrage_remaining_ticks(e.id).is_some()
                    {
                        continue;
                    }
                    // Recheck last hits at contact. Two allied melee bots
                    // approaching a wave can otherwise swing at each dying
                    // minion in turn before their next targeting decision.
                    if e.kind == Kind::Hero
                        && e.bot
                        && t.kind == Kind::Minion
                        && self.is_aral_lane()
                        && !e.ranged_basic_at(e.stats.range + kit_atk.attack_range)
                        && self.ally_finishing_minion(i, j)
                    {
                        continue;
                    }
                    let attack_heading = ((e.type_id == EntityTemplate::Joule.as_raw()
                        || (e.type_id == EntityTemplate::Ylva.as_raw() && self.is_aral_lane()))
                        && self.hero_kit_enabled()
                        && t_pos != e_pos)
                        .then(|| (t_pos.y - e_pos.y).atan2(t_pos.x - e_pos.x));
                    // Four stock openings publish Catherine's first attack with
                    // the stop after pursuit. Its damage is timed separately.
                    let entering_catherine_hero_range = catherine_hero_approach
                        && self
                            .entities
                            .movement_step(i, self.tick - 1)
                            .is_some_and(|(_, target)| target == Some(id));
                    // The attack profile owns opening and repeated pre-play phases.
                    // The resolver consumes that profile instead of inferring the
                    // phase from a map variant or the recovery deadline.
                    let opening_swing = e_clock.is_opening();
                    let pre_windup = self.basic_attack_profile(i).pre_windup(opening_swing);
                    // Walking into reach overlaps the repeated pre-windup. Standing it out
                    // on arrival restarts the chase whenever the target takes another step.
                    let arrives_from_pursuit = !opening_swing
                        && self
                            .entities
                            .movement_step(i, self.tick - 1)
                            .is_some_and(|(_, target)| target == Some(id));
                    let skip_hero_pre_windup =
                        e.kind == Kind::Hero && (pre_windup == 0 || arrives_from_pursuit);
                    if e_clock.winding.is_none()
                        && !entering_catherine_hero_range
                        && !skip_hero_pre_windup
                    {
                        let reacquiring_tank =
                            e.type_id == EntityTemplate::TankMinion.as_raw() && !opening_swing;
                        let lane_hero_contact = contact_goal.is_some() && t.kind == Kind::Hero;
                        let stationary_tank_repeat = lane_hero_contact
                            && e_clock.tank_hero_swing.is_some_and(|swing| {
                                swing.target == id
                                    && swing.position == e_pos
                                    && self
                                        .entities
                                        .navigation(i)
                                        .walked
                                        .is_none_or(|step| step.tick <= swing.tick)
                            });
                        if let Some(heading) = attack_heading {
                            self.entities.status_mut(i).motion_heading = Some(heading);
                        }
                        let just_settled = contact_goal.is_some()
                            && self
                                .entities
                                .movement_step(i, self.tick - 1)
                                .is_some_and(|(_, followed)| followed == Some(id));
                        let windup = if just_settled && !reacquiring_tank {
                            TICK_HZ / 4
                        } else if (lane_hero_contact || just_settled) && !stationary_tank_repeat {
                            // A tank returning to its attack cell in an ongoing fight
                            // uses the same preparation as a lane unit attacking a hero.
                            TICK_HZ / 5
                        } else {
                            pre_windup.max(BASIC_ATTACK_WINDUP_TICKS)
                        };
                        self.entities.combat_clock_mut(i).winding = Some((self.tick + windup, id));
                        continue;
                    }
                    if e_clock.winding.is_some_and(|(due, _)| due > self.tick) {
                        continue;
                    }
                    if e.kind == Kind::Crystal
                        && matches!(self.layout, Layout::SoloMid { .. })
                        && self.living_armories(e.team) == 0
                    {
                        self.entities.set_order(i, Command::Stop);
                        self.entities.combat_clock_mut(i).winding = None;
                        continue;
                    }
                    let source = e.id;
                    let team = e.team;
                    let target_kind = t.kind;
                    let bonus = if e_status.empowered > 0 && e_status.agent_crystal_until.is_none()
                    {
                        e_status.empower_damage
                    } else {
                        0.
                    };
                    let launch = self.ranged_launch(i);
                    let boomstick =
                        matches!(launch, Launch::Windup(HeroWindup::Gwen { charged: true }));
                    let boomstick_bonus = if boomstick {
                        // SEMC 4.1: 25–80 (levels 1–12). The 2.5 bonus weapon
                        // ratio and stock level-9 hit independently bind the formula.
                        25. + 5. * f32::from(self.entities.level(i).saturating_sub(1).min(11))
                            + 0.35 * e.item_stats.bonus_weapon
                    } else {
                        0.
                    };
                    let perk = if self.hero_kit_enabled() {
                        crate::heroes::kits::kit_spec(e.type_id).map(|kit| &kit.perk)
                    } else {
                        None
                    };
                    let crystal_basic_attack = self.abilities.crystal_basic_attack(e.type_id);
                    let basic_crystal = crystal_basic_attack.is_some()
                        || perk.is_some_and(|p| p.basic_attack_is_crystal);
                    let aa_dmg_mult = perk.map_or(1.0, |p| p.basic_attack_damage_mult);
                    let school =
                        if e.type_id == crate::heroes::native::lorelai::HERO || basic_crystal {
                            DamageSchool::Crystal
                        } else if e.kind == Kind::Crystal {
                            DamageSchool::True
                        } else {
                            DamageSchool::Weapon
                        };
                    let standard_lane_attacker = if e.kind == Kind::Minion
                        && (self.is_aral_lane() || self.uses_standard_blitz_basic_attack_phases())
                    {
                        EntityTemplate::from_raw(e.type_id)
                            .filter(|template| template.is_aral_lane_minion())
                    } else {
                        None
                    };
                    let target_lane_unit =
                        if standard_lane_attacker.is_some() && t.kind == Kind::Minion {
                            EntityTemplate::from_raw(t.type_id)
                                .filter(|template| template.is_aral_lane_minion())
                        } else {
                            None
                        };
                    let rise = matches!(self.layout, Layout::SoloMid { .. });
                    let rise_weapon = rise
                        .then(|| crate::maps::rise_lane::weapon(e, t, self.entities.level(i)))
                        .flatten();
                    let aral_structure = self.is_aral_lane()
                        && standard_lane_attacker.is_some()
                        && matches!(t.kind, Kind::Tower | Kind::Crystal);
                    let committed_lane_attack =
                        target_kind == Kind::Hero || target_lane_unit.is_some() || aral_structure;
                    let base_wp = if aral_structure {
                        // The structure operand is fixed across levels and unaffected by an Ace.
                        if standard_lane_attacker == Some(EntityTemplate::TankMinion) {
                            50.
                        } else {
                            100.
                        }
                    } else if let Some(weapon) = rise_weapon {
                        weapon
                    } else if target_lane_unit.is_some() {
                        let peer_weapon = standard_lane_attacker
                            .and_then(|template| {
                                crate::maps::blitz::blitz_lane_peer_weapon(
                                    template,
                                    self.entities.level(i),
                                )
                            })
                            .unwrap_or(e.stats.weapon);
                        // Ace changes the level as well as the peer operand. ARAL 040D
                        // shows 161.25 / 215 against units but still 22 / 77 against heroes.
                        peer_weapon
                            * (1. + self.ace_minion_bonus(i, crate::AceBuff::PEER_WEAPON_BONUS))
                    } else if self.is_aral_lane() && e.type_id == EntityTemplate::Ardan.as_raw() {
                        // ARAL 04 #3675, #23525 and #84236 use 117, 128 and
                        // 331. Blood for Blood preserves the half point.
                        e.stats.weapon.round()
                    } else {
                        e.stats.weapon
                    };
                    let eff_wp = if kit_atk.weapon_flat == 0. && kit_atk.weapon_pct == 0. {
                        base_wp
                    } else {
                        (base_wp + kit_atk.weapon_flat) * (1. + kit_atk.weapon_pct)
                    } * aa_dmg_mult;
                    let base_armor = crate::items::actives::armor_with_shred(t, t_rt, self.tick);
                    let eff_armor = if kit_def.armor_flat == 0. && kit_def.armor_pct == 0. {
                        base_armor
                    } else {
                        (base_armor + kit_def.armor_flat) * (1. + kit_def.armor_pct)
                    };
                    let eff_shield = if kit_def.shield_flat == 0. && kit_def.shield_pct == 0. {
                        t.stats.shield
                    } else {
                        (t.stats.shield + kit_def.shield_flat) * (1. + kit_def.shield_pct)
                    };
                    let weapon_defense = if aral_structure {
                        // All 361 structure contacts, including after 0434 turret levels.
                        if t.kind == Kind::Tower { 110. } else { 50. }
                    } else if (standard_lane_attacker.is_some() || rise_weapon.is_some())
                        && t.kind == Kind::Hero
                    {
                        // Stock lane damage averages the target's
                        // armor and shield. Native melee heroes also have 33
                        // minion defense, independently witnessed on Catherine.
                        (eff_armor + eff_shield) * 0.5 + if t.stats.range < 4. { 33. } else { 0. }
                    } else if matches!(
                        target_lane_unit,
                        Some(EntityTemplate::TankMinion | EntityTemplate::LeadMinion)
                    ) {
                        // Across stock levels 2–6, front-line minions take
                        // raw weapon × 100 / 180, while ranged minions take raw.
                        eff_armor + 80.
                    } else if rise_weapon.is_some() && t.kind == Kind::Minion {
                        eff_armor + crate::maps::rise_lane::minion_defense(t)
                    } else {
                        eff_armor
                    };
                    let double_down = e_status.double_down;
                    let mut consume_minions_foot = false;
                    let npc_windup = self
                        .npc_launch_delay(e, t)
                        .or_else(|| {
                            // A stock 3v3 tank's swing reaches the target
                            // half a second after its play action, with no projectile.
                            (standard_lane_attacker == Some(EntityTemplate::TankMinion)
                                && committed_lane_attack)
                                .then_some(TICK_HZ / 2)
                        })
                        .map(|ticks| {
                            // Under 212 all three lane templates reach the muzzle
                            // or melee contact at ~0.30 s instead of ~0.51 s.
                            if standard_lane_attacker.is_some() {
                                (ticks as f32
                                    / (1. + self.ace_minion_bonus(i, crate::AceBuff::ATTACK_SPEED)))
                                .round() as u64
                            } else {
                                ticks
                            }
                        });
                    let (mut damage, was_crit, nominal) = if e.type_id
                        == crate::heroes::native::lorelai::HERO
                    {
                        let raw = 10. + eff_wp + bonus;
                        (
                            crate::items::shop::mitigated(
                                raw,
                                eff_shield,
                                e.item_stats.shield_pierce + kit_atk.shield_pierce,
                            ),
                            false,
                            raw,
                        )
                    } else if e.kind == Kind::Crystal {
                        let raw = t_vitals.max_hp * 0.04;
                        (raw, false, raw)
                    } else {
                        // ARAL 02 #10345 and #10530. Double Down and ordinary
                        // equipment crits both apply their full multiplier to turrets.
                        let ringo_tower = self.is_aral_lane()
                            && e.type_id == EntityTemplate::Ringo.as_raw()
                            && t.kind == Kind::Tower;
                        let multiplier = if e.kind == Kind::Hero
                            && (matches!(t.kind, Kind::Hero | Kind::Minion) || ringo_tower)
                        {
                            if double_down.is_some() {
                                1.5 + e.item_stats.crit_damage + kit_atk.crit_damage
                            } else if t.kind == Kind::Hero
                                && e_rt.is_some_and(|rt| rt.minions_foot_ready)
                            {
                                consume_minions_foot = true;
                                1.5 + e.item_stats.crit_damage + kit_atk.crit_damage
                            } else if kit_atk.crit_chance == 0. && kit_atk.crit_damage == 0. {
                                crate::items::shop::weapon_multiplier(
                                    &mut self.state.crit_rng,
                                    e.item_stats,
                                )
                            } else {
                                let mut items = e.item_stats;
                                items.crit_chance =
                                    (items.crit_chance + kit_atk.crit_chance).min(1.);
                                items.crit_damage += kit_atk.crit_damage;
                                crate::items::shop::weapon_multiplier(
                                    &mut self.state.crit_rng,
                                    items,
                                )
                            }
                        } else {
                            1.
                        };
                        let buff_mult = if rise_weapon.is_some() {
                            self.captain_multiplier(i)
                        } else if e.kind == Kind::Hero {
                            if basic_crystal {
                                self.hero_5v5_crystal_multiplier(source, t.kind)
                            } else {
                                self.hero_5v5_weapon_multiplier(source, t.kind)
                            }
                        } else {
                            1.
                        };
                        let perk_damage = crystal_basic_attack.map_or(0., |attack| {
                            let mut crystal = e.item_stats.crystal;
                            if e.type_id == EntityTemplate::Lyra.as_raw() {
                                // Mobile Bulwark raises the CP of both missiles.
                                crystal += kit_atk.crystal_flat + crystal * kit_atk.crystal_pct;
                            }
                            attack.at(self.entities.level(i), crystal)
                        });
                        let soul_multiplier = if e.type_id == EntityTemplate::Baptiste.as_raw()
                            && self.kit_mark_stacks(
                                source,
                                crate::heroes::engine::marks::BAPTISTE_EMPOWERED,
                            ) > 0
                        {
                            1.35
                        } else {
                            1.
                        };
                        let turret_ramp_mult = if e.kind == Kind::Tower
                            && target_kind == Kind::Hero
                            && self.uses_launch_turret_ramp()
                        {
                            // Compare launch times, even though damage is
                            // calculated at the start of the windup.
                            let launch = self.tick + npc_windup.unwrap_or_default();
                            let stacks = e_clock.turret_stacks_at(launch);
                            1.0 + 0.625 * f32::from(stacks)
                        } else {
                            1.0
                        };
                        let baron_quick_mult = if e.type_id == EntityTemplate::Baron.as_raw()
                            && e.stats.range >= 4.0
                        {
                            self.entities
                                .hero_kit(i)
                                .filter(|k| {
                                    k.empowered_attacks > 0
                                        && k.empowered_until > self.tick
                                        && k.counters[0] == 0
                                })
                                .map_or(1.0, |k| if k.values[0] > 0.0 { k.values[0] } else { 1.0 })
                        } else {
                            1.0
                        };
                        let raw = (eff_wp * multiplier + bonus + perk_damage + boomstick_bonus)
                            * buff_mult
                            * (1. + kit_atk.damage_amp)
                            * soul_multiplier
                            * turret_ramp_mult
                            * baron_quick_mult;
                        let dmg = if e.kind == Kind::Tower && self.is_aral_lane() {
                            crate::maps::aral::turrets::shot(
                                t,
                                t_vitals.max_hp,
                                raw,
                                eff_armor,
                                eff_shield,
                            )
                        } else if rise
                            && let Some(damage) = crate::maps::rise_lane::outer_turret_damage(e, t)
                        {
                            // Both 217-protected melee minions hit by the outer
                            // turret at 129.31 and 130.5 s take exactly half.
                            let protection = if self.inspired(j) { 0.5 } else { 1. };
                            damage * turret_ramp_mult * protection
                        } else if basic_crystal {
                            crate::items::shop::mitigated(
                                raw,
                                eff_shield,
                                e.item_stats.shield_pierce + kit_atk.shield_pierce,
                            )
                        } else {
                            self.weapon_after_armor(
                                e,
                                raw,
                                weapon_defense,
                                e.item_stats.armor_pierce + kit_atk.armor_pierce,
                            )
                        };
                        (
                            dmg,
                            double_down.is_some() || consume_minions_foot || multiplier > 1.01,
                            raw,
                        )
                    };
                    let nominal = (self.is_aral_lane()
                        && (e.type_id == EntityTemplate::Reim.as_raw()
                            || t.type_id == EntityTemplate::Rona.as_raw()
                            || perk.is_some_and(|p| p.before_shot.is_some())))
                    .then_some(nominal);
                    let haste = e_status.haste_until > self.tick;
                    let twirl = self
                        .abilities
                        .ringo_b
                        .as_ref()
                        .zip(e_status.twirl_rank.filter(|_| haste));
                    let crystal = e.kind == Kind::Crystal;
                    let bonus_crystal = if let Some((b, r)) = twirl {
                        crate::items::shop::mitigated(
                            b.damage.at(r, e.item_stats.crystal, 0.),
                            eff_shield,
                            e.item_stats.shield_pierce + kit_atk.shield_pierce,
                        )
                    } else {
                        0.
                    };
                    let bonus_crystal = bonus_crystal
                        + if e_status.empowered > 0
                            && e_status
                                .agent_crystal_until
                                .is_some_and(|until| until > self.tick)
                        {
                            crate::items::shop::mitigated(
                                e_status.empower_damage
                                    + if self.has_arcane_fire(t.id, e_status.agent_source) {
                                        e_status.agent_burn_bonus
                                    } else {
                                        0.
                                    },
                                eff_shield,
                                e.item_stats.shield_pierce + kit_atk.shield_pierce,
                            )
                        } else {
                            0.
                        };
                    let item_attack = e.kind == Kind::Hero
                        && (e.item_stats.has_attack_passives() || e_rt.is_some());
                    let impact_basic = item_attack || t_rt.is_some();
                    let ranged = e.ranged_basic_at(e.stats.range + kit_atk.attack_range);
                    let travel = if (self.is_5v5_enabled() || self.is_aral_lane())
                        && e.type_id == EntityTemplate::Varya.as_raw()
                    {
                        VARYA_BEAM_TICKS
                    } else {
                        basic_attack_travel_ticks(e_pos.dist(t_pos))
                    };
                    let launch = if ranged { launch } else { Launch::OnPlay };
                    let standard_blitz = self.uses_standard_blitz_basic_attack_phases();
                    let hero_windup = if opening_swing {
                        TICK_HZ / 10
                    } else {
                        TICK_HZ / 5
                    };
                    let deferred_alpha = standard_blitz
                        && e.type_id == EntityTemplate::Alpha.as_raw()
                        && kit_atk.lifesteal == 0.
                        && pursuit.is_none()
                        && target_kind == Kind::Hero;
                    let deferred_catherine = standard_blitz
                        && e.kind == Kind::Hero
                        && e.type_id == EntityTemplate::Catherine.as_raw();
                    // c65272bb, 397: every Jawbreaker punch reports its hit in the
                    // same packet group as its 0x0415. Only the boosted chain
                    // skips the swing windup.
                    let tony_rise_jawbreaker = rise
                        && e.kind == Kind::Hero
                        && e.type_id == EntityTemplate::Tony.as_raw()
                        && self.entities.hero_kit(i).is_some_and(|k| {
                            use crate::heroes::engine::marks;
                            let active =
                                |mark| k.marks.get(&mark).is_some_and(|m| m.until > self.tick);
                            active(marks::TONY_A_BOOST)
                                && (active(marks::TONY_A_FIRST)
                                    || active(marks::TONY_A_SECOND)
                                    || active(marks::TONY_A_THIRD))
                        });
                    let deferred_melee = deferred_catherine
                        || deferred_alpha
                        || (e.kind == Kind::Hero
                            && !ranged
                            && !tony_rise_jawbreaker
                            && !matches!(self.layout, Layout::Validation));
                    let baron_quick_volley = (e.type_id == EntityTemplate::Baron.as_raw()
                        && ranged)
                        .then(|| {
                            self.entities.hero_kit(i).and_then(|k| {
                                (k.empowered_attacks > 0
                                    && k.empowered_until > self.tick
                                    && k.counters[0] == 0)
                                    .then_some((
                                        k.empowered_attacks,
                                        if k.values[0] > 0.0 { k.values[0] } else { 1.0 },
                                    ))
                            })
                        })
                        .flatten();
                    let baron_splash = (e.type_id == EntityTemplate::Baron.as_raw()
                        && ranged
                        && (self.uses_baron_rocket_impact() || baron_quick_volley.is_some()))
                    .then_some({
                        let scale = baron_quick_volley.map_or(1.0, |(_, m)| m);
                        (e.stats.weapon + kit_atk.weapon_flat)
                            * (1.0 + kit_atk.weapon_pct)
                            * 0.9
                            * scale
                    });
                    let cadence =
                        self.attack_cadence(i, kit_atk.attack_speed, kit_atk.attack_recovery_speed);
                    let pending_shot = match launch {
                        Launch::Windup(windup) => Some((
                            windup,
                            windup.delay(
                                self,
                                i,
                                id,
                                baron_quick_volley.is_some(),
                                hero_windup,
                                cadence,
                            ),
                        )),
                        Launch::OnPlay | Launch::PrincipleArcanum => None,
                    };
                    let interval = cadence.interval;
                    let baron_volley_min_recovery = baron_quick_volley.map_or(0, |(charges, _)| {
                        u64::from(charges.saturating_sub(1))
                            * Self::BARON_QUICK_VOLLEY_SPACING_TICKS
                            + 2
                    });
                    {
                        // First-to-second play spacing differs from subsequent
                        // swings. The native chase-stop play for Catherine occurs
                        // earlier in her animation than a stationary play.
                        let recovery =
                            if standard_blitz && opening_swing && target_kind == Kind::Hero {
                                if entering_catherine_hero_range {
                                    interval + 1
                                } else if deferred_alpha
                                    || matches!(launch, Launch::Windup(w) if w.blitz_order())
                                {
                                    interval.saturating_sub(1)
                                } else {
                                    interval
                                }
                            } else {
                                interval
                            };
                        let next_attack = self.tick + recovery.max(baron_volley_min_recovery);
                        let tank_hero_swing = (standard_blitz
                            && e.type_id == EntityTemplate::TankMinion.as_raw()
                            && target_kind == Kind::Hero)
                            .then_some(super::components::TankHeroSwing {
                                target: id,
                                position: e_pos,
                                tick: self.tick,
                            });
                        let is_tower_ramp = e.kind == Kind::Tower && self.uses_launch_turret_ramp();
                        let now_tick = self.tick;
                        let clock = self.entities.combat_clock_mut(i);
                        clock.tank_hero_swing = tank_hero_swing;
                        clock.record_release(next_attack);
                        clock.opening_tank_phase = None;
                        if is_tower_ramp && npc_windup.is_none() {
                            clock.record_turret_shot(target_kind, now_tick);
                        }
                        if matches!(launch, Launch::Windup(HeroWindup::Baron)) {
                            clock.baron_followup_target = Some(id);
                        }
                    }
                    if self.hero_kit_enabled()
                        && self.entities[i].type_id == EntityTemplate::Caine.as_raw()
                    {
                        let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                        // ARAL 8033dd36 #11434..#11441: Caine spends his round when the
                        // windup releases the bullet (0x040D -> 0x0443 -> 1208/1209),
                        // while an empty clip dry-fires immediately on attack start.
                        let ok = if matches!(launch, Launch::Windup(_)) {
                            crate::heroes::kits::caine_check_basic_ammo(&mut ctx, id)
                        } else {
                            crate::heroes::kits::caine_fire_basic(&mut ctx, id)
                        };
                        if !ok {
                            self.reveal_attacker_to_team(i, self.entities[j].team);
                            continue;
                        }
                    }
                    self.spin_up_on_release(i, events);
                    let weapon = if ranged {
                        WeaponPlay::prepare(self, i, j, eff_wp * (1. + kit_atk.damage_amp), events)
                    } else {
                        WeaponPlay::Ordinary
                    };
                    let reserved_crit = weapon.reserves_grant();
                    {
                        let status = self.entities.status_mut(i);
                        if let Some(heading) = attack_heading {
                            status.motion_heading = Some(heading);
                        }
                        status.empowered = status.empowered.saturating_sub(1);
                        if double_down.is_some() && !reserved_crit {
                            status.double_down = None;
                        }
                    }
                    let projectile = ranged.then(|| self.next_hero_projectile());
                    if consume_minions_foot {
                        let pending = self.is_aral_lane().then_some((id, projectile));
                        if let Some(rt) = self.entities.item_runtime_mut(i) {
                            rt.minions_foot_ready = false;
                            rt.minions_foot_pending = pending;
                        }
                    }
                    // The 0415 selector belongs to the windup. Do not wait for
                    // a deferred melee hit to consume the empowerment.
                    let punt = self.entities[i].type_id == EntityTemplate::Glaive.as_raw()
                        && self.entities.hero_kit(i).is_some_and(|k| {
                            k.empowered_attacks > 0
                                && k.empowered_until > self.tick
                                && k.empowered_knockback > 0.
                        });
                    if punt {
                        events.push(
                            crate::HeroAbilityEvent::GlaivePunt { source, target: id }.into(),
                        );
                    }
                    events.push(
                        CombatEvent::Attack {
                            projectile,
                            source,
                            target: id,
                        }
                        .into(),
                    );
                    if let Some((charges, shot_mult)) = baron_quick_volley {
                        let remaining = charges.saturating_sub(1);
                        let now_tick = self.tick;
                        let extended_until = now_tick
                            + u64::from(remaining) * Self::BARON_QUICK_VOLLEY_SPACING_TICKS
                            + 6;
                        if let Some(kit) = self.entities.hero_kit_mut(i) {
                            kit.empowered_attacks = remaining;
                            if remaining > 0 {
                                kit.counters[0] = u32::from(remaining);
                                kit.counters[1] = id;
                                kit.timers[0] = now_tick + Self::BARON_QUICK_VOLLEY_SPACING_TICKS;
                                kit.values[0] = shot_mult;
                                kit.empowered_until = kit.empowered_until.max(extended_until);
                            } else {
                                kit.counters[0] = 0;
                                kit.counters[1] = 0;
                                kit.timers[0] = 0;
                                kit.values[0] = 0.0;
                                kit.empowered_until = 0;
                                kit.buffs.retain(|b| {
                                    b.represented_by != Some(crate::SimBuffKind::BaronJumpJetsHaste)
                                });
                            }
                        }
                        if remaining > 0 {
                            let rem_ticks = self
                                .entities
                                .hero_kit(i)
                                .map_or(0, |k| k.empowered_until.saturating_sub(now_tick));
                            self.emit_sim_buff_applied(
                                crate::ActiveSimBuff {
                                    instance: sim_buff_instance(
                                        source,
                                        crate::SimBuffKind::BaronJumpJetsHaste,
                                    ),
                                    target: source,
                                    source,
                                    kind: crate::SimBuffKind::BaronJumpJetsHaste,
                                    remaining_seconds: rem_ticks as f32 / TICK_HZ as f32,
                                    stacks: u32::from(remaining),
                                },
                                events,
                            );
                        } else {
                            self.emit_sim_buff_removed(
                                source,
                                crate::SimBuffKind::BaronJumpJetsHaste,
                                false,
                                events,
                            );
                        }
                    }
                    if boomstick {
                        events.push(HeroAbilityEvent::GwenBoomstick { source, target: id }.into());
                    }
                    let payload = if let Some(shot) = projectile {
                        weapon.publish(self, i, shot, was_crit, bonus_crystal, events)
                    } else {
                        Payload::Single
                    };
                    let ylva_charge = payload.charge();
                    let target_team = self.entities[j].team;
                    self.reveal_attacker_to_team(i, target_team);
                    if let Some(instance) = double_down
                        && !reserved_crit
                    {
                        events.push(
                            HeroAbilityEvent::DoubleDown {
                                source,
                                instance,
                                attack_target: Some(id),
                            }
                            .into(),
                        );
                    }
                    if crystal {
                        let tick = self.tick;
                        self.entities.status_mut(j).slow_from_crystal(source, tick);
                    }
                    if let Some(delay) = npc_windup {
                        self.entities.spawn_spell(
                            SpellEffect::npc_windup(
                                self.tick + delay,
                                source,
                                team,
                                id,
                                damage,
                                (matches!(
                                    standard_lane_attacker,
                                    Some(EntityTemplate::LeadMinion | EntityTemplate::RangedMinion)
                                ) && committed_lane_attack)
                                    .then_some(base_wp),
                            )
                            .with_attack_damage(false, nominal),
                        );
                    } else if matches!(launch, Launch::PrincipleArcanum) {
                        let attack =
                            SpellEffect::basic_impact(self.tick, source, team, id, damage, school)
                                .with_attack_damage(was_crit, nominal)
                                .with_kit_basic_hit();
                        self.start_lyra_attack(
                            i,
                            attack,
                            projectile.expect("ranged attack"),
                            bonus_crystal,
                            events,
                        );
                    } else if let Some((windup, delay)) = pending_shot {
                        let (windup, delay) = payload.load(windup, delay);
                        let impact = if impact_basic {
                            SpellEffect::basic_impact
                        } else {
                            SpellEffect::impact
                        };
                        let shot = impact(self.tick + delay, source, team, id, damage, school)
                            .with_attack_damage(was_crit, nominal)
                            .with_kit_basic_hit()
                            .with_baron_splash(baron_splash)
                            .defer_hero_projectile(
                                projectile.expect("ranged attack"),
                                self.tick,
                                windup,
                                if ylva_charge.is_some() {
                                    0.
                                } else {
                                    bonus_crystal
                                },
                            );
                        shot.start_hero_windup(self, i, events);
                    } else if deferred_melee {
                        // Melee basic attacks use a real attack-speed-scaled swing
                        // windup before landing impact damage (aligned with stock
                        // ~180-300ms swing timing) and can be cancelled mid-swing.
                        let windup = if punt {
                            TICK_HZ / 10
                        } else if deferred_alpha {
                            hero_windup
                        } else if deferred_catherine {
                            TICK_HZ / 5
                        } else {
                            interval
                                .div_ceil(5)
                                .clamp(3, 6)
                                .min(interval.saturating_sub(1).max(1))
                        };
                        events.push(
                            CombatEvent::AttackSwingStarted {
                                source,
                                target: id,
                                windup_ticks: windup,
                            }
                            .into(),
                        );
                        SpellEffect::impact(self.tick + windup, source, team, id, damage, school)
                            .with_attack_damage(was_crit, nominal)
                            .with_kit_basic_hit()
                            .start_melee_swing(
                                self,
                                i,
                                impact_basic,
                                bonus_crystal,
                                kit_atk.lifesteal,
                            );
                    } else if ranged {
                        let impact = if impact_basic {
                            SpellEffect::basic_impact
                        } else {
                            SpellEffect::impact
                        };
                        let basic =
                            impact(self.tick + travel.max(1), source, team, id, damage, school)
                                .with_attack_damage(was_crit, nominal)
                                .with_kit_basic_hit()
                                .launched(projectile.expect("ranged attack"), id)
                                .with_basic_projectile_release(self.tick)
                                .with_baron_splash(baron_splash);
                        self.entities.spawn_spell(match ylva_charge {
                            Some(charge) => basic.with_ylva_charge(e_pos, charge),
                            None => basic,
                        });
                    } else {
                        let mut timing = crate::ecs::progression::AttackDamage {
                            nominal,
                            ..(school, was_crit).into()
                        };
                        // Without the 5v5 rules the kit perk deals the bonus itself.
                        if tony_rise_jawbreaker
                            && self.is_5v5_enabled()
                            && school == DamageSchool::Weapon
                            && let Some((bonus, effect)) = crate::heroes::kits::tony_rise_punch(
                                &crate::heroes::engine::HeroKitContext::new(self, events, i),
                                j,
                            )
                        {
                            damage += bonus;
                            timing.effect = effect;
                        }
                        if impact_basic {
                            self.basic_hit_with_critical(source, team, j, damage, timing, events);
                        } else {
                            self.hurt_basic_with_critical(source, team, j, damage, timing, events);
                        }
                        if self.entities[i].kind == Kind::Hero {
                            self.on_5v5_basic_hit(source, j);
                        }
                    }
                    if let Some(p) = pursuit {
                        self.pursuit_impact(i, j, p, events);
                    }
                    if !deferred_melee
                        && kit_atk.lifesteal > 0.
                        && damage > 0.
                        && matches!(target_kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                    {
                        let mut vitals = self.entities.vitals(i);
                        if vitals.hp > 0. {
                            let healed =
                                (damage * kit_atk.lifesteal).min(vitals.max_hp - vitals.hp);
                            if healed > 0. {
                                vitals.hp += healed;
                                self.entities.set_vitals_accounted(
                                    i,
                                    vitals,
                                    crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                                );
                                events.push(
                                    CombatEvent::Heal {
                                        source,
                                        target: source,
                                        amount: healed,
                                        hp: vitals.hp,
                                        kind: crate::HealKind::Lifesteal,
                                    }
                                    .into(),
                                );
                            }
                        }
                    }
                    if bonus_crystal > 0.
                        && ylva_charge.is_none()
                        && matches!(launch, Launch::OnPlay)
                        && !deferred_melee
                    {
                        if ranged {
                            let fx = if impact_basic {
                                SpellEffect::item_impact
                            } else {
                                SpellEffect::impact
                            };
                            self.entities.spawn_spell(
                                fx(
                                    self.tick + travel,
                                    source,
                                    team,
                                    id,
                                    bonus_crystal,
                                    DamageSchool::Crystal,
                                )
                                .bonus_payload(projectile.expect("ranged attack"), id),
                            );
                        } else {
                            self.hurt_item(
                                source,
                                team,
                                j,
                                bonus_crystal,
                                DamageSchool::Crystal,
                                events,
                            );
                        }
                    }
                    let deferred_basic_hit = deferred_melee || ranged;
                    self.kit_on_basic_attack_started(i, id);
                    if !deferred_basic_hit {
                        self.kit_on_basic_attack(i, j, damage, was_crit, events);
                    }
                    if self.winner.is_some() {
                        break;
                    }
                }
            }
        }
        if steering_active {
            self.entities.end_steering_step();
        }
        // Energy follows same-tick cast debits unless a level already
        // settled the old pools. Before income starts this also pays HP.
        if self.is_5v5_enabled()
            && self.state.tick.is_multiple_of(super::score::PULSE_TICKS)
            && self.winner.is_none()
        {
            let hero_count = self
                .entities
                .iter()
                .take_while(|e| e.kind == Kind::Hero)
                .count();
            for i in (0..hero_count).rev() {
                self.apply_5v5_regen_pulse(i, events);
            }
        }
        // A swing or a Vanguard hit can change B's deadline in this very
        // turn. Sample after all actors, including while Ardan is dead.
        if self.hero_kit_enabled() && (self.is_aral_lane() || self.is_5v5_enabled()) {
            for i in 0..self.entities.len() {
                if self.entities[i].kind == Kind::Hero && self.uses_blood_for_blood_meter(i) {
                    self.advance_blood_for_blood(i, events);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, LifecycleEvent, SimBuffKind};

    use super::*;

    #[test]
    fn control_buffs_distinguish_cleanse_from_natural_expiry() {
        for cleansed in [true, false] {
            let mut world = World::new(1, 0);
            let actor = world.entities[0].id;
            let tick = world.tick;
            let status = world.entities.status_mut(0);
            status.root.apply(2, tick + 3, tick);
            status.stun.apply(2, tick + 3, tick);
            status.silence.apply(2, tick + 3, tick);
            status.slow_from(2, 0.5, tick + 3, tick);
            world.step();
            if cleansed {
                let status = world.entities.status_mut(0);
                status.cleanse_controls();
            } else {
                world.step();
            }
            let removed = world.step();
            for kind in [
                SimBuffKind::Root,
                SimBuffKind::Slow,
                SimBuffKind::Stun,
                SimBuffKind::Silence,
            ] {
                let instance = sim_buff_instance(actor, kind);
                assert!(
                    removed.iter().any(|event| matches!(event,
                        Event::Combat(CombatEvent::BuffRemoved { target, instance: id, timed_out })
                            if *target == actor && *id == instance && *timed_out != cleansed
                    )),
                    "{kind:?} cleansed={cleansed}, {removed:?}"
                );
            }
        }
    }

    #[test]
    fn timed_buff_refresh_preserves_instance_and_extends_expiry() {
        let mut world = World::new(1, 0);
        let actor = world.entities[0].id;
        let instance = sim_buff_instance(actor, SimBuffKind::Stun);
        let original_expiry = world.tick + TICK_HZ + 1;
        world
            .entities
            .status_mut(0)
            .stun
            .set_unattributed(original_expiry);
        let applied = world.step();
        assert!(applied.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.target == actor && buff.instance == instance && buff.remaining_seconds == 1.0
        )));

        let refreshed_expiry = original_expiry + TICK_HZ;
        world
            .entities
            .status_mut(0)
            .stun
            .set_unattributed(refreshed_expiry);
        let refreshed = world.step();
        assert!(refreshed.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::BuffUpdated { target, instance: id, remaining_seconds: Some(seconds), stacks: None })
                if *target == actor && *id == instance
                    && *seconds == (refreshed_expiry - world.tick) as f32 / TICK_HZ as f32
        )));

        let removed = |event: &Event| {
            matches!(event, Event::Combat(CombatEvent::BuffRemoved { target, instance: id, .. })
                if *target == actor && *id == instance)
        };
        for _ in (world.tick + 1)..refreshed_expiry {
            assert!(!world.step().iter().any(removed));
        }
        assert!(world.step().iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::BuffRemoved { target, instance: id, timed_out: true })
                if *target == actor && *id == instance
        )));
        assert!(!world.step().iter().any(removed));
    }

    #[test]
    fn visibility_matches_radial_check_at_the_sight_boundary_and_during_play() {
        fn baseline(
            world: &World,
            team: u8,
            entity_id: u32,
            entity_team: u8,
            entity_pos: Position,
            entity_hp: f32,
            target_radius: f32,
        ) -> bool {
            let attack_revealed = world.index(entity_id).is_some_and(|idx| {
                team < 2
                    && world.entities.status(idx).attack_reveal_until[usize::from(team)]
                        > world.tick
            });
            entity_team == team
                || (entity_hp > 0.
                    && (attack_revealed
                        || world.entities.iter().enumerate().any(|(ai, ally)| {
                            let ally_pos = world.entities.position(ai);
                            let ally_hp = world.entities.hp(ai);
                            let reach = SIGHT + basic_attack_collision_radius(ally) + target_radius;
                            ally.team == team
                                && ally_hp > 0.
                                && ally_pos.dist(entity_pos) <= reach
                                && world.layout.clear(ally_pos, entity_pos)
                        })))
        }
        let mut world = World::new(1, 0);
        for _ in 0..2000 {
            world.step();
            if world.tick.is_multiple_of(50) {
                for (idx, entity) in world.entities.iter().enumerate() {
                    let pos = world.entities.position(idx);
                    let hp = world.entities.hp(idx);
                    let radius = basic_attack_collision_radius(entity);
                    for team in 0..2 {
                        assert_eq!(
                            world.visible_index(team, idx),
                            baseline(&world, team, entity.id, entity.team, pos, hp, radius)
                        );
                    }
                }
            }
        }
        let mut world = World::new(1, 0);
        world.entities.truncate(1);
        world.entities.set_position(0, Position { x: 0., y: 0. });
        let team = world.entities[0].team;
        let enemy_id = world.entities[0].id;
        let enemy_team = 1 - team;
        let enemy = ActorIdentity {
            team: enemy_team,
            ..ActorIdentity::from_entity(&world.entities[0])
        };
        let enemy_hp = world.entities.hp(0);
        let reach = SIGHT + basic_attack_collision_radius(&world.entities[0]);
        for x in [
            0.,
            reach.next_down(),
            reach,
            reach.next_up(),
            -reach,
            -reach.next_up(),
            f32::MAX,
            f32::NAN,
        ] {
            for y in [0., 0.001, reach, reach.next_up()] {
                let pos = Position { x, y };
                assert_eq!(
                    world.visible_raw(team, enemy, pos, enemy_hp, None),
                    baseline(&world, team, enemy_id, enemy_team, pos, enemy_hp, 0.0)
                );
            }
        }
    }

    #[test]
    fn only_the_hero_return_tick_emits_a_respawn_with_the_home_position() {
        let mut world = World::new(0, 1);
        world.entities.set_hp(0, 0.);
        world.entities.set_respawn(0, 2);
        world.entities.set_position(0, Position { x: 30., y: 4. });
        assert!(
            !world
                .step()
                .iter()
                .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { .. })))
        );
        let events = world.step();
        let index = events
            .iter()
            .position(|e| *e == Event::Lifecycle(LifecycleEvent::Spawn { id: 1 }))
            .unwrap();
        assert_eq!(
            events[index + 1],
            Event::Lifecycle(LifecycleEvent::Respawn {
                id: 1,
                position: base(0)
            })
        );
        assert_eq!(world.entities.hp(0), world.entities.max_hp(0));
        assert!(
            !world
                .step()
                .iter()
                .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { .. })))
        );
    }

    #[test]
    fn difficulty_changes_only_hero_bot_decision_interval() {
        use halcyon_data::BotDifficulty::*;
        for (difficulty, first_decision) in [
            (None, 3),
            (Some(VeryEasy), 14),
            (Some(Easy), 8),
            (Some(Medium), 3),
            (Some(Hard), 1),
            (Some(VeryHard), 2),
        ] {
            let mut world = World::new(0, 1);
            let mut replay = World::new(0, 1);
            world.set_bot_difficulty(difficulty);
            replay.set_bot_difficulty(difficulty);
            // The first bot has entity id 2 and decides on its fixed, phased tick.
            let initial = world.entities.position(1);
            for tick in 1..=first_decision {
                assert_eq!(world.step(), replay.step());
                assert_eq!(world.state_digest(), replay.state_digest());
                let moved = world.entities.position(1).dist(initial) > 0.;
                assert_eq!(moved, tick == first_decision);
                assert_eq!(world.entities.order(0), Command::Stop);
                let structure = &world.entities[10];
                assert_eq!(world.decision_interval(structure), 5);
            }
        }
    }

    #[test]
    fn human_commands_validate_authority_and_fog() {
        let mut w = World::new(3, 1);
        assert!(w.command(1, Command::Attack(2)).is_err());
        // Sprint 10 unifies human and virtual-player bot hero seats under `World::command`,
        // while non-hero entities and unknown IDs remain rejected.
        assert!(w.command(2, Command::Stop).is_ok());
        assert!(w.command(999, Command::Stop).is_err());
        assert!(
            w.command(1, Command::MoveTo(Position { x: f32::NAN, y: 0. }))
                .is_err()
        );
        w.command(1, Command::MoveTo(Position { x: 6., y: 0. }))
            .unwrap();
        w.step();
        assert!(w.entities.position(0).x > 0.);
    }

    #[test]
    fn native_basic_attack_reaches_the_target_collision_edge() {
        let mut world = World::new(3, 10);
        world.use_solo_mid_lane().unwrap();
        world.entities[0].stats.range = 2.;
        let origin = Position { x: 0., y: 0. };
        world.entities.set_position(0, origin);
        world.entities.set_position(1, Position { x: 2.22, y: 0. });

        world.command(1, Command::Attack(2)).unwrap();
        let events = world.step();

        assert_eq!(world.entities.position(0), origin);
        // Sprint 10 emits `CombatEvent::Attack` immediately when in range on SoloMid
        // instead of stalling 3 ticks in silent `winding`.
        assert!(events.iter().any(|ev| matches!(
            ev,
            Event::Combat(CombatEvent::Attack {
                source: 1,
                target: 2,
                ..
            })
        )));
    }

    #[test]
    fn gwen_boomstick_charges_while_idle_and_deals_one_projectile_impact() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Gwen", data).unwrap();
        world.select_hero(1, "Ringo", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..25 * TICK_HZ {
            world.step();
        }
        world.entities.set_position(0, Position { x: -3., y: 4.5 });
        world.entities.set_position(1, Position { x: 2., y: 4.5 });
        world.step();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        assert_eq!(world.entities.level(0), 9);
        let observe = |world: &mut World, tick_count| {
            let mut releases = Vec::new();
            let mut empowered = Vec::new();
            let mut damage = Vec::new();
            let mut launches = Vec::new();
            for _ in 0..tick_count {
                for event in world.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack {
                            source: s,
                            target: t,
                            ..
                        }) if (s, t) == (source, target) => {
                            releases.push(world.tick);
                        }
                        Event::HeroAbility(HeroAbilityEvent::GwenBoomstick {
                            source: s,
                            target: t,
                        }) if (s, t) == (source, target) => {
                            empowered.push(world.tick);
                        }
                        Event::Combat(CombatEvent::GwenProjectile {
                            source: s,
                            target: t,
                            charged,
                            perk_recharge_seconds,
                            ..
                        }) if (s, t) == (source, target) => {
                            // The independent level-nine, unequipped capture encodes
                            // 1.1074s. The charge starts on this muzzle update.
                            assert!((perk_recharge_seconds.unwrap() - 1.10742).abs() < 0.0005);
                            assert_eq!(
                                world.entities.hero_kit(0).unwrap().timers[0],
                                world.tick + 23
                            );
                            launches.push((world.tick, charged));
                        }
                        Event::Combat(CombatEvent::Damage {
                            source: s,
                            target: t,
                            amount,
                            ..
                        }) if (s, t) == (source, target) => {
                            damage.push((world.tick, amount));
                        }
                        _ => {}
                    }
                }
            }
            (releases, empowered, launches, damage)
        };
        world.command(source, Command::Attack(target)).unwrap();
        let (releases, empowered, launches, damage) = observe(&mut world, 3 * TICK_HZ);
        assert!(releases.len() >= 3);
        assert_eq!(empowered, [releases[0]]);
        assert_eq!(launches[0], (releases[0] + 2, true));
        assert_eq!(launches[1], (releases[1] + 4, false));
        assert_eq!(damage[0].0, launches[0].0 + 4);
        assert_eq!(damage[1].0, launches[1].0 + 4);
        assert!(damage[0].0 > releases[0] && damage[0].0 < releases[1]);
        assert!(damage[1].0 > releases[1] && damage[1].0 < releases[2]);
        // Native public Blitz V5, Gwen vs. Ringo, initial level 9 and no items.
        assert!((damage[0].1 - 111.67022).abs() < 0.001);
        assert!((damage[1].1 - 71.38962).abs() < 0.001);

        world.command(source, Command::Stop).unwrap();
        let (released_idle, _, _, _) = observe(&mut world, 2 * TICK_HZ);
        assert!(released_idle.is_empty());
        world.command(source, Command::Attack(target)).unwrap();
        let (releases, empowered, launches, damage) = observe(&mut world, TICK_HZ / 2);
        assert_eq!(empowered, releases);
        assert_eq!(releases.len(), 1);
        assert_eq!(launches, [(releases[0] + 2, true)]);
        assert_eq!(damage.len(), 1);
        assert!((damage[0].1 - 111.67022).abs() < 0.001);
    }

    #[test]
    fn standard_blitz_passively_regenerates_hero_health_once_each_second() {
        let data = halcyon_data::GameData::builtin();
        for standard in [true, false] {
            let mut world = World::from_data(3, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.select_hero(0, "Catherine", data).unwrap();
            let variant = if standard {
                crate::map_blitz::BlitzVariant::Standard
            } else {
                crate::map_blitz::BlitzVariant::Revamp
            };
            world.use_blitz_variant(variant).unwrap();
            world.install_map_data(data).unwrap();
            world.entities.set_position(0, Position { x: 0., y: 0. });
            world.entities.mut_view(0).set_hp(1000.);
            let id = world.entities[0].id;
            let mut gains = Vec::new();
            for _ in 0..2 * TICK_HZ {
                for event in world.step() {
                    if let Event::Progression(ProgressionEvent::HealthRegenerated {
                        id: actor,
                        delta,
                    }) = event
                        && actor == id
                    {
                        gains.push((world.tick, delta));
                    }
                }
            }
            if standard {
                assert_eq!(gains.len(), 2);
                assert_eq!(gains[0].0, TICK_HZ);
                assert_eq!(gains[1].0, 2 * TICK_HZ);
                for (_, gain) in gains {
                    assert!((gain - 27.31).abs() < 0.002, "{gain}");
                }
            } else {
                assert!(gains.is_empty());
                assert!(world.entities.vitals(0).hp > 1000.);
            }
        }
    }

    #[test]
    fn standard_blitz_restores_energy_once_each_second_after_a_late_spend() {
        let data = halcyon_data::GameData::builtin();
        for standard in [true, false] {
            let mut world = World::from_data(3, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.select_hero(0, "Catherine", data).unwrap();
            let variant = if standard {
                crate::map_blitz::BlitzVariant::Standard
            } else {
                crate::map_blitz::BlitzVariant::Revamp
            };
            world.use_blitz_variant(variant).unwrap();
            world.install_map_data(data).unwrap();
            world.enable_builtin_hero_kits();
            world.entities.set_position(0, Position { x: 0., y: 0. });
            world.entities.mut_view(0).set_energy(50.);
            let id = world.entities[0].id;
            let mut restored = Vec::new();
            let mut step = |world: &mut World| {
                for event in world.step() {
                    if let Event::Progression(ProgressionEvent::EnergyRestored {
                        id: actor,
                        amount,
                        energy,
                    }) = event
                        && actor == id
                    {
                        restored.push((world.tick, amount, energy));
                    }
                }
            };
            for _ in 1..TICK_HZ {
                step(&mut world);
                if standard {
                    assert_eq!(world.entities.vitals(0).energy, 50.);
                }
            }
            if !standard {
                assert!(world.entities.vitals(0).energy > 50.);
                continue;
            }
            // A cast in the last tick of the second still leaves a full pulse.
            world.entities.mut_view(0).set_energy(20.);
            step(&mut world);
            let first = world.entities.vitals(0).energy;
            for _ in 0..TICK_HZ {
                step(&mut world);
            }
            let second = world.entities.vitals(0).energy;
            assert_eq!(restored.len(), 2, "{restored:?}");
            assert_eq!((restored[0].0, restored[1].0), (TICK_HZ, 2 * TICK_HZ));
            assert_eq!((restored[0].2, restored[1].2), (first, second));
            assert!(first > 20.);
            assert!((restored[0].1 - (first - 20.)).abs() < 0.001);
            assert!((restored[1].1 - (second - first)).abs() < 0.001);
            assert!((restored[0].1 - restored[1].1).abs() < 0.001);
        }
    }

    #[test]
    fn rise_reports_only_the_health_restored_within_the_second() {
        let data = halcyon_data::GameData::builtin();
        // Damage in the last tick, then a bar that fills before the report.
        for (injured_at, missing, fills) in [(TICK_HZ - 1, 100., false), (0, 0.5, true)] {
            let mut world = World::new(42, 10);
            world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
            for seat in 0..10 {
                world.select_hero(seat, "Ringo", data).unwrap();
            }
            world.use_sovereigns_rise_5v5(Some(data)).unwrap();
            world.enable_builtin_hero_kits();
            world.entities.set_position(0, Position { x: 0., y: 0. });
            let id = world.entities[0].id;
            let max = world.entities.vitals(0).max_hp;
            world.entities.mut_view(0).set_hp(max);
            let mut reports = Vec::new();
            for tick in 0..TICK_HZ {
                if tick == injured_at {
                    world.entities.mut_view(0).set_hp(max - missing);
                }
                for event in world.step() {
                    if let Event::Progression(ProgressionEvent::HealthRegenerated {
                        id: actor,
                        delta,
                    }) = event
                        && actor == id
                    {
                        reports.push((world.tick, delta));
                    }
                }
            }
            let hp = world.entities.vitals(0).hp;
            assert_eq!(hp == max, fills);
            assert_eq!(reports.len(), 1, "{reports:?}");
            assert_eq!(reports[0].0, TICK_HZ);
            let restored = hp - (max - missing);
            if fills {
                assert!((restored - missing).abs() < 0.001, "{restored}");
            } else {
                let expected = world.entities[0].stats.physiology.unwrap().hp_regen;
                assert!((restored - expected).abs() < 0.001, "{restored}");
            }
            assert!((reports[0].1 - restored).abs() < 0.001, "{reports:?}");
        }
    }

    #[test]
    fn standard_blitz_tank_swing_deals_direct_damage_ten_ticks_after_playback() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        world.tick = 34 * TICK_HZ;
        let victim = world.entities[0].id;
        world.entities.set_position(0, Position { x: -3., y: 4.5 });
        let tank = world.blitz_state().unwrap().units.rows[2];
        world.spawn_lane_minion(1, tank, Position { x: -3.5, y: 4.5 }, &mut Vec::new());
        let index = world.entities.len() - 1;
        let source = world.entities[index].id;
        world.order(index, Command::Attack(victim)).unwrap();
        let mut release = None;
        let mut hits = Vec::new();
        for _ in 0..TICK_HZ {
            for event in world.step() {
                match event {
                    Event::Combat(CombatEvent::Attack {
                        source: actor,
                        target,
                        ..
                    }) if (actor, target) == (source, victim) => {
                        release = Some(world.tick);
                    }
                    Event::Combat(CombatEvent::NpcProjectile { source: actor, .. })
                        if actor == source =>
                    {
                        panic!("tank swing must not create a projectile");
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: actor,
                        target,
                        amount,
                        ..
                    }) if (actor, target) == (source, victim) => {
                        hits.push((world.tick, amount));
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0 - release.unwrap(), TICK_HZ / 2);
        assert!((hits[0].1 - 14.3405).abs() < 0.001);
    }

    #[test]
    fn standard_blitz_hero_basic_impacts_follow_opening_and_repeat_phases() {
        let data = halcyon_data::GameData::builtin();
        for (hero, target_hero, distance, windups, flight) in [
            ("Catherine", "Baron", 2., [4, 4], 0),
            ("Alpha", "Kestrel", 2., [2, 4], 0),
            ("Kestrel", "Alpha", 3., [2, 4], 2),
            ("Ringo", "Gwen", 5., [2, 4], 4),
        ] {
            let mut world = World::from_data(3, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.enable_builtin_hero_kits();
            world.select_hero(0, hero, data).unwrap();
            world.select_hero(1, target_hero, data).unwrap();
            world.use_blitz().unwrap();
            world.install_map_data(data).unwrap();
            for _ in 0..25 * TICK_HZ {
                world.step();
            }
            world.entities.set_position(0, Position { x: -3., y: 4.5 });
            world.entities.set_position(
                1,
                Position {
                    x: -3. + distance,
                    y: 4.5,
                },
            );
            world.step();
            let pair = (world.entities[0].id, world.entities[1].id);
            world.command(pair.0, Command::Attack(pair.1)).unwrap();
            let mut releases = Vec::new();
            let mut shots = Vec::new();
            let mut hits = Vec::new();
            for _ in 0..3 * TICK_HZ {
                for event in world.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack { source, target, .. })
                            if (source, target) == pair =>
                        {
                            releases.push(world.tick);
                        }
                        Event::Combat(
                            CombatEvent::RingoProjectile {
                                source,
                                target,
                                release_tick,
                                ..
                            }
                            | CombatEvent::KestrelProjectile {
                                source,
                                target,
                                release_tick,
                                ..
                            },
                        ) if (source, target) == pair => {
                            shots.push((release_tick, world.tick));
                        }
                        Event::Combat(CombatEvent::Damage { source, target, .. })
                            if (source, target) == pair =>
                        {
                            hits.push(world.tick);
                        }
                        _ => {}
                    }
                }
            }
            assert!(releases.len() >= 3 && hits.len() >= 3);
            for (ordinal, (&release, &hit)) in releases.iter().zip(&hits).enumerate().take(3) {
                let windup = windups[usize::from(ordinal > 0)];
                assert_eq!(hit - release, windup + flight, "{hero}");
                if flight > 0 {
                    assert_eq!(shots[ordinal], (release, release + windup));
                }
            }
            if flight == 0 {
                assert!(shots.is_empty());
            }
        }
    }

    #[test]
    fn standard_blitz_catherine_plays_the_first_melee_on_stopping_an_attack_chase() {
        let data = halcyon_data::GameData::builtin();
        for starting_x in [-1., 0.] {
            let mut world = World::from_data(3, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.enable_builtin_hero_kits();
            world.select_hero(0, "Catherine", data).unwrap();
            world.select_hero(1, "Baron", data).unwrap();
            world.use_blitz().unwrap();
            world.install_map_data(data).unwrap();
            for _ in 0..25 * TICK_HZ {
                world.step();
            }
            world.entities.set_position(
                0,
                Position {
                    x: starting_x,
                    y: 8.,
                },
            );
            world.entities.set_position(1, Position { x: 2., y: 8. });
            let source = world.entities[0].id;
            let target = world.entities[1].id;
            world.command(source, Command::Attack(target)).unwrap();
            let sent = world.tick;
            // The opening swing is immediate after the chase stop. Repeated swings
            // retain the three-tick pre-animation phase.
            let interval = world.basic_attack_interval(0, 0.);
            let mut moved = None;
            let mut releases = Vec::new();
            let mut damage = Vec::new();
            for _ in 0..3 * TICK_HZ {
                let before = world.entities.position(0);
                let events = world.step();
                if world.entities.position(0) != before && releases.is_empty() {
                    moved = Some(world.tick);
                }
                for event in events {
                    match event {
                        Event::Combat(CombatEvent::Attack {
                            source: a,
                            target: b,
                            ..
                        }) if (a, b) == (source, target) => releases.push(world.tick),
                        Event::Combat(CombatEvent::Damage {
                            source: a,
                            target: b,
                            ..
                        }) if (a, b) == (source, target) => damage.push(world.tick),
                        _ => {}
                    }
                }
            }
            if starting_x < 0. {
                assert_eq!(releases[0], moved.expect("Catherine must chase") + 1);
            } else {
                assert!(moved.is_none());
                assert_eq!(releases[0] - sent, 1);
            }
            assert_eq!(
                releases[1] - releases[0],
                interval + BASIC_ATTACK_WINDUP_TICKS + u64::from(moved.is_some())
            );
            assert_eq!(damage[0] - releases[0], 4);
        }
    }

    #[test]
    fn standard_blitz_opposing_marchers_acquire_each_other_on_the_same_scan() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world
            .use_blitz_variant(crate::map_blitz::BlitzVariant::Standard)
            .unwrap();
        world.install_map_data(data).unwrap();
        world.tick = 35 * TICK_HZ;
        let tank = world.blitz_state().unwrap().units.rows[0];
        let blue = world.entities.len();
        world.spawn_lane_minion(0, tank, Position { x: -2.5, y: 4.5 }, &mut Vec::new());
        world.spawn_lane_minion(1, tank, Position { x: 2.5, y: 4.5 }, &mut Vec::new());
        let red = blue + 1;
        for _ in 1..3 * TICK_HZ / 10 {
            world.step();
            for actor in [blue, red] {
                assert!(matches!(world.entities.order(actor), Command::MoveTo(_)));
            }
        }
        world.step();
        for (actor, target) in [(blue, red), (red, blue)] {
            assert_eq!(
                world.entities.order(actor),
                Command::Attack(world.entities[target].id)
            );
            assert!(
                world
                    .entities
                    .combat_clock(actor)
                    .lane_march_start
                    .is_none()
            );
        }
    }

    #[test]
    fn standard_blitz_lane_minions_keep_their_own_repeated_release_cadence() {
        use crate::map_blitz::BlitzVariant;

        let data = halcyon_data::GameData::builtin();
        for variant in [BlitzVariant::Standard, BlitzVariant::Revamp] {
            for (row, native_period) in [(0, 27), (1, 32), (2, 26)] {
                let mut world = World::from_data(3, 6, data).unwrap();
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                world.use_blitz_variant(variant).unwrap();
                world.install_map_data(data).unwrap();
                world.tick = 35 * TICK_HZ;
                let source = world.blitz_state().unwrap().units.rows[row];
                let target = world.blitz_state().unwrap().units.rows[1];
                world.spawn_lane_minion(0, source, Position { x: -3.5, y: 4.5 }, &mut Vec::new());
                world.spawn_lane_minion(1, target, Position { x: -3., y: 4.5 }, &mut Vec::new());
                let index = world.entities.len() - 2;
                let source = world.entities[index].id;
                let target = world.entities[index + 1].id;
                world.order(index, Command::Attack(target)).unwrap();
                let mut releases = Vec::new();
                for _ in 0..7 * TICK_HZ {
                    if world.step().iter().any(|event| {
                        matches!(event, Event::Combat(CombatEvent::Attack { source: s, target: t, .. })
                                  if (*s, *t) == (source, target))
                    }) {
                        releases.push(world.tick);
                    }
                    if releases.len() == 4 {
                        break;
                    }
                }
                let period = if variant == BlitzVariant::Standard {
                    native_period
                } else {
                    TICK_HZ
                };
                assert_eq!(releases.len(), 4, "{variant:?} row {row}");
                assert!(
                    releases.windows(2).all(|pair| pair[1] - pair[0] == period),
                    "{variant:?} row {row}: {releases:?}"
                );
                let boosted = world.basic_attack_interval(index, 1.);
                assert_eq!(boosted, (period - BASIC_ATTACK_WINDUP_TICKS).div_ceil(2));
            }
        }
    }

    #[test]
    fn standard_blitz_lane_minions_use_peer_damage_and_frontline_defense() {
        let data = halcyon_data::GameData::builtin();
        for (second, source_row, target_row, expected) in [
            (35, 1, 2, 47.7778),
            (35, 0, 2, 35.8333),
            (35, 2, 0, 26.),
            (35, 2, 1, 14.4444),
            (125, 1, 2, 54.4444),
            (125, 0, 0, 73.5),
            (245, 0, 1, 45.8333),
            (245, 1, 2, 61.1111),
        ] {
            let mut world = World::from_data(3, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.use_blitz().unwrap();
            world.install_map_data(data).unwrap();
            world.tick = second * TICK_HZ;
            let source_stats = world.blitz_state().unwrap().units.rows[source_row];
            let target_stats = world.blitz_state().unwrap().units.rows[target_row];
            world.spawn_lane_minion(
                0,
                source_stats,
                Position { x: -3.5, y: 4.5 },
                &mut Vec::new(),
            );
            world.spawn_lane_minion(
                1,
                target_stats,
                Position { x: -3., y: 4.5 },
                &mut Vec::new(),
            );
            let source = world.entities.len() - 2;
            let source_id = world.entities[source].id;
            let target = world.entities[source + 1].id;
            world.order(source, Command::Attack(target)).unwrap();
            let dealt = (0..TICK_HZ)
                .find_map(|_| {
                    world.step().into_iter().find_map(|event| match event {
                        Event::Combat(CombatEvent::Damage {
                            source: s,
                            target: t,
                            amount,
                            ..
                        }) if (s, t) == (source_id, target) => Some(amount),
                        _ => None,
                    })
                })
                .expect("legal lane attack did not impact the target");
            assert!(
                (dealt - expected).abs() < 0.001,
                "{second}/{source_row}/{target_row}: {dealt}"
            );
        }
    }

    #[test]
    fn standard_blitz_first_wave_marches_at_level_four_pace() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..13 * TICK_HZ {
            world.step();
        }
        let i = world
            .entities
            .iter()
            .position(|entity| entity.kind == Kind::Minion && entity.team == 0)
            .unwrap();
        assert_eq!(world.entities.level(i), 4);
        assert!((world.entities[i].stats.speed - 3.6).abs() < 0.0001);
        let from = world.entities.position(i);
        for _ in 0..7 * TICK_HZ {
            world.step();
        }
        let position = world.entities.position(i);
        assert!(position.x > from.x);
        assert!(
            (3.55..=3.61).contains(&(from.dist(position) / 7.)),
            "{from:?} to {position:?}"
        );
    }

    #[test]
    fn standard_blitz_lane_projectiles_use_native_level_and_hero_minion_defense() {
        let data = halcyon_data::GameData::builtin();
        for (hero, received_tank, received_lead) in [
            ("Ringo", 14.3405, 50.1916),
            ("Baron", 14.1475, 49.5164),
            ("Catherine", 10.7409, 37.5933),
        ] {
            for (template, stats_index, weapon, hp, expected) in [
                (EntityTemplate::TankMinion, 2, 22., 688., received_tank),
                (EntityTemplate::LeadMinion, 1, 77., 1338., received_lead),
                (EntityTemplate::RangedMinion, 0, 22., 518., received_tank),
            ] {
                let mut world = World::from_data(3, 6, data).unwrap();
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                world.select_hero(0, hero, data).unwrap();
                world.use_blitz().unwrap();
                world.install_map_data(data).unwrap();
                world.tick = 35 * TICK_HZ;
                let target = world.entities[0].id;
                world.entities.set_position(0, Position { x: -3., y: 4.5 });
                let stats = world.blitz_state().unwrap().units.rows[stats_index];
                world.spawn_lane_minion(1, stats, Position { x: -3.5, y: 4.5 }, &mut Vec::new());
                let minion = world.entities.len() - 1;
                let attacker = &world.entities[minion];
                assert_eq!(attacker.type_id, template.as_raw());
                assert_eq!(world.entities.level(minion), 4);
                assert_eq!(attacker.stats.weapon, weapon);
                assert_eq!(world.entities.vitals(minion).max_hp, hp);
                let source = attacker.id;
                world.order(minion, Command::Attack(target)).unwrap();
                let damage = (0..TICK_HZ)
                    .find_map(|_| {
                        world.step().into_iter().find_map(|event| match event {
                            Event::Combat(CombatEvent::Damage {
                                source: s,
                                target: t,
                                amount,
                                ..
                            }) if (s, t) == (source, target) => Some(amount),
                            _ => None,
                        })
                    })
                    .expect("legal lane attack did not reach the hero");
                assert!(
                    (damage - expected).abs() < 0.001,
                    "{hero}, {template:?}: {damage}"
                );
            }
        }
    }

    #[test]
    fn standard_blitz_melee_uses_both_collision_edges_for_camp_attacks() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..(25 * TICK_HZ) {
            world.step();
        }
        let center = Position {
            x: -43.42,
            y: 31.11,
        };
        let target = world
            .entities
            .iter_views()
            .find(|actor| actor.kind == Kind::Neutral && actor.position().dist(center) < 0.02)
            .expect("first native Blitz camp member");
        let target_id = target.id;
        let center = target.position();
        let approach = |distance: f32| Position {
            x: center.x + 0.733 * distance,
            y: center.y - 0.680 * distance,
        };
        world.entities.set_position(0, approach(3.4));
        world.step();
        world.command(1, Command::Attack(target_id)).unwrap();
        world.step();
        assert!(world.entities.combat_clock(0).winding.is_none());

        let melee_edge = approach(3.25);
        world.entities.set_position(0, melee_edge);
        // Sprint 10 emits `CombatEvent::Attack` on the first in-range tick without
        // waiting through a silent 3-tick pre-animation `winding` stall.
        let release = world.tick + 1;
        assert!(world.step().iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Attack { source: 1, target, .. }) if *target == target_id
        )));
        assert_eq!(world.entities.position(0), melee_edge);
        assert_eq!(world.tick, release);
    }

    #[test]
    fn standard_blitz_spawn_speed_persists_after_leaving_until_its_deadline() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let home = Position { x: -78.18, y: 0.88 };
        let away = Position { x: -64.18, y: 1.66 };
        let aim = Position { x: -54., y: 3. };
        world.entities.set_position(0, home);
        for slot in 1..6 {
            world.entities.set_position(
                slot,
                Position {
                    x: 60.,
                    y: slot as f32 * 3.,
                },
            );
        }
        let team = world.entities[0].team;
        assert!(world.in_spawn_stage(team, home));
        assert!(!world.in_spawn_stage(team, away));
        for _ in 1..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        assert!(world.command(1, Command::MoveTo(aim)).is_err());
        world.step();
        let deadline = world.tick + world.blitz_spawn_speed_remaining_ticks(1);
        world.command(1, Command::MoveTo(aim)).unwrap();
        world.step();
        let boosted = world.entities.position(0).dist(home) * TICK_HZ as f32;
        assert!(
            (boosted - (4.5 + 2.45 * 399.0 / 400.0)).abs() < 0.002,
            "{boosted}"
        );

        world.entities.set_position(0, away);
        world.tick = deadline - crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            + crate::maps::blitz::BLITZ_STAGE_RECHARGE_DURATION_TICKS
            - 2;
        world.step();
        let last_overlapping = world.entities.position(0);
        assert!(
            (last_overlapping.dist(away) * TICK_HZ as f32 - (4.5 + 2.45 * 371.0 / 400.0)).abs()
                < 0.002
        );
        world.step();
        assert!(
            (world.entities.position(0).dist(last_overlapping) * TICK_HZ as f32
                - (4.5 + 2.45 * 370.0 / 400.0))
                .abs()
                < 0.002
        );

        world.entities.set_position(0, away);
        world.tick = deadline - 2;
        world.step();
        let moving = world.entities.position(0);
        assert!((moving.dist(away) * TICK_HZ as f32 - (4.5 + 2.45 / 400.0)).abs() < 0.002);
        world.step();
        let expired = world.entities.position(0).dist(moving) * TICK_HZ as f32;
        assert!((expired - 4.5).abs() < 0.001, "{expired}");
    }

    #[test]
    fn standard_blitz_player_turns_toward_a_nearby_replacement_destination() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        let origin = Position { x: -78.18, y: 0.88 };
        world.entities.set_position(0, origin);
        for slot in 1..6 {
            world.entities.set_position(
                slot,
                Position {
                    x: 60.,
                    y: slot as f32 * 3.,
                },
            );
        }
        let first = Position { x: -76., y: 0.38 };
        let replacement = Position { x: -76., y: 1.38 };
        let navigation = world.native_navigation.as_ref().unwrap();
        assert!(navigation.ground_segment(origin, first));
        assert!(navigation.ground_segment(origin, replacement));
        world.command(1, Command::MoveTo(first)).unwrap();
        world.step();
        let first_step = world.entities.position(0);
        assert!(first_step.y < origin.y);
        world.command(1, Command::MoveTo(replacement)).unwrap();
        world.step();
        assert!(world.entities.position(0).y > first_step.y);
    }

    #[test]
    fn alpha_attack_windup_survives_repeat_and_cancels_on_move() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 0, 1, 1]).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.use_blitz().unwrap();
        for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(1, Position { x: 0.5, y: 0. });
        let target = world.entities[1].id;
        let attack = Command::Attack(target);
        let released = |events: Vec<Event>| {
            events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::Attack { source: 1, target: actual, .. }) if *actual == target)
            })
        };
        // The opening Blitz swing emits `CombatEvent::Attack` immediately. Moving cancels
        // a pending swing, while repeated swings retain the three-tick pre-animation phase.
        world.command(1, attack).unwrap();
        assert!(released(world.step()));
        let first_recovery = world.entities.combat_clock(0).next_attack;
        assert!(first_recovery > world.tick);
        world.command(1, attack).unwrap();
        assert_eq!(world.entities.combat_clock(0).next_attack, first_recovery);
        world
            .command(1, Command::MoveTo(Position { x: -0.25, y: 0. }))
            .unwrap();
        assert!(world.entities.combat_clock(0).winding.is_none());
        assert!(!released(world.step()));

        // Wait for recovery to finish, then verify the repeated swing's three-tick windup.
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.tick = first_recovery;
        let first_release = world.tick + BASIC_ATTACK_WINDUP_TICKS + 1;
        let mut releases = Vec::new();
        let mut second_release = None;
        for _ in 0..(3 * TICK_HZ) {
            world.command(1, attack).unwrap();
            if released(world.step()) {
                releases.push(world.tick);
                second_release.get_or_insert(world.entities.combat_clock(0).next_attack);
            }
        }
        assert!(releases.len() >= 2);
        assert_eq!(releases[0], first_release);
        assert_eq!(
            Some(releases[1]),
            second_release.map(|tick| tick + BASIC_ATTACK_WINDUP_TICKS),
            "releases={releases:?} second_recovery={second_release:?}"
        );
    }

    #[test]
    fn aral_barrage_keeps_the_chase_margin_until_basics_can_resume() {
        check_barrage_approach(false);
    }

    #[test]
    fn rise_barrage_keeps_the_chase_margin_until_basics_can_resume() {
        check_barrage_approach(true);
    }

    fn check_barrage_approach(rise: bool) {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(37, if rise { 10 } else { 6 }, data).unwrap();
        if !rise {
            w.use_six_human_roster().unwrap();
        }
        w.select_hero(0, "Skye", data).unwrap();
        if rise {
            w.use_sovereigns_rise_5v5(Some(data)).unwrap();
            w.set_external_bot_driver(true);
        } else {
            w.use_aral_lane().unwrap();
        }
        w.enable_builtin_hero_kits();
        w.tick = 40 * TICK_HZ;
        w.entities.set_level(0, 9);
        if w.entities.ability_ranks(0)[0] == 0 {
            w.command(1, Command::Learn(crate::AbilitySlot::A)).unwrap();
        }
        w.entities.set_position(0, Position::default());
        w.command(
            1,
            Command::Cast {
                slot: crate::AbilitySlot::A,
                target: crate::CastTarget::Point(Position { x: 6., y: 0. }),
            },
        )
        .unwrap();
        for _ in 0..TICK_HZ {
            w.step();
            if w.skye_barrage_remaining_ticks(1).is_some() {
                break;
            }
        }
        assert!(w.skye_barrage_remaining_ticks(1).is_some());
        w.entities[0].bot = true;
        w.entities.combat_clock_mut(0).next_attack = 0;
        let range = w.entity_attack_range(0);
        let edge = range + w.basic_attack_collision_allowance(&w.entities[0], &w.entities[3]);
        assert!(!w.basic_attack_needs_approach(0, &w.entities[3], edge + 0.2, range));
        assert!(w.basic_attack_needs_approach(0, &w.entities[3], edge + 0.6, range));
        w.entities[0].bot = false;
        for _ in 0..10 * TICK_HZ {
            w.step();
            if w.skye_barrage_remaining_ticks(1).is_none() {
                break;
            }
        }
        assert!(w.skye_barrage_remaining_ticks(1).is_none());
        w.entities[0].bot = true;
        w.entities.combat_clock_mut(0).next_attack = 0;
        assert!(w.basic_attack_needs_approach(0, &w.entities[3], edge + 0.2, range));
    }

    #[test]
    fn aral_repeated_hero_attack_plays_at_the_recovery_deadline() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 0, 1, 1]).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(1, Position { x: 0.5, y: 0. });
        let target = world.entities[1].id;
        let attack = Command::Attack(target);
        let released = |events: Vec<Event>| {
            events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::Attack { source: 1, target: actual, .. }) if *actual == target)
            })
        };

        world.command(1, attack).unwrap();
        assert!(released(world.step()));
        let recovery = world.entities.combat_clock(0).next_attack;
        world.tick = recovery;
        world.command(1, attack).unwrap();
        assert!(released(world.step()));
        assert_eq!(world.tick, recovery + 1);
    }

    #[test]
    fn rise_pursuit_resumes_only_after_the_melee_hit() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 10, data).unwrap();
        world.select_hero(0, "Fortress", data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.set_external_bot_driver(true);
        world.tick = 60 * TICK_HZ;
        let origin = Position { x: 0., y: 0. };
        world.entities.set_position(0, origin);
        world.entities.set_position(5, Position { x: 0.5, y: 0. });
        world
            .command(1, Command::Attack(world.entities[5].id))
            .unwrap();
        world.step();
        assert!(world.entities.combat_clock(0).swinging());
        world.entities.set_position(5, Position { x: 4., y: 0. });
        let hp = world.entities.hp(5);
        for _ in 0..8 {
            world.step();
            if world.entities.hp(5) < hp {
                break;
            }
            assert_eq!(world.entities.position(0), origin);
        }
        assert!(world.entities.hp(5) < hp);
        world.step();
        assert!(world.entities.position(0).x > 0.);
    }

    #[test]
    fn rise_repeated_hero_attack_plays_at_the_recovery_deadline() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 10, data).unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.select_hero(5, "Alpha", data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(5, Position { x: 0.5, y: 0. });
        let target = world.entities[5].id;
        let attack = Command::Attack(target);
        let released = |events: Vec<Event>| {
            events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::Attack { source: 1, target: actual, .. }) if *actual == target)
            })
        };

        world.command(1, attack).unwrap();
        assert!(released(world.step()));
        let recovery = world.entities.combat_clock(0).next_attack;
        world.tick = recovery;
        world.command(1, attack).unwrap();
        assert!(released(world.step()));
        assert_eq!(world.tick, recovery + 1);
    }

    #[test]
    fn validation_hero_prepares_its_opening_attack_after_pursuit() {
        let mut world = World::new(3, 2);
        let reach = world.entity_attack_range(0)
            + world.basic_attack_collision_allowance(&world.entities[0], &world.entities[1]);
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(
            1,
            Position {
                x: reach + 1.,
                y: 0.,
            },
        );
        world.command(1, Command::Attack(2)).unwrap();
        let released = |events: Vec<Event>| {
            events.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    })
                )
            })
        };
        for _ in 0..2 * TICK_HZ {
            assert!(!released(world.step()));
            if let Some((due, target)) = world.entities.combat_clock(0).winding {
                assert!(
                    world
                        .entities
                        .movement_step(0, world.tick - 1)
                        .is_some_and(|(_, followed)| followed == Some(2))
                );
                assert_eq!((due, target), (world.tick + 3, 2));
                assert!(!released(world.step()));
                assert!(!released(world.step()));
                assert!(released(world.step()));
                return;
            }
        }
        panic!("hero never reached the target");
    }

    #[test]
    fn pursuing_hero_releases_a_ready_repeat_on_arrival_without_stuttering() {
        let data = GameData::builtin();
        let mut world = World::from_data(905, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        world.select_hero(1, "Grace", data).unwrap();
        world.tick = 40 * TICK_HZ;
        // Without a repeat windup the overlap below would have nothing to skip.
        assert_eq!(
            world.basic_attack_profile(1).repeat_pre_windup,
            BASIC_ATTACK_WINDUP_TICKS
        );
        for index in 2..world.entities.len() {
            if world.entities[index].kind == Kind::Hero {
                world.entities.set_hp(index, 0.);
            }
        }
        let released = |events: &[Event]| {
            events.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Attack {
                        source: 2,
                        target: 1,
                        ..
                    })
                )
            })
        };
        let place = |world: &mut World, x: f32| {
            world.entities.set_position(0, Position { x, y: 5. });
        };
        world.entities.set_position(1, Position { x: 0., y: 5. });
        place(&mut world, -1.);
        world.command(2, Command::Attack(1)).unwrap();
        assert!((0..TICK_HZ).any(|_| released(&world.step())));

        // The next swing is ready, and its target is stepping away.
        world.entities.combat_clock_mut(1).next_attack = world.tick;
        let reach = world.entities[1].stats.range
            + world.basic_attack_collision_allowance(&world.entities[1], &world.entities[0]);
        for walked in 0..(2 * TICK_HZ) {
            place(&mut world, -(reach + 1.) - 0.04 * walked as f32);
            if released(&world.step()) {
                assert!(walked > 0, "the attacker must close the gap first");
                return;
            }
            assert!(
                world.entities.movement_step(1, world.tick).is_some(),
                "a ready attacker must not stand still after {walked} pursuit ticks"
            );
        }
        panic!("the pursuing hero never released its ready attack");
    }

    #[test]
    fn only_standard_blitz_prepares_repeated_hero_attacks() {
        let data = halcyon_data::GameData::builtin();
        let mut rooms = Vec::new();

        let mut aral = World::from_data(11, 6, data).unwrap();
        aral.use_six_human_roster().unwrap();
        aral.select_hero(0, "Alpha", data).unwrap();
        aral.use_aral_lane().unwrap();
        rooms.push((aral, 0));

        let mut rise = World::from_data(12, 10, data).unwrap();
        rise.select_hero(0, "Alpha", data).unwrap();
        rise.use_sovereigns_rise_5v5(Some(data)).unwrap();
        rooms.push((rise, 0));

        let mut blitz = World::from_data(13, 6, data).unwrap();
        blitz.use_six_human_roster().unwrap();
        blitz.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        blitz.select_hero(0, "Alpha", data).unwrap();
        blitz.use_blitz().unwrap();
        rooms.push((blitz, BASIC_ATTACK_WINDUP_TICKS));

        let mut fold = World::from_data(14, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        fold.select_hero(0, "Alpha", data).unwrap();
        fold.use_halcyon_fold().unwrap();
        rooms.push((fold, 0));

        for (room, repeat) in rooms {
            assert_eq!(
                room.basic_attack_profile(0),
                crate::ecs::cadence::BasicAttackProfile::new(0, repeat)
            );
        }
    }

    #[test]
    fn deferred_bot_shopping_preserves_explicit_buys_and_resumes() {
        let data = halcyon_data::GameData::builtin();
        let make_world = || {
            let mut world = World::from_data(21, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
            world.use_blitz().unwrap();
            world.entities[1].bot = true;
            world
        };
        let mut baseline = make_world();
        let mut witnessed = make_world();
        assert!(witnessed.defer_bot_auto_shop(1, 40).is_err());
        witnessed.defer_bot_auto_shop(2, 40).unwrap();
        let item = witnessed
            .purchase(2, BasicItem::TravelBoots)
            .unwrap()
            .granted;
        for _ in 0..39 {
            baseline.step();
            witnessed.step();
        }
        assert!(!baseline.entities[1].inventory.is_empty());
        assert_eq!(witnessed.entities[1].inventory.as_slice(), &[item]);
        for _ in 0..30 {
            witnessed.step();
        }
        assert!(witnessed.entities[1].inventory.len() > 1);
        assert!(witnessed.defer_bot_auto_shop(2, 100).is_err());
    }

    #[test]
    fn crystal_basic_attacks_scale_with_level_and_item_power() {
        let data = halcyon_data::GameData::builtin();
        for (hero, min_damage, max_damage, cp_ratio) in [
            ("Celeste", 75., 125., 0.75),
            ("Ishtar", 75., 163., 0.28),
            ("Lyra", 60., 94.991, 0.4),
            ("Karas", 70., 136., 0.6),
            ("Malene", 70., 136., 0.5),
            ("Varya", 70., 114., 0.25),
            ("Viola", 70., 130.5, 0.4),
        ] {
            for (level, base) in [(1, min_damage), (12, max_damage)] {
                for (item, item_damage) in [
                    (None, 0.),
                    (Some(crate::BasicItem::CrystalBit), 15. * cp_ratio),
                    (Some(crate::BasicItem::WeaponBlade), 10.),
                ] {
                    let expected_raw = base + item_damage;
                    let mut world = World::from_data(132, 2, data).unwrap();
                    world.assign_teams(&[0, 1]).unwrap();
                    world.enable_builtin_hero_kits();
                    world.select_hero(0, hero, data).unwrap();
                    if level == 12 {
                        world.award_mode_pace(0, 10_000.);
                    }
                    assert_eq!(world.entities.level(0), level);
                    let source = world.entities[0].id;
                    let target = world.entities[1].id;
                    if let Some(item) = item {
                        world.entities.set_gold(0, 10_000);
                        world.purchase(source, item).unwrap();
                    }
                    world.entities[0].bot = false;
                    world.entities[1].bot = false;
                    world.entities[1].stats.armor = 0.;
                    world.entities[1].stats.shield = 100.;
                    world.entities.set_position(0, Position { x: 24., y: 0. });
                    world.entities.set_position(1, Position { x: 25., y: 0. });
                    world.command(source, Command::Attack(target)).unwrap();

                    let (amount, school) = (0..100)
                        .find_map(|_| {
                            world.step().into_iter().find_map(|event| match event {
                                Event::Combat(CombatEvent::Damage {
                                    source: attacker,
                                    target: victim,
                                    amount,
                                    presentation: Some(presentation),
                                    ..
                                }) if attacker == source && victim == target => {
                                    Some((amount, presentation.school))
                                }
                                _ => None,
                            })
                        })
                        .expect("the first basic attack should damage the target");
                    assert_eq!(school, DamageSchool::Crystal);
                    assert!(
                        (amount - expected_raw * 0.5).abs() < 0.001,
                        "{hero} level {level} with {item:?} dealt {amount}"
                    );
                }
            }
        }
    }

    #[test]
    fn pending_visibility_hold_expires_on_the_client_deadline() {
        let mut world = World::new(3, 10);
        assert!(world.command(1, Command::Attack(2)).is_err());

        world.command_attack_with_visibility_hold(1, 2, 2).unwrap();
        world.step();
        assert_eq!(world.entities.attack_target(0), Some(2));

        let events = world.step();
        assert_eq!(world.entities.attack_target(0), None);
        assert!(
            events.contains(
                &CombatEvent::BasicTargetChanged {
                    actor: 1,
                    target: None
                }
                .into()
            )
        );
    }

    #[test]
    fn losing_contact_cancels_attack_before_release() {
        let mut w = World::new(3, 10);
        w.entities.set_position(1, Position { x: 4., y: 0. });
        w.command(1, Command::Attack(2)).unwrap();
        w.step();
        assert!(w.entities.combat_clock(0).winding.is_some());
        w.entities.set_position(1, base(1));
        let events = w.step();
        assert!(
            events.contains(
                &CombatEvent::BasicTargetChanged {
                    actor: 1,
                    target: None
                }
                .into()
            )
        );
        assert_eq!(w.entities.order(0), Command::Stop);
        assert!(w.entities.combat_clock(0).winding.is_none());
        assert_eq!(w.entities.hp(1), w.entities.max_hp(1));
    }

    #[test]
    fn ringo_last_hits_and_waits_for_wave_before_tower() {
        let mut w = World::new(0, 0);
        w.entities.set_position(0, Position { x: 35., y: 0. });
        assert!(matches!(w.decide(0),Command::MoveTo(p) if p.x < 48.-9.));
        let id = w.spawn(1, Kind::Minion, 4, Position { x: 38., y: 0. }, false);
        let last = w.entities.len() - 1;
        w.entities.set_hp(last, 10.);
        assert_eq!(w.decide(0), Command::Attack(id));
        w.entities.set_hp(0, 50.);
        assert_eq!(w.decide(0), Command::MoveTo(base(0)));
    }

    #[test]
    fn same_seed_replays_each_event_until_crystal_death() {
        let mut a = World::new(2, 0);
        let mut b = World::new(2, 0);
        for _ in 0..48000 {
            let events = a.step();
            assert_eq!(events, b.step());
            if a.tick.is_multiple_of(1000) {
                assert_eq!(a.state_digest(), b.state_digest());
            }
            if let Some(team) = a.winner {
                assert_eq!(
                    events.last(),
                    Some(&Event::Lifecycle(LifecycleEvent::End { winner: team }))
                );
                assert!(
                    a.entities
                        .iter()
                        .enumerate()
                        .any(|(i, e)| e.kind == Kind::Crystal
                            && e.team != team
                            && a.entities.hp(i) == 0.)
                );
                assert!(a.step().is_empty());
                return;
            }
        }
        panic!("crystal survived");
    }

    #[test]
    fn attack_and_damage_reveal_attacker_across_fog_and_break_stealth() {
        assert_eq!(crate::combat::ATTACK_REVEAL_TICKS, 44);
        assert_eq!(crate::combat::ATTACK_REVEAL_DURATION_BITS, 0x4066);

        // Part 1: Ranged/long-distance damage reveals only the attacker to victim's team for 2.2s (44 ticks).
        let mut w = World::new(7, 2);
        w.assign_teams(&[0, 1]).unwrap();
        w.entities.truncate(2);
        w.entities.set_position(0, Position { x: -20.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 20.0, y: 0.0 });
        assert!(!w.visible_index(0, 1));
        assert!(!w.visible_index(1, 0));

        let mut ev = Vec::new();
        w.hurt(2, 1, 0, 25.0, DamageSchool::Crystal, &mut ev);
        assert!(w.attack_revealed_this_tick(1));
        assert!(w.visible_index(0, 1));
        assert!(!w.visible_index(1, 0));

        for _ in 0..(crate::combat::ATTACK_REVEAL_TICKS - 1) {
            w.step();
            assert!(!w.attack_revealed_this_tick(1));
        }
        assert!(w.visible_index(0, 1));
        w.step();
        assert!(!w.visible_index(0, 1));

        // Part 2: Basic attack release breaks Taka's stealth and grants 2.2s (44-tick) attack reveal.
        let data = halcyon_data::GameData::builtin();
        let mut ws = World::from_data(11, 2, data).unwrap();
        ws.assign_teams(&[0, 1]).unwrap();
        ws.select_hero(0, "Sayoc", data).unwrap();
        ws.select_hero(1, "Ringo", data).unwrap();
        ws.enable_builtin_hero_kits();
        ws.entities.truncate(2);
        ws.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        ws.entities.set_position(1, Position { x: 1.0, y: 0.0 });
        ws.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        ws.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        for _ in 0..30 {
            ws.step();
        }
        assert!(ws.is_stealthed(0));
        assert!(!ws.visible_index(1, 0));

        ws.command(1, Command::Attack(2)).unwrap();
        let mut released = false;
        for _ in 0..10 {
            let step_ev = ws.step();
            if step_ev.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    })
                )
            }) {
                released = true;
                break;
            }
        }
        assert!(released, "Taka basic attack should release");
        assert!(ws.attack_revealed_this_tick(0));
        assert!(ws.visible_index(1, 0));

        // Even if Taka exits sight range immediately, 2.2s (44-tick) attack reveal keeps it visible.
        ws.entities.set_position(0, Position { x: -30.0, y: 0.0 });
        assert!(ws.visible_index(1, 0));
        for _ in 0..(crate::combat::ATTACK_REVEAL_TICKS - 1) {
            ws.step();
        }
        assert!(ws.visible_index(1, 0));
        ws.step();
        assert!(!ws.visible_index(1, 0));
    }

    #[test]
    fn move_speed_single_source_avoids_blitz_boot_double_stack_and_midmatch_spawn_refresh() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Kestrel", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();

        // Boot flat move speed is exposed through item_modifiers with wire index 18, layer 1.
        let travel_mods: Vec<_> = world.item_modifiers(BasicItem::TravelBoots).collect();
        assert!(travel_mods.contains(&(crate::NativeItemStat::MoveSpeedFlat, 0.3)));
        assert_eq!(crate::NativeItemStat::MoveSpeedFlat.wire_index(), 18);
        assert_eq!(crate::NativeItemStat::MoveSpeedFlat.layer(), 1);
        assert_eq!(crate::NativeItemStat::MoveSpeedAmplifier.wire_index(), 18);
        assert_eq!(crate::NativeItemStat::MoveSpeedAmplifier.layer(), 2);

        let journey_mods: Vec<_> = world.item_modifiers(BasicItem::JourneyBoots).collect();
        assert!(journey_mods.contains(&(crate::NativeItemStat::MoveSpeedFlat, 0.5)));

        // Buy JourneyBoots in base shop during prep.
        let home = Position { x: -78.18, y: 0.88 };
        world.entities.set_position(0, home);
        world.purchase(1, BasicItem::JourneyBoots).unwrap();
        assert_eq!(world.entities[0].item_stats.boot_speed, 0.5);

        // Advance to match unlock (15s) -> grants one-time 20s match-start speed boost.
        for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        assert_eq!(
            world.blitz_spawn_speed_remaining_ticks(1),
            crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
        );
        assert!(
            world
                .active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == crate::SimBuffKind::SpawnStageMatchStartSpeedBoost)
        );
        // Opening ActionSpeedBoost (def=254, calibrated to +2.45 u/s) is computed locally by
        // the client: StatBlock[18] `flat_bonus` stays at 0.5 (`blitz_travel` only in Standard
        // Blitz, matching official `shadow-policy-visibility1128/reference`), while `effective`
        // includes `+2.45 u/s`.
        let open_snap = world.actor_move_speed_snapshot(0);
        assert!(
            (open_snap.flat_bonus - 0.5).abs() < 0.01,
            "def=254 and Standard Blitz boots must keep stat[18] flat_bonus at 0.5: {open_snap:?}"
        );
        assert!(
            (open_snap.effective - (open_snap.base + 2.95)).abs() < 0.02,
            "opening effective speed must include +2.45 ActionSpeedBoost: {open_snap:?}"
        );

        // Leave spawn and advance past t=35s so match-start boost expires; travel stays +0.5.
        let away = Position { x: -40.0, y: 4.5 };
        let aim = Position { x: -20.0, y: 4.5 };
        world.entities.set_position(0, away);
        world.tick = crate::maps::blitz::BLITZ_PREP_TICKS
            + crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            + 40;
        world.step();
        let snap = world.actor_move_speed_snapshot(0);
        // Official Standard Blitz caps StatBlock[18] L1 at `blitz_travel` (+0.5 OOC).
        assert!((snap.flat_bonus - 0.5).abs() < 0.01, "snap={snap:?}");
        assert!(
            (snap.effective - (snap.base + 0.5)).abs() < 0.02,
            "normal Standard Blitz OOC walk speed must equal base + 0.5: {snap:?}"
        );

        // Actual walk_to speed matches MoveSpeedSnapshot.effective identically.
        world.command(1, Command::MoveTo(aim)).unwrap();
        let before = world.entities.position(0);
        world.step();
        let moved_speed = world.entities.position(0).dist(before) * TICK_HZ as f32;
        assert!(
            (moved_speed - snap.effective).abs() < 0.01,
            "moved={moved_speed} snap={snap:?}"
        );
        assert_eq!(world.entities.route_goal(0), Some(aim));

        // Mid-match return to fountain at t=70s must NOT re-grant the 20s match-start boost!
        world.entities.set_position(0, home);
        world.tick = 70 * TICK_HZ - 1;
        world.step();
        assert_eq!(world.blitz_spawn_speed_remaining_ticks(1), 0);
        assert_eq!(
            world.blitz_spawn_recharge_remaining_ticks(1),
            crate::maps::blitz::BLITZ_STAGE_RECHARGE_DURATION_TICKS
        );
        let mid_snap = world.actor_move_speed_snapshot(0);
        // Mid-match fountain recharge (def=256) never re-applies match-start +2.45 u/s.
        assert!(
            mid_snap.flat_bonus <= 0.55 && mid_snap.effective <= mid_snap.base + 0.55,
            "mid-match fountain must not re-apply match-start boost: {mid_snap:?}"
        );
    }

    #[test]
    fn six_vertical_slice_heroes_emit_cast_lifecycle_forced_move_projectiles_and_buffs() {
        let data = halcyon_data::GameData::builtin();
        let setup_hero = |hero_name: &str| {
            let mut w = World::from_data(7, 2, data).unwrap();
            w.assign_teams(&[0, 1]).unwrap();
            w.select_hero(0, hero_name, data).unwrap();
            w.select_hero(1, "Ringo", data).unwrap();
            w.enable_builtin_hero_kits();
            w.entities.truncate(2);
            w.entities.set_position(0, Position { x: 20.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 24.0, y: 0.0 });
            w.entities.set_skill_points(0, 3);
            w.entities.set_level(0, 9);
            w.entities.set_energy(0, 1000.0);
            w.entities.set_max_energy(0, 1000.0);
            for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                w.command(1, Command::Learn(slot)).unwrap();
            }
            w
        };

        // 1. Sayoc (Taka): A (400ms windup + ForcedMove Dash), B (SayocKakuStealth), C (500ms + Dash speed 80 + bleed).
        {
            let mut w = setup_hero("Sayoc");
            w.entities.set_position(1, Position { x: 22.5, y: 0.0 });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
            let first = w.step();
            assert!(first.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastStarted {
                    source: 1,
                    slot: AbilitySlot::A,
                    windup_ticks: 8,
                    ..
                })
            )));
            assert!(
                !first
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { source: 1, .. }))),
                "Sayoc A must not deal 0ms damage on start tick"
            );
            let mut all = Vec::new();
            for _ in 0..8 {
                all.extend(w.step());
            }
            assert!(all.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastReleased {
                    source: 1,
                    slot: AbilitySlot::A,
                    ..
                })
            )));
            assert!(all.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    kind: crate::ForcedMoveKind::Dash,
                    origin,
                    destination,
                    ..
                }) if origin != destination
            )));
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            w.step();
            assert!(
                w.active_actor_buffs(1)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::SayocKakuStealth)
            );
        }

        // 2. Baron: A (Point ProjectileSpawned + delayed ProjectileEnded), B (100ms + Bounce ForcedMove + BaronJumpJetsHaste).
        {
            let mut w = setup_hero("Baron");
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 24.0, y: 0.0 }),
                },
            )
            .unwrap();
            let mut all = Vec::new();
            for _ in 0..35 {
                all.extend(w.step());
            }
            assert!(all.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileSpawned {
                    source: 1,
                    slot: Some(AbilitySlot::A),
                    kind: crate::ProjectileLaunchKind::Point { .. },
                    ..
                })
            )));
            assert!(all.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileEnded { source: 1, .. })
            )));
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 26.0, y: 0.0 }),
                },
            )
            .unwrap();
            let mut b_ev = Vec::new();
            for _ in 0..2 * TICK_HZ {
                b_ev.extend(w.step());
                if w.is_baron_quick_attack_active(1) {
                    break;
                }
            }
            assert!(b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    kind: crate::ForcedMoveKind::Bounce,
                    speed: 13.,
                    ..
                })
            )));
            assert!(
                w.active_actor_buffs(1)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::BaronJumpJetsHaste)
            );
        }

        // 3. Glaive: A (Tracked ProjectileSpawned + Dash ForcedMove + GlaiveAfterburnEmpower), B (200ms windup, NO ForcedMove).
        {
            let mut w = setup_hero("Glaive");
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 26.0, y: 0.0 }),
                },
            )
            .unwrap();
            let mut a_ev = Vec::new();
            for _ in 0..8 {
                a_ev.extend(w.step());
            }
            assert!(a_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileSpawned {
                    source: 1,
                    slot: Some(AbilitySlot::A),
                    kind: crate::ProjectileLaunchKind::Tracked { target: 1 },
                    ..
                })
            )));
            assert!(a_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    kind: crate::ForcedMoveKind::Dash,
                    ..
                })
            )));
            assert!(a_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileEnded { source: 1, .. })
            )));
            assert!(
                w.active_actor_buffs(1)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::GlaiveAfterburnEmpower)
            );

            // Base Glaive B must NOT perform a fake dash ForcedMove.
            w.entities.set_position(0, Position { x: 22.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 24.0, y: 0.0 });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
            let mut b_ev = Vec::new();
            for _ in 0..6 {
                b_ev.extend(w.step());
            }
            assert!(b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastStarted {
                    source: 1,
                    slot: AbilitySlot::B,
                    windup_ticks: 4,
                    ..
                })
            )));
            assert!(
                !b_ev
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove { actor: 1, .. })))
            );
        }

        // 4. Phinn: A (800ms), B (800ms + Pull ForcedMove + PhinnPoliteCompanyFortify), C (500ms + Directed Hook ProjectileSpawned + Pull + ProjectileEnded).
        {
            let mut w = setup_hero("Phinn");
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            let mut b_ev = Vec::new();
            for _ in 0..=16 {
                b_ev.extend(w.step());
            }
            assert!(b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastStarted {
                    source: 1,
                    slot: AbilitySlot::B,
                    windup_ticks: 16,
                    ..
                })
            )));
            assert!(b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 2,
                    kind: crate::ForcedMoveKind::Pull,
                    ..
                })
            )));
            assert!(
                w.active_actor_buffs(1)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::PhinnPoliteCompanyFortify)
            );

            w.entities.set_position(1, Position { x: 28.0, y: 0.0 });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 30.0, y: 0.0 }),
                },
            )
            .unwrap();
            let mut c_ev = Vec::new();
            for _ in 0..25 {
                c_ev.extend(w.step());
            }
            assert!(c_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastStarted {
                    source: 1,
                    slot: AbilitySlot::C,
                    windup_ticks: 10,
                    ..
                })
            )));
            assert!(c_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileSpawned {
                    source: 1,
                    slot: Some(AbilitySlot::C),
                    kind: crate::ProjectileLaunchKind::Directed { .. },
                    ..
                })
            )));
            assert!(c_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 2,
                    kind: crate::ForcedMoveKind::Pull,
                    ..
                })
            )));
            assert!(c_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileEnded { source: 1, .. })
            )));
        }

        // 5. Sanfeng: B (400ms windup, NO projectile), C (500ms windup + Knockback ForcedMove).
        {
            let mut w = setup_hero("Sanfeng");
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 24.0, y: 0.0 }),
                },
            )
            .unwrap();
            let mut b_ev = Vec::new();
            for _ in 0..10 {
                b_ev.extend(w.step());
            }
            assert!(b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::CastStarted {
                    source: 1,
                    slot: AbilitySlot::B,
                    windup_ticks: 8,
                    ..
                })
            )));
            assert!(!b_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileSpawned { source: 1, .. })
            )));
        }
    }

    #[test]
    fn dead_hero_can_buy_and_sell_anywhere_without_resurrecting() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();

        // Move hero 1 to mid lane, outside any shop, and kill them.
        world.entities.set_position(0, Position { x: 0.0, y: 4.5 });
        assert!(!world.at_item_shop(0));
        assert!(world.purchase(1, BasicItem::Oakheart).is_err());

        world.entities.set_hp(0, 0.0);
        let max_before = world.entities.max_hp(0);
        let gold_before = world.entities.gold(0);
        let bought = world.purchase(1, BasicItem::Oakheart).unwrap();
        assert_eq!(
            world.entities.hp(0),
            0.0,
            "buying HP while dead must not resurrect"
        );
        assert!(world.entities.max_hp(0) > max_before);
        assert!(world.entities.gold(0) < gold_before);

        // Also works via Command::Buy and Command::Sell while dead in mid lane.
        world
            .command(1, Command::Buy(BasicItem::WeaponBlade))
            .unwrap();
        let sale = world.sell_item(1, bought.granted.instance).unwrap();
        assert_eq!(world.entities.hp(0), 0.0);
        assert!(sale.refund > 0);
        assert!((world.entities.max_hp(0) - max_before).abs() < 0.01);
    }

    #[test]
    fn blitz_recall_channels_interrupts_and_completes_to_home() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        let field = Position { x: -10.0, y: 4.5 };
        let home = world.layout.home(1, 0, Kind::Hero);
        world.entities.set_position(0, field);

        // Start recall -> emits RecallStarted and RecallChannel buff, MoveTo interrupts.
        world.command(1, Command::Recall).unwrap();
        assert!(world.hero_recalling_until(1).is_some());
        let start_ev = world.step();
        assert!(start_ev.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::RecallStarted { id: 1, duration_ticks }) if *duration_ticks > 0
        )));
        assert!(
            world
                .active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == crate::SimBuffKind::RecallChannel)
        );

        world
            .command(1, Command::MoveTo(Position { x: -8.0, y: 4.5 }))
            .unwrap();
        let int_ev = world.step();
        assert!(int_ev.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::RecallInterrupted { id: 1 })
        )));
        assert!(world.hero_recalling_until(1).is_none());

        // Start recall again and let channel complete -> teleports back to home.
        world.entities.set_position(0, field);
        world.command(1, Command::Recall).unwrap();
        let dur = world.recall_channel_ticks();
        let mut completed = false;
        for _ in 0..=dur + 1 {
            let ev = world.step();
            if ev.iter().any(|e| {
                matches!(
                    e,
                    Event::Lifecycle(LifecycleEvent::RecallComplete { id: 1, .. })
                )
            }) {
                completed = true;
                break;
            }
        }
        assert!(completed, "Blitz recall must complete and teleport to home");
        assert!(world.entities.position(0).dist(home) < 0.01);
        assert!(world.hero_recalling_until(1).is_none());
    }

    #[test]
    fn inara_c_recast_consumes_window_and_enters_cooldown() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(7, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Inara", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.entities.truncate(2);
        w.entities.set_position(0, Position { x: 20.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 25.0, y: 0.0 });
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.entities.set_energy(0, 1000.0);
        w.entities.set_max_energy(0, 1000.0);
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();

        // First cast C opens 10s recast window and grants MoveSpeedBoost buff.
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        w.step();
        assert!(
            w.active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == crate::SimBuffKind::MoveSpeedBoost)
        );

        // Second cast C2 dashes once, consumes the recast window, and puts C on cooldown.
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position { x: 25.0, y: 0.0 }),
            },
        )
        .unwrap();
        let ev = w.step();
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor: 1,
                kind: crate::ForcedMoveKind::Dash,
                ..
            })
        )));
        // Third immediate C cast MUST fail (on cooldown, NOT infinite 100ms recast!).
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 25.0, y: 0.0 }),
                },
            )
            .is_err(),
            "Inara C2 must consume recast window and enter cooldown"
        );
    }

    #[test]
    fn flicker_bot_low_hp_cast_windup_is_not_self_cancelled_in_loop() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(11, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Flicker", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.entities.truncate(2);
        w.entities[0].bot = true;
        w.entities.set_position(0, Position { x: 20.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 35.0, y: 0.0 });
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.entities.set_energy(0, 1000.0);
        w.entities.set_max_energy(0, 1000.0);
        let low_hp = w.entities.max_hp(0) * 0.10;
        w.entities.set_hp(0, low_hp);
        w.learn(0, AbilitySlot::C).unwrap();

        // Start Flicker C (1.0s = 20-tick windup) while HP < 14%.
        w.order(
            0,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        assert!(w.entities.cast(0).is_some());
        assert_eq!(w.decide(0), Command::Stop);

        let mut cancelled = 0usize;
        let mut released = 0usize;
        for _ in 0..25 {
            for ev in w.step() {
                match ev {
                    Event::Combat(CombatEvent::CastCancelled {
                        source: 1,
                        slot: AbilitySlot::C,
                    }) => cancelled += 1,
                    Event::Combat(CombatEvent::CastReleased {
                        source: 1,
                        slot: AbilitySlot::C,
                        ..
                    }) => released += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(
            cancelled, 0,
            "low-HP bot must not cancel its own cast windup"
        );
        assert_eq!(
            released, 1,
            "Flicker C windup must release cleanly exactly once"
        );
        assert!(
            w.entities.cooldown(0)[AbilitySlot::C.idx()] > w.tick,
            "Flicker C must enter cooldown after release"
        );
    }

    #[test]
    fn slow_and_haste_only_change_effective_move_speed() {
        let snapshot = |slow: bool, haste: bool, amp: f32, flat: f32| {
            let mut w = World::new(7, 6);
            w.entities[0].stats.speed = 3.5;
            w.entities[0].item_stats.move_speed_amp = amp;
            w.entities[0].item_stats.boot_speed = flat;
            let tick = w.tick;
            if slow {
                w.entities.status_mut(0).slow_from(2, 0.5, tick + 40, tick);
            }
            if haste {
                w.entities.status_mut(0).haste_until = tick + 40;
            }
            w.actor_move_speed_snapshot(0)
        };
        let cap = MoveSpeedSnapshot::MAX_HERO_SPEED;
        // Unamped, Pulseweave with boots, and past the StatBlock[18] cap.
        for (amp, flat) in [(0., 0.), (0.08, 0.5), (0.5, 4.)] {
            let idle = snapshot(false, false, amp, flat);
            assert!((idle.base + idle.flat_bonus) * (1. + idle.pct_amp) <= cap);
            for (slow, haste, pace) in
                [(true, false, 0.5), (false, true, 1.25), (true, true, 0.625)]
            {
                let paced = snapshot(slow, haste, amp, flat);
                assert_eq!(
                    (
                        paced.base,
                        paced.flat_bonus,
                        paced.pct_amp,
                        paced.flat_decay
                    ),
                    (idle.base, idle.flat_bonus, idle.pct_amp, idle.flat_decay),
                    "slow {slow} haste {haste} amp {amp} flat {flat}"
                );
                let expected = ((idle.base + flat) * (1. + amp) * pace).min(cap);
                assert!(
                    (paced.effective - expected).abs() < 1e-4,
                    "{paced:?} vs {expected}"
                );
            }
        }
        let clipped = snapshot(true, false, 0.08, 3.7);
        assert!((clipped.effective - 3.888).abs() < 1e-5);
        assert!((clipped.base + clipped.flat_bonus) * (1. + clipped.pct_amp) <= cap);
        assert_eq!(snapshot(true, false, 0., 0.).effective, 1.75);
        assert_eq!(snapshot(false, false, 0.08, 0.).pct_amp, 0.08);
    }

    #[test]
    fn shin_move_speed_buffs_dedup_and_cap_stat18_at_7_5() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(13, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Shin", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.entities.truncate(2);
        w.entities[0].item_stats.boot_speed = 0.5;
        let tick = w.tick;
        {
            let mut ev = Vec::new();
            let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut w, &mut ev, 0);
            // Flicker C stealth speed (+1.50) + Shin Heat (+0.35) + Ardan Vanguard (+2.00)
            ctx.set_stealth(0, crate::StealthKind::FlickerUltimate, 4.0, 1.5, 0.7);
            ctx.add_buff(
                0,
                crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                0.35,
                4.0,
            );
            ctx.add_buff(
                0,
                crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                2.0,
                2.0,
            );
        }
        let snap = w.actor_move_speed_snapshot(0);
        let expected = w.entities[0].stats.speed + 0.5 + 2.0;
        assert!(
            (snap.effective - expected).abs() < 0.01,
            "stealth_speed (1.5) and active flat haste (2.0) must take max, got {} vs {}",
            snap.effective,
            expected
        );
        assert!(
            snap.effective <= 6.5,
            "Shin normal combined speed must stay <= 6.5, got {}",
            snap.effective
        );

        // Extreme multi-source haste + % amp must still cap StatBlock[18] at <= 7.5 u/s.
        w.entities.status_mut(0).haste_until = tick + 80;
        w.entities[0].item_stats.move_speed_amp = 0.5;
        let capped = w.actor_move_speed_snapshot(0);
        let wire_stat18 = (capped.base + capped.flat_bonus) * (1. + capped.pct_amp);
        assert!(
            wire_stat18 <= 7.5,
            "StatBlock[18] wire speed must stay <= 7.5, got {wire_stat18}"
        );
        assert!(
            capped.effective <= 7.5,
            "effective speed without ActionSpeedBoost must stay <= 7.5, got {}",
            capped.effective
        );
    }

    #[test]
    fn blitz_minion_contact_cell_never_walks_backwards_to_passed_center() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(3, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        // Advance past Blitz prep so minions can act freely.
        w.tick = 20 * TICK_HZ;
        let ranged = w.blitz_state().unwrap().units.rows[0];
        let tank = w.blitz_state().unwrap().units.rows[2];
        let blue_idx = w.entities.len();
        w.spawn_lane_minion(0, ranged, Position { x: -7.14, y: 5.50 }, &mut Vec::new());
        let red_idx = w.entities.len();
        w.spawn_lane_minion(1, tank, Position { x: -2.50, y: 5.50 }, &mut Vec::new());
        // Blue ranged minion just walked right past -7.50 to -7.14.
        let red_id = w.entities[red_idx].id;
        w.entities.navigation_mut(blue_idx).walked = Some(crate::ecs::components::WalkStep {
            tick: w.tick - 1,
            origin: Position { x: -7.32, y: 5.50 },
            position: Position { x: -7.14, y: 5.50 },
            goal: Position { x: 0.0, y: 5.50 },
            route: crate::ecs::components::LaneStep(None),
        });
        w.order(blue_idx, Command::Attack(red_id)).unwrap();
        let before = w.entities.position(blue_idx);
        w.step();
        let after = w.entities.position(blue_idx);
        assert!(
            after.x >= before.x - 1e-4,
            "minion past cell center -7.50 must not reverse backwards: before={before:?} after={after:?}"
        );

        // Seed 20261131, tick 3466. A lead unit chases a hero behind its
        // wave. Steering slowed to 0.00054 units but did not turn around.
        let hero = 1;
        let chase = Position {
            x: 14.647957,
            y: 5.2800994,
        };
        w.entities.set_position(hero, chase);
        w.entities[hero].stats.speed = 0.;
        let lead = w.blitz_state().unwrap().units.rows[1];
        let walker = w.entities.len();
        let pivot = Position {
            x: 18.265202,
            y: 6.1270657,
        };
        w.spawn_lane_minion(0, lead, pivot, &mut Vec::new());
        assert_eq!(
            w.entities[walker].type_id,
            EntityTemplate::LeadMinion.as_raw()
        );
        let target = w.entities[hero].id;
        w.entities.navigation_mut(walker).walked = Some(crate::ecs::components::WalkStep {
            tick: w.tick,
            origin: Position {
                x: 18.26559,
                y: 6.1274347,
            },
            position: pivot,
            goal: chase,
            route: crate::ecs::components::LaneStep(Some((chase, Some(target)))),
        });
        w.order(walker, Command::Attack(target)).unwrap();
        for _ in 0..3 {
            w.step();
            assert!(w.entities.position(walker).dist(chase) <= pivot.dist(chase));
        }

        // A TankMinion chasing left whose target switches 180° right must pause its
        // turnaround window (10 ticks = 0.50s) before reversing direction.
        let mover = w.entities.len();
        w.spawn_lane_minion(0, tank, Position { x: -9.04, y: 1.50 }, &mut Vec::new());
        let right_target = w.entities.len();
        w.spawn_lane_minion(1, tank, Position { x: -6.50, y: 1.50 }, &mut Vec::new());
        w.entities[right_target].stats.speed = 0.0;
        let right_id = w.entities[right_target].id;
        w.entities.navigation_mut(mover).walked = Some(crate::ecs::components::WalkStep {
            tick: w.tick,
            origin: Position { x: -8.86, y: 1.50 },
            position: Position { x: -9.04, y: 1.50 },
            goal: Position { x: -10.50, y: 1.50 },
            route: crate::ecs::components::LaneStep(None),
        });
        w.order(mover, Command::Attack(right_id)).unwrap();
        let pivot = w.entities.position(mover);
        for _ in 0..10 {
            w.step();
            assert_eq!(
                w.entities.position(mover),
                pivot,
                "TankMinion must hold pivot during 0.50s turnaround before 180-deg reversal"
            );
        }
        w.step();
        assert!(
            w.entities.position(mover).x > pivot.x,
            "TankMinion must resume smoothly toward the new target after turnaround beat"
        );
    }

    #[test]
    fn secondary_resource_bar_initializes_spends_regens_and_resets_on_respawn() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(19, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Lance", data).unwrap();
        w.select_hero(1, "Blackfeather", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.entities.truncate(2);
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 4.0, y: 0.0 });
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.learn(0, AbilitySlot::A).unwrap();

        assert_eq!(w.actor_secondary_resource(1), Some((100.0, 100.0)));
        assert_eq!(w.actor_secondary_resource(2), Some((100.0, 100.0)));

        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 4.0, y: 0.0 }),
            },
        )
        .unwrap();
        let mut saw_spend = false;
        for _ in 0..5 {
            for ev in w.step() {
                if let Event::Progression(ProgressionEvent::SecondaryResource {
                    id: 1, delta, ..
                }) = ev
                    && delta < 0.0
                {
                    saw_spend = true;
                }
            }
        }
        assert!(
            saw_spend,
            "Lance A must emit negative SecondaryResource delta"
        );
        let (after_cast, max_stamina) = w.actor_secondary_resource(1).unwrap();
        assert!(after_cast < max_stamina);

        // Advance past Impale's 2.1 s pause and the next 100 ms pulse.
        let mut saw_regen = false;
        for _ in 0..(2 * TICK_HZ) {
            for ev in w.step() {
                if let Event::Progression(ProgressionEvent::SecondaryResource {
                    id: 1, delta, ..
                }) = ev
                    && delta > 0.0
                {
                    saw_regen = true;
                }
            }
        }
        assert!(
            saw_regen,
            "Lance Stamina must regenerate with SecondaryResource events"
        );
        assert!(w.actor_secondary_resource(1).unwrap().0 > after_cast);

        // Respawn resets Lance back to full 100/100 Stamina.
        w.entities.hero_kit_or_insert(0).resource = 10.0;
        w.entities.hero_kit_or_insert(0).resource_initialized = true;
        w.entities.set_hp(0, 0.0);
        w.entities.set_respawn(0, w.tick + 1);
        w.step();
        assert_eq!(w.actor_secondary_resource(1), Some((100.0, 100.0)));
    }

    #[test]
    fn aral_permanent_boot_speed_shares_the_walk_cap_with_flat_haste() {
        let mut world = World::from_data(23, 6, halcyon_data::GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.tick = 40 * TICK_HZ;
        world.entities.set_gold(0, 50_000);
        world.purchase(1, BasicItem::HalcyonChargers).unwrap();
        let tick = world.tick;
        let status = world.entities.status_mut(0);
        status.water_speed_bonus = Some(4.);
        status.water_speed_until = tick + TICK_HZ;
        let walk = world.actor_move_speed_snapshot(0);
        let declared = (walk.base + walk.flat_bonus) * (1. + walk.pct_amp);
        assert_eq!(walk.effective, MoveSpeedSnapshot::MAX_HERO_SPEED);
        assert!((declared + 0.5 - walk.effective).abs() < 1e-5);
        world
            .entities
            .status_mut(0)
            .slow_from(2, 0.5, tick + TICK_HZ, tick);
        let slowed = world.actor_move_speed_snapshot(0);
        assert_eq!(slowed.flat_bonus, walk.flat_bonus);
        assert!(slowed.effective < walk.effective);
    }

    #[test]
    fn aral_boot_grants_and_upgrades_never_add_replicated_stat18() {
        let data = halcyon_data::GameData::builtin();
        let aral = || {
            let mut w = World::from_data(23, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.use_aral_lane().unwrap();
            // Advance past the opening spawn-stage boost (`ARAL_STAGE_INITIAL_SPEED = 4.0`)
            // so `effective` isolates `StatBlock[18]` + permanent `bucket 0` boot speed.
            w.tick = 40 * TICK_HZ;
            w.entities.set_gold(0, 50_000);
            w
        };
        let expected_bucket0 = |item: BasicItem| match item {
            BasicItem::SprintBoots | BasicItem::TravelBoots | BasicItem::WarTreads => 0.3,
            BasicItem::JourneyBoots | BasicItem::HalcyonChargers => 0.5,
            _ => 0.0,
        };
        // Travel Boots consume the travel stacks (retail sends that -0.5), so compare against
        // the stacks: they are the only flat bonus a boot purchase may leave behind in
        // `StatBlock[18]`. Permanent boot speed lives in client-local `bucket 0`
        // (`ActionSpeedBoost` on buffs 274/275/276/277) and adds to `effective` outside `0x041C`.
        let assert_boot_speed = |w: &mut World, item: BasicItem| {
            w.purchase(1, item).unwrap();
            let snapshot = w.actor_move_speed_snapshot(0);
            let Layout::Aral { stage, .. } = &w.state.layout else {
                panic!("ARAL layout");
            };
            assert_eq!(snapshot.flat_bonus, stage.travel.speed(1), "{item:?}");
            assert_eq!(snapshot.pct_amp, 0., "{item:?}");
            assert!(
                (snapshot.effective
                    - (snapshot.base + snapshot.flat_bonus + expected_bucket0(item)))
                .abs()
                    < 1e-5,
                "{item:?}: {snapshot:?}"
            );
        };
        for item in [
            BasicItem::SprintBoots,
            BasicItem::TravelBoots,
            BasicItem::HalcyonChargers,
            BasicItem::WarTreads,
            BasicItem::JourneyBoots,
        ] {
            assert_boot_speed(&mut aral(), item);
        }
        for upgrade in [
            BasicItem::HalcyonChargers,
            BasicItem::WarTreads,
            BasicItem::JourneyBoots,
        ] {
            let mut w = aral();
            for item in [BasicItem::SprintBoots, BasicItem::TravelBoots, upgrade] {
                assert_boot_speed(&mut w, item);
            }
            assert_eq!(w.entities[0].item_stats.boot_speed, 0.5, "{upgrade:?}");
        }
        // Active boot sprint (`bucket 1`) stacks additively with passive boot speed (`bucket 0`)
        // per `libGameKindred.so 0xc9ee8c` (`fadd s1, s1, s3; fadd s0, s0, s1`).
        let mut w = aral();
        let bought = w.purchase(1, BasicItem::HalcyonChargers).unwrap();
        let before_sprint = w.actor_move_speed_snapshot(0);
        w.activate_item(0, bought.granted.instance, crate::ItemTarget::SelfCast)
            .unwrap();
        let during_sprint = w.actor_move_speed_snapshot(0);
        assert_eq!(during_sprint.flat_bonus, before_sprint.flat_bonus);
        assert!(
            (during_sprint.effective - (before_sprint.effective + 3.0)).abs() < 1e-4,
            "before={before_sprint:?} during={during_sprint:?}"
        );
    }

    #[test]
    fn rise_sprint_boots_use_bucket0_outside_stat18_while_fold_and_blitz_match_wire() {
        let data = halcyon_data::GameData::builtin();

        // 1. Sovereign's Rise (5v5): SprintBoots emits BUFF 274 (bucket 0 = +0.3, 0 StatBlock[18])
        //    matching retail c65272bb; upgrading to Travel/Journey moves onto StatBlock[18] cleanly.
        let mut rise = World::from_data(37, 10, data).unwrap();
        rise.use_sovereigns_rise_5v5(Some(data)).unwrap();
        rise.select_hero(0, "Ardan", data).unwrap();
        rise.entities.set_gold(0, 50_000);
        let shop_pos = rise.entities.position(0);
        let mid_pos = Position { x: 0.0, y: 0.0 };
        // Advance past opening homeguard and sample at mid-map (outside spawn homeguard).
        rise.tick = crate::maps::sovereigns_5v5::HOMEGUARD_MATCH_START_TICKS + 40;
        rise.entities.set_position(0, mid_pos);
        let bare = rise.actor_move_speed_snapshot(0);
        assert_eq!(bare.flat_bonus, 0.0);
        assert!((bare.effective - bare.base).abs() < 1e-5);

        rise.entities.set_position(0, shop_pos);
        let sprint = rise.purchase(1, BasicItem::SprintBoots).unwrap();
        rise.entities.set_position(0, mid_pos);
        let with_sprint = rise.actor_move_speed_snapshot(0);
        assert_eq!(
            with_sprint.flat_bonus, 0.0,
            "Rise SprintBoots (BUFF 274) must stay off StatBlock[18]: {with_sprint:?}"
        );
        assert!(
            (with_sprint.effective - (bare.base + 0.3)).abs() < 1e-5,
            "Rise SprintBoots must add +0.3 in bucket 0: {with_sprint:?}"
        );
        // Slows scale bucket 0 multiplicatively per libGameKindred.so 0xc9ee8c.
        let now = rise.tick;
        rise.entities.status_mut(0).slow_from(2, 0.5, now + 40, now);
        let slowed = rise.actor_move_speed_snapshot(0);
        assert_eq!(slowed.flat_bonus, 0.0);
        assert!(
            (slowed.effective - (bare.base + 0.3) * 0.5).abs() < 1e-5,
            "Rise SprintBoots bucket 0 must scale by pace: {slowed:?}"
        );
        rise.tick = now + 45;
        // Active SprintBoots sprint (+2.0 bucket 1) stacks additively with bucket 0 (+0.3).
        rise.activate_item(0, sprint.granted.instance, crate::ItemTarget::SelfCast)
            .unwrap();
        let sprinting = rise.actor_move_speed_snapshot(0);
        assert_eq!(sprinting.flat_bonus, 0.0);
        assert!(
            (sprinting.effective - (bare.base + 0.3 + 2.0)).abs() < 1e-4,
            "Rise SprintBoots active sprint must stack with bucket 0: {sprinting:?}"
        );
        rise.tick += 200;

        // Upgrading SprintBoots -> TravelBoots -> JourneyBoots cancels 274 and uses StatBlock[18].
        rise.entities.set_position(0, shop_pos);
        rise.purchase(1, BasicItem::TravelBoots).unwrap();
        rise.entities.set_position(0, mid_pos);
        let with_travel = rise.actor_move_speed_snapshot(0);
        assert!(
            (with_travel.flat_bonus - 0.8).abs() < 1e-4,
            "Rise TravelBoots carries +0.3 boot + +0.5 OOC travel in StatBlock[18]: {with_travel:?}"
        );
        assert!((with_travel.effective - (bare.base + 0.8)).abs() < 1e-4);

        rise.entities.set_position(0, shop_pos);
        rise.purchase(1, BasicItem::JourneyBoots).unwrap();
        rise.entities.set_position(0, mid_pos);
        let with_journey = rise.actor_move_speed_snapshot(0);
        assert!((with_journey.flat_bonus - 1.0).abs() < 1e-4);
        assert!((with_journey.effective - (bare.base + 1.0)).abs() < 1e-4);

        // Holding SprintBoots alongside JourneyBoots never double-counts (+0.3 bucket 0 + +0.2 flat = +0.5).
        rise.entities.set_position(0, shop_pos);
        rise.purchase(1, BasicItem::SprintBoots).unwrap();
        rise.entities.set_position(0, mid_pos);
        let both = rise.actor_move_speed_snapshot(0);
        assert!(
            (both.flat_bonus - 0.7).abs() < 1e-4,
            "Rise JourneyBoots + SprintBoots must split +0.2 flat (+0.5 travel) and +0.3 bucket 0: {both:?}"
        );
        assert!((both.effective - (bare.base + 1.0)).abs() < 1e-4);

        // 2. Halcyon Fold (3v3): emits no 274..277 controllers; permanent boot speed lives in StatBlock[18].
        let mut fold = World::from_data(38, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        fold.select_hero(0, "Ardan", data).unwrap();
        fold.use_halcyon_fold().unwrap();
        fold.entities.set_gold(0, 50_000);
        fold.purchase(1, BasicItem::SprintBoots).unwrap();
        let fold_sprint = fold.actor_move_speed_snapshot(0);
        assert!((fold_sprint.flat_bonus - 0.3).abs() < 1e-5);
        assert!((fold_sprint.effective - (fold_sprint.base + 0.3)).abs() < 1e-5);
        fold.purchase(1, BasicItem::JourneyBoots).unwrap();
        let fold_journey = fold.actor_move_speed_snapshot(0);
        assert!((fold_journey.flat_bonus - 1.0).abs() < 1e-4);
        assert!((fold_journey.effective - (fold_journey.base + 1.0)).abs() < 1e-4);
    }

    #[test]
    fn blitz_travel_steps_by_one_sixth_and_pursuit_skedaddle_stay_out_of_stat18() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(23, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Catherine", data).unwrap();
        w.select_hero(1, "Gwen", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();

        // Buying JourneyBoots during Standard Blitz prep follows the official 3-step +0.167
        // travel cadence (0 boot `0x041C[18]` in official `shadow-policy-visibility1128/reference`).
        let home = Position { x: -78.18, y: 0.88 };
        w.entities.set_position(0, home);
        let at_start_bare = w.actor_move_speed_snapshot(0);
        assert!(
            (at_start_bare.flat_bonus - (1.0 / 6.0)).abs() < 0.01,
            "Standard Blitz bare start flat_bonus must be 1 travel stack (+0.167), got {:?}",
            at_start_bare
        );
        w.purchase(1, BasicItem::JourneyBoots).unwrap();
        let with_boots = w.actor_move_speed_snapshot(0);
        assert!(
            (with_boots.flat_bonus - (1.0 / 6.0)).abs() < 0.01,
            "Standard Blitz JourneyBoots flat_bonus must stay on official 1/6 travel cadence, got {:?}",
            with_boots
        );

        // Advance past Blitz prep and spawn boost so Catherine can cast A freely.
        w.tick = crate::maps::blitz::BLITZ_PREP_TICKS
            + crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            + 1;
        w.entities.set_position(0, Position { x: -40.0, y: 4.5 });
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.learn(0, AbilitySlot::A).unwrap();
        let cath_before = w.actor_move_speed_snapshot(0);
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        w.step();
        w.step();
        let cath_after = w.actor_move_speed_snapshot(0);
        assert!(
            (cath_after.flat_bonus - cath_before.flat_bonus).abs() < 0.25,
            "Catherine A +2.75 must stay out of stat[18] flat_bonus: before={cath_before:?} after={cath_after:?}"
        );
        assert!(
            cath_after.effective >= cath_after.base + 2.7,
            "Catherine A effective walk speed must still include +2.75 ActionSpeedBoost: {cath_after:?}"
        );
    }

    #[test]
    fn ability_override_changed_tracks_recast_open_and_expiry_and_perk_queries() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(29, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Inara", data).unwrap();
        w.select_hero(1, "Alpha", data).unwrap();
        w.enable_builtin_hero_kits();
        w.entities.truncate(2);
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.entities.set_energy(0, 1000.0);
        w.entities.set_max_energy(0, 1000.0);
        w.learn(0, AbilitySlot::C).unwrap();

        assert!(w.alpha_reboot_ready(2));
        assert_eq!(w.actor_ability_recast_stage(1, AbilitySlot::C), None);

        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        let ev = w.step();
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::AbilityOverrideChanged {
                source: 1,
                slot: AbilitySlot::C,
                stage: 1,
                ..
            })
        )));
        assert!(
            w.actor_ability_recast_stage(1, AbilitySlot::C)
                .is_some_and(|(stage, rem)| stage == 1 && rem > 0.0)
        );

        // Second cast clears the override and emits stage=0.
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position { x: 4.0, y: 0.0 }),
            },
        )
        .unwrap();
        let ev2 = w.step();
        assert!(ev2.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::AbilityOverrideChanged {
                source: 1,
                slot: AbilitySlot::C,
                stage: 0,
                ..
            })
        )));
        assert_eq!(w.actor_ability_recast_stage(1, AbilitySlot::C), None);
    }

    #[test]
    fn melee_basic_attack_uses_real_swing_windup_and_supports_mid_swing_cancel() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(42, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Lance", data).unwrap();
        w.select_hero(1, "Glaive", data).unwrap();
        w.use_blitz().unwrap();
        // Park seats 2..6 out of combat while keeping map crystals alive so the match stays active.
        for seat in 2..6 {
            w.entities.set_hp(seat, 0.0);
            w.entities.set_respawn(seat, 10_000);
        }
        w.tick = 16 * TICK_HZ;
        assert!(
            w.entities[0].stats.range >= 4.0,
            "Lance has extended spear melee reach (4.5) and must still use melee swing windup"
        );
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 1.5, y: 0.0 });
        w.entities.set_hp(1, 2000.0);
        w.entities.set_max_hp(1, 2000.0);
        // Refresh team visibility at the dueling positions before issuing Attack.
        w.step();

        // Swing 1: Lance attacks Glaive -> swing starts without 0ms instant damage,
        // then lands damage exactly `windup_ticks` later with no duplicate Attack.
        w.command(1, Command::Attack(2)).unwrap();
        let mut swing_start_tick = None;
        let mut windup_ticks = 0;
        let mut impact_tick = None;
        let mut attack_events = 0;
        for _ in 0..12 {
            let evs = w.step();
            let now = w.tick;
            for ev in &evs {
                match ev {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    }) => attack_events += 1,
                    Event::Combat(CombatEvent::AttackSwingStarted {
                        source: 1,
                        target: 2,
                        windup_ticks: wt,
                    }) => {
                        swing_start_tick = Some(now);
                        windup_ticks = *wt;
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        ..
                    }) if *amount > 0.0 => {
                        impact_tick = Some(now);
                    }
                    _ => {}
                }
            }
            if impact_tick.is_some() {
                break;
            }
        }
        let start = swing_start_tick.expect("Lance melee swing must emit AttackSwingStarted");
        let impact = impact_tick.expect("Lance melee swing must land Damage after windup");
        assert!(
            (3..=6).contains(&windup_ticks),
            "expected melee windup in 3..=6 ticks, got {windup_ticks}"
        );
        assert_eq!(
            impact - start,
            windup_ticks,
            "melee Damage must land exactly windup_ticks after AttackSwingStarted (never 0ms)"
        );
        assert_eq!(
            attack_events, 1,
            "melee swing must emit exactly one Attack event on windup start"
        );

        // Swing 2: Move away mid-swing -> emits AttackSwingCancelled and deals ZERO damage.
        w.entities.combat_clock_mut(0).next_attack = 0;
        let hp_before = w.entities.hp(1);
        w.command(1, Command::Attack(2)).unwrap();
        let mut started = false;
        for _ in 0..6 {
            let evs = w.step();
            if evs.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::AttackSwingStarted {
                        source: 1,
                        target: 2,
                        ..
                    })
                )
            }) {
                started = true;
                break;
            }
        }
        assert!(started, "second melee swing must start");
        w.command(1, Command::MoveTo(Position { x: -10.0, y: 0.0 }))
            .unwrap();
        let mut cancelled = false;
        let mut dealt_damage = false;
        for _ in 0..8 {
            for ev in w.step() {
                match ev {
                    Event::Combat(CombatEvent::AttackSwingCancelled {
                        source: 1,
                        target: 2,
                    }) => cancelled = true,
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        ..
                    }) => dealt_damage = true,
                    _ => {}
                }
            }
        }
        assert!(
            cancelled,
            "moving away mid-swing must emit AttackSwingCancelled"
        );
        assert!(
            !dealt_damage,
            "cancelled melee swing must not deal basic attack damage"
        );
        assert!(
            w.entities.hp(1) >= hp_before,
            "cancelled melee swing must not reduce target HP (hp={} before={hp_before})",
            w.entities.hp(1)
        );
    }

    #[test]
    fn heal_kind_classifies_passive_regen_item_hot_lifesteal_and_ability() {
        let mut w = World::new(7, 2);
        w.entities.set_max_hp(0, 1000.0);
        w.entities.set_hp(0, 400.0);
        let mut evs = Vec::new();

        w.heal_regeneration(0, 5.0, &mut evs);
        w.heal(1, 0, 50.0, &mut evs);
        w.heal_with_kind(1, 0, 20.0, crate::HealKind::Lifesteal, &mut evs);
        w.heal_with_kind(1, 0, 30.0, crate::HealKind::Item, &mut evs);

        let kinds: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                Event::Combat(CombatEvent::Heal { kind, .. }) => Some(*kind),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                crate::HealKind::PassiveRegen,
                crate::HealKind::Ability,
                crate::HealKind::Lifesteal,
                crate::HealKind::Item,
            ]
        );
        assert!(crate::HealKind::PassiveRegen.is_continuous_regen());
        assert!(!crate::HealKind::Fountain.is_continuous_regen());
        assert!(crate::HealKind::ItemOverTime.is_continuous_regen());
        assert!(!crate::HealKind::Ability.is_continuous_regen());
        assert!(!crate::HealKind::Lifesteal.is_continuous_regen());
        assert!(!crate::HealKind::Item.is_continuous_regen());

        // The ARAL starter heals in discrete pulses. Its actual recovery
        // feeds the combat ledger separately from the native operand.
        let data = halcyon_data::GameData::builtin();
        let mut w_flask = World::from_data(7, 6, data).unwrap();
        w_flask.use_six_human_roster().unwrap();
        w_flask.use_aral_lane().unwrap();
        w_flask.entities.truncate(1);
        w_flask
            .entities
            .set_position(0, Position { x: 60.0, y: 20.0 });
        w_flask.entities.set_max_hp(0, 1000.0);
        w_flask.entities.set_hp(0, 400.0);
        w_flask
            .command(1, Command::ActivateHealingFlask { instance: 2000 })
            .unwrap();
        let step_evs: Vec<_> = (0..TICK_HZ * 3 / 10).flat_map(|_| w_flask.step()).collect();
        assert!(step_evs.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Heal {
                source: 1,
                target: 1,
                kind: crate::HealKind::FlaskPulse,
                ..
            })
        )));
    }

    #[test]
    fn aral_disables_recall_and_locks_shop_after_leaving_spawn_until_death() {
        let mut w = World::new(11, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 5000);
        let home = w.entities.position(0);

        // 1. Recall is strictly disabled in ARAL.
        assert_eq!(
            w.command(1, Command::Recall),
            Err("recall disabled in ARAL")
        );

        // 2. Living ARAL hero CAN buy before leaving spawn.
        let first = w.purchase(1, BasicItem::WeaponBlade).unwrap().granted;
        assert!(w.at_item_shop(0));

        // 3. After stepping out of spawn alive, walking back to spawn STILL locks the shop.
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.step();
        w.entities.set_position(0, home);
        assert!(
            !w.at_item_shop(0),
            "ARAL hero returning to spawn alive must remain shop-locked"
        );
        assert_eq!(
            w.purchase(1, BasicItem::CrystalBit),
            Err("outside base shop")
        );
        assert_eq!(w.sell_item(1, first.instance), Err("outside base shop"));

        // 4. While dead, ARAL hero CAN buy and sell anywhere on the map.
        w.entities.set_hp(0, 0.0);
        w.entities.set_respawn(0, w.tick + 2);
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        assert!(w.purchase(1, BasicItem::CrystalBit).is_ok());

        // 5. After respawning back on spawn pad, shop unlocks again until next departure.
        for _ in 0..3 {
            w.step();
        }
        assert!(w.entities.hp(0) > 0.0);
        assert!(
            w.at_item_shop(0),
            "ARAL hero must be able to shop again immediately after respawn"
        );
        assert!(w.purchase(1, BasicItem::SwiftShooter).is_ok());
    }

    #[test]
    fn move_speed_cap_never_inflates_flat_bonus_under_percentage_slow() {
        let mut w = World::new(13, 2);
        w.entities[0].stats.speed = 4.0;
        // Stack large flat bonus (+5.06) while simultaneously slowed by -25% (mult = 0.75).
        w.entities[0].item_stats.boot_speed = 5.06;
        let until = w.tick + 40;
        {
            let status = w.entities.status_mut(0);
            status.slow_from(2, 0.75, until, 0);
        }
        let snap = w.actor_move_speed_snapshot(0);
        assert!(
            snap.base + snap.flat_bonus <= 7.5 + 1e-5,
            "base + flat_bonus must stay <= 7.5 even under slow so mid-tick StatBlock[18] never spikes: {snap:?}"
        );
        assert!(
            snap.effective <= 7.5 + 1e-5,
            "effective speed must remain <= 7.5: {snap:?}"
        );
    }

    #[test]
    fn fountain_pulses_official_5_4_pct_every_6_ticks_and_recall_grants_25_pct_burst() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(41, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Lance", data).unwrap();
        w.use_blitz().unwrap();
        // Stand at (-72.4, -0.1) (5.9u from pad center — within expanded 8.0u base fountain).
        w.entities.set_position(0, Position { x: -72.4, y: -0.1 });
        w.entities.set_max_hp(0, 2000.0);
        w.entities.set_hp(0, 500.0);
        w.entities.set_max_energy(0, 500.0);
        w.entities.set_energy(0, 100.0);

        let mut fountain_heals = Vec::new();
        let mut energy_restores = Vec::new();
        for _ in 0..12 {
            for ev in w.step() {
                match ev {
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target: 1,
                        amount,
                        kind: crate::HealKind::Fountain,
                        ..
                    }) => fountain_heals.push((w.tick, amount)),
                    Event::Progression(ProgressionEvent::EnergyRestored {
                        id: 1, amount, ..
                    }) => energy_restores.push((w.tick, amount)),
                    _ => {}
                }
            }
        }
        assert_eq!(fountain_heals.len(), 2, "expected 2 pulses across 12 ticks");
        assert_eq!(fountain_heals[0].0, 6);
        assert_eq!(fountain_heals[1].0, 12);
        assert!(
            (fountain_heals[0].1 - 108.0).abs() < 0.5,
            "expected +5.4% of 2000 HP (= 108.0), got {}",
            fountain_heals[0].1
        );
        assert_eq!(energy_restores.len(), 2);
        assert!(
            (energy_restores[0].1 - 27.0).abs() < 0.5,
            "expected +5.4% of 500 energy (= 27.0), got {}",
            energy_restores[0].1
        );

        // Recall completion grants immediate +25% max HP and +25% max Energy burst.
        w.tick = 16 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_hp(0, 400.0);
        w.entities.set_energy(0, 100.0);
        w.command(1, Command::Recall).unwrap();
        let mut recall_burst_hp = 0.0;
        let mut recall_burst_en = 0.0;
        for _ in 0..90 {
            let evs = w.step();
            if evs.iter().any(|e| {
                matches!(
                    e,
                    Event::Lifecycle(LifecycleEvent::RecallComplete { id: 1, .. })
                )
            }) {
                for e in &evs {
                    match e {
                        Event::Combat(CombatEvent::Heal {
                            target: 1,
                            amount,
                            kind: crate::HealKind::Fountain,
                            ..
                        }) => recall_burst_hp += *amount,
                        Event::Progression(ProgressionEvent::EnergyRestored {
                            id: 1,
                            amount,
                            ..
                        }) => recall_burst_en += *amount,
                        _ => {}
                    }
                }
                break;
            }
        }
        assert!(
            recall_burst_hp >= 500.0 - 0.5,
            "expected >= +25% max HP recall burst (500.0), got {recall_burst_hp}"
        );
        assert!(
            recall_burst_en >= 125.0 - 0.5,
            "expected >= +25% max Energy recall burst (125.0), got {recall_burst_en}"
        );
    }

    #[test]
    fn ranged_empowered_basic_attack_defers_kit_bonus_damage_until_projectile_arrival() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(43, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "SAW", data).unwrap();
        w.select_hero(1, "Lance", data).unwrap();
        w.use_blitz().unwrap();
        for seat in 2..6 {
            w.entities.set_hp(seat, 0.0);
            w.entities.set_respawn(seat, 10_000);
        }
        w.tick = 16 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 5.0, y: 0.0 });
        w.entities.set_max_hp(1, 3000.0);
        w.entities.set_hp(1, 3000.0);
        w.step();

        // Empower SAW's next basic attack (simulating SAW C Mad Cannon shell).
        let emp_until = w.tick + 200;
        {
            let kit = w.entities.hero_kit_or_insert(0);
            kit.empowered_attacks = 1;
            kit.empowered_until = emp_until;
            kit.empowered_bonus_damage = 320.0;
            kit.empowered_is_crystal = true;
        }
        w.command(1, Command::Attack(2)).unwrap();
        let mut launch_tick = None;
        let mut damage_ticks = Vec::new();
        for _ in 0..15 {
            let evs = w.step();
            let now = w.tick;
            for ev in &evs {
                match ev {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        projectile: Some(_),
                    }) => {
                        launch_tick = Some(now);
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        ..
                    }) if *amount > 0.0 => {
                        damage_ticks.push((now, *amount));
                    }
                    _ => {}
                }
            }
            if damage_ticks.len() >= 2 {
                break;
            }
        }
        let launched = launch_tick.expect("SAW ranged shot must launch projectile");
        assert!(
            damage_ticks.len() >= 2,
            "expected both basic + empowered crystal damage on arrival, got {damage_ticks:?}"
        );
        for &(t, amt) in &damage_ticks {
            assert!(
                t > launched,
                "ranged empowered basic attack must NOT deal 0ms damage at launch tick {launched} (got {amt} at tick {t})"
            );
        }
    }

    #[test]
    fn channel_beam_emits_channel_pulse_cancels_on_interrupt_and_blocks_ai_self_interrupt() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(44, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "SAW", data).unwrap();
        w.select_hero(1, "Lance", data).unwrap();
        w.use_blitz().unwrap();
        for seat in 2..6 {
            w.entities.set_hp(seat, 0.0);
            w.entities.set_respawn(seat, 10_000);
        }
        w.tick = 16 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 4.5, y: 0.0 });
        w.entities.set_max_hp(1, 3000.0);
        w.entities.set_hp(1, 3000.0);
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 6);
        w.entities.set_energy(0, 1000.0);
        w.entities.set_max_energy(0, 1000.0);
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        w.step();

        // Cast SAW B (Suppressing Fire ChannelBeam).
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 5.0, y: 0.0 }),
            },
        )
        .unwrap();
        let mut pulses = 0;
        for _ in 0..16 {
            let evs = w.step();
            pulses += evs
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::ChannelPulse {
                            source: 1,
                            slot: AbilitySlot::B,
                            ..
                        })
                    )
                })
                .count();
            if pulses > 0 {
                break;
            }
        }
        assert!(pulses > 0, "SAW B ChannelBeam must emit ChannelPulse");
        assert!(w.has_active_locked_channel_beam(1));
        assert_eq!(
            w.decide(0),
            Command::Stop,
            "AI must not self-interrupt an active locked ChannelBeam"
        );

        // Moving cancels the locked ChannelBeam immediately and prevents further beam damage.
        w.command(1, Command::MoveTo(Position { x: -5.0, y: 0.0 }))
            .unwrap();
        let mut cancelled = false;
        let mut post_cancel_damage = 0;
        for _ in 0..20 {
            for ev in w.step() {
                match ev {
                    Event::Combat(CombatEvent::CastCancelled {
                        source: 1,
                        slot: AbilitySlot::B,
                    }) => cancelled = true,
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        ..
                    }) => post_cancel_damage += 1,
                    _ => {}
                }
            }
        }
        assert!(
            cancelled,
            "interrupting locked ChannelBeam with MoveTo must emit CastCancelled"
        );
        assert_eq!(
            post_cancel_damage, 0,
            "cancelled ChannelBeam must deal zero further damage"
        );
    }

    #[test]
    fn remote_neutrals_schedule_launch_delay_and_flight_ticks() {
        let mut blitz = World::new(45, 6);
        blitz.use_six_human_roster().unwrap();
        blitz.use_blitz().unwrap();
        let victim = blitz.entities[0].clone();
        for tpl in [
            EntityTemplate::BlitzMiddleSentry,
            EntityTemplate::BlitzAllySentry,
            EntityTemplate::HfGoldMiner,
            EntityTemplate::HfCrystalMiner,
        ] {
            let mut neutral = victim.clone();
            neutral.id = 900;
            neutral.team = 2;
            neutral.kind = Kind::Neutral;
            neutral.type_id = tpl.as_raw();
            neutral.stats.range = 5.0;
            assert_eq!(blitz.npc_launch_delay(&neutral, &victim), Some(6));
        }

        let mut melee_neutral = victim.clone();
        melee_neutral.id = 901;
        melee_neutral.team = 2;
        melee_neutral.kind = Kind::Neutral;
        melee_neutral.type_id = EntityTemplate::HfElderTreant.as_raw();
        melee_neutral.stats.range = 2.7;
        assert_eq!(blitz.npc_launch_delay(&melee_neutral, &victim), None);

        let mut solo = World::new(46, 10);
        solo.use_solo_mid_lane().unwrap();
        let hero_victim = solo.entities[0].clone();
        for (tpl, range) in [
            (EntityTemplate::Ghostwing, 9.0),
            (EntityTemplate::BlackclawUncaptured, 4.0),
        ] {
            let mut boss = hero_victim.clone();
            boss.id = 902;
            boss.team = 2;
            boss.kind = Kind::Neutral;
            boss.type_id = tpl.as_raw();
            boss.stats.range = range;
            assert_eq!(solo.npc_launch_delay(&boss, &hero_victim), Some(6));
        }
    }

    #[test]
    fn sprint5_hero_stat_layers_and_alpha_alt_hp_match_official_lv9_and_items() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(501, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Ringo", data).unwrap();
        w.select_hero(1, "Alpha", data).unwrap();
        w.use_blitz().unwrap();
        let store = halcyon_data::items::StoreSettings::BlitzStandard;
        w.use_catalog_store(store);
        w.use_item_store(data.store_for_settings(store.key()).unwrap());
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();

        let base = w.hero_stat_layers(0);
        assert!((base.max_hp - 1724.12).abs() < 0.05, "{base:?}");
        assert!((base.max_energy - 347.0).abs() < 0.05, "{base:?}");
        assert!((base.wp - 122.0).abs() < 0.05, "{base:?}");
        assert!((base.armor - 61.368).abs() < 0.05, "{base:?}");
        assert!((base.shield - 45.456).abs() < 0.05, "{base:?}");
        assert!((base.attack_speed - 1.264).abs() < 0.002, "{base:?}");
        assert_eq!(base.crit_damage, 0.5);
        assert_eq!(base.wp_bonus, 0.0);
        assert_eq!(base.armor_bonus, 0.0);
        assert_eq!(base.shield_bonus, 0.0);
        assert_eq!(base.cp_bonus, 0.0);
        assert_eq!(base.cdr, 0.0);

        w.entities.set_gold(0, 50_000);
        w.purchase(1, BasicItem::Sorrowblade).unwrap();
        w.purchase(1, BasicItem::MetalJacket).unwrap();
        w.purchase(1, BasicItem::Aegis).unwrap();
        w.purchase(1, BasicItem::Clockwork).unwrap();
        w.purchase(1, BasicItem::TyrantsMonocle).unwrap();

        let geared = w.hero_stat_layers(0);
        assert!((geared.max_hp - base.max_hp).abs() < 0.01);
        assert!((geared.wp - base.wp).abs() < 0.01);
        assert!((geared.armor - base.armor).abs() < 0.01);
        assert!((geared.shield - base.shield).abs() < 0.01);
        assert!((geared.max_hp_bonus - 200.0).abs() < 0.1, "{geared:?}");
        assert!((geared.wp_bonus - 180.0).abs() < 0.1, "{geared:?}");
        assert!((geared.armor_bonus - 140.0).abs() < 0.1, "{geared:?}");
        assert!((geared.shield_bonus - 45.0).abs() < 0.1, "{geared:?}");
        assert!((geared.cp_bonus - 30.0).abs() < 0.1, "{geared:?}");
        assert!((geared.max_energy_bonus - 400.0).abs() < 0.1, "{geared:?}");
        assert!((geared.cdr - 0.20).abs() < 1e-4, "{geared:?}");
        assert!((geared.crit_chance - 0.35).abs() < 1e-4, "{geared:?}");
        assert!((geared.crit_damage_bonus - 0.15).abs() < 1e-4, "{geared:?}");

        assert_eq!(w.actor_alt_hp(1), None);
        let (cur_alt, max_alt) = w.actor_alt_hp(2).expect("Alpha must expose alt_hp pool");
        let expected_lv9_reboot = 600.0 + 2000.0 * 8.0 / 11.0;
        assert!((max_alt - expected_lv9_reboot).abs() < 0.05, "{max_alt}");
        assert!((cur_alt - max_alt).abs() < 0.05);
    }

    #[test]
    fn sprint5_linear_cdr_35_cap_and_stat308_attack_speed_formula() {
        assert!((crate::combat::apply_linear_cdr(85.0, 0.25) - 63.75).abs() < 1e-4);
        assert!((crate::combat::apply_linear_cdr(85.0, 0.35) - 55.25).abs() < 1e-4);
        assert!((crate::combat::apply_linear_cdr(85.0, 0.60) - 55.25).abs() < 1e-4);

        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(502, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Grace", data).unwrap();
        w.select_hero(1, "Lance", data).unwrap();
        w.select_hero(2, "Ringo", data).unwrap();
        w.enable_builtin_hero_kits();

        // Grace has stat_308 = 0.50: at +1.0 AS (total 2.0), scaled = 17/2 = 8.5,
        // final = 17*0.5 + 8.5*0.5 = 12.75 -> 13 ticks (vs 9 ticks for 1.0 weight).
        assert_eq!(w.basic_attack_interval(0, 1.0), 13);
        // Lance has attack_delay_312 = 0.6s (+6 ticks -> base 23) and stat_308 = 0.75.
        assert_eq!(w.basic_attack_interval(1, 0.0), 23);
        assert_eq!(w.basic_attack_interval(1, 1.0), 15);
        // Ringo has stat_308 = 1.0 and 0.10s (2 tick) floor at extreme AS.
        assert_eq!(w.basic_attack_interval(2, 20.0), 2);
    }

    #[test]
    fn sprint5_turret_damage_ramps_1_1625_225_and_backdoor_protects() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(503, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Baron", data).unwrap();
        w.select_hero(2, "Ringo", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        for i in 0..6 {
            w.entities[i].bot = false;
        }
        let tower_idx = w
            .entities
            .iter()
            .enumerate()
            .find(|&(i, e)| e.kind == Kind::Tower && e.team == 1 && w.is_outer_tower(i))
            .map(|(i, _)| i)
            .unwrap();
        let tower_id = w.entities[tower_idx].id;
        let tower_pos = w.entities.position(tower_idx);

        // Backdoor active without enemy minions in range: Weapon damage reduced by 65% (0.35x).
        assert!(w.turret_backdoor_active(tower_idx));
        let hp_before = w.entities.hp(tower_idx);
        let mut ev = Vec::new();
        w.hurt(1, 0, tower_idx, 100.0, DamageSchool::Weapon, &mut ev);
        let bd_loss = hp_before - w.entities.hp(tower_idx);
        assert!((bd_loss - 35.0).abs() < 0.05, "expected 35.0 got {bd_loss}");

        // Move an enemy minion into turret range -> backdoor drops, full 100.0 damage lands.
        let m_stats = w.blitz_state().unwrap().units.rows[2];
        w.spawn_lane_minion(
            0,
            m_stats,
            Position {
                x: tower_pos.x - 3.0,
                y: tower_pos.y,
            },
            &mut ev,
        );
        assert!(!w.turret_backdoor_active(tower_idx));
        let hp_before2 = w.entities.hp(tower_idx);
        w.hurt(1, 0, tower_idx, 100.0, DamageSchool::Weapon, &mut ev);
        assert!((hp_before2 - w.entities.hp(tower_idx) - 100.0).abs() < 0.05);
        // Remove minion and verify 4 consecutive turret shots on heroes ramp 1.0 -> 1.625 -> 2.25 -> 2.25.
        let m_idx = w.entities.len() - 1;
        w.entities.set_hp(m_idx, 0.0);
        w.entities.set_max_hp(0, 10_000.0);
        w.entities.set_hp(0, 10_000.0);
        w.entities.set_position(
            0,
            Position {
                x: tower_pos.x - 4.0,
                y: tower_pos.y,
            },
        );
        w.order(tower_idx, Command::Attack(1)).unwrap();

        let mut shots = Vec::new();
        for _ in 0..160 {
            for event in w.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) = event
                    && source == tower_id
                    && target == 1
                {
                    shots.push(amount);
                }
            }
            if shots.len() >= 4 {
                break;
            }
        }
        assert!(shots.len() >= 4, "expected >=4 turret shots, got {shots:?}");
        assert!((shots[1] / shots[0] - 1.625).abs() < 0.02, "{shots:?}");
        assert!((shots[2] / shots[0] - 2.250).abs() < 0.02, "{shots:?}");
        assert!((shots[3] / shots[0] - 2.250).abs() < 0.02, "{shots:?}");
    }

    #[test]
    fn legacy_solo_turret_ramps_and_resets_only_after_projectile_release() {
        // A hero dying between the attack play and its projectile must
        // leave the next hero at 1x. An in-flight shot still counts.
        for (first_kind, released, ramped) in [
            (Kind::Hero, false, false),
            (Kind::Hero, true, true),
            (Kind::Minion, false, true),
            (Kind::Minion, true, false),
        ] {
            let data = GameData::builtin();
            let mut w = World::from_data(604, 10, data).unwrap();
            w.use_solo_mid_lane().unwrap();
            w.install_map_data(data).unwrap();
            w.tick = crate::SOVEREIGNS_5V5_PREP_TICKS + 1;
            let team = w.entities[0].team;
            let tower = w
                .entities
                .iter()
                .position(|e| {
                    e.team != team && e.type_id == EntityTemplate::ArmoryTurret5v5.as_raw()
                })
                .unwrap();
            let turret = w.entities[tower].id;
            let mut pos = w.entities.position(tower);
            pos.x -= 3.;
            let victim = w.entities[0].id;
            let first = if first_kind == Kind::Minion {
                // A non-hero release would break an existing hero streak.
                let now = w.tick;
                w.entities
                    .combat_clock_mut(tower)
                    .record_turret_shot(Kind::Hero, now);
                w.spawn_with_stats(team, Kind::Minion, w.stats[0], pos, false)
            } else {
                w.entities
                    .iter()
                    .find(|e| e.kind == Kind::Hero && e.team == team && e.id != victim)
                    .unwrap()
                    .id
            };
            let first_idx = w.index(first).unwrap();
            w.entities.set_position(first_idx, pos);
            w.order(tower, Command::Attack(first)).unwrap();
            let mut started = false;
            let mut fired = false;
            let mut switched = false;
            let mut hits = Vec::new();
            for _ in 0..5 * TICK_HZ {
                for event in w.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack { source, target, .. })
                            if source == turret && target == first =>
                        {
                            started = true
                        }
                        Event::Combat(CombatEvent::NpcProjectile { source, target, .. })
                            if source == turret && target == first =>
                        {
                            fired = true
                        }
                        Event::Combat(CombatEvent::Damage {
                            source,
                            target,
                            amount,
                            ..
                        }) if source == turret && target == victim => hits.push(amount),
                        _ => {}
                    }
                }
                if !switched && started && fired == released {
                    switched = true;
                    w.entities.set_hp(first_idx, 0.);
                    w.entities.set_respawn(first_idx, w.tick + 10 * TICK_HZ);
                    w.entities.set_position(0, pos);
                    w.entities.set_max_hp(0, 10_000.);
                    w.entities.set_hp(0, 10_000.);
                    w.order(tower, Command::Attack(victim)).unwrap();
                }
                if hits.len() == 3 {
                    break;
                }
            }
            assert!(switched);
            assert_eq!(fired, released, "{first_kind:?}");
            assert_eq!(hits.len(), 3);
            let base = hits[2] / 2.25;
            assert!(
                (hits[0] / base - if ramped { 1.625 } else { 1. }).abs() < 0.001,
                "{hits:?}"
            );
            assert!(
                (hits[1] / base - if ramped { 2.25 } else { 1.625 }).abs() < 0.001,
                "{hits:?}"
            );
        }
    }

    #[test]
    fn sprint5_item_ability_and_1hz_mana_regen_calibrations() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(504, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Kestrel", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.select_hero(2, "Lance", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        for i in 0..6 {
            w.entities[i].bot = false;
        }

        // Aftershock vamp is official 0.50.
        assert!((w.shop.effect_rules.passive.aftershock_vamp - 0.50).abs() < 1e-5);

        // Tornado Trigger proc scales +10% of base move speed (not flat +0.1).
        let base_ms = w.entities[0].stats.speed;
        let t0 = w.tick;
        let rt = w.entities.item_runtime_or_insert(0);
        rt.tornado_ms_bonus = 0.1;
        rt.tornado_ms_until = t0 + 24;
        let active_ms = crate::items::actives::item_active_move_speed(
            base_ms,
            w.entities.item_runtime(0),
            w.tick,
        );
        assert!((active_ms - 0.1 * base_ms).abs() < 1e-4, "{active_ms}");

        // At level 9, each 300 ms pulse is 6% of the table's 400 heal.
        let mut aral = World::from_data(505, 6, data).unwrap();
        aral.use_six_human_roster().unwrap();
        aral.use_aral_lane().unwrap();
        aral.entities.set_level(0, 9);
        aral.entities.set_hp(0, 100.0);
        let flask_id = aral.flask_instance(0).unwrap();
        aral.activate_healing_flask(1, flask_id).unwrap();
        let status = aral.entities.status(0);
        assert!(
            (status.flask_barrier - 395.0).abs() < 0.1,
            "{}",
            status.flask_barrier
        );
        assert!((0..TICK_HZ * 3 / 10).flat_map(|_| aral.step()).any(|e| {
            matches!(
                e,
                Event::Item(ItemEvent::FlaskPulse {
                    actor: 1,
                    heal: 24.,
                    ..
                })
            )
        }));

        // 1 Hz natural mana regen emits EnergyRestored for mana hero (Ringo) below max,
        // and stays silent for non-mana hero (Lance Stamina).
        w.entities.set_energy(1, 100.0);
        w.entities.set_energy(2, 10.0);
        let mut ringo_mana_events = 0usize;
        let mut lance_mana_events = 0usize;
        for _ in 0..TICK_HZ {
            for ev in w.step() {
                if let Event::Progression(ProgressionEvent::EnergyRestored { id, .. }) = ev {
                    if id == 2 {
                        ringo_mana_events += 1;
                    } else if id == 3 {
                        lance_mana_events += 1;
                    }
                }
            }
        }
        assert!(
            ringo_mana_events >= 1,
            "mana hero must emit 1 Hz EnergyRestored"
        );
        assert_eq!(
            lance_mana_events, 0,
            "Stamina hero must not emit mana EnergyRestored"
        );

        // Kestrel C scales on bonus_wp (1.4x) rather than total_wp.
        let mut kw = World::from_data(506, 6, data).unwrap();
        kw.use_six_human_roster().unwrap();
        kw.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        kw.select_hero(0, "Kestrel", data).unwrap();
        kw.select_hero(1, "Baron", data).unwrap();
        kw.use_blitz().unwrap();
        kw.install_map_data(data).unwrap();
        kw.enable_builtin_hero_kits();
        for i in 0..6 {
            kw.entities[i].bot = false;
        }
        kw.entities.set_gold(0, 10_000);
        kw.purchase(1, BasicItem::Sorrowblade).unwrap();
        kw.tick = 16 * TICK_HZ;
        kw.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        kw.entities.set_position(1, Position { x: 6.0, y: 0.0 });
        kw.entities[1].stats.armor = 57.1;
        kw.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        kw.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position { x: 10.0, y: 0.0 }),
            },
        )
        .unwrap();
        let mut hit = None;
        for _ in 0..40 {
            for ev in kw.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount,
                    ..
                }) = ev
                {
                    hit = Some(amount);
                }
            }
        }
        let dmg = hit.expect("Kestrel C must hit Baron");
        // (600 + 120*1.4) * 100 / 157.1 = 488.86 (vs old ~599 with total WP).
        assert!((dmg - 488.86).abs() < 3.0, "expected ~488.86, got {dmg}");
    }

    #[test]
    fn sprint5_four_mode_economy_xp_respawn_and_non_hero_rules() {
        let data = halcyon_data::GameData::builtin();

        // 1. Blitz: 0g/0XP hero kill, 12.0s constant respawn, 0.75 ambient lane gold, capLv=6.
        let mut blitz = World::from_data(507, 6, data).unwrap();
        blitz.use_six_human_roster().unwrap();
        blitz.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        blitz.use_blitz().unwrap();
        blitz.install_map_data(data).unwrap();
        let gold_before = blitz.entities.gold(0);
        let xp_before = blitz.entities.xp(0);
        let mut ev = Vec::new();
        blitz.hurt(1, 0, 1, 50_000.0, DamageSchool::True, &mut ev);
        assert_eq!(blitz.entities.gold(0), gold_before);
        assert_eq!(blitz.entities.xp(0), xp_before);
        assert_eq!(blitz.respawn_seconds(2), Some(12.0));
        assert_eq!(
            crate::maps::blitz::respawn_ticks(crate::maps::blitz::BlitzVariant::Revamp),
            80
        );

        // 2. 3v3 Halcyon Fold: 6g/s passive, 1.0 XP/s passive, HF_Minion_* stats & 4.5 ms.
        let mut fold = World::from_data(508, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.use_halcyon_fold().unwrap();
        fold.install_map_data(data).unwrap();
        let f_units = fold.halcyon_fold_state().unwrap().units.rows;
        assert!((f_units[0].hp - 475.0).abs() < 0.1);
        assert!((f_units[1].hp - 880.0).abs() < 0.1);
        assert!((f_units[2].hp - 575.0).abs() < 0.1);
        assert!((f_units[0].speed - 4.5).abs() < 0.01);
        assert_eq!(fold.native_xp_required(1), Some(68.0));
        assert_eq!(fold.native_xp_required(2), Some(84.0));
        fold.tick = 35 * TICK_HZ;
        let g0 = fold.entities.gold(0);
        let x0 = fold.entities.xp(0);
        fold.native_passive_income(&mut ev);
        assert_eq!(fold.entities.gold(0) - g0, 6);
        assert!((fold.entities.xp(0) - x0 - 1.0).abs() < 1e-4);

        // 3. ARAL: turret armor/shield = 32, respawn 10s -> 35s (6m) -> 50s (10m), streak bounty.
        let mut aral = World::from_data(509, 6, data).unwrap();
        aral.use_six_human_roster().unwrap();
        aral.use_aral_lane().unwrap();
        let aral_tower = aral
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        assert_eq!(aral_tower.armor(), 32.0);
        assert_eq!(aral_tower.shield(), 32.0);
        assert_eq!(crate::maps::aral::respawn_ticks(0), 10 * TICK_HZ);
        assert_eq!(
            crate::maps::aral::respawn_ticks(6 * 60 * TICK_HZ),
            35 * TICK_HZ
        );
        assert_eq!(
            crate::maps::aral::respawn_ticks(10 * 60 * TICK_HZ),
            50 * TICK_HZ
        );

        // 4. Rise: 5, 45 and 75 seconds at 0, 22 and 32 minutes.
        assert_eq!(
            crate::maps::sovereigns_5v5::hero_respawn_ticks(0),
            5 * TICK_HZ
        );
        assert_eq!(
            crate::maps::sovereigns_5v5::hero_respawn_ticks(22 * 60 * TICK_HZ),
            45 * TICK_HZ
        );
        assert_eq!(
            crate::maps::sovereigns_5v5::hero_respawn_ticks(27 * 60 * TICK_HZ),
            60 * TICK_HZ
        );
        assert_eq!(
            crate::maps::sovereigns_5v5::hero_respawn_ticks(32 * 60 * TICK_HZ),
            75 * TICK_HZ
        );
        assert_eq!(
            crate::maps::sovereigns_5v5::hero_respawn_ticks(45 * 60 * TICK_HZ),
            75 * TICK_HZ
        );
        let mut solo = World::from_data(510, 10, data).unwrap();
        solo.use_solo_mid_lane().unwrap();
        solo.state.first_blood = true;
        solo.state.scores[1].combat_counters.death_streak = 1;
        let g_before = solo.entities.gold(0);
        // This frame belongs to the new world, excluding the earlier Blitz kill.
        solo.hurt(1, 0, 1, 50_000.0, DamageSchool::True, &mut Vec::new());
        assert_eq!(solo.entities.gold(0) - g_before, 175);
    }

    #[test]
    fn sprint6_independent_summoned_pet_actors_spawn_attack_take_damage_and_die() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(601, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Petal", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.select_hero(2, "Fortress", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        for i in 0..6 {
            w.entities[i].bot = false;
        }
        w.tick = 16 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 3.0, y: 0.0 });
        w.entities.set_position(2, Position { x: -2.0, y: 0.0 });
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 0.0, y: 0.0 }),
            },
        )
        .unwrap();
        let mut spawned_munions = Vec::new();
        for _ in 0..30 {
            for ev in w.step() {
                if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = ev
                    && w.actor_owner(id) == Some(1)
                {
                    spawned_munions.push(id);
                }
            }
        }
        assert!(
            !spawned_munions.is_empty(),
            "Petal A must spawn real Munion ECS actor"
        );
        let munion_id = spawned_munions[0];
        let m_idx = w.index(munion_id).unwrap();
        assert_eq!(w.entities[m_idx].type_id, 247);
        assert_eq!(w.entities[m_idx].owner, Some(1));
        assert!(w.entities.hp(m_idx) >= 150.0);

        // Munion bites enemy Ringo using its own actor_id as damage source (zero orphan Petal damage).
        let mut munion_hit = false;
        for _ in 0..25 {
            for ev in w.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source, target: 2, ..
                }) = ev
                    && source == munion_id
                {
                    munion_hit = true;
                }
            }
        }
        assert!(
            munion_hit,
            "Munion ECS actor must deal damage under its own actor_id"
        );

        // Enemy hero can target and kill the Munion ECS actor cleanly.
        let m_idx = w.index(munion_id).unwrap();
        let mut death_ev = Vec::new();
        w.hurt(2, 1, m_idx, 50_000.0, DamageSchool::True, &mut death_ev);
        assert!(
            death_ev.contains(&Event::Lifecycle(LifecycleEvent::Death {
                id: munion_id,
                killer: 2
            })),
            "killing Munion actor must emit LifecycleEvent::Death"
        );

        // Fortress C spawns independent FortressMinion (284) wolves owned by Fortress.
        w.command(3, Command::Learn(AbilitySlot::C)).unwrap();
        w.command(
            3,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        let mut wolves = Vec::new();
        for _ in 0..15 {
            for ev in w.step() {
                if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = ev
                    && w.actor_owner(id) == Some(3)
                {
                    wolves.push(id);
                }
            }
        }
        assert!(
            !wolves.is_empty(),
            "Fortress C must spawn real FortressMinion (284) actors"
        );
        let w_idx = w.index(wolves[0]).unwrap();
        assert_eq!(w.entities[w_idx].type_id, 284);
        assert_eq!(w.entities[w_idx].armor(), 150.0);
    }

    #[test]
    fn sprint6_dynamic_stat_delta_and_hero_item_wire_slots() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(602, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Catherine", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.use_blitz().unwrap();
        let store = halcyon_data::items::StoreSettings::BlitzStandard;
        w.use_catalog_store(store);
        w.use_item_store(data.store_for_settings(store.key()).unwrap());
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        for i in 0..6 {
            w.entities[i].bot = false;
        }
        w.entities.set_gold(0, 20_000);
        let inf = w.purchase(1, BasicItem::WeaponInfusion).unwrap().granted;
        let boots = w.purchase(1, BasicItem::SprintBoots).unwrap().granted;
        let slots_before = w.hero_item_wire_slots(0);
        assert_eq!(
            slots_before
                .iter()
                .map(|slot| (slot.item_id, slot.handle))
                .collect::<Vec<_>>(),
            [
                (457, 2000),
                (526, 2001),
                (BasicItem::WeaponInfusion.template(), inf.instance),
                (BasicItem::SprintBoots.template(), boots.instance),
            ]
        );
        assert!(
            slots_before
                .iter()
                .any(|s| s.item_id == BasicItem::SprintBoots.template()
                    && s.handle == boots.instance
                    && s.cooldown_remaining == 0.0)
        );

        // Activating Sprint Boots exposes remaining cooldown in hero_item_wire_slots.
        w.tick = 16 * TICK_HZ;
        w.activate_sprint_boots(1, boots.instance).unwrap();
        let slots_after = w.hero_item_wire_slots(0);
        let sprint_slot = slots_after
            .iter()
            .find(|s| s.handle == boots.instance)
            .unwrap();
        assert!(sprint_slot.cooldown_remaining > 10.0);

        // Consuming Weapon Infusion emits DynamicStatDelta for WP, AS, Armor, Shield.
        w.consume_infusion(0, inf.instance).unwrap();
        let inf_deltas: Vec<_> = w
            .pending_item_events
            .iter()
            .filter_map(|ev| match ev {
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    stat,
                    delta,
                    ..
                }) => Some((*stat, *delta)),
                _ => None,
            })
            .collect();
        assert!(
            inf_deltas
                .iter()
                .any(|(s, d)| *s == crate::NativeItemStat::WeaponPower && *d > 0.0),
            "{inf_deltas:?}"
        );
        assert!(
            inf_deltas
                .iter()
                .any(|(s, d)| *s == crate::NativeItemStat::AttackSpeed && *d > 0.0),
            "{inf_deltas:?}"
        );

        // Catherine A emits passive +2.0 Armor and +2.0 Shield DynamicStatDelta.
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        let mut cath_armor = false;
        let mut cath_shield = false;
        for _ in 0..10 {
            for ev in w.step() {
                if let Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    stat,
                    delta,
                    ..
                }) = ev
                {
                    if stat == crate::NativeItemStat::Armor && (delta - 2.0).abs() < 1e-4 {
                        cath_armor = true;
                    }
                    if stat == crate::NativeItemStat::Shield && (delta - 2.0).abs() < 1e-4 {
                        cath_shield = true;
                    }
                }
            }
        }
        assert!(
            cath_armor && cath_shield,
            "Catherine passive must emit +2 Armor & +2 Shield DynamicStatDelta"
        );
    }

    #[test]
    fn sprint6_fold_fourth_wave_captain_5v5_turret_growth_and_bot_infusion() {
        let data = halcyon_data::GameData::builtin();

        // 1. 3v3 Halcyon Fold 4th wave spawns HF_Minion_Captain (950 HP / 80g).
        let mut fold = World::from_data(603, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.use_halcyon_fold().unwrap();
        fold.install_map_data(data).unwrap();
        // Wave 4 (wave_index = 3): siege/captain spawns at offset 2s within the wave.
        fold.tick = crate::maps::fold_3v3::MINION_WAVE_START
            + 3 * crate::maps::fold_3v3::MINION_WAVE_INTERVAL
            + 2 * TICK_HZ;
        let mut ev = Vec::new();
        fold.advance_halcyon_fold(&mut ev);
        let captain = fold
            .entities
            .iter()
            .rev()
            .find(|e| e.kind == Kind::Minion && e.type_id == EntityTemplate::LeadMinion.as_raw())
            .expect("4th wave captain must spawn");
        assert!(
            (captain.stats.hp - 950.0).abs() < 0.1,
            "{}",
            captain.stats.hp
        );
        assert_eq!(captain.stats.physiology.unwrap().gold_bounty as u32, 80);

        // 2. 5v5 Turret power grows +10 WP at t=64s and emits DynamicStatDelta.
        let mut solo = World::from_data(604, 10, data).unwrap();
        solo.use_solo_mid_lane().unwrap();
        solo.install_map_data(data).unwrap();
        let tower_idx = solo
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower)
            .unwrap();
        let wp_before = solo.entities[tower_idx].weapon_power();
        solo.tick = 64 * TICK_HZ;
        ev.clear();
        solo.advance_5v5(&mut ev);
        assert!((solo.entities[tower_idx].weapon_power() - (wp_before + 10.0)).abs() < 1e-4);
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::DynamicStatDelta {
                stat: crate::NativeItemStat::WeaponPower,
                delta,
                ..
            }) if (*delta - 10.0).abs() < 1e-4
        )));

        // 3. Mid/late-game Bot AI purchases & consumes an Infusion when gold is abundant.
        let mut bw = World::from_data(605, 6, data).unwrap();
        bw.use_six_human_roster().unwrap();
        bw.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        bw.select_hero(0, "Ringo", data).unwrap();
        bw.use_blitz().unwrap();
        let store = halcyon_data::items::StoreSettings::BlitzStandard;
        bw.use_catalog_store(store);
        bw.use_item_store(data.store_for_settings(store.key()).unwrap());
        bw.install_map_data(data).unwrap();
        bw.entities[0].bot = true;
        bw.entities.set_gold(0, 20_000);
        bw.tick = 70 * TICK_HZ;
        for _ in 0..4 {
            if let Some(item) = bw.bot_shop_purchase(0) {
                let _ = bw.buy(0, item);
            }
        }
        // After buying core items, with spare slot & gold, bot buys WeaponInfusion and consumes it.
        while bw.entities[0].inventory.len() < 5 {
            let Some(item) = bw.bot_shop_purchase(0) else {
                break;
            };
            let _ = bw.buy(0, item);
        }
        if !bw.entities[0]
            .inventory
            .iter()
            .any(|h| h.kind == BasicItem::WeaponInfusion)
            && bw.entities[0].inventory.len() < 6
        {
            let _ = bw.buy(0, BasicItem::WeaponInfusion);
        }
        let (_, active_cmd) = bw.modern_hero_policy_order(0);
        assert!(
            matches!(active_cmd, Some(Command::ConsumeInfusion { .. })),
            "expected Bot AI to consume held infusion, got {active_cmd:?}"
        );
    }

    #[test]
    fn sprint7_baron_b_double_shot_and_turbo_jets_zero_startup_triple_shot() {
        let data = GameData::builtin();
        let setup_baron_blitz = |equip_turbo: bool| {
            let mut w = World::from_data(701, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, "Baron", data).unwrap();
            w.select_hero(1, "Phinn", data).unwrap();
            w.select_hero(3, "Ringo", data).unwrap();
            w.use_blitz().unwrap();
            w.install_map_data(data).unwrap();
            w.enable_builtin_hero_kits();
            if equip_turbo {
                w.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot0, 10, Some(data))
                    .unwrap();
            }
            for idx in 2..w.entities.len() {
                if idx != 3 && w.entities[idx].kind == Kind::Hero {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            w.tick = 30 * TICK_HZ;
            w.entities.set_ability_ranks(0, [1, 1, 1]);
            w.entities.set_energy(0, 500.0);
            w.entities.set_position(0, Position { x: -4.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 2.5, y: 0.0 });
            w.entities.set_position(3, Position { x: 3.8, y: 0.0 });
            w.entities.set_hp(1, 5000.0);
            w.entities.set_hp(3, 5000.0);
            w
        };

        // 1. Jump Jets resets attack CD on landing, then fires a rapid 2-rocket volley
        //    at 3-tick spacing with splash, removing BaronJumpJetsHaste only after rocket #2.
        let mut base_w = setup_baron_blitz(false);
        let target = CastTarget::Point(Position { x: -2.0, y: 0.0 });
        let base = base_w.preview_cast(1, AbilitySlot::B, target).unwrap();
        assert!(base.release_tick > base_w.tick);
        base_w.entities.combat_clock_mut(0).next_attack = base_w.tick + 25;
        base_w
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: -2.0, y: 0.0 }),
                },
            )
            .unwrap();
        // 2 m at 13 m/s takes 4 ticks including the final partial step.
        while base_w.tick < base.release_tick + 4 {
            assert_eq!(base_w.baron_quick_attack_charges(1), 0);
            base_w.step();
        }
        assert_eq!(base_w.baron_quick_attack_charges(1), 2);
        assert!(base_w.is_baron_quick_attack_active(1));
        assert!(
            base_w.entities.combat_clock(0).next_attack <= base_w.tick,
            "Baron B landing must reset attack cooldown"
        );
        let target_id = base_w.entities[1].id;
        let splash_id = base_w.entities[3].id;
        base_w.command(1, Command::Attack(target_id)).unwrap();
        let mut attack_ticks = Vec::new();
        let mut baron_proj_count = 0usize;
        let mut splash_hits = 0usize;
        let mut buff_removed_tick = None;
        for _ in 0..14 {
            let evs = base_w.step();
            let now = base_w.tick;
            for ev in evs {
                match ev {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target,
                        projectile: Some(_),
                    }) if target == target_id => attack_ticks.push(now),
                    Event::Combat(CombatEvent::BaronProjectile {
                        source: 1, target, ..
                    }) if target == target_id => baron_proj_count += 1,
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target,
                        effect: crate::ImpactEffect::BaronRocketSplash,
                        ..
                    }) if target == splash_id => splash_hits += 1,
                    Event::Combat(CombatEvent::BuffRemoved {
                        target: 1,
                        instance,
                        timed_out: false,
                    }) if instance
                        == sim_buff_instance(1, crate::SimBuffKind::BaronJumpJetsHaste) =>
                    {
                        buff_removed_tick = Some(now);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            attack_ticks.len(),
            2,
            "base Baron B must fire exactly 2 rapid volley rockets, got {attack_ticks:?}"
        );
        assert_eq!(
            attack_ticks[1] - attack_ticks[0],
            World::BARON_QUICK_VOLLEY_SPACING_TICKS
        );
        assert_eq!(baron_proj_count, 2);
        assert_eq!(splash_hits, 2);
        assert_eq!(buff_removed_tick, Some(attack_ticks[1]));
        assert_eq!(base_w.baron_quick_attack_charges(1), 0);

        // 2. Talent_Baron_TurboJets (Lv10): 0.0s startup, fires rapid 3-rocket volley at 3-tick
        //    spacing with TRIPLE_SHOT_DAMAGE scaling, keeping BaronJumpJetsHaste until rocket #3.
        let mut turbo_w = setup_baron_blitz(true);
        assert_eq!(
            turbo_w
                .preview_cast(1, AbilitySlot::B, target)
                .unwrap()
                .release_tick,
            turbo_w.tick,
            "Talent_Baron_TurboJets must eliminate Baron B startup delay"
        );
        turbo_w
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: -2.0, y: 0.0 }),
                },
            )
            .unwrap();
        // Instant windup still launches on the first actor turn.
        for _ in 0..=4 {
            assert_eq!(turbo_w.baron_quick_attack_charges(1), 0);
            turbo_w.step();
        }
        assert_eq!(turbo_w.baron_quick_attack_charges(1), 3);
        let t_id = turbo_w.entities[1].id;
        let s_id = turbo_w.entities[3].id;
        turbo_w.command(1, Command::Attack(t_id)).unwrap();
        let mut t_attacks = Vec::new();
        let mut t_projs = 0usize;
        let mut t_splashes = 0usize;
        let mut t_removed_tick = None;
        for _ in 0..16 {
            let evs = turbo_w.step();
            let now = turbo_w.tick;
            for ev in evs {
                match ev {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target,
                        projectile: Some(_),
                    }) if target == t_id => t_attacks.push(now),
                    Event::Combat(CombatEvent::BaronProjectile {
                        source: 1, target, ..
                    }) if target == t_id => t_projs += 1,
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target,
                        effect: crate::ImpactEffect::BaronRocketSplash,
                        ..
                    }) if target == s_id => t_splashes += 1,
                    Event::Combat(CombatEvent::BuffRemoved {
                        target: 1,
                        instance,
                        timed_out: false,
                    }) if instance
                        == sim_buff_instance(1, crate::SimBuffKind::BaronJumpJetsHaste) =>
                    {
                        t_removed_tick = Some(now);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            t_attacks.len(),
            3,
            "Talent_Baron_TurboJets must fire 3 rapid volley rockets, got {t_attacks:?}"
        );
        assert_eq!(
            t_attacks[1] - t_attacks[0],
            World::BARON_QUICK_VOLLEY_SPACING_TICKS
        );
        assert_eq!(
            t_attacks[2] - t_attacks[1],
            World::BARON_QUICK_VOLLEY_SPACING_TICKS
        );
        assert_eq!(t_projs, 3);
        assert_eq!(t_splashes, 3);
        assert_eq!(t_removed_tick, Some(t_attacks[2]));
        assert_eq!(turbo_w.baron_quick_attack_charges(1), 0);
    }

    #[test]
    fn sprint7_turret_call_for_help_aggro_switches_over_minions_across_all_modes() {
        let data = GameData::builtin();
        for mode in ["blitz", "aral", "fold", "5v5"] {
            let mut w = if mode == "5v5" {
                let mut w5 = World::from_data(702, 10, data).unwrap();
                w5.use_sovereigns_rise_5v5(None).unwrap();
                w5
            } else {
                let mut w3 = World::from_data(702, 6, data).unwrap();
                w3.use_six_human_roster().unwrap();
                w3.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                match mode {
                    "blitz" => w3.use_blitz().unwrap(),
                    "aral" => w3.use_aral_lane().unwrap(),
                    "fold" => w3.use_halcyon_fold().unwrap(),
                    _ => unreachable!(),
                }
                w3
            };
            w.install_map_data(data).unwrap();
            for idx in 2..w.entities.len() {
                if w.entities[idx].kind == Kind::Hero {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            let tower_idx = w
                .entities
                .iter()
                .enumerate()
                .find(|&(idx, e)| {
                    e.kind == Kind::Tower
                        && e.team == 0
                        && w.entities.hp(idx) > 0.0
                        && !w.structure_protected(e)
                })
                .map(|(idx, _)| idx)
                .unwrap_or_else(|| panic!("expected living team-0 outer tower in {mode}"));
            let tower_pos = w.entities.position(tower_idx);
            let tower_range = w.entities[tower_idx]
                .stats
                .range
                .min(w.entities[tower_idx].stats.sight());
            let dir = if tower_pos.x < 0.0 { 1.0 } else { -1.0 };
            let inside_pos = Position {
                x: tower_pos.x + dir * (tower_range * 0.45),
                y: tower_pos.y,
            };
            let ally_pos = Position {
                x: tower_pos.x + dir * (tower_range * 0.30),
                y: tower_pos.y,
            };
            let minion_pos = Position {
                x: tower_pos.x + dir * (tower_range * 0.55),
                y: tower_pos.y,
            };
            w.entities.set_position(0, ally_pos);
            w.entities.set_position(1, inside_pos);
            w.entities.set_hp(0, 2000.0);
            w.entities.set_hp(1, 3000.0);
            let minion_id = w.spawn(1, Kind::Minion, 4, minion_pos, false);
            let minion_idx = w.index(minion_id).unwrap();
            let diver_id = w.entities[1].id;

            // Before enemy hero damages allied hero: turret prioritizes the enemy minion.
            assert_eq!(
                w.choose_target(tower_idx),
                Some(minion_idx),
                "{mode}: turret should prioritize enemy minion before hero aggression"
            );

            // Enemy hero damages allied hero inside turret range -> turret IMMEDIATELY switches!
            let mut ev = Vec::new();
            w.apply_damage(
                diver_id,
                1,
                0,
                50.0,
                (DamageSchool::Weapon, crate::ImpactEffect::Standard),
                &mut ev,
            );
            assert_eq!(
                w.entities.order(tower_idx),
                Command::Attack(diver_id),
                "{mode}: turret must immediately switch order onto diving enemy hero"
            );
            assert_eq!(
                w.choose_target(tower_idx),
                Some(1),
                "{mode}: choose_target must rank aggroed enemy hero above enemy minion"
            );

            // Once the diver leaves turret range, turret drops hero aggro and returns to minion.
            w.entities.set_position(
                1,
                Position {
                    x: tower_pos.x + dir * (tower_range + 5.0),
                    y: tower_pos.y,
                },
            );
            w.step();
            assert_eq!(
                w.entities.combat_clock(tower_idx).turret_hero_aggro,
                None,
                "{mode}: turret must clear hero aggro once diver exits range"
            );
            assert_eq!(
                w.choose_target(tower_idx),
                Some(minion_idx),
                "{mode}: turret must revert to enemy minion after diver leaves"
            );
        }
    }

    #[test]
    fn sprint7_bot_ai_exits_turret_aggro_blocks_dives_and_eliminates_melee_jitter() {
        let data = GameData::builtin();
        let mut w = World::from_data(703, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryHard));
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.select_hero(0, "Hero016", data).unwrap();
        w.select_hero(1, "Baron", data).unwrap();
        w.entities[0].bot = true;
        w.entities[1].bot = true;
        w.tick = 40 * TICK_HZ;
        for idx in 2..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities.set_hp(idx, 0.0);
            }
        }

        // 1. Even at 100% HP and with an allied minion in range, a bot actively targeted by an
        //    enemy turret MUST immediately exit turret range instead of tanking 5 shots.
        let enemy_tower_idx = w
            .entities
            .iter()
            .enumerate()
            .find(|&(idx, e)| {
                e.kind == Kind::Tower
                    && e.team == 1
                    && w.entities.hp(idx) > 0.0
                    && !w.structure_protected(e)
            })
            .map(|(idx, _)| idx)
            .unwrap();
        let t_pos = w.entities.position(enemy_tower_idx);
        let t_range = w.entities[enemy_tower_idx].stats.range;
        w.entities.set_position(
            0,
            Position {
                x: t_pos.x - t_range * 0.5,
                y: t_pos.y,
            },
        );
        w.entities.set_position(
            1,
            Position {
                x: t_pos.x - t_range * 0.3,
                y: t_pos.y,
            },
        );
        w.spawn(
            0,
            Kind::Minion,
            4,
            Position {
                x: t_pos.x - t_range * 0.4,
                y: t_pos.y,
            },
            false,
        );
        let bot_id = w.entities[0].id;
        w.entities
            .set_order(enemy_tower_idx, Command::Attack(bot_id));
        w.entities
            .combat_clock_mut(enemy_tower_idx)
            .turret_hero_aggro = Some(bot_id);
        let threat = w.evaluate_threat(0);
        assert!(threat.targeted_by_enemy_turret);
        let (cmd, _) = w.modern_hero_policy_order(0);
        assert!(
            matches!(cmd, Command::MoveTo(p) if p.dist(t_pos) > t_range),
            "bot targeted by enemy turret must exit turret range even at 100% HP with minions, got {cmd:?}"
        );

        // 2. Melee hero (Rona, range < 4.0) on VeryHard in open lane must NOT oscillate
        //    Attack <-> MoveTo between basic swings (zero 10Hz melee kiting jitter).
        w.entities.set_order(enemy_tower_idx, Command::Stop);
        w.entities
            .combat_clock_mut(enemy_tower_idx)
            .turret_hero_aggro = None;
        w.bot_brains
            .reset_hero(bot_id, Position { x: -40.0, y: 0.0 });
        w.entities.set_position(0, Position { x: -1.5, y: 0.0 });
        w.entities.set_position(1, Position { x: 0.0, y: 0.0 });
        w.entities.combat_clock_mut(0).next_attack = w.tick + 12;
        let (melee_cmd, _) = w.modern_hero_policy_order(0);
        assert!(
            !matches!(melee_cmd, Command::MoveTo(_)),
            "melee hero must not kite-retreat between basic attacks (10Hz jitter root cause), got {melee_cmd:?}"
        );
    }

    #[test]
    fn sprint9_speed_buff_stacking_decay_and_combat_homeguard_cancellation() {
        let data = GameData::builtin();

        // 1. TimedBuff independent expiry: recurring small passive (+0.5/3t) MUST NOT
        //    extend a larger temporary speed boost (+2.0/20t) past its own expiry tick.
        {
            let mut w = World::from_data(901, 2, data).unwrap();
            w.select_hero(0, "Baron", data).unwrap();
            w.tick = 100;
            let mut ev = Vec::new();
            {
                let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut w, &mut ev, 0);
                ctx.add_buff_ticks(
                    0,
                    crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                    2.0,
                    20,
                );
                ctx.add_buff_ticks(
                    0,
                    crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                    0.5,
                    3,
                );
            }
            assert!((w.kit_bonus_stats(0).move_speed_flat - 2.0).abs() < 1e-4);
            for _ in 0..20 {
                w.tick += 1;
                let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut w, &mut ev, 0);
                ctx.add_buff_ticks(
                    0,
                    crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                    0.5,
                    3,
                );
            }
            // At tick 120, the +2.0 buff expired; recurring +0.5 MUST NOT have extended it!
            assert!(
                (w.kit_bonus_stats(0).move_speed_flat - 0.5).abs() < 1e-4,
                "recurring small MoveSpeedFlat extended large buff: {}",
                w.kit_bonus_stats(0).move_speed_flat
            );
        }

        // 2. ItemStats::push_sprint independent expiry: War Treads (+3.0/60t) overlapped
        //    by Journey Boots (+2.0/40t) at t+50 drops from 3.0 -> 2.0 at t+60 (not 3.0 -> 3.0!).
        {
            let mut stats = crate::items::shop::ItemStats::default();
            stats.push_sprint(3.0, 160, 100);
            stats.push_sprint(2.0, 190, 150);
            assert_eq!(stats.active_sprint_speed(159), 3.0);
            assert_eq!(stats.active_sprint_speed(160), 2.0);
            assert_eq!(stats.active_sprint_speed(189), 2.0);
            assert_eq!(stats.active_sprint_speed(190), 0.0);
        }

        // 3. Hero speed fixes: Glaive A flat +0.55 & clear on knockback, Kensei B decaying +1.0
        //    & Kensei A bot recast >= 0.35s, Inara C decaying +2.5, Baron B clear after final rocket.
        {
            let mut w = World::from_data(902, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.use_blitz().unwrap();
            w.install_map_data(data).unwrap();
            w.select_hero(0, "Glaive", data).unwrap();
            w.select_hero(1, "Baron", data).unwrap();
            w.select_hero(2, "Kensei", data).unwrap();
            w.select_hero(3, "Inara", data).unwrap();
            w.tick = 40 * TICK_HZ;
            for idx in 0..4 {
                w.entities.set_skill_points(idx, 12);
                w.entities.set_energy(idx, 2000.0);
                w.entities.set_max_energy(idx, 2000.0);
                w.learn(idx, AbilitySlot::A).unwrap();
                w.learn(idx, AbilitySlot::B).unwrap();
                w.learn(idx, AbilitySlot::C).unwrap();
            }

            // Ground height API returns native Halcyon Fold fountain platform elevation (~1.25 / ~1.75).
            let t0_home = w.layout.home(1, 0, Kind::Hero);
            let t1_home = w.layout.home(2, 1, Kind::Hero);
            let h0 = w.ground_height(t0_home).expect("Team 0 navmesh height");
            let h1 = w.ground_height(t1_home).expect("Team 1 navmesh height");
            assert!(h0 > 1.0 && h0 < 1.5, "blue fountain height={h0}");
            assert!(h1 > 1.5 && h1 < 2.0, "red fountain height={h1}");

            // Glaive A: flat +0.55 (NOT +55% MoveSpeedPct), cleared upon knockback attack.
            w.entities.set_position(0, Position { x: -4.0, y: 5.0 });
            w.entities.set_position(1, Position { x: 0.0, y: 5.0 });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: -1.0, y: 5.0 }),
                },
            )
            .unwrap();
            for _ in 0..8 {
                w.step();
            }
            let glaive_bonus = w.kit_bonus_stats(0);
            assert!(
                (glaive_bonus.move_speed_flat - 0.55).abs() < 1e-3,
                "Glaive A must grant flat +0.55, got {}",
                glaive_bonus.move_speed_flat
            );
            assert_eq!(
                glaive_bonus.move_speed_pct, 0.0,
                "Glaive A must not grant +55% MoveSpeedPct"
            );
            let target_id = w.entities[1].id;
            w.entities.set_position(0, Position { x: -0.5, y: 5.0 });
            w.entities.set_position(1, Position { x: 0.0, y: 5.0 });
            w.command(1, Command::Attack(target_id)).unwrap();
            for _ in 0..20 {
                w.step();
                if w.kit_bonus_stats(0).move_speed_flat == 0.0 {
                    break;
                }
            }
            assert_eq!(
                w.kit_bonus_stats(0).move_speed_flat,
                0.0,
                "Glaive A speed boost must clear after consuming knockback attack"
            );

            // Kensei B: decaying +1.0 over 2.5s; Kensei A bot recast enforces >= 0.35s (7 ticks).
            w.entities.set_position(2, Position { x: -3.0, y: 5.0 });
            w.entities.set_position(1, Position { x: 0.0, y: 5.0 });
            w.order(
                2,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 0.0, y: 5.0 }),
                },
            )
            .unwrap();
            w.step();
            let b_start = w.kit_bonus_stats(2).move_speed_flat;
            assert!(
                (b_start - 1.0).abs() < 0.05,
                "Kensei B initial speed should be ~1.0, got {b_start}"
            );
            for _ in 0..20 {
                w.step();
            }
            let b_mid = w.kit_bonus_stats(2).move_speed_flat;
            assert!(
                b_mid > 0.1 && b_mid < b_start - 0.25,
                "Kensei B speed must decay linearly: start={b_start} mid={b_mid}"
            );
            // Enable bot mode and cast Kensei A stage 0 (consumes KENSHO_STANCE -> clears B speed & sets >= 7t bot recast CD).
            w.entities[2].bot = true;
            w.order(
                2,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 0.0, y: 5.0 }),
                },
            )
            .unwrap();
            w.step();
            assert_eq!(
                w.kit_bonus_stats(2).move_speed_flat,
                0.0,
                "Consuming Kensho Stance on Kensei A must clear Kensei B speed boost"
            );
            let early_recast = w.order(
                2,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 1.0, y: 5.0 }),
                },
            );
            assert!(
                early_recast.is_err(),
                "Kensei bot A recast must be gated for 0.35s (7 ticks)"
            );
            // Advance 7 ticks without auto-AI consuming the recast so we verify exact 0.35s unlock.
            w.entities[2].bot = false;
            for _ in 0..7 {
                w.step();
            }
            assert!(
                w.order(
                    2,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(Position { x: 1.0, y: 5.0 }),
                    },
                )
                .is_ok(),
                "Kensei bot A recast must succeed after 0.35s"
            );

            // Inara C: decaying +2.5 over 7.0s.
            let inara_id = w.entities[3].id;
            w.entities.set_position(3, Position { x: 4.0, y: 5.0 });
            w.command(
                inara_id,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            w.step();
            let inara_start = w.kit_bonus_stats(3).move_speed_flat;
            for _ in 0..70 {
                w.step();
            }
            let inara_mid = w.kit_bonus_stats(3).move_speed_flat;
            assert!(
                inara_start > 2.2 && inara_mid < inara_start * 0.65,
                "Inara C must decay linearly: start={inara_start} mid={inara_mid}"
            );
        }

        // 4. Blitz & 5v5 Homeguard (def=254) cancel immediately upon hero combat damage (#339).
        {
            let mut w = World::from_data(903, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.use_blitz().unwrap();
            w.install_map_data(data).unwrap();
            w.tick = crate::maps::blitz::BLITZ_PREP_TICKS - 1;
            w.step();
            assert_eq!(
                w.blitz_spawn_speed_remaining_ticks(1),
                crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            );
            assert_eq!(
                w.blitz_spawn_speed_remaining_ticks(2),
                crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            );
            let mut ev = Vec::new();
            w.hurt(1, 0, 1, 25.0, DamageSchool::Weapon, &mut ev);
            assert_eq!(
                w.blitz_spawn_speed_remaining_ticks(1),
                0,
                "attacker must lose Blitz Homeguard immediately on hero combat damage"
            );
            assert_eq!(
                w.blitz_spawn_speed_remaining_ticks(2),
                0,
                "victim must lose Blitz Homeguard immediately on hero combat damage"
            );
            assert!(ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::BuffRemoved { target: 1, instance, .. })
                if *instance == sim_buff_instance(1, crate::SimBuffKind::SpawnStageMatchStartSpeedBoost)
            )));
            assert!(ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::BuffRemoved { target: 2, instance, .. })
                if *instance == sim_buff_instance(2, crate::SimBuffKind::SpawnStageMatchStartSpeedBoost)
            )));
        }
        {
            let mut w = World::from_data(904, 10, data).unwrap();
            w.use_sovereigns_rise_5v5(None).unwrap();
            w.tick = 10;
            assert!(w.move_speed_5v5_bonus(1) > 0.0);
            assert!(w.move_speed_5v5_bonus(2) > 0.0);
            let mut ev = Vec::new();
            w.hurt(1, 0, 1, 25.0, DamageSchool::Weapon, &mut ev);
            assert_eq!(w.move_speed_5v5_bonus(1), 0.0);
            assert_eq!(w.move_speed_5v5_bonus(2), 0.0);
        }
    }

    #[test]
    fn sprint9_bot_anti_oscillation_attack_hysteresis_and_dash_flight_lock() {
        let data = GameData::builtin();
        let mut w = World::from_data(905, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryHard));
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.select_hero(0, "Baron", data).unwrap();
        w.select_hero(1, "Grace", data).unwrap();
        w.entities[1].bot = true;
        w.tick = 40 * TICK_HZ;
        for idx in 2..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities.set_hp(idx, 0.0);
            }
        }

        // 1. Retreat mode MUST NOT issue Command::Attack charging back into enemies.
        w.entities.set_position(0, Position { x: -2.0, y: 5.0 });
        w.entities.set_position(1, Position { x: 2.0, y: 5.0 });
        let max_hp = w.entities.max_hp(1);
        w.entities.set_hp(1, max_hp * 0.15);
        let (retreat_cmd, _) = w.modern_hero_policy_order(1);
        assert!(
            !matches!(retreat_cmd, Command::Attack(_)),
            "bot in MacroMode::Retreat must not charge into enemies with Command::Attack, got {retreat_cmd:?}"
        );

        // 2. Rally marching: Team 1 bot ahead of minion front never reverses 180 deg back east.
        w.entities.set_hp(1, max_hp);
        w.entities.set_hp(0, 0.0);
        let home1 = w.layout.home(2, 1, Kind::Hero);
        w.bot_brains.reset_hero(2, home1);
        w.rally[1] = Some(Position { x: 10.0, y: 5.0 });
        w.entities.set_position(1, Position { x: 8.0, y: 5.0 });
        let (rally_cmd, _) = w.modern_hero_policy_order(1);
        if let Command::MoveTo(goal) = rally_cmd {
            assert!(
                goal.x < 8.0,
                "Team 1 bot ahead of rally must continue west, not ping-pong east to {goal:?}"
            );
        }

        // 3. Sprint 10 unified all-hero attack-recovery chase hysteresis (identical for human and AI):
        //    - stationary on recovery holds steady on +0.25u target wiggle (no 10Hz micro-step);
        //    - once chasing on recovery, smoothly closes inside `eff_range - 0.55u` without stopping at the razor edge;
        //    - when attack is ready (`tick >= next_attack`), fires immediately at exact `eff_range`.
        w.entities.set_hp(0, w.entities.max_hp(0));
        let eff_range = w.entities[1].stats.range
            + w.basic_attack_collision_allowance(&w.entities[1], &w.entities[0]);
        for is_bot in [false, true] {
            w.entities[1].bot = is_bot;
            w.entities.set_position(1, Position { x: 0.0, y: 5.0 });
            w.entities.navigation_mut(1).walked = None;
            w.entities.set_position(
                0,
                Position {
                    x: -(eff_range + 0.25),
                    y: 5.0,
                },
            );
            w.command(2, Command::Attack(1)).unwrap();
            w.entities.combat_clock_mut(1).next_attack = w.tick + 10;
            let before_pos = w.entities.position(1);
            w.step();
            assert_eq!(
                w.entities.position(1),
                before_pos,
                "stationary hero (bot={is_bot}) on recovery must not micro-step on +0.25u wiggle"
            );

            // Push target to +0.60u to initiate smooth chase, then pull just inside eff_range (-0.10u):
            // hero must keep closing smoothly instead of stopping on the razor edge.
            w.entities.set_position(
                0,
                Position {
                    x: -(eff_range + 0.60),
                    y: 5.0,
                },
            );
            w.step();
            let after_chase_start = w.entities.position(1);
            assert!(
                after_chase_start.x < before_pos.x,
                "hero (bot={is_bot}) on recovery must chase when target exceeds +0.45u"
            );
            w.entities.set_position(
                0,
                Position {
                    x: after_chase_start.x - (eff_range - 0.10),
                    y: 5.0,
                },
            );
            w.step();
            assert!(
                w.entities.position(1).x < after_chase_start.x,
                "chasing hero (bot={is_bot}) on recovery must keep closing inside eff_range - 0.55u"
            );

            // Once attack is ready (`tick >= next_attack`), the repeated Standard Blitz swing
            // releases after its three-tick pre-animation at exact `eff_range`.
            let cur_x = w.entities.position(1).x;
            w.entities.set_position(
                0,
                Position {
                    x: cur_x - (eff_range - 0.05),
                    y: 5.0,
                },
            );
            w.entities.combat_clock_mut(1).next_attack = w.tick;
            let mut evs = Vec::new();
            for _ in 0..=BASIC_ATTACK_WINDUP_TICKS {
                evs.extend(w.step());
            }
            assert!(
                evs.iter().any(|ev| matches!(
                    ev,
                    Event::Combat(CombatEvent::Attack {
                        source: 2,
                        target: 1,
                        ..
                    })
                )),
                "ready hero (bot={is_bot}) must fire after repeated windup at exact eff_range"
            );
        }
        w.entities[1].bot = true;

        // 4. Sprint 10 dash-flight abstention lives in `plan_virtual_player_commands` (AI controller),
        //    not as a bot-only lock inside `walk_to`.
        w.entities.set_skill_points(1, 5);
        w.entities.set_energy(1, 1000.0);
        w.entities.set_max_energy(1, 1000.0);
        w.learn(1, AbilitySlot::A).unwrap();
        w.entities.set_position(1, Position { x: 4.0, y: 5.0 });
        w.entities.set_position(0, Position { x: -1.0, y: 5.0 });
        w.command(
            2,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(1),
            },
        )
        .unwrap();
        w.step();
        let landed = w.entities.position(1);
        assert!(landed.dist(Position { x: -1.0, y: 5.0 }) < 1.0);
        assert!(
            w.plan_virtual_player_commands(2).is_empty(),
            "virtual-player AI controller must abstain from issuing new movement during forced_move_lock_until"
        );

        // 5. Turret standoff outside enemy turret perimeter must hold steady (Command::Stop)
        //    instead of oscillating 0.78u between preferred (7.06, 1.93) and radial (6.84, 1.18).
        w.entities.set_hp(0, 0.0);
        w.entities.set_position(1, Position { x: -5.56, y: 1.93 });
        w.entities.set_order(1, Command::Stop);
        let home1_again = w.layout.home(2, 1, Kind::Hero);
        w.bot_brains.reset_hero(2, home1_again);
        let (standoff_cmd, _) = w.modern_hero_policy_order(1);
        assert!(
            !matches!(standoff_cmd, Command::MoveTo(p) if p.dist(Position { x: -5.56, y: 1.93 }) < 1.0),
            "bot waiting outside undefended enemy turret must not emit <1.0u standoff twitch, got {standoff_cmd:?}"
        );

        // 6. 5v5 bot ahead of its own opening minion wave must continue forward, never
        //    reversing 19u backwards toward base to chase a trailing allied minion.
        let mut w5 = World::from_data(906, 10, data).unwrap();
        w5.use_sovereigns_rise_5v5(None).unwrap();
        w5.entities[1].bot = true;
        w5.tick = 20 * TICK_HZ;
        for idx in 0..w5.entities.len() {
            if w5.entities[idx].kind == Kind::Hero && idx != 1 {
                w5.entities.set_hp(idx, 0.0);
            }
        }
        // Team 1 hero ahead at (-5, 0), allied Team 1 mid minion trailing behind at (+12, -3).
        w5.entities.set_position(1, Position { x: -5.0, y: 0.0 });
        w5.spawn(1, Kind::Minion, 4, Position { x: 12.0, y: -3.0 }, false);
        let (cmd5, _) = w5.modern_hero_policy_order(1);
        if let Command::MoveTo(goal) = cmd5 {
            assert!(
                goal.x < -5.0,
                "5v5 Team 1 bot ahead of trailing minion must push west, not run 19u east to {goal:?}"
            );
        }

        // 7. Hero StatBlock[18] move speed cap stays strictly <= 7.5 with float headroom.
        w5.entities[0].stats.speed = 3.6;
        w5.entities.set_hp(0, w5.entities.max_hp(0));
        let mut ev = Vec::new();
        {
            let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut w5, &mut ev, 0);
            ctx.add_buff(
                0,
                crate::heroes::engine::BuffStatKind::MoveSpeedFlat,
                6.0,
                5.0,
            );
        }
        let snap = w5.actor_move_speed_snapshot(0);
        let reconstructed = (snap.base + snap.flat_bonus) * (1.0 + snap.pct_amp);
        assert!(
            reconstructed <= 7.499_6,
            "StatBlock[18] move speed must stay strictly below 7.5 with f32 delta headroom, got {reconstructed}"
        );
    }

    #[test]
    fn sprint10_virtual_player_bot_driver_and_unified_hero_physics() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(1001, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Kensei", data).unwrap();
        w.select_hero(1, "Kensei", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        w.entities[0].bot = false;
        w.entities[1].bot = true;
        w.set_external_bot_driver(true);
        assert!(w.external_bot_driver());

        // Advance past Blitz prep. With external_bot_driver=true, bot hero 2 does NOT
        // autonomously issue orders during World::step().
        w.tick = crate::maps::blitz::BLITZ_PREP_TICKS + 10;
        let bot_start = Position { x: 40.0, y: 4.5 };
        w.entities.set_position(1, bot_start);
        w.entities.set_order(1, Command::Stop);
        for _ in 0..10 {
            w.step();
        }
        assert_eq!(
            w.entities.position(1),
            bot_start,
            "external_bot_driver=true must prevent World::step() from driving Hero Bots inline"
        );

        // plan_virtual_player_commands works identically for bot and human seats and
        // its output is accepted by unified World::command().
        w.entities.set_gold(1, 2000);
        w.entities.set_skill_points(1, 3);
        let mut produced_any = false;
        for _ in 0..6 {
            let cmds = w.plan_virtual_player_commands(2);
            if !cmds.is_empty() {
                produced_any = true;
                for cmd in cmds {
                    let _ = w.command(2, cmd);
                }
                break;
            }
            w.step();
        }
        assert!(
            produced_any,
            "plan_virtual_player_commands must emit valid commands for external driver"
        );

        // Kensei A recast ready delay is identical (0.10s = 2 ticks) for human and bot seats.
        w.entities.set_skill_points(1, 5);
        w.learn(1, AbilitySlot::A).unwrap();
        w.entities.set_position(1, Position { x: 10.0, y: 4.5 });
        w.entities.set_position(0, Position { x: 12.0, y: 4.5 });
        w.command(
            2,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 12.0, y: 4.5 }),
            },
        )
        .unwrap();
        w.step();
        let kit = w.entities.hero_kit(1).expect("Kensei hero kit state");
        let recast_delay = kit.recast_ready_at[0].saturating_sub(w.tick);
        assert!(
            kit.step_stage[0] == 1 && recast_delay <= 2,
            "Kensei A bot recast delay must use official 0.10s (<=2 ticks), got stage={} delay={recast_delay}",
            kit.step_stage[0]
        );
    }

    #[test]
    fn sprint10_move_speed_blitz_boots_death_slow_cleanse_pareto_and_5v5_homeguard() {
        let data = halcyon_data::GameData::builtin();
        // 1. Standard Blitz JourneyBoots retains +0.5 flat bonus in combat (not dropped to 0.0).
        let mut wb = World::from_data(1002, 6, data).unwrap();
        wb.use_six_human_roster().unwrap();
        wb.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        wb.select_hero(0, "Idris", data).unwrap();
        wb.select_hero(1, "Baron", data).unwrap();
        wb.use_blitz().unwrap();
        wb.install_map_data(data).unwrap();
        wb.enable_builtin_hero_kits();
        assert_eq!(
            wb.entities[0].stats.sight(),
            18.0,
            "heroes must load official 18.0 vision range from units_full.json"
        );
        wb.entities.set_gold(0, 5000);
        wb.purchase(1, BasicItem::JourneyBoots).unwrap();
        wb.tick = crate::maps::blitz::BLITZ_PREP_TICKS
            + crate::maps::blitz::BLITZ_STAGE_SPEED_DURATION_TICKS
            + 40;
        wb.entities.set_position(0, Position { x: -10.0, y: 4.5 });
        wb.entities.set_position(1, Position { x: -7.0, y: 4.5 });
        // Step 3s out of combat so `blitz_travel` stacks to 3/3 (+0.50).
        for _ in 0..(3 * TICK_HZ) {
            wb.step();
        }
        let ooc = wb.actor_move_speed_snapshot(0);
        assert!(
            (ooc.flat_bonus - 0.5).abs() < 0.02,
            "Standard Blitz JourneyBoots OOC flat_bonus must match official max_L1 == +0.50, got {ooc:?}"
        );
        // Enter combat by taking hero damage -> Standard Blitz drops blitz_travel to 0.0 (matching reference).
        let mut ev = Vec::new();
        wb.apply_damage(
            2,
            1,
            0,
            25.0,
            (
                crate::ecs::score::DamageSchool::Weapon,
                crate::ImpactEffect::Standard,
            ),
            &mut ev,
        );
        wb.step();
        let in_combat = wb.actor_move_speed_snapshot(0);
        assert!(
            in_combat.flat_bonus.abs() < 0.02,
            "Standard Blitz in-combat flat_bonus must match official 0.0 (base speed), got {in_combat:?}"
        );

        // 2. Independent Pareto slow frontier: -40% (2s) + -15% (5s) must NOT stretch -40% to 5s!
        let t0 = wb.tick;
        wb.entities.status_mut(0).slow_from(2, 0.60, t0 + 40, t0);
        wb.entities.status_mut(0).slow_from(2, 0.85, t0 + 100, t0);
        let pace = |s: MoveSpeedSnapshot| {
            assert_eq!(s.pct_amp, 0., "slows must stay out of pct_amp: {s:?}");
            s.effective / (s.base + s.flat_bonus)
        };
        let during_strong = wb.actor_move_speed_snapshot(0);
        assert!(
            (pace(during_strong) - 0.60).abs() < 0.01,
            "strong -40% slow must dominate while active: {during_strong:?}"
        );
        wb.tick = t0 + 45;
        let after_strong = wb.actor_move_speed_snapshot(0);
        assert!(
            (pace(after_strong) - 0.85).abs() < 0.01,
            "after -40% expires, only weaker -15% fallback must remain: {after_strong:?}"
        );
        wb.tick = t0 + 105;
        let after_all = wb.actor_move_speed_snapshot(0);
        assert!(
            (pace(after_all) - 1.).abs() < 1e-4,
            "after all slows expire, effective speed must be unslowed: {after_all:?}"
        );

        // 3. Hero death immediately clears active -40% slow and emits BuffRemoved(Slow).
        let td = wb.tick;
        wb.entities.status_mut(0).slow_from(2, 0.60, td + 200, td);
        wb.step();
        let mut death_ev = Vec::new();
        let kill_dmg = wb.entities.hp(0) + 5000.0;
        wb.apply_damage(
            2,
            1,
            0,
            kill_dmg,
            (
                crate::ecs::score::DamageSchool::True,
                crate::ImpactEffect::Standard,
            ),
            &mut death_ev,
        );
        assert_eq!(wb.entities.hp(0), 0.0);
        assert_eq!(
            wb.entities.status(0).active_slow_remaining(wb.tick),
            0,
            "hero death must immediately clear slow debuffs instead of leaking until respawn"
        );
        let slow_instance = sim_buff_instance(1, crate::SimBuffKind::Slow);
        assert!(
            death_ev.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::BuffRemoved {
                    instance,
                    target: 1,
                    timed_out: false,
                }) if *instance == slow_instance
            )),
            "hero death must emit CombatEvent::BuffRemoved(Slow)"
        );

        // 4. 5v5 Homeguard (+2.05 u/s) stays out of StatBlock[18] flat_bonus while boosting
        //    effective via linear-decay action_speed_boost (matching official OFF_SOLO_5V5).
        let mut w5 = World::from_data(1003, 10, data).unwrap();
        w5.use_sovereigns_rise_5v5(None).unwrap();
        w5.step();
        let hg_early = w5.actor_move_speed_snapshot(0);
        assert!(
            hg_early.flat_bonus.abs() < 1e-4,
            "5v5 Homeguard must stay out of StatBlock[18] flat_bonus: {hg_early:?}"
        );
        assert!(
            (hg_early.effective - (hg_early.base + 2.05)).abs() < 0.05,
            "5v5 Homeguard must start near +2.05 u/s via action_speed_boost: {hg_early:?}"
        );
        w5.tick = crate::maps::sovereigns_5v5::HOMEGUARD_MATCH_START_TICKS / 2;
        let hg_mid = w5.actor_move_speed_snapshot(0);
        assert!(
            hg_mid.effective < hg_early.effective && hg_mid.effective > hg_mid.base + 0.9,
            "5v5 Homeguard must decay linearly over its window: early={hg_early:?} mid={hg_mid:?}"
        );
    }

    #[test]
    fn sprint10_idris_path_of_the_seeker_unlocks_blink_and_ranged_basic_attacks() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(1004, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Idris", data).unwrap();
        w.select_hero(1, "Baron", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();

        // Without Talent_Idris_PathOfTheSeeker or >=100 WP/CP, neither path is unlocked.
        assert_eq!(w.idris_unlocked_paths(1), (false, false));

        // Equip Talent_Idris_PathOfTheSeeker (Slot2 / def=839): BOTH paths unlock immediately!
        w.equip_blitz_talent(1, crate::BlitzTalentSlot::Slot2, 1, Some(data))
            .unwrap();
        assert_eq!(w.idris_unlocked_paths(1), (true, true));

        w.tick = crate::maps::blitz::BLITZ_PREP_TICKS + 40;
        w.entities.set_skill_points(0, 5);
        w.learn(0, AbilitySlot::A).unwrap();
        w.entities.set_position(0, Position { x: -10.0, y: 4.5 });
        w.entities.set_position(1, Position { x: -4.5, y: 4.5 });

        // 1. Casting Idris A with WP path unlocked emits ForcedMoveKind::Blink (NOT Dash!).
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: -6.0, y: 4.5 }),
            },
        )
        .unwrap();
        let cast_events = w.step();
        assert!(
            cast_events.iter().any(|ev| matches!(
                ev,
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    kind: crate::ForcedMoveKind::Blink,
                    ..
                })
            )),
            "WP-unlocked Idris A must emit ForcedMoveKind::Blink, got {cast_events:?}"
        );

        // 2. Crystal Path adds 3.8 to Idris's native 2.4 range.
        assert!((w.entity_attack_range(0) - 6.2).abs() < 0.001);
        let origin = Position { x: -10.0, y: 4.5 };
        w.entities.set_position(0, origin);
        w.entities.set_position(1, Position { x: -4.5, y: 4.5 });
        w.entities.combat_clock_mut(0).next_attack = w.tick;
        w.command(1, Command::Attack(2)).unwrap();
        let mut atk_events = Vec::new();
        for _ in 0..=BASIC_ATTACK_WINDUP_TICKS {
            atk_events.extend(w.step());
        }
        assert_eq!(
            w.entities.position(0),
            origin,
            "CP-path Idris must attack from 5.5u range without stepping into melee"
        );
        assert!(
            atk_events.iter().any(|ev| matches!(
                ev,
                Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 2,
                    projectile: Some(_),
                })
            )),
            "CP-path Idris basic attack must emit a ranged projectile after repeated windup, got {atk_events:?}"
        );
    }

    #[test]
    fn sprint10_very_hard_virtual_bot_never_self_cancels_cast_windup() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(1005, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Celeste", data).unwrap();
        w.select_hero(1, "Glaive", data).unwrap();
        w.select_hero(2, "Kestrel", data).unwrap();
        w.select_hero(3, "Phinn", data).unwrap();
        w.select_hero(4, "SAW", data).unwrap();
        w.select_hero(5, "Silvernail", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryHard));
        w.set_external_bot_driver(true);
        for seat in 1..6 {
            w.entities[seat].bot = true;
            w.entities.set_skill_points(seat, 9);
            w.entities.set_energy(seat, 2000.0);
            w.entities.set_max_energy(seat, 2000.0);
            let mut vit = w.entities.vitals(seat);
            vit.max_hp = 5000.0;
            vit.hp = 5000.0;
            w.entities.set_vitals(seat, vit);
        }
        w.tick = crate::maps::blitz::BLITZ_PREP_TICKS + 40;
        // Stage a close teamfight where Phinn/Kestrel/Glaive/Silvernail cast windup abilities.
        let positions = [
            Position { x: -6.0, y: 4.5 },
            Position { x: 2.0, y: 4.5 },
            Position { x: -4.0, y: 3.5 },
            Position { x: 3.0, y: 4.0 },
            Position { x: -3.0, y: 5.5 },
            Position { x: 4.0, y: 5.0 },
        ];
        for (idx, pos) in positions.into_iter().enumerate() {
            w.entities.set_position(idx, pos);
        }

        let mut cast_started = 0usize;
        let mut cast_released = 0usize;
        let mut self_cancelled = 0usize;
        for _ in 0..160 {
            for seat in 1..6 {
                let actor_id = w.entities[seat].id;
                let was_casting = w.entities.cast(seat).is_some();
                let planned = w.plan_virtual_player_commands(actor_id);
                if was_casting {
                    assert!(
                        planned.is_empty(),
                        "VeryHard virtual bot {actor_id} must not emit commands mid-cast windup, got {planned:?}"
                    );
                }
                for cmd in planned {
                    match cmd {
                        Command::Buy(item) => {
                            let _ = w.try_purchase(actor_id, item);
                        }
                        other => {
                            let _ = w.command(actor_id, other);
                        }
                    }
                }
            }
            let evs = w.step();
            for ev in evs {
                match ev {
                    Event::Combat(CombatEvent::CastStarted { source, .. }) if source >= 2 => {
                        cast_started += 1;
                    }
                    Event::Combat(CombatEvent::CastReleased { source, .. }) if source >= 2 => {
                        cast_released += 1;
                    }
                    Event::Combat(CombatEvent::CastCancelled { source, .. }) if source >= 2 => {
                        let idx = w.index(source).unwrap();
                        let cc_or_dead = w.entities.hp(idx) <= 0.0
                            || w.entities.status(idx).stun.active(w.tick)
                            || w.entities.status(idx).silence.active(w.tick);
                        if !cc_or_dead {
                            self_cancelled += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(
            cast_started >= 4 && cast_released >= 4,
            "expected real bot ability casts and releases under VeryHard external driver: started={cast_started} released={cast_released}"
        );
        assert_eq!(
            self_cancelled, 0,
            "VeryHard external bot driver must never self-cancel its own cast windups (started={cast_started} released={cast_released})"
        );

        // Both human and AI hero seats sending `Command::Stop` mid-cast windup must keep
        // the cast active and emit 0 `CastCancelled` events until natural release.
        for (seat, is_bot) in [(0usize, false), (3usize, true)] {
            let actor_id = w.entities[seat].id;
            w.entities[seat].bot = is_bot;
            w.entities.set_hp(seat, w.entities.max_hp(seat));
            w.entities.set_energy(seat, 2000.0);
            w.entities.set_skill_points(seat, 9);
            w.entities.status_mut(seat).stun.clear();
            w.entities.status_mut(seat).silence.clear();
            w.entities.cooldown_mut(seat)[2] = 0;
            let _ = w.learn(seat, AbilitySlot::C);
            w.entities.set_position(seat, Position { x: -2.0, y: 4.5 });
            let aim = Position { x: 4.0, y: 4.5 };
            w.command(
                actor_id,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(aim),
                },
            )
            .unwrap();
            assert!(
                w.entities.cast(seat).is_some(),
                "seat {seat} (bot={is_bot}) must enter cast windup for Slot C"
            );
            w.command(actor_id, Command::Stop).unwrap();
            assert!(
                w.entities.cast(seat).is_some(),
                "Command::Stop must never cancel an active HeroKit cast windup (seat={seat}, bot={is_bot})"
            );
            let mut cancelled = 0usize;
            let mut released = 0usize;
            for _ in 0..25 {
                let evs = w.step();
                for ev in evs {
                    match ev {
                        Event::Combat(CombatEvent::CastCancelled { source, .. })
                            if source == actor_id =>
                        {
                            cancelled += 1;
                        }
                        Event::Combat(CombatEvent::CastReleased { source, .. })
                            if source == actor_id =>
                        {
                            released += 1;
                        }
                        _ => {}
                    }
                }
                if released > 0 {
                    break;
                }
            }
            assert_eq!(
                cancelled, 0,
                "Command::Stop during cast windup must produce 0 CastCancelled (seat={seat}, bot={is_bot})"
            );
            assert!(
                released >= 1,
                "cast windup must complete with CastReleased after Command::Stop (seat={seat}, bot={is_bot})"
            );
        }
    }

    #[test]
    fn edge_visibility_and_blitz_open_mid_lane_have_zero_spurious_occlusion() {
        let data = GameData::builtin();
        let mut w = World::from_data(443, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Celeste", data).unwrap();
        w.select_hero(1, "Ardan", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        for i in 0..w.entities.len() {
            w.entities[i].bot = false;
        }
        // Park all other team-0 heroes at fountain so only Celeste (idx 0) observes mid lane.
        for i in [2usize, 4] {
            w.entities.set_position(i, Position { x: -80.0, y: 0.0 });
        }
        // Confirm Blitz open mid lane (y in [0.0, 2.0, 4.0], x in [-10..+10]) has zero spurious vismesh occlusion.
        let nav = w.native_navigation.as_ref().unwrap();
        for y in [0.0_f32, 2.0, 4.0] {
            assert!(
                nav.can_see(Position { x: -10.0, y }, Position { x: 8.5, y }),
                "open Blitz mid lane at y={y} must have unobstructed LOS"
            );
        }

        // Edge-to-edge visibility: Celeste (sight=18.0, r=0.7) sees Ardan (r=0.7) at 19.3u (<= 19.4u),
        // and loses vision at 19.6u (> 19.4u).
        let ardan_id = w.entities[1].id;
        w.entities.set_position(0, Position { x: -10.0, y: 2.0 });
        w.entities.set_position(1, Position { x: 9.3, y: 2.0 });
        assert!(w.visible_index(0, 1));
        assert!(w.visible_actors_for_team(0).contains(&ardan_id));

        // 19.6u: outside edge-to-edge sight radius (19.4u).
        w.entities.set_position(1, Position { x: 9.6, y: 2.0 });
        assert!(!w.visible_index(0, 1));
        assert!(!w.visible_actors_for_team(0).contains(&ardan_id));

        // Stealthed enemy inside vision radius (19.3u) remains hidden without true sight.
        w.entities.set_position(1, Position { x: 9.3, y: 2.0 });
        {
            let mut ev = Vec::new();
            let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut w, &mut ev, 1);
            ctx.set_stealth(1, crate::StealthKind::TakaSmokeBomb, 4.0, 1.0, 0.0);
        }
        assert!(!w.visible_index(0, 1));
        assert!(!w.visible_actors_for_team(0).contains(&ardan_id));
    }

    #[test]
    fn four_modes_match_cff0_sight_radii_and_prep_ticks() {
        let data = GameData::builtin();

        // 1. Blitz Standard: prep=300 (15.0s), Hero=18.0, Minion=7.0, Turret=10.625, Crystal=15.0.
        let mut w_blitz = World::from_data(1, 6, data).unwrap();
        w_blitz.use_six_human_roster().unwrap();
        w_blitz.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w_blitz.use_blitz().unwrap();
        w_blitz.install_map_data(data).unwrap();
        assert_eq!(w_blitz.match_prep_ticks(), Some(300));
        assert_eq!(w_blitz.entities[0].stats.sight(), 18.0);
        let blitz_tower = w_blitz
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        assert_eq!(blitz_tower.stats.sight(), 10.625);
        let blitz_crystal = w_blitz
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal)
            .unwrap();
        assert_eq!(blitz_crystal.stats.sight(), 15.0);
        for _ in 0..105 {
            w_blitz.step();
        }
        let blitz_minion = w_blitz
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion)
            .unwrap();
        assert_eq!(blitz_minion.stats.sight(), 7.0);

        // 2. ARAL: prep=300 (15.0s), Hero=18.0, Minion=7.0, Turret=10.625, Crystal=15.0.
        let mut w_aral = World::from_data(2, 6, data).unwrap();
        w_aral.use_six_human_roster().unwrap();
        w_aral.use_aral_lane().unwrap();
        w_aral.install_map_data(data).unwrap();
        assert_eq!(w_aral.match_prep_ticks(), Some(300));
        assert_eq!(w_aral.entities[0].stats.sight(), 18.0);
        let aral_tower = w_aral
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        assert_eq!(aral_tower.stats.sight(), 10.625);
        let aral_crystal = w_aral
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal)
            .unwrap();
        assert_eq!(aral_crystal.stats.sight(), 15.0);
        for _ in 0..420 {
            w_aral.step();
            if w_aral.entities.iter().any(|e| e.kind == Kind::Minion) {
                break;
            }
        }
        let aral_minion = w_aral
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion)
            .unwrap();
        assert_eq!(aral_minion.stats.sight(), 7.0);

        // 3. 3v3 Halcyon Fold: prep=200 (10.0s), Hero=18.0, Minion=9.0, Turret=12.0, Crystal=15.0.
        let mut w_3v3 = World::from_data(3, 6, data).unwrap();
        w_3v3.use_six_human_roster().unwrap();
        w_3v3.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w_3v3.use_halcyon_fold().unwrap();
        w_3v3.install_map_data(data).unwrap();
        assert_eq!(w_3v3.match_prep_ticks(), Some(200));
        assert_eq!(w_3v3.entities[0].stats.sight(), 18.0);
        let hf_tower = w_3v3
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        assert_eq!(hf_tower.stats.sight(), 12.0);
        let hf_crystal = w_3v3
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal)
            .unwrap();
        assert_eq!(hf_crystal.stats.sight(), 15.0);
        let hf_units = w_3v3.state.halcyon_fold.as_ref().unwrap().units;
        assert_eq!(hf_units.rows[0].sight(), 9.0);
        assert_eq!(hf_units.rows[1].sight(), 9.0);
        assert_eq!(hf_units.rows[2].sight(), 9.0);

        // 4. 5v5 Sovereign's Rise: prep=200 (10.0s), Hero=18.0, Minion=9.0, Turret=13.8, Crystal=30.0.
        let mut w_5v5 = World::from_data(4, 10, data).unwrap();
        w_5v5.use_solo_mid_lane().unwrap();
        w_5v5.install_map_data(data).unwrap();
        assert_eq!(w_5v5.match_prep_ticks(), Some(200));
        assert_eq!(w_5v5.entities[0].stats.sight(), 18.0);
        let t_5v5 = w_5v5
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        assert_eq!(t_5v5.stats.sight(), 13.8);
        let c_5v5 = w_5v5
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal)
            .unwrap();
        assert_eq!(c_5v5.stats.sight(), 30.0);
        assert_eq!(w_5v5.stats[4].sight(), 9.0);
        assert_eq!(w_5v5.stats[5].sight(), 9.0);
        assert_eq!(w_5v5.stats[6].sight(), 9.0);
        assert_eq!(w_5v5.stats[7].sight(), 9.0);
    }

    #[test]
    fn extreme_finite_client_aim_and_item_points_are_rejected() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(7, 2, data).unwrap();
        w.select_hero(0, "Kestrel", data).unwrap();
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        let huge = Position {
            x: f32::MAX,
            y: f32::MAX,
        };
        assert_eq!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(huge),
                },
            ),
            Err("invalid cast target")
        );
        assert_eq!(
            w.command_cast_point(1, AbilitySlot::A, [0.0, f32::MAX, 0.0]),
            Err("invalid cast target")
        );
        assert_eq!(
            w.command(
                1,
                Command::ActivateItem {
                    instance: 1,
                    target: ItemTarget::Point(huge),
                },
            ),
            Err("invalid item target")
        );
        assert_eq!(
            w.command(
                1,
                Command::DeployVisionTotem {
                    instance: 1,
                    point: huge,
                },
            ),
            Err("invalid vision point")
        );
    }
}
