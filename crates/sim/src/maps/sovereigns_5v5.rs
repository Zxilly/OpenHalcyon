//! 5v5 Sovereign's Rise map mechanics:
//! - 12 jungle camps (initial spawn, respawn timers, leash/pursuit reset, team share gold/XP,
//!   Weapon/Crystal/Healing/Gold Treant buffs, and structured `0x042C` visibility transitions).
//! - Ghostwing (`BossCamp_BotLeft`, 9:00 spawn -> team barrier, Ghostwing Wrath, OOC regen).
//! - Blackclaw (`BossCamp_TopRight`, 15:00 spawn -> capture, 15s descent, allied mid-lane push
//!   scaling across consecutive captures).
//! - Recall (`Withdraw` 8s channel with damage/CC/move interruption), Homeguard, `spawn_stages`
//!   (`Buff_SpawnStage_Recharge` & `Buff_SpawnStage_Murder`), 44-brush true-sight/stealth,
//!   river flow speed boost, and River Shops.

use crate::Command;
use crate::Event;
use crate::ImpactEffect;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::score::DamageSchool;
use crate::ecs::world::Growth;
use crate::ecs::world::Physiology;
use crate::ecs::world::Stats;
use crate::maps::native_camps::NEUTRAL_TEAM;
use crate::{CombatEvent, LifecycleEvent, ObjectiveEvent, ProgressionEvent};
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use halcyon_data::NativeMaps;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod treant;
pub use treant::TreantRoot;
mod treant_reward;
pub use treant_reward::{
    ActiveTreantBuff, TreantBarrier, TreantBuff, TreantOrb, TreantRewardChange,
};
mod auras;
mod backdoor;
pub use auras::OuterTurretPower;
mod river;
pub use river::{RiverBuff, RiverEffect, RiverSide};

pub const TEMPLATE_GHOSTWING: u16 = 331;
pub const TEMPLATE_BLACKCLAW_UNCAPTURED: u16 = 332;
pub const TEMPLATE_BLACKCLAW_CAPTURED: u16 = 333;

/// Official CFF0 `GameplaySettings[+0x00]` opening countdown for 5v5 Sovereign's Rise (`10.0s`).
pub const SOVEREIGNS_5V5_PREP_TICKS: u64 = 10 * TICK_HZ;

/// Solo c65272bb: 18 declarations at 44.402 s relative to scene start at 5.116 s.
pub const CAMP_SPAWN_TICK: u64 = 393 * TICK_HZ / 10;
/// The 12 minimap timers expire at 44.590 s, four ticks after their units appear.
pub const CAMP_MARKER_ACTIVE_TICK: u64 = 395 * TICK_HZ / 10;
/// Standard non-buff camp respawn delay after final unit clears (`105s`).
pub const NORMAL_CAMP_RESPAWN_TICKS: u64 = 105 * TICK_HZ;
/// Weapon/Crystal Treant camp respawn delay after clear (`125s`).
pub const BUFF_CAMP_RESPAWN_TICKS: u64 = 125 * TICK_HZ;
/// Distance from home spawn before an ordinary jungle monster leashes back.
pub const CAMP_LEASH_RADIUS: f32 = 8.5;
/// Distance from pit center before Ghostwing or uncaptured Blackclaw leashes back.
pub const BOSS_LEASH_RADIUS: f32 = 10.0;
/// Ghostwing initial spawn (`9:00`).
pub const GHOSTWING_SPAWN_TICK: u64 = 540 * TICK_HZ;
/// Blackclaw initial spawn (`15:00`).
pub const BLACKCLAW_SPAWN_TICK: u64 = 900 * TICK_HZ;
/// Descent delay between uncaptured Blackclaw kill and allied lane push spawn (`15s`).
pub const BLACKCLAW_DESCENT_TICKS: u64 = 15 * TICK_HZ;
/// Boss respawn timer after Ghostwing defeat or captured Blackclaw death (`4:00`).
pub const BOSS_RESPAWN_TICKS: u64 = 240 * TICK_HZ;
/// Recall (`Withdraw`) channel duration (`4.0s`, verified in official Blitz and 5v5 captures).
pub const RECALL_CHANNEL_TICKS: u64 = 4 * TICK_HZ;
/// Homeguard mid-match spawn-stage speed boost window (`5s`, `def=253`).
pub const HOMEGUARD_DURATION_TICKS: u64 = 5 * TICK_HZ;
/// Match-start Homeguard speed boost window (`20s`, `def=254`).
pub const HOMEGUARD_MATCH_START_TICKS: u64 = 20 * TICK_HZ;
/// River shop activation time (`4:00`).
pub const RIVER_SHOP_SPAWN_TICK: u64 = 240 * TICK_HZ;

// Solo c65272bb: both Crystal Treant kills grant 0x55a0 (90 s).
// The recording contains no Weapon Treant kill. Keep its own simulation timer.
const CRYSTAL_TREANT_DURATION_TICKS: u64 = 90 * TICK_HZ;
const WEAPON_TREANT_DURATION_TICKS: u64 = 70 * TICK_HZ;
const WEAPON_TREANT_SLOW_TICKS: u64 = 2 * TICK_HZ;
const WEAPON_TREANT_SLOW_FACTOR: f32 = 0.80;
const WEAPON_TREANT_AMP: f32 = 0.15;
const CRYSTAL_TREANT_AMP: f32 = 0.15;
const CRYSTAL_TREANT_ENERGY_PER_SEC: f32 = 10.0;
const GHOSTWING_DURATION_TICKS: u64 = 90 * TICK_HZ;
const GHOSTWING_COMBAT_AMP: f32 = 0.25;
const GHOSTWING_STRUCTURE_AMP: f32 = 0.15;
const OOC_DELAY_TICKS: u64 = 5 * TICK_HZ;
const COMBAT_LOCKOUT_TICKS: u64 = 3 * TICK_HZ;
const RIVER_FLOW_SPEED_BONUS: f32 = 1.5;
const RIVER_CROSS_SPEED_BONUS: f32 = 0.6;
// Native 5v5 Homeguard (`def=254`/`def=253`) calibrated to official `OFF_SOLO_5V5` (+1.9..2.1 u/s).
pub(super) const HOMEGUARD_SPEED_BONUS: f32 = 2.05;
const STAGE_MURDER_TRUE_DAMAGE_PER_TICK: f32 = 500.0;
const TEAM_SHARE_RADIUS: f32 = 10.0;
const TURRET_TRUE_SIGHT_RADIUS: f32 = 10.5;
const RIVER_SHOP_LEFT: Position = Position { x: -16.3, y: -33.6 };
const RIVER_SHOP_RIGHT: Position = Position { x: 16.3, y: 33.6 };

// Boss special abilities (Blackclaw & Ghostwing).
const BLACKCLAW_FLAME_BREATH_COOLDOWN: u64 = 6 * TICK_HZ;
const BLACKCLAW_FLAME_BREATH_RANGE: f32 = 8.0;
const BLACKCLAW_FLAME_BREATH_COS: f32 = 0.5;
const BLACKCLAW_FLAME_BREATH_BASE: f32 = 120.0;
const BLACKCLAW_FLAME_BREATH_PER_LEVEL: f32 = 25.0;
const BLACKCLAW_BURN_BASE: f32 = 35.0;
const BLACKCLAW_BURN_PER_LEVEL: f32 = 5.0;
const BLACKCLAW_BURN_TICKS: u8 = 3;

const BLACKCLAW_STOMP_COOLDOWN: u64 = 9 * TICK_HZ;
const BLACKCLAW_STOMP_RADIUS: f32 = 4.5;
const BLACKCLAW_STOMP_BASE: f32 = 95.0;
const BLACKCLAW_STOMP_PER_LEVEL: f32 = 18.0;
const BLACKCLAW_STOMP_STUN_TICKS: u64 = TICK_HZ;

const BLACKCLAW_CLEAVE_RADIUS: f32 = 4.5;
const BLACKCLAW_CLEAVE_RATIO: f32 = 0.75;
const BLACKCLAW_TURRET_CLEAVE_BONUS: f32 = 0.50;

const GHOSTWING_SPIT_COOLDOWN: u64 = 5 * TICK_HZ;
const GHOSTWING_SPIT_RANGE: f32 = 9.5;
const GHOSTWING_SPIT_SPLASH_RADIUS: f32 = 2.5;
const GHOSTWING_SPIT_BASE: f32 = 110.0;
const GHOSTWING_SPIT_PER_LEVEL: f32 = 22.0;
const GHOSTWING_VENOM_BASE: f32 = 25.0;
const GHOSTWING_VENOM_PER_LEVEL: f32 = 5.0;
const GHOSTWING_VENOM_TICKS: u8 = 3;

const GHOSTWING_WING_BUFFET_COOLDOWN: u64 = 8 * TICK_HZ;
const GHOSTWING_WING_BUFFET_RADIUS: f32 = 5.0;
const GHOSTWING_WING_BUFFET_BASE: f32 = 90.0;
const GHOSTWING_WING_BUFFET_PER_LEVEL: f32 = 18.0;
const GHOSTWING_WING_BUFFET_KNOCKBACK: f32 = 2.5;
// Use the existing HeroKitContext::knockback presentation for a short push.
// The available native Rise fragments end before Ghostwing spawns.
const GHOSTWING_KNOCKBACK_SPEED: f32 = 12.0;
const GHOSTWING_KNOCKBACK_SECONDS: f32 = 0.25;
const GHOSTWING_WING_BUFFET_SLOW_STRENGTH: f32 = 0.40;
const GHOSTWING_WING_BUFFET_SLOW_TICKS: u64 = 2 * TICK_HZ;

/// Camp icon visibility codes mirroring wire `0x042C` (`CampVisibilityState`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CampVisibilityState5v5 {
    EmptyHidden = 0,
    EmptyVisible = 1,
    PopulatedHidden = 2,
    PopulatedVisible = 3,
}

/// Structured camp visibility transition for live `0x042C` replication.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CampVisibilityTransition5v5 {
    pub actor_id: u32,
    pub viewer_index: u8,
    pub state: CampVisibilityState5v5,
}

/// Closed classification of Sovereign's Rise jungle and boss camps.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CampKind5v5 {
    HealingAndSmallBear,
    GoldTreant,
    CrystalTreant,
    BigBearPair,
    WeaponTreant,
}

impl CampKind5v5 {
    pub const fn is_buff_camp(self) -> bool {
        matches!(self, Self::CrystalTreant | Self::WeaponTreant)
    }

    pub const fn marker_template(self) -> u16 {
        if self.is_buff_camp() { 350 } else { 349 }
    }

    pub const fn respawn_ticks(self) -> u64 {
        if self.is_buff_camp() {
            BUFF_CAMP_RESPAWN_TICKS
        } else {
            NORMAL_CAMP_RESPAWN_TICKS
        }
    }

    fn unit_specs(self) -> &'static [(EntityTemplate, &'static str)] {
        match self {
            Self::HealingAndSmallBear => &[
                (EntityTemplate::HealingTreant, "5v5_HealingTreant"),
                (EntityTemplate::SmallBear, "5v5_SmallBear"),
            ],
            Self::GoldTreant => &[(EntityTemplate::GoldTreant, "5v5_GoldTreant")],
            Self::CrystalTreant => &[(EntityTemplate::CrystalTreant, "5v5_CrystalTreant")],
            Self::BigBearPair => &[
                (EntityTemplate::BigBear, "5v5_BigBear"),
                (EntityTemplate::BigBear, "5v5_BigBear"),
            ],
            Self::WeaponTreant => &[(EntityTemplate::WeaponTreant, "5v5_WeaponTreant")],
        }
    }
}

#[derive(Clone, Copy)]
struct CampPlacement5v5 {
    actor_id: u32,
    kind: CampKind5v5,
    base: Position,
    yaw_180: bool,
    local_spawns: [Position; 2],
    local_timer: Position,
}

fn rotate_local(p: Position, yaw_180: bool) -> Position {
    if yaw_180 {
        Position { x: -p.x, y: -p.y }
    } else {
        p
    }
}

impl CampPlacement5v5 {
    fn world_pos(&self, local: Position) -> Position {
        let r = rotate_local(local, self.yaw_180);
        Position {
            x: self.base.x + r.x,
            y: self.base.y + r.y,
        }
    }
}

const CAMP_C1: Position = Position { x: 4.91, y: 2.15 };
const CAMP_C2: Position = Position { x: 1.42, y: 3.49 };
const CAMP_CT: Position = Position { x: 2.165, y: 2.82 };
const CAMP_D1: Position = Position { x: -3.16, y: -4.6 };
const CAMP_BB1: Position = Position { x: -1.36, y: 1.68 };
const CAMP_B1: Position = Position { x: 0.0, y: 0.0 };
const CAMP_B2: Position = Position { x: 0.03, y: 3.45 };
const CAMP_BT: Position = Position { x: 0.015, y: 1.725 };
const CAMP_BA1: Position = Position { x: 2.95, y: -2.88 };
const CAMP_A1: Position = Position { x: 4.17, y: -3.75 };
const CAMP_A2: Position = Position { x: 1.34, y: -5.32 };
const CAMP_AT: Position = Position {
    x: 2.755,
    y: -4.535,
};

const ORDINARY_CAMPS: [CampPlacement5v5; 12] = [
    CampPlacement5v5 {
        actor_id: 6580,
        kind: CampKind5v5::HealingAndSmallBear,
        base: Position { x: 21.96, y: -40.0 },
        yaw_180: true,
        local_spawns: [CAMP_C1, CAMP_C2],
        local_timer: CAMP_CT,
    },
    CampPlacement5v5 {
        actor_id: 6581,
        kind: CampKind5v5::HealingAndSmallBear,
        base: Position { x: -21.96, y: 40.0 },
        yaw_180: false,
        local_spawns: [CAMP_C1, CAMP_C2],
        local_timer: CAMP_CT,
    },
    CampPlacement5v5 {
        actor_id: 6582,
        kind: CampKind5v5::GoldTreant,
        base: Position {
            x: 31.05,
            y: -19.31,
        },
        yaw_180: true,
        local_spawns: [CAMP_D1, CAMP_D1],
        local_timer: CAMP_D1,
    },
    CampPlacement5v5 {
        actor_id: 6583,
        kind: CampKind5v5::GoldTreant,
        base: Position {
            x: -31.05,
            y: 19.31,
        },
        yaw_180: false,
        local_spawns: [CAMP_D1, CAMP_D1],
        local_timer: CAMP_D1,
    },
    CampPlacement5v5 {
        actor_id: 6584,
        kind: CampKind5v5::WeaponTreant,
        base: Position {
            x: 22.93,
            y: -26.66,
        },
        yaw_180: true,
        local_spawns: [CAMP_BB1, CAMP_BB1],
        local_timer: CAMP_BB1,
    },
    CampPlacement5v5 {
        actor_id: 6585,
        kind: CampKind5v5::WeaponTreant,
        base: Position {
            x: -22.93,
            y: 26.66,
        },
        yaw_180: false,
        local_spawns: [CAMP_BB1, CAMP_BB1],
        local_timer: CAMP_BB1,
    },
    CampPlacement5v5 {
        actor_id: 6586,
        kind: CampKind5v5::BigBearPair,
        base: Position { x: 34.47, y: 18.42 },
        yaw_180: true,
        local_spawns: [CAMP_B1, CAMP_B2],
        local_timer: CAMP_BT,
    },
    CampPlacement5v5 {
        actor_id: 6587,
        kind: CampKind5v5::BigBearPair,
        base: Position {
            x: -34.47,
            y: -18.42,
        },
        yaw_180: false,
        local_spawns: [CAMP_B1, CAMP_B2],
        local_timer: CAMP_BT,
    },
    CampPlacement5v5 {
        actor_id: 6588,
        kind: CampKind5v5::CrystalTreant,
        base: Position { x: 20.86, y: 20.11 },
        yaw_180: true,
        local_spawns: [CAMP_BA1, CAMP_BA1],
        local_timer: CAMP_BA1,
    },
    CampPlacement5v5 {
        actor_id: 6589,
        kind: CampKind5v5::CrystalTreant,
        base: Position {
            x: -20.86,
            y: -20.11,
        },
        yaw_180: false,
        local_spawns: [CAMP_BA1, CAMP_BA1],
        local_timer: CAMP_BA1,
    },
    CampPlacement5v5 {
        actor_id: 6590,
        kind: CampKind5v5::HealingAndSmallBear,
        base: Position { x: 22.88, y: 39.42 },
        yaw_180: true,
        local_spawns: [CAMP_A1, CAMP_A2],
        local_timer: CAMP_AT,
    },
    CampPlacement5v5 {
        actor_id: 6591,
        kind: CampKind5v5::HealingAndSmallBear,
        base: Position {
            x: -22.88,
            y: -39.42,
        },
        yaw_180: false,
        local_spawns: [CAMP_A1, CAMP_A2],
        local_timer: CAMP_AT,
    },
];

pub const BLACKCLAW_PIT_MARKER: u32 = 6566;
pub const GHOSTWING_PIT_MARKER: u32 = 6567;
const LEFT_BASE_SHOP: u32 = 6530;
const RIGHT_BASE_SHOP: u32 = 6531;
const LEFT_RIVER_SHOP: u32 = 6532;
const RIGHT_RIVER_SHOP: u32 = 6533;
const FIRST_CAMP_MARKER: u32 = ORDINARY_CAMPS[0].actor_id;
const LAST_CAMP_MARKER: u32 = ORDINARY_CAMPS[ORDINARY_CAMPS.len() - 1].actor_id;
const BLACKCLAW_PIT_POS: Position = Position { x: 2.85, y: -29.77 };
const GHOSTWING_PIT_POS: Position = Position { x: -2.85, y: 29.77 };
// The minimap timers in c65272bb #3482/3483 sit one unit in from the pit anchors.
const BLACKCLAW_MARKER_POS: Position = Position { x: 1.85, y: -28.77 };
const GHOSTWING_MARKER_POS: Position = Position { x: -1.85, y: 28.77 };

/// Ordinary minimap icons inherit the camp placement's rotation. Both pit icons face +Z.
pub fn camp_marker_forward(actor: u32) -> [f32; 3] {
    if ORDINARY_CAMPS
        .iter()
        .any(|camp| camp.actor_id == actor && camp.yaw_180)
    {
        [std::f32::consts::PI.sin(), 0.0, -1.0]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn fallback_unit_stats_raw(template: u16) -> Stats {
    if let Some(known) = EntityTemplate::from_raw(template) {
        let mut s = match known {
            EntityTemplate::HealingTreant => Stats::new(known, 920., 31., 100., 2.4, 3.6)
                .with_growth(Growth {
                    hp: 200.,
                    weapon: 11.,
                    ..Growth::default()
                })
                .with_bounty(50., 13.),
            EntityTemplate::SmallBear => Stats::new(known, 410., 15., 100., 1.0, 3.6)
                .with_growth(Growth {
                    hp: 120.,
                    weapon: 4.,
                    ..Growth::default()
                })
                .with_bounty(25., 6.),
            EntityTemplate::GoldTreant => Stats::new(known, 1280., 40., 100., 2.4, 3.6)
                .with_growth(Growth {
                    hp: 370.,
                    weapon: 15.,
                    ..Growth::default()
                })
                .with_bounty(220., 40.),
            EntityTemplate::BigBear => Stats::new(known, 710., 24., 100., 2.4, 3.6)
                .with_growth(Growth {
                    hp: 160.,
                    weapon: 7.,
                    ..Growth::default()
                })
                .with_bounty(90., 24.),
            EntityTemplate::WeaponTreant | EntityTemplate::CrystalTreant => {
                Stats::new(known, 1280., 40., 100., 2.4, 3.6)
                    .with_growth(Growth {
                        hp: 370.,
                        weapon: 15.,
                        ..Growth::default()
                    })
                    .with_bounty(80., 30.)
            }
            _ => Stats::new(known, 500., 20., 100., 2.0, 3.6),
        };
        s.shield = 100.;
        return s;
    }
    let mut s = match template {
        TEMPLATE_GHOSTWING => Stats::new(EntityTemplate::GoldTreant, 7500., 70., 100., 9.0, 3.3)
            .with_growth(Growth {
                hp: 1250.,
                weapon: 20.,
                ..Growth::default()
            })
            .with_bounty(0., 0.),
        TEMPLATE_BLACKCLAW_UNCAPTURED => {
            Stats::new(EntityTemplate::GoldTreant, 13500., 90., 100., 4.0, 2.8)
                .with_growth(Growth {
                    hp: 1750.,
                    weapon: 35.,
                    ..Growth::default()
                })
                .with_bounty(0., 0.)
        }
        TEMPLATE_BLACKCLAW_CAPTURED => {
            Stats::new(EntityTemplate::GoldTreant, 13500., 210., 100., 4.0, 4.0)
                .with_growth(Growth {
                    hp: 2500.,
                    weapon: 30.,
                    ..Growth::default()
                })
                .with_bounty(0., 0.)
        }
        _ => Stats::new(EntityTemplate::GoldTreant, 500., 20., 100., 2.0, 3.6),
    };
    s.id = template;
    s.shield = 100.;
    s
}

trait StatsGrowthExt {
    fn with_growth(self, growth: Growth) -> Self;
    fn with_bounty(self, gold: f32, xp: f32) -> Self;
}

impl StatsGrowthExt for Stats {
    fn with_growth(mut self, growth: Growth) -> Self {
        self.growth = growth;
        self
    }

    fn with_bounty(mut self, gold: f32, xp: f32) -> Self {
        self.physiology = Some(Physiology {
            hp_regen: 0.,
            hp_regen_growth: 0.,
            energy_regen: 0.,
            energy_regen_growth: 0.,
            attack_speed: 1.0,
            attack_speed_growth: 0.,
            as_scale_weight: 1.0,
            attack_delay: 0.3,
            collision_radius: 0.,
            sight: 10.0,
            gold_bounty: gold,
            xp_bounty: xp,
        });
        self
    }
}

/// Standard_5v5 has two minute breakpoints (+C4, +C8) followed
/// by three durations in seconds (+CC, +D0, +D4). The first slope
/// agrees with all five fallen-hero checkpoint timers in c65272bb.
pub(crate) fn hero_respawn_seconds(tick: u64) -> f32 {
    const FIRST: u64 = 22 * 60 * TICK_HZ;
    const LAST: u64 = 32 * 60 * TICK_HZ;
    if tick < FIRST {
        5. + 40. * tick as f32 / FIRST as f32
    } else if tick < LAST {
        45. + 30. * (tick - FIRST) as f32 / (LAST - FIRST) as f32
    } else {
        75.
    }
}

pub(crate) fn hero_respawn_ticks(tick: u64) -> u64 {
    (hero_respawn_seconds(tick) * TICK_HZ as f32).ceil() as u64
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecallState {
    pub started_tick: u64,
    pub complete_at: u64,
}

/// Active 5v5 buffs & channel state tracked per hero seat (`0..10`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeroBuffs5v5 {
    pub weapon_treant_until: u64,
    pub crystal_treant_until: u64,
    pub ghostwing_until: u64,
    pub homeguard_until: u64,
    pub river_bonus_speed: f32,
    pub last_combat_tick: u64,
    pub recall: Option<RecallState>,
}

/// Public snapshot of a hero's active 5v5 buffs/channels for inspection and tests.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hero5v5Status {
    pub weapon_treant_active: bool,
    pub crystal_treant_active: bool,
    pub ghostwing_active: bool,
    pub homeguard_active: bool,
    pub river_bonus_speed: f32,
    pub recalling_until: Option<u64>,
    pub in_own_spawn_stage: bool,
    pub in_enemy_spawn_stage: bool,
}

#[derive(Clone, Debug, Serialize)]
struct CampSlotState {
    actor_id: u32,
    kind: CampKind5v5,
    timer_pos: Position,
    spawns: [Position; 2],
    alive_ids: Vec<u32>,
    next_spawn_tick: Option<u64>,
    last_visibility: [Option<CampVisibilityState5v5>; 3],
}

impl CampSlotState {
    fn is_populated(&self) -> bool {
        !self.alive_ids.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
struct NeutralHome {
    home: Position,
    leash_radius: f32,
    camp_index: Option<usize>,
    is_boss: bool,
    resetting: bool,
}

#[derive(Clone, Debug, Serialize)]
struct BossPitState {
    entity_id: Option<u32>,
    next_spawn_tick: Option<u64>,
    captures: [u32; 2],
    pending_descent: Option<(u64, u8, u32)>,
    captured_id: Option<u32>,
    captured_team: Option<u8>,
    ability_a_ready_tick: u64,
    ability_b_ready_tick: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct BossBurnDot {
    source: u32,
    team: u8,
    target: u32,
    raw_per_tick: f32,
    remaining: u8,
    next_tick: u64,
}

#[derive(Clone, Serialize)]
struct UnitPalette5v5 {
    healing_treant: Stats,
    small_bear: Stats,
    gold_treant: Stats,
    big_bear: Stats,
    weapon_treant: Stats,
    crystal_treant: Stats,
    ghostwing: Stats,
    blackclaw_uncaptured: Stats,
    blackclaw_captured: Stats,
}

impl UnitPalette5v5 {
    fn from_data(data: Option<&GameData>) -> Self {
        let load_one = |template: u16, name: &str| {
            let mut s = data
                .and_then(|d| d.unit(name).map(|u| Stats::load(template, u, d)))
                .unwrap_or_else(|| fallback_unit_stats_raw(template));
            if s.speed <= 0. {
                s.speed = 3.5;
            }
            s
        };
        Self {
            healing_treant: load_one(EntityTemplate::HealingTreant.as_raw(), "5v5_HealingTreant"),
            small_bear: load_one(EntityTemplate::SmallBear.as_raw(), "5v5_SmallBear"),
            gold_treant: load_one(EntityTemplate::GoldTreant.as_raw(), "5v5_GoldTreant"),
            big_bear: load_one(EntityTemplate::BigBear.as_raw(), "5v5_BigBear"),
            weapon_treant: load_one(EntityTemplate::WeaponTreant.as_raw(), "5v5_WeaponTreant"),
            crystal_treant: load_one(EntityTemplate::CrystalTreant.as_raw(), "5v5_CrystalTreant"),
            ghostwing: load_one(TEMPLATE_GHOSTWING, "5v5_Ghostwing"),
            blackclaw_uncaptured: load_one(
                TEMPLATE_BLACKCLAW_UNCAPTURED,
                "5v5_Blackclaw_Uncaptured",
            ),
            blackclaw_captured: load_one(TEMPLATE_BLACKCLAW_CAPTURED, "5v5_Blackclaw_Captured"),
        }
    }

    fn stats_for_raw(&self, template: u16) -> Stats {
        match EntityTemplate::from_raw(template) {
            Some(EntityTemplate::HealingTreant) => self.healing_treant,
            Some(EntityTemplate::SmallBear) => self.small_bear,
            Some(EntityTemplate::GoldTreant) => self.gold_treant,
            Some(EntityTemplate::BigBear) => self.big_bear,
            Some(EntityTemplate::WeaponTreant) => self.weapon_treant,
            Some(EntityTemplate::CrystalTreant) => self.crystal_treant,
            _ => match template {
                TEMPLATE_GHOSTWING => self.ghostwing,
                TEMPLATE_BLACKCLAW_UNCAPTURED => self.blackclaw_uncaptured,
                TEMPLATE_BLACKCLAW_CAPTURED => self.blackclaw_captured,
                _ => fallback_unit_stats_raw(template),
            },
        }
    }
}

pub use crate::ecs::score::{AmbientGold, AmbientPayout};

/// Complete authoritative 5v5 Sovereign's Rise runtime state.
#[derive(Clone, Serialize)]
pub struct Map5v5State {
    palette: UnitPalette5v5,
    #[serde(skip_serializing_if = "Option::is_none")]
    assisted_team: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    solo_owner_team: Option<u8>,
    camps: Vec<CampSlotState>,
    neutral_homes: BTreeMap<u32, NeutralHome>,
    ghostwing: BossPitState,
    blackclaw: BossPitState,
    jungle_roles: std::collections::BTreeSet<u16>,
    jungle_assignment: [Option<bool>; 10],
    heroes: [HeroBuffs5v5; 10],
    #[serde(skip_serializing_if = "Option::is_none")]
    river: Option<river::River>,
    pending_camp_transitions: Vec<CampVisibilityTransition5v5>,
    boss_burns: Vec<BossBurnDot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    treant_roots: Vec<TreantRoot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    treant_rewards: Vec<treant_reward::TreantReward>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) turret_ramps: Vec<crate::maps::aral::turrets::Ramp>,
    #[serde(skip)]
    in_boss_cleave: bool,
}

impl Map5v5State {
    fn new(data: Option<&GameData>, maps: Option<&NativeMaps>) -> Self {
        let palette = UnitPalette5v5::from_data(data);
        let placed_override = maps.and_then(|m| {
            let level = m.solo()?;
            let mut list: Vec<_> = m.placed_camps(level).collect();
            list.sort_by_key(|c| c.placement.name.as_str());
            Some(list)
        });
        let camps = ORDINARY_CAMPS
            .iter()
            .map(|def| {
                let mut spawns = [
                    def.world_pos(def.local_spawns[0]),
                    def.world_pos(def.local_spawns[1]),
                ];
                let mut timer_pos = def.world_pos(def.local_timer);
                if let Some(ref placed) = placed_override
                    && let Some(found) = placed.iter().find(|c| {
                        let p = Position {
                            x: c.placement.pos[0],
                            y: c.placement.pos[2],
                        };
                        p.dist(def.base) < 1.5
                    })
                {
                    if let Some(m0) = found
                        .definition
                        .local_spawns
                        .iter()
                        .find(|s| s.name == "Spawn1")
                        .and_then(|s| found.spawn_position(s))
                    {
                        spawns[0] = Position { x: m0[0], y: m0[2] };
                    }
                    if let Some(m1) = found
                        .definition
                        .local_spawns
                        .iter()
                        .find(|s| s.name == "Spawn2")
                        .and_then(|s| found.spawn_position(s))
                    {
                        spawns[1] = Position { x: m1[0], y: m1[2] };
                    }
                    if let Some(mt) = found
                        .definition
                        .local_spawns
                        .iter()
                        .find(|s| s.name == "Timer")
                        .and_then(|s| found.spawn_position(s))
                    {
                        timer_pos = Position { x: mt[0], y: mt[2] };
                    }
                }
                CampSlotState {
                    actor_id: def.actor_id,
                    kind: def.kind,
                    timer_pos,
                    spawns,
                    alive_ids: Vec::new(),
                    next_spawn_tick: Some(CAMP_SPAWN_TICK),
                    last_visibility: [None; 3],
                }
            })
            .collect();
        Self {
            palette,
            camps,
            neutral_homes: BTreeMap::new(),
            ghostwing: BossPitState {
                entity_id: None,
                next_spawn_tick: Some(GHOSTWING_SPAWN_TICK),
                captures: [0; 2],
                pending_descent: None,
                captured_id: None,
                captured_team: None,
                ability_a_ready_tick: 0,
                ability_b_ready_tick: 0,
            },
            blackclaw: BossPitState {
                entity_id: None,
                next_spawn_tick: Some(BLACKCLAW_SPAWN_TICK),
                captures: [0; 2],
                pending_descent: None,
                captured_id: None,
                captured_team: None,
                ability_a_ready_tick: 0,
                ability_b_ready_tick: 0,
            },
            assisted_team: None,
            solo_owner_team: None,
            jungle_roles: data
                .and_then(GameData::cosmetics)
                .into_iter()
                .flat_map(|catalog| &catalog.heroes)
                .filter(|hero| hero.role_en.as_deref() == Some("Role: JUNGLER"))
                .filter_map(|hero| hero.entity_type_id)
                .collect(),
            jungle_assignment: [None; 10],
            heroes: [HeroBuffs5v5 {
                weapon_treant_until: 0,
                crystal_treant_until: 0,
                ghostwing_until: 0,
                homeguard_until: HOMEGUARD_MATCH_START_TICKS,
                river_bonus_speed: 0.,
                last_combat_tick: 0,
                recall: None,
            }; 10],
            river: None,
            pending_camp_transitions: Vec::new(),
            boss_burns: Vec::new(),
            treant_roots: Vec::new(),
            treant_rewards: Vec::new(),
            turret_ramps: Vec::new(),
            in_boss_cleave: false,
        }
    }

    pub(crate) fn digest(&self, hash: &mut impl std::io::Write) {
        serde_json::to_writer(hash, self).expect("finite 5v5 map state");
    }

    pub(crate) fn at_river_shop(&self, tick: u64, pos: Position) -> bool {
        tick >= RIVER_SHOP_SPAWN_TICK
            && (pos.dist(RIVER_SHOP_LEFT) <= 4.5 || pos.dist(RIVER_SHOP_RIGHT) <= 4.5)
    }

    pub(crate) fn is_resetting(&self, id: u32) -> bool {
        self.neutral_homes
            .get(&id)
            .is_some_and(|home| home.resetting)
    }
}

fn scaled_unit_stats(mut base: Stats, level: u8) -> (Stats, f32) {
    let extra = f32::from(level.saturating_sub(1));
    let max_hp = base.hp + base.growth.hp * extra;
    base.hp = max_hp;
    base.weapon += base.growth.weapon * extra;
    (base, max_hp)
}

fn camp_level_at(tick: u64, scaling_start_secs: u64, max_level: u8) -> u8 {
    let secs = tick / TICK_HZ;
    let extra = secs.saturating_sub(scaling_start_secs) / 120;
    (1 + extra as u8).min(max_level)
}

/// Checks whether a position lies inside the diagonal central Sovereign's Rise river channel,
/// returning the outward flow unit direction if present.
pub fn river_outward_flow(p: Position) -> Option<Position> {
    // Axis from center (0, 0) toward RRiverShop (16.3, 33.6), mirrored for LRiverShop (-16.3, -33.6).
    let len = (16.3_f32 * 16.3 + 33.6 * 33.6).sqrt();
    let ux = 16.3 / len;
    let uy = 33.6 / len;
    let proj = p.x * ux + p.y * uy;
    if proj.abs() > 58.0 {
        return None;
    }
    let perp = (-p.x * uy + p.y * ux).abs();
    if perp > 6.0 {
        return None;
    }
    let sign = if proj >= 0. { 1.0 } else { -1.0 };
    Some(Position {
        x: ux * sign,
        y: uy * sign,
    })
}

pub fn in_5v5_bounds(p: Position) -> bool {
    (-110.0..=110.0).contains(&p.x) && (-70.0..=70.0).contains(&p.y)
}

fn fallback_in_spawn_stage(team: u8, p: Position) -> bool {
    let x_ok = if team == 0 {
        (-105.82..=-86.51).contains(&p.x)
    } else {
        (86.51..=105.82).contains(&p.x)
    };
    x_ok && (-10.15..=10.15).contains(&p.y)
}

// Solo Rise c65272bb: StartMatch at 5.116s and the five weapon modifiers
// at 6.372s. The local simulation starts on StartMatch and runs at 20 Hz.
const SOLO_ASSIST_START: u64 = 5 * TICK_HZ / 4;
const SOLO_WEAPON_AMPLIFIER: f32 = 0.1;

impl Room<'_> {
    /// Configure full 5v5 Sovereign's Rise mechanics atop the 5v5 20-turret / 6-armory map.
    pub fn use_sovereigns_rise_5v5(&mut self, data: Option<&GameData>) -> Result<(), String> {
        if self.tick != 0 {
            return Err("5v5 Sovereign's Rise setup requires an unstarted world".into());
        }
        if self.map_5v5.is_some() {
            return Ok(());
        }
        self.use_solo_mid_lane()?;
        let maps = data.and_then(|d| d.native_maps());
        if let Some(m) = maps
            && self.native_navigation.is_none()
        {
            self.install_native_navigation(m)?;
        }
        // 5v5 map disables legacy Solo 18-camp preloader so Map5v5 owns camp lifecycle & timers.
        self.native_camps = None;
        for index in 0..self.entities.len() {
            let hero = &mut self.entities[index];
            if hero.kind == Kind::Hero {
                let mut slots = crate::AralInventory::starting();
                for &held in &hero.inventory {
                    slots = slots
                        .with_purchase(&[], held)
                        .ok_or("invalid opening inventory")?;
                }
                hero.aral_inventory = Some(Box::new(slots));
            }
        }
        self.map_5v5 = Some(Box::new(Map5v5State::new(data, maps)));
        Ok(())
    }

    pub fn is_5v5_enabled(&self) -> bool {
        self.map_5v5.is_some()
    }

    /// Shopkeepers and minimap markers live in the client actor table without
    /// a corresponding sim entity. A projectile or effect can advance next_id
    /// into the middle of a reserved range before the next unit or ward spawns.
    pub(crate) fn next_actor_id(&self) -> u32 {
        if self.is_5v5_enabled() {
            self.next_rise_actor_id()
        } else {
            self.next_id
        }
    }

    fn next_rise_actor_id(&self) -> u32 {
        const WIRE_OFFSET: u32 = 1499;
        match self.next_id.saturating_add(WIRE_OFFSET) {
            LEFT_BASE_SHOP..=RIGHT_RIVER_SHOP => RIGHT_RIVER_SHOP + 1 - WIRE_OFFSET,
            BLACKCLAW_PIT_MARKER..=GHOSTWING_PIT_MARKER => GHOSTWING_PIT_MARKER + 1 - WIRE_OFFSET,
            FIRST_CAMP_MARKER..=LAST_CAMP_MARKER => LAST_CAMP_MARKER + 1 - WIRE_OFFSET,
            _ => self.next_id,
        }
    }

    /// During advance_5v5 the map is held locally, so the generic spawner
    /// cannot infer the map from self.map_5v5. Check each member of a camp
    /// independently in case a pair straddles the start of a reserved range.
    fn spawn_rise_unit(&mut self, team: u8, kind: Kind, stats: Stats, pos: Position) -> u32 {
        self.next_id = self.next_rise_actor_id();
        self.spawn_with_stats(team, kind, stats, pos, false)
    }

    /// Set by the Solo opening independently of bot difficulty. Shared Rise
    /// rooms can have bots as well, but never configure a Solo owner.
    pub fn is_solo_rise(&self) -> bool {
        self.solo_rise_owner_team().is_some()
    }

    pub fn solo_rise_owner_team(&self) -> Option<u8> {
        self.map_5v5.as_ref()?.solo_owner_team
    }

    /// The first 03F8 accompanies a fresh wave unit, even if its AI has
    /// not yet run. Read the same road without consuming its route index.
    pub fn solo_birth_corner(&self, id: u32) -> Option<Position> {
        let index = self.entities.gameplay_index(id)?;
        let actor = self.entities.view(index);
        crate::maps::rise_lane::lane_template(&actor)?;
        let side = actor.solo_side();
        let mut nav = crate::ecs::components::ActorNavigation {
            solo_side: side,
            ..Default::default()
        };
        if side == 0 {
            let origin = self.layout.wave(actor.team, 0);
            Some(crate::nav::solo_route::march(
                actor.team, origin, &mut nav, origin,
            ))
        } else {
            let origin = crate::maps::solo_side::anchor(actor.team, side);
            Some(crate::maps::solo_side::march(
                actor.team, origin, &mut nav, origin,
            ))
        }
    }

    /// Capture the opening player's side once. Bot takeover and reconnects
    /// must not move the assistance to another side or remove it.
    pub fn configure_solo_rise_owner(&mut self, seat: usize) {
        if self.tick == 0
            && let Some(owner) = self.entities.get(seat)
            && owner.kind == Kind::Hero
            && !owner.bot
        {
            let team = owner.team;
            let assisted = self.bot_difficulty == Some(halcyon_data::BotDifficulty::VeryEasy);
            if let Some(map) = self.map_5v5.as_mut() {
                map.solo_owner_team.get_or_insert(team);
                map.river.get_or_insert_with(river::River::default);
                if assisted {
                    map.assisted_team.get_or_insert(team);
                }
            }
        }
    }

    fn solo_rise_assisted_team(&self) -> Option<u8> {
        let map = self.map_5v5.as_ref()?;
        map.assisted_team.filter(|_| self.tick >= SOLO_ASSIST_START)
    }

    pub(crate) fn solo_rise_weapon_pct(&self, hero: &crate::Entity) -> f32 {
        if hero.kind == Kind::Hero && self.solo_rise_assisted_team() == Some(hero.team) {
            SOLO_WEAPON_AMPLIFIER
        } else {
            0.0
        }
    }

    /// c65272bb: Inara A hits Idris for 80 * 1.5 / 1.2 crystal,
    /// while camp 327 hits the two Tonys for 9.6 vs 19.2. The reduction
    /// follows the target hero, not the opposing bots or their lane units.
    pub(crate) fn solo_rise_damage_multiplier(
        &self,
        src: u32,
        target: &crate::Entity,
        school: DamageSchool,
        origin: crate::DamageOrigin,
    ) -> f32 {
        let Some(team) = self.solo_rise_assisted_team() else {
            return 1.0;
        };
        if school == DamageSchool::True || src == target.id {
            return 1.0;
        }
        let Some(source) = self.index(src).map(|i| &self.entities[i]) else {
            return 1.0;
        };
        if source.team == target.team {
            return 1.0;
        }
        if target.kind == Kind::Hero && target.team == team {
            0.5
        } else if source.kind == Kind::Hero
            && source.team == team
            && school == DamageSchool::Crystal
            && origin != crate::DamageOrigin::ItemProc
        {
            1.5
        } else {
            1.0
        }
    }

    /// An explicit draft lane takes precedence over the catalog's default role.
    pub fn set_5v5_jungle_assignment(&mut self, seat: usize, jungle: bool) {
        if let Some(map) = self.map_5v5.as_mut()
            && let Some(slot) = map.jungle_assignment.get_mut(seat)
        {
            *slot = Some(jungle);
        }
    }

    pub(crate) fn is_5v5_jungler(&self, index: usize) -> bool {
        let Some(map) = self.map_5v5.as_ref() else {
            return false;
        };
        let hero = &self.entities[index];
        hero.kind == Kind::Hero
            && map.jungle_assignment.get(index).is_some_and(|role| {
                role.unwrap_or_else(|| map.jungle_roles.contains(&hero.type_id))
            })
    }

    pub(crate) fn draft_jungle_5v5(&self, index: usize) -> Option<bool> {
        self.map_5v5
            .as_ref()?
            .jungle_assignment
            .get(index)
            .copied()
            .flatten()
    }

    /// Static map geometry only. A bot scouting a camp must not see occupants,
    /// current population, or the server's next spawn tick through this API.
    pub(crate) fn camp_locations_5v5(
        &self,
    ) -> impl Iterator<Item = (CampKind5v5, Position, [Position; 2])> + '_ {
        self.map_5v5.iter().flat_map(|map| {
            map.camps
                .iter()
                .map(|camp| (camp.kind, camp.timer_pos, camp.spawns))
        })
    }

    pub fn ambient_gold_5v5(&self, id: u32) -> Option<&AmbientGold> {
        self.map_5v5.as_ref()?;
        self.ambient_gold(id)
    }

    /// Returns the wire shopkeeper actor ID (`6530` left base, `6531` right base,
    /// `6532` left river, `6533` right river) if `id` is an alive hero currently
    /// eligible to buy at an unlocked 5v5 item shop.
    pub fn shop_5v5_keeper_for_actor(&self, id: u32) -> Option<u32> {
        let hero_idx = self.index(id)?;
        let hero = &self.entities[hero_idx];
        if hero.kind != Kind::Hero || self.entities.hp(hero_idx) <= 0. || self.winner.is_some() {
            return None;
        }
        let hero_pos = self.entities.position(hero_idx);
        if self
            .map_5v5
            .as_ref()
            .is_some_and(|map| map.at_river_shop(self.tick, hero_pos))
        {
            return Some(if hero_pos.x < 0. {
                LEFT_RIVER_SHOP
            } else {
                RIGHT_RIVER_SHOP
            });
        }
        if self.at_item_shop(hero_idx) {
            return Some(if hero.team == 0 {
                LEFT_BASE_SHOP
            } else {
                RIGHT_BASE_SHOP
            });
        }
        None
    }

    pub(crate) fn hero_buffs_5v5(&self, id: u32) -> Option<&HeroBuffs5v5> {
        let map = self.map_5v5.as_ref()?;
        let idx = usize::try_from(id.checked_sub(1)?).ok()?;
        map.heroes.get(idx)
    }

    pub fn hero_5v5_status(&self, id: u32) -> Option<Hero5v5Status> {
        let buffs = self.hero_buffs_5v5(id)?;
        let (e_idx, entity) = self.entities.iter().enumerate().find(|(_, e)| e.id == id)?;
        let pos = self.entities.position(e_idx);
        Some(Hero5v5Status {
            weapon_treant_active: buffs.weapon_treant_until > self.tick,
            crystal_treant_active: buffs.crystal_treant_until > self.tick,
            ghostwing_active: buffs.ghostwing_until > self.tick,
            homeguard_active: buffs.homeguard_until > self.tick
                && (buffs.last_combat_tick == 0
                    || self.tick >= buffs.last_combat_tick.saturating_add(COMBAT_LOCKOUT_TICKS)),
            river_bonus_speed: buffs.river_bonus_speed,
            recalling_until: buffs.recall.map(|r| r.complete_at),
            in_own_spawn_stage: self.in_spawn_stage(entity.team, pos),
            in_enemy_spawn_stage: self.in_spawn_stage(1 - entity.team, pos),
        })
    }

    /// Drains pending `0x042C` camp visibility transitions emitted on simulated ticks.
    pub fn take_5v5_camp_transitions(&mut self) -> Vec<CampVisibilityTransition5v5> {
        self.map_5v5
            .as_mut()
            .map(|m| std::mem::take(&mut m.pending_camp_transitions))
            .unwrap_or_default()
    }

    /// Current cached camp marker visibility states `[viewer0, viewer1, viewer2]`.
    pub fn camp_5v5_markers(
        &self,
    ) -> Vec<(
        u32,
        CampKind5v5,
        Position,
        [Option<CampVisibilityState5v5>; 3],
    )> {
        let Some(map) = &self.map_5v5 else {
            return Vec::new();
        };
        map.camps
            .iter()
            .map(|c| (c.actor_id, c.kind, c.timer_pos, c.last_visibility))
            .collect()
    }

    /// World placements for camp & boss minimap markers (`6580..=6591`, `6566`, `6567`).
    pub fn camp_5v5_declarations(&self) -> Vec<(u32, u16, Position)> {
        let Some(map) = &self.map_5v5 else {
            return Vec::new();
        };
        let mut out: Vec<_> = map
            .camps
            .iter()
            .map(|c| (c.actor_id, c.kind.marker_template(), c.timer_pos))
            .collect();
        out.push((BLACKCLAW_PIT_MARKER, 351, BLACKCLAW_MARKER_POS));
        out.push((GHOSTWING_PIT_MARKER, 352, GHOSTWING_MARKER_POS));
        out
    }

    pub(crate) fn minimap_camps_5v5(&self) -> Vec<super::minimap::MinimapCamp> {
        use super::minimap::MinimapCamp;
        use halcyon_data::EntityTemplate;
        let Some(map) = &self.map_5v5 else {
            return Vec::new();
        };
        let mut camps: Vec<_> = map
            .camps
            .iter()
            .zip(40..)
            .map(|(camp, slot)| MinimapCamp {
                actor: camp.actor_id,
                slot,
                template: EntityTemplate::from_raw(camp.kind.marker_template())
                    .expect("minimap template"),
                position: camp.timer_pos,
                populated: camp.is_populated(),
                next_spawn_tick: camp.next_spawn_tick,
                first_spawn_tick: Some(CAMP_SPAWN_TICK),
                cached_visibility: camp.last_visibility,
            })
            .collect();
        for (slot, actor, pit, position, template, first_spawn_tick) in [
            (
                38,
                BLACKCLAW_PIT_MARKER,
                &map.blackclaw,
                BLACKCLAW_MARKER_POS,
                EntityTemplate::MinimapIconBlackclaw,
                BLACKCLAW_SPAWN_TICK,
            ),
            (
                39,
                GHOSTWING_PIT_MARKER,
                &map.ghostwing,
                GHOSTWING_MARKER_POS,
                EntityTemplate::MinimapIconGhostwing,
                GHOSTWING_SPAWN_TICK,
            ),
        ] {
            camps.push(MinimapCamp {
                actor,
                template,
                slot,
                position,
                first_spawn_tick: Some(first_spawn_tick),
                populated: pit.entity_id.is_some(),
                next_spawn_tick: pit.next_spawn_tick,
                cached_visibility: [None; 3],
            });
        }
        camps
    }

    pub fn ghostwing_status(&self) -> Option<(Option<u32>, [u32; 2])> {
        let map = self.map_5v5.as_ref()?;
        Some((map.ghostwing.entity_id, map.ghostwing.captures))
    }

    pub fn blackclaw_status(&self) -> Option<(Option<u32>, Option<u32>, [u32; 2])> {
        let map = self.map_5v5.as_ref()?;
        Some((
            map.blackclaw.entity_id,
            map.blackclaw.captured_id,
            map.blackclaw.captures,
        ))
    }

    /// Directly inspect whether `team` is in its own or enemy `spawn_stage` polygon/bounds.
    pub fn in_spawn_stage(&self, team: u8, pos: Position) -> bool {
        if let Some(nav) = &self.native_navigation {
            nav.in_spawn_stage(team, pos)
        } else if self.map_5v5.is_none() {
            self.layout.at_base(team, pos, true)
        } else {
            fallback_in_spawn_stage(team, pos)
        }
    }

    pub(crate) fn is_5v5_resetting(&self, id: u32) -> bool {
        self.map_5v5.as_ref().is_some_and(|m| m.is_resetting(id))
    }

    pub(crate) fn recall_channel_ticks(&self) -> u64 {
        RECALL_CHANNEL_TICKS
    }

    /// Crowd control that refuses standing actions such as Recall and taunts.
    pub(crate) fn channel_crowd_controlled(&self, i: usize) -> bool {
        let tick = self.tick;
        let status = self.entities.status(i);
        status.stun.active(tick)
            || status.root.active(tick)
            || status.silence.active(tick)
            || self.entities.hero_kit(i).is_some_and(|k| {
                tick < k.fear_until || tick < k.sleep_until || tick < k.taunt_until
            })
    }

    pub(crate) fn begin_recall(&mut self, i: usize) -> Result<(), &'static str> {
        let tick = self.tick;
        if self.winner.is_some() {
            return Err("match ended");
        }
        if self.entities.hp(i) <= 0. {
            return Err("dead");
        }
        if self.entities[i].kind != Kind::Hero {
            return Err("not a hero");
        }
        if matches!(self.layout, crate::ecs::rules::Layout::Aral { .. }) {
            return Err("recall disabled in ARAL");
        }
        if self.blitz_prep_active() {
            return Err("blitz prep active");
        }
        if self.channel_crowd_controlled(i) {
            return Err("crowd controlled");
        }
        let id = self.entities[i].id;
        let seat = id
            .checked_sub(1)
            .and_then(|s| usize::try_from(s).ok())
            .ok_or("not a hero")?;
        if seat >= 10 {
            return Err("not a hero");
        }
        self.interrupt_emote_taunt(i);
        let duration_ticks = self.recall_channel_ticks();
        self.entities.set_order(i, Command::Stop);
        self.entities.combat_clock_mut(i).winding = None;
        self.cancel_active_channel_beams_pending(id, false);
        self.cancel_pending_cast(i);
        let recall = RecallState {
            started_tick: tick,
            complete_at: tick + duration_ticks,
        };
        self.state.recall_states[seat] = Some(recall);
        if let Some(map) = self.state.map_5v5.as_mut() {
            map.heroes[seat].recall = Some(recall);
        }
        self.state
            .pending_item_events
            .push(LifecycleEvent::RecallStarted { id, duration_ticks }.into());
        self.record_pending_sim_buff(crate::ActiveSimBuff {
            instance: crate::ecs::world::sim_buff_instance(id, crate::SimBuffKind::RecallChannel),
            target: id,
            source: id,
            kind: crate::SimBuffKind::RecallChannel,
            remaining_seconds: duration_ticks as f32 / TICK_HZ as f32,
            stacks: 1,
        });
        Ok(())
    }

    pub(crate) fn interrupt_recall(&mut self, id: u32, events: &mut Vec<Event>) {
        let Some(seat) = id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return;
        };
        if seat >= 10 {
            return;
        }
        let had = self.state.recall_states[seat].take().is_some();
        let had_5v5 = self
            .state
            .map_5v5
            .as_mut()
            .is_some_and(|map| map.heroes[seat].recall.take().is_some());
        if had || had_5v5 {
            events.push(LifecycleEvent::RecallInterrupted { id }.into());
            self.emit_sim_buff_removed(id, crate::SimBuffKind::RecallChannel, false, events);
        }
    }

    /// Hero commands also end a running taunt emote.
    pub(crate) fn interrupt_recall_from_command(&mut self, i: usize) {
        self.interrupt_emote_taunt(i);
        let id = self.entities[i].id;
        let Some(seat) = id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return;
        };
        if seat >= 10 {
            return;
        }
        let had = self.state.recall_states[seat].take().is_some();
        let had_5v5 = self
            .state
            .map_5v5
            .as_mut()
            .is_some_and(|map| map.heroes[seat].recall.take().is_some());
        if had || had_5v5 {
            self.pending_item_events
                .push(LifecycleEvent::RecallInterrupted { id }.into());
            let mut rem_ev = Vec::new();
            self.emit_sim_buff_removed(id, crate::SimBuffKind::RecallChannel, false, &mut rem_ev);
            self.pending_item_events.extend(rem_ev);
        }
    }

    pub(crate) fn advance_recalls(&mut self, events: &mut Vec<Event>) {
        let tick = self.tick;
        for idx in 0..self.entities.len().min(10) {
            let e = &self.entities[idx];
            if e.kind != Kind::Hero {
                continue;
            }
            let id = e.id;
            let Some(seat) = id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
                continue;
            };
            if seat >= 10 {
                continue;
            }
            let Some(recall) = self.state.recall_states[seat] else {
                continue;
            };
            let hp = self.entities.hp(idx);
            if hp <= 0. {
                self.state.recall_states[seat] = None;
                if let Some(map) = self.state.map_5v5.as_mut() {
                    map.heroes[seat].recall = None;
                }
                self.emit_sim_buff_removed(id, crate::SimBuffKind::RecallChannel, false, events);
                continue;
            }
            let status = self.entities.status(idx);
            let kit_cc = self.entities.hero_kit(idx).is_some_and(|k| {
                tick < k.fear_until || tick < k.sleep_until || tick < k.taunt_until
            });
            let cc_blocked = status.stun.active(tick)
                || status.root.active(tick)
                || status.silence.active(tick)
                || kit_cc;
            if cc_blocked {
                self.state.recall_states[seat] = None;
                if let Some(map) = self.state.map_5v5.as_mut() {
                    map.heroes[seat].recall = None;
                }
                events.push(LifecycleEvent::RecallInterrupted { id }.into());
                self.emit_sim_buff_removed(id, crate::SimBuffKind::RecallChannel, false, events);
            } else if tick >= recall.complete_at {
                self.state.recall_states[seat] = None;
                if let Some(map) = self.state.map_5v5.as_mut() {
                    map.heroes[seat].recall = None;
                    map.heroes[seat].homeguard_until = tick + HOMEGUARD_DURATION_TICKS;
                }
                let e_meta = &self.entities[idx];
                let home_pos = self.layout.home(e_meta.id, e_meta.team, e_meta.kind);
                self.entities.set_position(idx, home_pos);
                self.entities.set_order(idx, Command::Stop);
                self.entities.combat_clock_mut(idx).winding = None;
                self.entities.navigation_mut(idx).path = Default::default();
                if let Some(nav) = &mut self.native_navigation {
                    nav.forget_route(id);
                }
                // Official recall landing grants an immediate +25% max HP & Energy burst.
                let mut vitals = self.entities.vitals(idx);
                let hp_before = vitals.hp;
                let en_before = vitals.energy;
                vitals.hp = (vitals.hp + vitals.max_hp * 0.25).min(vitals.max_hp);
                vitals.energy = (vitals.energy + vitals.max_energy * 0.25).min(vitals.max_energy);
                self.entities.set_vitals_accounted(
                    idx,
                    vitals,
                    crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                );
                self.emit_sim_buff_removed(id, crate::SimBuffKind::RecallChannel, true, events);
                events.push(
                    LifecycleEvent::RecallComplete {
                        id,
                        position: home_pos,
                    }
                    .into(),
                );
                events.push(
                    LifecycleEvent::Move {
                        id,
                        position: home_pos,
                    }
                    .into(),
                );
                if vitals.hp > hp_before {
                    events.push(
                        crate::CombatEvent::Heal {
                            source: id,
                            target: id,
                            amount: vitals.hp - hp_before,
                            hp: vitals.hp,
                            kind: crate::HealKind::Fountain,
                        }
                        .into(),
                    );
                }
                if vitals.energy > en_before {
                    events.push(
                        crate::ProgressionEvent::EnergyRestored {
                            id,
                            amount: vitals.energy - en_before,
                            energy: vitals.energy,
                        }
                        .into(),
                    );
                }
            }
        }
    }

    /// Solo sends the river effect itself. Other modes use StatBlock[18] L1.
    pub(crate) fn river_speed_5v5_bonus(&self, hero_id: u32) -> f32 {
        let Some(map) = self.map_5v5.as_ref() else {
            return 0.;
        };
        let Some(seat) = hero_id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return 0.;
        };
        map.heroes.get(seat).map_or(0., |b| b.river_bonus_speed)
    }

    /// Client-local 5v5 Homeguard (`def=254`/`def=253`) linearly decaying speed boost
    /// (applied via `action_speed_boost` outside `StatBlock[18]` so it never double-counts).
    pub(crate) fn homeguard_5v5_speed(&self, hero_id: u32) -> f32 {
        let Some(map) = self.map_5v5.as_ref() else {
            return 0.;
        };
        let Some(seat) = hero_id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return 0.;
        };
        let Some(buffs) = map.heroes.get(seat) else {
            return 0.;
        };
        if buffs.homeguard_until > self.tick
            && (buffs.last_combat_tick == 0
                || self.tick >= buffs.last_combat_tick.saturating_add(COMBAT_LOCKOUT_TICKS))
        {
            let rem = buffs.homeguard_until.saturating_sub(self.tick) as f32;
            let span = if self.tick <= HOMEGUARD_MATCH_START_TICKS {
                HOMEGUARD_MATCH_START_TICKS as f32
            } else {
                HOMEGUARD_DURATION_TICKS as f32
            };
            HOMEGUARD_SPEED_BONUS * (rem / span).clamp(0.0, 1.0)
        } else {
            0.
        }
    }

    #[cfg(test)]
    pub(crate) fn move_speed_5v5_bonus(&self, hero_id: u32) -> f32 {
        self.river_speed_5v5_bonus(hero_id) + self.homeguard_5v5_speed(hero_id)
    }

    /// Cancels 5v5 Homeguard immediately upon entering hero combat.
    pub(crate) fn interrupt_5v5_homeguard(&mut self, seat: usize, events: &mut Vec<Event>) {
        let tick = self.tick;
        let Some(map) = self.state.map_5v5.as_mut() else {
            return;
        };
        let Some(hero_buffs) = map.heroes.get_mut(seat) else {
            return;
        };
        if hero_buffs.homeguard_until > tick {
            hero_buffs.homeguard_until = 0;
            if let Some(actor) = self.entities.get(seat).map(|e| e.id) {
                self.emit_sim_buff_removed(
                    actor,
                    crate::SimBuffKind::SpawnStageMatchStartSpeedBoost,
                    false,
                    events,
                );
            }
        }
    }

    pub(crate) fn hero_5v5_weapon_multiplier(&self, src_id: u32, target_kind: Kind) -> f32 {
        let Some(map) = self.map_5v5.as_ref() else {
            return 1.0;
        };
        let Some(seat) = src_id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return 1.0;
        };
        let Some(buffs) = map.heroes.get(seat) else {
            return 1.0;
        };
        let mut mult = 1.0;
        if buffs.weapon_treant_until > self.tick {
            mult += WEAPON_TREANT_AMP;
        }
        if buffs.ghostwing_until > self.tick {
            mult += if matches!(target_kind, Kind::Tower | Kind::Crystal | Kind::Armory) {
                GHOSTWING_STRUCTURE_AMP
            } else {
                GHOSTWING_COMBAT_AMP
            };
        }
        mult
    }

    pub(crate) fn hero_5v5_crystal_multiplier(&self, src_id: u32, target_kind: Kind) -> f32 {
        let Some(map) = self.map_5v5.as_ref() else {
            return 1.0;
        };
        let Some(seat) = src_id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return 1.0;
        };
        let Some(buffs) = map.heroes.get(seat) else {
            return 1.0;
        };
        let mut mult = 1.0;
        if buffs.crystal_treant_until > self.tick {
            mult += CRYSTAL_TREANT_AMP;
        }
        if buffs.ghostwing_until > self.tick {
            mult += if matches!(target_kind, Kind::Tower | Kind::Crystal | Kind::Armory) {
                GHOSTWING_STRUCTURE_AMP
            } else {
                GHOSTWING_COMBAT_AMP
            };
        }
        mult
    }

    /// True-sight check for turrets (`10.5m`) and globally visible captured Blackclaw.
    pub(crate) fn has_5v5_true_sight_at(&self, team: u8, pos: Position, target_id: u32) -> bool {
        if self.map_5v5.is_none() {
            return false;
        }
        if self
            .map_5v5
            .as_ref()
            .is_some_and(|m| m.blackclaw.captured_id == Some(target_id))
        {
            return true;
        }
        self.entities.any_unordered(|(e, tf, vitals)| {
            e.team == team
                && vitals.hp > 0.
                && e.kind == Kind::Tower
                && tf.position.dist(pos) <= TURRET_TRUE_SIGHT_RADIUS
        })
    }

    pub(crate) fn on_5v5_damage(&mut self, src_id: u32, target_id: u32, events: &mut Vec<Event>) {
        let tick = self.tick;
        self.interrupt_recall(target_id, events);
        let cleave_team = {
            let Some(map) = self.map_5v5.as_mut() else {
                return;
            };
            for id in [src_id, target_id] {
                if let Some(seat) = id.checked_sub(1).and_then(|s| usize::try_from(s).ok())
                    && seat < 10
                {
                    map.heroes[seat].last_combat_tick = tick;
                    if map.river.is_none() || id == target_id {
                        map.heroes[seat].river_bonus_speed = 0.;
                    }
                }
            }
            if !map.in_boss_cleave && map.blackclaw.captured_id == Some(src_id) {
                map.in_boss_cleave = true;
                map.blackclaw.captured_team
            } else {
                None
            }
        };
        if let Some(bc_team) = cleave_team {
            self.apply_blackclaw_turret_cleave(src_id, bc_team, target_id, events);
            if let Some(map) = self.map_5v5.as_mut() {
                map.in_boss_cleave = false;
            }
        }
    }

    fn apply_blackclaw_turret_cleave(
        &mut self,
        bc_id: u32,
        bc_team: u8,
        primary_target_id: u32,
        events: &mut Vec<Event>,
    ) {
        let Some(bc_idx) = self.index(bc_id) else {
            return;
        };
        let bc_weapon = self.entities[bc_idx].stats.weapon;
        let Some(center) = self
            .index(primary_target_id)
            .map(|ti| self.entities.position(ti))
        else {
            return;
        };
        if bc_weapon <= 0. {
            return;
        }
        let targets: Vec<(u32, Kind, f32)> = (0..self.entities.len())
            .filter_map(|j| {
                let e = &self.entities[j];
                (self.entities.hp(j) > 0.
                    && e.team < 2
                    && e.team != bc_team
                    && !self.structure_protected(e)
                    && matches!(
                        e.kind,
                        Kind::Hero | Kind::Minion | Kind::Tower | Kind::Armory | Kind::Crystal
                    )
                    && self.entities.position(j).dist(center) <= BLACKCLAW_CLEAVE_RADIUS)
                    .then_some((e.id, e.kind, e.stats.armor))
            })
            .collect();
        for (tid, kind, armor) in targets {
            let is_structure = matches!(kind, Kind::Tower | Kind::Armory | Kind::Crystal);
            let raw = if tid == primary_target_id {
                if kind == Kind::Tower {
                    bc_weapon * BLACKCLAW_TURRET_CLEAVE_BONUS
                } else {
                    continue;
                }
            } else if is_structure {
                bc_weapon * BLACKCLAW_CLEAVE_RATIO * (1.0 + BLACKCLAW_TURRET_CLEAVE_BONUS)
            } else {
                bc_weapon * BLACKCLAW_CLEAVE_RATIO
            };
            let dmg = crate::items::shop::mitigated(raw, armor, 0.);
            if let Some(tj) = self.index(tid) {
                self.apply_damage(
                    bc_id,
                    bc_team,
                    tj,
                    dmg,
                    (DamageSchool::Weapon, ImpactEffect::Standard),
                    events,
                );
            }
        }
    }

    pub(crate) fn on_5v5_basic_hit(&mut self, src_id: u32, target_idx: usize) {
        let Some(map) = self.map_5v5.as_ref() else {
            return;
        };
        let Some(seat) = src_id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
            return;
        };
        if seat >= 10 || map.heroes[seat].weapon_treant_until <= self.tick {
            return;
        }
        let tick = self.state.tick;
        let status = self.entities.status_mut(target_idx);
        if !status.blocks_movement_impairment(tick) {
            status.slow_from(
                src_id,
                WEAPON_TREANT_SLOW_FACTOR,
                tick + WEAPON_TREANT_SLOW_TICKS,
                tick,
            );
        }
    }
}

/// Context describing a slain neutral or captured boss unit in 5v5 mode.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NeutralDeath5v5 {
    pub(crate) dead_id: u32,
    pub(crate) dead_pos: Position,
    pub(crate) dead_type_id: u16,
    pub(crate) killer_id: u32,
    pub(crate) killer_team: u8,
    pub(crate) bounty: u32,
    pub(crate) xp: f32,
}

impl Room<'_> {
    pub(crate) fn handle_5v5_neutral_death(
        &mut self,
        dead: NeutralDeath5v5,
        events: &mut Vec<Event>,
    ) -> bool {
        let NeutralDeath5v5 {
            dead_id,
            dead_type_id,
            killer_id,
            killer_team,
            ..
        } = dead;
        let Some(mut map) = self.map_5v5.take() else {
            return false;
        };
        let tick = self.tick;
        let is_blackclaw_captured = map.blackclaw.captured_id == Some(dead_id);
        let is_blackclaw_pit = map.blackclaw.entity_id == Some(dead_id);
        let is_ghostwing = map.ghostwing.entity_id == Some(dead_id);
        let home_entry = map.neutral_homes.remove(&dead_id);
        // The controller belongs to this camp actor. A kill after the
        // map phase must still cancel its pending field on this tick.
        map.treant_roots.retain(|root| root.owner != dead_id);

        if is_blackclaw_captured {
            map.blackclaw.captured_id = None;
            map.blackclaw.captured_team = None;
            map.blackclaw.next_spawn_tick = Some(tick + BOSS_RESPAWN_TICKS);
            self.map_5v5 = Some(map);
            return true;
        }

        if let Some(entry) = home_entry
            && let Some(camp_idx) = entry.camp_index
        {
            let camp = &mut map.camps[camp_idx];
            camp.alive_ids.retain(|&id| id != dead_id);
            if camp.alive_ids.is_empty() {
                camp.next_spawn_tick = Some(tick + camp.kind.respawn_ticks());
            }
            // Team-sharing gold and XP among killer + nearby alive teammates.
            let extra_gold = if dead_type_id == EntityTemplate::GoldTreant.as_raw() {
                60
            } else {
                0
            };
            // XP progression consults the active map to select the passive
            // payment clock. Restore it before publishing the camp rewards.
            self.map_5v5 = Some(map);
            self.distribute_5v5_camp_rewards(&dead, extra_gold, events);
            // Apply specific Treant buffs to killer hero.
            if let Some(killer_idx) = self.index(killer_id)
                && self.entities[killer_idx].kind == Kind::Hero
                && self.entities.hp(killer_idx) > 0.
                && let Some(seat) = killer_id
                    .checked_sub(1)
                    .and_then(|s| usize::try_from(s).ok())
                && seat < 10
            {
                self.queue_treant_reward(dead_id, killer_id, dead_type_id, events);
                match EntityTemplate::from_raw(dead_type_id) {
                    Some(EntityTemplate::WeaponTreant) => {
                        self.map_5v5.as_mut().unwrap().heroes[seat].weapon_treant_until =
                            tick + WEAPON_TREANT_DURATION_TICKS;
                        events.push(
                            ObjectiveEvent::CampBuffApplied {
                                actor: killer_id,
                                source: dead_id,
                                template: dead_type_id,
                            }
                            .into(),
                        );
                    }
                    Some(EntityTemplate::CrystalTreant) => {
                        self.map_5v5.as_mut().unwrap().heroes[seat].crystal_treant_until =
                            tick + CRYSTAL_TREANT_DURATION_TICKS;
                        events.push(
                            ObjectiveEvent::CampBuffApplied {
                                actor: killer_id,
                                source: dead_id,
                                template: dead_type_id,
                            }
                            .into(),
                        );
                    }
                    _ => {}
                }
            }
            return true;
        }

        if is_ghostwing && killer_team < 2 {
            map.ghostwing.entity_id = None;
            map.ghostwing.captures[usize::from(killer_team)] += 1;
            map.ghostwing.next_spawn_tick = Some(tick + BOSS_RESPAWN_TICKS);
            let ts = &mut self.state.team_scores[usize::from(killer_team)];
            ts.ghostwing_captures += 1;
            ts.first_ghostwing_capture_seconds
                .get_or_insert(tick as f64 / TICK_HZ as f64);
            for i in 0..self.entities.len().min(10) {
                let (hero_id, hero_kind, hero_team) = {
                    let hero = &self.entities[i];
                    (hero.id, hero.kind, hero.team)
                };
                if hero_kind == Kind::Hero && hero_team == killer_team {
                    let cur_gold = self.entities.gold(i);
                    self.entities.set_gold_accounted(
                        i,
                        cur_gold + 160,
                        crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                    );
                    self.state.scores[(hero_id - 1) as usize]
                        .gold_income
                        .last_hit_bounties += 160;
                    events.push(
                        ProgressionEvent::GoldAward {
                            id: hero_id,
                            amount: 160,
                            reward: crate::RewardSource::Bounty,
                        }
                        .into(),
                    );
                    if self.entities.hp(i) > 0. {
                        let lvl = self.entities.level(i);
                        let barrier = 300. + 40. * f32::from(lvl.saturating_sub(1));
                        {
                            let status = self.entities.status_mut(i);
                            let current = if status.barrier_until > tick {
                                status.barrier
                            } else {
                                0.
                            };
                            status.barrier = current.max(barrier);
                            status.barrier_until =
                                status.barrier_until.max(tick + GHOSTWING_DURATION_TICKS);
                        }
                        self.entities.sync_shield_state(i, tick);
                        if let Some(seat) =
                            hero_id.checked_sub(1).and_then(|s| usize::try_from(s).ok())
                            && seat < 10
                        {
                            map.heroes[seat].ghostwing_until = tick + GHOSTWING_DURATION_TICKS;
                        }
                    }
                }
            }
            events.push(ObjectiveEvent::GhostwingCaptured { team: killer_team }.into());
            self.map_5v5 = Some(map);
            return true;
        }

        if is_blackclaw_pit && killer_team < 2 {
            map.blackclaw.entity_id = None;
            map.blackclaw.captures[usize::from(killer_team)] += 1;
            let cap_count = map.blackclaw.captures[usize::from(killer_team)];
            map.blackclaw.pending_descent =
                Some((tick + BLACKCLAW_DESCENT_TICKS, killer_team, cap_count));
            let ts = &mut self.state.team_scores[usize::from(killer_team)];
            ts.blackclaw_captures += 1;
            ts.first_blackclaw_capture_seconds
                .get_or_insert(tick as f64 / TICK_HZ as f64);
            for i in 0..self.entities.len().min(10) {
                let (hero_id, hero_kind, hero_team) = {
                    let hero = &self.entities[i];
                    (hero.id, hero.kind, hero.team)
                };
                if hero_kind == Kind::Hero && hero_team == killer_team {
                    let cur_gold = self.entities.gold(i);
                    self.entities.set_gold_accounted(
                        i,
                        cur_gold + 160,
                        crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                    );
                    self.state.scores[(hero_id - 1) as usize]
                        .gold_income
                        .last_hit_bounties += 160;
                    events.push(
                        ProgressionEvent::GoldAward {
                            id: hero_id,
                            amount: 160,
                            reward: crate::RewardSource::Bounty,
                        }
                        .into(),
                    );
                }
            }
            events.push(ObjectiveEvent::BlackclawCaptured { team: killer_team }.into());
            self.map_5v5 = Some(map);
            return true;
        }

        self.map_5v5 = Some(map);
        false
    }

    fn distribute_5v5_camp_rewards(
        &mut self,
        dead: &NeutralDeath5v5,
        extra_gold: u32,
        events: &mut Vec<Event>,
    ) {
        let &NeutralDeath5v5 {
            dead_pos: pos,
            killer_id,
            killer_team,
            bounty,
            xp,
            ..
        } = dead;
        if killer_team >= 2 {
            return;
        }
        // All ten observed Solo camp kills in c65272bb use the unit bounty
        // with an unflagged gold delta. In particular #42072 pays 220 for
        // the Gold Treant. There is no second payment for the last hitter.
        let solo_last_hit = self.is_solo_rise()
            && matches!(
                EntityTemplate::from_raw(dead.dead_type_id),
                Some(
                    EntityTemplate::HealingTreant
                        | EntityTemplate::GoldTreant
                        | EntityTemplate::CrystalTreant
                        | EntityTemplate::BigBear
                        | EntityTemplate::SmallBear
                )
            );
        let mut allies = [0usize; 5];
        let mut count = 0usize;
        for j in 0..self.entities.len().min(10) {
            let (aid, a_team, a_kind) = {
                let a = &self.entities[j];
                (a.id, a.team, a.kind)
            };
            if a_team != killer_team || a_kind != Kind::Hero || self.entities.hp(j) <= 0. {
                continue;
            }
            let near = aid == killer_id || self.entities.position(j).dist(pos) <= TEAM_SHARE_RADIUS;
            if !near {
                continue;
            }
            let (share, reward) = if aid == killer_id && solo_last_hit {
                (
                    bounty,
                    crate::RewardSource::CampLastHit {
                        victim: dead.dead_id,
                        template: dead.dead_type_id,
                    },
                )
            } else if aid == killer_id {
                (bounty + extra_gold, crate::RewardSource::Bounty)
            } else {
                (
                    (bounty * 3 / 10) + (extra_gold / 2),
                    crate::RewardSource::Bounty,
                )
            };
            if share > 0 {
                let cur_gold = self.entities.gold(j);
                self.entities.set_gold_accounted(
                    j,
                    cur_gold + share,
                    crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                );
                let income = &mut self.state.scores[(aid - 1) as usize].gold_income;
                if aid == killer_id {
                    income.last_hit_bounties += u64::from(share);
                } else {
                    income.lane_proximity_awards += u64::from(share);
                }
                events.push(
                    ProgressionEvent::GoldAward {
                        id: aid,
                        amount: share,
                        reward,
                    }
                    .into(),
                );
            }
            if count < allies.len() {
                allies[count] = j;
                count += 1;
            }
        }
        if count > 0 && xp > 0. {
            let share_xp = if count == 1 {
                xp
            } else {
                xp * 1.2 / count as f32
            };
            for &j in &allies[..count] {
                self.award_xp(j, share_xp, events);
            }
        }
    }

    /// Additional per-second HP regeneration folded into the 1 Hz 5v5 Rise
    /// pulse (Ghostwing out-of-combat regen and Ironguard Contract ambient HP).
    pub(crate) fn five_v_five_bonus_hp_regen_per_sec(&self, index: usize) -> f32 {
        let mut bonus = 0.;
        if self.entities[index].has_item(crate::BasicItem::IronguardContract) {
            bonus += self.state.shop.effect_rules.passive.ironguard_hp_regen;
        }
        if let Some(map) = self.map_5v5.as_ref()
            && let Some(seat) = self.entities[index]
                .id
                .checked_sub(1)
                .and_then(|s| usize::try_from(s).ok())
            && let Some(buffs) = map.heroes.get(seat)
            && buffs.ghostwing_until > self.tick
            && self.tick >= buffs.last_combat_tick.saturating_add(OOC_DELAY_TICKS)
        {
            bonus += self.entities.max_hp(index) * 0.04;
        }
        bonus
    }

    /// Additional per-second energy regeneration folded into the 1 Hz 5v5 Rise
    /// pulse (Crystal Treant, Ghostwing out-of-combat regen, and Ironguard Contract).
    pub(crate) fn five_v_five_bonus_energy_regen_per_sec(&self, index: usize) -> f32 {
        let mut bonus = 0.;
        if self.entities[index].has_item(crate::BasicItem::IronguardContract) {
            bonus += self.state.shop.effect_rules.passive.ironguard_energy_regen;
        }
        if let Some(map) = self.map_5v5.as_ref()
            && let Some(seat) = self.entities[index]
                .id
                .checked_sub(1)
                .and_then(|s| usize::try_from(s).ok())
            && let Some(buffs) = map.heroes.get(seat)
        {
            if buffs.crystal_treant_until > self.tick {
                bonus += CRYSTAL_TREANT_ENERGY_PER_SEC;
            }
            if buffs.ghostwing_until > self.tick
                && self.tick >= buffs.last_combat_tick.saturating_add(OOC_DELAY_TICKS)
            {
                bonus += self.entities.max_energy(index) * 0.03;
            }
        }
        bonus
    }

    /// Report continuous Rise gains with the next one-second regeneration
    /// pulse. The map must be in place, since Alpha's meter depends on it.
    pub(crate) fn credit_5v5_regen(&mut self, index: usize, hp: f32, energy: f32) {
        // Only hero kits flush these totals.
        if !self.is_5v5_enabled() || !self.hero_kit_enabled() {
            return;
        }
        let primary_energy = self
            .actor_secondary_resource(self.entities[index].id)
            .is_none();
        let clock = self.entities.combat_clock_mut(index);
        clock.pending_hp_regen += hp.max(0.);
        if primary_energy {
            clock.pending_energy_regen += energy.max(0.);
        }
    }

    pub(crate) fn advance_5v5(&mut self, events: &mut Vec<Event>) {
        self.advance_recalls(events);
        let tick = self.tick;

        if tick == SOLO_ASSIST_START
            && let Some(team) = self.solo_rise_assisted_team()
        {
            for hero in self
                .entities
                .iter()
                .filter(|e| e.kind == Kind::Hero && e.team == team)
            {
                events.push(
                    CombatEvent::DynamicStatDelta {
                        actor: hero.id,
                        source: hero.id,
                        stat: crate::NativeItemStat::WeaponPowerAmplifier,
                        delta: SOLO_WEAPON_AMPLIFIER,
                    }
                    .into(),
                );
            }
        }

        // 0. Solo uses the map's outer-turret controller. Keep the existing
        // standalone SoloMid and non-Solo rules independent of its clock.
        const TURRET_POWER_START_TICKS: u64 = 64 * TICK_HZ;
        const TURRET_POWER_INTERVAL_TICKS: u64 = 60 * TICK_HZ;
        const TURRET_POWER_MAX_STACKS: u64 = 15;
        if self.is_solo_rise() {
            self.advance_outer_turret_power(events);
            self.advance_backdoor_barriers();
        } else if matches!(self.layout, crate::ecs::rules::Layout::SoloMid { .. })
            && let Some(elapsed) = tick.checked_sub(TURRET_POWER_START_TICKS)
            && elapsed.is_multiple_of(TURRET_POWER_INTERVAL_TICKS)
            && elapsed / TURRET_POWER_INTERVAL_TICKS < TURRET_POWER_MAX_STACKS
        {
            for idx in 0..self.entities.len() {
                if self.entities[idx].kind == Kind::Tower && self.entities.hp(idx) > 0.0 {
                    let tower_id = self.entities[idx].id;
                    self.entities[idx].stats.weapon += 10.0;
                    events.push(
                        crate::CombatEvent::DynamicStatDelta {
                            actor: tower_id,
                            source: tower_id,
                            stat: crate::NativeItemStat::WeaponPower,
                            delta: 10.0,
                        }
                        .into(),
                    );
                }
            }
        }

        let Some(mut map) = self.map_5v5.take() else {
            return;
        };

        // 1. Spawn / respawn the 12 ordinary jungle camps.
        let camp_level = camp_level_at(tick, 120, 7);
        for idx in 0..map.camps.len() {
            if map.camps[idx].next_spawn_tick == Some(tick) && map.camps[idx].alive_ids.is_empty() {
                map.camps[idx].next_spawn_tick = None;
                let specs = map.camps[idx].kind.unit_specs();
                for (u_i, &(template, _)) in specs.iter().enumerate() {
                    let base = map.palette.stats_for_raw(template.as_raw());
                    let (scaled, max_hp) = scaled_unit_stats(base, camp_level);
                    let pos = map.camps[idx].spawns[u_i.min(1)];
                    let id = self.spawn_rise_unit(NEUTRAL_TEAM, Kind::Neutral, scaled, pos);
                    let spawned_idx = self.entities.len() - 1;
                    self.entities.set_level_accounted(
                        spawned_idx,
                        camp_level,
                        crate::ecs::actors::SilentProgressionReason::SpawnInit,
                    );
                    let mut v = self.entities.vitals(spawned_idx);
                    v.max_hp = max_hp;
                    v.hp = max_hp;
                    self.entities.set_vitals_accounted(
                        spawned_idx,
                        v,
                        crate::ecs::actors::SilentVitalsReason::SpawnInit,
                    );
                    map.camps[idx].alive_ids.push(id);
                    map.neutral_homes.insert(
                        id,
                        NeutralHome {
                            home: pos,
                            leash_radius: CAMP_LEASH_RADIUS,
                            camp_index: Some(idx),
                            is_boss: false,
                            resetting: false,
                        },
                    );
                    events.push(LifecycleEvent::Spawn { id }.into());
                }
            }
        }

        // 2. Spawn / respawn Ghostwing (`BossCamp_BotLeft`, 9:00).
        if map.ghostwing.next_spawn_tick == Some(tick) && map.ghostwing.entity_id.is_none() {
            map.ghostwing.next_spawn_tick = None;
            let level = camp_level_at(tick, 360, 10);
            let (scaled, max_hp) =
                scaled_unit_stats(map.palette.stats_for_raw(TEMPLATE_GHOSTWING), level);
            let id = self.spawn_rise_unit(NEUTRAL_TEAM, Kind::Neutral, scaled, GHOSTWING_PIT_POS);
            let spawned_idx = self.entities.len() - 1;
            self.entities.set_level_accounted(
                spawned_idx,
                level,
                crate::ecs::actors::SilentProgressionReason::SpawnInit,
            );
            let mut v = self.entities.vitals(spawned_idx);
            v.max_hp = max_hp;
            v.hp = max_hp;
            self.entities.set_vitals_accounted(
                spawned_idx,
                v,
                crate::ecs::actors::SilentVitalsReason::SpawnInit,
            );
            map.ghostwing.entity_id = Some(id);
            map.ghostwing.ability_a_ready_tick = 0;
            map.ghostwing.ability_b_ready_tick = 0;
            map.neutral_homes.insert(
                id,
                NeutralHome {
                    home: GHOSTWING_PIT_POS,
                    leash_radius: BOSS_LEASH_RADIUS,
                    camp_index: None,
                    is_boss: true,
                    resetting: false,
                },
            );
            events.push(LifecycleEvent::Spawn { id }.into());
        }

        // 3. Spawn / respawn uncaptured Blackclaw (`BossCamp_TopRight`, 15:00).
        if map.blackclaw.next_spawn_tick == Some(tick)
            && map.blackclaw.entity_id.is_none()
            && map.blackclaw.captured_id.is_none()
            && map.blackclaw.pending_descent.is_none()
        {
            map.blackclaw.next_spawn_tick = None;
            let level = camp_level_at(tick, 720, 7);
            let (scaled, max_hp) = scaled_unit_stats(
                map.palette.stats_for_raw(TEMPLATE_BLACKCLAW_UNCAPTURED),
                level,
            );
            let id = self.spawn_rise_unit(NEUTRAL_TEAM, Kind::Neutral, scaled, BLACKCLAW_PIT_POS);
            let spawned_idx = self.entities.len() - 1;
            self.entities.set_level_accounted(
                spawned_idx,
                level,
                crate::ecs::actors::SilentProgressionReason::SpawnInit,
            );
            let mut v = self.entities.vitals(spawned_idx);
            v.max_hp = max_hp;
            v.hp = max_hp;
            self.entities.set_vitals_accounted(
                spawned_idx,
                v,
                crate::ecs::actors::SilentVitalsReason::SpawnInit,
            );
            map.blackclaw.entity_id = Some(id);
            map.blackclaw.ability_a_ready_tick = 0;
            map.blackclaw.ability_b_ready_tick = 0;
            map.neutral_homes.insert(
                id,
                NeutralHome {
                    home: BLACKCLAW_PIT_POS,
                    leash_radius: BOSS_LEASH_RADIUS,
                    camp_index: None,
                    is_boss: true,
                    resetting: false,
                },
            );
            events.push(LifecycleEvent::Spawn { id }.into());
        }

        // 4. Launch captured Blackclaw down mid lane after 15s descent delay.
        if let Some((due, team, captures)) = map.blackclaw.pending_descent
            && tick >= due
        {
            map.blackclaw.pending_descent = None;
            let level = camp_level_at(tick, 720, 7);
            let effective_level = level.saturating_add(((captures.saturating_sub(1)) * 2) as u8);
            let (mut scaled, mut max_hp) = scaled_unit_stats(
                map.palette.stats_for_raw(TEMPLATE_BLACKCLAW_CAPTURED),
                effective_level,
            );
            // Explicit consecutive-capture scaling (each capture adds +20% HP and +15% WP).
            if captures > 1 {
                let stack = (captures - 1) as f32;
                max_hp *= 1.0 + 0.20 * stack;
                scaled.hp = max_hp;
                scaled.weapon *= 1.0 + 0.15 * stack;
            }
            let pos = Position { x: 0.0, y: 0.0 };
            let goal = self.layout.objective(1 - team);
            let id = self.spawn_rise_unit(team, Kind::Minion, scaled, pos);
            let spawned_idx = self.entities.len() - 1;
            self.entities.set_level_accounted(
                spawned_idx,
                effective_level,
                crate::ecs::actors::SilentProgressionReason::SpawnInit,
            );
            let mut v = self.entities.vitals(spawned_idx);
            v.max_hp = max_hp;
            v.hp = max_hp;
            self.entities.set_vitals_accounted(
                spawned_idx,
                v,
                crate::ecs::actors::SilentVitalsReason::SpawnInit,
            );
            self.entities.set_order(spawned_idx, Command::MoveTo(goal));
            map.blackclaw.captured_id = Some(id);
            map.blackclaw.captured_team = Some(team);
            map.blackclaw.ability_a_ready_tick = 0;
            map.blackclaw.ability_b_ready_tick = 0;
            events.push(LifecycleEvent::Spawn { id }.into());
            events.push(ObjectiveEvent::BlackclawUnleashed { id, team }.into());
        }

        // 5. Captured Blackclaw mid-lane targeting: prioritize enemy mid structures/minions/heroes.
        if let (Some(bc_id), Some(bc_team)) =
            (map.blackclaw.captured_id, map.blackclaw.captured_team)
            && let Some(bc_idx) = self.index(bc_id)
            && self.entities.hp(bc_idx) > 0.
        {
            let bc_pos = self.entities.position(bc_idx);
            let bc_range = self.entities[bc_idx].stats.range;
            let goal = self.layout.objective(1 - bc_team);
            let mut best_target: Option<(u8, f32, u32)> = None;
            for (j, other) in self.entities.iter().enumerate() {
                if other.team == bc_team || self.entities.hp(j) <= 0. || other.team >= 2 {
                    continue;
                }
                if self.structure_protected(other) {
                    continue;
                }
                let other_pos = self.entities.position(j);
                let d = bc_pos.dist(other_pos);
                if d > bc_range + 4.0 {
                    continue;
                }
                let prio = match other.kind {
                    Kind::Tower | Kind::Armory | Kind::Crystal if other_pos.y.abs() <= 14.0 => 0,
                    Kind::Minion if other_pos.y.abs() <= 12.0 => 1,
                    Kind::Hero if other_pos.y.abs() <= 12.0 => 2,
                    _ => continue,
                };
                let candidate = (prio, d, other.id);
                if best_target.is_none_or(|b| candidate < b) {
                    best_target = Some(candidate);
                }
            }
            if let Some((_, _, target_id)) = best_target {
                self.entities.set_order(bc_idx, Command::Attack(target_id));
            } else {
                self.entities.set_order(bc_idx, Command::MoveTo(goal));
            }
        }

        // 6. Jungle & Boss Leash / Pursuit Reset.
        let ids: Vec<u32> = map.neutral_homes.keys().copied().collect();
        for nid in ids {
            let Some(ni) = self.index(nid) else {
                continue;
            };
            let v = self.entities.vitals(ni);
            let e_pos = self.entities.position(ni);
            let e_order = self.entities.order(ni);
            let e = &self.entities[ni];
            let (e_hp, e_range, e_speed, e_max_hp) = (v.hp, e.stats.range, e.stats.speed, v.max_hp);
            if e_hp <= 0. {
                continue;
            }
            let Some((home, leash_radius, was_resetting)) = map
                .neutral_homes
                .get(&nid)
                .map(|h| (h.home, h.leash_radius, h.resetting))
            else {
                continue;
            };
            let mut now_resetting = was_resetting;
            if !now_resetting {
                let out_of_leash = e_pos.dist(home) > leash_radius;
                let target_escaped = match e_order {
                    Command::Attack(tid) => self.index(tid).is_none_or(|tj| {
                        self.entities.hp(tj) <= 0.
                            || self.entities.position(tj).dist(home) > leash_radius + e_range + 1.5
                    }),
                    _ => false,
                };
                if out_of_leash || target_escaped {
                    now_resetting = true;
                    self.entities.set_order(ni, Command::Stop);
                    self.entities.combat_clock_mut(ni).winding = None;
                }
            }
            if now_resetting {
                let speed = (e_speed.max(3.5) * 1.8) / TICK_HZ as f32;
                let next_pos = e_pos.advance(home, speed);
                let e_id = self.entities[ni].id;
                self.entities.set_position(ni, next_pos);
                self.regenerate_neutral(ni, e_max_hp * 0.01, events);
                if next_pos != e_pos {
                    events.push(
                        LifecycleEvent::Move {
                            id: e_id,
                            position: next_pos,
                        }
                        .into(),
                    );
                }
                if next_pos.dist(home) <= 0.35 {
                    self.entities.set_position(ni, home);
                    self.regenerate_neutral(ni, e_max_hp, events);
                    self.entities.set_order(ni, Command::Stop);
                    now_resetting = false;
                    if map.ghostwing.entity_id == Some(nid) {
                        map.ghostwing.ability_a_ready_tick = 0;
                        map.ghostwing.ability_b_ready_tick = 0;
                    } else if map.blackclaw.entity_id == Some(nid) {
                        map.blackclaw.ability_a_ready_tick = 0;
                        map.blackclaw.ability_b_ready_tick = 0;
                    }
                }
            }
            if let Some(home_info) = map.neutral_homes.get_mut(&nid) {
                home_info.resetting = now_resetting;
            }
        }

        // 7. Per-hero 5v5 stage buffs (`Recharge` / `Murder` / `Homeguard`), Treant/Ghostwing
        //    regens, and River speed boost.
        for idx in 0..self.entities.len().min(10) {
            let (id, team, hp) = {
                let e = &self.entities[idx];
                if e.kind != Kind::Hero {
                    continue;
                }
                (e.id, e.team, self.entities.hp(idx))
            };
            let Some(seat) = id.checked_sub(1).and_then(|s| usize::try_from(s).ok()) else {
                continue;
            };
            if seat >= 10 {
                continue;
            }
            if hp <= 0. {
                map.heroes[seat].recall = None;
                map.heroes[seat].river_bonus_speed = 0.;
                continue;
            }

            let cur_pos = self.entities.position(idx);
            let in_own = self.in_spawn_stage(team, cur_pos);
            let in_enemy = self.in_spawn_stage(1 - team, cur_pos);
            if in_own {
                // Homeguard refresh (preserve longer 20s match-start window). The regeneration
                // step already applies and reports Buff_SpawnStage_Recharge.
                map.heroes[seat].homeguard_until = map.heroes[seat]
                    .homeguard_until
                    .max(tick + HOMEGUARD_DURATION_TICKS);
            }
            if in_enemy {
                // Buff_SpawnStage_Murder laser: bypasses shields/barriers to kill divers.
                let crystal_src = self
                    .entities
                    .iter()
                    .find(|e| e.kind == Kind::Crystal && e.team == 1 - team)
                    .map_or(0, |c| c.id);
                {
                    let status = self.entities.status_mut(idx);
                    status.barrier = 0.;
                    status.barrier_until = 0;
                }
                self.entities.sync_shield_state(idx, tick);
                self.map_5v5 = Some(map);
                self.apply_damage(
                    crystal_src,
                    1 - team,
                    idx,
                    STAGE_MURDER_TRUE_DAMAGE_PER_TICK,
                    (DamageSchool::True, ImpactEffect::Standard),
                    events,
                );
                map = self.map_5v5.take().unwrap();
                if self.entities.hp(idx) <= 0. {
                    continue;
                }
            }

            // Ghostwing out-of-combat regenerating barrier. Crystal Treant and
            // Ghostwing HP/energy regeneration are applied directly in the 1 Hz
            // 5v5 pulse (`five_v_five_bonus_*_regen_per_sec`) so no unreported
            // per-tick regen accumulates between whole-second ticks.
            if map.heroes[seat].ghostwing_until > tick
                && tick
                    >= map.heroes[seat]
                        .last_combat_tick
                        .saturating_add(OOC_DELAY_TICKS)
            {
                let lvl = self.entities.level(idx);
                let target_barrier = 300. + 40. * f32::from(lvl.saturating_sub(1));
                {
                    let status = self.entities.status_mut(idx);
                    status.barrier = status.barrier.max(target_barrier);
                    status.barrier_until = map.heroes[seat].ghostwing_until;
                }
                self.entities.sync_shield_state(idx, tick);
            }

            // River speed boost (`Buff_GameObjectives_River5v5Bonus`).
            let river_flow = if let Some(river) = &mut map.river {
                river.advance(id, seat, tick, cur_pos, events)
            } else if tick
                >= map.heroes[seat]
                    .last_combat_tick
                    .saturating_add(COMBAT_LOCKOUT_TICKS)
            {
                river_outward_flow(cur_pos)
            } else {
                None
            };
            let river_speed = if let Some(flow) = river_flow {
                match self.entities.order(idx) {
                    Command::MoveTo(goal) => {
                        let d = cur_pos.dist(goal);
                        if d > 0.05 {
                            let dir_x = (goal.x - cur_pos.x) / d;
                            let dir_y = (goal.y - cur_pos.y) / d;
                            let dot = dir_x * flow.x + dir_y * flow.y;
                            if dot > 0.1 {
                                RIVER_FLOW_SPEED_BONUS
                            } else if dot >= -0.35 {
                                RIVER_CROSS_SPEED_BONUS
                            } else {
                                0.
                            }
                        } else {
                            RIVER_CROSS_SPEED_BONUS
                        }
                    }
                    _ => RIVER_CROSS_SPEED_BONUS,
                }
            } else {
                0.
            };
            map.heroes[seat].river_bonus_speed = river_speed;
        }

        // 8. Evaluate `0x042C` CampVisibility transitions across observer (`0`) and teams (`1`, `2`).
        // Restore `self.map_5v5` before visibility queries so `sees_position` honors 5v5 free-roam rules.
        let timer_positions: Vec<Position> = map.camps.iter().map(|c| c.timer_pos).collect();
        self.map_5v5 = Some(map);
        self.advance_treant_roots(events);
        self.advance_treant_rewards(events);
        let seen_by_team: Vec<[bool; 2]> = timer_positions
            .iter()
            .map(|&timer_pos| {
                [
                    self.sees_position(0, timer_pos),
                    self.sees_position(1, timer_pos),
                ]
            })
            .collect();
        let map = self.map_5v5.as_mut().expect("restored 5v5 map state");
        for (idx, camp) in map.camps.iter_mut().enumerate() {
            let populated = camp.is_populated();
            let next_obs = if tick >= CAMP_SPAWN_TICK {
                if populated {
                    CampVisibilityState5v5::PopulatedVisible
                } else {
                    CampVisibilityState5v5::EmptyVisible
                }
            } else {
                CampVisibilityState5v5::EmptyHidden
            };
            if camp.last_visibility[0] != Some(next_obs) {
                camp.last_visibility[0] = Some(next_obs);
                map.pending_camp_transitions
                    .push(CampVisibilityTransition5v5 {
                        actor_id: camp.actor_id,
                        viewer_index: 0,
                        state: next_obs,
                    });
            }
            for (team, &seen) in seen_by_team[idx].iter().enumerate() {
                let viewer_idx = team + 1;
                let prev = camp.last_visibility[viewer_idx];
                let next_state = if seen {
                    if populated {
                        CampVisibilityState5v5::PopulatedVisible
                    } else {
                        CampVisibilityState5v5::EmptyVisible
                    }
                } else if prev.is_none() {
                    CampVisibilityState5v5::EmptyHidden
                } else if populated && matches!(prev, Some(CampVisibilityState5v5::EmptyHidden)) {
                    // Initial spawn / timed respawn reveals populated icon state on minimap.
                    CampVisibilityState5v5::PopulatedHidden
                } else if matches!(
                    prev,
                    Some(
                        CampVisibilityState5v5::PopulatedVisible
                            | CampVisibilityState5v5::PopulatedHidden
                    )
                ) {
                    CampVisibilityState5v5::PopulatedHidden
                } else {
                    CampVisibilityState5v5::EmptyHidden
                };
                if prev != Some(next_state) {
                    camp.last_visibility[viewer_idx] = Some(next_state);
                    map.pending_camp_transitions
                        .push(CampVisibilityTransition5v5 {
                            actor_id: camp.actor_id,
                            viewer_index: viewer_idx as u8,
                            state: next_state,
                        });
                }
            }
        }

        // 9. Advance Blackclaw & Ghostwing cooldown-driven boss special abilities and DoTs.
        self.advance_boss_abilities(events);
        self.advance_boss_burns(events);
    }

    fn boss_combat_context(&self, boss_id: u32) -> Option<(Position, u8, u8, Position)> {
        let map = self.map_5v5.as_ref()?;
        if map.is_resetting(boss_id) {
            return None;
        }
        let bi = self.index(boss_id)?;
        let boss_team = self.entities[bi].team;
        if self.entities.hp(bi) <= 0. {
            return None;
        }
        let Command::Attack(primary_id) = self.entities.order(bi) else {
            return None;
        };
        let ti = self.index(primary_id)?;
        let target_team = self.entities[ti].team;
        if self.entities.hp(ti) <= 0. || target_team == boss_team || target_team >= 2 {
            return None;
        }
        Some((
            self.entities.position(bi),
            boss_team,
            self.entities.level(bi),
            self.entities.position(ti),
        ))
    }

    fn push_boss_burn(map: &mut Map5v5State, dot: BossBurnDot) {
        if let Some(existing) = map
            .boss_burns
            .iter_mut()
            .find(|b| b.target == dot.target && b.source == dot.source)
        {
            *existing = dot;
        } else {
            map.boss_burns.push(dot);
        }
    }

    fn advance_boss_abilities(&mut self, events: &mut Vec<Event>) {
        let (gw_id, bc_id, cap_id) = {
            let Some(map) = self.map_5v5.as_ref() else {
                return;
            };
            (
                map.ghostwing.entity_id,
                map.blackclaw.entity_id,
                map.blackclaw.captured_id,
            )
        };
        if let Some(id) = bc_id {
            self.advance_blackclaw_abilities(id, false, events);
        }
        if let Some(id) = cap_id {
            self.advance_blackclaw_abilities(id, true, events);
        }
        if let Some(id) = gw_id {
            self.advance_ghostwing_abilities(id, events);
        }
    }

    fn advance_blackclaw_abilities(
        &mut self,
        boss_id: u32,
        include_structures: bool,
        events: &mut Vec<Event>,
    ) {
        let Some((boss_pos, boss_team, boss_level, primary_pos)) =
            self.boss_combat_context(boss_id)
        else {
            return;
        };
        let tick = self.tick;
        let (a_ready, b_ready) = {
            let Some(map) = self.map_5v5.as_ref() else {
                return;
            };
            (
                map.blackclaw.ability_a_ready_tick,
                map.blackclaw.ability_b_ready_tick,
            )
        };
        let lvl_bonus = f32::from(boss_level.saturating_sub(1));

        // Pit Stomp AoE knock-up/stun & crystal damage.
        if tick >= b_ready {
            let stomp_targets: Vec<(u32, Kind, f32)> = (0..self.entities.len())
                .filter_map(|j| {
                    let e = &self.entities[j];
                    (self.entities.hp(j) > 0.
                        && e.team < 2
                        && e.team != boss_team
                        && !self.structure_protected(e)
                        && (matches!(e.kind, Kind::Hero | Kind::Minion)
                            || (include_structures
                                && matches!(e.kind, Kind::Tower | Kind::Armory | Kind::Crystal)))
                        && self.entities.position(j).dist(boss_pos) <= BLACKCLAW_STOMP_RADIUS)
                        .then_some((e.id, e.kind, e.stats.shield))
                })
                .collect();
            if !stomp_targets.is_empty() {
                if let Some(map) = self.map_5v5.as_mut() {
                    map.blackclaw.ability_b_ready_tick = tick + BLACKCLAW_STOMP_COOLDOWN;
                    map.blackclaw.ability_a_ready_tick =
                        map.blackclaw.ability_a_ready_tick.max(tick + TICK_HZ);
                }
                let raw = BLACKCLAW_STOMP_BASE + BLACKCLAW_STOMP_PER_LEVEL * lvl_bonus;
                let primary_id = stomp_targets[0].0;
                events.push(
                    CombatEvent::Attack {
                        projectile: None,
                        source: boss_id,
                        target: primary_id,
                    }
                    .into(),
                );
                for (tid, kind, shield) in stomp_targets {
                    let dmg = crate::items::shop::mitigated(raw, shield, 0.);
                    if let Some(tj) = self.index(tid) {
                        if matches!(kind, Kind::Hero | Kind::Minion)
                            && !self.entities.status(tj).blocks_debuffs(tick)
                        {
                            use crate::ecs::control::{Duration, Response};
                            self.stun_control(
                                tj,
                                boss_id,
                                Duration::ticks(BLACKCLAW_STOMP_STUN_TICKS),
                                Response::Windup,
                                events,
                            );
                        }
                        self.apply_damage(
                            boss_id,
                            boss_team,
                            tj,
                            dmg,
                            (DamageSchool::Crystal, ImpactEffect::Standard),
                            events,
                        );
                    }
                }
                return;
            }
        }

        // Frontal Flame Breath cone (crystal damage + Burn DoT).
        if tick >= a_ready && boss_pos.dist(primary_pos) <= BLACKCLAW_FLAME_BREATH_RANGE {
            let d = boss_pos.dist(primary_pos).max(1e-4);
            let fwd_x = (primary_pos.x - boss_pos.x) / d;
            let fwd_y = (primary_pos.y - boss_pos.y) / d;
            let cone_targets: Vec<(u32, f32)> = (0..self.entities.len())
                .filter_map(|j| {
                    let e = &self.entities[j];
                    if self.entities.hp(j) <= 0.
                        || e.team >= 2
                        || e.team == boss_team
                        || self.structure_protected(e)
                        || !(matches!(e.kind, Kind::Hero | Kind::Minion)
                            || (include_structures
                                && matches!(e.kind, Kind::Tower | Kind::Armory | Kind::Crystal)))
                    {
                        return None;
                    }
                    let pos = self.entities.position(j);
                    let dist = pos.dist(boss_pos);
                    if dist > BLACKCLAW_FLAME_BREATH_RANGE {
                        return None;
                    }
                    if dist <= 1.2 {
                        return Some((e.id, e.stats.shield));
                    }
                    let dx = (pos.x - boss_pos.x) / dist;
                    let dy = (pos.y - boss_pos.y) / dist;
                    (dx * fwd_x + dy * fwd_y >= BLACKCLAW_FLAME_BREATH_COS)
                        .then_some((e.id, e.stats.shield))
                })
                .collect();
            if !cone_targets.is_empty() {
                if let Some(map) = self.map_5v5.as_mut() {
                    map.blackclaw.ability_a_ready_tick = tick + BLACKCLAW_FLAME_BREATH_COOLDOWN;
                    map.blackclaw.ability_b_ready_tick =
                        map.blackclaw.ability_b_ready_tick.max(tick + TICK_HZ);
                }
                let raw =
                    BLACKCLAW_FLAME_BREATH_BASE + BLACKCLAW_FLAME_BREATH_PER_LEVEL * lvl_bonus;
                let burn_raw = BLACKCLAW_BURN_BASE + BLACKCLAW_BURN_PER_LEVEL * lvl_bonus;
                events.push(
                    CombatEvent::Attack {
                        projectile: None,
                        source: boss_id,
                        target: cone_targets[0].0,
                    }
                    .into(),
                );
                for (tid, shield) in cone_targets {
                    let dmg = crate::items::shop::mitigated(raw, shield, 0.);
                    if let Some(tj) = self.index(tid) {
                        self.apply_damage(
                            boss_id,
                            boss_team,
                            tj,
                            dmg,
                            (DamageSchool::Crystal, ImpactEffect::Standard),
                            events,
                        );
                        if self.index(tid).is_some_and(|j| {
                            self.entities.hp(j) > 0.
                                && matches!(self.entities[j].kind, Kind::Hero | Kind::Minion)
                                && !self.entities.status(j).blocks_debuffs(tick)
                        }) && let Some(map) = self.map_5v5.as_mut()
                        {
                            Self::push_boss_burn(
                                map,
                                BossBurnDot {
                                    source: boss_id,
                                    team: boss_team,
                                    target: tid,
                                    raw_per_tick: burn_raw,
                                    remaining: BLACKCLAW_BURN_TICKS,
                                    next_tick: tick + TICK_HZ,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    fn advance_ghostwing_abilities(&mut self, boss_id: u32, events: &mut Vec<Event>) {
        let Some((boss_pos, boss_team, boss_level, primary_pos)) =
            self.boss_combat_context(boss_id)
        else {
            return;
        };
        let tick = self.tick;
        let (a_ready, b_ready) = {
            let Some(map) = self.map_5v5.as_ref() else {
                return;
            };
            (
                map.ghostwing.ability_a_ready_tick,
                map.ghostwing.ability_b_ready_tick,
            )
        };
        let lvl_bonus = f32::from(boss_level.saturating_sub(1));

        // Wing Buffet AoE knockback + 40% slow.
        if tick >= b_ready {
            let Some(boss) = self.index(boss_id) else {
                return;
            };
            let buffet_targets: Vec<(u32, Kind, Position, f32)> = (0..self.entities.len())
                .filter_map(|j| {
                    let e = &self.entities[j];
                    let pos = self.entities.position(j);
                    (self.entities.hp(j) > 0.
                        && e.team < 2
                        && e.team != boss_team
                        && matches!(e.kind, Kind::Hero | Kind::Minion)
                        && pos.dist(boss_pos) <= GHOSTWING_WING_BUFFET_RADIUS)
                        .then_some((e.id, e.kind, pos, e.stats.shield))
                })
                .collect();
            if buffet_targets.iter().any(|(_, k, _, _)| *k == Kind::Hero) {
                if let Some(map) = self.map_5v5.as_mut() {
                    map.ghostwing.ability_b_ready_tick = tick + GHOSTWING_WING_BUFFET_COOLDOWN;
                    map.ghostwing.ability_a_ready_tick =
                        map.ghostwing.ability_a_ready_tick.max(tick + TICK_HZ);
                }
                let raw = GHOSTWING_WING_BUFFET_BASE + GHOSTWING_WING_BUFFET_PER_LEVEL * lvl_bonus;
                events.push(
                    CombatEvent::Attack {
                        projectile: None,
                        source: boss_id,
                        target: buffet_targets[0].0,
                    }
                    .into(),
                );
                for (tid, _, tpos, shield) in buffet_targets {
                    let dmg = crate::items::shop::mitigated(raw, shield, 0.);
                    if let Some(tj) = self.index(tid) {
                        if !self.entities.status(tj).blocks_movement_impairment(tick) {
                            let d = boss_pos.dist(tpos);
                            let (dx, dy) = if d > 1e-4 {
                                ((tpos.x - boss_pos.x) / d, (tpos.y - boss_pos.y) / d)
                            } else {
                                (1.0, 0.0)
                            };
                            let pushed = Position {
                                x: tpos.x + dx * GHOSTWING_WING_BUFFET_KNOCKBACK,
                                y: tpos.y + dy * GHOSTWING_WING_BUFFET_KNOCKBACK,
                            };
                            let can_place = in_5v5_bounds(pushed)
                                && self
                                    .native_navigation
                                    .as_ref()
                                    .is_none_or(|nav| nav.can_project(pushed));
                            if can_place && self.entities.set_position(tj, pushed) {
                                events.push(
                                    LifecycleEvent::Move {
                                        id: tid,
                                        position: pushed,
                                    }
                                    .into(),
                                );
                                // A correction alone makes the push appear to be
                                // an ordinary walk at the newly slowed speed. Keep
                                // its landing separate from the next movement step.
                                crate::heroes::engine::HeroKitContext::new(self, events, boss)
                                    .emit_forced_move(
                                        tid,
                                        crate::ForcedMoveKind::Knockback,
                                        tpos,
                                        pushed,
                                        GHOSTWING_KNOCKBACK_SPEED,
                                        0.,
                                        GHOSTWING_KNOCKBACK_SECONDS,
                                    );
                            }
                            crate::items::actives::apply_slow(
                                &mut self.entities,
                                boss_id,
                                tj,
                                tick,
                                GHOSTWING_WING_BUFFET_SLOW_STRENGTH,
                                GHOSTWING_WING_BUFFET_SLOW_TICKS,
                            );
                        }
                        self.apply_damage(
                            boss_id,
                            boss_team,
                            tj,
                            dmg,
                            (DamageSchool::Crystal, ImpactEffect::Standard),
                            events,
                        );
                    }
                }
                return;
            }
        }

        // Targeted Venomous / Crystal Spit burst + splash + DoT.
        if tick >= a_ready && boss_pos.dist(primary_pos) <= GHOSTWING_SPIT_RANGE {
            let splash_targets: Vec<(u32, Position, f32)> = (0..self.entities.len())
                .filter_map(|j| {
                    let e = &self.entities[j];
                    let pos = self.entities.position(j);
                    (self.entities.hp(j) > 0.
                        && e.team < 2
                        && e.team != boss_team
                        && matches!(e.kind, Kind::Hero | Kind::Minion)
                        && pos.dist(primary_pos) <= GHOSTWING_SPIT_SPLASH_RADIUS)
                        .then_some((e.id, pos, e.stats.shield))
                })
                .collect();
            if !splash_targets.is_empty() {
                if let Some(map) = self.map_5v5.as_mut() {
                    map.ghostwing.ability_a_ready_tick = tick + GHOSTWING_SPIT_COOLDOWN;
                    map.ghostwing.ability_b_ready_tick =
                        map.ghostwing.ability_b_ready_tick.max(tick + TICK_HZ);
                }
                let primary_raw = GHOSTWING_SPIT_BASE + GHOSTWING_SPIT_PER_LEVEL * lvl_bonus;
                let venom_raw = GHOSTWING_VENOM_BASE + GHOSTWING_VENOM_PER_LEVEL * lvl_bonus;
                let primary_tid = splash_targets
                    .iter()
                    .min_by(|a, b| {
                        a.1.dist(primary_pos)
                            .total_cmp(&b.1.dist(primary_pos))
                            .then_with(|| a.0.cmp(&b.0))
                    })
                    .map(|row| row.0)
                    .unwrap_or(splash_targets[0].0);
                events.push(
                    CombatEvent::Attack {
                        projectile: None,
                        source: boss_id,
                        target: primary_tid,
                    }
                    .into(),
                );
                for (tid, _, shield) in splash_targets {
                    let raw = if tid == primary_tid {
                        primary_raw
                    } else {
                        primary_raw * 0.55
                    };
                    let dmg = crate::items::shop::mitigated(raw, shield, 0.);
                    if let Some(tj) = self.index(tid) {
                        self.apply_damage(
                            boss_id,
                            boss_team,
                            tj,
                            dmg,
                            (DamageSchool::Crystal, ImpactEffect::Standard),
                            events,
                        );
                        if self.index(tid).is_some_and(|j| {
                            self.entities.hp(j) > 0.
                                && !self.entities.status(j).blocks_debuffs(tick)
                        }) && let Some(map) = self.map_5v5.as_mut()
                        {
                            Self::push_boss_burn(
                                map,
                                BossBurnDot {
                                    source: boss_id,
                                    team: boss_team,
                                    target: tid,
                                    raw_per_tick: venom_raw,
                                    remaining: GHOSTWING_VENOM_TICKS,
                                    next_tick: tick + TICK_HZ,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    fn advance_boss_burns(&mut self, events: &mut Vec<Event>) {
        let tick = self.tick;
        let due = {
            let Some(map) = self.map_5v5.as_mut() else {
                return;
            };
            let mut ready = Vec::new();
            let mut i = 0;
            while i < map.boss_burns.len() {
                if map.boss_burns[i].next_tick <= tick {
                    let mut dot = map.boss_burns[i];
                    ready.push(dot);
                    dot.remaining = dot.remaining.saturating_sub(1);
                    if dot.remaining == 0 {
                        map.boss_burns.remove(i);
                        continue;
                    }
                    dot.next_tick = tick + TICK_HZ;
                    map.boss_burns[i] = dot;
                }
                i += 1;
            }
            ready
        };
        for dot in due {
            let Some(tj) = self.index(dot.target) else {
                continue;
            };
            if self.entities.hp(tj) <= 0. {
                if let Some(map) = self.map_5v5.as_mut() {
                    map.boss_burns.retain(|b| b.target != dot.target);
                }
                continue;
            }
            let dmg =
                crate::items::shop::mitigated(dot.raw_per_tick, self.entities[tj].stats.shield, 0.);
            self.apply_damage(
                dot.source,
                dot.team,
                tj,
                dmg,
                (DamageSchool::Crystal, ImpactEffect::Standard),
                events,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, HealKind, LifecycleEvent, ObjectiveEvent};

    use super::*;
    use crate::World;
    use halcyon_data::GameData;

    fn test_data() -> Option<&'static GameData> {
        Some(GameData::builtin().as_ref())
    }

    fn setup_5v5_world() -> (World, Option<&'static GameData>) {
        let data = test_data();
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        if let Some(d) = data {
            for seat in 0..10 {
                let _ = world.select_hero(seat, "Ringo", d);
            }
        }
        world.use_sovereigns_rise_5v5(data).unwrap();
        (world, data)
    }

    /// Reported passive regeneration of `id`.
    fn passive_heals(events: &[Event], id: u32) -> Vec<f32> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Heal {
                    target,
                    amount,
                    kind: HealKind::PassiveRegen,
                    ..
                }) if *target == id => Some(*amount),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn neutral_home_snap_reports_the_missing_health() {
        let (mut world, _) = setup_5v5_world();
        let id = world.entities[0].id;
        let max = world.entities.max_hp(0);
        world.entities.set_hp(0, max / 2.);
        let mut events = Vec::new();
        world.regenerate_neutral(0, max, &mut events);
        assert_eq!(world.entities.hp(0), max);
        assert_eq!(passive_heals(&events, id), [max / 2.]);
    }

    /// Step `ticks` and check that every point hero 0 gained was reported or
    /// is waiting for the next regeneration pulse. Returns the reported gains.
    fn accounted_gains(world: &mut World, ticks: u64) -> [f32; 2] {
        let bars = |world: &World| [world.entities.hp(0), world.entities.energy(0)];
        let pending = |world: &World| {
            [
                world.entities.pending_hp_regen(0),
                world.entities.pending_energy_regen(0),
            ]
        };
        let id = world.entities[0].id;
        let (before, owed) = (bars(world), pending(world));
        let mut reported = [0.; 2];
        for _ in 0..ticks {
            for event in world.step() {
                match event {
                    Event::Combat(CombatEvent::Heal { target, amount, .. }) if target == id => {
                        reported[0] += amount;
                    }
                    Event::Progression(crate::ProgressionEvent::HealthRegenerated {
                        id: healed,
                        delta,
                    }) if healed == id => reported[0] += delta,
                    Event::Progression(crate::ProgressionEvent::EnergyRestored {
                        id: restored,
                        amount,
                        ..
                    }) if restored == id => reported[1] += amount,
                    _ => {}
                }
            }
        }
        let (after, waiting) = (bars(world), pending(world));
        for bar in 0..2 {
            let gained = after[bar] - before[bar];
            let accounted = reported[bar] + waiting[bar] - owed[bar];
            assert!(gained > 0.);
            assert!(
                (gained - accounted).abs() < 0.05,
                "bar {bar} gained {gained}, accounted {accounted}"
            );
        }
        reported
    }

    fn drained_5v5_world(position: Position) -> World {
        let (mut world, _) = setup_5v5_world();
        world.enable_builtin_hero_kits();
        for hero in 0..10 {
            world.entities[hero].bot = false;
        }
        world.entities.set_position(0, position);
        let mut vitals = world.entities.vitals(0);
        (vitals.max_hp, vitals.max_energy) = (5000., 2000.);
        (vitals.hp, vitals.energy) = (500., 100.);
        world.entities.set_vitals(0, vitals);
        world
    }

    #[test]
    fn five_v_five_level_up_flushes_pending_regen_before_level_event() {
        let mut world = drained_5v5_world(Position { x: 0., y: 0. });
        let id = world.entities[0].id;
        // 5v5 PeriodicIncome starts at 40s; begin right on a 1 Hz boundary after that.
        world.tick = 40 * TICK_HZ;
        // Advance 19 ticks: 5v5 Rise ticks natural regen at 1 Hz (matching
        // retail c65272bb), so neither vitals nor pending buffers drift mid-second.
        for _ in 0..(TICK_HZ - 1) {
            world.step();
        }
        assert_eq!(world.entities.pending_hp_regen(0), 0.0);
        assert_eq!(world.entities.pending_energy_regen(0), 0.0);
        let client_hp_before = world.entities.hp(0);
        let client_en_before = world.entities.energy(0);
        let old_max_hp = world.entities.max_hp(0);
        let old_max_en = world.entities.max_energy(0);
        let growth = world.entities[0].stats.growth;
        // Put hero 0 at XP >= threshold so tick 20's PeriodicIncome triggers LevelUp.
        let need = world
            .native_xp_required(world.entities.level(0))
            .expect("5v5 XP threshold");
        world.entities.set_xp(0, need);

        let events = world.step();
        let gold_pos = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(crate::ProgressionEvent::GoldAward { id: who, .. })
                        if *who == id
                )
            })
            .expect("hero 0 should receive passive gold on 1 Hz PeriodicIncome");
        let xp_pos = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(crate::ProgressionEvent::XpGain { id: who, .. })
                        if *who == id
                )
            })
            .expect("hero 0 should receive passive XP on 1 Hz PeriodicIncome");
        let level_pos = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(crate::ProgressionEvent::Level { id: who, .. }) if *who == id
                )
            })
            .expect("hero 0 should level up on 1 Hz PeriodicIncome");
        let hp_regen_pos = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(crate::ProgressionEvent::HealthRegenerated { id: who, .. })
                        if *who == id
                )
            })
            .expect("5v5 level-up tick must flush pending HP regen");
        let en_regen_pos = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(crate::ProgressionEvent::EnergyRestored { id: who, .. })
                        if *who == id
                )
            })
            .expect("5v5 level-up tick must flush pending energy regen");
        assert!(
            hp_regen_pos < gold_pos
                && gold_pos < xp_pos
                && xp_pos < en_regen_pos
                && en_regen_pos < level_pos,
            "5v5 level-up order must match retail HP -> gold -> XP -> energy -> LevelUp \
             (hp={hp_regen_pos}, gold={gold_pos}, xp={xp_pos}, en={en_regen_pos}, lvl={level_pos})"
        );
        assert_eq!(world.entities.pending_hp_regen(0), 0.0);
        assert_eq!(world.entities.pending_energy_regen(0), 0.0);

        // Replaying the wire events in order must match authoritative sim vitals.
        let mut client_hp = client_hp_before;
        let mut client_en = client_en_before;
        let mut max_hp = old_max_hp;
        let mut max_en = old_max_en;
        for event in &events {
            match *event {
                Event::Progression(crate::ProgressionEvent::HealthRegenerated {
                    id: who,
                    delta,
                }) if who == id => client_hp = (client_hp + delta).min(max_hp),
                Event::Progression(crate::ProgressionEvent::EnergyRestored {
                    id: who,
                    amount,
                    ..
                }) if who == id => client_en = (client_en + amount).min(max_en),
                Event::Progression(crate::ProgressionEvent::Level { id: who, .. }) if who == id => {
                    client_hp =
                        (growth.hp * (client_hp / max_hp) + client_hp).min(max_hp + growth.hp);
                    client_en = (growth.energy * (client_en / max_en) + client_en)
                        .min(max_en + growth.energy);
                    max_hp += growth.hp;
                    max_en += growth.energy;
                }
                _ => {}
            }
        }
        assert!(
            (client_hp - world.entities.hp(0)).abs() < 1e-3,
            "HP drift: client={client_hp}, sim={}",
            world.entities.hp(0)
        );
        assert!(
            (client_en - world.entities.energy(0)).abs() < 1e-3,
            "Energy drift: client={client_en}, sim={}",
            world.entities.energy(0)
        );
    }

    const OPEN_LANE: Position = Position { x: -5., y: 0. };

    #[test]
    fn spawn_stage_recharge_is_applied_once_and_reported() {
        let (setup, _) = setup_5v5_world();
        let home = setup.layout.home(1, 0, Kind::Hero);
        let mut world = drained_5v5_world(home);
        assert!(world.in_spawn_stage(0, home));
        accounted_gains(&mut world, 12);
        let homeguard = world.map_5v5.as_ref().unwrap().heroes[0].homeguard_until;
        assert!(homeguard >= world.tick + HOMEGUARD_DURATION_TICKS - 1);
    }

    #[test]
    fn treant_and_ghostwing_regen_joins_the_one_second_pulse() {
        const SECONDS: u64 = 3;
        let mut plain = drained_5v5_world(OPEN_LANE);
        let mut buffed = drained_5v5_world(OPEN_LANE);
        for world in [&mut plain, &mut buffed] {
            world.tick = OOC_DELAY_TICKS + TICK_HZ;
        }
        let until = buffed.tick + 60 * TICK_HZ;
        let hero = &mut buffed.map_5v5.as_mut().unwrap().heroes[0];
        (hero.crystal_treant_until, hero.ghostwing_until) = (until, until);
        let base = accounted_gains(&mut plain, SECONDS * TICK_HZ);
        let gains = accounted_gains(&mut buffed, SECONDS * TICK_HZ);
        // At least two whole pulses of 4% health and 3% energy a second.
        assert!(gains[0] - base[0] >= 2. * 5000. * 0.04 - 1.);
        assert!(gains[1] - base[1] >= 2. * (2000. * 0.03 + CRYSTAL_TREANT_ENERGY_PER_SEC) - 1.);
    }

    #[test]
    fn potion_and_ironguard_energy_joins_the_one_second_pulse() {
        use crate::BasicItem;
        for item in [BasicItem::HalcyonPotion, BasicItem::IronguardContract] {
            let (setup, _) = setup_5v5_world();
            let mut world = drained_5v5_world(setup.layout.home(1, 0, Kind::Hero));
            let seat = world.entities[0].id;
            world.entities.set_gold(0, 10_000);
            let held = world.purchase(seat, item).unwrap().granted;
            world.entities.set_position(0, OPEN_LANE);
            if item == BasicItem::HalcyonPotion {
                world
                    .command(
                        seat,
                        Command::ActivateItem {
                            instance: held.instance,
                            target: crate::ItemTarget::SelfCast,
                        },
                    )
                    .unwrap();
                // The burst has its own receipts.
                world.pending_item_events.clear();
            }
            accounted_gains(&mut world, 3 * TICK_HZ);
            assert_eq!(world.entities.pending_hp_regen(0), 0.0);
            assert_eq!(world.entities.pending_energy_regen(0), 0.0);
        }
    }

    #[test]
    fn rise_lifespring_and_fountain_pulse_at_half_second_with_exact_replication_accounting() {
        use crate::{BasicItem, ItemEvent};

        for item in [
            BasicItem::Lifespring,
            BasicItem::FountainOfRenewal,
            BasicItem::Pulseweave,
        ] {
            let (setup, _) = setup_5v5_world();
            let mut world = drained_5v5_world(setup.layout.home(1, 0, Kind::Hero));
            let seat = world.entities[0].id;
            world.entities.set_gold(0, 10_000);
            world.purchase(seat, item).unwrap();
            world.entities.set_position(0, OPEN_LANE);
            // Missing 2000 HP -> 0.5s pulse = 2000 * 0.015 * 0.5 = 15.0 HP (>= 1.0).
            world.entities.set_hp(0, 3000.0);
            let mut pulses = Vec::new();
            let mut hp_replicated = 0.0_f32;
            let hp_start = world.entities.hp(0);
            for _ in 0..(2 * TICK_HZ) {
                for event in world.step() {
                    match event {
                        Event::Item(ItemEvent::LifespringPulse {
                            actor,
                            amount,
                            during_respawn: false,
                        }) if actor == seat => {
                            pulses.push((world.tick, amount));
                            hp_replicated += amount;
                        }
                        Event::Progression(crate::ProgressionEvent::HealthRegenerated {
                            id,
                            delta,
                        }) if id == seat => {
                            hp_replicated += delta;
                        }
                        _ => {}
                    }
                }
            }
            // Four 0.5s Lifespring pulses over 2 seconds, 100% accounted with 0 drift.
            assert_eq!(pulses.len(), 4, "{item:?}: {pulses:?}");
            assert!(
                (world.entities.hp(0) - hp_start - hp_replicated).abs() < 1e-2,
                "{item:?}: sim gained {} vs replicated {hp_replicated}",
                world.entities.hp(0) - hp_start
            );
            // When missing HP is small (50 HP, so 0.5s pulse < 1.0), Lifespring
            // must not silently mutate HP without emitting LifespringPulse.
            let near_full = world.entities.max_hp(0) - 50.0;
            world.entities.set_hp(0, near_full);
            let hp_small_start = world.entities.hp(0);
            for _ in 0..(TICK_HZ - 1) {
                let evs = world.step();
                assert!(
                    !evs.iter().any(|e| matches!(
                        e,
                        Event::Item(ItemEvent::LifespringPulse { actor, .. }) if *actor == seat
                    )),
                    "{item:?} must not emit <1.0 Lifespring pulse"
                );
            }
            assert_eq!(
                world.entities.hp(0),
                hp_small_start,
                "{item:?} must not apply unreplicated sub-1.0 Lifespring HP"
            );
        }
    }

    #[test]
    fn rise_1hz_energy_regen_runs_after_same_tick_cast_and_has_zero_mid_second_drift() {
        let mut world = drained_5v5_world(OPEN_LANE);
        let id = world.entities[0].id;
        world.entities.set_energy(0, 100.0);
        // Step 19 ticks (0.95s): neither HP nor energy changes mid-second.
        let hp0 = world.entities.hp(0);
        for _ in 0..(TICK_HZ - 1) {
            let evs = world.step();
            assert_eq!(world.entities.hp(0), hp0);
            assert_eq!(world.entities.energy(0), 100.0);
            assert_eq!(world.entities.pending_hp_regen(0), 0.0);
            assert_eq!(world.entities.pending_energy_regen(0), 0.0);
            assert!(!evs.iter().any(|e| matches!(
                e,
                Event::Progression(
                    crate::ProgressionEvent::HealthRegenerated { id: who, .. }
                        | crate::ProgressionEvent::EnergyRestored { id: who, .. }
                ) if *who == id
            )));
        }
        // Tick 20 (1.00s): emits exact 1-second HP and energy pulses matching vitals.
        let evs = world.step();
        let hp_delta: f32 = evs
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(crate::ProgressionEvent::HealthRegenerated {
                    id: who,
                    delta,
                }) if who == id => Some(delta),
                _ => None,
            })
            .sum();
        let en_delta: f32 = evs
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(crate::ProgressionEvent::EnergyRestored {
                    id: who,
                    amount,
                    ..
                }) if who == id => Some(amount),
                _ => None,
            })
            .sum();
        assert!(hp_delta > 0.0 && en_delta > 0.0);
        assert!((world.entities.hp(0) - (hp0 + hp_delta)).abs() < 1e-3);
        assert!((world.entities.energy(0) - (100.0 + en_delta)).abs() < 1e-3);
        assert_eq!(world.entities.pending_hp_regen(0), 0.0);
        assert_eq!(world.entities.pending_energy_regen(0), 0.0);
    }

    #[test]
    fn treant_and_shiversteel_basic_hits_keep_generic_slow_identity() {
        use crate::{BasicItem, SimBuffKind};
        use halcyon_data::EntityTemplate::{Baron, Kinetic, Skye};

        for hero in [Skye, Baron, Kinetic] {
            let (mut world, _) = setup_5v5_world();
            world.entities[0].type_id = hero.as_raw();
            let target = world.entities[5].id;
            let generic = |world: &World| {
                world
                    .active_actor_buffs(target)
                    .iter()
                    .any(|b| b.source == 1 && b.kind == SimBuffKind::Slow)
            };
            world.map_5v5.as_mut().unwrap().heroes[0].weapon_treant_until = world.tick + TICK_HZ;
            world.on_5v5_basic_hit(1, 5);
            assert!(generic(&world), "{hero:?} Weapon Treant");
            world.entities.status_mut(5).clear_slow();
            world.map_5v5.as_mut().unwrap().heroes[0].weapon_treant_until = 0;
            world.shop.enable_all_store_for_test();
            world.entities.set_gold(0, 10000);
            world.purchase(1, BasicItem::Shiversteel).unwrap();
            world.basic_hit(
                1,
                0,
                5,
                10.,
                crate::ecs::score::DamageSchool::Weapon,
                &mut Vec::new(),
            );
            assert!(generic(&world), "{hero:?} Shiversteel");
        }
    }

    #[test]
    fn rise_actor_ids_skip_scene_only_keepers_and_markers_even_mid_range() {
        let (mut world, _) = setup_5v5_world();
        let mut other = World::new(42, 10);
        for (first, last) in [(6530, 6533), (6566, 6567), (6580, 6591)] {
            for wire in first - 1..=last + 1 {
                world.next_id = wire - 1499;
                other.next_id = wire - 1499;
                assert_eq!(other.next_actor_id() + 1499, wire);
                let expected = if wire < first { wire } else { last + 1 };
                assert_eq!(world.next_actor_id() + 1499, expected);
            }
            world.next_id = first - 1499;
            let id = world.spawn(0, Kind::Minion, 0, Position::default(), false);
            assert_eq!(id + 1499, last + 1);
            assert_eq!(world.next_id, id + 1);
        }
    }

    #[test]
    fn rise_camp_and_boss_spawns_skip_reserved_ids_during_map_updates() {
        // Solo 306.600 s: Big Bears at (34.47, 18.42) and (34.44, 14.97)
        // were correcting the two existing minimap icons 6586 and 6587.
        for (first, expected) in [(6586, [6592, 6593]), (6579, [6579, 6592])] {
            let (mut world, _) = setup_5v5_world();
            let tick = 3066 * TICK_HZ / 10;
            world.tick = tick;
            world.next_id = first - 1499;
            let map = world.map_5v5.as_mut().unwrap();
            let camp = map.camps.iter_mut().find(|c| c.actor_id == 6586).unwrap();
            camp.next_spawn_tick = Some(tick);
            world.advance_5v5(&mut Vec::new());
            let map = world.map_5v5.as_ref().unwrap();
            let camp = map.camps.iter().find(|c| c.actor_id == 6586).unwrap();
            assert_eq!(
                camp.alive_ids
                    .iter()
                    .map(|id| id + 1499)
                    .collect::<Vec<_>>(),
                expected
            );
            for (i, &id) in camp.alive_ids.iter().enumerate() {
                let index = world.index(id).unwrap();
                assert_eq!(
                    world.entities[index].type_id,
                    EntityTemplate::BigBear.as_raw()
                );
                assert_eq!(world.entities.position(index), camp.spawns[i]);
            }
        }
        let (mut world, _) = setup_5v5_world();
        world.tick = GHOSTWING_SPAWN_TICK;
        world.next_id = 6532 - 1499;
        world.advance_5v5(&mut Vec::new());
        assert_eq!(world.ghostwing_status().unwrap().0.unwrap() + 1499, 6534);
        world.tick = BLACKCLAW_SPAWN_TICK;
        world.next_id = 6566 - 1499;
        world.advance_5v5(&mut Vec::new());
        assert_eq!(world.blackclaw_status().unwrap().0.unwrap() + 1499, 6568);

        let (mut world, _) = setup_5v5_world();
        let tick = BLACKCLAW_SPAWN_TICK + 15 * TICK_HZ;
        world.tick = tick;
        world.next_id = 6581 - 1499;
        world.map_5v5.as_mut().unwrap().blackclaw.pending_descent = Some((tick, 0, 1));
        world.advance_5v5(&mut Vec::new());
        assert_eq!(world.blackclaw_status().unwrap().1.unwrap() + 1499, 6592);
    }

    #[test]
    fn solo_rise_camp_bounty_does_not_change_pvp_or_nearby_shares() {
        use crate::RewardSource;
        use halcyon_data::BotDifficulty;
        for (mode, expected, assisted) in [
            (None, 280, None),
            (Some(BotDifficulty::Medium), 220, None),
            (Some(BotDifficulty::VeryEasy), 220, Some(0)),
        ] {
            let (mut world, _) = setup_5v5_world();
            if let Some(difficulty) = mode {
                world.set_bot_difficulty(Some(difficulty));
                world.configure_solo_rise_owner(0);
            }
            world.tick = 100 * TICK_HZ;
            assert_eq!(world.solo_rise_assisted_team(), assisted);
            let pos = Position { x: 0., y: 0. };
            world.entities.set_position(0, pos);
            world.entities.set_position(1, pos);
            let camp = NeutralDeath5v5 {
                dead_id: 25,
                dead_pos: pos,
                dead_type_id: EntityTemplate::GoldTreant.as_raw(),
                killer_id: 1,
                killer_team: 0,
                bounty: 220,
                xp: 40.,
            };
            let before = world.entities.gold(0);
            let mut events = Vec::new();
            world.distribute_5v5_camp_rewards(&camp, 60, &mut events);
            assert_eq!(world.entities.gold(0) - before, expected);
            let award = |actor| {
                events.iter().find_map(|ev| match *ev {
                    Event::Progression(ProgressionEvent::GoldAward { id, amount, reward })
                        if id == actor =>
                    {
                        Some((amount, reward))
                    }
                    _ => None,
                })
            };
            let reward = if mode.is_some() {
                RewardSource::CampLastHit {
                    victim: 25,
                    template: 324,
                }
            } else {
                RewardSource::Bounty
            };
            assert_eq!(award(1), Some((expected, reward)));
            assert_eq!(award(2), Some((96, RewardSource::Bounty)));
        }
    }

    #[test]
    fn solo_rise_assistance_tracks_the_opening_side_and_only_base_weapon() {
        let (mut world, _) = setup_5v5_world();
        world.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        world.configure_solo_rise_owner(7);
        world.entities[7].bot = true;
        world.configure_solo_rise_owner(0);
        world.tick = 24;
        assert_eq!(world.hero_stat_layers(6).wp_pct, 0.);
        world.tick += 1;
        assert_eq!(world.hero_stat_layers(0).wp_pct, 0.);
        assert_eq!(world.hero_stat_layers(7).wp_pct, 0.1);

        // c65272bb 89.242s, Tony vs 323, 041E c2706b85: (91.1 * 1.1 + 20) / 2.
        world.entities[6].stats.weapon = 111.1;
        world.entities[6].item_stats.bonus_weapon = 20.;
        let layers = world.hero_stat_layers(6);
        assert_eq!(
            (layers.wp, layers.wp_bonus, layers.wp_pct),
            (91.1, 20., 0.1)
        );
        let bonus = world.kit_bonus_stats(6);
        assert!(((111.1 + bonus.weapon_flat) / 2. - 60.105).abs() < 0.001);
    }

    #[test]
    fn solo_rise_assistance_reproduces_both_inara_hits_against_idris() {
        let (mut world, data) = setup_5v5_world();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Inara", data.unwrap()).unwrap();
        world.select_hero(5, "Idris", data.unwrap()).unwrap();
        world.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        world.configure_solo_rise_owner(0);
        world.tick = 800;
        world.entities.set_position(0, Position { x: 10., y: 0. });
        world.entities.set_position(5, Position { x: 13., y: 0. });
        world.entities[0].stats.weapon = 78.;
        world.entities[5].stats.armor = 30.;
        world.entities[5].stats.shield = 20.;
        let mut events = Vec::new();
        world
            .kit_execute_release(
                0,
                crate::AbilitySlot::A,
                1,
                crate::CastTarget::SelfCast,
                &mut events,
            )
            .unwrap();
        let hits: Vec<_> = events
            .iter()
            .filter_map(|ev| match ev {
                Event::Combat(CombatEvent::Damage {
                    target,
                    amount,
                    presentation: Some(p),
                    effect: ImpactEffect::InaraDanceOfLeaves,
                    ..
                }) if *target == world.entities[5].id => Some((p.school, *amount)),
                _ => None,
            })
            .collect();
        // c65272bb 35.020s: 041E c0e66667 004a00 (weapon), c2c80000 004201 (crystal).
        assert!(matches!(
            hits.as_slice(),
            [(DamageSchool::Weapon, _), (DamageSchool::Crystal, _)]
        ));
        assert!((hits[0].1 - 7.2).abs() < 0.001);
        assert!((hits[1].1 - 100.).abs() < 0.001);
    }

    #[test]
    fn solo_rise_reduces_hostile_damage_to_assisted_heroes_only() {
        let (mut world, _) = setup_5v5_world();
        world.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        world.configure_solo_rise_owner(0);
        world.tick = 800;
        let neutral = world.spawn(
            NEUTRAL_TEAM,
            Kind::Neutral,
            0,
            Position { x: 10., y: 0. },
            false,
        );
        let mut events = Vec::new();
        for (victim, expected) in [(0, 9.6), (5, 19.2)] {
            let before = world.entities.hp(victim);
            world.hurt_basic(
                neutral,
                NEUTRAL_TEAM,
                victim,
                19.2,
                DamageSchool::Weapon,
                &mut events,
            );
            assert!((before - world.entities.hp(victim) - expected).abs() < 0.001);
        }
        let ally = world.entities[0].id;
        let enemy = world.entities[5].id;
        let minion = world.spawn(0, Kind::Minion, 0, Position { x: 12., y: 0. }, false);
        let lane = world.index(minion).unwrap();
        let before = world.entities.hp(lane);
        world.hurt_basic(enemy, 1, lane, 77., DamageSchool::Weapon, &mut events);
        assert!((before - world.entities.hp(lane) - 77.).abs() < 0.001);
        let before = world.entities.hp(0);
        world.hurt_basic(enemy, 1, 0, 40., DamageSchool::Crystal, &mut events);
        world.hurt_basic(enemy, 1, 0, 40., DamageSchool::True, &mut events);
        world.hurt_basic(ally, 0, 0, 40., DamageSchool::Crystal, &mut events);
        assert!((before - world.entities.hp(0) - 100.).abs() < 0.001);
        let before = world.entities.hp(5);
        world.hurt_basic(ally, 0, 5, 40., DamageSchool::Crystal, &mut events);
        world.hurt_basic(ally, 0, 5, 40., DamageSchool::Weapon, &mut events);
        world.hurt_item(ally, 0, 5, 40., DamageSchool::Crystal, &mut events);
        assert!((before - world.entities.hp(5) - 140.).abs() < 0.001);
    }

    #[test]
    fn rise_camp_templates_match_c65272bb_spawn_coordinates() {
        for data in [None, test_data()] {
            let map = Map5v5State::new(data, data.and_then(GameData::native_maps));
            assert_eq!(CAMP_SPAWN_TICK, 786);
            // 03F2 actors 9198/9199 and 9204/9205 at 44.402 s.
            for (marker, template, x, y) in [
                (6584, 325, 24.29, -28.34),
                (6585, 325, -24.29, 28.34),
                (6588, 326, 17.91, 22.99),
                (6589, 326, -17.91, -22.99),
            ] {
                let camp = map.camps.iter().find(|c| c.actor_id == marker).unwrap();
                assert_eq!(camp.kind.unit_specs()[0].0.as_raw(), template);
                assert!(camp.spawns[0].dist(Position { x, y }) < 0.001);
            }
        }
    }

    #[test]
    fn all_12_jungle_camps_spawn_clear_respawn_and_emit_camp_visibility_transitions() {
        let (mut world, _) = setup_5v5_world();
        let decls = world.camp_5v5_declarations();
        assert_eq!(decls.len(), 14);
        assert_eq!(
            decls
                .iter()
                .filter(|(id, _, _)| (6580..=6591).contains(id))
                .count(),
            12
        );
        assert!(decls.iter().any(|(id, tpl, _)| *id == 6566 && *tpl == 351));
        assert!(decls.iter().any(|(id, tpl, _)| *id == 6567 && *tpl == 352));

        // Initial tick initializes all 12 camps across observer (0) + teams (1, 2):
        // out-of-sight camps start EmptyHidden, while turret-watched back camps start EmptyVisible.
        world.step();
        let init_transitions = world.take_5v5_camp_transitions();
        assert_eq!(init_transitions.len(), 36);
        let markers_init = world.camp_5v5_markers();
        for t in &init_transitions {
            let pos = markers_init
                .iter()
                .find(|(id, _, _, _)| *id == t.actor_id)
                .unwrap()
                .2;
            let expected = if t.viewer_index == 0 {
                CampVisibilityState5v5::EmptyHidden
            } else if world.sees_position(t.viewer_index - 1, pos) {
                CampVisibilityState5v5::EmptyVisible
            } else {
                CampVisibilityState5v5::EmptyHidden
            };
            assert_eq!(t.state, expected, "unexpected init transition {t:?}");
        }

        // Advance up to the first ordinary camp spawn.
        while world.tick < CAMP_SPAWN_TICK {
            world.step();
        }
        let mut transitions = world.take_5v5_camp_transitions();
        assert_eq!(world.camp_5v5_markers().len(), 12);
        assert!(
            world
                .entities
                .iter()
                .enumerate()
                .filter(|&(i, e)| e.kind == Kind::Neutral && world.entities.hp(i) > 0.)
                .count()
                >= 12
        );
        assert!(transitions.iter().any(|t| {
            t.viewer_index == 0 && t.state == CampVisibilityState5v5::PopulatedVisible
        }));
        assert!(transitions.iter().any(|t| {
            t.viewer_index == 1 && t.state == CampVisibilityState5v5::PopulatedHidden
        }));

        // Find Weapon Treant camp (team 0 side) and move hero 1 to see + kill it.
        let weapon_unit = world
            .entities
            .iter()
            .enumerate()
            .find(|&(i, e)| {
                e.kind == Kind::Neutral
                    && world.entities.hp(i) > 0.
                    && e.type_id == EntityTemplate::WeaponTreant.as_raw()
                    && world.entities.position(i).x < 0.
            })
            .unwrap()
            .1
            .id;
        let wi = world.index(weapon_unit).unwrap();
        let camp_pos = world.entities.position(wi);
        world.entities.set_position(0, camp_pos);
        {
            let mut v = world.entities.vitals(0);
            v.max_hp = 5000.;
            v.hp = 5000.;
            world.entities.set_vitals(0, v);
        }
        world.entities[0].stats.weapon = 5000.;
        world.step();
        transitions.extend(world.take_5v5_camp_transitions());

        let left_weapon_actor = world
            .camp_5v5_markers()
            .into_iter()
            .find(|(_, k, p, _)| *k == CampKind5v5::WeaponTreant && p.dist(camp_pos) < 5.0)
            .unwrap()
            .0;
        assert!(
            transitions.iter().any(|t| {
                t.actor_id == left_weapon_actor
                    && t.viewer_index == 1
                    && t.state == CampVisibilityState5v5::PopulatedVisible
            }),
            "expected PopulatedVisible for {left_weapon_actor} (sees={}) in {:?}",
            world.sees_position(0, camp_pos),
            transitions
                .iter()
                .filter(|t| t.actor_id == left_weapon_actor)
                .collect::<Vec<_>>()
        );

        // Clear the Weapon Treant -> observer (0) and clearing team (1) see EmptyVisible,
        // while unvisited team 1 (viewer_index = 2) keeps PopulatedHidden.
        world.command(1, Command::Attack(weapon_unit)).unwrap();
        let mut clear_transitions = Vec::new();
        for _ in 0..80 {
            world.step();
            clear_transitions.extend(world.take_5v5_camp_transitions());
            if world
                .index(weapon_unit)
                .is_none_or(|idx| world.entities.hp(idx) <= 0.)
            {
                break;
            }
        }
        assert!(
            world
                .index(weapon_unit)
                .is_none_or(|idx| world.entities.hp(idx) <= 0.)
        );
        world.step();
        clear_transitions.extend(world.take_5v5_camp_transitions());
        assert!(clear_transitions.iter().any(|t| {
            t.actor_id == left_weapon_actor
                && t.viewer_index == 0
                && t.state == CampVisibilityState5v5::EmptyVisible
        }));
        assert!(clear_transitions.iter().any(|t| {
            t.actor_id == left_weapon_actor
                && t.viewer_index == 1
                && t.state == CampVisibilityState5v5::EmptyVisible
        }));
        let marker_state = world
            .camp_5v5_markers()
            .into_iter()
            .find(|(id, _, _, _)| *id == left_weapon_actor)
            .unwrap()
            .3;
        assert_eq!(
            marker_state[2],
            Some(CampVisibilityState5v5::PopulatedHidden)
        );

        // Enemy hero walks into sight -> viewer_index 2 learns EmptyVisible.
        world.entities.set_position(0, Position { x: -50., y: 0. });
        world.entities.set_position(5, camp_pos);
        world.step();
        let scout_transitions = world.take_5v5_camp_transitions();
        assert!(scout_transitions.iter().any(|t| {
            t.actor_id == left_weapon_actor
                && t.viewer_index == 2
                && t.state == CampVisibilityState5v5::EmptyVisible
        }));
        world.entities.set_position(5, Position { x: 50., y: 0. });

        // Step past buff camp respawn (125s = 2500 ticks) and confirm Weapon Treant respawns.
        for _ in 0..2550 {
            world.step();
        }
        let respawn_transitions = world.take_5v5_camp_transitions();
        assert!(respawn_transitions.iter().any(|t| {
            t.actor_id == left_weapon_actor
                && t.viewer_index == 0
                && t.state == CampVisibilityState5v5::PopulatedVisible
        }));
        assert!(world.entities.iter().enumerate().any(|(i, e)| {
            e.kind == Kind::Neutral
                && world.entities.hp(i) > 0.
                && e.type_id == EntityTemplate::WeaponTreant.as_raw()
                && world.entities.position(i).dist(camp_pos) < 3.0
        }));

        // Two-monster camp emits EmptyVisible ONLY after BOTH units die (never on partial kill).
        let duo_actor = world
            .camp_5v5_markers()
            .into_iter()
            .find(|(_, k, p, _)| *k == CampKind5v5::HealingAndSmallBear && p.x < 0.)
            .unwrap();
        let duo_units: Vec<u32> = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Neutral
                    && world.entities.hp(i) > 0.
                    && world.entities.position(i).dist(duo_actor.2) < 6.0
            })
            .map(|(_, e)| e.id)
            .collect();
        assert_eq!(duo_units.len(), 2);
        world.entities.set_position(0, duo_actor.2);
        world.entities[0].stats.weapon = 2000.;
        world.command(1, Command::Attack(duo_units[0])).unwrap();
        for _ in 0..40 {
            world.step();
        }
        let partial = world.take_5v5_camp_transitions();
        assert!(
            !partial.iter().any(|t| {
                t.actor_id == duo_actor.0 && t.state == CampVisibilityState5v5::EmptyVisible
            }),
            "partial kill in 2-unit camp must not emit EmptyVisible"
        );
        world.command(1, Command::Attack(duo_units[1])).unwrap();
        for _ in 0..40 {
            world.step();
        }
        let complete = world.take_5v5_camp_transitions();
        assert!(complete.iter().any(|t| {
            t.actor_id == duo_actor.0
                && t.viewer_index == 1
                && t.state == CampVisibilityState5v5::EmptyVisible
        }));
    }

    #[test]
    fn jungle_camp_xp_waits_for_the_next_rise_income_payment() {
        let (mut world, _) = setup_5v5_world();
        world.tick = CAMP_SPAWN_TICK;
        world.advance_5v5(&mut Vec::new());
        let i = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::BigBear.as_raw())
            .unwrap();
        world.entities.set_xp(0, 67.);
        let mut events = Vec::new();
        world.hurt(1, 0, i, 100_000., DamageSchool::True, &mut events);
        assert!(world.entities.xp(0) >= 68.);
        assert_eq!(world.entities.level(0), 1);
        world.tick = 60 * TICK_HZ;
        world.native_passive_income(&mut events);
        assert_eq!(world.entities.level(0), 2);
    }

    #[test]
    fn jungle_camp_leash_reset_and_proximity_team_sharing() {
        let (mut world, _) = setup_5v5_world();
        while world.tick < CAMP_SPAWN_TICK {
            world.step();
        }
        let target = world
            .entities
            .iter()
            .enumerate()
            .find(|&(i, e)| {
                e.kind == Kind::Neutral
                    && world.entities.hp(i) > 0.
                    && e.type_id == EntityTemplate::BigBear.as_raw()
                    && world.entities.position(i).x < 0.
            })
            .unwrap();
        let bear_id = target.1.id;
        let home = world.entities.position(target.0);

        // Poke bear from near leash edge so it pursues, then kite beyond leash_radius -> resets & heals.
        world.entities.set_position(
            0,
            Position {
                x: home.x + 4.5,
                y: home.y,
            },
        );
        world.entities[0].stats.weapon = 80.;
        world.command(1, Command::Attack(bear_id)).unwrap();
        for _ in 0..30 {
            world.step();
        }
        world.command(1, Command::Stop).unwrap();
        world.entities.set_position(
            0,
            Position {
                x: home.x + 20.0,
                y: home.y + 20.0,
            },
        );
        for _ in 0..90 {
            world.step();
        }
        let bi = world.index(bear_id).unwrap();
        let bear_pos = world.entities.position(bi);
        let bear_v = world.entities.vitals(bi);
        assert!(bear_pos.dist(home) < 1.0, "bear must leash back home");
        let resetting = world.is_5v5_resetting(bear_id);
        assert!(
            (bear_v.hp - bear_v.max_hp).abs() < 1.0,
            "resetting bear heals to full (hp={}, max={}, resetting={resetting}, dist={})",
            bear_v.hp,
            bear_v.max_hp,
            bear_pos.dist(home)
        );

        // Nearby teammate shares camp bounty and XP cleanly.
        let other_bear = world
            .entities
            .iter()
            .enumerate()
            .find(|&(i, e)| {
                e.kind == Kind::Neutral
                    && world.entities.hp(i) > 0.
                    && e.id != bear_id
                    && world.entities.position(i).x < 0.
            })
            .unwrap();
        let other_id = other_bear.1.id;
        let other_pos = world.entities.position(other_bear.0);
        world.entities.set_position(0, other_pos);
        world.entities.set_position(
            1,
            Position {
                x: other_pos.x + 2.0,
                y: other_pos.y,
            },
        );
        world.entities.set_gold(0, 0);
        world.entities.set_gold(1, 0);
        world.entities.set_xp(0, 0.);
        world.entities.set_xp(1, 0.);
        world.entities[0].stats.weapon = 3000.;
        world.command(1, Command::Attack(other_id)).unwrap();
        for _ in 0..40 {
            world.step();
        }
        assert!(world.entities.gold(0) > 0);
        assert!(
            world.entities.gold(1) > 0,
            "nearby ally must receive shared camp gold"
        );
        assert!(
            world.entities.xp(1) > 0.,
            "nearby ally must receive shared camp XP"
        );
    }

    #[test]
    fn weapon_crystal_healing_and_gold_treant_buffs_apply_verified_effects() {
        let (mut world, _) = setup_5v5_world();
        while world.tick < CAMP_SPAWN_TICK {
            world.step();
        }
        world.entities[0].stats.weapon = 5000.;
        {
            let mut v = world.entities.vitals(0);
            v.max_hp = 2000.;
            world.entities.set_vitals(0, v);
        }

        // 1. Weapon Treant -> weapon_amp = +15% & slow on basic attack.
        let wp = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::WeaponTreant.as_raw())
            .unwrap()
            .id;
        let wpi = world.index(wp).unwrap();
        let wp_pos = world.entities.position(wpi);
        world.entities.set_position(0, wp_pos);
        world.command(1, Command::Attack(wp)).unwrap();
        for _ in 0..35 {
            world.step();
        }
        let st = world.hero_5v5_status(1).unwrap();
        assert!(st.weapon_treant_active);
        assert!(
            world
                .active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == crate::SimBuffKind::WeaponTreantOrb
                    && b.source == 1
                    && b.target == 1)
        );
        world.entities.set_position(5, Position { x: 0.0, y: 0.0 });
        world.entities.set_position(0, Position { x: -1.5, y: 0.0 });
        world.entities[0].stats.weapon = 100.;
        world.command(1, Command::Attack(6)).unwrap();
        for _ in 0..25 {
            world.step();
        }
        assert!(world.entities.status(5).generic_slow_until() > world.tick);

        // 2. Crystal Treant -> crystal amp + energy regen.
        let cp = world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Neutral && e.type_id == EntityTemplate::CrystalTreant.as_raw()
            })
            .unwrap()
            .id;
        let cpi = world.index(cp).unwrap();
        world.entities[0].stats.weapon = 5000.;
        world.entities.set_energy(0, 10.);
        let cp_pos = world.entities.position(cpi);
        world.entities.set_position(0, cp_pos);
        world.command(1, Command::Attack(cp)).unwrap();
        let mut grants = Vec::new();
        for _ in 0..35 {
            for event in world.step() {
                if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                    && buff.kind == crate::SimBuffKind::CrystalTreantOrb
                {
                    grants.push((world.tick, buff));
                }
            }
        }
        let [(granted_at, orb)] = grants.as_slice() else {
            panic!("expected a single crystal orb")
        };
        assert_eq!((orb.target, orb.source, orb.remaining_seconds), (1, 1, 90.));
        let snapshot = world
            .active_actor_buffs(1)
            .into_iter()
            .find(|b| b.kind == orb.kind)
            .unwrap();
        assert_eq!(snapshot.instance, orb.instance);
        assert_eq!(
            snapshot.remaining_seconds,
            (granted_at + 90 * TICK_HZ - world.tick) as f32 / TICK_HZ as f32
        );
        assert!(world.hero_5v5_status(1).unwrap().crystal_treant_active);
        let e_before = world.entities.energy(0);
        for _ in 0..20 {
            world.step();
        }
        assert!(world.entities.energy(0) > e_before + 5.);

        // 3. Healing Treant -> delayed orb with a recovery and a barrier.
        let heal_id = world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Neutral && e.type_id == EntityTemplate::HealingTreant.as_raw()
            })
            .unwrap()
            .id;
        let hi = world.index(heal_id).unwrap();
        let heal_pos = world.entities.position(hi);
        world.entities.set_position(0, heal_pos);
        world.entities.set_hp(0, 500.);
        world.entities.status_mut(0).barrier = 0.;
        world.entities.sync_shield_state(0, world.tick);
        world.command(1, Command::Attack(heal_id)).unwrap();
        for _ in 0..35 {
            world.step();
            if world.index(heal_id).is_none() {
                break;
            }
        }
        assert!(world.index(heal_id).is_none());
        assert!(world.entities.hp(0) < 600.);
        assert_eq!(world.entities.status(0).barrier, 0.);
        for _ in 0..42 {
            world.step();
        }
        assert!(world.entities.status(0).barrier > 50.);
        assert_eq!(
            world
                .active_treant_buffs(1)
                .filter(|active| active.source == heal_id)
                .map(|active| (active.buff, active.remaining_ticks))
                .collect::<Vec<_>>(),
            [(TreantBuff::Recovery, 300), (TreantBuff::Barrier, 300)]
        );

        // 4. Gold Treant -> bonus gold burst (+40 bonus beyond unit bounty).
        let gold_id = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::GoldTreant.as_raw())
            .unwrap()
            .id;
        let gi = world.index(gold_id).unwrap();
        let gold_pos = world.entities.position(gi);
        world.entities.set_position(0, gold_pos);
        let bounty = world.entities[gi]
            .stats
            .physiology
            .map_or(0, |p| p.gold_bounty as u32);
        let gold_before = world.entities.gold(0);
        world.command(1, Command::Attack(gold_id)).unwrap();
        for _ in 0..35 {
            world.step();
        }
        assert!(world.entities.gold(0) >= gold_before + bounty + 40);
    }

    #[test]
    #[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
    fn ghostwing_and_blackclaw_spawn_capture_push_scale_and_score() {
        let (mut world, _) = setup_5v5_world();
        // Spawn Ghostwing at 9:00 (10800 ticks).
        while world.tick < GHOSTWING_SPAWN_TICK {
            world.step();
        }
        let gw_id = world
            .ghostwing_status()
            .unwrap()
            .0
            .expect("Ghostwing spawned at 9:00");
        let gwi = world.index(gw_id).unwrap();
        let gw_pos = world.entities.position(gwi);
        world.entities.set_position(0, gw_pos);
        {
            let mut v = world.entities.vitals(0);
            v.max_hp = 5000.;
            v.hp = 3000.;
            world.entities.set_vitals(0, v);
        }
        world.entities[0].stats.weapon = 8000.;
        world.command(1, Command::Attack(gw_id)).unwrap();
        let mut gw_events = Vec::new();
        for _ in 0..45 {
            gw_events.extend(world.step());
        }
        assert!(gw_events.iter().any(|e| matches!(
            e,
            Event::Objective(ObjectiveEvent::GhostwingCaptured { team: 0, .. })
        )));
        let (_, gw_caps) = world.ghostwing_status().unwrap();
        assert_eq!(gw_caps, [1, 0]);
        assert_eq!(world.team_scores()[0].ghostwing_captures, 1);
        assert!(
            world.team_scores()[0]
                .first_ghostwing_capture_seconds
                .is_some()
        );
        assert!(
            world.entities.status(1).barrier >= 250.,
            "team receives Ghostwing barrier"
        );
        // Advance out-of-combat window (6s = 120 ticks) and confirm Ghostwing OOC regen ticks.
        let hp_low = world.entities.max_hp(1) * 0.5;
        world.entities.set_hp(1, hp_low);
        for _ in 0..150 {
            world.step();
        }
        assert!(
            world.entities.hp(1) > hp_low,
            "Ghostwing OOC regen must restore ally HP"
        );

        // Advance to Blackclaw 15:00 (18000 ticks) + capture -> 15s descent -> unleashed push.
        while world.tick < BLACKCLAW_SPAWN_TICK {
            world.step();
        }
        let (bc_wild, _, _) = world.blackclaw_status().unwrap();
        let bc_id = bc_wild.expect("Blackclaw spawned at 15:00");
        let bci = world.index(bc_id).unwrap();
        let bc_hp = world.entities.hp(bci);
        {
            let mut v = world.entities.vitals(0);
            v.hp = 5000.;
            v.max_hp = 5000.;
            world.entities.set_vitals(0, v);
        }
        world.entities[0].stats.weapon = 50_000.;
        let bc_pos = world.entities.position(bci);
        world.entities.set_position(0, bc_pos);
        world.command(1, Command::Attack(bc_id)).unwrap();
        let mut bc_events = Vec::new();
        for _ in 0..50 {
            bc_events.extend(world.step());
        }
        assert!(
            bc_events.iter().any(|e| matches!(
                e,
                Event::Objective(ObjectiveEvent::BlackclawCaptured { team: 0, .. })
            )),
            "expected BlackclawCaptured (initial bc_hp={bc_hp}, post={:?}, hero_hp={})",
            world.index(bc_id).map(|idx| world.entities.hp(idx)),
            world.entities.hp(0)
        );
        assert_eq!(world.team_scores()[0].blackclaw_captures, 1);
        assert!(
            world.team_scores()[0]
                .first_blackclaw_capture_seconds
                .is_some()
        );

        // Advance through 15s descent (300 ticks) -> BlackclawUnleashed marching down mid lane.
        let mut unleashed = Vec::new();
        for _ in 0..320 {
            unleashed.extend(world.step());
        }
        assert!(unleashed.iter().any(|e| matches!(
            e,
            Event::Objective(ObjectiveEvent::BlackclawUnleashed { team: 0, .. })
        )));
        let (_, cap_id, cap_counts) = world.blackclaw_status().unwrap();
        let cap_eid = cap_id.unwrap();
        let ci = world.index(cap_eid).unwrap();
        assert_eq!(cap_counts, [1, 0]);
        assert_eq!(world.entities[ci].team, 0);
        let first_bc_hp = world.entities.max_hp(ci);
        // Enemy hero (id 6) kills captured Blackclaw through combat -> wait 240s respawn -> 2nd capture scales HP.
        let bc_pos = world.entities.position(ci);
        world.entities.set_position(
            5,
            Position {
                x: bc_pos.x + 2.0,
                y: bc_pos.y,
            },
        );
        {
            let mut v = world.entities.vitals(5);
            v.hp = 5000.;
            v.max_hp = 5000.;
            world.entities.set_vitals(5, v);
        }
        world.entities[5].stats.weapon = 50_000.;
        world.command(6, Command::Attack(cap_eid)).unwrap();
        for _ in 0..50 {
            world.step();
            if world.blackclaw_status().unwrap().1.is_none() {
                break;
            }
        }
        assert!(
            world.blackclaw_status().unwrap().1.is_none(),
            "captured Blackclaw defeated"
        );
        world.command(6, Command::Stop).unwrap();
        world.entities.set_position(5, Position { x: 105., y: 0. });
        for _ in 0..BOSS_RESPAWN_TICKS + 40 {
            world.step();
        }
        let bc2_id = world
            .blackclaw_status()
            .unwrap()
            .0
            .expect("second Blackclaw respawn");
        let b2i = world.index(bc2_id).unwrap();
        let b2_pos = world.entities.position(b2i);
        world.entities.set_position(0, b2_pos);
        world.command(1, Command::Attack(bc2_id)).unwrap();
        for _ in 0..400 {
            world.step();
        }
        let (_, cap2_id, cap2_counts) = world.blackclaw_status().unwrap();
        assert_eq!(cap2_counts, [2, 0]);
        let c2i = world.index(cap2_id.unwrap()).unwrap();
        let second_bc_hp = world.entities.max_hp(c2i);
        assert!(
            second_bc_hp > first_bc_hp,
            "second Blackclaw capture must scale HP"
        );
    }

    #[test]
    fn recall_channel_interruptions_spawn_stage_recharge_murder_river_and_brushes() {
        let (mut world, _) = setup_5v5_world();
        // Move hero 1 out to mid lane -> Recall finishes in 160 ticks & grants Homeguard.
        let away = Position { x: -5.0, y: 0.0 };
        world.entities.set_position(0, away);
        world.command(1, Command::Recall).unwrap();
        let mut recall_ev = Vec::new();
        for _ in 0..RECALL_CHANNEL_TICKS + 5 {
            recall_ev.extend(world.step());
        }
        assert!(recall_ev.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::RecallComplete { id: 1, .. })
        )));
        let e0 = &world.entities[0];
        let home = world.layout.home(e0.id, e0.team, e0.kind);
        assert!(world.entities.position(0).dist(home) < 0.5);
        assert!(
            world.move_speed_5v5_bonus(1) > 0.5,
            "Homeguard must boost speed"
        );

        // Recall interruption by MoveTo and by stun CC.
        world.entities.set_position(0, away);
        world.command(1, Command::Recall).unwrap();
        world.step();
        world
            .command(1, Command::MoveTo(Position { x: 0., y: 0. }))
            .unwrap();
        let ev_move = world.step();
        assert!(ev_move.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::RecallInterrupted { id: 1 })
        )));

        world.entities.set_position(0, away);
        world.command(1, Command::Recall).unwrap();
        world.step();
        let until = world.tick + 20;
        world.entities.status_mut(0).stun.set_unattributed(until);
        let ev_cc = world.step();
        assert!(ev_cc.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::RecallInterrupted { id: 1 })
        )));
        world.entities.status_mut(0).stun.clear();

        // Spawn stage recharge heals damaged ally, Murder laser kills enemy diving enemy spawn_stage.
        world.entities.set_position(0, home);
        world.entities.set_hp(0, 100.);
        for _ in 0..10 {
            world.step();
        }
        assert!(
            world.entities.hp(0) > 110.,
            "Buff_SpawnStage_Recharge must heal"
        );

        let e5 = &world.entities[5];
        let enemy_home = world.layout.home(e5.id, e5.team, e5.kind);
        world.entities.set_position(0, enemy_home);
        {
            let barrier_until = world.tick + 200;
            let status = world.entities.status_mut(0);
            status.barrier = 10_000.;
            status.barrier_until = barrier_until;
        }
        world.entities.sync_shield_state(0, world.tick);
        for _ in 0..5 {
            world.step();
        }
        assert_eq!(
            world.entities.hp(0),
            0.,
            "Buff_SpawnStage_Murder laser kills divers bypassing barrier"
        );

        // Brush stealth vs ally entering same brush & turret true-sight radius.
        if let Some(brush_pos) = world
            .native_navigation
            .as_ref()
            .and_then(|nav| nav.first_brush_center())
        {
            world.entities.set_position(5, brush_pos);
            world.entities.set_position(
                1,
                Position {
                    x: brush_pos.x + 8.0,
                    y: brush_pos.y,
                },
            );
            assert!(
                !world.visible_index(0, 5),
                "hero inside 5v5 brush hidden from team outside"
            );
            world.entities.set_position(1, brush_pos);
            assert!(
                world.visible_index(0, 5),
                "ally entering the same brush reveals hidden enemy"
            );
        }

        // River speed boost activates out of combat along river axis and zeroes in combat.
        world.entities.set_position(2, Position { x: 0.0, y: 10.0 });
        world
            .command(3, Command::MoveTo(Position { x: 0.0, y: 30.0 }))
            .unwrap();
        for _ in 0..2 {
            world.step();
        }
        assert!(world.move_speed_5v5_bonus(3) >= RIVER_CROSS_SPEED_BONUS);

        // River shop unlocks at 4:00 (4800 ticks).
        world.command(3, Command::Stop).unwrap();
        world.entities.set_position(2, RIVER_SHOP_LEFT);
        assert!(!world.at_item_shop(2));
        while world.tick < RIVER_SHOP_SPAWN_TICK {
            world.step();
        }
        world.entities.set_position(2, RIVER_SHOP_LEFT);
        assert!(world.at_item_shop(2));
    }

    #[test]
    fn sovereigns_rise_5v5_state_digest_and_camp_transitions_are_deterministic() {
        fn run_trace() -> (String, Vec<CampVisibilityTransition5v5>) {
            let (mut world, _) = setup_5v5_world();
            let mut log = Vec::new();
            for t in 0..800 {
                if t == CAMP_SPAWN_TICK + 20 {
                    world.entities.set_position(0, Position { x: -28., y: 20. });
                    world.command(1, Command::Recall).unwrap();
                }
                world.step();
                log.extend(world.take_5v5_camp_transitions());
            }
            (world.state_digest(), log)
        }
        let a = run_trace();
        let b = run_trace();
        assert_eq!(a, b);
    }

    #[test]
    fn blackclaw_uses_flame_breath_cone_burn_pit_stomp_stun_and_captured_turret_cleave() {
        let (mut world, _) = setup_5v5_world();
        while world.tick < BLACKCLAW_SPAWN_TICK {
            world.step();
        }
        let bc_id = world.blackclaw_status().unwrap().0.unwrap();
        let bc_idx = world.index(bc_id).unwrap();
        world.entities.set_position(bc_idx, BLACKCLAW_PIT_POS);

        // Place target hero 0 in front of Blackclaw at +5.0m (outside stomp 4.5m, inside Flame Breath 8.0m cone),
        // and hero 2 behind Blackclaw (-6.0m) so Flame Breath cone ignores rear targets.
        let front_pos = Position {
            x: BLACKCLAW_PIT_POS.x + 5.0,
            y: BLACKCLAW_PIT_POS.y,
        };
        let rear_pos = Position {
            x: BLACKCLAW_PIT_POS.x - 6.0,
            y: BLACKCLAW_PIT_POS.y,
        };
        let front_hero_id = world.entities[0].id;
        world.entities.set_position(0, front_pos);
        world.entities.set_position(2, rear_pos);
        let hp_front_before = world.entities.hp(0);
        let hp_rear_before = world.entities.hp(2);

        // Aggro Blackclaw with hero 0.
        world
            .entities
            .set_order(bc_idx, Command::Attack(front_hero_id));
        let events = world.step();

        // Flame Breath fires (since front_hero is at 5.0m > stomp radius 4.5m), hitting front but not rear!
        assert!(
            world.entities.hp(0) < hp_front_before,
            "Flame Breath must deal crystal damage to hero in frontal cone"
        );
        assert_eq!(
            world.entities.hp(2),
            hp_rear_before,
            "Flame Breath cone must not hit hero behind Blackclaw"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage { source, target, .. }) if *source == bc_id && *target == front_hero_id
        )));

        // Advance 1s (20 ticks) and confirm Burn DoT ticks deal follow-up damage.
        let hp_after_breath = world.entities.hp(0);
        for _ in 0..TICK_HZ {
            world.step();
        }
        assert!(
            world.entities.hp(0) < hp_after_breath,
            "Flame Breath Burn DoT must deal periodic damage after 1s"
        );

        // Move hero 0 inside Pit Stomp 4.5m radius; after stagger, Pit Stomp stuns hero 0.
        let bc_idx = world.index(bc_id).unwrap();
        world.entities.set_position(
            0,
            Position {
                x: BLACKCLAW_PIT_POS.x + 3.0,
                y: BLACKCLAW_PIT_POS.y,
            },
        );
        world
            .entities
            .set_order(bc_idx, Command::Attack(front_hero_id));
        world.step();
        assert!(
            world.entities.status(0).stun.active(world.tick),
            "Blackclaw Pit Stomp must stun heroes within 4.5m"
        );

        // Slay Blackclaw by Team 0 -> after descent delay, captured Blackclaw turret-cleaves adjacent enemies.
        let mut kill_events = Vec::new();
        let bc_hp = world.entities.hp(bc_idx);
        world.hurt(
            front_hero_id,
            0,
            bc_idx,
            bc_hp + 500.0,
            DamageSchool::True,
            &mut kill_events,
        );
        let cap_target_tick = world.tick + BLACKCLAW_DESCENT_TICKS;
        while world.tick < cap_target_tick {
            world.step();
        }
        let cap_id = world.blackclaw_status().unwrap().1.unwrap();
        let cap_idx = world.index(cap_id).unwrap();

        // Put enemy tower + nearby enemy hero within 4.0m of each other and have captured Blackclaw hit the tower.
        let tower_idx = world
            .entities
            .iter()
            .enumerate()
            .position(|(i, e)| {
                e.kind == Kind::Tower
                    && e.team == 1
                    && world.entities.hp(i) > 0.0
                    && !world.structure_protected(e)
            })
            .unwrap();
        let tower_id = world.entities[tower_idx].id;
        let tower_pos = world.entities.position(tower_idx);
        let enemy_hero_idx = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        world.entities.set_position(
            enemy_hero_idx,
            Position {
                x: tower_pos.x,
                y: tower_pos.y + 3.0,
            },
        );
        let enemy_hp_before = world.entities.hp(enemy_hero_idx);
        world.entities.set_position(
            cap_idx,
            Position {
                x: tower_pos.x - 2.0,
                y: tower_pos.y,
            },
        );
        let mut dmg_events = Vec::new();
        world.hurt(
            cap_id,
            0,
            tower_idx,
            100.0,
            DamageSchool::Weapon,
            &mut dmg_events,
        );
        assert!(
            world.entities.hp(enemy_hero_idx) < enemy_hp_before,
            "Captured Blackclaw attacking turret must cleave nearby enemy within 4.5m"
        );
        assert!(dmg_events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage { source, target, .. }) if *source == cap_id && *target == tower_id
        )));
    }

    #[test]
    fn ghostwing_wing_buffet_interrupts_an_active_flight() {
        use crate::heroes::engine::{FixedDashKind, HeroKitContext, KitEffect, flight::Travel};
        let (mut world, _) = setup_5v5_world();
        world.tick = GHOSTWING_SPAWN_TICK;
        world.advance_5v5(&mut Vec::new());
        let boss = world.ghostwing_status().unwrap().0.unwrap();
        let boss_index = world.index(boss).unwrap();
        let hero = world.entities[0].id;
        world.entities.set_order(boss_index, Command::Attack(hero));
        let origin = Position { x: -1., y: 29.77 };
        world.entities.set_position(0, origin);
        let mut events = vec![];
        Travel::timed(origin, Position { x: -3., ..origin }, 0.2, 0.).launch(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            FixedDashKind::Backstep,
        );
        world.advance_ghostwing_abilities(boss, &mut events);
        assert!(events.windows(2).any(|pair| matches!(pair, [
            Event::Combat(CombatEvent::ForcedMove { actor, source, kind: crate::ForcedMoveKind::Knockback, .. }),
            Event::Combat(CombatEvent::ForcedMoveInterrupted { actor: victim, reason: crate::ForcedMoveInterruption::Knockback, .. })
        ] if *actor == hero && *victim == hero && *source == boss)));
        let pushed = world.entities.position(0);
        for _ in 0..5 {
            world.tick += 1;
            world.advance_spell_family::<KitEffect>(&mut events);
            assert_eq!(world.entities.position(0), pushed);
        }
    }

    #[test]
    fn ghostwing_wing_buffet_reports_only_applied_knockbacks_before_walking_resumes() {
        let (mut world, _) = setup_5v5_world();
        world.tick = GHOSTWING_SPAWN_TICK;
        world.advance_5v5(&mut Vec::new());
        let boss = world.ghostwing_status().unwrap().0.unwrap();
        let boss_index = world.index(boss).unwrap();
        let hero = world.entities[0].id;
        world.entities.set_order(boss_index, Command::Attack(hero));

        // Rise replay, 590.45s: the first walk step back toward the pit
        // ends at x=1.383. The knockback itself ends at x=1.5.
        let origin = Position { x: -1., y: 29.77 };
        let landing = Position { x: 1.5, y: 29.77 };
        world.entities.set_position(0, origin);
        world.entities.set_position(1, origin);
        world.entities.status_mut(1).spell_shield_up = true;
        let mut events = Vec::new();
        world.advance_ghostwing_abilities(boss, &mut events);
        let expected = Event::Combat(CombatEvent::ForcedMove {
            actor: hero,
            source: boss,
            kind: crate::ForcedMoveKind::Knockback,
            lock: None,
            origin,
            destination: landing,
            speed: 12.,
            height: 0.,
            duration_seconds: 0.25,
        });
        let mut pushes = events
            .iter()
            .filter(|event| matches!(event, Event::Combat(CombatEvent::ForcedMove { .. })));
        assert_eq!(pushes.next(), Some(&expected));
        assert_eq!(pushes.next(), None);
        assert_eq!(world.entities.position(0), landing);
        assert_eq!(world.entities.position(1), origin);
        assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Move {
            id: hero,
            position: landing,
        })));
        assert_eq!(
            world.entities.status(0).generic_slow_until(),
            world.tick + 2 * TICK_HZ
        );
        events.clear();
        world.tick += 1;
        world.advance_ghostwing_abilities(boss, &mut events);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Combat(CombatEvent::ForcedMove { .. })))
        );
    }

    #[test]
    fn ghostwing_uses_wing_buffet_knockback_slow_and_venomous_spit_burst() {
        let (mut world, _) = setup_5v5_world();
        while world.tick < GHOSTWING_SPAWN_TICK {
            world.step();
        }
        let gw_id = world.ghostwing_status().unwrap().0.unwrap();
        let gw_idx = world.index(gw_id).unwrap();
        world.entities.set_position(gw_idx, GHOSTWING_PIT_POS);

        // Place hero 0 inside Wing Buffet 5.0m radius (at 3.0m east of Ghostwing pit center).
        let start_pos = Position {
            x: GHOSTWING_PIT_POS.x + 3.0,
            y: GHOSTWING_PIT_POS.y,
        };
        world.entities.set_position(0, start_pos);
        let hp_before = world.entities.hp(0);
        let hero0_id = world.entities[0].id;
        world.entities.set_order(gw_idx, Command::Attack(hero0_id));

        let events = world.step();
        let dist_after = world.entities.position(0).dist(GHOSTWING_PIT_POS);
        assert!(
            dist_after > 4.5,
            "Wing Buffet must knock hero back from 3.0m (got dist {dist_after})"
        );
        assert!(
            world.entities.status(0).generic_slow_until() > world.tick
                && world.entities.status(0).active_slow_factor(world.tick) <= 0.65,
            "Wing Buffet must slow hero"
        );
        assert!(world.entities.hp(0) < hp_before);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Lifecycle(LifecycleEvent::Move { id, .. }) if *id == hero0_id
        )));

        // Pause Ghostwing during the 1s stagger so Spit doesn't fire prematurely on tick + TICK_HZ,
        // then move hero 0 to 7.0m (outside Wing Buffet, inside Spit 9.5m) and hero 2 within 2.5m splash.
        let gw_idx = world.index(gw_id).unwrap();
        world.entities.set_order(gw_idx, Command::Stop);
        for _ in 0..TICK_HZ {
            world.step();
        }
        let gw_idx = world.index(gw_id).unwrap();
        let spit_pos = Position {
            x: GHOSTWING_PIT_POS.x + 7.0,
            y: GHOSTWING_PIT_POS.y,
        };
        world.entities.set_position(0, spit_pos);
        world.entities.set_position(
            2,
            Position {
                x: spit_pos.x,
                y: spit_pos.y + 1.5,
            },
        );
        let hp0_before_spit = world.entities.hp(0);
        let hp2_before_spit = world.entities.hp(2);
        let hero0_id = world.entities[0].id;
        world.entities.set_order(gw_idx, Command::Attack(hero0_id));
        world.step();
        assert!(world.entities.hp(0) < hp0_before_spit);
        assert!(
            world.entities.hp(2) < hp2_before_spit,
            "Ghostwing Venomous Spit must splash nearby units within 2.5m"
        );

        let hp0_after_spit = world.entities.hp(0);
        for _ in 0..TICK_HZ {
            world.step();
        }
        assert!(
            world.entities.hp(0) < hp0_after_spit,
            "Ghostwing Venomous Spit must apply follow-up venom DoT"
        );
    }

    #[test]
    fn ghostwing_capture_does_not_resurrect_an_expired_larger_barrier() {
        let (mut world, _) = setup_5v5_world();
        world.tick = GHOSTWING_SPAWN_TICK - 1;
        world.step();
        let gw_id = world
            .ghostwing_status()
            .unwrap()
            .0
            .expect("Ghostwing spawned");
        let gwi = world.index(gw_id).unwrap();
        let gw_pos = world.entities.position(gwi);
        world.entities.set_position(0, gw_pos);
        world.entities.set_level(0, 1);
        world.entities.set_hp(gwi, 1.0);
        // Leave an expired barrier larger than the level-1 Ghostwing barrier (300).
        let tick = world.tick;
        {
            let status = world.entities.status_mut(0);
            status.barrier = 999.0;
            status.barrier_until = tick;
        }
        world.entities.sync_shield_state(0, world.tick);
        assert_eq!(world.entities.shield_state(0).barrier, 0.0);
        let hero_id = world.entities[0].id;
        let hero_team = world.entities[0].team;
        let mut events = Vec::new();
        world.hurt_basic(
            hero_id,
            hero_team,
            gwi,
            500.0,
            DamageSchool::Weapon,
            &mut events,
        );
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Objective(ObjectiveEvent::GhostwingCaptured { team: 0 })
        )));
        assert_eq!(world.entities.shield_state(0).barrier, 300.0);
        assert_eq!(world.verify_shield_states_synced(), Ok(()));
    }
}
