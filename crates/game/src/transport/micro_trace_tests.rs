//! Replays short cause-and-effect chains from official captures.
//!
//! `scripts/extract_micro_traces.py` decodes every expected sequence from the
//! capture rows named in its fixture. The runner performs the same action in a
//! real room and reads only the packets one client receives: the subject's own,
//! or that of the teammate or enemy who recorded the capture.
use super::Delivery;
use super::sync_equivalence_tests::{Client, aral_room_with_heroes};
use crate::protocol_invariants_tests::confirm_solo_roster;
use crate::replication::messages::wire_id;
use crate::{Message, Opcode};
use halcyon_data::{AbilityAction, AbilitySetEntry, EntityTemplate};
use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    ActorBounceBody, ActorResource, AttributeChange, BuyItemBody, ConfirmSceneOwnerBody,
    DecrementBuffStackBody, EntitySpawnBody, Fields, GrantAbilityBody, ImpactBody, ItemAction,
    ItemGrantBody, LevelUpBody, ModifyCooldownBody, NativeBuffFlags, OverrideAbilityBody,
    PlayPointAbilityBody, PlayTargetAbilityBody, ProjectileAction, RequestPointAbilityBody,
    RequestTargetAbilityBody, ResourceChange, TalentSelection, VisibilityBody, ZoneAction,
};
use halcyon_sim::{
    AbilitySlot, BasicItem, CastTarget, Command, Event, Kind, NativeItemStat, Position, TICK_HZ,
};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use tokio::sync::{mpsc, watch};

const FLOAT_TOLERANCE: f32 = 1e-2;
const SUBJECT_SEAT: usize = 0;
const TARGET_SEAT: usize = 1;
/// ARAL seats alternate teams, so this one shares the subject's.
const TEAMMATE_SEAT: usize = 2;
const SECOND_TARGET_SEAT: usize = 3;
const TEAMMATE2_SEAT: usize = 4;
/// Shares the targets' team without being one of them.
const ENEMY_SEAT: usize = 5;
const DELIVERY_DEPTH: usize = 4096;
const ROOM_SEED: u64 = 0x4d54_0045;
const RESPAWN_LIMIT_TICKS: u64 = 90 * TICK_HZ;
const RECALL_LIMIT_TICKS: u64 = 10 * TICK_HZ;
const FIRST_WAVE_LIMIT_TICKS: u64 = 120 * TICK_HZ;
const CAMP_SPAWN_LIMIT_TICKS: u64 = 120 * TICK_HZ;
const ATTACK_LIMIT_TICKS: u64 = 10 * TICK_HZ;
/// Time given to one crossing of the edge of a team's sight.
const FOG_CROSSING_TICKS: u64 = TICK_HZ;
/// Distance of a victim placed well inside its attacker's range.
const CLOSE_RANGE: f32 = 2.;
/// Inventory handle of the flask every ARAL hero starts with.
const STARTER_FLASK_INSTANCE: u32 = 2000;
/// Inventory handle of the Scout Cam every ARAL hero starts with.
const STARTER_SCOUT_CAM_INSTANCE: u32 = 2001;
const HEALING_FLASK_BUFF: u16 = 259;
const FOUNTAIN_ITEM_TEMPLATE: u32 = 487;
const CRUCIBLE_ITEM_TEMPLATE: u32 = 488;
const FOUNTAIN_BUFF: u16 = 270;
const WAR_TREADS_ITEM_TEMPLATE: u32 = 497;
const WAR_TREADS_BUFF: u16 = 282;
const ATLAS_PAULDRON_ITEM_TEMPLATE: u32 = 498;
const ATLAS_PAULDRON_BUFF: u16 = 295;
const WEAPON_INFUSION_BUFF: u16 = 283;
const GLAIVE_AFTERBURN_BUFF: u16 = 408;
const CAINE_B_FAST_CAST_BUFF: u16 = 1210;
const AMAEL_CHARGED_BUFF: u16 = 1365;
const VARYA_A_IMPACT_BUFF: u16 = 966;
const ALPHA_OVERLOAD_BUFF: u16 = 689;
const ALPHA_OVERLOAD_DEBUFF: u16 = 690;
const ALPHA_REBOOTING_BUFF: u16 = 683;
const IDRIS_SHIMMER_HANDLER_BUFF: u16 = 831;
const IDRIS_SHIMMER_ALLY_BUFF: u16 = 833;
const IDRIS_SHIMMER_ATTACHED_BUFF: u16 = 834;
const LYRA_SIGIL_SPEED_BUFF: u16 = 715;
const LYRA_SIGIL_RECAST_BUFF: u16 = 716;
const TONY_CHARGED_ATTACK_2_BUFF: u16 = 861;
const LANCE_COMBAT_ROLL_BUFF: u16 = 752;
const CAINE_A_SLOW_BUFF: u16 = 1207;
const RINGO_ACHILLES_SLOW_BUFF: u16 = 380;
const AMAEL_FOLLOWUP_BUFF: u16 = 1371;
const ALPHA_TERMINATION_CHARGE_BUFF: u16 = 686;
const ALPHA_TERMINATION_BARRIER_BUFF: u16 = 687;
const YLVA_BINDING_MINE_TEMPLATE: u32 = 437;
const INARA_DANCE_SLOW_BUFF: u16 = 1161;
const VARYA_ARC_CHARGE_BUFF: u16 = 977;
const VARYA_STORM_WARNING_BUFF: u16 = 982;
const LYRA_PORTAL_TEMPLATE: u32 = 270;
const ALPHA_PRIME_DIRECTIVE_SCAN_BUFF: u16 = 692;
const ALPHA_THRUSTER_PFX_BUFF: u16 = 693;
const REIM_VALKYRIE_WARNING_TEMPLATE: u32 = 383;
const RINGO_HELLFIRE_OPERAND: u16 = 94;
const IDRIS_CHAKRAM_HIT_BUFF: u16 = 830;
const YLVA_CHARGE_CONTROL_BUFF: u16 = 1047;
const YLVA_CHARGING_BUFF: u16 = 1048;
const INARA_BANISH_MARK_BUFF: u16 = 1162;
const INARA_RALLY_BUFF: u16 = 1165;
const INARA_RALLY_RECAST_BUFF: u16 = 1167;
const SCOUT_TRAP_TEMPLATE: u32 = 388;
const VISION_TOTEM_TEMPLATE: u32 = 392;
const ARDAN_VANGUARD_BARRIER_BUFF: u16 = 518;
const ARDAN_VANGUARD_SPEED_BUFF: u16 = 519;
const HALCYON_CHARGERS_BUFF: u16 = 281;
const VARYA_QUICK_SPEAR_BUFF: u16 = 968;
const VARYA_DOUBLE_DASH_BUFF: u16 = 974;
const AMAEL_CHARGE_CONTROL_BUFF: u16 = 1363;
const TREANT_RECOVERY_BUFF: u16 = 220;
const STUNNED_BUFF: u16 = 22;
const SPRINT_BOOTS_ITEM_TEMPLATE: u32 = 477;
const SPRINT_BOOTS_BUFF: u16 = 274;
const TRAVEL_BOOTS_BUFF: u16 = 275;
const TRAVEL_PASSIVE_BUFF: u16 = 273;
const TURRET_RAMP_BUFF: u16 = 193;
const RISE_TURRET_PROJECTILE_OPERAND: u16 = 113;
const LYRA_SIGIL_BURST_BUFF: u16 = 713;
const YLVA_SHATTERED_FANG_TRAP_TEMPLATE: u32 = 438;
const YLVA_ADRENALINE_BUFF: u16 = 1050;
const GLAIVE_BLOODSONG_STACK_BUFF: u16 = 411;
const RINGO_DOUBLE_DOWN_BUFF: u16 = 379;
const RINGO_DOUBLE_DOWN_OPERAND: u16 = 92;
const CRYSTAL_TREANT_ORB_BUFF: u16 = 1066;
const TREANT_RECOVERY_ORB_OPERAND: u16 = 46;
const TONY_CHARGED_ATTACK_3_BUFF: u16 = 862;
const TONY_JAWBREAKER_ACTIVE_BUFF: u16 = 863;
const TRAVEL_BOOTS_SPRINT_BUFF: u16 = 279;
const LANCE_IMPALE_MARKER_TEMPLATE: u32 = 387;
const LANCE_IMPALE_ROOT_BUFF: u16 = 748;
const VARYA_CHAIN_LIGHTNING_MARK_BUFF: u16 = 961;
const VARYA_CHAIN_LIGHTNING_PRIME_BUFF: u16 = 962;
const VARYA_CHAIN_LIGHTNING_STRIKE_BUFF: u16 = 963;
const CAINE_BULLET_OPERAND: u16 = 193;
const CAINE_OUT_OF_AMMO_BUFF: u16 = 1208;
const CAINE_RELOADING_BUFF: u16 = 1209;
const YLVA_CHARGED_BUFF: u16 = 1049;
const YLVA_CHARGED_SHOT_OPERAND: u16 = 192;
const REIM_CHILL_BUFF: u16 = 656;
const REIM_FROSTGUARD_DOT_BUFF: u16 = 657;
const BLAZING_SALVO_ITEM_TEMPLATE: u32 = 463;
const HALCYON_CHARGERS_ITEM_TEMPLATE: u32 = 490;
const FROSTBURN_ITEM_TEMPLATE: u32 = 486;
const SERPENT_MASK_ITEM_TEMPLATE: u32 = 479;
const TYRANTS_MONOCLE_ITEM_TEMPLATE: u32 = 491;
const DEATH_REVEAL_BUFF: u16 = 61;
const SHOP_CAN_SHOP_ICON_BUFF: u16 = 173;
const SHOP_ACCESS_BUFF: u16 = 174;
const RISE_BLUE_BASE_SHOP_KEEPER: u32 = 6530;
const FROSTBURN_PASSIVE_BUFF: u16 = 321;
const SERPENT_MASK_PASSIVE_BUFF: u16 = 328;
const VARYA_SECOND_DASH_BUFF: u16 = 978;
const LANCE_COMBAT_ROLL_EMPOWER_BUFF: u16 = 739;
const LANCE_COMBAT_ROLL_HIT_BUFF: u16 = 746;
const ALPHA_REBOOT_COOLDOWN_BUFF: u16 = 684;
const REIM_VALKYRIE_IMPACT_BUFF: u16 = 658;
const RINGO_TWIRLING_SILVER_OPERAND: u16 = 91;
const LIFESPRING_PASSIVE_BUFF: u16 = 300;
const REIM_IMMOBILIZE_BUFF: u16 = 654;
const LANCE_B_STUN_PENDING_BUFF: u16 = 750;
const STORMGUARD_BANNER_ITEM_TEMPLATE: u32 = 513;
const STORMGUARD_BANNER_EQUIPPED_BUFF: u16 = 333;
const STORMGUARD_BANNER_HIT_BUFF: u16 = 334;
const BARON_MORTAR_SLOW_BUFF: u16 = 589;
const VARYA_C_PASSIVE_BUFF: u16 = 960;
const SANCTUARY_BUFF: u16 = 251;
const FLARE_GUN_TEMPLATE: u32 = 389;
const TURRET_PROJECTILE_OPERAND: u16 = 112;
const EVE_OF_HARVEST_ITEM_TEMPLATE: u32 = 511;
const EVE_OF_HARVEST_VAMP_BUFF: u16 = 307;
const SLUMBERING_HUSK_ITEM_TEMPLATE: u32 = 525;
const SLUMBERING_HUSK_PASSIVE_BUFF: u16 = 314;
const BROKEN_MYTH_ITEM_TEMPLATE: u32 = 496;
const BROKEN_MYTH_PIERCE_BUFF: u16 = 320;
const BONESAW_SHRED_BUFF: u16 = 265;
const SPELLFIRE_BURN_BUFF: u16 = 324;
const MORTAL_WOUNDS_BUFF: u16 = 29;
/// Body offsets shared by `0x043E` and `0x043F`.
const BUFF_SOURCE_OFFSET: usize = 4;
const BUFF_INSTANCE_OFFSET: usize = 10;
const BUFF_DEFINITION_OFFSET: usize = 14;
/// Body offset of the instance named by `0x0445` and `0x0446`.
const CANCEL_INSTANCE_OFFSET: usize = 4;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MicroTraceFixture {
    id: String,
    source_capture: String,
    source_lines: [u32; 2],
    mode: MicroMode,
    subject_hero: String,
    viewer: Viewer,
    level: u8,
    pre_state: MicroPreState,
    action: MicroAction,
    step_ticks: u64,
    #[serde(default)]
    wire_instances: bool,
    expected_sequence: Vec<ExpectedPacket>,
    retail_contact_grants: Option<[ContactGrant; 2]>,
    forbidden_opcodes: Vec<ForbiddenPacket>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MicroMode {
    Aral,
    #[serde(rename = "rise5v5_solo")]
    Rise5v5Solo,
}

/// Client whose packets the capture recorded.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Viewer {
    Subject,
    Teammate,
    Enemy,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoseChain {
    aim: [f32; 3],
    lead_position: [f32; 2],
    return_fire: [u32; 8],
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContactGrant {
    #[serde(deserialize_with = "opcode_name")]
    opcode: Opcode,
    duration_bits: u16,
    instance: u32,
    definition: u16,
}

/// Setup applied before the action. `None` keeps the value the room chose.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MicroPreState {
    xp: Option<f32>,
    prior_ranks: Option<[u8; 3]>,
    talent_level: Option<std::num::NonZeroU8>,
    /// Follow the spawned ability entity and the buffs addressed to its allocated actor.
    #[serde(default)]
    child_template: Option<u32>,
    second_child_template: Option<u32>,
    /// Start an attack before the cast so its perk recharge remains in flight.
    #[serde(default)]
    attack_lead_ticks: Option<u64>,
    /// Follow a cast with an explicit basic attack on the same target.
    attack_after_ticks: Option<u64>,
    #[serde(default)]
    flask_during_cast: bool,
    formed_star: Option<[f32; 2]>,
    #[serde(default)]
    alternate_swing: bool,
    world_template: Option<u16>,
    rose_chain: Option<RoseChain>,
    #[serde(default)]
    very_easy: bool,
    turret_stacks: Option<u8>,
    /// Mark the victim with Resonance before Sonic Zoom selects its targets.
    #[serde(default)]
    pulse_before_zoom: bool,
    /// Start the victim's respawn boost before placing them in the lane.
    #[serde(default)]
    target_respawned: bool,
    #[serde(default)]
    walk_before_cast: bool,
    #[serde(default)]
    energy_pulse_before_cast: bool,
    #[serde(default)]
    walk_during_cast: Vec<u64>,
    #[serde(default)]
    barrage_lead_ticks: Option<u64>,
    #[serde(default)]
    spin_up: bool,
    #[serde(default)]
    quick_spear: bool,
    #[serde(default)]
    stationary_ticks: u64,
    missing_hp: Option<f32>,
    target_missing_hp: Option<f32>,
    hp: Option<f32>,
    energy: Option<f32>,
    gold: Option<f32>,
    position: Option<[f32; 2]>,
    stop_height: Option<f32>,
    items: Vec<u32>,
    #[serde(default)]
    spent_foot: bool,
    shroudstep_contact: Option<f32>,
    active_buffs: Vec<u16>,
    #[serde(default)]
    target_items: Vec<u32>,
    target_level: Option<u8>,
    infusion_before_upgrade: Option<(u8, u32)>,
    purchases_after_infusion: Option<Vec<u32>>,
    consumed_infusion: Option<u32>,
    infusion_level: Option<u8>,
    target_consumed_infusion: Option<u32>,
    #[serde(default)]
    target_shroud_spent: bool,
    #[serde(default)]
    target2_items: Vec<u32>,
    #[serde(default)]
    target_last_hits: u8,
    #[serde(default)]
    target_rebooting: bool,
    #[serde(default)]
    target_deaths: u8,
    target_hero: Option<String>,
    target_position: Option<[f32; 2]>,
    target_hp: Option<f32>,
    target_energy: Option<f32>,
    #[serde(default)]
    target2_hero: Option<String>,
    #[serde(default)]
    target2_position: Option<[f32; 2]>,
    target2_hp: Option<f32>,
    /// XP recipients in ascending seat order. Damage contributors have a separate order.
    #[serde(default)]
    lane_allies: Vec<String>,
    #[serde(default)]
    lane_contributors: Vec<LaneAlly>,
    /// The higher seat has earned a bounty, breaking the initial income tie.
    #[serde(default)]
    prior_last_hit: bool,
    lane_pair: Option<[[f32; 2]; 2]>,
    /// The match's first hero kill, which pays extra, already happened.
    #[serde(default)]
    first_blood_taken: bool,
    prior_victim: Option<PriorVictim>,
    #[serde(default)]
    prior_double_kill: bool,
    #[serde(default)]
    subject_died: bool,
    /// Optional ARAL talent slot (0 = Rare, 1 = Epic, 2 = Legendary) equipped before the action.
    #[serde(default)]
    talent_slot: Option<u8>,
    /// Optional seat index when descending-seat iteration places subject above its ally (e.g. War Treads).
    #[serde(default)]
    subject_seat: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LaneAlly {
    Ally,
    Ally2,
}

/// The next victim already owns a kill, so their streak must reset on death.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PriorVictim {
    Ally,
    Subject,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MicroAction {
    FishFoodInterrupt {
        coordinates: [f32; 3],
        destination: [f32; 2],
    },
    BuyItem {
        item_id: u32,
    },
    BuyAndActivate {
        item_id: u32,
    },
    BuyPair {
        first: u32,
        second: u32,
    },
    BuyThree {
        items: [u32; 3],
    },
    SellThenBuy {
        sold: u32,
        bought: u32,
    },
    ChargersThenFountain {
        delay_ticks: u64,
    },
    ReapUntilExpiry,
    SprintQuickDraw {
        delay_ticks: u64,
    },
    SprintThenScout {
        delay_ticks: u64,
    },
    EarlyArcRecursion {
        delay_ticks: u64,
        y_bits: u32,
    },
    DeployThenFlare {
        first: u32,
        second: u32,
        y_bits: u32,
        delay_ticks: u64,
    },
    ActivatePair {
        first: u32,
        second: u32,
        delay_ticks: u64,
    },
    BaronMortarThenAttack {
        coordinates: [f32; 3],
        delay_ticks: u64,
    },
    DestroyLastLaneTurret,
    TurretKillMinion,
    TonyFinishCrystalTreant,
    ActivateThenCast {
        item_id: u32,
        slot: u8,
        delay_ticks: u64,
    },
    SellItem {
        item_id: u32,
    },
    /// The starter flask is named by its inventory handle, any other item by
    /// its template.
    ActivateItem {
        item_id: u32,
        instance: Option<u32>,
    },
    /// Activate a point-targeted item (e.g. Flare) at an offset from the subject.
    ActivatePointItem {
        item_id: u32,
        x: f32,
        z: f32,
    },
    AmaelReturnAfterPunch {
        x: f32,
        z: f32,
    },
    CastPointAbility {
        #[serde(default)]
        automated: bool,
        #[serde(default)]
        absolute: bool,
        y_bits: Option<u32>,
        slot: u8,
        rank: Option<u8>,
        x: f32,
        z: f32,
    },
    CastTargetAbility {
        slot: u8,
        rank: Option<u8>,
    },
    /// Cast an ally-targeted ability onto the subject's teammate.
    CastAllyAbility {
        slot: u8,
    },
    /// `None` learns the first rank only.
    CastSelfAbility {
        slot: u8,
        rank: Option<u8>,
    },
    BasicAttack,
    AttackFromRest,
    SoloContact {
        learn_target_a: bool,
    },
    /// Move after firing, while Jump Jets Pending is still active.
    AttackThenRetreat {
        delay_ticks: u64,
    },
    /// Build Bloodrage with real attacks before channeling Red Mist.
    RedMist {
        rank: u8,
        cancel_ticks: Option<u64>,
    },
    /// Activate Skedaddle, then resume basic attacks.
    Skedaddle,
    /// Release Death From Above, then Suri Strike while the marker is active.
    SkyeVolleyThenStrike {
        delay_ticks: u64,
    },
    StartRecall,
    CompleteRecall,
    DealLethalDamage {
        damage: f32,
    },
    AdvanceToRespawn,
    IncomeTick,
    OpposingSeries,
    GrantXp {
        amount: f32,
        learn: Option<u8>,
    },
    /// The outer turret on the subject hero's side shoots the target. The
    /// turret is the subject of the expected packets.
    TurretAttack,
    /// The target walks into the subject's sight and back out of it.
    CrossFog,
    ReenterSight,
    /// The subject lands the last hit on a minion of the first enemy wave.
    KillLaneMinion,
    KillLeadMinion,
    TripleTapWave,
    ChainWave,
    KillTankMinion,
    KillRangedMinion,
    KillSiegeMinion,
    /// ARAL opening purchases, one command per tick in capture order.
    OpeningRanks {
        slots: [u8; 4],
    },
    /// The subject learns or upgrades an ability slot (`0x043A`).
    LearnAbility {
        slot: u8,
    },
    /// Activate starter flask, absorb two hits into its barrier, and run through expiry.
    FlaskAbsorbHits {
        hits: [f32; 2],
    },
    /// Cast a delayed point stun onto an enemy hero that is winding up a basic attack.
    CastStunOnAttackingTarget {
        slot: u8,
        x: f32,
        z: f32,
    },
    /// Kill a Rise 5v5 Healing Treant and let its delayed recovery/barrier orb land.
    KillHealingTreant,
    /// Land the killing blow on the enemy outer turret.
    DestroyOuterTurret,
    DestroyMiddleTurret,
    /// Idris C (Shimmer Strike): attach to nearby ally, wait for leap modal, and leap off.
    CastIdrisShimmerOnAllyAndLeap {
        x: f32,
        z: f32,
    },
    /// Reim B (Chill Winds) hits nearby target to gain fortified health, then takes an incoming attack.
    ReimFortifyAndTakeHit {
        incoming_damage: f32,
    },
    /// Lyra A (Imperial Sigil) placed onto two injured allies for healing and speed boost.
    CastLyraSigilOnAllies {
        x: f32,
        z: f32,
    },
    /// Tony A (Jawbreaker) active: land empowered punch 1 to transition into stage 2 overrides.
    TonyJawbreakerPunch,
    /// Caine A (Quick Draw) fired after opening reload finishes so the full 12-round volley connects.
    CastCaineQuickDraw {
        x: f32,
        z: f32,
    },
    /// Caine C (Lock and Load) fired after opening reload finishes so the 12->11 magazine decrement fires.
    CastCaineLockAndLoad {
        x: f32,
        z: f32,
    },
    /// Glaive C (Bloodsong) cast after building 1 Bloodsong stack via a basic attack.
    CastGlaiveBloodsongWithStack,
    /// Varya B (Arc Recursion) dash recast after the 1.1 s double-dash charge finishes.
    CastVaryaArcDash {
        x: f32,
        z: f32,
    },
    /// Amael A (Super Punch) charged release cast after reaching the Charged (1365) state.
    CastAmaelSuperPunchRelease {
        #[serde(default)]
        empowered: bool,
        rank: u8,
        x: f32,
        z: f32,
    },
    /// Inara C (Spirit Walk) dash recast cast while Rally (1165) is active.
    CastInaraSpiritWalkDash {
        x: f32,
        z: f32,
    },
    /// Kill a Rise 5v5 Gold Treant and let its recovery orb land.
    KillGoldTreant,
    /// Varya A (Quick Spear) cast after Arc Recursion dash grants QuickSpearAvailable (968).
    CastVaryaQuickSpear {
        x: f32,
        z: f32,
    },
    /// Lyra A (Imperial Sigil) recast detonation while an injured ally and an enemy stand in the sigil.
    CastLyraSigilDetonate {
        x: f32,
        z: f32,
    },
    /// Ylva B (Crimson Fang) rank 2 with Legendary Shattered Fang talent onto a nearby hero.
    CastYlvaShatteredFang,
    YlvaTetherThenFang {
        delay_ticks: u64,
    },
    /// Glaive A (Afterburn) empowered knockback punt after dashing to arm Afterburn (408).
    CastGlaiveAfterburnPunt,
    /// Ringo basic attack empowered by Double Down (379) after securing a kill.
    RingoDoubleDownAttack,
    /// Kill a Rise 5v5 Crystal Treant (326) and let its recovery orb land.
    KillCrystalTreant,
    /// Kill a Rise 5v5 Big Bear (327) jungle camp.
    KillBigBear,
    /// Tony A (Jawbreaker) active at stage 3: land punch 3 to stun and tear down Jawbreaker.
    TonyJawbreakerPunch3,
    /// Caine fires the final round of his Double Bullets clip to trigger OutOfAmmo (1208) + Reloading (1209).
    CaineFireLastRound,
    /// Ylva A (Tether Mine) charged release onto target after reaching YlvaCharged (1049).
    CastYlvaTetherRelease {
        rank: u8,
    },
    /// Glaive basic attack with Bloodsong (C) learned to build a Bloodsong stack (411).
    GlaiveBloodsongAttack,
    /// Leave Solo Rise base shop until opening visit lapses, then return as a living hero.
    EnterBaseShop,
    /// Leave Solo Rise base shop after a living return and wait past the 1.5s store grace.
    ExitBaseShop,
    /// Kill a Rise 5v5 Small Bear (328) jungle camp.
    KillSmallBear,
    /// Varya B (Arc Recursion) second dash recast after the first dash arms SecondDash (978).
    CastVaryaArcSecondDash {
        x: f32,
        z: f32,
    },
    /// Lance C (Combat Roll) empowered basic attack after rolling to arm CombatRoll (739).
    LanceCombatRollStrike,
    /// Alpha survives Rebooting (683) through completion to restore HP and apply Reboot CD (684).
    AlphaCompleteReboot,
    /// Reim C (Valkyrie) center detonation hitting and stunning an attacking enemy hero.
    CastReimValkyrieDetonate {
        x: f32,
        z: f32,
    },
    /// Ringo basic attack while Twirling Silver (B) is active.
    RingoTwirlingSilverAttack,
    /// Destroy a deployed enemy Scout Cam (`VisionTotem 392`) for its +5g bounty.
    DestroyEnemyScoutCam,
    /// Chill Celeste with a Frostguard basic attack, then cast Reim B (Chill Winds) to root.
    CastReimChillWindsRoot,
    /// Land the killing blow on an exposed enemy ARAL twin Vain Turret (301).
    DestroyVainTurret,
    /// The other twin has already fallen, leaving one crystal protection stack.
    DestroyLastVainTurret,
    /// Cast Lance B (Gythian Wall) to knock an attacking hero into an ARAL lane wall for a stun.
    CastLanceGythianWallStun {
        x: f32,
        z: f32,
    },
    /// Strike a Solo Rise Big Bear (327) while holding Stormguard Banner (513) to trigger its proc.
    StormguardHitBigBear,
    /// Land a First Blood hero kill after both allied heroes deal assist damage to the victim.
    KillHeroWithTwoAssists,
    KillHeroWithOneAssist,
    /// Outer turret targeting an enemy lane minion switches aggro when an enemy hero damages an ally.
    TurretAggroSwitchToHero,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ActorRole {
    Child,
    Subject,
    Ally,
    Ally2,
    Target,
    Target2,
    NextTarget,
    Any,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PacketConstraint {
    Respawn {
        bits: [u32; 3],
    },
    UntargetedActivation,
    ResourceReset {
        resource: u8,
    },
    CancelAbility {
        reference: u32,
        cancel_shared: u8,
        is_item: u8,
    },
    SubjectKill,
    Any,
    Impact {
        presentation: u16,
        amount: Option<f32>,
        flags: Option<[u8; 2]>,
    },
    Resource {
        resource: u8,
        sign: i8,
        exact_delta: Option<f32>,
    },
    Attribute {
        attr: u8,
        layer: u8,
        exact_delta: Option<f32>,
    },
    Buff {
        definition: u16,
    },
    Item {
        item_id: u32,
    },
    LevelDelta {
        delta: u32,
    },
    Visibility {
        state: u8,
    },
    Override {
        selector: u32,
        ability: u32,
    },
    AbilityGrant {
        slot: u32,
    },
    Cooldown {
        key: u32,
        value: f32,
        mode: u8,
    },
    Dash {
        speed: u32,
        destination: [u32; 3],
    },
    Coordinates {
        bits: [u32; 2],
    },
    TargetPlay {
        selector: u8,
    },
    PointPlay {
        xz_bits: Option<[u32; 2]>,
        selector: u8,
        y_bits: u32,
    },
    PointLaunch {
        operand: u16,
        y_bits: u32,
    },
    BuffDuration {
        seconds: f32,
    },
    BuffStack {
        count: u32,
    },
    Zone {
        radius: f32,
        flag: u8,
    },
    Bounce {
        height: f32,
        duration: f32,
        enabled: u32,
    },
    EntitySpawn {
        template: u32,
    },
    Projectile {
        operand: u16,
    },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedPacket {
    #[serde(deserialize_with = "opcode_name")]
    opcode: Opcode,
    actor: ActorRole,
    matcher: PacketConstraint,
    capture_instance: Option<u32>,
    delta_bits: Option<u32>,
    item_instance: Option<u32>,
    resource_flags: Option<[u8; 2]>,
    resource_mode: Option<u8>,
    duration_bits: Option<u16>,
    grant_stacks: Option<u16>,
    grant_words: Option<[u32; 4]>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForbiddenPacket {
    #[serde(deserialize_with = "opcode_name")]
    opcode: Opcode,
    /// Limits the rule to one buff definition.
    definition: Option<u16>,
}

fn opcode_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Opcode, D::Error> {
    let name = String::deserialize(deserializer)?;
    Opcode::from_name(&name).ok_or_else(|| D::Error::custom(format!("unknown opcode {name}")))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PacketDetail {
    Respawn {
        bits: [u32; 3],
    },
    UntargetedActivation,
    SubjectKill,
    CancelAbility {
        reference: u32,
        cancel_shared: u8,
        is_item: u8,
    },
    Opaque,
    Resource {
        resource: u8,
        value: f32,
    },
    Attribute {
        attr: u8,
        layer: u8,
        value: f32,
    },
    /// `None` when a cancel names an instance the owner never received.
    Buff {
        definition: Option<u16>,
    },
    Item {
        item_id: u32,
    },
    Level {
        delta: u32,
    },
    Visibility {
        state: u8,
    },
    Override {
        selector: u32,
        ability: u32,
    },
    AbilityGrant {
        slot: u32,
    },
    HealthImpact {
        flags: [u8; 2],
        amount: f32,
        presentation: u16,
    },
    Cooldown {
        key: u32,
        value: f32,
        mode: u8,
    },
    Dash {
        speed: u32,
        destination: [u32; 3],
    },
    Coordinates {
        bits: [u32; 2],
    },
    TargetPlay {
        selector: u8,
        target: u32,
    },
    PointPlay {
        xz_bits: [u32; 2],
        selector: u8,
        y_bits: u32,
    },
    PointLaunch {
        operand: u16,
        y_bits: u32,
    },
    BuffDuration {
        seconds: f32,
    },
    BuffStack {
        count: u32,
    },
    Zone {
        radius: f32,
        flag: u8,
    },
    Bounce {
        height: f32,
        duration: f32,
        enabled: u32,
    },
    EntitySpawn {
        template: u32,
    },
    Projectile {
        operand: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActualPacket {
    opcode: Opcode,
    actor: ActorRoleOnWire,
    detail: PacketDetail,
    buff_source: Option<u32>,
    impact_source: Option<u32>,
    item_instance: Option<u32>,
    resource_flags: Option<[u8; 2]>,
    resource_mode: Option<u8>,
    duration_bits: Option<u16>,
    grant_stacks: Option<u16>,
    grant_words: Option<[u32; 4]>,
    instance: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActorRoleOnWire {
    Child,
    Subject,
    Ally,
    Ally2,
    Target,
    Target2,
    NextTarget,
    /// A projectile, which the packet names instead of its owner.
    Other,
}

fn word(body: &[u8], offset: usize) -> Option<u32> {
    let bytes = body.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn half(body: &[u8], offset: usize) -> Option<u16> {
    let bytes = body.get(offset..offset + 2)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

impl PacketConstraint {
    fn accepts(self, detail: PacketDetail) -> bool {
        let close = |expected: Option<f32>, value: f32| {
            expected.is_none_or(|expected| (expected - value).abs() <= FLOAT_TOLERANCE)
        };
        match (self, detail) {
            (Self::Respawn { bits }, PacketDetail::Respawn { bits: actual }) => bits == actual,
            (Self::UntargetedActivation, PacketDetail::UntargetedActivation) => true,
            (Self::Any, _) => true,
            (
                Self::Dash { speed, destination },
                PacketDetail::Dash {
                    speed: actual,
                    destination: end,
                },
            ) => speed == actual && destination == end,
            (Self::Coordinates { bits }, PacketDetail::Coordinates { bits: actual }) => {
                bits == actual
            }
            (
                Self::ResourceReset { resource },
                PacketDetail::Resource {
                    resource: index,
                    value,
                },
            ) => resource == index && value.to_bits() == 0,
            (
                Self::CancelAbility {
                    reference,
                    cancel_shared,
                    is_item,
                },
                PacketDetail::CancelAbility {
                    reference: actual,
                    cancel_shared: shared,
                    is_item: item,
                },
            ) => (reference, cancel_shared, is_item) == (actual, shared, item),
            (Self::SubjectKill, PacketDetail::SubjectKill) => true,
            (
                Self::Impact {
                    presentation,
                    amount,
                    flags,
                },
                PacketDetail::HealthImpact {
                    flags: actual_flags,
                    presentation: actual,
                    amount: value,
                },
            ) => {
                presentation == actual
                    && flags.is_none_or(|bytes| bytes == actual_flags)
                    && amount.is_none_or(|v| v.to_bits() == value.to_bits())
            }
            (
                Self::TargetPlay { selector },
                PacketDetail::TargetPlay {
                    selector: actual, ..
                },
            ) => selector == actual,
            (
                Self::Resource {
                    resource,
                    sign,
                    exact_delta,
                },
                PacketDetail::Resource {
                    resource: index,
                    value,
                },
            ) => resource == index && f32::from(sign) * value > 0. && close(exact_delta, value),
            (
                Self::Attribute {
                    attr,
                    layer,
                    exact_delta,
                },
                PacketDetail::Attribute {
                    attr: index,
                    layer: slot,
                    value,
                },
            ) => (attr, layer) == (index, slot) && close(exact_delta, value),
            (Self::Buff { definition }, PacketDetail::Buff { definition: actual }) => {
                actual == Some(definition)
            }
            (Self::Item { item_id }, PacketDetail::Item { item_id: actual }) => item_id == actual,
            (Self::LevelDelta { delta }, PacketDetail::Level { delta: actual }) => delta == actual,
            (Self::Visibility { state }, PacketDetail::Visibility { state: actual }) => {
                state == actual
            }
            (
                Self::Override { selector, ability },
                PacketDetail::Override {
                    selector: key,
                    ability: replacement,
                },
            ) => (selector, ability) == (key, replacement),
            (Self::AbilityGrant { slot }, PacketDetail::AbilityGrant { slot: actual }) => {
                slot == actual
            }
            (
                Self::Cooldown { key, value, mode },
                PacketDetail::Cooldown {
                    key: actual_key,
                    value: actual_value,
                    mode: actual_mode,
                },
            ) => (key, mode) == (actual_key, actual_mode) && close(Some(value), actual_value),
            (
                Self::PointPlay {
                    selector,
                    y_bits,
                    xz_bits,
                },
                PacketDetail::PointPlay {
                    xz_bits: xz,
                    selector: actual,
                    y_bits: y,
                },
            ) => (selector, y_bits) == (actual, y) && xz_bits.is_none_or(|bits| bits == xz),
            (
                Self::PointLaunch { operand, y_bits },
                PacketDetail::PointLaunch {
                    operand: actual,
                    y_bits: y,
                },
            ) => (operand, y_bits) == (actual, y),
            (Self::BuffDuration { seconds }, PacketDetail::BuffDuration { seconds: actual }) => {
                seconds == actual
            }
            (Self::BuffStack { count }, PacketDetail::BuffStack { count: actual }) => {
                count == actual
            }
            (
                Self::Zone { radius, flag },
                PacketDetail::Zone {
                    radius: actual_radius,
                    flag: actual_flag,
                },
            ) => flag == actual_flag && close(Some(radius), actual_radius),
            (
                Self::Bounce {
                    height,
                    duration,
                    enabled,
                },
                PacketDetail::Bounce {
                    height: actual_height,
                    duration: actual_duration,
                    enabled: actual_enabled,
                },
            ) => {
                enabled == actual_enabled
                    && close(Some(height), actual_height)
                    && close(Some(duration), actual_duration)
            }
            (Self::EntitySpawn { template }, PacketDetail::EntitySpawn { template: actual }) => {
                template == actual
            }
            (Self::Projectile { operand }, PacketDetail::Projectile { operand: actual }) => {
                operand == actual
            }
            _ => false,
        }
    }
}

impl ExpectedPacket {
    fn accepts(self, packet: ActualPacket) -> bool {
        let actor = match self.actor {
            ActorRole::Any => true,
            ActorRole::Child => packet.actor == ActorRoleOnWire::Child,
            ActorRole::Subject => packet.actor == ActorRoleOnWire::Subject,
            ActorRole::Ally => packet.actor == ActorRoleOnWire::Ally,
            ActorRole::Ally2 => packet.actor == ActorRoleOnWire::Ally2,
            ActorRole::Target => packet.actor == ActorRoleOnWire::Target,
            ActorRole::Target2 => packet.actor == ActorRoleOnWire::Target2,
            ActorRole::NextTarget => packet.actor == ActorRoleOnWire::NextTarget,
        };
        actor
            && self.opcode == packet.opcode
            && self.matcher.accepts(packet.detail)
            && self
                .resource_flags
                .is_none_or(|flags| packet.resource_flags == Some(flags))
            && self
                .resource_mode
                .is_none_or(|mode| packet.resource_mode == Some(mode))
            && self.delta_bits.is_none_or(|bits| match packet.detail {
                PacketDetail::Resource { value, .. } | PacketDetail::Attribute { value, .. } => {
                    value.to_bits() == bits
                }
                _ => false,
            })
            && self
                .item_instance
                .is_none_or(|id| packet.item_instance == Some(id))
            && self
                .grant_words
                .is_none_or(|words| packet.grant_words == Some(words))
            && self
                .grant_stacks
                .is_none_or(|stacks| packet.grant_stacks == Some(stacks))
            && self
                .duration_bits
                .is_none_or(|bits| packet.duration_bits == Some(bits))
    }
}

impl ForbiddenPacket {
    fn matches(self, packet: ActualPacket) -> bool {
        self.opcode == packet.opcode
            && self.definition.is_none_or(|definition| {
                packet.detail
                    == PacketDetail::Buff {
                        definition: Some(definition),
                    }
            })
    }
}

/// Check the ordered chain and the forbidden packets, or describe both sides.
fn check(fixture: &MicroTraceFixture, actual: &[ActualPacket]) -> Result<(), String> {
    let mut instances = BTreeMap::new();
    let mut matched = vec![None; actual.len()];
    let mut next = 0;
    for (index, packet) in actual.iter().enumerate() {
        if fixture
            .expected_sequence
            .get(next)
            .is_some_and(|expected| expected.accepts(*packet))
        {
            if let Some(captured) = fixture.expected_sequence[next].capture_instance {
                let live = packet
                    .instance
                    .ok_or_else(|| format!("step {next} missing instance"))?;
                if instances
                    .iter()
                    .any(|(&key, &value)| (captured == key) != (live == value))
                {
                    return Err(format!(
                        "{} step {next} expected instance {captured} but got {live} with bindings {instances:?}",
                        fixture.id
                    ));
                }
                instances.insert(captured, live);
            }
            matched[index] = Some(next);
            next += 1;
        }
    }
    let forbidden: Vec<usize> = (0..actual.len())
        .filter(|&index| {
            fixture
                .forbidden_opcodes
                .iter()
                .any(|rule| rule.matches(actual[index]))
        })
        .collect();
    if next == fixture.expected_sequence.len() && forbidden.is_empty() {
        // Ordered subsequences alone would also accept a spurious third
        // cancellation. Compare multiplicities for each bound handle.
        for (captured, live) in instances {
            let expected_count = fixture
                .expected_sequence
                .iter()
                .filter(|p| p.opcode == Opcode::CancelBuff && p.capture_instance == Some(captured))
                .count();
            let actual_count = actual
                .iter()
                .filter(|p| p.opcode == Opcode::CancelBuff && p.instance == Some(live))
                .count();
            if expected_count != actual_count {
                return Err(format!(
                    "{} instance {captured} expected {expected_count} cancellations, got {actual_count}",
                    fixture.id
                ));
            }
        }
        return Ok(());
    }
    let mut diff = format!(
        "{} ({} rows {:?})\n",
        fixture.id, fixture.source_capture, fixture.source_lines
    );
    if let Some(missing) = fixture.expected_sequence.get(next) {
        writeln!(diff, "step {next} not found in causal order: {missing:?}").unwrap();
    }
    for &index in &forbidden {
        writeln!(
            diff,
            "forbidden packet at actual {index}: {:?}",
            actual[index]
        )
        .unwrap();
    }
    writeln!(diff, "expected | actual").unwrap();
    for (index, packet) in actual.iter().enumerate() {
        let left = matched[index].map_or(String::from("-"), |step| {
            format!("{step} {}", fixture.expected_sequence[step].opcode.as_str())
        });
        let mark = if forbidden.contains(&index) {
            " FORBIDDEN"
        } else {
            ""
        };
        writeln!(
            diff,
            "{left} | {index} {} {:?} {:?}{mark}",
            packet.opcode.as_str(),
            packet.actor,
            packet.detail
        )
        .unwrap();
        if let Some(item) = packet.item_instance {
            writeln!(diff, "    item instance {item}").unwrap();
        }
    }
    for (step, expected) in fixture.expected_sequence.iter().enumerate().skip(next) {
        writeln!(
            diff,
            "{step} {} {:?} | -",
            expected.opcode.as_str(),
            expected.matcher
        )
        .unwrap();
    }
    Err(diff)
}

/// A second client in the same room.
pub(super) struct Observer {
    seat: usize,
    rx: mpsc::Receiver<Delivery>,
    wire_instances: bool,
}

impl Observer {
    fn join(client: &Client, observer: usize) -> Self {
        Self::join_with_opening(client, observer).0
    }

    pub(super) fn join_with_opening(client: &Client, observer: usize) -> (Self, Vec<Message>) {
        let mut room = client.room.lock().unwrap();
        let (tx, rx) = mpsc::channel(DELIVERY_DEPTH);
        let player = room.players[observer];
        let (seat, channel, _, mut opening) =
            room.attach(player, tx, watch::channel(false).0).unwrap();
        assert_eq!((seat, channel), (observer, 0));
        let actor = wire_id(room.world.entities[observer].id).into();
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            opening.extend(room.receive(seat, channel, frame).unwrap());
        }
        room.seats[seat].world_actor_written = true;
        if room.world.tick == 0 && room.legacy_aral() {
            let opening = crate::modes::aral::opening(&mut room, seat, None);
            room.scene_views[seat].accept_guard_links(&opening);
        }
        room.world_connected(seat, channel);
        (
            Self {
                seat,
                rx,
                wire_instances: false,
            },
            opening,
        )
    }

    pub(super) fn join_wire(client: &Client, seat: usize) -> Self {
        Self {
            wire_instances: true,
            ..Self::join(client, seat)
        }
    }

    pub(super) fn drain(&mut self) -> Vec<Message> {
        let mut messages = Vec::new();
        while let Ok(delivery) = self.rx.try_recv() {
            // An internal slot can be cancelled and regranted in one batch.
            // Resolve references with the reservation made for this delivery.
            let batch = delivery.messages();
            if self.wire_instances
                && let Some(reservation) = delivery.reservation()
            {
                messages.extend(reservation.rewritten(batch).unwrap().into_owned());
            } else {
                messages.extend_from_slice(batch);
            }
        }
        messages
    }
}

struct Replay {
    child_template: Option<u32>,
    second_child_template: Option<u32>,
    client: Client,
    /// Present when someone other than the subject recorded the capture.
    observer: Option<Observer>,
    subject_seat: usize,
    subject: u32,
    ally: u32,
    ally2: u32,
    target: u32,
    target2: u32,
    next_target: Option<u32>,
    /// Subject hero's opening spawn position (base shop on Solo Rise).
    base_position: Position,
    /// Definition of every buff instance the viewer has been told about.
    definitions: BTreeMap<u32, u16>,
}

impl Replay {
    fn open(fixture: &MicroTraceFixture) -> Self {
        let subject = fixture.subject_hero.as_str();
        let subject_seat = fixture.pre_state.subject_seat.unwrap_or(SUBJECT_SEAT);
        // Each ARAL slot has its own respawn coordinates. Rotate the two
        // teams together for captures from the other side of the lane.
        let seated_respawn = matches!(fixture.mode, MicroMode::Aral)
            && matches!(fixture.action, MicroAction::AdvanceToRespawn)
            && fixture.pre_state.subject_seat.is_some();
        let seat = |index: usize| {
            if seated_respawn {
                (subject_seat + index) % 6
            } else {
                index
            }
        };
        let rise_bot = matches!(fixture.mode, MicroMode::Rise5v5Solo)
            && matches!(fixture.action, MicroAction::AttackFromRest)
            && subject_seat != SUBJECT_SEAT;
        let client = match fixture.mode {
            MicroMode::Aral => {
                let mut heroes = ["Ardan", "Gwen", "Ardan", "Alpha", "Lyra", "Malene"];
                heroes[subject_seat] = subject;
                for (&seat, hero) in [TEAMMATE_SEAT, TEAMMATE2_SEAT]
                    .iter()
                    .zip(&fixture.pre_state.lane_allies)
                {
                    heroes[seat] = hero;
                }
                if let Some(target) = &fixture.pre_state.target_hero {
                    heroes[TARGET_SEAT] = target;
                }
                if let Some(target) = &fixture.pre_state.target2_hero {
                    heroes[SECOND_TARGET_SEAT] = target;
                }
                let (rooms, room) = aral_room_with_heroes(ROOM_SEED, heroes);
                Client::from_room(KnownQueue::CasualAral, rooms, room)
            }
            MicroMode::Rise5v5Solo => {
                let contact = matches!(fixture.action, MicroAction::SoloContact { .. });
                let picks: Vec<&str> = if rise_bot {
                    let picks = vec!["Tony", "Ringo", "Inara", "Alpha", "Varya", "Skye"];
                    assert_eq!(picks[subject_seat], subject);
                    picks
                } else if contact {
                    vec![
                        subject,
                        "Tony",
                        "Skye",
                        "Alpha",
                        "Lance",
                        fixture.pre_state.target_hero.as_deref().unwrap(),
                    ]
                } else if let Some(ally) = fixture.pre_state.lane_allies.first() {
                    vec![subject, "Ringo", ally]
                } else if matches!(fixture.action, MicroAction::AdvanceToRespawn)
                    && subject_seat != SUBJECT_SEAT
                {
                    // Rise assigns a different pad to each of the five seats on a side.
                    let picks = vec![
                        "Tony", "Skye", "Gwen", "Alpha", "Lance", "Lyra", "Varya", "Idris",
                        "Inara", "Baron",
                    ];
                    assert_eq!(picks[subject_seat], subject);
                    picks
                } else if subject_seat == TEAMMATE_SEAT {
                    vec!["Tony", "Ringo", subject]
                } else {
                    vec![subject]
                };
                let (rooms, _, room, _, _) = confirm_solo_roster(
                    KnownQueue::SoloBots.as_str(),
                    Some(picks.as_slice()),
                    (contact || fixture.pre_state.very_easy)
                        .then_some(halcyon_data::BotDifficulty::VeryEasy),
                    None,
                );
                if rise_bot {
                    let mut r = room.lock().unwrap();
                    let actor = r.world.entities[subject_seat].id;
                    assert!(r.world.entities[subject_seat].bot);
                    assert!(!r.world.entities[SUBJECT_SEAT].bot);
                    assert_eq!(
                        r.world.entities[subject_seat].team == r.world.entities[0].team,
                        matches!(fixture.viewer, Viewer::Teammate)
                    );
                    r.world.defer_bot_auto_shop(actor, u64::MAX).unwrap();
                }
                Client::from_room(KnownQueue::SoloBots, rooms, room)
            }
        };
        let (subject, ally, ally2, target, target2) = {
            let room = client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = |seat: usize| entities[seat].team;
            let ally_seat = if seated_respawn {
                seat(TEAMMATE_SEAT)
            } else if subject_seat == TEAMMATE_SEAT {
                SUBJECT_SEAT
            } else {
                TEAMMATE_SEAT
            };
            let ally2_seat = if seated_respawn {
                seat(TEAMMATE2_SEAT)
            } else if subject_seat == TEAMMATE2_SEAT {
                SUBJECT_SEAT
            } else {
                TEAMMATE2_SEAT
            };
            if matches!(fixture.mode, MicroMode::Aral) {
                assert_eq!(team(ally_seat), team(subject_seat));
                assert_eq!(team(ally2_seat), team(subject_seat));
                assert_ne!(team(seat(TARGET_SEAT)), team(subject_seat));
                assert_eq!(team(seat(SECOND_TARGET_SEAT)), team(seat(TARGET_SEAT)));
                assert_eq!(team(seat(ENEMY_SEAT)), team(seat(TARGET_SEAT)));
            }
            let target_seat = if matches!(fixture.action, MicroAction::SoloContact { .. }) {
                ENEMY_SEAT
            } else if matches!(fixture.mode, MicroMode::Rise5v5Solo)
                && fixture.pre_state.target_hero.is_some()
            {
                let subject_team = team(subject_seat);
                (0..entities.len())
                    .find(|&i| entities[i].kind == Kind::Hero && entities[i].team != subject_team)
                    .expect("expected enemy hero in Solo Rise roster")
            } else {
                seat(TARGET_SEAT)
            };
            (
                entities[subject_seat].id,
                entities[ally_seat].id,
                entities[ally2_seat].id,
                entities[target_seat].id,
                entities[seat(SECOND_TARGET_SEAT)].id,
            )
        };
        let join = if fixture.wire_instances {
            Observer::join_wire
        } else {
            Observer::join
        };
        let observer = match fixture.viewer {
            Viewer::Teammate | Viewer::Enemy if rise_bot => None,
            Viewer::Subject if seated_respawn && subject_seat != SUBJECT_SEAT => {
                Some(join(&client, subject_seat))
            }
            Viewer::Subject => None,
            Viewer::Teammate if seated_respawn && seat(TEAMMATE_SEAT) == SUBJECT_SEAT => None,
            Viewer::Teammate => Some(join(&client, seat(TEAMMATE_SEAT))),
            Viewer::Enemy => Some(join(&client, ENEMY_SEAT)),
        };
        let base_position = {
            let room = client.room.lock().unwrap();
            room.world.entities.position(subject_seat)
        };
        Self {
            client,
            observer,
            child_template: fixture.pre_state.child_template,
            second_child_template: fixture.pre_state.second_child_template,
            subject_seat,
            subject,
            ally,
            ally2,
            target,
            target2,
            next_target: None,
            base_position,
            definitions: BTreeMap::new(),
        }
    }

    fn prepare(&mut self, fixture: &MicroTraceFixture) {
        let state = &fixture.pre_state;
        if matches!(fixture.action, MicroAction::SoloContact { .. }) {
            let mut room = self.client.room.lock().unwrap();
            for seat in 1..10 {
                room.world.entities[seat].bot = false;
            }
        }
        // Team sight is computed by the first tick. Item results are withheld
        // from every client until then.
        self.client.step(&[]);
        if let Some(slot) = state.talent_slot {
            let selection = match slot {
                0 => TalentSelection::Slot0,
                1 => TalentSelection::Slot1,
                2 => TalentSelection::Slot2,
                _ => panic!("unknown talent slot {slot}"),
            };
            let reply = {
                let mut room = self.client.room.lock().unwrap();
                room.unlock_all_talents = true;
                if let Some(level) = state.talent_level {
                    let hero = room.world.entities[self.subject_seat].type_id;
                    let seats = room.seats.len();
                    room.talent_levels.resize_with(seats, Default::default);
                    room.talent_levels[self.subject_seat].insert(hero, level);
                }
                room.receive(self.subject_seat, 0, selection.request())
                    .unwrap()
            };
            assert!(!reply.is_empty(), "room refused talent slot {slot}");
            self.client.step(&[]);
        }
        // Rebuild the victim's death streak before banking this life's last hits.
        // First contact survives death and determines the order of assist payments.
        for deaths in 1..=state.target_deaths {
            {
                let mut room = self.client.room.lock().unwrap();
                let e = &mut room.world.entities;
                e.set_position(TARGET_SEAT, Position { x: 0., y: 3. });
                e.set_position(TEAMMATE_SEAT, Position { x: 1., y: 3. });
                e.set_hp(TARGET_SEAT, 1.);
            }
            self.client
                .step(&[(self.ally, Command::Attack(self.target))]);
            for _ in 0..ATTACK_LIMIT_TICKS {
                if self.target_hp() <= 0. {
                    break;
                }
                self.client.step(&[]);
            }
            {
                let room = self.client.room.lock().unwrap();
                let score = room.world.player_score(self.target).unwrap();
                assert_eq!(score.defeat.unwrap().killer, self.ally);
                assert_eq!(score.combat_counters.death_streak, u32::from(deaths));
            }
            for _ in 0..RESPAWN_LIMIT_TICKS {
                self.client.step(&[]);
                if self.target_hp() > 0. {
                    break;
                }
            }
            assert!(self.target_hp() > 0.);
        }
        if state.target_last_hits > 0 {
            self.place_target(Position { x: 5., y: 4. });
        }
        for _ in 0..state.target_last_hits {
            self.victim_last_hit();
        }
        if state.prior_double_kill || state.subject_died {
            let casualty = if state.subject_died {
                SUBJECT_SEAT
            } else {
                TEAMMATE2_SEAT
            };
            self.spend_first_blood(casualty, state.prior_double_kill);
            for _ in 0..RESPAWN_LIMIT_TICKS {
                if self.client.room.lock().unwrap().world.entities.hp(casualty) > 0. {
                    break;
                }
                self.client.step(&[]);
            }
        }
        if state.first_blood_taken {
            let casualty = match state.prior_victim {
                Some(PriorVictim::Subject) => SUBJECT_SEAT,
                _ => TEAMMATE_SEAT,
            };
            self.spend_first_blood(casualty, state.prior_victim.is_some());
            if matches!(
                fixture.action,
                MicroAction::KillHeroWithTwoAssists | MicroAction::KillHeroWithOneAssist
            ) {
                // The first casualty participates in the captured takedown.
                for _ in 0..RESPAWN_LIMIT_TICKS {
                    let alive = self.client.room.lock().unwrap().world.entities.hp(casualty) > 0.;
                    if alive {
                        break;
                    }
                    self.client.step(&[]);
                }
            }
        }
        let purchase_level = state
            .infusion_before_upgrade
            .map(|(level, _)| level)
            .or(state.infusion_level)
            .unwrap_or(fixture.level);
        if purchase_level > 1 {
            let mut room = self.client.room.lock().unwrap();
            // ARAL heroes do not start at level one.
            let start = room.world.entities.level(self.subject_seat);
            if purchase_level > start {
                room.world
                    .practice_add_levels(self.subject, purchase_level - start)
                    .unwrap();
            }
            assert_eq!(room.world.entities.level(self.subject_seat), purchase_level);
        }
        if matches!(fixture.action, MicroAction::FishFoodInterrupt { .. }) {
            // The room drops movement requests during the opening countdown.
            let mut room = self.client.room.lock().unwrap();
            room.world.tick = room.world.tick.max(halcyon_sim::ARAL_PREP_TICKS);
        }
        if let Some(level) = state.target_level {
            let mut room = self.client.room.lock().unwrap();
            let start = room.world.entities.level(TARGET_SEAT);
            if level > start {
                room.world
                    .practice_add_levels(self.target, level - start)
                    .unwrap();
            }
            assert_eq!(room.world.entities.level(TARGET_SEAT), level);
        }
        for (seat, actor, items) in [
            (TARGET_SEAT, self.target, &state.target_items),
            (SECOND_TARGET_SEAT, self.target2, &state.target2_items),
        ] {
            for &item in items {
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_gold(seat, u32::MAX / 2);
                self.client
                    .step(&[(actor, Command::Buy(BasicItem::from_template(item).unwrap()))]);
            }
        }
        if let Some(instance) = state.target_consumed_infusion {
            let shared = self.client.room.clone();
            let held = || {
                let room = shared.lock().unwrap();
                room.world.entities[TARGET_SEAT]
                    .inventory
                    .iter()
                    .find(|held| held.instance == instance)
                    .map(|held| held.kind)
            };
            assert_eq!(held(), Some(BasicItem::CrystalInfusion));
            self.client.step(&[(
                self.target,
                Command::ActivateItem {
                    instance,
                    target: halcyon_sim::ItemTarget::SelfCast,
                },
            )]);
            assert_eq!(held(), None);
        }
        for &item in &state.items {
            self.grant_gold(u32::MAX / 2);
            if self.subject_seat == SUBJECT_SEAT
                && matches!(
                    fixture.action,
                    MicroAction::BuyItem { .. }
                        | MicroAction::BuyPair { .. }
                        | MicroAction::BuyThree { .. }
                        | MicroAction::SellItem { .. }
                )
            {
                self.buy(item);
                if state.spent_foot && item == 517 {
                    self.spend_minions_foot();
                }
            } else {
                self.command(Command::Buy(BasicItem::from_template(item).unwrap()));
            }
        }
        if let MicroAction::SoloContact { learn_target_a } = fixture.action {
            if learn_target_a {
                self.client
                    .step(&[(self.target, Command::Learn(AbilitySlot::A))]);
            }
            // Let the Very Easy grant settle before placing the duel.
            for _ in 0..5 * TICK_HZ / 4 {
                self.client.step(&[]);
            }
            self.client
                .room
                .lock()
                .unwrap()
                .world
                .practice_add_levels(self.target, fixture.level - 1)
                .unwrap();
        }
        if let Some(instance) = state.consumed_infusion {
            assert_eq!(
                self.held_instance(BasicItem::CrystalInfusion.template()),
                instance
            );
            self.activate_instance(instance);
            let room = self.client.room.lock().unwrap();
            assert!(
                !room.world.entities[self.subject_seat]
                    .inventory
                    .iter()
                    .any(|item| item.instance == instance)
            );
        }
        if let Some(level) = state.infusion_level {
            // ARAL keeps the infusion's activation level across a level-up.
            assert!(state.consumed_infusion.is_some() && level < fixture.level);
            let mut room = self.client.room.lock().unwrap();
            assert_eq!(room.world.entities.level(self.subject_seat), level);
            room.world
                .practice_add_levels(self.subject, fixture.level - level)
                .unwrap();
            assert_eq!(room.world.entities.level(self.subject_seat), fixture.level);
        }
        if let Some((level, instance)) = state.infusion_before_upgrade {
            assert_eq!(
                self.held_instance(BasicItem::CrystalInfusion.template()),
                instance
            );
            self.activate_instance(instance);
            let mut room = self.client.room.lock().unwrap();
            assert_eq!(room.world.idris_unlocked_paths(self.subject), (false, true));
            room.world
                .practice_add_levels(self.subject, fixture.level - level)
                .unwrap();
            assert_eq!(room.world.entities.level(self.subject_seat), fixture.level);
        }
        if let Some(items) = &state.purchases_after_infusion {
            assert!(state.infusion_before_upgrade.is_some());
            for &item in items {
                self.grant_gold(u32::MAX / 2);
                self.buy(item);
            }
        }
        for &definition in &state.active_buffs {
            if definition == MORTAL_WOUNDS_BUFF {
                // Reproduce the witnessed recovery penalty with two Shiv hits.
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_gold(TARGET_SEAT, 5000);
                self.client
                    .step(&[(self.target, Command::Buy(BasicItem::PoisonedShiv))]);
                continue;
            }
            assert_eq!(
                definition, HEALING_FLASK_BUFF,
                "no setup action grants this buff"
            );
            self.command(Command::ActivateHealingFlask {
                instance: STARTER_FLASK_INSTANCE,
            });
        }
        if let Some(ranks) = state.prior_ranks {
            for (slot, rank) in (0..3).zip(ranks) {
                for _ in 0..rank {
                    self.command(Command::Learn(ability_slot(slot)));
                }
            }
            assert_eq!(
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .ability_ranks(self.subject_seat),
                ranks
            );
        }
        let learned = match fixture.action {
            MicroAction::FishFoodInterrupt { .. } => Some((0, 2)),
            MicroAction::RedMist { rank, .. } => Some((2, rank)),
            MicroAction::Skedaddle => Some((1, 1)),
            MicroAction::SkyeVolleyThenStrike { .. } => {
                self.command(Command::Learn(AbilitySlot::C));
                Some((1, 2))
            }
            MicroAction::ActivateThenCast { slot, .. }
            | MicroAction::CastAllyAbility { slot }
            | MicroAction::CastStunOnAttackingTarget { slot, .. } => Some((slot, 1)),
            MicroAction::CastTargetAbility { slot, rank }
            | MicroAction::CastSelfAbility { slot, rank }
            | MicroAction::CastPointAbility { slot, rank, .. } => Some((slot, rank.unwrap_or(1))),
            MicroAction::CastIdrisShimmerOnAllyAndLeap { .. }
            | MicroAction::CastGlaiveBloodsongWithStack
            | MicroAction::CastInaraSpiritWalkDash { .. }
            | MicroAction::GlaiveBloodsongAttack
            | MicroAction::LanceCombatRollStrike
            | MicroAction::CastReimValkyrieDetonate { .. } => Some((2, 1)),
            MicroAction::AmaelReturnAfterPunch { .. }
            | MicroAction::ReimFortifyAndTakeHit { .. }
            | MicroAction::CastReimChillWindsRoot
            | MicroAction::CastLanceGythianWallStun { .. }
            | MicroAction::CastVaryaArcDash { .. }
            | MicroAction::CastVaryaArcSecondDash { .. }
            | MicroAction::RingoTwirlingSilverAttack => Some((1, 1)),
            MicroAction::CastLyraSigilOnAllies { .. }
            | MicroAction::CastLyraSigilDetonate { .. }
            | MicroAction::TonyJawbreakerPunch
            | MicroAction::TonyJawbreakerPunch3
            | MicroAction::TonyFinishCrystalTreant
            | MicroAction::BaronMortarThenAttack { .. }
            | MicroAction::CastCaineQuickDraw { .. }
            | MicroAction::CastVaryaQuickSpear { .. }
            | MicroAction::CastGlaiveAfterburnPunt => Some((0, 1)),
            MicroAction::CastYlvaShatteredFang => Some((1, 2)),
            MicroAction::YlvaTetherThenFang { .. } => {
                self.command(Command::Learn(AbilitySlot::A));
                Some((1, 3))
            }
            MicroAction::CastAmaelSuperPunchRelease { rank, .. }
            | MicroAction::CastYlvaTetherRelease { rank } => Some((0, rank)),
            MicroAction::EarlyArcRecursion { .. } => {
                for _ in 0..3 {
                    self.command(Command::Learn(AbilitySlot::A));
                }
                Some((1, 2))
            }
            MicroAction::SprintQuickDraw { .. } => Some((0, 3)),
            MicroAction::CastCaineLockAndLoad { .. } => Some((2, 1)),
            _ => None,
        };
        if let Some((slot, ranks)) = learned {
            for _ in 0..ranks {
                self.command(Command::Learn(ability_slot(slot)));
            }
        }
        if matches!(fixture.action, MicroAction::AmaelReturnAfterPunch { .. }) {
            // 8033dd36 #4004..4259: Super Punch earns the first meter
            // credit. Lawn Mower then fills it on the forward dash.
            self.command(Command::Learn(AbilitySlot::A));
            self.client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .set_position(self.subject_seat, Position { x: 0., y: 4. });
            self.place_target(Position { x: 4.97, y: 4. });
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            });
            for _ in 0..35 {
                self.client.step(&[]);
            }
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 5., y: 4. }),
            });
            for _ in 0..25 {
                self.client.step(&[]);
            }
            assert_eq!(
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .amael_empower_meter(self.subject),
                1
            );
        }
        if matches!(
            fixture.action,
            MicroAction::CastAmaelSuperPunchRelease {
                empowered: true,
                ..
            }
        ) {
            // Two prior hero contacts bank Power Ready. Keep the third release
            // separate so its launch-time stun owns the entire interrupt sweep.
            for meter in 1..=halcyon_data::ability_profiles::AMAEL_PUMP_HITS {
                {
                    let mut room = self.client.room.lock().unwrap();
                    let e = &mut room.world.entities;
                    e.set_position(self.subject_seat, Position { x: 0., y: 4. });
                    e.set_position(TARGET_SEAT, Position { x: 4., y: 4. });
                }
                self.command(Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                });
                for _ in 0..35 {
                    self.client.step(&[]);
                }
                self.command(Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 5., y: 4. }),
                });
                for _ in 0..25 {
                    self.client.step(&[]);
                }
                let mut room = self.client.room.lock().unwrap();
                assert_eq!(room.world.amael_empower_meter(self.subject), meter);
                room.world.practice_reset_cooldowns(self.subject).unwrap();
            }
        }
        if matches!(fixture.action, MicroAction::BaronMortarThenAttack { .. }) {
            // The recorded mortar leaves the alternate tube. Fire once at
            // the fountain to advance the launcher's alternating state.
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(self.subject_position()),
            });
            for _ in 0..2 * TICK_HZ {
                self.client.step(&[]);
            }
        }
        if let Some(gold) = state.gold {
            self.grant_gold(gold.trunc() as u32);
            self.grant_quarter_coins((gold.fract() * 4.) as u8);
        }
        if state.target_respawned {
            let events = self
                .client
                .room
                .lock()
                .unwrap()
                .world
                .apply_true_damage(self.target, f32::MAX);
            self.publish(events);
            for _ in 0..RESPAWN_LIMIT_TICKS {
                self.client.step(&[]);
                if self.target_hp() > 0. {
                    // All seven 253 pulses precede the first contact.
                    for _ in 0..2 * TICK_HZ {
                        self.client.step(&[]);
                    }
                    break;
                }
            }
            assert!(
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .aral_respawn_speed_remaining_ticks(self.target)
                    > 0
            );
        }
        if state.target_shroud_spent {
            self.trigger_shroud();
        }
        let subject_seat = self.subject_seat;
        if let Some(raw) = state.world_template {
            let template = EntityTemplate::from_raw(raw).unwrap();
            use EntityTemplate::*;
            match template {
                LeadMinion | TankMinion | RangedMinion | MinionMelee5v5 | MinionRange5v5
                | MinionSiege5v5 => self.await_enemy_wave(Some(template)),
                BigBear | CrystalTreant => self.await_neutral_template(template),
                _ => {
                    let room = self.client.room.lock().unwrap();
                    let entities = &room.world.entities;
                    self.target = entities
                        .iter()
                        .find(|e| {
                            e.type_id == raw
                                && e.team != entities[self.subject_seat].team
                                && matches!(e.kind, Kind::Tower | Kind::Crystal)
                        })
                        .unwrap()
                        .id;
                }
            }
        }
        let target_seat = self.target_index();
        if matches!(
            fixture.action,
            MicroAction::ActivateItem {
                item_id: CRUCIBLE_ITEM_TEMPLATE,
                ..
            }
        ) {
            let mut room = self.client.room.lock().unwrap();
            let ally_level = room.world.entities.level(TEAMMATE_SEAT);
            room.world
                .practice_add_levels(self.ally, fixture.level - ally_level)
                .unwrap();
        }
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            if let Some(xp) = state.xp {
                entities.set_xp(subject_seat, xp);
            }
            if let Some(hp) = state.hp {
                entities.set_hp(subject_seat, hp);
            }
            if let Some(energy) = state.energy {
                entities.set_energy(subject_seat, energy);
            }
            if let Some(hp) = state.target_hp
                && state.target_hero.is_some()
            {
                entities.set_hp(target_seat, hp);
            }
            if let Some(hp) = state.target2_hp {
                entities.set_hp(SECOND_TARGET_SEAT, hp);
            }
            for (seat, point) in [
                (subject_seat, state.position),
                (target_seat, state.target_position),
                (SECOND_TARGET_SEAT, state.target2_position),
            ] {
                if let Some([x, y]) = point {
                    entities.set_position(seat, Position { x, y });
                }
            }
            if matches!(
                fixture.action,
                MicroAction::ActivateItem {
                    item_id: WAR_TREADS_ITEM_TEMPLATE | CRUCIBLE_ITEM_TEMPLATE,
                    ..
                } | MicroAction::CastIdrisShimmerOnAllyAndLeap { .. }
            ) {
                let origin = entities.position(subject_seat);
                entities.set_position(
                    TEAMMATE_SEAT,
                    Position {
                        x: origin.x + 2.,
                        y: origin.y,
                    },
                );
            }
            if matches!(fixture.action, MicroAction::FishFoodInterrupt { .. }) {
                entities.set_position(
                    TEAMMATE_SEAT,
                    Position {
                        x: 6.3878684,
                        y: 2.050536,
                    },
                );
            }
            if matches!(fixture.action, MicroAction::CastAllyAbility { .. }) {
                let origin = entities.position(subject_seat);
                entities.set_position(
                    TEAMMATE_SEAT,
                    Position {
                        x: origin.x + 4.,
                        y: origin.y,
                    },
                );
            }
            if let MicroAction::CastLyraSigilOnAllies { x, z } = fixture.action {
                let origin = entities.position(subject_seat);
                for (seat, dy) in [(TEAMMATE_SEAT, -0.5), (TEAMMATE2_SEAT, 0.5)] {
                    entities.set_position(
                        seat,
                        Position {
                            x: origin.x + x,
                            y: origin.y + z + dy,
                        },
                    );
                    entities.set_hp(seat, 500.);
                }
            }
            if let MicroAction::CastLyraSigilDetonate { x, z } = fixture.action {
                let origin = entities.position(subject_seat);
                entities.set_position(
                    TEAMMATE_SEAT,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z - 0.5,
                    },
                );
                entities.set_hp(TEAMMATE_SEAT, 500.);
            }
            if matches!(fixture.viewer, Viewer::Enemy)
                && matches!(fixture.mode, MicroMode::Aral)
                && !matches!(
                    fixture.action,
                    MicroAction::ActivateItem {
                        item_id: FOUNTAIN_ITEM_TEMPLATE,
                        ..
                    } | MicroAction::ChargersThenFountain { .. }
                        | MicroAction::CastStunOnAttackingTarget { .. }
                        | MicroAction::KillLaneMinion
                        | MicroAction::KillTankMinion
                        | MicroAction::TripleTapWave
                        | MicroAction::ChainWave
                        | MicroAction::KillLeadMinion
                        | MicroAction::KillRangedMinion
                        | MicroAction::KillSiegeMinion
                        | MicroAction::BasicAttack
                        | MicroAction::AttackFromRest
                )
            {
                let origin = entities.position(subject_seat);
                entities.set_position(
                    ENEMY_SEAT,
                    Position {
                        x: origin.x + 3.,
                        y: origin.y + 3.,
                    },
                );
            }
            if matches!(
                fixture.action,
                MicroAction::ActivateItem {
                    item_id: FOUNTAIN_ITEM_TEMPLATE,
                    ..
                } | MicroAction::ChargersThenFountain { .. }
            ) {
                let origin = entities.position(SUBJECT_SEAT);
                for (seat, dx, dy) in [(TEAMMATE_SEAT, 2., 0.), (TEAMMATE2_SEAT, 0., 2.)] {
                    entities.set_position(
                        seat,
                        Position {
                            x: origin.x + dx,
                            y: origin.y + dy,
                        },
                    );
                    entities.set_hp(seat, 500.);
                }
                // Place the enemy observer within sight so it witnesses Fountain and orbs.
                entities.set_position(
                    ENEMY_SEAT,
                    Position {
                        x: origin.x - 4.,
                        y: origin.y,
                    },
                );
            }
            if matches!(
                fixture.action,
                MicroAction::CastStunOnAttackingTarget { .. }
            ) {
                let target_pos = entities.position(TARGET_SEAT);
                entities.set_position(
                    ENEMY_SEAT,
                    Position {
                        x: target_pos.x + 2.,
                        y: target_pos.y,
                    },
                );
            }
        }
        if matches!(
            fixture.action,
            MicroAction::CastCaineQuickDraw { .. }
                | MicroAction::CastCaineLockAndLoad { .. }
                | MicroAction::SprintQuickDraw { .. }
                | MicroAction::CaineFireLastRound
        ) {
            self.command(Command::Learn(AbilitySlot::B));
            // Wait for Caine's opening ARAL reload (2.0 s) so Quick Draw starts at 12 rounds.
            for _ in 0..50 {
                let loaded = {
                    let room = self.client.room.lock().unwrap();
                    room.world
                        .caine_magazine(self.subject)
                        .is_some_and(|clip| clip.remaining >= 12)
                };
                if loaded {
                    break;
                }
                self.client.step(&[]);
            }
            let loaded = {
                let room = self.client.room.lock().unwrap();
                room.world
                    .caine_magazine(self.subject)
                    .is_some_and(|clip| clip.remaining >= 12)
            };
            assert!(
                loaded,
                "Caine Double Bullets magazine never finished loading"
            );
            if matches!(fixture.action, MicroAction::CaineFireLastRound) {
                // Spend 11 rounds cleanly so the next shot drops the magazine to 0.
                let target = self.target;
                let target_seat = self.target_index();
                for _ in 0..200 {
                    let remaining = {
                        let mut room = self.client.room.lock().unwrap();
                        room.world.entities.set_hp(target_seat, 10_000.);
                        room.world
                            .caine_magazine(self.subject)
                            .map_or(0, |clip| clip.remaining)
                    };
                    if remaining <= 1 {
                        break;
                    }
                    self.command(Command::Attack(target));
                }
                let origin = self.subject_position();
                self.command(Command::MoveTo(origin));
                for _ in 0..10 {
                    self.client.step(&[]);
                }
                let remaining = {
                    let room = self.client.room.lock().unwrap();
                    room.world
                        .caine_magazine(self.subject)
                        .map_or(0, |clip| clip.remaining)
                };
                assert_eq!(remaining, 1, "Caine must enter the slice with 1 round left");
            }
        }
        if matches!(fixture.action, MicroAction::TonyJawbreakerPunch) {
            // Activate Jawbreaker in prepare so the punch slice starts with
            // stage-1 buff (860) already recorded in `self.definitions`.
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            });
            self.client.step(&[]);
        }
        if matches!(fixture.action, MicroAction::TonyFinishCrystalTreant) {
            self.await_neutral_template(EntityTemplate::CrystalTreant);
            let target = self.target_index();
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let pos = entities.position(target);
            entities.set_position(
                self.subject_seat,
                Position {
                    x: pos.x + 1.,
                    ..pos
                },
            );
            entities.set_hp(self.subject_seat, 500.);
        }
        if matches!(
            fixture.action,
            MicroAction::TonyJawbreakerPunch3 | MicroAction::TonyFinishCrystalTreant
        ) {
            // Activate Jawbreaker and land punches 1 and 2 so stage 3 (862) is active.
            let target = self.target;
            let target_seat = self.target_index();
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            });
            self.client.step(&[]);
            for _ in 0..80 {
                let stage3 = {
                    let mut room = self.client.room.lock().unwrap();
                    room.world.entities.set_hp(target_seat, 10_000.);
                    room.world
                        .active_actor_buffs(self.subject)
                        .iter()
                        .any(|b| b.kind == halcyon_sim::SimBuffKind::TonyAChargedAttack3)
                };
                if stage3 {
                    break;
                }
                self.command(Command::Attack(target));
            }
            let origin = self.subject_position();
            self.command(Command::MoveTo(origin));
            for _ in 0..15 {
                self.client.step(&[]);
            }
            let stage3 = {
                let room = self.client.room.lock().unwrap();
                room.world
                    .active_actor_buffs(self.subject)
                    .iter()
                    .any(|b| b.kind == halcyon_sim::SimBuffKind::TonyAChargedAttack3)
            };
            assert!(
                stage3,
                "Tony never reached Jawbreaker stage 3 (862) during prepare"
            );
            if matches!(fixture.action, MicroAction::TonyFinishCrystalTreant) {
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_hp(target_seat, 1.);
            }
        }
        if matches!(
            fixture.action,
            MicroAction::CastYlvaTetherRelease { .. } | MicroAction::YlvaTetherThenFang { .. }
        ) {
            // Start charging Tether Mine and wait until YlvaCharged (1049) is active.
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            });
            for _ in 0..40 {
                let charged = {
                    let room = self.client.room.lock().unwrap();
                    room.world
                        .active_actor_buffs(self.subject)
                        .iter()
                        .any(|b| b.kind == halcyon_sim::SimBuffKind::YlvaCharged)
                };
                if charged {
                    break;
                }
                self.client.step(&[]);
            }
            let charged = {
                let room = self.client.room.lock().unwrap();
                room.world
                    .active_actor_buffs(self.subject)
                    .iter()
                    .any(|b| b.kind == halcyon_sim::SimBuffKind::YlvaCharged)
            };
            assert!(
                charged,
                "Ylva never reached YlvaCharged (1049) during prepare"
            );
        }
        if matches!(fixture.action, MicroAction::CastGlaiveBloodsongWithStack) {
            // Build exactly one Bloodsong stack via a single basic attack, then stop attacking.
            self.command(Command::Attack(self.target));
            self.step_until_hurt();
            let pos = self.subject_position();
            self.command(Command::MoveTo(pos));
            for _ in 0..5 {
                self.client.step(&[]);
            }
        }
        if matches!(fixture.action, MicroAction::CastVaryaArcDash { .. }) {
            // Recompute enemy sight first so the observer witnesses MoveAvailable (977) on start.
            self.client.step(&[]);
            // Start Arc Recursion and wait past the 1.1 s charge so DoubleDash (974) is active.
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..24 {
                self.client.step(&[]);
            }
        }
        if matches!(
            fixture.action,
            MicroAction::CastAmaelSuperPunchRelease { .. }
        ) {
            // Start Super Punch charge and wait until AmaelACharged (1365) is granted.
            self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            });
            for _ in 0..35 {
                self.client.step(&[]);
            }
        }
        if matches!(fixture.action, MicroAction::CastInaraSpiritWalkDash { .. }) {
            // Activate Spirit Walk so Rally (1165) is active before the dash recast.
            self.command(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            });
            for _ in 0..2 {
                self.client.step(&[]);
            }
        }
        if state.quick_spear || matches!(fixture.action, MicroAction::CastVaryaQuickSpear { .. }) {
            self.command(Command::Learn(AbilitySlot::B));
            // Recompute enemy sight first so the observer witnesses QuickSpearAvailable (968).
            self.client.step(&[]);
            let origin = self.subject_position();
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..24 {
                self.client.step(&[]);
            }
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position {
                    x: origin.x + 1.,
                    y: origin.y,
                }),
            });
            for _ in 0..5 {
                self.client.step(&[]);
            }
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(SUBJECT_SEAT, origin);
            room.world.entities.set_energy(SUBJECT_SEAT, 1000.);
        }
        if let MicroAction::CastLyraSigilDetonate { x, z } = fixture.action {
            // Recompute enemy sight so the observer records Lyra's recast buff (716).
            self.client.step(&[]);
            let origin = self.subject_position();
            let point = Position {
                x: origin.x + x,
                y: origin.y + z,
            };
            self.request_point_cast(AbilitySlot::A, point);
            for _ in 0..10 {
                self.client.step(&[]);
            }
        }
        if matches!(fixture.action, MicroAction::CastGlaiveAfterburnPunt) {
            self.command(Command::Learn(AbilitySlot::C));
            let origin = self.subject_position();
            let target_pos = {
                let room = self.client.room.lock().unwrap();
                room.world.entities.position(TARGET_SEAT)
            };
            // Dash away from the target so Afterburn arms 408 without building a Bloodsong stack first.
            self.request_point_cast(
                AbilitySlot::A,
                Position {
                    x: origin.x - 4.,
                    y: origin.y,
                },
            );
            for _ in 0..15 {
                self.client.step(&[]);
            }
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(SUBJECT_SEAT, origin);
            room.world.entities.set_position(TARGET_SEAT, target_pos);
        }
        if matches!(fixture.action, MicroAction::RingoDoubleDownAttack) {
            // Recompute sight so the enemy observer witnesses Double Down (379) on the setup kill.
            self.client.step(&[]);
            let origin = self.subject_position();
            let victim = self.target2;
            let home = {
                let mut room = self.client.room.lock().unwrap();
                let entities = &mut room.world.entities;
                let home = entities.position(SECOND_TARGET_SEAT);
                entities.set_position(
                    SECOND_TARGET_SEAT,
                    Position {
                        x: origin.x,
                        y: origin.y + 3.,
                    },
                );
                entities.set_hp(SECOND_TARGET_SEAT, 1.);
                home
            };
            self.command(Command::Attack(victim));
            for _ in 0..ATTACK_LIMIT_TICKS {
                self.client.step(&[]);
                let dead = {
                    let room = self.client.room.lock().unwrap();
                    room.world.entities.hp(SECOND_TARGET_SEAT) <= 0.
                };
                if dead {
                    break;
                }
            }
            {
                let mut room = self.client.room.lock().unwrap();
                room.world.entities.set_position(SECOND_TARGET_SEAT, home);
            }
            self.command(Command::MoveTo(origin));
            self.command(Command::Learn(AbilitySlot::B));
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..2 {
                self.client.step(&[]);
            }
        }
        if matches!(fixture.action, MicroAction::CastVaryaArcSecondDash { .. }) {
            // Recompute enemy sight first so the observer witnesses 977/974/978.
            self.client.step(&[]);
            let origin = self.subject_position();
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..24 {
                self.client.step(&[]);
            }
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position {
                    x: origin.x + 1.,
                    y: origin.y,
                }),
            });
            for _ in 0..5 {
                self.client.step(&[]);
            }
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(SUBJECT_SEAT, origin);
        }
        if matches!(fixture.action, MicroAction::LanceCombatRollStrike) {
            self.client.step(&[]);
            let origin = self.subject_position();
            self.command(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position {
                    x: origin.x - 1.,
                    y: origin.y,
                }),
            });
            for _ in 0..14 {
                self.client.step(&[]);
            }
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(SUBJECT_SEAT, origin);
        }
        if matches!(fixture.action, MicroAction::AlphaCompleteReboot) {
            self.command(Command::Learn(AbilitySlot::A));
            self.command(Command::Learn(AbilitySlot::B));
            self.command(Command::Learn(AbilitySlot::C));
            self.kill(100_000.0);
        }
        if matches!(fixture.action, MicroAction::RingoTwirlingSilverAttack) {
            self.client.step(&[]);
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..2 {
                self.client.step(&[]);
            }
        }
        if matches!(
            fixture.action,
            MicroAction::EnterBaseShop | MicroAction::ExitBaseShop
        ) {
            // Leave base and let the opening shop visit lapse cleanly (>1.5s).
            {
                let mut room = self.client.room.lock().unwrap();
                room.world
                    .entities
                    .set_position(SUBJECT_SEAT, Position { x: 0., y: 0. });
            }
            for _ in 0..45 {
                self.client.step(&[]);
            }
            if matches!(fixture.action, MicroAction::ExitBaseShop) {
                // Re-enter base as a living hero so 173 is recorded before exit.
                let base = self.base_position;
                {
                    let mut room = self.client.room.lock().unwrap();
                    room.world.entities.set_position(SUBJECT_SEAT, base);
                }
                for _ in 0..2 {
                    self.client.step(&[]);
                }
            }
        }
        if matches!(fixture.action, MicroAction::KillSmallBear) {
            self.await_neutral_template(EntityTemplate::SmallBear);
        }
        // #9537 regenerates before #9542 pays. Align the walking
        // approach and cast windup with the next full-second pulse.
        if state.energy_pulse_before_cast {
            let mut room = self.client.room.lock().unwrap();
            let max = room.world.entities.max_energy(self.subject_seat);
            room.world.entities.set_energy(self.subject_seat, max - 1.);
            drop(room);
            let tick = self.client.room.lock().unwrap().world.tick;
            const GOOP_WINDUP_TICKS: u64 = 3;
            // One move command and the enemy viewer's sight update.
            let walk = 2;
            for _ in 0..(TICK_HZ - (tick + walk + GOOP_WINDUP_TICKS) % TICK_HZ) % TICK_HZ {
                self.client.step(&[]);
            }
        }
        // Wait at the cast origin until the wave exists. Starting the walk
        // during the spawn delay would carry the caster into the enemy tower.
        if let Some(pair) = state.lane_pair
            && state.walk_before_cast
        {
            // A second minion may spawn much later than the first. Wait for
            // both before ordering movement, then restore geometry at cast.
            self.place_lane_pair(pair);
        }
        // Only a walking hero is stopped by a cast.
        if fixture
            .expected_sequence
            .iter()
            .any(|packet| packet.opcode == Opcode::StopActor)
            && !matches!(fixture.action, MicroAction::AttackFromRest)
        {
            let from = self.subject_position();
            self.command(Command::MoveTo(Position {
                x: from.x + 10.,
                y: from.y,
            }));
            assert_ne!(self.subject_position(), from, "the subject never walked");
        }
        match fixture.action {
            MicroAction::KillLaneMinion | MicroAction::TurretKillMinion => {
                self.await_enemy_minion(fixture.mode)
            }
            MicroAction::KillTankMinion => self.await_enemy_wave(Some(EntityTemplate::TankMinion)),
            MicroAction::KillLeadMinion => self.await_enemy_wave(Some(EntityTemplate::LeadMinion)),
            MicroAction::KillRangedMinion => self.await_enemy_wave(Some(match fixture.mode {
                MicroMode::Rise5v5Solo => EntityTemplate::MinionRange5v5,
                MicroMode::Aral => EntityTemplate::RangedMinion,
            })),
            MicroAction::KillSiegeMinion => {
                self.await_enemy_wave(Some(EntityTemplate::MinionSiege5v5))
            }
            _ => {}
        }
        if matches!(
            fixture.action,
            MicroAction::TripleTapWave | MicroAction::ChainWave
        ) {
            self.prepare_overlap(state, matches!(fixture.action, MicroAction::ChainWave));
        } else if !state.lane_allies.is_empty() {
            self.prepare_lane_assists(state);
        }
        if matches!(
            fixture.action,
            MicroAction::KillHeroWithTwoAssists | MicroAction::KillHeroWithOneAssist
        ) {
            let target = self.target;
            if state.target_rebooting {
                let events = self
                    .client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .apply_true_damage(target, f32::MAX);
                self.publish(events);
                assert!(matches!(
                    self.client
                        .room
                        .lock()
                        .unwrap()
                        .world
                        .alpha_reboot_timer(target),
                    Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                ));
            }
            let ally = self.ally;
            let ally2 = self.ally2;
            let target_seat = self.target_index();
            let (ally_seat, ally2_seat, target_pos) = {
                let mut room = self.client.room.lock().unwrap();
                let entities = &mut room.world.entities;
                let ally_seat = (0..entities.len())
                    .find(|&index| entities[index].id == ally)
                    .expect("ally hero seat");
                let ally2_seat = (0..entities.len())
                    .find(|&index| entities[index].id == ally2)
                    .expect("second ally hero seat");
                let pos = entities.position(target_seat);
                entities.set_hp(target_seat, 10_000.);
                entities.set_position(
                    ally_seat,
                    Position {
                        x: pos.x - 1.2,
                        y: pos.y - 0.8,
                    },
                );
                entities.set_position(
                    ally2_seat,
                    Position {
                        x: pos.x - 1.2,
                        y: pos.y + 0.8,
                    },
                );
                entities.set_position(
                    ENEMY_SEAT,
                    Position {
                        x: pos.x + 2.0,
                        y: pos.y,
                    },
                );
                (ally_seat, ally2_seat, pos)
            };
            // Only heroes who landed an attack should share the assist pool.
            for (attacker, seat) in [(ally, ally_seat), (ally2, ally2_seat)] {
                if attacker == ally2 && matches!(fixture.action, MicroAction::KillHeroWithOneAssist)
                {
                    break;
                }
                let hp_before = self.target_hp();
                self.client.step(&[(attacker, Command::Attack(target))]);
                for _ in 0..ATTACK_LIMIT_TICKS {
                    if self.target_hp() < hp_before {
                        break;
                    }
                    self.client.step(&[]);
                }
                assert!(
                    self.target_hp() < hp_before,
                    "ally seat {seat} never damaged target for assist credit"
                );
                let stop_pos = {
                    let room = self.client.room.lock().unwrap();
                    room.world.entities.position(seat)
                };
                self.client.step(&[(attacker, Command::MoveTo(stop_pos))]);
            }
            {
                let mut room = self.client.room.lock().unwrap();
                room.world.entities.set_hp(target_seat, 1.);
                room.world.entities.set_position(target_seat, target_pos);
            }
            self.client.step(&[]);
        }
        if matches!(fixture.action, MicroAction::TurretAggroSwitchToHero) {
            let saved_target = self.target;
            self.await_enemy_minion(fixture.mode);
            let minion = self.target;
            self.target = saved_target;
            self.target2 = minion;
        }
        if matches!(fixture.action, MicroAction::KillHealingTreant) {
            self.await_healing_treant();
        }
        if matches!(fixture.action, MicroAction::KillGoldTreant) {
            self.await_gold_treant();
        }
        if matches!(fixture.action, MicroAction::KillCrystalTreant) {
            self.await_neutral_template(EntityTemplate::CrystalTreant);
        }
        if matches!(
            fixture.action,
            MicroAction::KillBigBear | MicroAction::StormguardHitBigBear
        ) {
            self.await_neutral_template(EntityTemplate::BigBear);
        }
        if matches!(fixture.action, MicroAction::StormguardHitBigBear) {
            let target = self.target_index();
            let mut room = self.client.room.lock().unwrap();
            let pos = room.world.entities.position(target);
            room.world.entities.set_position(
                SUBJECT_SEAT,
                Position {
                    x: pos.x + 1.2,
                    y: pos.y,
                },
            );
        }
        if matches!(fixture.action, MicroAction::DestroyEnemyScoutCam) {
            let enemy_id = self.target;
            let cam_pos = Position { x: 1.5, y: 0.0 };
            {
                let mut room = self.client.room.lock().unwrap();
                room.world
                    .entities
                    .set_position(TEAMMATE_SEAT, Position { x: 0.0, y: 2.0 });
            }
            // Deploy both enemy ScoutCam and an allied ScoutCam for true sight through stealth.
            self.client.step(&[
                (
                    enemy_id,
                    Command::DeployVisionTotem {
                        point: cam_pos,
                        instance: STARTER_SCOUT_CAM_INSTANCE,
                    },
                ),
                (
                    self.subject,
                    Command::DeployVisionTotem {
                        point: cam_pos,
                        instance: STARTER_SCOUT_CAM_INSTANCE,
                    },
                ),
            ]);
            let cam_id = {
                let room = self.client.room.lock().unwrap();
                let team = room.world.entities[self.subject_seat].team;
                room.world
                    .vision_devices()
                    .find(|d| d.kind == halcyon_sim::VisionDeviceKind::ScoutCam && d.team != team)
                    .expect("enemy ScoutCam spawned")
                    .id
            };
            self.target = cam_id;
            // Standard ScoutCam takes 5 hits; deal 4 hits in setup so the action lands the lethal 5th hit.
            for _ in 0..4 {
                self.command(Command::HitScoutCam { device: cam_id });
                for _ in 0..19 {
                    self.client.step(&[]);
                }
            }
            let alive = self
                .client
                .room
                .lock()
                .unwrap()
                .world
                .vision_devices()
                .any(|d| d.id == cam_id);
            assert!(
                alive,
                "enemy ScoutCam should survive 4 hits before lethal 5th hit"
            );
        }
        if matches!(fixture.action, MicroAction::CastReimChillWindsRoot) {
            self.command(Command::Attack(self.target));
            for _ in 0..10 {
                self.client.step(&[]);
            }
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_energy(self.subject_seat, 400.);
        }
        if matches!(fixture.action, MicroAction::DestroyLastLaneTurret) {
            // ARAL #27883: only the innermost ordinary turret and the
            // two Vain turrets behind it are still standing.
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let team = entities[self.subject_seat].team;
            let mut lane = Vec::new();
            let mut twins = Vec::new();
            for i in 0..entities.len() {
                let actor = &entities[i];
                if actor.kind == Kind::Tower && actor.team != team {
                    if actor.type_id == EntityTemplate::VainTurret.as_raw() {
                        twins.push(actor.id);
                    } else {
                        lane.push(i);
                    }
                }
            }
            lane.sort_by(|&a, &b| {
                entities
                    .position(a)
                    .x
                    .abs()
                    .total_cmp(&entities.position(b).x.abs())
            });
            let last = lane.pop().unwrap();
            for i in lane {
                entities.set_hp(i, 0.);
            }
            let pos = entities.position(last);
            entities.set_hp(last, 1.);
            entities.set_position(
                self.subject_seat,
                Position {
                    x: pos.x - CLOSE_RANGE * pos.x.signum(),
                    ..pos
                },
            );
            self.target = entities[last].id;
            let [first, second] = twins[..] else {
                panic!("expected both Vain turrets")
            };
            self.next_target = Some(first);
            self.target2 = second;
            drop(room);
            self.client.step(&[]);
        }
        if matches!(
            fixture.action,
            MicroAction::DestroyVainTurret | MicroAction::DestroyLastVainTurret
        ) {
            let (vain_turret, crystal, turret_pos) = {
                let mut room = self.client.room.lock().unwrap();
                let entities = &mut room.world.entities;
                let team = entities[self.subject_seat].team;
                for index in 0..entities.len() {
                    if entities[index].kind == Kind::Tower
                        && entities[index].team != team
                        && entities[index].type_id == EntityTemplate::Turret.as_raw()
                    {
                        entities.set_hp(index, 0.);
                    }
                }
                let vain_idx = (0..entities.len())
                    .find(|&index| {
                        entities[index].kind == Kind::Tower
                            && entities[index].team != team
                            && entities[index].type_id == EntityTemplate::VainTurret.as_raw()
                            && entities.hp(index) > 0.
                    })
                    .expect("expected enemy ARAL VainTurret");
                let crystal_idx = (0..entities.len())
                    .find(|&index| {
                        entities[index].kind == Kind::Crystal && entities[index].team != team
                    })
                    .expect("expected enemy ARAL VainCrystal");
                if matches!(fixture.action, MicroAction::DestroyLastVainTurret) {
                    let twin = (0..entities.len())
                        .find(|&index| {
                            index != vain_idx
                                && entities[index].team != team
                                && entities[index].type_id == EntityTemplate::VainTurret.as_raw()
                        })
                        .expect("expected second enemy ARAL VainTurret");
                    entities.set_hp(twin, 0.);
                }
                let pos = entities.position(vain_idx);
                entities.set_hp(vain_idx, 1.);
                entities.set_position(
                    self.subject_seat,
                    Position {
                        x: pos.x - CLOSE_RANGE * pos.x.signum(),
                        y: pos.y,
                    },
                );
                entities.set_position(
                    ENEMY_SEAT,
                    Position {
                        x: pos.x - CLOSE_RANGE * pos.x.signum(),
                        y: pos.y - 2.,
                    },
                );
                (entities[vain_idx].id, entities[crystal_idx].id, pos)
            };
            let _ = turret_pos;
            self.target = vain_turret;
            self.next_target = Some(crystal);
            self.client.step(&[]);
        }
        if matches!(fixture.action, MicroAction::CastLanceGythianWallStun { .. }) {
            let mut room = self.client.room.lock().unwrap();
            let origin = room.world.entities.position(self.subject_seat);
            room.world.entities.set_position(
                ENEMY_SEAT,
                Position {
                    x: origin.x + 2.,
                    y: origin.y,
                },
            );
        }
        if matches!(
            fixture.action,
            MicroAction::ActivateItem {
                item_id: FOUNTAIN_ITEM_TEMPLATE
                    | WAR_TREADS_ITEM_TEMPLATE
                    | CRUCIBLE_ITEM_TEMPLATE
                    | ATLAS_PAULDRON_ITEM_TEMPLATE,
                ..
            } | MicroAction::CastStunOnAttackingTarget { .. }
                | MicroAction::CastLyraSigilOnAllies { .. }
                | MicroAction::CastLanceGythianWallStun { .. }
        ) || (matches!(fixture.mode, MicroMode::Aral)
            && (matches!(fixture.viewer, Viewer::Enemy)
                || matches!(
                    fixture.action,
                    MicroAction::CastTargetAbility { .. } | MicroAction::CastYlvaShatteredFang
                )))
        {
            // Recompute team sight after placing actors near the action.
            self.client.step(&[]);
        }
        if state.stop_height.is_some() {
            // The enemy sight tick can advance a walk. Preserve the order but align
            // its last sample to the observed release origin immediately before casting.
            let [x, y] = state.position.unwrap();
            self.client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .set_position(self.subject_seat, Position { x, y });
        }
        if matches!(fixture.action, MicroAction::RedMist { .. }) {
            self.command(Command::Attack(self.target));
            for _ in 0..ATTACK_LIMIT_TICKS * 2 {
                self.client.step(&[]);
                let mut room = self.client.room.lock().unwrap();
                room.world.entities.set_hp(target_seat, 5000.);
                if room.world.kit_resource(self.subject) >= 60. {
                    break;
                }
            }
            self.command(Command::Stop);
            assert!(
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .kit_resource(self.subject)
                    >= 60.
            );
        }
        if matches!(fixture.action, MicroAction::ReapUntilExpiry) {
            self.command(Command::Attack(self.target));
            for _ in 0..ATTACK_LIMIT_TICKS {
                self.client.step(&[]);
                let mut room = self.client.room.lock().unwrap();
                room.world.entities.set_hp(target_seat, 5000.);
                if room.world.reap_empowerment(self.subject).is_some() {
                    break;
                }
            }
            self.command(Command::Stop);
            let until = self
                .client
                .room
                .lock()
                .unwrap()
                .world
                .reap_empowerment(self.subject)
                .unwrap()
                .1;
            while self.client.room.lock().unwrap().world.tick + TICK_HZ < until {
                self.client.step(&[]);
            }
            self.place_at_outer_turret();
            self.client.step(&[]);
        }
        if state.spin_up {
            self.command(Command::Attack(self.target));
            for _ in 0..10 * TICK_HZ {
                self.client.step(&[]);
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_hp(target_seat, 5000.);
            }
            self.walk_back();
            self.command(Command::Stop);
            for _ in 0..TICK_HZ / 2 {
                self.client.step(&[]);
            }
        }
        if state.pulse_before_zoom {
            for _ in 0..3 {
                self.command(Command::Learn(AbilitySlot::B));
            }
            self.command(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            });
            for _ in 0..15 {
                self.client.step(&[]);
            }
        }
        if let Some(lead) = state.barrage_lead_ticks {
            for _ in 0..3 {
                self.command(Command::Learn(AbilitySlot::A));
            }
            self.request_point_cast(AbilitySlot::A, Position { x: -8., y: 0. });
            for _ in 1..lead {
                self.client.step(&[]);
            }
        }
        if let Some(damage) = state.shroudstep_contact {
            // ff8a37e1 #27326..27. Recent damage blocks the barrier (827).
            self.kill(damage);
            assert!(
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .hp(self.subject_seat)
                    > 0.
            );
        }
        if let Some(lead) = state.attack_lead_ticks {
            self.command(Command::Attack(self.target));
            for _ in 1..lead {
                self.client.step(&[]);
            }
            self.command(Command::MoveTo(self.subject_position()));
        }
        if let Some([x, y]) = state.formed_star {
            self.await_enemy_minion(fixture.mode);
            // The previous Heliogenesis has formed and A is ready again.
            self.request_point_cast(AbilitySlot::A, Position { x, y });
            for _ in 0..4 * TICK_HZ {
                self.client.step(&[]);
            }
        }
        if let Some(pair) = state.lane_pair {
            self.place_lane_pair(pair);
            if matches!(fixture.action, MicroAction::CastTargetAbility { .. }) {
                // Declare the wave in sight before resolving the client's target handle.
                self.client.step(&[]);
            }
            if let Some(hp) = state.target_hp {
                let target = self.target_index();
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_hp(target, hp);
            }
        }
        if matches!(fixture.action, MicroAction::FishFoodInterrupt { .. }) {
            self.client.step(&[]);
            self.client
                .room
                .lock()
                .unwrap()
                .attack_swing_parity
                .insert(self.target, true);
        }
        if state.alternate_swing {
            self.client
                .room
                .lock()
                .unwrap()
                .attack_swing_parity
                .insert(self.subject, true);
        }
        if matches!(fixture.action, MicroAction::DestroyOuterTurret)
            && state.turret_stacks.is_some()
        {
            // Retail outer tower attacks begin after the ARAL countdown.
            {
                let mut room = self.client.room.lock().unwrap();
                room.world.tick = room.world.tick.max(halcyon_sim::ARAL_PREP_TICKS);
            }
            self.place_at_outer_turret();
        }
        if matches!(fixture.action, MicroAction::DestroyMiddleTurret) {
            self.place_at_outer_turret();
            let outer = self.target_index();
            self.client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .set_hp(outer, 0.);
            self.client.step(&[]);
            // The middle turret is now the first living tower on this lane.
            self.place_at_outer_turret();
        }
        if let Some(stacks) = state.turret_stacks {
            self.build_turret_ramp(stacks);
        }
        if state.walk_before_cast {
            self.walk_back();
            if let Some(pair) = state.lane_pair {
                // Match the observed wave geometry at release, after the walk.
                self.place_lane_pair(pair);
            }
        }
        // Let placement and platform pulses settle before a stationary Chakram.
        for _ in 0..state.stationary_ticks {
            self.client.step(&[]);
        }
        if matches!(fixture.action, MicroAction::AttackFromRest)
            && state.subject_seat.is_some()
            && fixture.expected_sequence[0].opcode == Opcode::StopActor
        {
            self.walk_back();
        }
        if matches!(
            fixture.action,
            MicroAction::ActivatePointItem {
                item_id: STARTER_SCOUT_CAM_INSTANCE,
                ..
            }
        ) && fixture.wire_instances
        {
            // A nearby observer outside this brush cannot see the placement.
            let origin = self.subject_position();
            self.client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .set_position(ENEMY_SEAT, origin);
            self.client.step(&[]);
        }
        if matches!(
            fixture.action,
            MicroAction::IncomeTick | MicroAction::OpposingSeries
        ) {
            {
                let mut room = self.client.room.lock().unwrap();
                room.world.tick = 40 * TICK_HZ - 2;
                if state.target_level.is_some() {
                    let e = &mut room.world.entities;
                    e.set_gold(TARGET_SEAT, 1000);
                    e.set_xp(TARGET_SEAT, 0.);
                    if let Some(deficit) = state.target_missing_hp {
                        e.set_hp(TARGET_SEAT, e.max_hp(TARGET_SEAT) - deficit);
                    }
                    if let Some(energy) = state.target_energy {
                        e.set_energy(TARGET_SEAT, energy);
                    }
                }
                if let Some(deficit) = state.missing_hp {
                    let e = &mut room.world.entities;
                    e.set_hp(self.subject_seat, e.max_hp(self.subject_seat) - deficit);
                }
            }
            self.client.step(&[]);
        }
        if matches!(fixture.action, MicroAction::AttackFromRest)
            && matches!(fixture.mode, MicroMode::Aral)
        {
            // Publish the initial placement first. Its teleport correction
            // would otherwise suppress the stationary swing's own anchor.
            for _ in 0..crate::replication::mirror::ClientActorMirror::HERO_CORRECTION_MIN_TICKS {
                self.client.step(&[]);
            }
        }
        if state.active_buffs.contains(&MORTAL_WOUNDS_BUFF) {
            self.client
                .step(&[(self.target, Command::Attack(self.subject))]);
            let wounded = |replay: &Self| {
                replay
                    .client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .aral_mortal_wounds()
                    .any(|w| w.source == replay.target && w.target == replay.subject)
            };
            for _ in 0..ATTACK_LIMIT_TICKS {
                if wounded(self) {
                    break;
                }
                self.client.step(&[]);
            }
            self.client.step(&[(self.target, Command::Stop)]);
            assert!(wounded(self));
        }
        self.packets_since(0);
        for definition in &state.active_buffs {
            assert!(self.definitions.values().any(|active| active == definition));
        }
    }

    /// Use a real attack so the death and kill counters survive into the trace.
    /// By default Alpha attacks since a lethal hit on her triggers a reboot.
    fn spend_first_blood(&mut self, casualty: usize, credit_target: bool) {
        let killer_seat = if credit_target {
            TARGET_SEAT
        } else {
            SECOND_TARGET_SEAT
        };
        let killer = if credit_target {
            self.target
        } else {
            self.target2
        };
        let (victim, home) = {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let victim = entities[casualty].id;
            let home = entities.position(killer_seat);
            entities.set_position(casualty, Position { x: 0., y: 3. });
            entities.set_position(killer_seat, Position { x: 1., y: 3. });
            entities.set_hp(casualty, 1.);
            room.world.command(killer, Command::Attack(victim)).unwrap();
            (victim, home)
        };
        for _ in 0..ATTACK_LIMIT_TICKS {
            self.client.step(&[]);
            let mut room = self.client.room.lock().unwrap();
            if let Some(defeat) = room.world.player_score(victim).unwrap().defeat {
                assert_eq!(defeat.killer, killer);
                room.world.entities.set_position(killer_seat, home);
                return;
            }
        }
        panic!("the first blood setup produced no credited hero kill");
    }

    fn walk_back(&mut self) {
        let mut point = self.subject_position();
        point.x -= 12.;
        self.command(Command::MoveTo(point));
    }

    fn subject_position(&self) -> Position {
        let room = self.client.room.lock().unwrap();
        room.world.entities.position(self.subject_seat)
    }

    /// Send the request a player's client sends. The room compares it with
    /// that player's current walk, which a direct command would skip.
    fn request_point_cast(&mut self, slot: AbilitySlot, point: Position) {
        self.request_point_cast_at(slot, point, -0.);
    }

    fn request_point_cast_at(&mut self, slot: AbilitySlot, point: Position, elevation: f32) {
        self.queue_point_cast(self.primary_selector(slot), point, elevation);
        self.client.step(&[]);
    }

    fn queue_point_cast(&mut self, selector: u8, point: Position, elevation: f32) {
        let request = RequestPointAbilityBody {
            coordinates: [point.x, elevation, point.y],
            selector,
        }
        .encode_padded();
        let reply = {
            let mut room = self.client.room.lock().unwrap();
            room.receive(SUBJECT_SEAT, 0, request).unwrap()
        };
        assert!(!reply.is_empty(), "the room refused the cast request");
    }

    fn request_target_cast(&mut self, slot: AbilitySlot, target: u32) {
        let request = RequestTargetAbilityBody {
            target: if target == u32::MAX {
                target
            } else {
                u32::from(wire_id(target))
            },
            selector: self.primary_selector(slot),
        }
        .encode_padded();
        {
            let mut room = self.client.room.lock().unwrap();
            room.receive(SUBJECT_SEAT, 0, request).unwrap();
        }
        self.client.step(&[]);
    }

    fn primary_selector(&self, slot: AbilitySlot) -> u8 {
        let hero = {
            let room = self.client.room.lock().unwrap();
            EntityTemplate::from_raw(room.world.entities[SUBJECT_SEAT].type_id).unwrap()
        };
        let slot = match slot {
            AbilitySlot::A => halcyon_data::AbilitySlot::A,
            AbilitySlot::B => halcyon_data::AbilitySlot::B,
            AbilitySlot::C => halcyon_data::AbilitySlot::C,
        };
        let slots = halcyon_data::lookup_hero_ability_slots(hero).unwrap();
        (0..=u8::MAX)
            .find(|&selector| {
                slots.entry(selector).and_then(AbilitySetEntry::action)
                    == Some(AbilityAction::Primary(slot))
            })
            .unwrap()
    }

    fn grant_gold(&self, gold: u32) {
        self.client
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_gold(self.subject_seat, gold);
    }

    fn grant_quarter_coins(&self, quarters: u8) {
        let mut room = self.client.room.lock().unwrap();
        assert!(room.world.set_wallet_quarters(self.subject, quarters));
    }

    fn command(&mut self, command: Command) {
        let actor = self.subject;
        self.client.step(&[(actor, command)]);
    }

    fn buy(&mut self, item: u32) {
        let actor = u32::from(wire_id(self.subject));
        self.request_item(Message::known(
            Opcode::BuyItem,
            [actor.to_be_bytes(), item.to_be_bytes()].concat(),
        ));
    }

    fn spend_minions_foot(&mut self) {
        let actor = u32::from(wire_id(self.subject));
        let controller = self
            .client
            .history
            .iter()
            .rev()
            .flat_map(|(_, b)| b)
            .find_map(|m| {
                let Fields::BuffApplication(g) = m.fields().ok()? else {
                    return None;
                };
                (g.prefix.definition == halcyon_protocol::BuffDefinition::ItemMinionsFoot.as_raw())
                    .then_some(g.prefix)
            })
            .unwrap();
        assert_eq!(
            (
                controller.target,
                controller.source,
                controller.duration_bits
            ),
            (actor, actor, 0xbc00)
        );
        let home = self.subject_position();
        self.place_target(Position {
            x: home.x + 1.,
            y: home.y,
        });
        self.client.room.lock().unwrap().world.tick = 40 * TICK_HZ;
        let start = self.client.history.len();
        self.command(Command::Attack(self.target));
        for _ in 0..ATTACK_LIMIT_TICKS {
            if self.client.history[start..]
                .iter()
                .flat_map(|(_, b)| b)
                .any(|m| {
                    m.is(Opcode::CancelBuff)
                        && m.buff_mutation()
                            .is_some_and(|c| (c.target, c.instance) == (actor, controller.instance))
                })
            {
                self.command(Command::Stop);
                assert_eq!(self.held_instance(517), 2006);
                return;
            }
            self.client.step(&[]);
        }
        panic!("first critical hit did not retire Minion's Foot");
    }

    fn buy_after_one_second(&mut self, item: u32) {
        // The first shop request has already stepped the room once.
        for _ in 1..TICK_HZ {
            self.client.step(&[]);
        }
        self.buy(item);
    }

    fn sell(&mut self, item: u32) {
        let request = ItemAction::Sell {
            actor: wire_id(self.subject).into(),
            instance: self.held_instance(item),
            suffix: &[],
        };
        self.request_item(request.to_message().unwrap());
    }

    fn activate(&mut self, item: u32) {
        self.activate_instance(self.held_instance(item));
    }

    fn activate_instance(&mut self, instance: u32) {
        if self.subject_seat != SUBJECT_SEAT {
            self.command(Command::ActivateItem {
                instance,
                target: halcyon_sim::ItemTarget::SelfCast,
            });
            return;
        }
        let request = ItemAction::Activate {
            instance,
            suffix: &[],
        };
        self.request_item(request.to_message().unwrap());
    }

    fn activate_point(&mut self, item: u32, point: Position) {
        let instance = if item == STARTER_SCOUT_CAM_INSTANCE {
            STARTER_SCOUT_CAM_INSTANCE
        } else {
            self.held_instance(item)
        };
        let request = ItemAction::VectorRequest {
            vector_bits: [point.x.to_bits(), (-0.0_f32).to_bits(), point.y.to_bits()],
            argument: instance,
            suffix: &[],
        };
        self.request_item(request.to_message().unwrap());
    }

    /// Inventory handle the room gave the subject's copy of an item.
    fn held_instance(&self, item: u32) -> u32 {
        let kind = BasicItem::from_template(item).unwrap();
        let room = self.client.room.lock().unwrap();
        let inventory = &room.world.entities[self.subject_seat].inventory;
        let held = inventory.iter().find(|held| held.kind == kind);
        held.expect("the subject does not hold the item").instance
    }

    /// Item requests answer the sender directly, before the next tick.
    fn request_item(&mut self, request: Message) {
        let (tick, reply) = {
            let mut room = self.client.room.lock().unwrap();
            let reply = room.receive(SUBJECT_SEAT, 1, request).unwrap();
            (room.world.tick, reply)
        };
        self.client.history.push((tick, reply));
        self.client.step(&[]);
    }

    fn publish(&mut self, events: Vec<Event>) {
        let tick = {
            let mut room = self.client.room.lock().unwrap();
            room.tick_with_command_events(events);
            room.world.tick
        };
        self.client.drain(tick);
    }

    fn kill(&mut self, damage: f32) {
        let events = self
            .client
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(self.subject, damage);
        self.publish(events);
    }

    // 36d93919 #7393..7419. Both victims are minions in the same wave.
    fn place_lane_pair(&mut self, positions: [[f32; 2]; 2]) {
        for _ in 0..FIRST_WAVE_LIMIT_TICKS {
            {
                let mut room = self.client.room.lock().unwrap();
                let entities = &mut room.world.entities;
                let team = entities[self.subject_seat].team;
                let mut wave = (0..entities.len()).filter(|&i| {
                    entities[i].kind == Kind::Minion
                        && entities[i].team != team
                        && entities.hp(i) > 0.
                });
                if let (Some(first), Some(second)) = (wave.next(), wave.next()) {
                    self.target = entities[first].id;
                    self.target2 = entities[second].id;
                    for (index, [x, y]) in [first, second].into_iter().zip(positions) {
                        entities.set_position(index, Position { x, y });
                    }
                    return;
                }
            }
            self.client.step(&[]);
        }
        panic!("missing enemy minion pair");
    }

    /// Take the first enemy minion to spawn as the target.
    fn await_enemy_minion(&mut self, mode: MicroMode) {
        let template =
            matches!(mode, MicroMode::Rise5v5Solo).then_some(EntityTemplate::MinionMelee5v5);
        self.await_enemy_wave(template);
    }

    fn await_enemy_wave(&mut self, template: Option<EntityTemplate>) {
        for _ in 0..FIRST_WAVE_LIMIT_TICKS {
            {
                let room = self.client.room.lock().unwrap();
                let entities = &room.world.entities;
                let team = entities[SUBJECT_SEAT].team;
                if let Some(minion) = (0..entities.len()).find(|&index| {
                    entities[index].kind == Kind::Minion
                        && entities[index].team != team
                        && entities.hp(index) > 0.
                        && template.is_none_or(|t| entities[index].type_id == t.as_raw())
                }) {
                    self.target = entities[minion].id;
                    return;
                }
            }
            self.client.step(&[]);
        }
        panic!("no enemy minion spawned");
    }

    /// Wait for the Rise 5v5 Healing Treant camp to spawn and select it as the target.
    fn await_healing_treant(&mut self) {
        self.await_neutral_template(EntityTemplate::HealingTreant);
    }

    /// Wait for the Rise 5v5 Gold Treant camp to spawn and select it as the target.
    fn await_gold_treant(&mut self) {
        self.await_neutral_template(EntityTemplate::GoldTreant);
    }

    fn await_neutral_template(&mut self, template: EntityTemplate) {
        for _ in 0..CAMP_SPAWN_LIMIT_TICKS {
            {
                let room = self.client.room.lock().unwrap();
                let entities = &room.world.entities;
                if let Some(camp) = (0..entities.len()).find(|&index| {
                    entities[index].kind == Kind::Neutral
                        && entities[index].type_id == template.as_raw()
                        && entities.hp(index) > 0.
                }) {
                    self.target = entities[camp].id;
                    return;
                }
            }
            self.client.step(&[]);
        }
        panic!("no {template:?} spawned");
    }

    fn target_hp(&self) -> f32 {
        let room = self.client.room.lock().unwrap();
        let entities = &room.world.entities;
        (0..entities.len())
            .find(|&index| entities[index].id == self.target)
            .map_or(0., |index| entities.hp(index))
    }

    fn target_index(&self) -> usize {
        let room = self.client.room.lock().unwrap();
        let entities = &room.world.entities;
        (0..entities.len())
            .find(|&index| entities[index].id == self.target)
            .unwrap()
    }

    fn place_target(&self, position: Position) {
        let target = self.target_index();
        let mut room = self.client.room.lock().unwrap();
        room.world.entities.set_position(target, position);
    }

    /// The fall removes exactly the damage bonuses earned by the tower's prior hits.
    fn build_turret_ramp(&mut self, stacks: u8) {
        for _ in 0..ATTACK_LIMIT_TICKS {
            {
                let mut room = self.client.room.lock().unwrap();
                if room.world.active_turret_effects().iter().any(|(id, effect)| {
                    *id == self.target && matches!(effect, halcyon_sim::TurretEffect::Amplify { stacks: count, .. } if *count == stacks)
                }) {
                    return;
                }
                room.world.entities.set_hp(self.subject_seat, 10_000.);
            }
            self.client.step(&[]);
        }
        panic!("turret never reached {stacks} stacks");
    }

    fn turret_attack(&mut self) {
        let (turret, position) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = entities[SUBJECT_SEAT].team;
            let distance = |index| entities.position(index).x.abs();
            // The outer turret stands closest to the middle of the lane.
            let turret = (0..entities.len())
                .filter(|&index| {
                    entities[index].kind == Kind::Tower && entities[index].team == team
                })
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                .unwrap();
            (entities[turret].id, entities.position(turret))
        };
        self.subject = turret;
        self.place_target(Position {
            x: position.x - CLOSE_RANGE * position.x.signum(),
            y: position.y,
        });
        self.step_until_hurt();
    }

    fn turret_aggro_switch_to_hero(&mut self) {
        let (turret, position, ally_hero, minion_idx) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = entities[SUBJECT_SEAT].team;
            let distance = |index| entities.position(index).x.abs();
            let turret = (0..entities.len())
                .filter(|&index| {
                    entities[index].kind == Kind::Tower && entities[index].team == team
                })
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                .unwrap();
            let minion_idx = (0..entities.len())
                .find(|&index| entities[index].id == self.target2)
                .expect("enemy minion from prepare");
            (
                entities[turret].id,
                entities.position(turret),
                entities[SUBJECT_SEAT].id,
                minion_idx,
            )
        };
        self.subject = turret;
        let front_x = position.x - CLOSE_RANGE * position.x.signum();
        let target_idx = self.target_index();
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            entities.set_hp(minion_idx, 5000.);
            entities.set_position(
                minion_idx,
                Position {
                    x: front_x,
                    y: position.y - 1.,
                },
            );
            entities.set_position(
                target_idx,
                Position {
                    x: front_x,
                    y: position.y + 1.,
                },
            );
            entities.set_position(
                SUBJECT_SEAT,
                Position {
                    x: front_x + 1. * position.x.signum(),
                    y: position.y + 1.,
                },
            );
        }
        // Let the turret lock onto the lane minion first (PlayTargetAbility + Reveal 61).
        self.client.step(&[]);
        self.client.step(&[]);
        // Enemy hero now attacks our ally hero under the turret, forcing an immediate aggro switch.
        let enemy_hero = self.target;
        self.client
            .step(&[(enemy_hero, Command::Attack(ally_hero))]);
        self.step_until_hurt();
    }

    fn step_until_hurt(&mut self) {
        let hp = self.target_hp();
        for _ in 0..ATTACK_LIMIT_TICKS {
            self.client.step(&[]);
            if self.target_hp() < hp {
                return;
            }
        }
        panic!("the target was never hit");
    }

    fn cross_fog(&mut self, reenter: bool) {
        let (team, hidden) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            (entities[SUBJECT_SEAT].team, entities.position(TARGET_SEAT))
        };
        let seen = self.subject_position();
        for (position, visible) in [(seen, true), (hidden, false)]
            .into_iter()
            .chain(reenter.then_some((seen, true)))
        {
            self.place_target(position);
            for _ in 0..FOG_CROSSING_TICKS {
                self.client.step(&[]);
            }
            let room = self.client.room.lock().unwrap();
            assert_eq!(room.world.sees_position(team, position), visible);
        }
    }

    /// ARAL adds five gold per last hit since the victim's previous death.
    fn victim_last_hit(&mut self) {
        let previous = self
            .client
            .room
            .lock()
            .unwrap()
            .world
            .player_score(self.target)
            .unwrap()
            .lane_last_hits;
        for _ in 0..FIRST_WAVE_LIMIT_TICKS {
            let minion = {
                let mut room = self.client.room.lock().unwrap();
                let e = &mut room.world.entities;
                let victim = e.position(TARGET_SEAT);
                (0..e.len())
                    .find(|&i| {
                        e[i].kind == Kind::Minion
                            && e[i].team != e[TARGET_SEAT].team
                            && e.hp(i) > 0.
                    })
                    .map(|i| {
                        e.set_position(
                            i,
                            Position {
                                x: victim.x + 1.,
                                y: victim.y,
                            },
                        );
                        e.set_hp(i, 1.);
                        e[i].id
                    })
            };
            if let Some(id) = minion {
                self.client.step(&[(self.target, Command::Attack(id))]);
                for _ in 0..ATTACK_LIMIT_TICKS {
                    if self
                        .client
                        .room
                        .lock()
                        .unwrap()
                        .world
                        .player_score(self.target)
                        .unwrap()
                        .lane_last_hits
                        == previous + 1
                    {
                        self.client.step(&[(self.target, Command::Stop)]);
                        return;
                    }
                    self.client.step(&[]);
                }
                panic!("victim missed the last hit");
            }
            self.client.step(&[]);
        }
        panic!("missing lane wave");
    }

    // ff8a37e1 #53685..86, #65734..35 and #74759..60 precede
    // Varya's interrupts. Use a real allied spell to spend the block.
    fn trigger_shroud(&mut self) {
        let old = {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let old = entities.position(TEAMMATE2_SEAT);
            entities.set_position(TEAMMATE2_SEAT, Position { x: -2., y: 0. });
            entities.set_position(TARGET_SEAT, Position::default());
            entities.set_ability_ranks(TEAMMATE2_SEAT, [1, 1, 1]);
            old
        };
        let start = self.client.history.len();
        self.client.step(&[(
            self.ally2,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position::default()),
            },
        )]);
        for _ in 0..4 * TICK_HZ {
            self.client.step(&[]);
        }
        let grants: Vec<_> = self.client.history[start..]
            .iter()
            .flat_map(|(_, b)| b)
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(g)
                    if g.prefix.target == u32::from(wire_id(self.target))
                        && g.prefix.definition
                            == halcyon_protocol::BuffDefinition::ItemSeraphicShellIsActive
                                .as_raw() =>
                {
                    Some((m.known_opcode(), g.prefix.duration_bits))
                }
                _ => None,
            })
            .collect();
        assert_eq!(grants, [(Some(Opcode::ApplyBuffCompact), 0x3800)]);
        self.client
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_position(TEAMMATE2_SEAT, old);
    }

    fn prepare_prior_last_hit(&mut self) {
        // Wallet changes alone do not count as earned income. Take a different
        // creep out of sharing range so neither helper has an ambient stack.
        let saved = self.target;
        for _ in 0..FIRST_WAVE_LIMIT_TICKS {
            let other = {
                let room = self.client.room.lock().unwrap();
                let e = &room.world.entities;
                (0..e.len())
                    .find(|&i| {
                        e[i].kind == Kind::Minion
                            && e[i].team != e[SUBJECT_SEAT].team
                            && e[i].id != saved
                            && e.hp(i) > 0.
                    })
                    .map(|i| e[i].id)
            };
            if let Some(id) = other {
                self.target = id;
                break;
            }
            self.client.step(&[]);
        }
        assert_ne!(saved, self.target);
        let index = self.target_index();
        let side = Position { x: 20., y: 0. };
        let bounty = {
            let mut room = self.client.room.lock().unwrap();
            let e = &mut room.world.entities;
            e.set_position(index, side);
            e.set_hp(index, 1.);
            e.set_position(TEAMMATE2_SEAT, Position { x: 21., y: 0. });
            if e[index].type_id == EntityTemplate::LeadMinion.as_raw() {
                160
            } else {
                70
            }
        };
        self.client
            .step(&[(self.ally2, Command::Attack(self.target))]);
        if self.target_hp() > 0. {
            self.step_until_hurt();
        }
        assert_eq!(self.target_hp(), 0.);
        self.client.step(&[(self.ally2, Command::MoveTo(side))]);
        let room = self.client.room.lock().unwrap();
        assert_eq!(
            room.world
                .player_score(self.ally2)
                .unwrap()
                .gold_income
                .last_hit_bounties,
            bounty
        );
        assert_eq!(
            room.world
                .player_score(self.ally)
                .unwrap()
                .gold_income
                .last_hit_bounties,
            0
        );
        assert!(room.world.ambient_gold(self.ally).is_none());
        self.target = saved;
    }

    // The aim and sharing radii are part of the setup. Keep the wave in
    // place while projectiles fly. Only live creeps can still be targeted.
    fn position_overlap(&self) {
        let mut room = self.client.room.lock().unwrap();
        let e = &mut room.world.entities;
        let targets = [Some(self.target), Some(self.target2), self.next_target];
        let xs = if self.next_target.is_some() {
            [0., 1., 3.]
        } else {
            [2.5, 0., 0.]
        };
        for (id, x) in targets.into_iter().flatten().zip(xs) {
            if let Some(i) = (0..e.len()).find(|&j| e[j].id == id && e.hp(j) > 0.) {
                e.set_position(i, Position { x, y: 0. });
            }
        }
    }

    fn prepare_overlap(&mut self, state: &MicroPreState, chain: bool) {
        // Tag every victim before releasing the lethal shots. Isolate previous
        // contacts so Lance's cleave cannot kill the next target prematurely.
        let mut victims = Vec::new();
        let templates = if chain {
            &[
                EntityTemplate::LeadMinion,
                EntityTemplate::RangedMinion,
                EntityTemplate::TankMinion,
            ][..]
        } else {
            &[EntityTemplate::LeadMinion, EntityTemplate::TankMinion][..]
        };
        for &template in templates {
            self.await_enemy_wave(Some(template));
            self.prepare_lane_assists(state);
            victims.push(self.target);
            self.place_target(Position { x: 6., y: 0. });
        }
        self.target = victims[0];
        self.target2 = victims[1];
        let mut room = self.client.room.lock().unwrap();
        let respawn = room.world.tick + 5 * TICK_HZ;
        let e = &mut room.world.entities;
        e.set_position(SUBJECT_SEAT, Position { x: -2., y: 0. });
        e.set_position(ENEMY_SEAT, Position { x: -5., y: 4. });
        if chain {
            self.next_target = Some(victims[2]);
            // A fallen hero shares XP but cannot take Lance's payout.
            // Only the tank is within ten units of Lyra.
            e.set_position(TEAMMATE_SEAT, Position { x: 12., y: 0. });
            e.set_hp(TEAMMATE_SEAT, 0.);
            e.set_respawn(TEAMMATE_SEAT, respawn);
            e.set_position(TEAMMATE2_SEAT, Position { x: 0., y: -2. });
        } else {
            e.set_ability_ranks(SUBJECT_SEAT, [4, 2, 1]);
        }
        for (i, id) in victims.into_iter().enumerate() {
            let index = (0..e.len()).find(|&j| e[j].id == id).unwrap();
            // The 110-point basic must leave the primary alive for the chain.
            e.set_hp(
                index,
                if chain && i == 0 {
                    111.
                } else {
                    state.target_hp.unwrap()
                },
            );
        }
        drop(room);
        self.position_overlap();
    }

    fn prepare_lane_assists(&mut self, state: &MicroPreState) {
        if state.prior_last_hit {
            assert_eq!(state.lane_allies.len(), 2);
            self.prepare_prior_last_hit();
        }
        let target = self.target_index();
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            entities.set_position(target, Position::default());

            for seat in [TEAMMATE_SEAT, TEAMMATE2_SEAT]
                .into_iter()
                .take(state.lane_allies.len())
            {
                assert_eq!(entities[seat].team, entities[SUBJECT_SEAT].team);
                entities.set_position(
                    seat,
                    Position {
                        x: -1.,
                        y: if seat == TEAMMATE_SEAT { 0.5 } else { -0.5 },
                    },
                );
            }
        }
        // Stop each helper after first contact. Merely being in XP range must
        // not earn assisted CS, and the richest damage dealer need not get gold.
        for &role in &state.lane_contributors {
            let (actor, seat) = match role {
                LaneAlly::Ally => (self.ally, TEAMMATE_SEAT),
                LaneAlly::Ally2 => (self.ally2, TEAMMATE2_SEAT),
            };
            {
                let mut room = self.client.room.lock().unwrap();
                let entities = &mut room.world.entities;
                // Keep the Rise bot from overriding the recorded assist order.
                entities[seat].bot = false;
                entities.set_hp(target, entities.max_hp(target));
            }
            let before = self.target_hp();
            self.client.step(&[(actor, Command::Attack(self.target))]);
            if self.target_hp() == before {
                self.step_until_hurt();
            }
            assert!(self.target_hp() < before && self.target_hp() > 0.);
            let stop = self
                .client
                .room
                .lock()
                .unwrap()
                .world
                .entities
                .position(seat);
            self.client.step(&[(actor, Command::MoveTo(stop))]);
            // Varya can still have a bolt in flight. Let it land before
            // attributing the next contact to a different helper.
            if state.lane_contributors.len() == 2
                && state.lane_allies[if seat == TEAMMATE_SEAT { 0 } else { 1 }] == "Varya"
            {
                for _ in 0..TICK_HZ / 2 {
                    self.client.step(&[]);
                }
                assert!(self.target_hp() > 0.);
            }
        }
    }

    fn kill_lane_minion(&mut self, hp: f32) {
        // The rest of the wave is still at its base, so nobody else can
        // take the last hit in the middle of the lane.
        self.place_target(Position { x: 0., y: 0. });
        let target = self.target_index();
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            entities.set_hp(target, hp);
            let side = Position {
                x: CLOSE_RANGE,
                y: 0.,
            };
            entities.set_position(SUBJECT_SEAT, side);
        }
        self.client
            .step(&[(self.subject, Command::Attack(self.target))]);
        if self.target_hp() > 0. {
            self.step_until_hurt();
        }
    }

    fn flask_absorb_hits(&mut self, hits: [f32; 2]) {
        self.command(Command::ActivateHealingFlask {
            instance: STARTER_FLASK_INSTANCE,
        });
        // Two flask pulses land at ages 6 and 12 (0.3s cadence at 20 Hz) before
        // the first hit, then one more at age 18 before the second hit.
        for _ in 0..12 {
            self.client.step(&[]);
        }
        self.kill(hits[0]);
        for _ in 0..6 {
            self.client.step(&[]);
        }
        self.kill(hits[1]);
    }

    fn cast_stun_on_attacking_target(&mut self, slot: u8, x: f32, z: f32) {
        let origin = self.subject_position();
        let point = Position {
            x: origin.x + x,
            y: origin.y + z,
        };
        // Place the enemy observer within sight of both heroes.
        {
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(
                ENEMY_SEAT,
                Position {
                    x: point.x + 2.,
                    y: point.y,
                },
            );
        }
        self.request_point_cast(ability_slot(slot), point);
        // Let the target wind up a basic attack just before Core Collapse lands
        // so the stun triggers `0x043C CancelAbility`.
        let target = self.target;
        let subject = self.subject;
        for _ in 0..7 {
            self.client.step(&[]);
        }
        // Keep the target inside the Core Collapse blast radius while winding up.
        {
            let mut room = self.client.room.lock().unwrap();
            room.world.entities.set_position(
                SUBJECT_SEAT,
                Position {
                    x: point.x - 1.5,
                    y: point.y,
                },
            );
            room.world.entities.set_position(TARGET_SEAT, point);
        }
        self.client.step(&[(target, Command::Attack(subject))]);
    }

    fn kill_camp(&mut self, hp: f32) {
        let target = self.target_index();
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let pos = entities.position(target);
            entities.set_position(SUBJECT_SEAT, pos);
            entities.set_hp(target, hp);
            entities.set_hp(SUBJECT_SEAT, 500.);
            entities.set_energy(SUBJECT_SEAT, 100.);
        }
        self.client
            .step(&[(self.subject, Command::Attack(self.target))]);
        for _ in 0..ATTACK_LIMIT_TICKS {
            if self.target_hp() <= 0. {
                return;
            }
            self.client.step(&[]);
        }
        panic!("camp target did not die");
    }

    fn place_at_outer_turret(&mut self) {
        let (outer, inner, outer_pos) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = entities[self.subject_seat].team;
            let mut towers: Vec<usize> = (0..entities.len())
                .filter(|&index| {
                    entities[index].kind == Kind::Tower
                        && entities[index].team != team
                        && entities.hp(index) > 0.
                })
                .collect();
            towers.sort_by(|&a, &b| {
                entities
                    .position(a)
                    .x
                    .abs()
                    .total_cmp(&entities.position(b).x.abs())
            });
            assert!(towers.len() >= 2, "expected outer and inner enemy turrets");
            (
                entities[towers[0]].id,
                entities[towers[1]].id,
                entities.position(towers[0]),
            )
        };
        self.target = outer;
        self.next_target = Some(inner);
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            entities.set_position(
                self.subject_seat,
                Position {
                    x: outer_pos.x - CLOSE_RANGE * outer_pos.x.signum(),
                    y: outer_pos.y,
                },
            );
        }
    }

    fn destroy_outer_turret(&mut self) {
        self.place_at_outer_turret();
        let target = self.target_index();
        self.client
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_hp(target, 1.);
        self.client
            .step(&[(self.subject, Command::Attack(self.target))]);
        if self.target_hp() > 0. {
            self.step_until_hurt();
        }
    }

    fn cast_idris_shimmer_on_ally_and_leap(&mut self, x: f32, z: f32) {
        let ally = self.ally;
        self.command(Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Entity(ally),
        });
        // Wait for attachment + leap modal window (IdrisCAttachedLeapModal = 835).
        for _ in 0..15 {
            self.client.step(&[]);
        }
        let origin = self.subject_position();
        self.command(Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position {
                x: origin.x + x,
                y: origin.y + z,
            }),
        });
    }

    fn reim_fortify_and_take_hit(&mut self, _incoming_damage: f32) {
        self.command(Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
        });
        for _ in 0..2 {
            self.client.step(&[]);
        }
        let subject = self.subject;
        let attacker = self.target;
        self.client.step(&[(attacker, Command::Attack(subject))]);
    }

    fn cast_lyra_sigil_on_allies(&mut self, x: f32, z: f32) {
        let origin = self.subject_position();
        let point = Position {
            x: origin.x + x,
            y: origin.y + z,
        };
        self.request_point_cast(AbilitySlot::A, point);
    }

    fn tony_jawbreaker_punch(&mut self) {
        self.command(Command::Attack(self.target));
    }

    /// Run the action and return the index of the first recorded tick it owns.
    fn act(&mut self, fixture: &MicroTraceFixture) -> usize {
        let mode = fixture.mode;
        let action = fixture.action;
        let mut start = self.client.history.len();
        match action {
            MicroAction::FishFoodInterrupt {
                coordinates: [x, height, y],
                ..
            } => {
                self.request_point_cast_at(AbilitySlot::A, Position { x, y }, height);
            }
            MicroAction::BuyItem { item_id } => {
                self.buy(item_id);
            }
            MicroAction::BuyAndActivate { item_id } => {
                self.buy(item_id);
                self.activate(item_id);
            }
            MicroAction::BuyThree {
                items: [first, second, third],
            } => {
                self.buy(first);
                self.buy_after_one_second(second);
                self.buy_after_one_second(third);
            }
            MicroAction::BuyPair { first, second } => {
                self.buy(first);
                self.buy_after_one_second(second);
            }
            MicroAction::SellThenBuy { sold, bought } => {
                self.sell(sold);
                self.buy_after_one_second(bought);
            }
            MicroAction::ChargersThenFountain { delay_ticks } => {
                self.activate_pair(
                    HALCYON_CHARGERS_ITEM_TEMPLATE,
                    FOUNTAIN_ITEM_TEMPLATE,
                    delay_ticks,
                );
            }
            MicroAction::ReapUntilExpiry => self.command(Command::Attack(self.target)),
            MicroAction::DeployThenFlare {
                first,
                second,
                y_bits,
                delay_ticks,
            } => {
                let origin = self.subject_position();
                if first == STARTER_SCOUT_CAM_INSTANCE {
                    self.activate_point(
                        first,
                        Position {
                            x: origin.x + 2.,
                            ..origin
                        },
                    );
                } else {
                    self.activate(first);
                }
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                let request = ItemAction::VectorRequest {
                    vector_bits: [(origin.x + 6.).to_bits(), y_bits, origin.y.to_bits()],
                    argument: self.held_instance(second),
                    suffix: &[],
                };
                self.request_item(request.to_message().unwrap());
            }
            MicroAction::ActivatePair {
                first,
                second,
                delay_ticks,
            } => {
                self.activate_pair(first, second, delay_ticks);
            }
            MicroAction::ActivateThenCast {
                item_id,
                slot,
                delay_ticks,
            } => {
                self.activate(item_id);
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                self.command(Command::Cast {
                    slot: ability_slot(slot),
                    target: CastTarget::SelfCast,
                });
            }
            MicroAction::SellItem { item_id } => self.sell(item_id),
            MicroAction::ActivateItem {
                item_id: STARTER_FLASK_INSTANCE,
                instance: None,
            } => self.command(Command::ActivateHealingFlask {
                instance: STARTER_FLASK_INSTANCE,
            }),
            MicroAction::ActivateItem {
                item_id,
                instance: None,
            } => self.activate(item_id),
            MicroAction::ActivateItem {
                item_id,
                instance: Some(instance),
            } => {
                let kind = BasicItem::from_template(item_id).unwrap();
                assert!(
                    self.client.room.lock().unwrap().world.entities[self.subject_seat]
                        .inventory
                        .iter()
                        .any(|item| item.kind == kind && item.instance == instance)
                );
                self.activate_instance(instance);
            }
            MicroAction::ActivatePointItem { item_id, x, z } => {
                let origin = self.subject_position();
                self.activate_point(
                    item_id,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    },
                );
            }
            MicroAction::AmaelReturnAfterPunch { x, z } => {
                let origin = self.subject_position();
                self.request_point_cast(
                    AbilitySlot::B,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    },
                );
            }
            MicroAction::BaronMortarThenAttack {
                coordinates,
                delay_ticks,
            } => {
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .command_cast_point(self.subject, AbilitySlot::A, coordinates)
                    .unwrap();
                for _ in 0..delay_ticks {
                    self.client.step(&[]);
                }
                self.command(Command::Attack(self.target));
            }
            MicroAction::CastPointAbility {
                slot,
                x,
                z,
                automated,
                absolute,
                y_bits,
                ..
            } => {
                let origin = self.subject_position();
                let point = if absolute {
                    Position { x, y: z }
                } else {
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    }
                };
                let slot = ability_slot(slot);
                match mode {
                    MicroMode::Aral if fixture.pre_state.flask_during_cast => {
                        self.queue_point_cast(
                            self.primary_selector(slot),
                            point,
                            y_bits.map_or(-0., f32::from_bits),
                        );
                        self.client.step(&[]);
                        self.command(Command::ActivateHealingFlask {
                            instance: STARTER_FLASK_INSTANCE,
                        });
                    }
                    MicroMode::Aral if automated => {
                        self.client.room.lock().unwrap().world.entities[SUBJECT_SEAT].bot = true;
                        self.command(Command::Cast {
                            slot,
                            target: CastTarget::Point(point),
                        });
                    }
                    MicroMode::Aral => {
                        self.request_point_cast_at(slot, point, y_bits.map_or(-0., f32::from_bits))
                    }
                    // The other heroes of a solo match are bots.
                    MicroMode::Rise5v5Solo => self.command(Command::Cast {
                        slot,
                        target: CastTarget::Point(point),
                    }),
                }
            }
            MicroAction::CastTargetAbility { slot, .. } => {
                let slot = ability_slot(slot);
                match mode {
                    MicroMode::Aral => self.request_target_cast(slot, self.target),
                    MicroMode::Rise5v5Solo => {
                        let target = CastTarget::Entity(self.target);
                        self.command(Command::Cast { slot, target });
                    }
                }
            }
            MicroAction::CastAllyAbility { slot } => {
                let ally = self.ally;
                self.command(Command::Cast {
                    slot: ability_slot(slot),
                    target: CastTarget::Entity(ally),
                });
            }
            MicroAction::CastSelfAbility { slot, .. } => self.command(Command::Cast {
                slot: ability_slot(slot),
                target: CastTarget::SelfCast,
            }),
            MicroAction::BasicAttack
            | MicroAction::AttackFromRest
            | MicroAction::SoloContact { .. } => self.command(Command::Attack(self.target)),
            MicroAction::AttackThenRetreat { delay_ticks } => {
                self.command(Command::Attack(self.target));
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                self.walk_back();
            }
            MicroAction::Skedaddle => {
                self.request_target_cast(AbilitySlot::B, u32::MAX);
                self.command(Command::Attack(self.target));
            }
            MicroAction::RedMist { cancel_ticks, .. } => {
                self.request_target_cast(AbilitySlot::C, u32::MAX);
                if let Some(delay) = cancel_ticks {
                    for _ in 1..delay {
                        self.client.step(&[]);
                    }
                    let slots =
                        halcyon_data::lookup_hero_ability_slots(EntityTemplate::Rona).unwrap();
                    let selector = (0..=u8::MAX)
                        .find(|&key| {
                            slots.entry(key).is_some_and(|entry| {
                                entry.ability_id == "Ability__Rona__CancelWhirlwind"
                            })
                        })
                        .unwrap();
                    let cancel = RequestTargetAbilityBody {
                        target: u32::MAX,
                        selector,
                    }
                    .encode_padded();
                    self.client
                        .room
                        .lock()
                        .unwrap()
                        .receive(SUBJECT_SEAT, 0, cancel)
                        .unwrap();
                    self.client.step(&[]);
                }
            }
            MicroAction::SkyeVolleyThenStrike { delay_ticks } => {
                let aim = self
                    .client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .position(TARGET_SEAT);
                self.request_point_cast(AbilitySlot::C, aim);
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                self.walk_back();
                self.request_point_cast(AbilitySlot::B, aim);
            }
            MicroAction::StartRecall => self.command(Command::Recall),
            MicroAction::CompleteRecall => return self.complete_recall(),
            MicroAction::DealLethalDamage { damage } => self.kill(damage),
            MicroAction::IncomeTick | MicroAction::OpposingSeries => self.client.step(&[]),
            MicroAction::GrantXp { amount, learn } => {
                let events = self
                    .client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .award_mode_pace(0, amount);
                self.publish(events);
                if let Some(slot) = learn {
                    self.command(Command::Learn(ability_slot(slot)));
                }
            }
            MicroAction::TurretAttack => self.turret_attack(),
            MicroAction::TurretKillMinion => {
                let target = self.target_index();
                self.client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .entities
                    .set_hp(target, 1.);
                self.turret_attack();
            }
            MicroAction::TurretAggroSwitchToHero => self.turret_aggro_switch_to_hero(),
            MicroAction::KillHeroWithTwoAssists | MicroAction::KillHeroWithOneAssist => {
                self.command(Command::Attack(self.target))
            }
            MicroAction::TripleTapWave => {
                self.request_point_cast(AbilitySlot::A, Position { x: 6., y: 0. })
            }
            MicroAction::ChainWave => self.command(Command::Attack(self.target)),
            MicroAction::CrossFog => self.cross_fog(false),
            MicroAction::ReenterSight => self.cross_fog(true),
            MicroAction::KillLaneMinion
            | MicroAction::KillTankMinion
            | MicroAction::KillLeadMinion
            | MicroAction::KillRangedMinion
            | MicroAction::KillSiegeMinion => {
                self.kill_lane_minion(fixture.pre_state.target_hp.unwrap_or(1.))
            }
            MicroAction::OpeningRanks { slots: [slot, ..] }
            | MicroAction::LearnAbility { slot } => {
                self.command(Command::Learn(ability_slot(slot)))
            }
            MicroAction::FlaskAbsorbHits { hits } => self.flask_absorb_hits(hits),
            MicroAction::CastStunOnAttackingTarget { slot, x, z } => {
                self.cast_stun_on_attacking_target(slot, x, z)
            }
            MicroAction::KillHealingTreant
            | MicroAction::KillGoldTreant
            | MicroAction::KillCrystalTreant
            | MicroAction::KillBigBear
            | MicroAction::KillSmallBear => {
                self.kill_camp(fixture.pre_state.target_hp.unwrap_or(1.))
            }
            MicroAction::EnterBaseShop => {
                let base = self.base_position;
                {
                    let mut room = self.client.room.lock().unwrap();
                    room.world.entities.set_position(SUBJECT_SEAT, base);
                }
                self.client.step(&[]);
            }
            MicroAction::ExitBaseShop => {
                {
                    let mut room = self.client.room.lock().unwrap();
                    room.world
                        .entities
                        .set_position(SUBJECT_SEAT, Position { x: 0., y: 0. });
                }
                self.client.step(&[]);
            }
            MicroAction::CastVaryaArcSecondDash { x, z } => {
                let origin = self.subject_position();
                self.command(Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    }),
                });
            }
            MicroAction::LanceCombatRollStrike
            | MicroAction::RingoTwirlingSilverAttack
            | MicroAction::StormguardHitBigBear => {
                self.command(Command::Attack(self.target));
            }
            MicroAction::DestroyEnemyScoutCam => {
                self.command(Command::HitScoutCam {
                    device: self.target,
                });
            }
            MicroAction::CastReimChillWindsRoot => {
                self.command(Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                });
            }
            MicroAction::DestroyVainTurret
            | MicroAction::DestroyLastVainTurret
            | MicroAction::DestroyLastLaneTurret => {
                self.client
                    .step(&[(self.subject, Command::Attack(self.target))]);
                if self.target_hp() > 0. {
                    self.step_until_hurt();
                }
            }
            MicroAction::CastLanceGythianWallStun { x, z } => {
                let origin = self.subject_position();
                let point = Position {
                    x: origin.x + x,
                    y: origin.y + z,
                };
                self.request_point_cast(AbilitySlot::B, point);
                let target = self.target;
                let subject = self.subject;
                self.client.step(&[(target, Command::Attack(subject))]);
            }
            MicroAction::AlphaCompleteReboot => {
                self.client.step(&[]);
            }
            MicroAction::CastReimValkyrieDetonate { x, z } => {
                let origin = self.subject_position();
                let point = Position {
                    x: origin.x + x,
                    y: origin.y + z,
                };
                self.request_point_cast(AbilitySlot::C, point);
                let target = self.target;
                let subject = self.subject;
                // Wait just before the 1.25s center blast so the target's attack windup is active.
                for _ in 0..22 {
                    self.client.step(&[]);
                }
                self.client.step(&[(target, Command::Attack(subject))]);
            }
            MicroAction::DestroyOuterTurret | MicroAction::DestroyMiddleTurret => {
                self.destroy_outer_turret()
            }
            MicroAction::CastIdrisShimmerOnAllyAndLeap { x, z } => {
                self.cast_idris_shimmer_on_ally_and_leap(x, z)
            }
            MicroAction::ReimFortifyAndTakeHit { incoming_damage } => {
                self.reim_fortify_and_take_hit(incoming_damage)
            }
            MicroAction::CastLyraSigilOnAllies { x, z } => self.cast_lyra_sigil_on_allies(x, z),
            MicroAction::TonyJawbreakerPunch => self.tony_jawbreaker_punch(),
            MicroAction::SprintThenScout { delay_ticks } => {
                self.activate(SPRINT_BOOTS_ITEM_TEMPLATE);
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                let mut aim = self.subject_position();
                aim.x += 3.;
                self.activate_point(STARTER_SCOUT_CAM_INSTANCE, aim);
            }
            MicroAction::EarlyArcRecursion {
                delay_ticks,
                y_bits,
            } => {
                self.request_target_cast(AbilitySlot::B, u32::MAX);
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                let mut aim = self.subject_position();
                aim.x += 3.;
                let selector = halcyon_data::lookup_hero_ability_slots(EntityTemplate::Varya)
                    .unwrap()
                    .index_of("Ability__Varya__B_Move")
                    .unwrap();
                self.queue_point_cast(selector, aim, f32::from_bits(y_bits));
                self.client.step(&[]);
            }
            MicroAction::SprintQuickDraw { delay_ticks } => {
                self.activate(SPRINT_BOOTS_ITEM_TEMPLATE);
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                let mut aim = self.subject_position();
                aim.x += 8.;
                self.request_point_cast_at(AbilitySlot::A, aim, 0.);
            }
            MicroAction::CastCaineQuickDraw { x, z } => {
                let origin = self.subject_position();
                self.request_point_cast(
                    AbilitySlot::A,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    },
                );
            }
            MicroAction::CastCaineLockAndLoad { x, z } => {
                let origin = self.subject_position();
                self.request_point_cast(
                    AbilitySlot::C,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    },
                );
            }
            MicroAction::CastGlaiveBloodsongWithStack => self.command(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            }),
            MicroAction::CastVaryaArcDash { x, z } => {
                let origin = self.subject_position();
                self.command(Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    }),
                });
            }
            MicroAction::CastAmaelSuperPunchRelease { x, z, .. } => {
                let origin = self.subject_position();
                self.command(Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    }),
                });
            }
            MicroAction::CastInaraSpiritWalkDash { x, z } => {
                let origin = self.subject_position();
                self.command(Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    }),
                });
            }
            MicroAction::CastVaryaQuickSpear { x, z } => {
                let origin = self.subject_position();
                self.request_point_cast(
                    AbilitySlot::A,
                    Position {
                        x: origin.x + x,
                        y: origin.y + z,
                    },
                );
            }
            MicroAction::CastLyraSigilDetonate { .. } => self.command(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            }),
            MicroAction::YlvaTetherThenFang { delay_ticks } => {
                self.command(Command::Attack(self.target));
                for _ in 1..delay_ticks {
                    self.client.step(&[]);
                }
                self.request_target_cast(AbilitySlot::B, self.target);
            }
            MicroAction::CastYlvaShatteredFang => {
                self.request_target_cast(AbilitySlot::B, self.target);
            }
            MicroAction::CastGlaiveAfterburnPunt
            | MicroAction::RingoDoubleDownAttack
            | MicroAction::TonyJawbreakerPunch3
            | MicroAction::TonyFinishCrystalTreant
            | MicroAction::CaineFireLastRound
            | MicroAction::CastYlvaTetherRelease { .. }
            | MicroAction::GlaiveBloodsongAttack => {
                self.command(Command::Attack(self.target));
            }
            MicroAction::AdvanceToRespawn => {
                self.kill(f32::MAX);
                // Alpha's first lethal hit opens her alternate pool.
                if matches!(
                    self.client
                        .room
                        .lock()
                        .unwrap()
                        .world
                        .alpha_reboot_timer(self.subject),
                    Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                ) {
                    self.kill(f32::MAX);
                }
                for _ in 0..RESPAWN_LIMIT_TICKS {
                    start = self.client.history.len();
                    self.client.step(&[]);
                    if self
                        .client
                        .room
                        .lock()
                        .unwrap()
                        .world
                        .entities
                        .hp(self.subject_seat)
                        > 0.
                    {
                        return start;
                    }
                }
                panic!("the subject did not respawn");
            }
        }
        start
    }

    /// Channel a recall and return the index of the tick that lands it.
    fn complete_recall(&mut self) -> usize {
        self.command(Command::Recall);
        // The landing removes the channel buffs by instance only.
        self.packets_since(0);
        let actor = Some(u32::from(wire_id(self.subject)));
        for _ in 0..RECALL_LIMIT_TICKS {
            let start = self.client.history.len();
            self.client.step(&[]);
            let (_, landed) = &self.client.history[start];
            if landed
                .iter()
                .any(|message| message.is(Opcode::TeleportTo) && word(&message.body, 0) == actor)
            {
                return start;
            }
        }
        panic!("the subject did not finish the recall");
    }

    fn activate_pair(&mut self, first: u32, second: u32, delay_ticks: u64) {
        if first == STARTER_FLASK_INSTANCE {
            self.command(Command::ActivateHealingFlask { instance: first });
        } else {
            self.activate(first);
        }
        for _ in 1..delay_ticks {
            self.client.step(&[]);
        }
        self.activate(second);
    }

    /// Decode what the viewer received. The subject's client is read from one
    /// recorded tick onwards, an observer's since the previous call.
    fn packets_since(&mut self, start: usize) -> Vec<ActualPacket> {
        let mut roles = vec![
            (u32::from(wire_id(self.subject)), ActorRoleOnWire::Subject),
            (u32::from(wire_id(self.ally)), ActorRoleOnWire::Ally),
            (u32::from(wire_id(self.ally2)), ActorRoleOnWire::Ally2),
            (u32::from(wire_id(self.target)), ActorRoleOnWire::Target),
            (u32::from(wire_id(self.target2)), ActorRoleOnWire::Target2),
        ];
        if let Some(next_target) = self.next_target {
            roles.push((u32::from(wire_id(next_target)), ActorRoleOnWire::NextTarget));
        }
        let received = match &mut self.observer {
            Some(observer) => observer.drain(),
            None => self.client.history[start..]
                .iter()
                .flat_map(|(_, batch)| batch.iter().cloned())
                .collect(),
        };
        let mut packets = Vec::new();
        for message in &received {
            let detail = if message.is(Opcode::ActorDeath)
                && halcyon_protocol::DeathBody::read_body(&message.body)
                    .unwrap()
                    .source
                    == u32::from(wire_id(self.subject))
            {
                PacketDetail::SubjectKill
            } else {
                decode(message, &mut self.definitions)
            };
            let actor = if message.is(Opcode::MoveTo) {
                let route = halcyon_protocol::MoveToBody::read_body(&message.body).unwrap();
                let seat = self.observer.as_ref().map_or(SUBJECT_SEAT, |o| o.seat);
                let room = self.client.room.lock().unwrap();
                room.scene_views[seat]
                    .registered(self.target, route.selector)
                    .then_some(u32::from(wire_id(self.target)))
            } else if let Some(template) = self.child_template
                && message.is(Opcode::EntitySpawn)
                && word(&message.body, 0)
                    .is_some_and(|id| id == template || self.second_child_template == Some(id))
            {
                let (spawn, _) =
                    halcyon_protocol::EntitySpawnBody::read_padded(&message.body).unwrap();
                roles.push((spawn.actor, ActorRoleOnWire::Child));
                Some(spawn.actor)
            } else {
                word(&message.body, 0)
            };
            let role = roles
                .iter()
                .find(|(id, _)| Some(*id) == actor)
                .map(|&(_, role)| role)
                .or_else(|| {
                    matches!(
                        message.known_opcode(),
                        Some(
                            Opcode::EntitySpawn
                                | Opcode::FireProjectile
                                | Opcode::FirePointProjectile
                                | Opcode::FireDirectedProjectile
                                | Opcode::DetonateProjectile
                                | Opcode::AutoOrbit
                                | Opcode::CancelAutoOrbit
                                | Opcode::CreateZoneOfControl
                                | Opcode::DestroyZoneOfControl
                        )
                    )
                    .then_some(ActorRoleOnWire::Other)
                });
            if let (Some(opcode), Some(actor)) = (message.known_opcode(), role) {
                let buff_source =
                    matches!(opcode, Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended)
                        .then(|| word(&message.body, BUFF_SOURCE_OFFSET))
                        .flatten();
                let grant = buff_source.and_then(|_| match message.fields().ok()? {
                    Fields::BuffApplication(b) => Some(b),
                    _ => None,
                });
                let change = ResourceChange::read(message);
                packets.push(ActualPacket {
                    opcode,
                    actor,
                    detail,
                    buff_source,
                    impact_source: (opcode == Opcode::HealthImpact)
                        .then(|| ImpactBody::read_body(&message.body).unwrap().source),
                    resource_flags: change.map(|r| r.flags),
                    resource_mode: change.map(|r| r.set_mode),
                    item_instance: match opcode {
                        Opcode::ItemGrant => ItemGrantBody::read_exact_or_padded(&message.body)
                            .ok()
                            .map(|g| g.instance),
                        Opcode::ConsumeItem => {
                            halcyon_protocol::ConsumeItemBody::read_exact_or_padded(&message.body)
                                .ok()
                                .map(|c| c.instance)
                        }
                        Opcode::ItemActivated | Opcode::SellItem => match message.fields() {
                            Ok(Fields::Live(halcyon_protocol::LiveFields::Item(
                                ItemAction::Activation { instance, .. }
                                | ItemAction::Sell { instance, .. },
                            ))) => Some(instance),
                            _ => None,
                        },
                        _ => None,
                    },
                    grant_words: grant.and_then(|g| g.extras.map(|x| x.words)),
                    grant_stacks: grant.and_then(|g| g.extras.map(|x| x.stacks)),
                    duration_bits: grant.map(|g| g.prefix.duration_bits),
                    instance: if buff_source.is_some() {
                        word(&message.body, BUFF_INSTANCE_OFFSET)
                    } else {
                        message
                            .buff_mutation()
                            .map(|m| m.instance)
                            .or_else(|| message.buff_stack().map(|m| m.instance))
                    },
                });
            }
        }
        packets
    }
}

fn ability_slot(slot: u8) -> AbilitySlot {
    match slot {
        0 => AbilitySlot::A,
        1 => AbilitySlot::B,
        2 => AbilitySlot::C,
        _ => panic!("no ability slot {slot}"),
    }
}

fn decode(message: &Message, definitions: &mut BTreeMap<u32, u16>) -> PacketDetail {
    let body = &message.body;
    let detail =
        match message.known_opcode() {
            Some(Opcode::AutoMoveTo) => message
                .forced_move()
                .filter(|m| m.mode == halcyon_protocol::ForcedMoveMode::Dash)
                .map(|m| PacketDetail::Dash {
                    speed: m.speed.to_bits(),
                    destination: m.destination.map(f32::to_bits),
                }),
            Some(Opcode::ActorRespawn) => halcyon_protocol::ActorRespawnBody::read_body(body)
                .ok()
                .map(|r| PacketDetail::Respawn {
                    bits: r.position.map(f32::to_bits),
                }),
            Some(Opcode::ItemActivated) => match message.fields() {
                Ok(Fields::Live(halcyon_protocol::LiveFields::Item(ItemAction::Activation {
                    target_word: u32::MAX,
                    coordinate_bits: [0, 0],
                    mode: halcyon_protocol::ItemActivationMode::Untargeted,
                    ..
                }))) => Some(PacketDetail::UntargetedActivation),
                Ok(Fields::Live(halcyon_protocol::LiveFields::Item(ItemAction::Activation {
                    target_word: u32::MAX,
                    coordinate_bits,
                    mode: halcyon_protocol::ItemActivationMode::Position,
                    ..
                }))) => Some(PacketDetail::Coordinates {
                    bits: coordinate_bits,
                }),
                _ => None,
            },
            Some(Opcode::MoveTo) => halcyon_protocol::MoveToBody::read_body(body).ok().map(|p| {
                PacketDetail::Coordinates {
                    bits: [p.x.to_bits(), p.y.to_bits()],
                }
            }),
            Some(Opcode::MoveToCorrection) => halcyon_protocol::PositionBody::read_body(body)
                .ok()
                .map(|p| PacketDetail::Coordinates {
                    bits: [p.x.to_bits(), p.y.to_bits()],
                }),
            Some(Opcode::ModifyActorResource) => {
                ResourceChange::read(message).map(|change| PacketDetail::Resource {
                    resource: change.index,
                    value: change.value,
                })
            }
            Some(Opcode::ModifyActorAttribute) => {
                AttributeChange::read(message).map(|change| PacketDetail::Attribute {
                    attr: change.index,
                    layer: change.layer,
                    value: change.value,
                })
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                let definition = half(body, BUFF_DEFINITION_OFFSET);
                if let (Some(instance), Some(definition)) =
                    (word(body, BUFF_INSTANCE_OFFSET), definition)
                {
                    definitions.insert(instance, definition);
                }
                Some(PacketDetail::Buff { definition })
            }
            Some(Opcode::CancelBuff | Opcode::TimeoutBuff) => Some(PacketDetail::Buff {
                definition: word(body, CANCEL_INSTANCE_OFFSET)
                    .and_then(|instance| definitions.get(&instance).copied()),
            }),
            Some(Opcode::BuyItem) => BuyItemBody::read_exact_or_padded(body)
                .ok()
                .map(|buy| PacketDetail::Item { item_id: buy.item }),
            Some(Opcode::ItemGrant) => {
                ItemGrantBody::read_exact_or_padded(body)
                    .ok()
                    .map(|grant| PacketDetail::Item {
                        item_id: grant.item,
                    })
            }
            Some(Opcode::LevelUp) => {
                LevelUpBody::read_exact_or_padded(body)
                    .ok()
                    .map(|level| PacketDetail::Level {
                        delta: level.operand,
                    })
            }
            Some(Opcode::ModifyVisibility) => {
                VisibilityBody::read_body(body)
                    .ok()
                    .map(|change| PacketDetail::Visibility {
                        state: change.masks[0],
                    })
            }
            Some(Opcode::OverrideAbility) => OverrideAbilityBody::read_exact_or_padded(body)
                .ok()
                .map(|change| PacketDetail::Override {
                    selector: change.key,
                    ability: change.replacement,
                }),
            Some(Opcode::GrantAbility) => {
                GrantAbilityBody::read_exact_or_padded(body)
                    .ok()
                    .map(|grant| PacketDetail::AbilityGrant {
                        slot: grant.operand,
                    })
            }
            Some(Opcode::HealthImpact) => {
                ImpactBody::read_body(body)
                    .ok()
                    .map(|impact| PacketDetail::HealthImpact {
                        amount: impact.operand,
                        presentation: impact.word,
                        flags: [impact.byte, impact.flag],
                    })
            }
            Some(Opcode::ModifyCooldown) => ModifyCooldownBody::read_exact_or_padded(body)
                .ok()
                .map(|cd| PacketDetail::Cooldown {
                    key: cd.key,
                    value: cd.value,
                    mode: cd.mode,
                }),
            Some(Opcode::CancelAbility) => {
                halcyon_protocol::CancelAbilityBody::read_exact_or_padded(body)
                    .ok()
                    .map(|cancel| PacketDetail::CancelAbility {
                        reference: cancel.reference,
                        cancel_shared: cancel.cancel_shared,
                        is_item: cancel.is_item,
                    })
            }
            Some(Opcode::DecrementBuffStack) => DecrementBuffStackBody::read_exact_or_padded(body)
                .ok()
                .map(|stack| PacketDetail::BuffStack { count: stack.count }),
            Some(Opcode::PlayTargetAbility) => PlayTargetAbilityBody::read_exact_or_padded(body)
                .ok()
                .map(|play| PacketDetail::TargetPlay {
                    target: play.target,
                    selector: play.selector,
                }),
            Some(Opcode::PlayPointAbility) => PlayPointAbilityBody::read_exact_or_padded(body)
                .ok()
                .map(|play| PacketDetail::PointPlay {
                    selector: play.selector,
                    xz_bits: [play.coordinates[0].to_bits(), play.coordinates[2].to_bits()],
                    y_bits: play.coordinates[1].to_bits(),
                }),
            Some(Opcode::FirePointProjectile) => match message.fields() {
                Ok(Fields::Projectile(ProjectileAction::FirePoint(fire))) => {
                    Some(PacketDetail::PointLaunch {
                        operand: fire.operand,
                        y_bits: fire.values[1].to_bits(),
                    })
                }
                _ => None,
            },
            Some(Opcode::ModifyBuffDuration) => {
                message.buff_mutation().and_then(|m| match m.change {
                    halcyon_protocol::BuffChange::Duration(seconds) => {
                        Some(PacketDetail::BuffDuration { seconds })
                    }
                    _ => None,
                })
            }
            Some(Opcode::ModifyBuffStack) => message
                .buff_stack()
                .map(|stack| PacketDetail::BuffStack { count: stack.count }),
            Some(Opcode::CreateZoneOfControl) => {
                message.zone_action().and_then(|action| match action {
                    ZoneAction::Create {
                        parameters, flag, ..
                    } => Some(PacketDetail::Zone {
                        radius: f32::from_bits(parameters[0]),
                        flag,
                    }),
                    ZoneAction::Rectangle { .. } | ZoneAction::Destroy { .. } => None,
                })
            }
            Some(Opcode::AutoActorBounce) => {
                ActorBounceBody::read_exact_or_padded(body)
                    .ok()
                    .map(|bounce| PacketDetail::Bounce {
                        height: bounce.height,
                        duration: bounce.duration,
                        enabled: bounce.enabled,
                    })
            }
            Some(Opcode::EntitySpawn) => {
                EntitySpawnBody::read_padded(body).ok().map(|(spawn, _)| {
                    PacketDetail::EntitySpawn {
                        template: spawn.template,
                    }
                })
            }
            Some(Opcode::FireProjectile) => match message.fields() {
                Ok(Fields::Projectile(ProjectileAction::FireTracked(fire))) => {
                    Some(PacketDetail::Projectile {
                        operand: fire.operand,
                    })
                }
                _ => None,
            },
            Some(Opcode::FireDirectedProjectile) => match message.fields() {
                Ok(Fields::Projectile(ProjectileAction::FireDirected(fire))) => {
                    Some(PacketDetail::Projectile {
                        operand: fire.operand,
                    })
                }
                _ => None,
            },
            _ => None,
        };
    detail.unwrap_or(PacketDetail::Opaque)
}

fn load(id: &str) -> MicroTraceFixture {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let relative = format!("tests/fixtures/micro_traces/{id}.json");
    let workspace = root.join("../..").join(&relative);
    let path = if workspace.is_file() {
        workspace
    } else {
        root.join(relative)
    };
    let source = std::fs::read_to_string(&path).unwrap();
    let fixture: MicroTraceFixture = serde_json::from_str(&source).unwrap();
    assert_eq!(fixture.id, id);
    fixture
}

fn run_action(fixture: &MicroTraceFixture) -> (Replay, usize) {
    let mut replay = Replay::open(fixture);
    let _target_client = matches!(fixture.action, MicroAction::FishFoodInterrupt { .. })
        .then(|| Observer::join(&replay.client, TARGET_SEAT));
    replay.prepare(fixture);
    if fixture.pre_state.rose_chain.is_some() {
        replay.client.wire_history = Some(Vec::new());
    }
    let start = replay.act(fixture);
    for tick in 1..fixture.step_ticks {
        if let Some(chain) = &fixture.pre_state.rose_chain {
            chain.advance(&mut replay, tick);
        } else if let MicroAction::OpeningRanks { slots } = fixture.action {
            replay.command(Command::Learn(ability_slot(slots[tick as usize])));
        } else if let MicroAction::FishFoodInterrupt {
            destination: [x, y],
            ..
        } = fixture.action
        {
            match tick {
                10 => replay
                    .client
                    .step(&[(replay.target, Command::Attack(replay.ally))]),
                16 => {
                    let request = halcyon_protocol::MovePointRequestBody { x, y }.encode_padded();
                    let ack = replay
                        .client
                        .room
                        .lock()
                        .unwrap()
                        .receive(TARGET_SEAT, 0, request)
                        .unwrap();
                    assert!(ack.iter().any(|m| m.is(Opcode::MoveTo)));
                    replay.client.step(&[]);
                }
                _ => replay.client.step(&[]),
            }
        } else if matches!(
            fixture.action,
            MicroAction::ChainWave | MicroAction::TripleTapWave
        ) {
            replay.position_overlap();
            replay.client.step(&[]);
        } else if fixture.pre_state.attack_after_ticks == Some(tick) {
            replay.command(Command::Attack(replay.target));
        } else if let Some(turn) = fixture
            .pre_state
            .walk_during_cast
            .iter()
            .position(|&t| t == tick)
        {
            let mut goal = replay.subject_position();
            goal.x += if turn % 2 == 0 { -6. } else { 6. };
            replay.command(Command::MoveTo(goal));
        } else {
            replay.client.step(&[]);
        }
    }
    if let MicroAction::ActivatePointItem {
        item_id: STARTER_SCOUT_CAM_INSTANCE,
        ..
    } = fixture.action
    {
        let room = replay.client.room.lock().unwrap();
        replay.target = room
            .world
            .vision_devices()
            .find(|device| {
                device.owner == replay.subject
                    && device.kind == halcyon_sim::VisionDeviceKind::ScoutCam
            })
            .expect("subject deployed Scout Cam")
            .id;
    }
    (replay, start)
}

fn replay(fixture: &MicroTraceFixture) -> Vec<ActualPacket> {
    let (mut replay, start) = run_action(fixture);
    replay.packets_since(start)
}

/// Keep the real seat alive so the client oracle can seek or rejoin after a captured action.
pub(super) fn replay_client(id: &str) -> (Client, usize) {
    let (replay, start) = run_action(&load(id));
    (replay.client, start)
}

/// Stationary owner control for the Rise bot releases. Keep the same gear,
/// swing, and preparation time, but do not issue the bot's approach order.
pub(super) fn stationary_owner_control(id: &str) -> (Client, usize) {
    let mut fixture = load(id);
    assert!(matches!(fixture.mode, MicroMode::Rise5v5Solo));
    assert!(matches!(fixture.action, MicroAction::AttackFromRest));
    assert!(fixture.pre_state.subject_seat.take().is_some());
    fixture.viewer = Viewer::Subject;
    let (replay, start) = run_action(&fixture);
    (replay.client, start)
}

/// Pause a captured sequence before the next server tick for interruption tests.
pub(super) fn replay_client_until(id: &str, ticks: u64, purchases: &[u32]) -> (Client, usize) {
    let mut fixture = load(id);
    assert!(ticks <= fixture.step_ticks);
    fixture.step_ticks = ticks;
    fixture.pre_state.items.extend_from_slice(purchases);
    let (replay, start) = run_action(&fixture);
    (replay.client, start)
}

/// Inspect the teammate's rewritten release alongside the caster's checkpoint.
pub(super) fn witnessed_cast(id: &str) -> (Client, Vec<Message>) {
    let (mut replay, _) = run_action(&load(id));
    let witness = replay.observer.as_mut().unwrap().drain();
    (replay.client, witness)
}

/// Read the recording seat's messages when a private reply differs from the broadcast.
pub(super) fn replay_observer(id: &str) -> Vec<Message> {
    let (mut replay, _) = run_action(&load(id));
    replay.observer.as_mut().unwrap().drain()
}

fn assert_micro_trace(id: &str) {
    let fixture = load(id);
    if let Err(diff) = check(&fixture, &replay(&fixture)) {
        panic!("{diff}");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_buy_weapon_blade() {
    assert_micro_trace("aral_item_buy_weapon_blade");
}

#[tokio::test]
async fn micro_trace_aral_item_buy_flat_hp() {
    assert_micro_trace("aral_item_buy_flat_hp");
}

#[tokio::test]
async fn micro_trace_aral_cast_point_ability() {
    let fixture = load("aral_cast_point_ability");
    let actual = replay(&fixture);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let debits = actual
        .iter()
        .filter(|packet| {
            matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
        })
        .count();
    assert_eq!(debits, 1, "one cast is paid for once");
}

#[tokio::test]
async fn micro_trace_aral_level_up() {
    assert_micro_trace("aral_level_up");
}

#[tokio::test]
async fn micro_trace_aral_hero_death_clear() {
    let fixture = load("aral_hero_death_clear");
    for rule in &fixture.forbidden_opcodes {
        let flags = rule.definition.and_then(NativeBuffFlags::from_raw).unwrap();
        assert!(flags.cleared_by_death());
    }
    assert_micro_trace("aral_hero_death_clear");
}

#[tokio::test]
async fn micro_trace_aral_hero_respawn() {
    assert_micro_trace("aral_hero_respawn");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flask() {
    assert_micro_trace("aral_item_activate_flask");
}

#[tokio::test]
async fn micro_trace_rise_solo_level_up_and_cast() {
    assert_micro_trace("rise_solo_level_up_and_cast");
}

#[tokio::test]
async fn micro_trace_aral_item_sell_hourglass() {
    assert_micro_trace("aral_item_sell_hourglass");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_sprint_boots() {
    assert_micro_trace("aral_item_activate_sprint_boots");
}

#[tokio::test]
async fn micro_trace_aral_basic_attack_ringo() {
    assert_micro_trace("aral_basic_attack_ringo");
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_b_twirling_silver() {
    assert_micro_trace("aral_cast_ringo_b_twirling_silver");
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_a_impale() {
    assert_micro_trace("aral_cast_lance_a_impale");
}

#[tokio::test]
async fn micro_trace_aral_cast_celeste_a_heliogenesis() {
    assert_micro_trace("aral_cast_celeste_a_heliogenesis");
}

#[tokio::test]
async fn micro_trace_rise_solo_recall_start() {
    assert_micro_trace("rise_solo_recall_start");
}

#[tokio::test]
async fn micro_trace_rise_solo_recall_complete() {
    assert_micro_trace("rise_solo_recall_complete");
}

/// Replay a fixture, check it and return the packets for further assertions.
fn checked_replay(id: &str) -> Vec<ActualPacket> {
    let fixture = load(id);
    let actual = replay(&fixture);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    actual
}

#[tokio::test]
async fn micro_trace_aral_aoe_lance_b_gythian_wall_two_heroes() {
    let actual = checked_replay("aral_aoe_lance_b_gythian_wall_two_heroes");
    let count = |accepts: &dyn Fn(&ActualPacket) -> bool| {
        actual.iter().filter(|packet| accepts(packet)).count()
    };
    let debits = count(&|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
    });
    assert_eq!(debits, 1, "one cast is paid for once");
    for opcode in [Opcode::StopActor, Opcode::PlayPointAbility] {
        assert_eq!(
            count(&|packet| packet.actor == ActorRoleOnWire::Subject && packet.opcode == opcode),
            1,
            "{opcode:?} must occur once at cast start"
        );
    }
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let impacts =
            count(&|packet| packet.actor == role && packet.opcode == Opcode::HealthImpact);
        assert_eq!(impacts, 1, "{role:?} is hit once");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_activate_reflex_block() {
    assert_micro_trace("aral_item_activate_reflex_block");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_crystal_infusion() {
    assert_micro_trace("aral_item_activate_crystal_infusion");
}

#[tokio::test]
async fn micro_trace_aral_turret_shot_hero_ramp() {
    assert_micro_trace("aral_turret_shot_hero_ramp");
}

#[tokio::test]
async fn micro_trace_aral_fog_visibility_reveal_hide() {
    let actual = checked_replay("aral_fog_visibility_reveal_hide");
    let states: Vec<PacketDetail> = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::ModifyVisibility
        })
        .map(|packet| packet.detail)
        .collect();
    let expected = [1, 0].map(|state| PacketDetail::Visibility { state });
    assert_eq!(states, expected, "each crossing is announced once");
}

#[tokio::test]
async fn micro_trace_aral_hero_kill_bounty_gold() {
    use halcyon_protocol::ActorResource;

    let actual = checked_replay("aral_hero_kill_bounty_gold");
    // The fixture checks causal order. Also reject duplicate payouts and
    // require a single point per streak, with no assist on this solo kill.
    let mut rewards = Vec::new();
    for packet in actual {
        if let PacketDetail::Resource { resource, value } = packet.detail {
            let kind = ActorResource::from_raw(resource);
            if matches!(
                kind,
                ActorResource::SpendableGold
                    | ActorResource::KillStreak
                    | ActorResource::DeathStreak
                    | ActorResource::Assists
            ) {
                rewards.push((packet.actor, kind, value));
            }
        }
    }
    assert_eq!(
        rewards,
        [
            (ActorRoleOnWire::Target, ActorResource::DeathStreak, 1.),
            (ActorRoleOnWire::Subject, ActorResource::SpendableGold, 250.),
            (ActorRoleOnWire::Subject, ActorResource::KillStreak, 1.),
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_minion_kill_gold() {
    assert_micro_trace("aral_minion_kill_gold");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_override() {
    assert_micro_trace("rise_solo_tony_a_jawbreaker_override");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_fountain() {
    let actual = checked_replay("aral_item_activate_fountain");
    for role in [
        ActorRoleOnWire::Subject,
        ActorRoleOnWire::Ally,
        ActorRoleOnWire::Ally2,
    ] {
        let buff_grants = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(FOUNTAIN_BUFF),
                        }
            })
            .count();
        assert_eq!(
            buff_grants, 1,
            "{role:?} must receive Fountain buff (270) once"
        );
        let heals = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
            })
            .count();
        assert!(
            heals >= 1,
            "{role:?} must receive positive Fountain healing"
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_glaive_b() {
    let actual = checked_replay("aral_ability_learn_glaive_b");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.detail == PacketDetail::AbilityGrant { slot: 2 }
        })
        .count();
    assert_eq!(grants, 1, "Glaive B rank 1 emits a single 0x043A grant");
}

#[tokio::test]
async fn micro_trace_aral_flask_barrier_absorb_and_expire() {
    let actual = checked_replay("aral_flask_barrier_absorb_and_expire");
    let barrier_changes: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::Barrier =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        barrier_changes.len(),
        2,
        "expected initial barrier grant and single expiry reconciliation: {barrier_changes:?}"
    );
    assert!(
        (barrier_changes[0] - 220.).abs() <= FLOAT_TOLERANCE,
        "level 4 ARAL flask must grant +220 barrier, got {}",
        barrier_changes[0]
    );
    let expected_unspent = -(220. - 65.724 - 113.32);
    assert!(
        (barrier_changes[1] - expected_unspent).abs() <= 0.05,
        "unspent barrier reconciliation must equal {expected_unspent}, got {}",
        barrier_changes[1]
    );
    let damage_hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(damage_hits.len(), 2, "two hits must be absorbed on 0x041E");
}

#[tokio::test]
async fn micro_trace_aral_stun_celeste_b_core_collapse() {
    let fixture = load("aral_stun_celeste_b_core_collapse");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(stuns, 1, "Core Collapse applies Stunned (22) once");
    // Natural stun expiry must not emit CancelBuff; target regains mobility afterwards.
    let cancel_stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(cancel_stuns, 0, "natural stun expiry is timer-based");
    let target_before = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.position(TARGET_SEAT)
    };
    let target = run.target;
    run.client.step(&[(
        target,
        Command::MoveTo(Position {
            x: target_before.x + 4.,
            y: target_before.y,
        }),
    )]);
    for _ in 0..5 {
        run.client.step(&[]);
    }
    let target_after = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.position(TARGET_SEAT)
    };
    assert_ne!(
        target_after, target_before,
        "target must regain movement after stun expires"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_healing_treant_kill_orb() {
    let actual = checked_replay("rise_solo_healing_treant_kill_orb");
    let has_bounty_gold = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                && (value - 50.).abs() <= FLOAT_TOLERANCE)
    });
    assert!(has_bounty_gold, "Healing Treant kill must award +50 gold");
    let has_heal = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
    });
    assert!(
        has_heal,
        "Healing Treant orb landing must emit a positive HealthImpact heal"
    );
    let has_energy = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::Energy && value > 0.)
    });
    assert!(
        has_energy,
        "Healing Treant orb landing must emit positive Energy recovery"
    );
}

#[tokio::test]
async fn micro_trace_aral_aoe_reim_a_winter_spire_double_hit() {
    let actual = checked_replay("aral_aoe_reim_a_winter_spire_double_hit");
    let impacts: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        impacts.len(),
        2,
        "Winter Spire must hit twice (initial spire + delayed shatter): {impacts:?}"
    );
    let fortified: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::FortifiedHealth
                            && value > 0. =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        fortified.len(),
        2,
        "each Winter Spire hit must grant FortifiedHealth: {fortified:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_turret_destroy_team_gold() {
    let actual = checked_replay("aral_turret_destroy_team_gold");
    let payouts: Vec<(ActorRoleOnWire, f32)> = actual
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                    && (value - 300.).abs() <= FLOAT_TOLERANCE =>
            {
                Some((packet.actor, value))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        payouts,
        [
            (ActorRoleOnWire::Ally2, 300.),
            (ActorRoleOnWire::Ally, 300.),
            (ActorRoleOnWire::Subject, 300.),
        ],
        "outer turret fall pays +300 gold once per team hero in descending seat order"
    );
    let decrements = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::NextTarget
                && packet.opcode == Opcode::DecrementBuffStack
        })
        .count();
    assert_eq!(
        decrements, 1,
        "inner turret invulnerability stack decrements once"
    );
}

#[tokio::test]
async fn micro_trace_aral_dash_idris_a_shroudstep() {
    let fixture = load("aral_dash_idris_a_shroudstep");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let before = run.subject_position();
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Shroudstep emits a single 0x0403 AutoMoveTo");
    let after = run.subject_position();
    assert!(
        after.x > before.x + 1.,
        "Idris must displace along the dash vector: before={before:?} after={after:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_weapon_infusion() {
    let actual = checked_replay("aral_item_activate_weapon_infusion");
    let stacks: Vec<u32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::BuffStack { count } => Some(count),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        stacks,
        [7],
        "level 7 Weapon Infusion must emit 0x0443 stack=7"
    );
    let buffs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(WEAPON_INFUSION_BUFF),
                    }
        })
        .count();
    assert_eq!(buffs, 1, "Weapon Infusion applies buff 283 once");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_war_treads() {
    let actual = checked_replay("aral_item_activate_war_treads");
    let recipients: Vec<ActorRoleOnWire> = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(WAR_TREADS_BUFF),
                    }
        })
        .map(|packet| packet.actor)
        .collect();
    assert!(
        recipients.contains(&ActorRoleOnWire::Subject)
            && recipients.contains(&ActorRoleOnWire::Ally),
        "War Treads must apply buff 282 to both caster and nearby ally: {recipients:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_atlas_pauldron() {
    let actual = checked_replay("aral_item_activate_atlas_pauldron");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ATLAS_PAULDRON_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Atlas Pauldron applies debuff 295 once to target");
}

#[tokio::test]
async fn micro_trace_aral_dash_glaive_a_afterburn() {
    let actual = checked_replay("aral_dash_glaive_a_afterburn");
    let overrides = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::OverrideAbility
        })
        .count();
    assert_eq!(
        overrides, 3,
        "Afterburn must override all three basic attack selectors"
    );
    let has_windup = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && packet.opcode == Opcode::ApplyBuffCompact
            && packet.detail
                == PacketDetail::Buff {
                    definition: Some(GLAIVE_AFTERBURN_BUFF),
                }
    });
    assert!(has_windup, "Afterburn must grant knockback windup buff 408");
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_b_once_more() {
    let actual = checked_replay("aral_cast_caine_b_once_more");
    let resets: Vec<u32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Cooldown { key, value, .. } if value.abs() <= FLOAT_TOLERANCE => {
                        Some(key)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        resets.len(),
        2,
        "Once More must reset both A and C cooldowns to 0: {resets:?}"
    );
    let has_fast_cast = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && packet.opcode == Opcode::ApplyBuffCompact
            && packet.detail
                == PacketDetail::Buff {
                    definition: Some(CAINE_B_FAST_CAST_BUFF),
                }
    });
    assert!(has_fast_cast, "Once More must grant FastCast buff 1210");
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_a_charge() {
    let actual = checked_replay("aral_cast_amael_a_charge");
    let charged = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(AMAEL_CHARGED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        charged, 1,
        "Amael A must transition into Charged buff 1365 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_a_stormforged_spear() {
    let actual = checked_replay("aral_cast_varya_a_stormforged_spear");
    let impacts = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_A_IMPACT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        impacts, 1,
        "Stormforged Spear must apply Impact buff 966 once on hit"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_b_core_charge() {
    let actual = checked_replay("rise_solo_alpha_b_core_charge");
    for def in [ALPHA_OVERLOAD_BUFF, ALPHA_OVERLOAD_DEBUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Core Charge must apply overload buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_undead() {
    let actual = checked_replay("aral_alpha_reboot_undead");
    let undead = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ActorUndead
        })
        .count();
    assert_eq!(undead, 1, "lethal damage on Alpha emits 0x042F once");
    let rebooting = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_REBOOTING_BUFF),
                    }
        })
        .count();
    assert_eq!(
        rebooting, 1,
        "Alpha reboot must apply Rebooting buff 683 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_idris_c_shimmer_strike_orbit() {
    let actual = checked_replay("aral_idris_c_shimmer_strike_orbit");
    let orbits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoOrbit
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::CancelAutoOrbit
        })
        .count();
    assert_eq!(
        (orbits, cancels),
        (1, 1),
        "Shimmer Strike must emit one 0x0406 AutoOrbit and one 0x0407 CancelAutoOrbit"
    );
    for (role, def) in [
        (ActorRoleOnWire::Ally, IDRIS_SHIMMER_ALLY_BUFF),
        (ActorRoleOnWire::Subject, IDRIS_SHIMMER_HANDLER_BUFF),
        (ActorRoleOnWire::Subject, IDRIS_SHIMMER_ATTACHED_BUFF),
    ] {
        let applied = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(applied, 1, "expected buff {def} once on {role:?}");
    }
}

#[tokio::test]
async fn micro_trace_aral_lyra_b_bright_bulwark_zone() {
    let actual = checked_replay("aral_lyra_b_bright_bulwark_zone");
    let creates = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::CreateZoneOfControl)
        .count();
    let destroys = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DestroyZoneOfControl)
        .count();
    assert_eq!(
        (creates, destroys),
        (1, 1),
        "Mobile Bulwark must spawn and destroy exactly one 0x0421/0x0423 zone"
    );
}

#[tokio::test]
async fn micro_trace_aral_celeste_c_solar_storm_directed() {
    let actual = checked_replay("aral_celeste_c_solar_storm_directed");
    let fired = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FireDirectedProjectile)
        .count();
    let detonated = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DetonateProjectile)
        .count();
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(fired, 3, "rank 1 Solar Storm fires 3 directed stars");
    assert_eq!(hits.len(), 3, "all 3 stars must hit target: {hits:?}");
    assert_eq!(
        detonated, 2,
        "only the 2 trailing stars detonate via 0x0410"
    );
}

#[tokio::test]
async fn micro_trace_aral_reim_fortified_health_gain_and_hit() {
    let fixture = load("aral_reim_fortified_health_gain_and_hit");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let hp_start = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.hp(SUBJECT_SEAT)
    };
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let fortified_gain: f32 = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::FortifiedHealth =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .sum();
    assert!(
        fortified_gain > 0.,
        "Reim B must grant positive FortifiedHealth"
    );
    let incoming_hit = actual
        .iter()
        .find_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(-amount),
                    _ => None,
                })
        })
        .expect("Reim must take an incoming hit while fortified");
    let (hp_end, fortified_end) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world
                .entities
                .shield_state(SUBJECT_SEAT)
                .fortified_health,
        )
    };
    // Incoming attack is mitigated 50% by fortified health (capped by available fortified pool).
    let hp_drop = (hp_start - hp_end).max(0.);
    assert!(
        fortified_end < fortified_gain,
        "fortified pool must absorb part of the incoming hit: gain={fortified_gain}, end={fortified_end}"
    );
    assert!(
        hp_drop < incoming_hit,
        "50% fortified absorption must reduce HP loss below raw hit: hp_drop={hp_drop}, raw={incoming_hit}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_proportional_hp() {
    fn client_041c_step(current: f32, max: f32, delta: f32) -> (f32, f32) {
        let next_max = max + delta;
        let next_current = if delta <= 0. {
            current.min(next_max).max(0.)
        } else if current > 0. && max > 0. {
            current + current * (delta / max)
        } else {
            current
        };
        (next_current, next_max)
    }

    let fixture = load("aral_item_upgrade_proportional_hp");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let (hp_before, max_hp_before) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world.entities.max_hp(SUBJECT_SEAT),
        )
    };
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let (hp_after, max_hp_after) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world.entities.max_hp(SUBJECT_SEAT),
        )
    };
    let (hp_mid, max_mid) = client_041c_step(hp_before, max_hp_before, -300.);
    let (expected_hp, expected_max) = client_041c_step(hp_mid, max_mid, 450.);
    let net_only_hp = hp_before + hp_before * (150. / max_hp_before);
    assert!(
        (expected_hp - net_only_hp).abs() > 1.,
        "setup must separate split -300/+450 scaling from net +150"
    );
    assert!(
        (max_hp_after - expected_max).abs() <= FLOAT_TOLERANCE,
        "upgraded max HP mismatch: got {max_hp_after}, expected {expected_max}"
    );
    assert!(
        (hp_after - expected_hp).abs() <= 0.25,
        "upgraded HP must follow sequential 0x041C clamp+scale: got {hp_after}, expected {expected_hp}"
    );
}

#[tokio::test]
async fn micro_trace_aral_lyra_a_imperial_sigil_heal() {
    let actual = checked_replay("aral_lyra_a_imperial_sigil_heal");
    let recast = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_RECAST_BUFF),
                    }
        })
        .count();
    assert_eq!(recast, 1, "Imperial Sigil must grant recast buff 716 once");
    for role in [ActorRoleOnWire::Ally, ActorRoleOnWire::Ally2] {
        let heals = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
            })
            .count();
        assert!(heals >= 1, "{role:?} must receive positive Sigil healing");
        let speed = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffExtended
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(LYRA_SIGIL_SPEED_BUFF),
                        }
            })
            .count();
        assert!(speed >= 1, "{role:?} must receive Sigil speed boost 715");
    }
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_punch() {
    let actual = checked_replay("rise_solo_tony_a_jawbreaker_punch");
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    assert_eq!(clears, 6, "Jawbreaker punch 1 must clear all 6 overrides");
    let stage2 = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TONY_CHARGED_ATTACK_2_BUFF),
                    }
        })
        .count();
    assert_eq!(stage2, 1, "Jawbreaker punch 1 must equip stage-2 buff 861");
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_c_combat_roll() {
    let actual = checked_replay("aral_cast_lance_c_combat_roll");
    let rolls = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_BUFF),
                    }
        })
        .count();
    assert_eq!(rolls, 1, "Combat Roll must apply buff 752 once");
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Combat Roll must emit one 0x0403 AutoMoveTo");
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_a_quick_draw() {
    let actual = checked_replay("aral_cast_caine_a_quick_draw");
    let shots = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let detonations = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DetonateProjectile)
        .count();
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(CAINE_A_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, detonations, slows),
        (3, 3, 3),
        "Quick Draw volley must fire 3 bullets, detonate 3, and apply slow 1207 3 times"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_a_achilles_shot() {
    let actual = checked_replay("aral_cast_ringo_a_achilles_shot");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(RINGO_ACHILLES_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Achilles Shot must apply slow buff 380 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_b_twisted_stroke() {
    let actual = checked_replay("aral_cast_glaive_b_twisted_stroke");
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        hits.len(),
        2,
        "Twisted Stroke must land weapon crit and crystal bonus impacts: {hits:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_c_elbow_drop_bounce() {
    let actual = checked_replay("aral_cast_amael_c_elbow_drop_bounce");
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    assert_eq!(bounces, 1, "Elbow Drop must bounce target once via 0x0402");
    let followup = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(AMAEL_FOLLOWUP_BUFF),
                    }
        })
        .count();
    assert_eq!(
        followup, 1,
        "Elbow Drop must apply follow-up buff 1371 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_alpha_c_termination_protocol() {
    let actual = checked_replay("aral_cast_alpha_c_termination_protocol");
    for def in [
        ALPHA_TERMINATION_CHARGE_BUFF,
        ALPHA_TERMINATION_BARRIER_BUFF,
    ] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Termination Protocol must apply buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_c_binding_mine() {
    let actual = checked_replay("aral_cast_ylva_c_binding_mine");
    let mines = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: YLVA_BINDING_MINE_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(mines, 1, "Binding Mine must spawn one template 437 mine");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_a_dance_of_leaves() {
    let actual = checked_replay("rise_solo_inara_a_dance_of_leaves");
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        hits.len(),
        2,
        "Rise Inara A with bonus WP must land both weapon and crystal hits: {hits:?}"
    );
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_DANCE_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Dance of Leaves must apply slow buff 1161 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_arc_recursion() {
    let actual = checked_replay("aral_cast_varya_b_arc_recursion");
    let arc_charge = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_ARC_CHARGE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        arc_charge, 1,
        "Arc Recursion must grant charge buff 977 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_c_anvils_hammer() {
    let actual = checked_replay("aral_cast_varya_c_anvils_hammer");
    let stops = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::StopActor
        })
        .count();
    assert_eq!(
        stops, 1,
        "moving Anvil's Hammer cast must stop the walk once"
    );
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let warnings = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(VARYA_STORM_WARNING_BUFF),
                        }
            })
            .count();
        assert_eq!(
            warnings, 1,
            "{role:?} must receive Anvil's Hammer warning 982 once"
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_lyra_c_arcane_passage() {
    let actual = checked_replay("aral_cast_lyra_c_arcane_passage");
    let portals = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: LYRA_PORTAL_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        portals, 2,
        "Arcane Passage must spawn both portal endpoints (270)"
    );
    let teleports = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::TeleportTo
        })
        .count();
    assert_eq!(
        teleports, 1,
        "Arcane Passage must teleport Lyra through the portal once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_alpha_a_prime_directive() {
    let actual = checked_replay("aral_cast_alpha_a_prime_directive");
    let scans = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_PRIME_DIRECTIVE_SCAN_BUFF),
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_PRIME_DIRECTIVE_SCAN_BUFF),
                    }
        })
        .count();
    let thrusters = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_THRUSTER_PFX_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (scans, cancels, thrusters),
        (1, 1, 1),
        "Prime Directive must grant scan 692, cancel it on lock, and apply thruster 693 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_c_valkyrie() {
    let actual = checked_replay("aral_cast_reim_c_valkyrie");
    let warnings = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: REIM_VALKYRIE_WARNING_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        warnings, 1,
        "Valkyrie must spawn one warning entity (template 383)"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_c_lock_and_load() {
    let actual = checked_replay("aral_cast_caine_c_lock_and_load");
    let shots = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let stacks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 11 }
        })
        .count();
    assert_eq!(
        (shots, stacks),
        (1, 1),
        "Lock and Load must fire 1 bullet and decrement Double Bullets magazine to 11 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_dash_amael_b_point_dash() {
    let actual = checked_replay("aral_dash_amael_b_point_dash");
    let stops = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::StopActor
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (stops, dashes),
        (1, 1),
        "moving Amael B must emit one StopActor and one AutoMoveTo dash"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_c_hellfire_brew() {
    let actual = checked_replay("aral_cast_ringo_c_hellfire_brew");
    let fireballs = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_HELLFIRE_OPERAND,
                    }
        })
        .count();
    assert_eq!(
        fireballs, 1,
        "Hellfire Brew must launch one operand-94 fireball after channel"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_idris_b_chakram_boomerang() {
    let actual = checked_replay("aral_cast_idris_b_chakram_boomerang");
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(IDRIS_CHAKRAM_HIT_BUFF),
                    }
        })
        .count();
    let refunds = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SecondaryResource
                            && value > 0.
                )
        })
        .count();
    assert_eq!(
        marks, 2,
        "Chakram boomerang must apply ChakramHit mark 830 on both outgoing and return hits"
    );
    assert!(
        refunds >= 2,
        "Chakram boomerang must refund stamina on both hits (got {refunds})"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_a_tether_mine() {
    let actual = checked_replay("aral_cast_ylva_a_tether_mine");
    for def in [YLVA_CHARGE_CONTROL_BUFF, YLVA_CHARGING_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Ylva A must apply charge buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_b_crimson_fang() {
    let actual = checked_replay("aral_cast_ylva_b_crimson_fang");
    let lunges = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert_eq!(lunges, 1, "Crimson Fang must emit one AutoMoveTo lunge");
    assert!(hits >= 1, "Crimson Fang must damage target on landing");
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_b_banishing_kick() {
    let actual = checked_replay("aral_cast_inara_b_banishing_kick");
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_BANISH_MARK_BUFF),
                    }
        })
        .count();
    let backsteps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (bounces, marks, backsteps),
        (1, 1, 1),
        "Banishing Kick must bounce target, apply mark 1162, and backstep Inara once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_c_spirit_walk() {
    let actual = checked_replay("aral_cast_inara_c_spirit_walk");
    for def in [INARA_RALLY_RECAST_BUFF, INARA_RALLY_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Inara C must apply buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_activate_scout_trap() {
    let actual = checked_replay("aral_item_activate_scout_trap");
    let traps = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: SCOUT_TRAP_TEMPLATE,
                    }
        })
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (traps, consumes),
        (1, 1),
        "Scout Trap activation must spawn template 388 and consume the item once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flare() {
    let actual = checked_replay("aral_item_activate_flare");
    let flares = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (flares, consumes),
        (1, 1),
        "Flare activation must fire one point projectile and consume the item once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_ardan_a_vanguard() {
    let actual = checked_replay("rise_solo_ardan_a_vanguard");
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Vanguard onto distant ally must dash once");
    for def in [ARDAN_VANGUARD_SPEED_BUFF, ARDAN_VANGUARD_BARRIER_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Ally
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Vanguard must grant ally buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_c_bloodsong() {
    let actual = checked_replay("aral_cast_glaive_c_bloodsong");
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let hits = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
            })
            .count();
        assert_eq!(
            hits, 3,
            "Bloodsong must cleave {role:?} across all 3 swings"
        );
    }
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 0 }
        })
        .count();
    assert_eq!(clears, 1, "Bloodsong must reset stacks to 0 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_arc_dash() {
    let actual = checked_replay("aral_cast_varya_b_arc_dash");
    let cancelled_double = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_DOUBLE_DASH_BUFF),
                    }
        })
        .count();
    let quick_spear = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (cancelled_double, quick_spear, dashes),
        (1, 1, 1),
        "Arc Recursion dash must cancel DoubleDash (974), grant QuickSpear (968), and dash once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_a_super_punch_release() {
    let actual = checked_replay("aral_cast_amael_a_super_punch_release");
    for def in [AMAEL_CHARGE_CONTROL_BUFF, AMAEL_CHARGED_BUFF] {
        let cancels = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::CancelBuff
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(
            cancels, 1,
            "Super Punch release must cancel charge buff {def} once"
        );
    }
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    assert_eq!(bounces, 1, "Super Punch release must bounce target once");
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_c_spirit_walk_dash() {
    let actual = checked_replay("aral_cast_inara_c_spirit_walk_dash");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_RALLY_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (cancels, dashes),
        (1, 1),
        "Spirit Walk dash must cancel Rally (1165) and emit one AutoMoveTo"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_scout_cam() {
    let actual = checked_replay("aral_item_activate_scout_cam");
    let totems = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: VISION_TOTEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        totems, 1,
        "Scout Cam activation must spawn one VisionTotem (template 392)"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_halcyon_chargers() {
    let actual = checked_replay("aral_item_activate_halcyon_chargers");
    let sprints = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(HALCYON_CHARGERS_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sprints, 1,
        "Halcyon Chargers activation must apply sprint buff 281 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_gold_treant_kill() {
    let actual = checked_replay("rise_solo_gold_treant_kill");
    let gold_bounty = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 220.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    let recovery = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TREANT_RECOVERY_BUFF),
                    }
        })
        .count();
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (death_reveal, gold_bounty, recovery),
        (1, 1, 1),
        "Gold Treant kill must reveal corpse (61), pay exact +220 gold, and apply recovery buff 220 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_hero_kill_first_blood() {
    let actual = checked_replay("rise_solo_hero_kill_first_blood");
    let first_blood = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 375.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        first_blood, 1,
        "Solo Rise First Blood must award exact +375 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_buy_sprint_boots() {
    let actual = checked_replay("rise_solo_item_buy_sprint_boots");
    let sprint = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPRINT_BOOTS_BUFF),
                    }
        })
        .count();
    let attr_deltas = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyActorAttribute
        })
        .count();
    assert_eq!(
        (sprint, attr_deltas),
        (1, 0),
        "Solo Rise Sprint Boots must grant bucket-0 buff 274 once with zero 0x041C deltas"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_turret_shot_hero_ramp() {
    let actual = checked_replay("rise_solo_turret_shot_hero_ramp");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RISE_TURRET_PROJECTILE_OPERAND,
                    }
        })
        .count();
    let ramps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TURRET_RAMP_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, ramps),
        (1, 1),
        "Solo Rise turret shot must fire operand 113 and apply ramp buff 193 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_travel_boots() {
    let actual = checked_replay("aral_item_upgrade_travel_boots");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPRINT_BOOTS_BUFF),
                    }
        })
        .count();
    let travel = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(TRAVEL_BOOTS_BUFF | TRAVEL_PASSIVE_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (cancels, travel),
        (1, 2),
        "Travel Boots upgrade must cancel buff 274 once and apply buffs 275 and 273"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_a_quick_spear() {
    let actual = checked_replay("aral_cast_varya_a_quick_spear");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    let impacts = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_A_IMPACT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (cancels, impacts),
        (1, 1),
        "Quick Spear must cancel QuickSpearAvailable (968) and land Impact (966) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lyra_a_sigil_detonate() {
    let actual = checked_replay("aral_cast_lyra_a_sigil_detonate");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_RECAST_BUFF),
                    }
        })
        .count();
    let burst_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Ally
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_BURST_BUFF),
                    }
        })
        .count();
    let enemy_hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert_eq!(
        (cancels, burst_buff, enemy_hits),
        (1, 1, 1),
        "Imperial Sigil detonate must cancel 716, grant ally burst buff 713, and damage target once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_b_shattered_fang() {
    let actual = checked_replay("aral_cast_ylva_b_shattered_fang");
    let traps = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: YLVA_SHATTERED_FANG_TRAP_TEMPLATE,
                    }
        })
        .count();
    let adrenaline = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(YLVA_ADRENALINE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (traps, adrenaline),
        (2, 1),
        "Shattered Fang must spawn two template-438 traps and grant Adrenaline (1050) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_a_afterburn_punt() {
    let actual = checked_replay("aral_cast_glaive_a_afterburn_punt");
    let bloodsong = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_BLOODSONG_STACK_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_AFTERBURN_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (bloodsong, cancels, clears),
        (1, 1, 4),
        "Afterburn punt must apply Bloodsong (411), cancel Afterburn (408), and clear 4 overrides"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_ringo_double_down() {
    let actual = checked_replay("aral_perk_ringo_double_down");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(RINGO_DOUBLE_DOWN_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_DOUBLE_DOWN_OPERAND,
                    }
        })
        .count();
    assert_eq!(
        (cancels, clears, shots),
        (1, 4, 1),
        "Double Down attack must cancel buff 379, clear 4 overrides, and fire operand-92 shot once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_crystal_treant_kill() {
    let actual = checked_replay("rise_solo_crystal_treant_kill");
    let orb_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(CRYSTAL_TREANT_ORB_BUFF),
                    }
        })
        .count();
    let recovery_shot = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: TREANT_RECOVERY_ORB_OPERAND,
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 80.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    let recovery_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TREANT_RECOVERY_BUFF),
                    }
        })
        .count();
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (death_reveal, orb_buff, recovery_shot, gold, recovery_buff),
        (1, 1, 1, 1, 1),
        "Crystal Treant kill must reveal corpse (61), grant orb buff 1066, fire operand-46 shot, pay +80 gold, and land recovery buff 220"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_big_bear_kill() {
    let actual = checked_replay("rise_solo_big_bear_kill");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 90.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Big Bear kill must reveal corpse (61) and award exact +90 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_punch3_stun() {
    let actual = checked_replay("rise_solo_tony_a_jawbreaker_punch3_stun");
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(TONY_CHARGED_ATTACK_3_BUFF | TONY_JAWBREAKER_ACTIVE_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (stuns, clears, cancels),
        (1, 6, 2),
        "Jawbreaker punch 3 must stun target once, clear 6 overrides, and cancel buffs 862 & 863"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_upgrade_blazing_salvo() {
    let actual = checked_replay("rise_solo_item_upgrade_blazing_salvo");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: BLAZING_SALVO_ITEM_TEMPLATE,
                    }
        })
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (1, 1),
        "Solo Rise Blazing Salvo upgrade must consume Swift Shooter and grant item 463 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_travel_boots() {
    let actual = checked_replay("aral_item_activate_travel_boots");
    let sprints = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TRAVEL_BOOTS_SPRINT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sprints, 1,
        "Travel Boots activation must apply sprint buff 279 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_a_impale_root() {
    let actual = checked_replay("aral_cast_lance_a_impale_root");
    let roots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_IMPALE_ROOT_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    let markers = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: LANCE_IMPALE_MARKER_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (markers, dashes, roots),
        (1, 1, 1),
        "Lance Impale must spawn marker 387, dash once, and root the target with buff 748"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_varya_chain_lightning() {
    let actual = checked_replay("aral_perk_varya_chain_lightning");
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_MARK_BUFF),
                    }
        })
        .count();
    let primes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_PRIME_BUFF),
                    }
        })
        .count();
    let strikes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_STRIKE_BUFF),
                    }
        })
        .count();
    assert!(
        marks >= 1 && primes >= 2 && strikes >= 1,
        "Varya Chain Lightning must emit mark 961, prime 962, and strike 963 on target (got marks={marks}, primes={primes}, strikes={strikes})"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_caine_out_of_ammo() {
    let actual = checked_replay("aral_perk_caine_out_of_ammo");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: CAINE_BULLET_OPERAND,
                    }
        })
        .count();
    let overrides = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::OverrideAbility
        })
        .count();
    let buffs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(CAINE_OUT_OF_AMMO_BUFF | CAINE_RELOADING_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (shots, overrides, buffs),
        (1, 3, 2),
        "Caine final bullet must fire operand 193, install 3 NoAmmo overrides, and apply buffs 1208 & 1209"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_a_tether_release() {
    let actual = checked_replay("aral_cast_ylva_a_tether_release");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: YLVA_CHARGED_SHOT_OPERAND,
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(YLVA_CHARGE_CONTROL_BUFF | YLVA_CHARGED_BUFF)
                    }
                )
        })
        .count();
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, cancels, stuns),
        (1, 2, 1),
        "Ylva charged Tether release must fire operand-192 shot, cancel 1047 & 1049, and stun target once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_reim_frostguard_chill() {
    let actual = checked_replay("aral_perk_reim_frostguard_chill");
    let dots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_FROSTGUARD_DOT_BUFF),
                    }
        })
        .count();
    let chills = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_CHILL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (dots, chills),
        (1, 1),
        "Reim Frostguard basic attack must apply Frostguard DoT (657) and Chill (656) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_halcyon_chargers() {
    let actual = checked_replay("aral_item_upgrade_halcyon_chargers");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: HALCYON_CHARGERS_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (2, 1),
        "Halcyon Chargers upgrade must consume both components and grant item 490 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_glaive_bloodsong_stack() {
    let actual = checked_replay("aral_perk_glaive_bloodsong_stack");
    let stacks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_BLOODSONG_STACK_BUFF),
                    }
        })
        .count();
    assert_eq!(
        stacks, 1,
        "Glaive basic attack must grant Bloodsong stack buff 411 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_base_shop_enter() {
    let actual = checked_replay("rise_solo_base_shop_enter");
    let access_from_keeper = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_ACCESS_BUFF),
                    }
                && packet.buff_source == Some(RISE_BLUE_BASE_SHOP_KEEPER)
        })
        .count();
    let icon_from_keeper = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_CAN_SHOP_ICON_BUFF),
                    }
                && packet.buff_source == Some(RISE_BLUE_BASE_SHOP_KEEPER)
        })
        .count();
    assert!(
        access_from_keeper >= 1 && icon_from_keeper == 1,
        "Solo Rise living base shop entry must emit 174 and compact 173 from keeper 6530 (got access={access_from_keeper}, icon={icon_from_keeper})"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_base_shop_exit() {
    let actual = checked_replay("rise_solo_base_shop_exit");
    let icon_cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_CAN_SHOP_ICON_BUFF),
                    }
        })
        .count();
    assert_eq!(
        icon_cancels, 1,
        "Solo Rise base shop exit must cancel icon 173 once and never cancel 174"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_minion_kill_gold() {
    let actual = checked_replay("rise_solo_minion_kill_gold");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 35.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Solo Rise melee minion kill must reveal corpse (61) and pay exact +35 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_small_bear_kill() {
    let actual = checked_replay("rise_solo_small_bear_kill");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 25.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Solo Rise Small Bear kill must reveal corpse (61) and pay exact +25 gold once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_second_dash() {
    let actual = checked_replay("aral_cast_varya_b_second_dash");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_SECOND_DASH_BUFF),
                    }
        })
        .count();
    let quick_spear = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (cancels, quick_spear),
        (1, 1),
        "Varya second Arc Recursion dash must cancel buff 978 and grant QuickSpearAvailable (968) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_c_combat_roll_strike() {
    let actual = checked_replay("aral_cast_lance_c_combat_roll_strike");
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_HIT_BUFF),
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_EMPOWER_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (hits, cancels),
        (1, 1),
        "Lance Combat Roll strike must apply hit buff 746 on target and cancel empower 739 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_complete() {
    let actual = checked_replay("aral_alpha_reboot_complete");
    let reboot_cd = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_REBOOT_COOLDOWN_BUFF),
                    }
        })
        .count();
    let cooldowns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ModifyCooldown
        })
        .count();
    assert_eq!(
        (reboot_cd, cooldowns),
        (1, 3),
        "Alpha Reboot completion must emit 3 cooldown updates and Reboot Cooldown buff 684 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_c_valkyrie_detonate() {
    let actual = checked_replay("aral_cast_reim_c_valkyrie_detonate");
    let slow_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_VALKYRIE_IMPACT_BUFF),
                    }
        })
        .expect("Reim Valkyrie center detonation must apply ReimCSlow (658)");
    let stun_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .expect("Reim Valkyrie center detonation must apply Stunned (22)");
    assert!(
        slow_idx < stun_idx,
        "ReimCSlow (658) must precede Stunned (22) on the same tick (slow={slow_idx}, stun={stun_idx})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_frostburn() {
    let actual = checked_replay("aral_item_upgrade_frostburn");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: FROSTBURN_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(FROSTBURN_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Frostburn upgrade must consume both components, grant item 486, and apply passive buff 321 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_serpent_mask() {
    let actual = checked_replay("aral_item_upgrade_serpent_mask");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: SERPENT_MASK_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SERPENT_MASK_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Serpent Mask upgrade must consume both components, grant item 479, and apply passive buff 328 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_tyrants_monocle() {
    let actual = checked_replay("aral_item_upgrade_tyrants_monocle");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: TYRANTS_MONOCLE_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (2, 1),
        "Tyrant's Monocle upgrade must consume both components and grant item 491 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_ringo_twirling_silver_attack() {
    let actual = checked_replay("aral_perk_ringo_twirling_silver_attack");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_TWIRLING_SILVER_OPERAND,
                    }
        })
        .count();
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert!(
        shots == 1 && hits >= 2,
        "Ringo Twirling Silver attack must fire operand-91 shot once and land dual crystal+weapon impacts (shots={shots}, hits={hits})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_breaking_point_stack() {
    let actual = checked_replay("aral_item_breaking_point_stack");
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 1 }
        })
        .count();
    assert!(
        stack >= 1,
        "Breaking Point attack must emit 0x0443 stack=1 with +5 WP"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_dragons_eye_stack() {
    let actual = checked_replay("aral_item_dragons_eye_stack");
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 1 }
        })
        .count();
    assert!(
        stack >= 1,
        "Dragon's Eye combat must emit 0x0443 stack=1 with +10 CP"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_fountain() {
    let actual = checked_replay("aral_item_upgrade_fountain");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: FOUNTAIN_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LIFESPRING_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Fountain upgrade must consume both components, grant 487, and reapply Lifespring passive 300"
    );
}

#[tokio::test]
async fn micro_trace_aral_scout_cam_destroy_gold() {
    let actual = checked_replay("aral_scout_cam_destroy_gold");
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 5.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        gold, 1,
        "destroying an enemy Scout Cam must award +5 gold once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_b_chill_winds_root() {
    let actual = checked_replay("aral_cast_reim_b_chill_winds_root");
    let roots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_IMMOBILIZE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        roots, 1,
        "Reim Chill Winds on a chilled target must apply ReimImmobilize (654) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_vain_turret_destroy_team_gold() {
    let actual = checked_replay("aral_vain_turret_destroy_team_gold");
    let gold_awards = actual
        .iter()
        .filter(|packet| {
            matches!(
                packet.actor,
                ActorRoleOnWire::Subject | ActorRoleOnWire::Ally | ActorRoleOnWire::Ally2
            ) && matches!(
                packet.detail,
                PacketDetail::Resource { resource, value }
                    if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                        && (value - 100.0).abs() <= FLOAT_TOLERANCE
            )
        })
        .count();
    let decrements = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::NextTarget
                && packet.opcode == Opcode::DecrementBuffStack
        })
        .count();
    assert_eq!(
        (gold_awards, decrements),
        (3, 1),
        "Vain Turret destruction must pay +100g to all 3 allies and decrement Vain Crystal shield once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_war_treads() {
    let actual = checked_replay("aral_item_upgrade_war_treads");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: WAR_TREADS_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (1, 1),
        "War Treads upgrade must consume Sprint Boots and grant item 497 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cc_lance_b_gythian_wall_stun() {
    let actual = checked_replay("aral_cc_lance_b_gythian_wall_stun");
    let pending = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_B_STUN_PENDING_BUFF),
                    }
        })
        .count();
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (pending, stuns),
        (1, 1),
        "Lance Gythian Wall into terrain must apply LanceBStunPending (750) and Stunned (22) once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_activate_flask() {
    let actual = checked_replay("rise_solo_item_activate_flask");
    let flask = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(HEALING_FLASK_BUFF),
                    }
        })
        .count();
    assert_eq!(flask, 1, "Solo Rise Healing Flask must apply buff 259 once");
}

#[tokio::test]
async fn micro_trace_rise_solo_item_buy_stormguard_banner() {
    let actual = checked_replay("rise_solo_item_buy_stormguard_banner");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: STORMGUARD_BANNER_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STORMGUARD_BANNER_EQUIPPED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (grants, passive),
        (1, 1),
        "Solo Rise Stormguard Banner buy must grant item 513 and apply buff 333 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_stormguard_banner_proc() {
    let actual = checked_replay("rise_solo_stormguard_banner_proc");
    let procs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STORMGUARD_BANNER_HIT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        procs, 1,
        "Stormguard Banner strike on Big Bear must emit hit PFX buff 334 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_a_mortar_slow() {
    let actual = checked_replay("rise_solo_baron_a_mortar_slow");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BARON_MORTAR_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(
        slows, 1,
        "Baron Porcupine Mortar must apply extended BaronASlow (589) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_varya_c() {
    let actual = checked_replay("aral_ability_learn_varya_c");
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_C_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        passive, 1,
        "learning Varya C (Anvil's Hammer) must grant passive buff 960 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_lyra_c() {
    let actual = checked_replay("aral_ability_learn_lyra_c");
    let range_bonus = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Attribute {
                        attr: 16,
                        layer: 1,
                        value,
                    } if (value - 0.5).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        range_bonus, 1,
        "learning Lyra C (Arcane Passage) must add +0.5 passive attack range once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_level_up() {
    let actual = checked_replay("rise_solo_level_up");
    let levels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.detail == PacketDetail::Level { delta: 1 }
        })
        .count();
    assert_eq!(
        levels, 1,
        "Solo Rise Tony XP grant must emit ActionLevelUp (delta=1) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_hero_kill_first_blood_assists() {
    let actual = checked_replay("aral_hero_kill_first_blood_assists");
    let assist_gold = actual
        .iter()
        .filter(|packet| {
            matches!(packet.actor, ActorRoleOnWire::Ally | ActorRoleOnWire::Ally2)
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 93.75).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        assist_gold, 2,
        "First Blood with two allies assisting must pay +93.75g to both allies"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_hero_respawn() {
    let actual = checked_replay("rise_solo_hero_respawn");
    let sanctuary = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SANCTUARY_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sanctuary, 1,
        "Solo Rise respawn must apply Sanctuary (251) after ActorRespawn"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flaregun() {
    let actual = checked_replay("aral_item_activate_flaregun");
    let spawns = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: FLARE_GUN_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        spawns, 1,
        "Flaregun activation must spawn FlareGun (389) without consuming the item"
    );
}

#[tokio::test]
async fn micro_trace_aral_turret_aggro_switch_hero() {
    let actual = checked_replay("aral_turret_aggro_switch_hero");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: TURRET_PROJECTILE_OPERAND,
                    }
        })
        .count();
    let ramps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TURRET_RAMP_BUFF),
                    }
        })
        .count();
    assert!(
        shots >= 1 && ramps == 1,
        "turret aggro switch onto hero must fire operand-112 shot and ramp once (shots={shots}, ramps={ramps})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_eve_of_harvest() {
    let actual = checked_replay("aral_item_upgrade_eve_of_harvest");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: EVE_OF_HARVEST_ITEM_TEMPLATE,
                    }
        })
        .count();
    let vamp_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(EVE_OF_HARVEST_VAMP_BUFF),
                    }
        })
        .count();
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 690 }
        })
        .count();
    assert_eq!(
        (grants, vamp_buff, stack),
        (1, 1, 1),
        "Eve of Harvest upgrade at level 9 must grant 511, apply extended buff 307, and set stack=690"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_slumbering_husk() {
    let actual = checked_replay("aral_item_upgrade_slumbering_husk");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: SLUMBERING_HUSK_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SLUMBERING_HUSK_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Slumbering Husk upgrade must consume both components, grant 525, and apply passive 314"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_broken_myth() {
    let actual = checked_replay("aral_item_upgrade_broken_myth");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: BROKEN_MYTH_ITEM_TEMPLATE,
                    }
        })
        .count();
    let pierce = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BROKEN_MYTH_PIERCE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, pierce),
        (2, 1, 1),
        "Broken Myth upgrade must consume both components, grant 496, and apply pierce buff 320"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_bonesaw_shred() {
    let actual = checked_replay("aral_item_bonesaw_shred");
    let shreds = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BONESAW_SHRED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        shreds, 1,
        "Bonesaw basic attack must apply BonesawShred (265) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_spellfire_mortal_wounds() {
    let actual = checked_replay("aral_item_spellfire_mortal_wounds");
    let burn_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPELLFIRE_BURN_BUFF),
                    }
        })
        .expect("Spellfire crystal ability hit must apply SpellfireBurn (324)");
    let wounds_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(MORTAL_WOUNDS_BUFF),
                    }
        })
        .expect("Spellfire crystal ability hit must apply MortalWounds (29)");
    assert!(
        burn_idx < wounds_idx,
        "SpellfireBurn (324) must precede MortalWounds (29) (burn={burn_idx}, wounds={wounds_idx})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_fountain_ally_pulses() {
    assert_micro_trace("aral_item_fountain_ally_pulses");
}

#[tokio::test]
async fn micro_trace_aral_item_atlas_out_of_range() {
    assert_micro_trace("aral_item_atlas_out_of_range");
}

#[tokio::test]
async fn micro_trace_aral_item_chargers_then_chill_winds() {
    assert_micro_trace("aral_item_chargers_then_chill_winds");
}

#[tokio::test]
async fn micro_trace_aral_item_reflex_then_chill_winds() {
    assert_micro_trace("aral_item_reflex_then_chill_winds");
}

#[tokio::test]
async fn micro_trace_aral_item_sell_then_piercing_shard() {
    assert_micro_trace("aral_item_sell_then_piercing_shard");
}

#[tokio::test]
async fn micro_trace_aral_item_frostburn_then_clockwork() {
    assert_micro_trace("aral_item_frostburn_then_clockwork");
}

#[tokio::test]
async fn micro_trace_aral_item_buy_reflex_block() {
    assert_micro_trace("aral_item_buy_reflex_block");
}

#[tokio::test]
async fn micro_trace_rise_solo_ardan_flask_pulses() {
    assert_micro_trace("rise_solo_ardan_flask_pulses");
}

#[tokio::test]
async fn micro_trace_rise_solo_recall_shop_recharge() {
    assert_micro_trace("rise_solo_recall_shop_recharge");
}

#[tokio::test]
async fn micro_trace_aral_fog_second_reveal() {
    assert_micro_trace("aral_fog_second_reveal");
}

#[tokio::test]
async fn micro_trace_aral_inara_dance_slow() {
    assert_micro_trace("aral_inara_dance_slow");
}

#[tokio::test]
async fn micro_trace_aral_amael_lawn_mower_return() {
    assert_micro_trace("aral_amael_lawn_mower_return");
}

#[tokio::test]
async fn micro_trace_aral_ringo_minion_double_down() {
    assert_micro_trace("aral_ringo_minion_double_down");
}

#[tokio::test]
async fn micro_trace_aral_ringo_turret_double_down() {
    assert_micro_trace("aral_ringo_turret_double_down");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_projected_mortar() {
    assert_micro_trace("rise_solo_baron_projected_mortar");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_spear_launch() {
    assert_micro_trace("rise_solo_varya_spear_launch");
}

#[tokio::test]
async fn micro_trace_rise_solo_stormguard_bear_last_hit() {
    assert_micro_trace("rise_solo_stormguard_bear_last_hit");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_crystal_treant_finisher() {
    let packets = checked_replay("rise_solo_tony_crystal_treant_finisher");
    // c65272bb #35322..26 interrupt each treant controller slot in order.
    let interrupts: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::CancelAbility)
        .map(|p| &p.detail)
        .collect();
    assert_eq!(interrupts.len(), 5);
    for (reference, interrupt) in (0..5).zip(interrupts) {
        assert_eq!(
            interrupt,
            &PacketDetail::CancelAbility {
                reference,
                cancel_shared: 0,
                is_item: 0,
            }
        );
    }
    let stuns = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Target
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
                && p.opcode == Opcode::ApplyBuffCompact
        })
        .count();
    assert_eq!(stuns, 1);
}

#[tokio::test]
async fn micro_trace_aral_turret_wave_last_hit() {
    assert_micro_trace("aral_turret_wave_last_hit");
}

#[tokio::test]
async fn micro_trace_aral_twin_turret_unlock() {
    let packets = checked_replay("aral_twin_turret_unlock");
    for turret in [ActorRoleOnWire::NextTarget, ActorRoleOnWire::Target2] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == turret && p.opcode == Opcode::DecrementBuffStack)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_ringo_assists_double_down() {
    assert_micro_trace("aral_ringo_assists_double_down");
}

#[tokio::test]
async fn micro_trace_aral_chargers_then_fountain() {
    assert_micro_trace("aral_chargers_then_fountain");
}

#[tokio::test]
async fn micro_trace_aral_scout_cam_aura() {
    assert_micro_trace("aral_scout_cam_aura");
}

#[tokio::test]
async fn micro_trace_aral_caine_missed_volley() {
    let packets = checked_replay("aral_caine_missed_volley");
    let rounds: Vec<_> = packets
        .iter()
        .filter_map(|p| match p.detail {
            PacketDetail::BuffStack { count } if p.actor == ActorRoleOnWire::Subject => Some(count),
            _ => None,
        })
        .collect();
    assert_eq!(rounds, [11, 10, 9]);
}

#[tokio::test]
async fn micro_trace_aral_varya_talent_stun() {
    assert_micro_trace("aral_varya_talent_stun");
}

#[tokio::test]
async fn micro_trace_aral_heavy_steel_then_barbed_needle() {
    assert_micro_trace("aral_heavy_steel_then_barbed_needle");
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_spellfire() {
    assert_micro_trace("aral_item_upgrade_spellfire");
}

#[tokio::test]
async fn micro_trace_aral_piercing_shard_then_eclipse_prism() {
    assert_micro_trace("aral_piercing_shard_then_eclipse_prism");
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_contraption() {
    assert_micro_trace("aral_item_upgrade_contraption");
}

#[tokio::test]
async fn micro_trace_aral_skye_piercing_barrage() {
    assert_micro_trace("aral_skye_piercing_barrage");
}

#[tokio::test]
async fn micro_trace_aral_skye_lock_retreat() {
    assert_micro_trace("aral_skye_lock_retreat");
}

#[tokio::test]
async fn micro_trace_aral_skye_suri_salvo() {
    assert_micro_trace("aral_skye_suri_salvo");
}

#[tokio::test]
async fn micro_trace_aral_skye_cluster_stun() {
    assert_micro_trace("aral_skye_cluster_stun");
}

#[tokio::test]
async fn micro_trace_aral_skye_locked_barrage() {
    assert_micro_trace("aral_skye_locked_barrage");
}

#[tokio::test]
async fn micro_trace_aral_saw_spin_up() {
    assert_micro_trace("aral_saw_spin_up");
}

#[tokio::test]
async fn micro_trace_aral_saw_strafe_cancel() {
    assert_micro_trace("aral_saw_strafe_cancel");
}

#[tokio::test]
async fn micro_trace_aral_saw_serpent_mask() {
    assert_micro_trace("aral_saw_serpent_mask");
}

#[tokio::test]
async fn micro_trace_aral_gwen_skedaddle() {
    assert_micro_trace("aral_gwen_skedaddle");
}

#[tokio::test]
async fn micro_trace_aral_gwen_aces_high() {
    assert_micro_trace("aral_gwen_aces_high");
}

#[tokio::test]
async fn micro_trace_aral_gwen_boomstick_cycle() {
    assert_micro_trace("aral_gwen_boomstick_cycle");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_goop_slow() {
    assert_micro_trace("aral_skaarf_goop_slow");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_spawn_interrupt() {
    assert_micro_trace("aral_skaarf_spawn_interrupt");
}

#[tokio::test]
async fn micro_trace_aral_rona_red_mist_drained() {
    assert_micro_trace("aral_rona_red_mist_drained");
}

#[tokio::test]
async fn micro_trace_aral_rona_red_mist_cancel() {
    assert_micro_trace("aral_rona_red_mist_cancel");
}

#[tokio::test]
async fn micro_trace_aral_ardan_gauntlet() {
    assert_micro_trace("aral_ardan_gauntlet");
}

#[tokio::test]
async fn micro_trace_aral_ardan_vanguard_slow() {
    assert_micro_trace("aral_ardan_vanguard_slow");
}

#[tokio::test]
async fn micro_trace_aral_vox_resonant_attack() {
    assert_micro_trace("aral_vox_resonant_attack");
}

#[tokio::test]
async fn micro_trace_aral_alpha_overload_dash() {
    assert_micro_trace("aral_alpha_overload_dash");
}

#[tokio::test]
async fn micro_trace_aral_ylva_turret_unlock() {
    assert_micro_trace("aral_ylva_turret_unlock");
}

#[tokio::test]
async fn micro_trace_aral_rona_ruptured_ground() {
    assert_micro_trace("aral_rona_ruptured_ground");
}

#[tokio::test]
async fn micro_trace_aral_rona_foesplitter_overrides() {
    assert_micro_trace("aral_rona_foesplitter_overrides");
}

#[tokio::test]
async fn micro_trace_aral_rona_journey_boots_then_salvo() {
    assert_micro_trace("aral_rona_journey_boots_then_salvo");
}

#[tokio::test]
async fn micro_trace_aral_ardan_reflex_then_travel() {
    assert_micro_trace("aral_ardan_reflex_then_travel");
}

#[tokio::test]
async fn micro_trace_aral_ardan_crucible_then_seraphic_shell() {
    assert_micro_trace("aral_ardan_crucible_then_seraphic_shell");
}

#[tokio::test]
async fn micro_trace_aral_crucible_ally_timeout() {
    assert_micro_trace("aral_crucible_ally_timeout");
}

#[tokio::test]
async fn micro_trace_aral_vox_sonic_zoom_double_shot() {
    assert_micro_trace("aral_vox_sonic_zoom_double_shot");
}

#[tokio::test]
async fn micro_trace_aral_vox_pulse_resonance() {
    assert_micro_trace("aral_vox_pulse_resonance");
}

#[tokio::test]
async fn micro_trace_aral_vox_wait_for_it() {
    assert_micro_trace("aral_vox_wait_for_it");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_spitfire_pool() {
    assert_micro_trace("aral_skaarf_spitfire_pool");
}

#[tokio::test]
async fn micro_trace_aral_gwen_buckshot_skye() {
    assert_micro_trace("aral_gwen_buckshot_skye");
}

#[tokio::test]
async fn micro_trace_aral_alpha_bonesaw_then_breaking_point() {
    assert_micro_trace("aral_alpha_bonesaw_then_breaking_point");
}

#[tokio::test]
async fn micro_trace_aral_reim_crystal_infusion_stacks() {
    assert_micro_trace("aral_reim_crystal_infusion_stacks");
}

#[tokio::test]
async fn micro_trace_aral_lance_serpent_mask_then_chargers() {
    assert_micro_trace("aral_lance_serpent_mask_then_chargers");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_swift_shooter_then_salvo() {
    assert_micro_trace("rise_solo_varya_swift_shooter_then_salvo");
}

#[tokio::test]
async fn micro_trace_rejects_a_swapped_sequence() {
    let mut fixture = load("aral_item_buy_weapon_blade");
    let actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    fixture.expected_sequence.swap(1, 2);
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("step 2 not found in causal order"), "{diff}");
    assert!(diff.contains("ActionModifyActorResource"), "{diff}");
}

#[tokio::test]
async fn micro_trace_rejects_a_forbidden_cancel() {
    let fixture = load("aral_hero_death_clear");
    let mut actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    actual.push(ActualPacket {
        opcode: Opcode::CancelBuff,
        actor: ActorRoleOnWire::Subject,
        detail: PacketDetail::Buff {
            definition: Some(HEALING_FLASK_BUFF),
        },
        buff_source: None,
        impact_source: None,
        item_instance: None,
        resource_flags: None,
        resource_mode: None,
        duration_bits: None,
        grant_stacks: None,
        grant_words: None,
        instance: None,
    });
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("forbidden packet"), "{diff}");
    assert!(diff.contains("ActionCancelBuff"), "{diff}");
}

#[tokio::test]
async fn micro_trace_rise_solo_ardan_double_buy() {
    assert_micro_trace("rise_solo_ardan_double_buy");
}

#[tokio::test]
async fn micro_trace_aral_alpha_weapon_infusion() {
    assert_micro_trace("aral_alpha_weapon_infusion");
}

#[tokio::test]
async fn micro_trace_aral_celeste_clockwork_shatterglass() {
    assert_micro_trace("aral_celeste_clockwork_shatterglass");
}

#[tokio::test]
async fn micro_trace_aral_glaive_double_buy() {
    assert_micro_trace("aral_glaive_double_buy");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_moving_feint() {
    assert_micro_trace("aral_blackfeather_moving_feint");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_on_point() {
    assert_micro_trace("aral_blackfeather_on_point");
}

#[tokio::test]
async fn micro_trace_aral_rona_stormcrown_mask() {
    assert_micro_trace("aral_rona_stormcrown_mask");
}

#[tokio::test]
async fn micro_trace_aral_magnus_mystic_missile() {
    assert_micro_trace("aral_magnus_mystic_missile");
}

#[tokio::test]
async fn micro_trace_aral_magnus_binding() {
    assert_micro_trace("aral_magnus_binding");
}

#[tokio::test]
async fn micro_trace_aral_magnus_seraphic_flare() {
    assert_micro_trace("aral_magnus_seraphic_flare");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_bad_mojo() {
    assert_micro_trace("aral_baptiste_bad_mojo");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_fearsome_shade() {
    assert_micro_trace("aral_baptiste_fearsome_shade");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_turret_unlock() {
    assert_micro_trace("aral_skaarf_turret_unlock");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_dragon_breath() {
    assert_micro_trace("aral_skaarf_dragon_breath");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_rose_offensive() {
    assert_micro_trace("aral_blackfeather_rose_offensive");
}

#[tokio::test]
async fn micro_trace_aral_gwen_double_buy() {
    assert_micro_trace("aral_gwen_double_buy");
}

#[tokio::test]
async fn micro_trace_aral_lance_first_blood_split() {
    assert_micro_trace("aral_lance_first_blood_split");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_second_big_bear() {
    assert_micro_trace("rise_solo_tony_second_big_bear");
}

#[tokio::test]
async fn micro_trace_aral_inara_outer_turret() {
    assert_micro_trace("aral_inara_outer_turret");
}

#[tokio::test]
async fn micro_trace_aral_amael_trap_then_flaregun() {
    assert_micro_trace("aral_amael_trap_then_flaregun");
}

#[tokio::test]
async fn micro_trace_aral_karas_gust_dragons_eye() {
    assert_micro_trace("aral_karas_gust_dragons_eye");
}

#[tokio::test]
async fn micro_trace_aral_karas_dash() {
    assert_micro_trace("aral_karas_dash");
}

#[tokio::test]
async fn micro_trace_aral_karas_typhoon_extension() {
    let actual = checked_replay("aral_karas_typhoon_extension");
    const TYPHOON_BURST: u16 = 228;
    let bursts = actual
        .iter()
        .filter(|p| {
            p.detail
                == PacketDetail::Projectile {
                    operand: TYPHOON_BURST,
                }
        })
        .count();
    assert_eq!(bursts, 10);
}

#[tokio::test]
async fn micro_trace_aral_lorelai_splashdown() {
    assert_micro_trace("aral_lorelai_splashdown");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_fish_food() {
    assert_micro_trace("aral_lorelai_fish_food");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_water_shield() {
    assert_micro_trace("aral_lorelai_water_shield");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_ordained() {
    assert_micro_trace("aral_baptiste_ordained");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_reap_expiry() {
    assert_micro_trace("aral_baptiste_reap_expiry");
}

#[tokio::test]
async fn micro_trace_aral_caine_cam_then_flare() {
    assert_micro_trace("aral_caine_cam_then_flare");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_exposes_twins() {
    assert_micro_trace("aral_skaarf_exposes_twins");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tether_then_fang() {
    let actual = checked_replay("aral_ylva_tether_then_fang");
    let mines = actual
        .iter()
        .filter(|p| {
            p.detail
                == PacketDetail::EntitySpawn {
                    template: YLVA_SHATTERED_FANG_TRAP_TEMPLATE,
                }
        })
        .count();
    assert_eq!(mines, 2);
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_jawbreaker_handoff() {
    assert_micro_trace("rise_solo_tony_jawbreaker_handoff");
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_overload_refresh() {
    let packets = checked_replay("rise_solo_alpha_overload_refresh");
    // Rise #10516: the reduced minion heal survives the normal self-heal threshold.
    let heals: Vec<_> = packets
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::HealthImpact { amount, .. }
                if packet.actor == ActorRoleOnWire::Subject && amount > 0. =>
            {
                Some(amount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(heals, [1.75]);
}

#[tokio::test]
async fn micro_trace_aral_lyra_contested_sigil() {
    assert_micro_trace("aral_lyra_contested_sigil");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_single_assist() {
    assert_micro_trace("aral_skaarf_single_assist");
}

#[tokio::test]
async fn micro_trace_aral_ylva_single_mine() {
    assert_micro_trace("aral_ylva_single_mine");
}

#[tokio::test]
async fn micro_trace_aral_rona_double_fortification() {
    assert_micro_trace("aral_rona_double_fortification");
}

#[tokio::test]
async fn micro_trace_aral_ardan_blood_for_blood() {
    assert_micro_trace("aral_ardan_blood_for_blood");
}

#[tokio::test]
async fn micro_trace_aral_gwen_buckshot_wave() {
    assert_micro_trace("aral_gwen_buckshot_wave");
}

#[tokio::test]
async fn micro_trace_aral_caine_sprint_quick_draw() {
    assert_micro_trace("aral_caine_sprint_quick_draw");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_vamp_speed() {
    assert_micro_trace("aral_baptiste_vamp_speed");
}

#[tokio::test]
async fn micro_trace_aral_ylva_sorrowblade_bonesaw() {
    assert_micro_trace("aral_ylva_sorrowblade_bonesaw");
}

#[tokio::test]
async fn micro_trace_aral_ylva_vain_guard() {
    assert_micro_trace("aral_ylva_vain_guard");
}

#[tokio::test]
async fn micro_trace_aral_vox_expanding_pulse() {
    assert_micro_trace("aral_vox_expanding_pulse");
}

#[tokio::test]
async fn micro_trace_aral_rona_flask_then_sprint() {
    let packets = checked_replay("aral_rona_flask_then_sprint");
    // 8454884c #7237..7481. Sprint does not interrupt or scale the flask.
    let heals: Vec<_> = packets
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::HealthImpact { amount, .. }
                if packet.actor == ActorRoleOnWire::Subject && amount > 0. =>
            {
                Some(amount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(heals, [16.5; 6]);
}

#[tokio::test]
async fn micro_trace_aral_ringo_achilles_followup() {
    assert_micro_trace("aral_ringo_achilles_followup");
}

#[tokio::test]
async fn micro_trace_aral_celeste_star_wave() {
    assert_micro_trace("aral_celeste_star_wave");
}

#[tokio::test]
async fn micro_trace_aral_karas_gust_pierces_wave() {
    assert_micro_trace("aral_karas_gust_pierces_wave");
}

#[tokio::test]
async fn micro_trace_aral_glaive_twisted_last_hit() {
    assert_micro_trace("aral_glaive_twisted_last_hit");
}

#[tokio::test]
async fn micro_trace_aral_caine_sprint_scout() {
    assert_micro_trace("aral_caine_sprint_scout");
}

#[tokio::test]
async fn micro_trace_aral_varya_spear_through_wave() {
    assert_micro_trace("aral_varya_spear_through_wave");
}

#[tokio::test]
async fn micro_trace_aral_amael_vamp_upgrade() {
    assert_micro_trace("aral_amael_vamp_upgrade");
}

#[tokio::test]
async fn micro_trace_rise_solo_skye_level_suri() {
    assert_micro_trace("rise_solo_skye_level_suri");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_level_taunt() {
    assert_micro_trace("rise_solo_tony_level_taunt");
}

#[tokio::test]
async fn micro_trace_aral_glaive_level_bloodsong() {
    assert_micro_trace("aral_glaive_level_bloodsong");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_level_dragon_breath() {
    assert_micro_trace("aral_skaarf_level_dragon_breath");
}

#[tokio::test]
async fn micro_trace_aral_reim_level_valkyrie() {
    assert_micro_trace("aral_reim_level_valkyrie");
}

#[tokio::test]
async fn micro_trace_aral_varya_level_hammer_passive() {
    assert_micro_trace("aral_varya_level_hammer_passive");
}

#[tokio::test]
async fn micro_trace_aral_kinetic_fog_return() {
    assert_micro_trace("aral_kinetic_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_yates_fog_return() {
    assert_micro_trace("aral_yates_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_shin_fog_return() {
    assert_micro_trace("aral_shin_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_karas_gust_travel() {
    assert_micro_trace("aral_karas_gust_travel");
}

#[tokio::test]
async fn micro_trace_aral_karas_running_typhoon() {
    assert_micro_trace("aral_karas_running_typhoon");
}

#[tokio::test]
async fn micro_trace_aral_reim_flask_pulses() {
    assert_micro_trace("aral_reim_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_magnus_flask_recharge() {
    assert_micro_trace("aral_magnus_flask_recharge");
}

#[tokio::test]
async fn micro_trace_aral_petal_scout_trap() {
    assert_micro_trace("aral_petal_scout_trap");
}

#[tokio::test]
async fn micro_trace_aral_petal_banner_refresh() {
    assert_micro_trace("aral_petal_banner_refresh");
}

#[tokio::test]
async fn micro_trace_aral_krul_banner_boots() {
    assert_micro_trace("aral_krul_banner_boots");
}

#[tokio::test]
async fn micro_trace_aral_idris_alternating_travel() {
    assert_micro_trace("aral_idris_alternating_travel");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_crystal_cooldown() {
    assert_micro_trace("aral_blackfeather_crystal_cooldown");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_shatterglass_frostburn() {
    assert_micro_trace("aral_skaarf_shatterglass_frostburn");
}

#[tokio::test]
async fn micro_trace_aral_yates_steel_hourglass() {
    assert_micro_trace("aral_yates_steel_hourglass");
}

#[tokio::test]
async fn micro_trace_aral_lyra_defense_prism() {
    assert_micro_trace("aral_lyra_defense_prism");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_pierce_burn() {
    assert_micro_trace("aral_skaarf_pierce_burn");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_twin_unlock() {
    assert_micro_trace("aral_baptiste_twin_unlock");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_mojo_flask() {
    assert_micro_trace("aral_baptiste_mojo_flask");
}

#[tokio::test]
async fn micro_trace_aral_varya_early_arc_wave() {
    assert_micro_trace("aral_varya_early_arc_wave");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_level_dance() {
    assert_micro_trace("rise_solo_inara_level_dance");
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_level_reboot() {
    assert_micro_trace("rise_solo_alpha_level_reboot");
}

#[tokio::test]
async fn micro_trace_aral_idris_level_shimmer() {
    assert_micro_trace("aral_idris_level_shimmer");
}

#[tokio::test]
async fn micro_trace_aral_caine_level_lock_and_load() {
    assert_micro_trace("aral_caine_level_lock_and_load");
}

#[tokio::test]
async fn micro_trace_aral_inara_level_spirit_walk() {
    assert_micro_trace("aral_inara_level_spirit_walk");
}

#[tokio::test]
async fn micro_trace_aral_rona_level_red_mist() {
    assert_micro_trace("aral_rona_level_red_mist");
}

#[tokio::test]
async fn micro_trace_aral_magnus_level_seraphic_flare() {
    assert_micro_trace("aral_magnus_level_seraphic_flare");
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_binding_mine() {
    assert_micro_trace("aral_ylva_level_binding_mine");
}

#[tokio::test]
async fn micro_trace_aral_skye_level_death_from_above() {
    assert_micro_trace("aral_skye_level_death_from_above");
}

#[tokio::test]
async fn micro_trace_aral_saw_level_suppressing_fire() {
    assert_micro_trace("aral_saw_level_suppressing_fire");
}

#[tokio::test]
async fn micro_trace_aral_varya_twin_unlock() {
    assert_micro_trace("aral_varya_twin_unlock");
}

#[tokio::test]
async fn micro_trace_aral_lyra_crystal_guard() {
    assert_micro_trace("aral_lyra_crystal_guard");
}

#[tokio::test]
async fn micro_trace_aral_celeste_last_guard() {
    assert_micro_trace("aral_celeste_last_guard");
}

#[tokio::test]
async fn micro_trace_aral_rona_middle_turret() {
    assert_micro_trace("aral_rona_middle_turret");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_middle_turret() {
    assert_micro_trace("aral_baptiste_middle_turret");
}

#[tokio::test]
async fn micro_trace_aral_vox_last_guard() {
    assert_micro_trace("aral_vox_last_guard");
}

#[tokio::test]
async fn micro_trace_aral_gwen_crystal_guard() {
    assert_micro_trace("aral_gwen_crystal_guard");
}

#[tokio::test]
async fn micro_trace_aral_rona_first_blood() {
    assert_micro_trace("aral_rona_first_blood");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_split_bounty() {
    assert_micro_trace("aral_baptiste_split_bounty");
}

#[tokio::test]
async fn micro_trace_aral_gwen_shared_bounty() {
    assert_micro_trace("aral_gwen_shared_bounty");
}

#[tokio::test]
async fn micro_trace_aral_krul_fog_return() {
    assert_micro_trace("aral_krul_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_ardan_fog_return() {
    assert_micro_trace("aral_ardan_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_karas_running_gust_wave() {
    assert_micro_trace("aral_karas_running_gust_wave");
}

#[tokio::test]
async fn micro_trace_aral_gwen_talent_double_pellets() {
    assert_micro_trace("aral_gwen_talent_double_pellets");
}

#[tokio::test]
async fn micro_trace_aral_karas_reflex_timeout() {
    assert_micro_trace("aral_karas_reflex_timeout");
}

#[tokio::test]
async fn micro_trace_aral_ylva_weapon_infusion() {
    assert_micro_trace("aral_ylva_weapon_infusion");
}

#[tokio::test]
async fn micro_trace_aral_lance_war_treads_pair() {
    assert_micro_trace("aral_lance_war_treads_pair");
}

#[tokio::test]
async fn micro_trace_aral_ardan_fountain_travel() {
    assert_micro_trace("aral_ardan_fountain_travel");
}

#[tokio::test]
async fn micro_trace_aral_reim_chargers_crystal() {
    assert_micro_trace("aral_reim_chargers_crystal");
}

#[tokio::test]
async fn micro_trace_aral_caine_stack_flares() {
    assert_micro_trace("aral_caine_stack_flares");
}

#[tokio::test]
async fn micro_trace_aral_saw_steel_vamp() {
    assert_micro_trace("aral_saw_steel_vamp");
}

#[tokio::test]
async fn micro_trace_aral_caine_first_blood_ylva() {
    assert_micro_trace("aral_caine_first_blood_ylva");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_first_blood_saw() {
    assert_micro_trace("aral_baptiste_first_blood_saw");
}

#[tokio::test]
async fn micro_trace_aral_ylva_first_blood_skye() {
    assert_micro_trace("aral_ylva_first_blood_skye");
}

#[tokio::test]
async fn micro_trace_aral_varya_last_guard() {
    assert_micro_trace("aral_varya_last_guard");
}

#[tokio::test]
async fn micro_trace_aral_varya_crystal_exposed() {
    assert_micro_trace("aral_varya_crystal_exposed");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_crystal_guard() {
    assert_micro_trace("aral_baptiste_crystal_guard");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_level_mortar() {
    assert_micro_trace("rise_solo_baron_level_mortar");
}

#[tokio::test]
async fn micro_trace_aral_lyra_level_passage() {
    assert_micro_trace("aral_lyra_level_passage");
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_tether() {
    assert_micro_trace("aral_ylva_level_tether");
}

#[tokio::test]
async fn micro_trace_aral_lance_level_combat_roll() {
    assert_micro_trace("aral_lance_level_combat_roll");
}

#[tokio::test]
async fn micro_trace_aral_ardan_level_gauntlet() {
    assert_micro_trace("aral_ardan_level_gauntlet");
}

#[tokio::test]
async fn micro_trace_aral_vox_level_wait_for_it() {
    assert_micro_trace("aral_vox_level_wait_for_it");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_level_rose() {
    assert_micro_trace("aral_blackfeather_level_rose");
}

#[tokio::test]
async fn micro_trace_aral_caine_level_once_more() {
    assert_micro_trace("aral_caine_level_once_more");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_flask_pulses() {
    assert_micro_trace("rise_solo_varya_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_glaive_flask_pulses() {
    assert_micro_trace("aral_glaive_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_karas_flask_pulses() {
    assert_micro_trace("aral_karas_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_saw_flask_pulses() {
    assert_micro_trace("aral_saw_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_caine_flask_pulses() {
    assert_micro_trace("aral_caine_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_skye_flask_pulses() {
    assert_micro_trace("aral_skye_flask_pulses");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_respawn() {
    assert_micro_trace("rise_solo_baron_respawn");
}

#[tokio::test]
async fn micro_trace_aral_ylva_respawn() {
    assert_micro_trace("aral_ylva_respawn");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_respawn() {
    assert_micro_trace("aral_blackfeather_respawn");
}

#[tokio::test]
async fn micro_trace_aral_skye_respawn() {
    assert_micro_trace("aral_skye_respawn");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_fog_return() {
    assert_micro_trace("aral_blackfeather_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_inara_fog_return() {
    assert_micro_trace("aral_inara_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_fish_food_wave() {
    assert_micro_trace("aral_lorelai_fish_food_wave");
}

#[tokio::test]
async fn micro_trace_aral_karas_rank_three_wave() {
    assert_micro_trace("aral_karas_rank_three_wave");
}

#[tokio::test]
async fn micro_trace_aral_gwen_running_talent_wave() {
    assert_micro_trace("aral_gwen_running_talent_wave");
}

fn assert_structure_bounty(id: &str, amplified: bool) {
    let packets = checked_replay(id);
    // Only an amplified tower reverses both additive layers on destruction.
    // Check the complete list, including its absence on unamplified kills.
    let reversals: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target)
        .filter_map(|p| match p.detail {
            PacketDetail::Attribute {
                attr: attr @ (13 | 14),
                layer,
                value,
            } => Some((attr, layer, value.to_bits())),
            _ => None,
        })
        .collect();
    if amplified {
        assert_eq!(
            reversals,
            [
                (13, 1, (-0.625f32).to_bits()),
                (14, 1, (-0.625f32).to_bits())
            ]
        );
    } else {
        assert!(reversals.is_empty());
    }
}

#[tokio::test]
async fn micro_trace_aral_varya_outer_ramp() {
    assert_structure_bounty("aral_varya_outer_ramp", true);
}

#[tokio::test]
async fn micro_trace_aral_caine_outer_ramp() {
    assert_structure_bounty("aral_caine_outer_ramp", true);
}

#[tokio::test]
async fn micro_trace_aral_rona_outer_ramp() {
    assert_structure_bounty("aral_rona_outer_ramp", true);
}

#[tokio::test]
async fn micro_trace_aral_lyra_middle_unlock() {
    assert_structure_bounty("aral_lyra_middle_unlock", false);
}

#[tokio::test]
async fn micro_trace_aral_celeste_middle_unlock() {
    assert_structure_bounty("aral_celeste_middle_unlock", false);
}

#[tokio::test]
async fn micro_trace_aral_varya_middle_unlock() {
    assert_structure_bounty("aral_varya_middle_unlock", false);
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_middle_unlock() {
    assert_structure_bounty("aral_blackfeather_middle_unlock", false);
}

#[tokio::test]
async fn micro_trace_aral_ylva_twin_guards() {
    assert_structure_bounty("aral_ylva_twin_guards", false);
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_final_guard() {
    assert_structure_bounty("aral_blackfeather_final_guard", false);
}

#[tokio::test]
async fn micro_trace_aral_lance_ringo_split_glaive() {
    assert_micro_trace("aral_lance_ringo_split_glaive");
}

#[tokio::test]
async fn micro_trace_aral_varya_split_idris() {
    assert_micro_trace("aral_varya_split_idris");
}

#[tokio::test]
async fn micro_trace_aral_lance_inara_split_amael() {
    assert_micro_trace("aral_lance_inara_split_amael");
}

#[tokio::test]
async fn micro_trace_aral_varya_lyra_split_lorelai() {
    assert_micro_trace("aral_varya_lyra_split_lorelai");
}

#[tokio::test]
async fn micro_trace_aral_karas_flask_wave() {
    assert_micro_trace("aral_karas_flask_wave");
}

#[tokio::test]
async fn micro_trace_aral_karas_rank_three_backline() {
    assert_micro_trace("aral_karas_rank_three_backline");
}

#[tokio::test]
async fn micro_trace_aral_karas_rank_four_wave() {
    assert_micro_trace("aral_karas_rank_four_wave");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_fish_food_six_pulses() {
    assert_micro_trace("aral_lorelai_fish_food_six_pulses");
}

#[tokio::test]
async fn micro_trace_aral_rona_sell_stormcrown() {
    assert_micro_trace("aral_rona_sell_stormcrown");
}

#[tokio::test]
async fn micro_trace_aral_ringo_sell_salvo() {
    assert_micro_trace("aral_ringo_sell_salvo");
}

#[tokio::test]
async fn micro_trace_aral_shin_sell_last_trap() {
    assert_micro_trace("aral_shin_sell_last_trap");
}

#[tokio::test]
async fn micro_trace_aral_varya_flask_pulses() {
    assert_micro_trace("aral_varya_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_celeste_flask_pulses() {
    assert_micro_trace("aral_celeste_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_ringo_flask_pulses() {
    assert_micro_trace("aral_ringo_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_vox_flask_pulses() {
    assert_micro_trace("aral_vox_flask_pulses");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_flask_pulses() {
    assert_micro_trace("aral_skaarf_flask_pulses");
}

#[tokio::test]
async fn micro_trace_rise_solo_idris_respawn() {
    assert_micro_trace("rise_solo_idris_respawn");
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_respawn() {
    assert_micro_trace("rise_solo_alpha_respawn");
}

#[tokio::test]
async fn micro_trace_aral_ringo_respawn() {
    assert_micro_trace("aral_ringo_respawn");
}

#[tokio::test]
async fn micro_trace_aral_reim_respawn() {
    assert_micro_trace("aral_reim_respawn");
}

#[tokio::test]
async fn micro_trace_aral_saw_respawn() {
    assert_micro_trace("aral_saw_respawn");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_respawn() {
    assert_micro_trace("aral_skaarf_respawn");
}

#[tokio::test]
async fn micro_trace_aral_varya_fog_return() {
    assert_micro_trace("aral_varya_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_saw_fog_return() {
    assert_micro_trace("aral_saw_fog_return");
}

#[tokio::test]
async fn micro_trace_aral_varya_shatterglass_current() {
    assert_micro_trace("aral_varya_shatterglass_current");
}

#[tokio::test]
async fn micro_trace_aral_karas_reflex_dragons_eye() {
    assert_micro_trace("aral_karas_reflex_dragons_eye");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_travel_shield() {
    assert_micro_trace("aral_skaarf_travel_shield");
}

#[tokio::test]
async fn micro_trace_aral_ylva_stuns_skye() {
    assert_stun_interrupts("aral_ylva_stuns_skye", 18);
}

#[tokio::test]
async fn micro_trace_aral_ylva_stuns_celeste() {
    assert_stun_interrupts("aral_ylva_stuns_celeste", 14);
}

fn assert_stun_interrupts(id: &str, count: usize) {
    let packets = checked_replay(id);
    let target: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target)
        .collect();
    let stun = target
        .iter()
        .position(|p| {
            p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .unwrap();
    assert_eq!(target[stun + 1].opcode, Opcode::MoveToCorrection);
    assert_eq!(
        target
            .iter()
            .filter(|p| p.opcode == Opcode::CancelAbility)
            .count(),
        count
    );
    assert!(
        target[stun + 2..stun + 2 + count]
            .iter()
            .all(|p| p.opcode == Opcode::CancelAbility)
    );
}

#[tokio::test]
async fn micro_trace_aral_amael_second_ylva() {
    assert_micro_trace("aral_amael_second_ylva");
}

#[tokio::test]
async fn micro_trace_aral_celeste_third_ylva() {
    assert_micro_trace("aral_celeste_third_ylva");
}

#[tokio::test]
async fn micro_trace_aral_celeste_fourth_ylva() {
    assert_micro_trace("aral_celeste_fourth_ylva");
}

#[tokio::test]
async fn micro_trace_aral_caine_minimum_ylva() {
    assert_micro_trace("aral_caine_minimum_ylva");
}

#[tokio::test]
async fn micro_trace_aral_gwen_blackfeather_split_skye() {
    assert_micro_trace("aral_gwen_blackfeather_split_skye");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_second_krul() {
    assert_micro_trace("aral_baptiste_second_krul");
}

#[tokio::test]
async fn micro_trace_aral_ylva_second_yates() {
    assert_micro_trace("aral_ylva_second_yates");
}

#[tokio::test]
async fn micro_trace_aral_ylva_varya_first_blood_caine() {
    assert_micro_trace("aral_ylva_varya_first_blood_caine");
}

#[tokio::test]
async fn micro_trace_aral_ringo_twin_guards() {
    assert_micro_trace("aral_ringo_twin_guards");
}

#[tokio::test]
async fn micro_trace_aral_ringo_crystal_guard() {
    assert_micro_trace("aral_ringo_crystal_guard");
}

#[tokio::test]
async fn micro_trace_aral_ringo_final_guard() {
    assert_micro_trace("aral_ringo_final_guard");
}

#[tokio::test]
async fn micro_trace_aral_ylva_interrupts_caine() {
    assert_stun_interrupts("aral_ylva_interrupts_caine", 14);
}

#[tokio::test]
async fn micro_trace_aral_reim_interrupts_caine() {
    assert_stun_interrupts("aral_reim_interrupts_caine", 14);
}

#[tokio::test]
async fn micro_trace_aral_celeste_interrupts_reim() {
    assert_stun_interrupts("aral_celeste_interrupts_reim", 13);
}

#[tokio::test]
async fn micro_trace_aral_gwen_interrupts_idris() {
    assert_stun_interrupts("aral_gwen_interrupts_idris", 20);
}

#[tokio::test]
async fn micro_trace_aral_skye_double_interrupt() {
    let packets = checked_replay("aral_skye_double_interrupt");
    let victims: Vec<_> = packets
        .iter()
        .filter(|m| m.opcode == Opcode::CancelAbility)
        .map(|m| m.actor)
        .collect();
    assert_eq!(
        victims,
        [
            vec![ActorRoleOnWire::Target2; 17],
            vec![ActorRoleOnWire::Target; 13]
        ]
        .concat()
    );
}

#[tokio::test]
async fn micro_trace_aral_lyra_battery_hourglass() {
    assert_micro_trace("aral_lyra_battery_hourglass");
}

#[tokio::test]
async fn micro_trace_aral_lyra_sell_hourglass_quarter() {
    assert_micro_trace("aral_lyra_sell_hourglass_quarter");
}

#[tokio::test]
async fn micro_trace_aral_caine_mask_hourglass() {
    assert_micro_trace("aral_caine_mask_hourglass");
}

#[tokio::test]
async fn micro_trace_aral_ringo_double_upgrade() {
    assert_micro_trace("aral_ringo_double_upgrade");
}

#[tokio::test]
async fn micro_trace_aral_vox_halcyon_mask() {
    assert_micro_trace("aral_vox_halcyon_mask");
}

#[tokio::test]
async fn micro_trace_aral_magnus_double_crystal() {
    assert_micro_trace("aral_magnus_double_crystal");
}

#[tokio::test]
async fn micro_trace_aral_skye_crystal_armor() {
    assert_micro_trace("aral_skye_crystal_armor");
}

#[tokio::test]
async fn micro_trace_aral_ylva_crystal_pair() {
    assert_micro_trace("aral_ylva_crystal_pair");
}

#[tokio::test]
async fn micro_trace_rise_solo_idris_level_shroud() {
    assert_micro_trace("rise_solo_idris_level_shroud");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_level_spear() {
    assert_micro_trace("rise_solo_varya_level_spear");
}

#[tokio::test]
async fn micro_trace_aral_alpha_respawn() {
    assert_micro_trace("aral_alpha_respawn");
}

#[tokio::test]
async fn micro_trace_aral_lyra_respawn() {
    assert_micro_trace("aral_lyra_respawn");
}

#[tokio::test]
async fn micro_trace_aral_rona_respawn() {
    assert_micro_trace("aral_rona_respawn");
}

#[tokio::test]
async fn micro_trace_aral_glaive_respawn() {
    assert_micro_trace("aral_glaive_respawn");
}

#[tokio::test]
async fn micro_trace_aral_karas_respawn() {
    assert_micro_trace("aral_karas_respawn");
}

#[tokio::test]
async fn micro_trace_aral_krul_respawn() {
    assert_micro_trace("aral_krul_respawn");
}

#[tokio::test]
async fn micro_trace_aral_caine_respawn() {
    assert_micro_trace("aral_caine_respawn");
}

#[tokio::test]
async fn micro_trace_aral_yates_respawn() {
    assert_micro_trace("aral_yates_respawn");
}

#[tokio::test]
async fn micro_trace_aral_gwen_respawn() {
    assert_micro_trace("aral_gwen_respawn");
}

#[tokio::test]
async fn micro_trace_aral_fish_food_karas() {
    let id = "aral_fish_food_karas";
    assert_stun_interrupts(id, 14);
    let fixture = load(id);
    let (mut replay, _) = run_action(&fixture);
    let slot = replay.client.room.lock().unwrap().scene_views[TEAMMATE_SEAT]
        .slot(replay.target)
        .unwrap();
    let karas = u32::from(wire_id(replay.target));
    let batch = replay.observer.as_mut().unwrap().drain();
    let mut sequence = Vec::new();
    for m in batch {
        match m.known_opcode() {
            Some(Opcode::MoveTo) => {
                let route = halcyon_protocol::MoveToBody::read_body(&m.body).unwrap();
                if route.selector == slot {
                    assert_eq!(
                        [route.x.to_bits(), route.y.to_bits()],
                        [0xc083_7235, 0xc016_163f]
                    );
                    sequence.push(Opcode::MoveTo);
                }
            }
            Some(Opcode::PlayTargetAbility) if word(&m.body, 0) == Some(karas) => {
                let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                assert_eq!(
                    (play.target, play.selector),
                    (u32::from(wire_id(replay.ally)), 9)
                );
                sequence.push(Opcode::PlayTargetAbility);
            }
            Some(Opcode::MoveToCorrection) if word(&m.body, 0) == Some(karas) => {
                sequence.push(Opcode::MoveToCorrection)
            }
            Some(Opcode::ApplyBuffCompact)
                if word(&m.body, 0) == Some(karas)
                    && half(&m.body, BUFF_DEFINITION_OFFSET) == Some(STUNNED_BUFF) =>
            {
                assert_eq!(
                    word(&m.body, BUFF_SOURCE_OFFSET),
                    Some(u32::from(wire_id(replay.subject)))
                );
                sequence.push(Opcode::ApplyBuffCompact);
            }
            _ => {}
        }
    }
    assert_eq!(
        sequence,
        [
            Opcode::PlayTargetAbility,
            Opcode::MoveToCorrection,
            Opcode::MoveTo,
            Opcode::MoveToCorrection,
            Opcode::ApplyBuffCompact,
            Opcode::MoveToCorrection
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_idris() {
    assert_stun_interrupts("aral_varya_interrupts_idris", 21);
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_alpha() {
    assert_stun_interrupts("aral_varya_interrupts_alpha", 14);
}

#[tokio::test]
async fn micro_trace_aral_bloodsong_interrupts_ringo_lance() {
    let packets = checked_replay("aral_bloodsong_interrupts_ringo_lance");
    let victims: Vec<_> = packets
        .iter()
        .filter(|p| p.opcode == Opcode::CancelAbility)
        .map(|p| p.actor)
        .collect();
    assert_eq!(
        victims,
        [
            [ActorRoleOnWire::Target; 13],
            [ActorRoleOnWire::Target2; 13]
        ]
        .concat()
    );
}

#[tokio::test]
async fn micro_trace_aral_glaive_interrupts_inara() {
    assert_stun_interrupts("aral_glaive_interrupts_inara", 15);
}

#[tokio::test]
async fn micro_trace_aral_ylva_first_tether_skye() {
    assert_stun_interrupts("aral_ylva_first_tether_skye", 18);
}

#[tokio::test]
async fn micro_trace_aral_lorelai_interrupts_ardan() {
    assert_stun_interrupts("aral_lorelai_interrupts_ardan", 15);
}

#[tokio::test]
async fn micro_trace_aral_ardan_outer_unlock() {
    assert_micro_trace("aral_ardan_outer_unlock");
}

#[tokio::test]
async fn micro_trace_aral_idris_second_lyra() {
    assert_micro_trace("aral_idris_second_lyra");
}

#[tokio::test]
async fn micro_trace_aral_celeste_revenge_ylva() {
    assert_micro_trace("aral_celeste_revenge_ylva");
}

#[tokio::test]
async fn micro_trace_aral_rona_second_blackfeather() {
    assert_micro_trace("aral_rona_second_blackfeather");
}

#[tokio::test]
async fn micro_trace_aral_ringo_revenge_ardan() {
    assert_micro_trace("aral_ringo_revenge_ardan");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_ylva_split_caine() {
    assert_micro_trace("aral_skaarf_ylva_split_caine");
}

#[tokio::test]
async fn micro_trace_aral_ylva_revenge_caine() {
    assert_micro_trace("aral_ylva_revenge_caine");
}

#[tokio::test]
async fn micro_trace_aral_lyra_eye_current() {
    assert_micro_trace("aral_lyra_eye_current");
}

#[tokio::test]
async fn micro_trace_aral_alpha_opening_lifesteal() {
    assert_micro_trace("aral_alpha_opening_lifesteal");
}

#[tokio::test]
async fn micro_trace_aral_celeste_battery_boots() {
    assert_micro_trace("aral_celeste_battery_boots");
}

#[tokio::test]
async fn micro_trace_aral_caine_boots_weapon() {
    assert_micro_trace("aral_caine_boots_weapon");
}

#[tokio::test]
async fn micro_trace_aral_ringo_travel_void_battery() {
    assert_micro_trace("aral_ringo_travel_void_battery");
}

#[tokio::test]
async fn micro_trace_aral_ringo_shooter_minions_foot() {
    assert_micro_trace("aral_ringo_shooter_minions_foot");
}

#[tokio::test]
async fn micro_trace_aral_amael_boots_oakheart() {
    assert_micro_trace("aral_amael_boots_oakheart");
}

#[tokio::test]
async fn micro_trace_aral_karas_boots_salvo() {
    assert_micro_trace("aral_karas_boots_salvo");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_shooter_salvo() {
    assert_micro_trace("aral_blackfeather_shooter_salvo");
}

#[tokio::test]
async fn micro_trace_aral_ardan_double_component() {
    assert_micro_trace("aral_ardan_double_component");
}

#[tokio::test]
async fn micro_trace_aral_rona_late_defense() {
    assert_micro_trace("aral_rona_late_defense");
}

#[tokio::test]
async fn micro_trace_aral_saw_sins_blade() {
    assert_micro_trace("aral_saw_sins_blade");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_double_upgrade() {
    assert_micro_trace("aral_blackfeather_double_upgrade");
}

#[tokio::test]
async fn micro_trace_aral_idris_boots_salvo() {
    assert_micro_trace("aral_idris_boots_salvo");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_second_jawbreaker() {
    assert_micro_trace("rise_solo_tony_second_jawbreaker");
}

fn assert_respawn_pulses(id: &str) {
    assert_respawn_pulses_from(id, 1);
}

fn assert_respawn_pulses_from(id: &str, source: u32) {
    let packets = checked_replay(id);
    check_respawn_pulses(&packets, source);
}

fn assert_public_shop(id: &str, icon: u32) {
    let fixture = load(id);
    let grant = &fixture.expected_sequence[3];
    assert_eq!(
        (grant.opcode, grant.capture_instance, grant.duration_bits),
        (Opcode::ApplyBuffCompact, Some(icon), Some(0xbc00))
    );
    let packets = checked_replay(id);
    check_respawn_pulses(&packets, 1);
    let icons: Vec<_> = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(173),
                    }
        })
        .collect();
    assert_eq!(icons.len(), 1);
    let handle = icons[0].instance.unwrap();
    assert_eq!(
        (icons[0].duration_bits, icons[0].buff_source),
        (Some(0xbc00), Some(u32::from(wire_id(1))))
    );
    assert!(!packets.iter().any(
        |p| matches!(p.opcode, Opcode::CancelBuff | Opcode::TimeoutBuff)
            && p.instance == Some(handle)
    ));
}

fn check_respawn_pulses(packets: &[ActualPacket], source: u32) {
    let start = packets
        .iter()
        .position(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ActorRespawn)
        .unwrap();
    let pulses: Vec<_> = packets[start..]
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(253),
                    }
        })
        .collect();
    assert_eq!(pulses.len(), 7);
    for pulse in pulses {
        assert_eq!(
            (pulse.buff_source, pulse.duration_bits),
            (Some(u32::from(wire_id(source))), Some(0x4500))
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_idris_return() {
    assert_respawn_pulses("aral_idris_return");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_return() {
    assert_respawn_pulses("aral_lorelai_return");
}

#[tokio::test]
async fn micro_trace_aral_ringo_return() {
    assert_respawn_pulses("aral_ringo_return");
}

#[tokio::test]
async fn micro_trace_aral_krul_return() {
    assert_respawn_pulses("aral_krul_return");
}

#[tokio::test]
async fn micro_trace_aral_caine_return() {
    assert_respawn_pulses("aral_caine_return");
}

#[tokio::test]
async fn micro_trace_aral_skye_return() {
    assert_respawn_pulses("aral_skye_return");
}

#[tokio::test]
async fn micro_trace_aral_caine_mask_flask() {
    assert_micro_trace("aral_caine_mask_flask");
}

#[tokio::test]
async fn micro_trace_aral_amael_lifespring_flask() {
    assert_micro_trace("aral_amael_lifespring_flask");
}

#[tokio::test]
async fn micro_trace_aral_ringo_chargers_flask() {
    assert_micro_trace("aral_ringo_chargers_flask");
}

#[tokio::test]
async fn micro_trace_aral_varya_chronograph_flask() {
    assert_micro_trace("aral_varya_chronograph_flask");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_prism_flask() {
    assert_micro_trace("aral_blackfeather_prism_flask");
}

#[tokio::test]
async fn micro_trace_aral_gwen_battery_flask() {
    assert_micro_trace("aral_gwen_battery_flask");
}

fn assert_reentry(id: &str) {
    let states: Vec<_> = checked_replay(id)
        .into_iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ModifyVisibility)
        .map(|p| p.detail)
        .collect();
    assert_eq!(
        states,
        [1, 0, 1].map(|state| PacketDetail::Visibility { state })
    );
}

#[tokio::test]
async fn micro_trace_aral_lance_opening_reveal() {
    assert_reentry("aral_lance_opening_reveal");
}

#[tokio::test]
async fn micro_trace_aral_celeste_reveal_after_kill() {
    assert_reentry("aral_celeste_reveal_after_kill");
}

#[tokio::test]
async fn micro_trace_aral_ylva_opening_reveal() {
    assert_reentry("aral_ylva_opening_reveal");
}

#[tokio::test]
async fn micro_trace_aral_rank_lyra_sigil() {
    assert_micro_trace("aral_rank_lyra_sigil");
}

#[tokio::test]
async fn micro_trace_aral_rank_lance_wall() {
    assert_micro_trace("aral_rank_lance_wall");
}

#[tokio::test]
async fn micro_trace_aral_rank_celeste_solar_storm() {
    assert_micro_trace("aral_rank_celeste_solar_storm");
}

#[tokio::test]
async fn micro_trace_aral_rank_amael_elbow_drop() {
    assert_micro_trace("aral_rank_amael_elbow_drop");
}

#[tokio::test]
async fn micro_trace_aral_rank_reim_chill_winds() {
    assert_micro_trace("aral_rank_reim_chill_winds");
}

#[tokio::test]
async fn micro_trace_aral_rank_ardan_vanguard() {
    assert_micro_trace("aral_rank_ardan_vanguard");
}

#[tokio::test]
async fn micro_trace_aral_rank_ringo_crystal_hellfire() {
    assert_micro_trace("aral_rank_ringo_crystal_hellfire");
}

#[tokio::test]
async fn micro_trace_aral_rank_karas_typhoon() {
    assert_micro_trace("aral_rank_karas_typhoon");
}

#[tokio::test]
async fn micro_trace_aral_rank_baptiste_shade() {
    assert_micro_trace("aral_rank_baptiste_shade");
}

#[tokio::test]
async fn micro_trace_aral_rank_magnus_missile() {
    assert_micro_trace("aral_rank_magnus_missile");
}

#[tokio::test]
async fn micro_trace_aral_rank_skaarf_goop() {
    assert_micro_trace("aral_rank_skaarf_goop");
}

#[tokio::test]
async fn micro_trace_aral_rank_caine_draw() {
    assert_micro_trace("aral_rank_caine_draw");
}

#[tokio::test]
async fn micro_trace_aral_rank_blackfeather_feint() {
    assert_micro_trace("aral_rank_blackfeather_feint");
}

#[tokio::test]
async fn micro_trace_aral_rank_ylva_rearm() {
    assert_micro_trace("aral_rank_ylva_rearm");
}

#[tokio::test]
async fn micro_trace_aral_lyra_hourglass_pulses() {
    assert_micro_trace("aral_lyra_hourglass_pulses");
}

#[tokio::test]
async fn micro_trace_aral_lance_treads_pulses() {
    assert_micro_trace("aral_lance_treads_pulses");
}

#[tokio::test]
async fn micro_trace_aral_reim_twin_bit_pulses() {
    assert_micro_trace("aral_reim_twin_bit_pulses");
}

#[tokio::test]
async fn micro_trace_aral_rona_defense_pulses() {
    assert_micro_trace("aral_rona_defense_pulses");
}

#[tokio::test]
async fn micro_trace_aral_karas_oakheart_pulses() {
    assert_micro_trace("aral_karas_oakheart_pulses");
}

#[tokio::test]
async fn micro_trace_aral_ylva_battery_pulses() {
    assert_micro_trace("aral_ylva_battery_pulses");
}

#[tokio::test]
async fn micro_trace_aral_skye_salvo_pulses() {
    assert_micro_trace("aral_skye_salvo_pulses");
}

#[tokio::test]
async fn micro_trace_aral_alpha_departure_ff8a() {
    assert_respawn_pulses_from("aral_alpha_departure_ff8a", 3);
}

#[tokio::test]
async fn micro_trace_aral_ylva_departure_8033() {
    assert_respawn_pulses_from("aral_ylva_departure_8033", 4);
}

#[tokio::test]
async fn micro_trace_aral_amael_departure_b98d() {
    assert_respawn_pulses_from("aral_amael_departure_b98d", 1);
}

#[tokio::test]
async fn micro_trace_aral_rona_departure_8454() {
    assert_respawn_pulses_from("aral_rona_departure_8454", 2);
}

#[tokio::test]
async fn micro_trace_aral_idris_departure_2f70() {
    assert_respawn_pulses_from("aral_idris_departure_2f70", 5);
}

#[tokio::test]
async fn micro_trace_aral_ringo_departure_8454() {
    assert_respawn_pulses_from("aral_ringo_departure_8454", 6);
}

#[tokio::test]
async fn micro_trace_aral_karas_leaves_sight() {
    assert_reentry("aral_karas_leaves_sight");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_wave_credit() {
    assert_micro_trace("rise_solo_baron_wave_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_wave_credit() {
    assert_micro_trace("rise_solo_inara_wave_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_idris_wave_credit() {
    assert_micro_trace("rise_solo_idris_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_idris_wave_credit() {
    assert_micro_trace("aral_idris_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_amael_wave_credit() {
    assert_micro_trace("aral_amael_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_saw_wave_credit() {
    assert_micro_trace("aral_saw_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_caine_wave_credit() {
    assert_micro_trace("aral_caine_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_skye_wave_credit() {
    assert_micro_trace("aral_skye_wave_credit");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_blade() {
    assert_micro_trace("aral_lorelai_blade");
}

#[tokio::test]
async fn micro_trace_aral_varya_opening_crystal() {
    assert_micro_trace("aral_varya_opening_crystal");
}

#[tokio::test]
async fn micro_trace_aral_celeste_opening_crystal() {
    assert_micro_trace("aral_celeste_opening_crystal");
}

#[tokio::test]
async fn micro_trace_aral_ardan_twin_blades() {
    assert_micro_trace("aral_ardan_twin_blades");
}

#[tokio::test]
async fn micro_trace_aral_karas_twin_crystals() {
    assert_micro_trace("aral_karas_twin_crystals");
}

#[tokio::test]
async fn micro_trace_aral_varya_crystal_defense() {
    assert_micro_trace("aral_varya_crystal_defense");
}

#[tokio::test]
async fn micro_trace_aral_ylva_opening_weapon() {
    assert_micro_trace("aral_ylva_opening_weapon");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_opening_banner() {
    assert_micro_trace("rise_solo_inara_opening_banner");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_double_bit() {
    assert_micro_trace("rise_solo_varya_double_bit");
}

#[tokio::test]
async fn micro_trace_aral_bloodsong_interrupts_inara_lance() {
    assert_micro_trace("aral_bloodsong_interrupts_inara_lance");
}

#[tokio::test]
async fn micro_trace_aral_varya_caine_flares() {
    assert_stun_interrupts("aral_varya_caine_flares", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_caine_boots() {
    assert_stun_interrupts("aral_varya_caine_boots", 15);
}

#[tokio::test]
async fn micro_trace_aral_amael_interrupts_inara() {
    assert_stun_interrupts("aral_amael_interrupts_inara", 15);
}

#[tokio::test]
async fn micro_trace_aral_amael_interrupts_ringo() {
    assert_stun_interrupts("aral_amael_interrupts_ringo", 13);
}

#[tokio::test]
async fn micro_trace_aral_lance_second_alpha() {
    assert_micro_trace("aral_lance_second_alpha");
}

#[tokio::test]
async fn micro_trace_aral_lyra_ends_idris_double() {
    assert_micro_trace("aral_lyra_ends_idris_double");
}

#[tokio::test]
async fn micro_trace_aral_ardan_avenges_karas() {
    assert_micro_trace("aral_ardan_avenges_karas");
}

#[tokio::test]
async fn micro_trace_aral_lance_public_shop_ff8a() {
    assert_public_shop("aral_lance_public_shop_ff8a", 6313);
}

#[tokio::test]
async fn micro_trace_aral_varya_public_shop_ff8a() {
    assert_public_shop("aral_varya_public_shop_ff8a", 9243);
}

#[tokio::test]
async fn micro_trace_aral_amael_public_shop_8033() {
    assert_public_shop("aral_amael_public_shop_8033", 9214);
}

#[tokio::test]
async fn micro_trace_aral_lance_public_shop_b98d() {
    assert_public_shop("aral_lance_public_shop_b98d", 7648);
}

#[tokio::test]
async fn micro_trace_aral_ardan_public_shop_8454() {
    assert_public_shop("aral_ardan_public_shop_8454", 8565);
}

#[tokio::test]
async fn micro_trace_aral_ylva_public_shop_2bec() {
    assert_public_shop("aral_ylva_public_shop_2bec", 8310);
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_public_shop_2f70() {
    assert_public_shop("aral_blackfeather_public_shop_2f70", 9085);
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_lane_payout() {
    assert_micro_trace("rise_solo_varya_lane_payout");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_lane_payout() {
    assert_micro_trace("rise_solo_inara_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_alpha_lane_payout() {
    assert_micro_trace("aral_alpha_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_lane_payout() {
    assert_micro_trace("aral_lance_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_lyra_lane_payout() {
    assert_micro_trace("aral_lyra_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_varya_lane_payout() {
    assert_micro_trace("aral_varya_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_ylva_lane_payout() {
    assert_micro_trace("aral_ylva_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_reim_lane_payout() {
    assert_micro_trace("aral_reim_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_celeste_lane_payout() {
    assert_micro_trace("aral_celeste_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_caine_lane_payout() {
    assert_micro_trace("aral_caine_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_glaive_lane_payout() {
    assert_micro_trace("aral_glaive_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lane_payout() {
    assert_micro_trace("aral_ringo_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_rona_lane_payout() {
    assert_micro_trace("aral_rona_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_karas_lane_payout() {
    assert_micro_trace("aral_karas_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_ardan_lane_payout() {
    assert_micro_trace("aral_ardan_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_lane_payout() {
    assert_micro_trace("aral_skaarf_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_lane_payout() {
    assert_micro_trace("aral_blackfeather_lane_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_flask_ff8a_level_8() {
    assert_micro_trace("aral_lance_flask_ff8a_level_8");
}

#[tokio::test]
async fn micro_trace_aral_varya_flask_ff8a_level_9() {
    assert_micro_trace("aral_varya_flask_ff8a_level_9");
}

#[tokio::test]
async fn micro_trace_aral_lyra_flask_ff8a_level_10() {
    assert_micro_trace("aral_lyra_flask_ff8a_level_10");
}

#[tokio::test]
async fn micro_trace_aral_lance_flask_ff8a_level_11() {
    assert_micro_trace("aral_lance_flask_ff8a_level_11");
}

#[tokio::test]
async fn micro_trace_aral_idris_flask_ff8a_level_11() {
    assert_micro_trace("aral_idris_flask_ff8a_level_11");
}

#[tokio::test]
async fn micro_trace_aral_varya_flask_ff8a_level_11() {
    assert_micro_trace("aral_varya_flask_ff8a_level_11");
}

#[tokio::test]
async fn micro_trace_aral_celeste_flask_8033_level_8() {
    assert_micro_trace("aral_celeste_flask_8033_level_8");
}

#[tokio::test]
async fn micro_trace_aral_caine_flask_8033_level_8() {
    assert_micro_trace("aral_caine_flask_8033_level_8");
}

#[tokio::test]
async fn micro_trace_aral_ardan_flask_8454_level_8() {
    assert_micro_trace("aral_ardan_flask_8454_level_8");
}

#[tokio::test]
async fn micro_trace_aral_ringo_flask_8454_level_8() {
    assert_micro_trace("aral_ringo_flask_8454_level_8");
}

#[tokio::test]
async fn micro_trace_aral_karas_flask_8454_level_10() {
    assert_micro_trace("aral_karas_flask_8454_level_10");
}

#[tokio::test]
async fn micro_trace_aral_ardan_flask_8454_level_10() {
    assert_micro_trace("aral_ardan_flask_8454_level_10");
}

#[tokio::test]
async fn micro_trace_aral_ringo_flask_8454_level_10() {
    assert_micro_trace("aral_ringo_flask_8454_level_10");
}

#[tokio::test]
async fn micro_trace_aral_ardan_flask_8454_level_12() {
    assert_micro_trace("aral_ardan_flask_8454_level_12");
}

#[tokio::test]
async fn micro_trace_aral_ringo_flask_8454_level_12() {
    assert_micro_trace("aral_ringo_flask_8454_level_12");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_flask_2bec_level_9() {
    assert_micro_trace("aral_skaarf_flask_2bec_level_9");
}

#[tokio::test]
async fn micro_trace_aral_ylva_flask_2bec_level_9() {
    assert_micro_trace("aral_ylva_flask_2bec_level_9");
}

#[tokio::test]
async fn micro_trace_aral_varya_flask_2bec_level_8() {
    assert_micro_trace("aral_varya_flask_2bec_level_8");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_flask_2f70_level_9() {
    assert_micro_trace("aral_blackfeather_flask_2f70_level_9");
}

#[tokio::test]
async fn micro_trace_aral_varya_battery_boots() {
    assert_micro_trace("aral_varya_battery_boots");
}

#[tokio::test]
async fn micro_trace_aral_varya_twin_bits() {
    assert_micro_trace("aral_varya_twin_bits");
}

#[tokio::test]
async fn micro_trace_aral_ylva_lifesteal() {
    assert_micro_trace("aral_ylva_lifesteal");
}

#[tokio::test]
async fn micro_trace_aral_amael_opening_pair() {
    assert_micro_trace("aral_amael_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_ringo_battery_mask() {
    assert_micro_trace("aral_ringo_battery_mask");
}

#[tokio::test]
async fn micro_trace_aral_glaive_lifesteal() {
    assert_micro_trace("aral_glaive_lifesteal");
}

#[tokio::test]
async fn micro_trace_aral_inara_opening_pair() {
    assert_micro_trace("aral_inara_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_rona_banner_boots() {
    assert_micro_trace("aral_rona_banner_boots");
}

#[tokio::test]
async fn micro_trace_aral_karas_opening_pair() {
    assert_micro_trace("aral_karas_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_ardan_opening_upgrades() {
    assert_micro_trace("aral_ardan_opening_upgrades");
}

#[tokio::test]
async fn micro_trace_aral_caine_opening_pair() {
    assert_micro_trace("aral_caine_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_yates_twin_blades() {
    assert_micro_trace("aral_yates_twin_blades");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_battery() {
    assert_micro_trace("aral_skaarf_battery");
}

#[tokio::test]
async fn micro_trace_aral_varya_boots_battery() {
    assert_micro_trace("aral_varya_boots_battery");
}

#[tokio::test]
async fn micro_trace_aral_idris_opening_pair() {
    assert_micro_trace("aral_idris_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_ylva_opening_defense() {
    assert_micro_trace("aral_ylva_opening_defense");
}

#[tokio::test]
async fn micro_trace_aral_gwen_opening_pair() {
    assert_micro_trace("aral_gwen_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_twin_bits() {
    assert_micro_trace("aral_blackfeather_twin_bits");
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_idris_bit() {
    assert_stun_interrupts("aral_varya_stuns_idris_bit", 20);
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_alpha_mask() {
    assert_stun_interrupts("aral_varya_stuns_alpha_mask", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_idris_salvo() {
    assert_stun_interrupts("aral_varya_stuns_idris_salvo", 20);
}

#[tokio::test]
async fn micro_trace_aral_amael_stuns_reim() {
    assert_stun_interrupts("aral_amael_stuns_reim", 13);
}

#[tokio::test]
async fn micro_trace_aral_glaive_stuns_inara() {
    assert_stun_interrupts("aral_glaive_stuns_inara", 15);
}

#[tokio::test]
async fn micro_trace_aral_magnus_stuns_saw() {
    assert_stun_interrupts("aral_magnus_stuns_saw", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_caine() {
    assert_stun_interrupts("aral_varya_stuns_caine", 15);
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_caine_infusion() {
    assert_stun_interrupts("aral_varya_stuns_caine_infusion", 15);
}

#[tokio::test]
async fn micro_trace_aral_bloodsong_second_ringo_lance() {
    assert_micro_trace("aral_bloodsong_second_ringo_lance");
}

#[tokio::test]
async fn micro_trace_aral_lyra_lance_varya_finish_alpha() {
    assert_micro_trace("aral_lyra_lance_varya_finish_alpha");
}

#[tokio::test]
async fn micro_trace_aral_lance_ends_idris_run() {
    assert_micro_trace("aral_lance_ends_idris_run");
}

#[tokio::test]
async fn micro_trace_aral_lyra_reappears() {
    assert_reentry("aral_lyra_reappears");
}

#[tokio::test]
async fn micro_trace_aral_ylva_reappears() {
    assert_reentry("aral_ylva_reappears");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_reappears() {
    assert_reentry("aral_blackfeather_reappears");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_siege_credit() {
    assert_micro_trace("rise_solo_varya_siege_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_ranged_credit() {
    assert_micro_trace("rise_solo_varya_ranged_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_ranged_credit() {
    assert_micro_trace("rise_solo_baron_ranged_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_siege_credit() {
    assert_micro_trace("rise_solo_baron_siege_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_idris_ranged_credit() {
    assert_micro_trace("rise_solo_idris_ranged_credit");
}

#[tokio::test]
async fn micro_trace_aral_varya_breaks_idris_opening() {
    assert_stun_interrupts("aral_varya_breaks_idris_opening", 21);
}

#[tokio::test]
async fn micro_trace_aral_idris_lead_credit() {
    assert_micro_trace("aral_idris_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_lance_lead_credit() {
    assert_micro_trace("aral_lance_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_lyra_level_9_departure() {
    assert_public_shop("aral_lyra_level_9_departure", 11731);
}

#[tokio::test]
async fn micro_trace_aral_lyra_chargers_lifespring() {
    assert_micro_trace("aral_lyra_chargers_lifespring");
}

#[tokio::test]
async fn micro_trace_aral_varya_level_9_departure() {
    assert_public_shop("aral_varya_level_9_departure", 12042);
}

#[tokio::test]
async fn micro_trace_aral_lance_level_10_departure() {
    assert_public_shop("aral_lance_level_10_departure", 12337);
}

#[tokio::test]
async fn micro_trace_aral_alpha_level_10_departure() {
    assert_respawn_pulses("aral_alpha_level_10_departure");
}

#[tokio::test]
async fn micro_trace_aral_idris_level_12_departure() {
    assert_respawn_pulses("aral_idris_level_12_departure");
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_idris_final_build() {
    assert_stun_interrupts("aral_varya_interrupts_idris_final_build", 20);
}

#[tokio::test]
async fn micro_trace_aral_amael_interrupts_ylva() {
    assert_stun_interrupts("aral_amael_interrupts_ylva", 16);
}

#[tokio::test]
async fn micro_trace_aral_reim_lead_credit() {
    assert_micro_trace("aral_reim_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_amael_reappears() {
    assert_reentry("aral_amael_reappears");
}

#[tokio::test]
async fn micro_trace_aral_amael_second_reim_punch() {
    assert_stun_interrupts("aral_amael_second_reim_punch", 13);
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_6_departure() {
    assert_respawn_pulses("aral_ylva_level_6_departure");
}

#[tokio::test]
async fn micro_trace_aral_reim_level_9_departure() {
    assert_respawn_pulses("aral_reim_level_9_departure");
}

#[tokio::test]
async fn micro_trace_aral_lance_opening_upgrades() {
    assert_micro_trace("aral_lance_opening_upgrades");
}

#[tokio::test]
async fn micro_trace_aral_rona_level_4_departure() {
    assert_respawn_pulses("aral_rona_level_4_departure");
}

#[tokio::test]
async fn micro_trace_aral_glaive_level_7_departure() {
    assert_respawn_pulses("aral_glaive_level_7_departure");
}

#[tokio::test]
async fn micro_trace_aral_amael_lead_credit() {
    assert_micro_trace("aral_amael_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_ringo_level_7_departure() {
    assert_public_shop("aral_ringo_level_7_departure", 8416);
}

#[tokio::test]
async fn micro_trace_aral_lorelai_steel_sins() {
    assert_micro_trace("aral_lorelai_steel_sins");
}

#[tokio::test]
async fn micro_trace_aral_ringo_twin_bits() {
    assert_micro_trace("aral_ringo_twin_bits");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_opening_upgrades() {
    assert_micro_trace("aral_blackfeather_opening_upgrades");
}

#[tokio::test]
async fn micro_trace_aral_ringo_salvo_infusion() {
    assert_micro_trace("aral_ringo_salvo_infusion");
}

#[tokio::test]
async fn micro_trace_aral_karas_lead_credit() {
    assert_micro_trace("aral_karas_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_rona_lead_credit() {
    assert_micro_trace("aral_rona_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_karas_level_10_departure() {
    assert_public_shop("aral_karas_level_10_departure", 9295);
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_level_11_departure() {
    assert_public_shop("aral_blackfeather_level_11_departure", 12718);
}

#[tokio::test]
async fn micro_trace_aral_lorelai_level_12_departure() {
    assert_respawn_pulses("aral_lorelai_level_12_departure");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_opening_pair() {
    assert_micro_trace("aral_baptiste_opening_pair");
}

#[tokio::test]
async fn micro_trace_aral_magnus_second_saw_stun() {
    assert_stun_interrupts("aral_magnus_second_saw_stun", 14);
}

#[tokio::test]
async fn micro_trace_aral_saw_level_5_departure() {
    assert_respawn_pulses("aral_saw_level_5_departure");
}

#[tokio::test]
async fn micro_trace_aral_caine_salvo_eulogies() {
    assert_micro_trace("aral_caine_salvo_eulogies");
}

#[tokio::test]
async fn micro_trace_aral_varya_level_6_departure() {
    assert_public_shop("aral_varya_level_6_departure", 6788);
}

#[tokio::test]
async fn micro_trace_aral_yates_level_6_departure() {
    assert_respawn_pulses("aral_yates_level_6_departure");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_reappears() {
    assert_reentry("aral_skaarf_reappears");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_lead_credit() {
    assert_micro_trace("aral_skaarf_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_caine_lead_credit() {
    assert_micro_trace("aral_caine_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_level_8_departure() {
    assert_public_shop("aral_skaarf_level_8_departure", 9558);
}

#[tokio::test]
async fn micro_trace_aral_caine_level_10_departure() {
    assert_respawn_pulses("aral_caine_level_10_departure");
}

#[tokio::test]
async fn micro_trace_aral_skye_salvo_boots() {
    assert_micro_trace("aral_skye_salvo_boots");
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_7_departure() {
    assert_public_shop("aral_ylva_level_7_departure", 9654);
}

#[tokio::test]
async fn micro_trace_aral_gwen_level_7_departure() {
    assert_public_shop("aral_gwen_level_7_departure", 10004);
}

#[tokio::test]
async fn micro_trace_aral_gwen_shatterglass_chargers() {
    assert_micro_trace("aral_gwen_shatterglass_chargers");
}

#[tokio::test]
async fn micro_trace_aral_skye_level_7_departure() {
    assert_respawn_pulses("aral_skye_level_7_departure");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_lead_credit() {
    assert_micro_trace("aral_blackfeather_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_skye_lead_credit() {
    assert_micro_trace("aral_skye_lead_credit");
}

#[tokio::test]
async fn micro_trace_aral_lance_lyra_varya_first_alpha() {
    assert_micro_trace("aral_lance_lyra_varya_first_alpha");
}

fn assert_shared_wave(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let start = packets
        .iter()
        .position(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ActorDeath)
        .unwrap();
    let payout = &packets[start..];
    let mut handles = Vec::new();
    for (index, expected) in fixture.expected_sequence.iter().enumerate() {
        let actual = payout[index];
        assert!(
            expected.accepts(actual),
            "{id} payout step {index}: {actual:?}"
        );
        if actual.opcode == Opcode::ApplyBuffExtended {
            let seat =
                if fixture.pre_state.lane_allies.len() == 2 && !fixture.pre_state.prior_last_hit {
                    TEAMMATE2_SEAT
                } else {
                    TEAMMATE_SEAT
                };
            assert_eq!(
                actual.buff_source,
                Some(u32::from(wire_id(seat as u32 + 1)))
            );
            handles.push(actual.instance.unwrap());
        }
    }
    assert_eq!(handles.len(), 2);
    assert_ne!(handles[0], handles[1]);
}

#[tokio::test]
async fn micro_trace_aral_varya_lance_shared_tank() {
    assert_shared_wave("aral_varya_lance_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_alpha_idris_shared_lead() {
    assert_shared_wave("aral_alpha_idris_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_varya_lance_shared_lead() {
    assert_shared_wave("aral_varya_lance_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_idris_lorelai_shared_ranged() {
    assert_shared_wave("aral_idris_lorelai_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_ylva_reim_shared_tank() {
    assert_shared_wave("aral_ylva_reim_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_celeste_amael_shared_lead() {
    assert_shared_wave("aral_celeste_amael_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_caine_amael_shared_lead() {
    assert_shared_wave("aral_caine_amael_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_celeste_amael_shared_tank() {
    assert_shared_wave("aral_celeste_amael_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_inara_ringo_shared_ranged() {
    assert_shared_wave("aral_inara_ringo_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_ringo_inara_shared_lead() {
    assert_shared_wave("aral_ringo_inara_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_inara_lance_shared_lead() {
    assert_shared_wave("aral_inara_lance_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_rona_ringo_shared_tank() {
    assert_shared_wave("aral_rona_ringo_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_karas_blackfeather_shared_tank() {
    assert_shared_wave("aral_karas_blackfeather_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lorelai_shared_lead() {
    assert_shared_wave("aral_ringo_lorelai_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_ardan_blackfeather_shared_ranged() {
    assert_shared_wave("aral_ardan_blackfeather_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_shared_tank() {
    assert_shared_wave("aral_vox_magnus_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_magnus_vox_shared_lead() {
    assert_shared_wave("aral_magnus_vox_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_vox_baptiste_assisted_shared_tank() {
    assert_shared_wave("aral_vox_baptiste_assisted_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_shared_ranged() {
    assert_shared_wave("aral_vox_magnus_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_ylva_shared_lead() {
    assert_shared_wave("aral_skaarf_ylva_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_varya_ylva_shared_ranged() {
    assert_shared_wave("aral_varya_ylva_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_caine_yates_shared_tank() {
    assert_shared_wave("aral_caine_yates_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_varya_ylva_shared_lead() {
    assert_shared_wave("aral_varya_ylva_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ylva_shared_tank() {
    assert_shared_wave("aral_blackfeather_ylva_shared_tank");
}

#[tokio::test]
async fn micro_trace_aral_gwen_ylva_shared_lead() {
    assert_shared_wave("aral_gwen_ylva_shared_lead");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ylva_shared_ranged() {
    assert_shared_wave("aral_blackfeather_ylva_shared_ranged");
}

#[tokio::test]
async fn micro_trace_aral_idris_skye_shared_tank() {
    assert_shared_wave("aral_idris_skye_shared_tank");
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_skye_shared_lane() {
    assert_shared_wave("rise_solo_alpha_skye_shared_lane");
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_skye_shared_ranged() {
    assert_shared_wave("rise_solo_alpha_skye_shared_ranged");
}

#[tokio::test]
async fn micro_trace_rise_solo_skye_alpha_shared_siege() {
    assert_shared_wave("rise_solo_skye_alpha_shared_siege");
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_idris_flask() {
    assert_stun_interrupts("aral_varya_interrupts_idris_flask", 21);
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_idris_spent_infusion() {
    assert_stun_interrupts("aral_varya_interrupts_idris_spent_infusion", 20);
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_alpha_shroud() {
    assert_stun_interrupts("aral_varya_interrupts_alpha_shroud", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_alpha_after_harvest() {
    assert_stun_interrupts("aral_varya_interrupts_alpha_after_harvest", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_interrupts_alpha_lifesteal() {
    assert_stun_interrupts("aral_varya_interrupts_alpha_lifesteal", 14);
}

#[tokio::test]
async fn micro_trace_aral_idris_level_9_return() {
    assert_respawn_pulses("aral_idris_level_9_return");
}

#[tokio::test]
async fn micro_trace_aral_lyra_level_11_return() {
    assert_public_shop("aral_lyra_level_11_return", 14370);
}

#[tokio::test]
async fn micro_trace_aral_alpha_level_12_return() {
    assert_respawn_pulses_from("aral_alpha_level_12_return", 3);
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_7_return() {
    assert_respawn_pulses_from("aral_ylva_level_7_return", 4);
}

#[tokio::test]
async fn micro_trace_aral_ardan_level_11_return() {
    assert_public_shop("aral_ardan_level_11_return", 9633);
}

#[tokio::test]
async fn micro_trace_aral_karas_level_12_return() {
    assert_public_shop("aral_karas_level_12_return", 11036);
}

#[tokio::test]
async fn micro_trace_aral_ringo_level_12_return() {
    assert_respawn_pulses_from("aral_ringo_level_12_return", 6);
}

#[tokio::test]
async fn micro_trace_aral_ardan_level_12_return() {
    assert_public_shop("aral_ardan_level_12_return", 12191);
}

#[tokio::test]
async fn micro_trace_aral_varya_level_7_return() {
    assert_public_shop("aral_varya_level_7_return", 9796);
}

#[tokio::test]
async fn micro_trace_aral_idris_level_7_return() {
    assert_respawn_pulses_from("aral_idris_level_7_return", 5);
}

#[tokio::test]
async fn micro_trace_aral_glaive_level_twisted_stroke() {
    assert_micro_trace("aral_glaive_level_twisted_stroke");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_level_rose_8454() {
    assert_micro_trace("aral_blackfeather_level_rose_8454");
}

#[tokio::test]
async fn micro_trace_aral_ylva_level_fang() {
    assert_micro_trace("aral_ylva_level_fang");
}

#[tokio::test]
async fn micro_trace_aral_lance_pierce_blade() {
    assert_micro_trace("aral_lance_pierce_blade");
}

#[tokio::test]
async fn micro_trace_aral_amael_book_shooter() {
    assert_micro_trace("aral_amael_book_shooter");
}

#[tokio::test]
async fn micro_trace_aral_ringo_twin_bit_shatterglass() {
    assert_micro_trace("aral_ringo_twin_bit_shatterglass");
}

#[tokio::test]
async fn micro_trace_aral_caine_first_salvo_bonesaw() {
    assert_micro_trace("aral_caine_first_salvo_bonesaw");
}

#[tokio::test]
async fn micro_trace_aral_idris_infused_current() {
    let fixture = load("aral_idris_infused_current");
    let (mut replay, start) = run_action(&fixture);
    let original: Vec<_> = replay
        .definitions
        .iter()
        .filter_map(|(&id, &def)| (def == 823).then_some(id))
        .collect();
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let receipt = &packets[..12];
    assert_eq!(fixture.expected_sequence.len(), receipt.len());
    for (expected, actual) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(expected.accepts(*actual), "{actual:?}");
    }
    // The next tick includes independent stamina income and shop renewals.
    assert!(
        !packets[12..]
            .iter()
            .any(|p| p.actor == ActorRoleOnWire::Subject
                && (matches!(
                    p.opcode,
                    Opcode::ModifyActorAttribute | Opcode::ConsumeItem | Opcode::ItemGrant
                ) || matches!(
                    p.detail,
                    PacketDetail::Buff {
                        definition: Some(823 | 296)
                    }
                )))
    );
    assert_eq!(original, [receipt[3].instance.unwrap()]);
    assert_ne!(receipt[3].instance, receipt[8].instance);
    assert_eq!(
        [receipt[8].buff_source, receipt[11].buff_source],
        [Some(1500); 2]
    );
    assert_eq!(
        receipt
            .iter()
            .filter_map(|p| match p.detail {
                PacketDetail::Attribute { value, .. } => Some(value.to_bits()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [
            0xc234_0000,
            0xc073_3333,
            0x4234_0000,
            0x4073_3333,
            0x3ecc_cccd
        ]
    );
}

fn assert_upgrade_receipt(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let subject: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject)
        .collect();
    for (index, expected) in fixture.expected_sequence.iter().enumerate() {
        let actual = subject[index];
        assert!(
            expected.accepts(*actual),
            "{id} receipt step {index}: {actual:?}"
        );
        if actual.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(actual.buff_source, Some(1500));
        }
    }
}

#[tokio::test]
async fn micro_trace_aral_lyra_lance_tank_payout() {
    assert_shared_wave("aral_lyra_lance_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_idris_alpha_lead_payout() {
    assert_shared_wave("aral_idris_alpha_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_varya_tank_payout() {
    assert_shared_wave("aral_lance_varya_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_varya_lead_payout() {
    assert_shared_wave("aral_lance_varya_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_caine_amael_tank_payout() {
    assert_shared_wave("aral_caine_amael_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_reim_ylva_tank_payout() {
    assert_shared_wave("aral_reim_ylva_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_celeste_amael_ranged_payout() {
    assert_shared_wave("aral_celeste_amael_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_caine_celeste_ranged_payout() {
    assert_shared_wave("aral_caine_celeste_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_ringo_tank_payout() {
    assert_shared_wave("aral_lance_ringo_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_ringo_inara_lead_payout() {
    assert_shared_wave("aral_ringo_inara_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_lance_ringo_ranged_payout() {
    assert_shared_wave("aral_lance_ringo_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_ardan_karas_tank_payout() {
    assert_shared_wave("aral_ardan_karas_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lorelai_tank_payout() {
    assert_shared_wave("aral_ringo_lorelai_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_karas_lead_payout() {
    assert_shared_wave("aral_blackfeather_karas_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_karas_ardan_lead_payout() {
    assert_shared_wave("aral_karas_ardan_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_ringo_lead_payout() {
    assert_shared_wave("aral_lorelai_ringo_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_ranged_payout() {
    assert_shared_wave("aral_vox_magnus_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_lead_payout() {
    assert_shared_wave("aral_vox_magnus_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_magnus_vox_tank_payout() {
    assert_shared_wave("aral_magnus_vox_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_ylva_skaarf_ranged_payout() {
    assert_shared_wave("aral_ylva_skaarf_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_varya_ylva_tank_payout() {
    assert_shared_wave("aral_varya_ylva_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_ylva_skaarf_lead_payout() {
    assert_shared_wave("aral_ylva_skaarf_lead_payout");
}

#[tokio::test]
async fn micro_trace_aral_gwen_ylva_tank_payout() {
    assert_shared_wave("aral_gwen_ylva_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_ylva_gwen_ranged_payout() {
    assert_shared_wave("aral_ylva_gwen_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_skye_idris_tank_payout() {
    assert_shared_wave("aral_skye_idris_tank_payout");
}

#[tokio::test]
async fn micro_trace_aral_idris_infusion_prism() {
    assert_upgrade_receipt("aral_idris_infusion_prism");
}

#[tokio::test]
async fn micro_trace_aral_alpha_shroud() {
    assert_upgrade_receipt("aral_alpha_shroud");
}

#[tokio::test]
async fn micro_trace_aral_varya_battery_upgrade() {
    assert_upgrade_receipt("aral_varya_battery_upgrade");
}

#[tokio::test]
async fn micro_trace_aral_ylva_salvo() {
    assert_upgrade_receipt("aral_ylva_salvo");
}

#[tokio::test]
async fn micro_trace_aral_amael_shroud() {
    assert_upgrade_receipt("aral_amael_shroud");
}

#[tokio::test]
async fn micro_trace_aral_amael_lifespring() {
    assert_upgrade_receipt("aral_amael_lifespring");
}

#[tokio::test]
async fn micro_trace_aral_karas_current() {
    assert_upgrade_receipt("aral_karas_current");
}

#[tokio::test]
async fn micro_trace_aral_karas_shatterglass() {
    assert_upgrade_receipt("aral_karas_shatterglass");
}

#[tokio::test]
async fn micro_trace_aral_karas_chargers() {
    assert_upgrade_receipt("aral_karas_chargers");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_six_sins() {
    assert_upgrade_receipt("aral_blackfeather_six_sins");
}

#[tokio::test]
async fn micro_trace_aral_karas_shroud() {
    assert_upgrade_receipt("aral_karas_shroud");
}

#[tokio::test]
async fn micro_trace_aral_rona_bonesaw() {
    assert_upgrade_receipt("aral_rona_bonesaw");
}

#[tokio::test]
async fn micro_trace_aral_caine_sorrowblade() {
    assert_upgrade_receipt("aral_caine_sorrowblade");
}

#[tokio::test]
async fn micro_trace_aral_varya_prism_shatterglass() {
    assert_upgrade_receipt("aral_varya_prism_shatterglass");
}

#[tokio::test]
async fn micro_trace_aral_varya_shooter_salvo() {
    assert_upgrade_receipt("aral_varya_shooter_salvo");
}

#[tokio::test]
async fn micro_trace_aral_ylva_spellfire() {
    assert_upgrade_receipt("aral_ylva_spellfire");
}

#[tokio::test]
async fn micro_trace_aral_varya_warmail() {
    assert_upgrade_receipt("aral_varya_warmail");
}

#[tokio::test]
async fn micro_trace_aral_skye_shatterglass() {
    assert_upgrade_receipt("aral_skye_shatterglass");
}

#[tokio::test]
async fn micro_trace_aral_varya_stops_level_six_idris() {
    assert_stun_interrupts("aral_varya_stops_level_six_idris", 20);
}

#[tokio::test]
async fn micro_trace_aral_varya_stops_alpha_twin_shooters() {
    assert_stun_interrupts("aral_varya_stops_alpha_twin_shooters", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_stops_alpha_after_battery() {
    assert_stun_interrupts("aral_varya_stops_alpha_after_battery", 14);
}

#[tokio::test]
async fn micro_trace_aral_varya_stops_alpha_full_mask() {
    assert_stun_interrupts("aral_varya_stops_alpha_full_mask", 14);
}

#[tokio::test]
async fn micro_trace_aral_ylva_late_recharge() {
    assert_respawn_pulses("aral_ylva_late_recharge");
}

#[tokio::test]
async fn micro_trace_aral_karas_late_recharge() {
    assert_respawn_pulses("aral_karas_late_recharge");
}

#[tokio::test]
async fn micro_trace_aral_ringo_late_recharge() {
    assert_respawn_pulses("aral_ringo_late_recharge");
}

#[tokio::test]
async fn micro_trace_aral_rona_late_recharge() {
    assert_respawn_pulses("aral_rona_late_recharge");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_level_two_lane_payout() {
    assert_micro_trace("rise_solo_varya_level_two_lane_payout");
}

#[tokio::test]
async fn micro_trace_rise_solo_idris_siege_payout() {
    assert_micro_trace("rise_solo_idris_siege_payout");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_ranged_payout() {
    assert_micro_trace("rise_solo_tony_ranged_payout");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_rediscovers_lance() {
    assert_reentry("aral_lorelai_rediscovers_lance");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_rediscovers_blackfeather() {
    assert_reentry("aral_lorelai_rediscovers_blackfeather");
}

#[tokio::test]
async fn micro_trace_aral_yates_rediscovers_ylva() {
    assert_reentry("aral_yates_rediscovers_ylva");
}

fn assert_cast_stop(fixture: &MicroTraceFixture, replay: &Replay, start: usize) {
    let [x, z] = fixture.pre_state.position.unwrap();
    let subject = u32::from(wire_id(replay.subject));
    let stops: Vec<_> = replay.client.history[start..]
        .iter()
        .flat_map(|(_, batch)| batch)
        .filter(|m| m.is(Opcode::StopActor))
        .map(|m| halcyon_protocol::StopActorBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|stop| stop.actor == subject)
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].flag, 0);
    assert_eq!(
        stops[0].values.map(f32::to_bits),
        [x, fixture.pre_state.stop_height.unwrap(), z].map(f32::to_bits)
    );
}

fn assert_trace_group(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    if fixture.pre_state.stop_height.is_some() {
        assert_cast_stop(&fixture, &replay, start);
    }
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let expected = &fixture.expected_sequence;
    let start = packets
        .iter()
        .position(|p| expected[0].accepts(*p))
        .unwrap();
    for (index, step) in expected.iter().enumerate() {
        let packet = packets[start + index];
        assert!(step.accepts(packet), "{id} step {index}: {packet:?}");
        if matches!(
            packet.opcode,
            Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended
        ) {
            let source = if packet.actor == ActorRoleOnWire::Target {
                replay.target
            } else {
                replay.subject
            };
            assert_eq!(packet.buff_source, Some(u32::from(wire_id(source))));
        }
    }
    for opcode in [Opcode::PlayPointAbility, Opcode::LevelUp] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == opcode)
                .count(),
            expected.iter().filter(|p| p.opcode == opcode).count()
        );
    }
}

fn assert_flask_group(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let relevant: Vec<_> = packets
        .iter()
        .filter(|p| {
            if p.actor != ActorRoleOnWire::Subject {
                return false;
            }
            match p.detail {
                PacketDetail::Buff {
                    definition: Some(HEALING_FLASK_BUFF),
                } => true,
                PacketDetail::Resource { resource, value } => {
                    resource == ActorResource::Barrier.raw() && value > 0.
                }
                _ => matches!(p.opcode, Opcode::ItemActivated | Opcode::HealthImpact),
            }
        })
        .collect();
    assert_eq!(fixture.expected_sequence.len(), 7);
    assert_eq!(relevant.len(), 7);
    assert_eq!(relevant[1].buff_source, Some(1500));
    for (step, p) in fixture.expected_sequence.iter().zip(relevant) {
        assert!(step.accepts(*p));
    }
}

#[tokio::test]
async fn micro_trace_aral_varya_opening_arc_origin() {
    assert_trace_group("aral_varya_opening_arc_origin");
}

#[tokio::test]
async fn micro_trace_aral_varya_overdrive_arc_origin() {
    assert_trace_group("aral_varya_overdrive_arc_origin");
}

#[tokio::test]
async fn micro_trace_aral_reim_spire_origin() {
    assert_trace_group("aral_reim_spire_origin");
}

#[tokio::test]
async fn micro_trace_aral_celeste_star_origin() {
    assert_trace_group("aral_celeste_star_origin");
}

#[tokio::test]
async fn micro_trace_aral_amael_kick_origin() {
    assert_trace_group("aral_amael_kick_origin");
}

#[tokio::test]
async fn micro_trace_aral_celeste_fourth_star_origin() {
    assert_trace_group("aral_celeste_fourth_star_origin");
}

#[tokio::test]
async fn micro_trace_aral_celeste_collapse_origin() {
    assert_trace_group("aral_celeste_collapse_origin");
}

#[tokio::test]
async fn micro_trace_aral_celeste_overdrive_star_origin() {
    assert_trace_group("aral_celeste_overdrive_star_origin");
}

#[tokio::test]
async fn micro_trace_aral_amael_first_kick_origin() {
    assert_trace_group("aral_amael_first_kick_origin");
}

#[tokio::test]
async fn micro_trace_aral_inara_kick_origin() {
    assert_trace_group("aral_inara_kick_origin");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_on_point_origin() {
    assert_trace_group("aral_blackfeather_on_point_origin");
}

#[tokio::test]
async fn micro_trace_aral_karas_zephyr_origin() {
    assert_trace_group("aral_karas_zephyr_origin");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_splash_origin() {
    assert_trace_group("aral_lorelai_splash_origin");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_fish_food_origin() {
    assert_trace_group("aral_lorelai_fish_food_origin");
}

#[tokio::test]
async fn micro_trace_aral_karas_overdrive_zephyr_origin() {
    assert_trace_group("aral_karas_overdrive_zephyr_origin");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_fourth_splash_origin() {
    assert_trace_group("aral_lorelai_fourth_splash_origin");
}

#[tokio::test]
async fn micro_trace_aral_karas_gust_origin() {
    assert_trace_group("aral_karas_gust_origin");
}

#[tokio::test]
async fn micro_trace_aral_karas_fourth_gust_origin() {
    assert_trace_group("aral_karas_fourth_gust_origin");
}

#[tokio::test]
async fn micro_trace_aral_magnus_missile_origin() {
    assert_trace_group("aral_magnus_missile_origin");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_third_mojo_origin() {
    assert_trace_group("aral_baptiste_third_mojo_origin");
}

#[tokio::test]
async fn micro_trace_aral_magnus_third_missile_origin() {
    assert_trace_group("aral_magnus_third_missile_origin");
}

#[tokio::test]
async fn micro_trace_aral_magnus_pulse_origin() {
    assert_trace_group("aral_magnus_pulse_origin");
}

#[tokio::test]
async fn micro_trace_aral_varya_mid_arc_origin() {
    assert_trace_group("aral_varya_mid_arc_origin");
}

#[tokio::test]
async fn micro_trace_aral_skaarf_goop_origin() {
    assert_trace_group("aral_skaarf_goop_origin");
}

#[tokio::test]
async fn micro_trace_aral_varya_late_arc_origin() {
    assert_trace_group("aral_varya_late_arc_origin");
}

#[tokio::test]
async fn micro_trace_aral_gwen_buckshot_origin() {
    assert_trace_group("aral_gwen_buckshot_origin");
}

#[tokio::test]
async fn micro_trace_aral_gwen_overdrive_buckshot_origin() {
    assert_trace_group("aral_gwen_overdrive_buckshot_origin");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_5() {
    assert_trace_group("aral_alpha_reboot_pool_level_5");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_6() {
    assert_trace_group("aral_alpha_reboot_pool_level_6");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_7() {
    assert_trace_group("aral_alpha_reboot_pool_level_7");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_8() {
    assert_trace_group("aral_alpha_reboot_pool_level_8");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_9() {
    assert_trace_group("aral_alpha_reboot_pool_level_9");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_10() {
    assert_trace_group("aral_alpha_reboot_pool_level_10");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_11() {
    assert_trace_group("aral_alpha_reboot_pool_level_11");
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_pool_level_12() {
    assert_trace_group("aral_alpha_reboot_pool_level_12");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_level_two_lane_credit() {
    assert_trace_group("rise_solo_varya_level_two_lane_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_level_two_ranged_credit() {
    assert_trace_group("rise_solo_varya_level_two_ranged_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_level_two_siege_credit() {
    assert_trace_group("rise_solo_varya_level_two_siege_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_level_two_lane_credit() {
    assert_trace_group("rise_solo_inara_level_two_lane_credit");
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_level_two_lane_credit() {
    assert_trace_group("rise_solo_baron_level_two_lane_credit");
}

#[tokio::test]
async fn micro_trace_aral_lyra_lance_tank_split() {
    assert_shared_wave("aral_lyra_lance_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_alpha_idris_tank_split() {
    assert_shared_wave("aral_alpha_idris_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_alpha_idris_ranged_split() {
    assert_shared_wave("aral_alpha_idris_ranged_split");
}

#[tokio::test]
async fn micro_trace_aral_varya_lance_tank_split() {
    assert_shared_wave("aral_varya_lance_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_kinetic_tracks_amael() {
    assert_reentry("aral_kinetic_tracks_amael");
}

#[tokio::test]
async fn micro_trace_aral_caine_amael_tank_split() {
    assert_shared_wave("aral_caine_amael_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_reim_ranged_split() {
    assert_shared_wave("aral_ylva_reim_ranged_split");
}

#[tokio::test]
async fn micro_trace_aral_celeste_amael_lead_split() {
    assert_shared_wave("aral_celeste_amael_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_caine_amael_lead_split() {
    assert_shared_wave("aral_caine_amael_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_celeste_amael_tank_split() {
    assert_shared_wave("aral_celeste_amael_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lance_tank_split() {
    assert_shared_wave("aral_ringo_lance_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_inara_lance_tank_split() {
    assert_shared_wave("aral_inara_lance_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_tracks_ardan() {
    assert_reentry("aral_lorelai_tracks_ardan");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lorelai_tank_split() {
    assert_shared_wave("aral_ringo_lorelai_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ardan_karas_lead_split() {
    assert_shared_wave("aral_ardan_karas_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_ringo_hero016_tank_split() {
    assert_shared_wave("aral_ringo_hero016_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ringo_hero016_lead_split() {
    assert_shared_wave("aral_ringo_hero016_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ardan_tank_split() {
    assert_shared_wave("aral_blackfeather_ardan_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_tank_split() {
    assert_shared_wave("aral_vox_magnus_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_lead_split() {
    assert_shared_wave("aral_vox_magnus_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_vox_magnus_ranged_split() {
    assert_shared_wave("aral_vox_magnus_ranged_split");
}

#[tokio::test]
async fn micro_trace_aral_vox_baptiste_tank_split() {
    assert_shared_wave("aral_vox_baptiste_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_yates_tracks_ylva() {
    assert_reentry("aral_yates_tracks_ylva");
}

#[tokio::test]
async fn micro_trace_aral_varya_ylva_tank_split() {
    assert_shared_wave("aral_varya_ylva_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_varya_lead_split() {
    assert_shared_wave("aral_ylva_varya_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_hero010_tank_split() {
    assert_shared_wave("aral_ylva_hero010_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_varya_tank_split() {
    assert_shared_wave("aral_ylva_varya_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_varya_hero010_tank_split() {
    assert_shared_wave("aral_varya_hero010_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_gwen_ylva_tank_split() {
    assert_shared_wave("aral_gwen_ylva_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ylva_ranged_split() {
    assert_shared_wave("aral_blackfeather_ylva_ranged_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_gwen_lead_split() {
    assert_shared_wave("aral_ylva_gwen_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_ylva_blackfeather_lead_split() {
    assert_shared_wave("aral_ylva_blackfeather_lead_split");
}

#[tokio::test]
async fn micro_trace_aral_gwen_blackfeather_tank_split() {
    assert_shared_wave("aral_gwen_blackfeather_tank_split");
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_idris_27920() {
    assert_stun_interrupts("aral_varya_stuns_idris_27920", 20);
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_idris_49534() {
    assert_stun_interrupts("aral_varya_stuns_idris_49534", 20);
}

#[tokio::test]
async fn micro_trace_aral_idris_shroud() {
    assert_upgrade_receipt("aral_idris_shroud");
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_alpha_58110() {
    assert_stun_interrupts("aral_varya_stuns_alpha_58110", 14);
}

#[tokio::test]
async fn micro_trace_aral_idris_eclipse_prism() {
    assert_upgrade_receipt("aral_idris_eclipse_prism");
}

#[tokio::test]
async fn micro_trace_aral_varya_stuns_alpha_89381() {
    assert_stun_interrupts("aral_varya_stuns_alpha_89381", 14);
}

#[tokio::test]
async fn micro_trace_aral_amael_flask_at_7() {
    assert_flask_group("aral_amael_flask_at_7");
}

#[tokio::test]
async fn micro_trace_aral_ringo_flask_at_12() {
    assert_flask_group("aral_ringo_flask_at_12");
}

fn assert_rank_up(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let mut ranks = fixture.pre_state.prior_ranks.unwrap();
    let MicroAction::GrantXp {
        learn: Some(slot), ..
    } = fixture.action
    else {
        unreachable!()
    };
    ranks[slot as usize] += 1;
    let room = replay.client.room.lock().unwrap();
    assert_eq!(
        room.world.entities.ability_ranks(replay.subject_seat),
        ranks
    );
    assert_eq!(
        room.world.entities.level(replay.subject_seat),
        fixture.level + 1
    );
    let group: Vec<_> = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && fixture
                    .expected_sequence
                    .iter()
                    .any(|e| e.opcode == p.opcode)
        })
        .collect();
    assert_eq!(
        group.len(),
        fixture.expected_sequence.len(),
        "{id}: {group:?}"
    );
    for (p, expected) in group.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(*p), "{id}: {p:?}");
    }
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_siege_17639() {
    assert_trace_group("rise_solo_inara_siege_17639");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_lane_33292() {
    assert_trace_group("rise_solo_inara_lane_33292");
}

#[tokio::test]
async fn micro_trace_rise_solo_varya_lane_33658() {
    assert_trace_group("rise_solo_varya_lane_33658");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_lane_42169() {
    assert_trace_group("rise_solo_inara_lane_42169");
}

#[tokio::test]
async fn micro_trace_aral_caine_8033_level_7_a() {
    assert_rank_up("aral_caine_8033_level_7_a");
}

#[tokio::test]
async fn micro_trace_aral_caine_8033_level_8_a() {
    assert_rank_up("aral_caine_8033_level_8_a");
}

#[tokio::test]
async fn micro_trace_aral_ylva_8033_level_7_a() {
    assert_rank_up("aral_ylva_8033_level_7_a");
}

#[tokio::test]
async fn micro_trace_aral_amael_8033_level_9_c() {
    assert_rank_up("aral_amael_8033_level_9_c");
}

#[tokio::test]
async fn micro_trace_aral_ardan_8454_level_10_a() {
    assert_rank_up("aral_ardan_8454_level_10_a");
}

#[tokio::test]
async fn micro_trace_aral_ardan_8454_level_11_a() {
    assert_rank_up("aral_ardan_8454_level_11_a");
}

#[tokio::test]
async fn micro_trace_aral_hero016_8454_level_8_b() {
    assert_rank_up("aral_hero016_8454_level_8_b");
}

#[tokio::test]
async fn micro_trace_aral_hero016_8454_level_9_c() {
    assert_rank_up("aral_hero016_8454_level_9_c");
}

#[tokio::test]
async fn micro_trace_aral_hero016_8454_level_12_c() {
    assert_rank_up("aral_hero016_8454_level_12_c");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_8454_level_7_b() {
    assert_rank_up("aral_lorelai_8454_level_7_b");
}

#[tokio::test]
async fn micro_trace_aral_ringo_8454_level_12_c() {
    assert_rank_up("aral_ringo_8454_level_12_c");
}

#[tokio::test]
async fn micro_trace_aral_caine_2bec_level_9_b() {
    assert_rank_up("aral_caine_2bec_level_9_b");
}

#[tokio::test]
async fn micro_trace_aral_ylva_2bec_level_8_b() {
    assert_rank_up("aral_ylva_2bec_level_8_b");
}

#[tokio::test]
async fn micro_trace_aral_celeste_a_rank_3_at_20215() {
    assert_trace_group("aral_celeste_a_rank_3_at_20215");
}

#[tokio::test]
async fn micro_trace_aral_amael_b_rank_2_at_15036() {
    assert_trace_group("aral_amael_b_rank_2_at_15036");
}

#[tokio::test]
async fn micro_trace_aral_reim_a_rank_3_at_12201() {
    assert_trace_group("aral_reim_a_rank_3_at_12201");
}

#[tokio::test]
async fn micro_trace_aral_amael_b_rank_1_at_20919() {
    assert_trace_group("aral_amael_b_rank_1_at_20919");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_b_rank_3_at_24589() {
    assert_trace_group("aral_lorelai_b_rank_3_at_24589");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_rank_2_at_16356() {
    assert_trace_group("aral_blackfeather_b_rank_2_at_16356");
}

#[tokio::test]
async fn micro_trace_aral_karas_a_rank_4_at_87276() {
    assert_trace_group("aral_karas_a_rank_4_at_87276");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_rank_2_at_6592() {
    assert_trace_group("aral_baptiste_a_rank_2_at_6592");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_rank_4_at_21288() {
    assert_trace_group("aral_baptiste_a_rank_4_at_21288");
}

#[tokio::test]
async fn micro_trace_aral_magnus_b_rank_2_at_14660() {
    assert_trace_group("aral_magnus_b_rank_2_at_14660");
}

#[tokio::test]
async fn micro_trace_aral_magnus_a_rank_3_at_15111() {
    assert_trace_group("aral_magnus_a_rank_3_at_15111");
}

#[tokio::test]
async fn micro_trace_aral_hero010_b_rank_2_at_39200() {
    assert_trace_group("aral_hero010_b_rank_2_at_39200");
}

#[tokio::test]
async fn micro_trace_aral_hero010_b_rank_4_at_53834() {
    assert_trace_group("aral_hero010_b_rank_4_at_53834");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_rank_3_at_29291() {
    assert_trace_group("aral_varya_a_rank_3_at_29291");
}

#[tokio::test]
async fn micro_trace_aral_gwen_c_rank_1_at_42236() {
    assert_trace_group("aral_gwen_c_rank_1_at_42236");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_rank_3_at_11483() {
    assert_trace_group("aral_gwen_a_rank_3_at_11483");
}

#[tokio::test]
async fn micro_trace_aral_lyra_tank_assist_24724() {
    assert_shared_wave("aral_lyra_tank_assist_24724");
}

#[tokio::test]
async fn micro_trace_aral_lyra_tank_assist_70766() {
    assert_shared_wave("aral_lyra_tank_assist_70766");
}

#[tokio::test]
async fn micro_trace_aral_lyra_lead_assist_71194() {
    assert_shared_wave("aral_lyra_lead_assist_71194");
}

#[tokio::test]
async fn micro_trace_aral_lyra_ranged_assist_71536() {
    assert_shared_wave("aral_lyra_ranged_assist_71536");
}

#[tokio::test]
async fn micro_trace_aral_varya_tank_assist_94969() {
    assert_shared_wave("aral_varya_tank_assist_94969");
}

#[tokio::test]
async fn micro_trace_aral_celeste_ranged_assist_16982() {
    assert_shared_wave("aral_celeste_ranged_assist_16982");
}

#[tokio::test]
async fn micro_trace_aral_celeste_tank_assist_20353() {
    assert_shared_wave("aral_celeste_tank_assist_20353");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_assist_24304() {
    assert_shared_wave("aral_caine_tank_assist_24304");
}

#[tokio::test]
async fn micro_trace_aral_caine_lead_assist_24593() {
    assert_shared_wave("aral_caine_lead_assist_24593");
}

#[tokio::test]
async fn micro_trace_aral_celeste_lead_assist_26602() {
    assert_shared_wave("aral_celeste_lead_assist_26602");
}

#[tokio::test]
async fn micro_trace_aral_lance_tank_assist_17039() {
    assert_shared_wave("aral_lance_tank_assist_17039");
}

#[tokio::test]
async fn micro_trace_aral_inara_tank_assist_27371() {
    assert_shared_wave("aral_inara_tank_assist_27371");
}

#[tokio::test]
async fn micro_trace_aral_lance_ranged_assist_28903() {
    assert_shared_wave("aral_lance_ranged_assist_28903");
}

#[tokio::test]
async fn micro_trace_aral_lance_tank_assist_29247() {
    assert_shared_wave("aral_lance_tank_assist_29247");
}

#[tokio::test]
async fn micro_trace_aral_karas_tank_assist_8870() {
    assert_shared_wave("aral_karas_tank_assist_8870");
}

#[tokio::test]
async fn micro_trace_aral_ringo_tank_assist_10198() {
    assert_shared_wave("aral_ringo_tank_assist_10198");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_tank_assist_17277() {
    assert_shared_wave("aral_blackfeather_tank_assist_17277");
}

#[tokio::test]
async fn micro_trace_aral_ringo_ranged_assist_21469() {
    assert_shared_wave("aral_ringo_ranged_assist_21469");
}

#[tokio::test]
async fn micro_trace_aral_karas_ranged_assist_41845() {
    assert_shared_wave("aral_karas_ranged_assist_41845");
}

#[tokio::test]
async fn micro_trace_aral_vox_tank_assist_8000() {
    assert_shared_wave("aral_vox_tank_assist_8000");
}

#[tokio::test]
async fn micro_trace_aral_vox_lead_assist_20275() {
    assert_shared_wave("aral_vox_lead_assist_20275");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_assist_12833() {
    assert_shared_wave("aral_varya_ranged_assist_12833");
}

#[tokio::test]
async fn micro_trace_aral_ylva_ranged_assist_22445() {
    assert_shared_wave("aral_ylva_ranged_assist_22445");
}

#[tokio::test]
async fn micro_trace_aral_hero010_lead_assist_22927() {
    assert_shared_wave("aral_hero010_lead_assist_22927");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_assist_30240() {
    assert_shared_wave("aral_varya_ranged_assist_30240");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_assist_42272() {
    assert_shared_wave("aral_ylva_tank_assist_42272");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_assist_45865() {
    assert_shared_wave("aral_ylva_tank_assist_45865");
}

#[tokio::test]
async fn micro_trace_aral_ylva_lead_assist_13827() {
    assert_shared_wave("aral_ylva_lead_assist_13827");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ranged_assist_35083() {
    assert_shared_wave("aral_blackfeather_ranged_assist_35083");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_tank_assist_36787() {
    assert_shared_wave("aral_blackfeather_tank_assist_36787");
}

#[tokio::test]
async fn micro_trace_aral_gwen_tank_assist_40981() {
    assert_shared_wave("aral_gwen_tank_assist_40981");
}

#[tokio::test]
async fn micro_trace_aral_karas_receipt_496() {
    assert_upgrade_receipt("aral_karas_receipt_496");
}

#[tokio::test]
async fn micro_trace_aral_caine_receipt_491() {
    assert_upgrade_receipt("aral_caine_receipt_491");
}

#[tokio::test]
async fn micro_trace_aral_skye_receipt_538() {
    assert_upgrade_receipt("aral_skye_receipt_538");
}

#[tokio::test]
async fn micro_trace_aral_ylva_receipt_486() {
    assert_upgrade_receipt("aral_ylva_receipt_486");
}

#[tokio::test]
async fn micro_trace_aral_idris_receipt_501() {
    assert_upgrade_receipt("aral_idris_receipt_501");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_reacquires_lyra_17135() {
    assert_reentry("aral_lorelai_reacquires_lyra_17135");
}

#[tokio::test]
async fn micro_trace_aral_yates_reacquires_ylva_10909() {
    assert_reentry("aral_yates_reacquires_ylva_10909");
}

#[tokio::test]
async fn micro_trace_aral_alpha_flask_barrier_10368() {
    assert_trace_group("aral_alpha_flask_barrier_10368");
}

#[tokio::test]
async fn micro_trace_aral_alpha_flask_barrier_44666() {
    assert_trace_group("aral_alpha_flask_barrier_44666");
}

#[tokio::test]
async fn micro_trace_aral_alpha_flask_barrier_78505() {
    assert_trace_group("aral_alpha_flask_barrier_78505");
}

#[tokio::test]
async fn micro_trace_aral_ylva_flask_barrier_31418() {
    assert_trace_group("aral_ylva_flask_barrier_31418");
}

#[tokio::test]
async fn micro_trace_aral_inara_flask_barrier_28513() {
    assert_trace_group("aral_inara_flask_barrier_28513");
}

// Absolute capture counters include unrelated grants since match start.
// Pin the retail numbers and require the very same delivered handle on
// both sides of each cancellation, with no additional live renewal.
fn assert_controller_receipt(id: &str, reused: &[(u16, u32)]) {
    let fixture = load(id);
    assert!(fixture.wire_instances);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let subject: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject)
        .collect();
    let receipt = &subject[..fixture.expected_sequence.len()];
    for (step, actual) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(step.accepts(**actual), "{id} {actual:?}");
        if actual.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(actual.buff_source, Some(1500));
        }
    }
    for &(definition, capture) in reused {
        let bound: Vec<_> = fixture
            .expected_sequence
            .iter()
            .zip(receipt)
            .filter(|(step, _)| step.capture_instance == Some(capture))
            .map(|(_, p)| p.instance.unwrap())
            .collect();
        let [wire, regrant] = bound.as_slice() else {
            panic!("{id} {definition}/{capture}: {bound:?}")
        };
        assert_eq!(wire, regrant);
        let uses: Vec<_> = subject
            .iter()
            .filter(|p| p.instance == Some(*wire))
            .map(|p| {
                assert!(matches!(p.detail,PacketDetail::Buff{definition:Some(d)} if d==definition));
                p.opcode
            })
            .collect();
        assert_eq!(uses, [Opcode::CancelBuff, Opcode::ApplyBuffCompact]);
    }
}

#[tokio::test]
async fn micro_trace_aral_amael_vamp_controllers() {
    assert_controller_receipt("aral_amael_vamp_controllers", &[(325, 4429), (329, 4430)]);
}

#[tokio::test]
async fn micro_trace_aral_ardan_fountain_controller() {
    assert_controller_receipt("aral_ardan_fountain_controller", &[(300, 3171)]);
}

#[tokio::test]
async fn micro_trace_aral_ardan_war_treads_controllers() {
    assert_controller_receipt(
        "aral_ardan_war_treads_controllers",
        &[(275, 8475), (273, 2089)],
    );
}

#[tokio::test]
async fn micro_trace_aral_lance_wall_9517() {
    assert_trace_group("aral_lance_wall_9517");
}

#[tokio::test]
async fn micro_trace_aral_lance_impale_14866() {
    assert_trace_group("aral_lance_impale_14866");
}

#[tokio::test]
async fn micro_trace_aral_lance_wall_9455() {
    assert_trace_group("aral_lance_wall_9455");
}

#[tokio::test]
async fn micro_trace_aral_lance_impale_11138() {
    assert_trace_group("aral_lance_impale_11138");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_miss_9218() {
    assert_trace_group("aral_blackfeather_miss_9218");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_miss_39298() {
    assert_trace_group("aral_blackfeather_miss_39298");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_bear_payout_17871() {
    assert_trace_group("rise_solo_tony_bear_payout_17871");
}

#[tokio::test]
async fn micro_trace_rise_solo_skye_alpha_ranged_25679() {
    assert_shared_wave("rise_solo_skye_alpha_ranged_25679");
}

#[tokio::test]
async fn micro_trace_rise_solo_skye_alpha_ranged_27114() {
    assert_shared_wave("rise_solo_skye_alpha_ranged_27114");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_origin_12227() {
    assert_trace_group("aral_varya_a_origin_12227");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_origin_25045() {
    assert_trace_group("aral_varya_a_origin_25045");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_origin_33838() {
    assert_trace_group("aral_varya_a_origin_33838");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_origin_95039() {
    assert_trace_group("aral_varya_a_origin_95039");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_11293() {
    assert_trace_group("aral_lance_b_origin_11293");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_29204() {
    assert_trace_group("aral_lance_a_origin_29204");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_53712() {
    assert_trace_group("aral_lance_b_origin_53712");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_70419() {
    assert_trace_group("aral_lance_a_origin_70419");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_86863() {
    assert_trace_group("aral_lance_a_origin_86863");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_90185() {
    assert_trace_group("aral_lance_a_origin_90185");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_92871() {
    assert_trace_group("aral_lance_b_origin_92871");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_94210() {
    assert_trace_group("aral_lance_b_origin_94210");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_98309() {
    assert_trace_group("aral_lance_b_origin_98309");
}

#[tokio::test]
async fn micro_trace_aral_caine_level_5_at_11167() {
    assert_rank_up("aral_caine_level_5_at_11167");
}

#[tokio::test]
async fn micro_trace_aral_celeste_b_origin_3839() {
    assert_trace_group("aral_celeste_b_origin_3839");
}

#[tokio::test]
async fn micro_trace_aral_celeste_a_origin_22889() {
    assert_trace_group("aral_celeste_a_origin_22889");
}

#[tokio::test]
async fn micro_trace_aral_celeste_a_origin_24371() {
    assert_trace_group("aral_celeste_a_origin_24371");
}

#[tokio::test]
async fn micro_trace_aral_celeste_a_origin_30540() {
    assert_trace_group("aral_celeste_a_origin_30540");
}

#[tokio::test]
async fn micro_trace_aral_celeste_a_origin_31211() {
    assert_trace_group("aral_celeste_a_origin_31211");
}

#[tokio::test]
async fn micro_trace_aral_amael_b_origin_22528() {
    assert_trace_group("aral_amael_b_origin_22528");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_11500() {
    assert_trace_group("aral_lance_b_origin_11500");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_13000() {
    assert_trace_group("aral_lance_a_origin_13000");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_14190() {
    assert_trace_group("aral_lance_b_origin_14190");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_17887() {
    assert_trace_group("aral_lance_a_origin_17887");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_18169() {
    assert_trace_group("aral_lance_b_origin_18169");
}

#[tokio::test]
async fn micro_trace_aral_lance_a_origin_26862() {
    assert_trace_group("aral_lance_a_origin_26862");
}

#[tokio::test]
async fn micro_trace_aral_lance_b_origin_27456() {
    assert_trace_group("aral_lance_b_origin_27456");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_level_6_at_20836() {
    assert_rank_up("aral_lorelai_level_6_at_20836");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_a_origin_23760() {
    assert_trace_group("aral_lorelai_a_origin_23760");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_a_origin_64758() {
    assert_trace_group("aral_lorelai_a_origin_64758");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_b_origin_70944() {
    assert_trace_group("aral_lorelai_b_origin_70944");
}

#[tokio::test]
async fn micro_trace_aral_karas_b_origin_11152() {
    assert_trace_group("aral_karas_b_origin_11152");
}

#[tokio::test]
async fn micro_trace_aral_karas_b_origin_45859() {
    assert_trace_group("aral_karas_b_origin_45859");
}

#[tokio::test]
async fn micro_trace_aral_karas_b_origin_61648() {
    assert_trace_group("aral_karas_b_origin_61648");
}

#[tokio::test]
async fn micro_trace_aral_karas_a_origin_88410() {
    assert_trace_group("aral_karas_a_origin_88410");
}

#[tokio::test]
async fn micro_trace_aral_karas_a_origin_89428() {
    assert_trace_group("aral_karas_a_origin_89428");
}

#[tokio::test]
async fn micro_trace_aral_karas_a_origin_90832() {
    assert_trace_group("aral_karas_a_origin_90832");
}

#[tokio::test]
async fn micro_trace_aral_karas_b_origin_98920() {
    assert_trace_group("aral_karas_b_origin_98920");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_7316() {
    assert_trace_group("aral_baptiste_a_origin_7316");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_12190() {
    assert_trace_group("aral_baptiste_a_origin_12190");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_12774() {
    assert_trace_group("aral_baptiste_a_origin_12774");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_15535() {
    assert_trace_group("aral_baptiste_a_origin_15535");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_17907() {
    assert_trace_group("aral_baptiste_a_origin_17907");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_20019() {
    assert_trace_group("aral_baptiste_a_origin_20019");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_20652() {
    assert_trace_group("aral_baptiste_a_origin_20652");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_22098() {
    assert_trace_group("aral_baptiste_a_origin_22098");
}

#[tokio::test]
async fn micro_trace_aral_magnus_a_origin_17249() {
    assert_trace_group("aral_magnus_a_origin_17249");
}

#[tokio::test]
async fn micro_trace_aral_magnus_b_origin_17631() {
    assert_trace_group("aral_magnus_b_origin_17631");
}

#[tokio::test]
async fn micro_trace_aral_magnus_a_origin_18222() {
    assert_trace_group("aral_magnus_a_origin_18222");
}

#[tokio::test]
async fn micro_trace_aral_magnus_a_origin_19531() {
    assert_trace_group("aral_magnus_a_origin_19531");
}

#[tokio::test]
async fn micro_trace_aral_magnus_b_origin_19909() {
    assert_trace_group("aral_magnus_b_origin_19909");
}

#[tokio::test]
async fn micro_trace_aral_magnus_a_origin_21252() {
    assert_trace_group("aral_magnus_a_origin_21252");
}

#[tokio::test]
async fn micro_trace_aral_saw_level_6_at_19133() {
    assert_rank_up("aral_saw_level_6_at_19133");
}

#[tokio::test]
async fn micro_trace_aral_varya_a_origin_51083() {
    assert_trace_group("aral_varya_a_origin_51083");
}

#[tokio::test]
async fn micro_trace_aral_caine_level_8_at_29478() {
    assert_rank_up("aral_caine_level_8_at_29478");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_15945() {
    assert_trace_group("aral_blackfeather_b_origin_15945");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_17216() {
    assert_trace_group("aral_blackfeather_b_origin_17216");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_18692() {
    assert_trace_group("aral_blackfeather_b_origin_18692");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_21982() {
    assert_trace_group("aral_blackfeather_b_origin_21982");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_33675() {
    assert_trace_group("aral_blackfeather_b_origin_33675");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_c_origin_34006() {
    assert_trace_group("aral_blackfeather_c_origin_34006");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_34596() {
    assert_trace_group("aral_blackfeather_b_origin_34596");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_c_origin_40904() {
    assert_trace_group("aral_blackfeather_c_origin_40904");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_c_origin_41274() {
    assert_trace_group("aral_blackfeather_c_origin_41274");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_42071() {
    assert_trace_group("aral_blackfeather_b_origin_42071");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_b_origin_42724() {
    assert_trace_group("aral_blackfeather_b_origin_42724");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_13571() {
    assert_trace_group("aral_gwen_a_origin_13571");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_17542() {
    assert_trace_group("aral_gwen_a_origin_17542");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_20329() {
    assert_trace_group("aral_gwen_a_origin_20329");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_20717() {
    assert_trace_group("aral_gwen_a_origin_20717");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_22034() {
    assert_trace_group("aral_gwen_a_origin_22034");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_41517() {
    assert_trace_group("aral_gwen_a_origin_41517");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_42045() {
    assert_trace_group("aral_gwen_a_origin_42045");
}

#[tokio::test]
async fn micro_trace_aral_gwen_a_origin_42458() {
    assert_trace_group("aral_gwen_a_origin_42458");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_11869() {
    assert_trace_group("aral_idris_threshold_11869");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_26914() {
    assert_trace_group("aral_idris_threshold_26914");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_16232() {
    assert_trace_group("aral_lorelai_threshold_16232");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_32291() {
    assert_trace_group("aral_lorelai_threshold_32291");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_47724() {
    assert_trace_group("aral_lance_threshold_47724");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_61784() {
    assert_trace_group("aral_lance_threshold_61784");
}

#[tokio::test]
async fn micro_trace_aral_caine_threshold_40159() {
    assert_trace_group("aral_caine_threshold_40159");
}

#[tokio::test]
async fn micro_trace_aral_kinetic_threshold_13394() {
    assert_trace_group("aral_kinetic_threshold_13394");
}

#[tokio::test]
async fn micro_trace_aral_kinetic_threshold_25009() {
    assert_trace_group("aral_kinetic_threshold_25009");
}

#[tokio::test]
async fn micro_trace_aral_amael_threshold_17644() {
    assert_trace_group("aral_amael_threshold_17644");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_8253() {
    assert_trace_group("aral_lance_threshold_8253");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_29692() {
    assert_trace_group("aral_lance_threshold_29692");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_10568() {
    assert_trace_group("aral_hero016_threshold_10568");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_21196() {
    assert_trace_group("aral_hero016_threshold_21196");
}

#[tokio::test]
async fn micro_trace_aral_inara_threshold_8947() {
    assert_trace_group("aral_inara_threshold_8947");
}

#[tokio::test]
async fn micro_trace_aral_inara_threshold_26945() {
    assert_trace_group("aral_inara_threshold_26945");
}

#[tokio::test]
async fn micro_trace_aral_ardan_threshold_24770() {
    assert_trace_group("aral_ardan_threshold_24770");
}

#[tokio::test]
async fn micro_trace_aral_ardan_threshold_32265() {
    assert_trace_group("aral_ardan_threshold_32265");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_8412() {
    assert_trace_group("aral_hero016_threshold_8412");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_21779() {
    assert_trace_group("aral_hero016_threshold_21779");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_42931() {
    assert_trace_group("aral_lorelai_threshold_42931");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_53262() {
    assert_trace_group("aral_lorelai_threshold_53262");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_10418() {
    assert_trace_group("aral_blackfeather_threshold_10418");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_27952() {
    assert_trace_group("aral_blackfeather_threshold_27952");
}

#[tokio::test]
async fn micro_trace_aral_hero009_threshold_10319() {
    assert_trace_group("aral_hero009_threshold_10319");
}

#[tokio::test]
async fn micro_trace_aral_hero009_threshold_21024() {
    assert_trace_group("aral_hero009_threshold_21024");
}

#[tokio::test]
async fn micro_trace_aral_petal_threshold_11333() {
    assert_trace_group("aral_petal_threshold_11333");
}

#[tokio::test]
async fn micro_trace_aral_petal_threshold_22294() {
    assert_trace_group("aral_petal_threshold_22294");
}

#[tokio::test]
async fn micro_trace_aral_caine_threshold_20293() {
    assert_trace_group("aral_caine_threshold_20293");
}

#[tokio::test]
async fn micro_trace_aral_caine_threshold_44384() {
    assert_trace_group("aral_caine_threshold_44384");
}

#[tokio::test]
async fn micro_trace_aral_yates_threshold_10266() {
    assert_trace_group("aral_yates_threshold_10266");
}

#[tokio::test]
async fn micro_trace_aral_yates_threshold_20741() {
    assert_trace_group("aral_yates_threshold_20741");
}

#[tokio::test]
async fn micro_trace_aral_shin_threshold_13626() {
    assert_trace_group("aral_shin_threshold_13626");
}

#[tokio::test]
async fn micro_trace_aral_shin_threshold_27558() {
    assert_trace_group("aral_shin_threshold_27558");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_13607() {
    assert_trace_group("aral_idris_threshold_13607");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_22809() {
    assert_trace_group("aral_idris_threshold_22809");
}

#[tokio::test]
async fn micro_trace_aral_amael_receipt_38888() {
    assert_upgrade_receipt("aral_amael_receipt_38888");
}

#[tokio::test]
async fn micro_trace_aral_ringo_receipt_46836() {
    assert_upgrade_receipt("aral_ringo_receipt_46836");
}

#[tokio::test]
async fn micro_trace_aral_ylva_receipt_28431() {
    assert_upgrade_receipt("aral_ylva_receipt_28431");
}

#[tokio::test]
async fn micro_trace_aral_caine_receipt_46577() {
    assert_controller_receipt("aral_caine_receipt_46577", &[(325, 6283), (329, 6284)]);
}

/// b98d3255 #26513..20. Only the buyer changes from capture seat 5 to
/// replay seat 0. Compare the entire receipt, including consume flags.
pub(super) fn assert_lucky_strike(mut receipt: Vec<Message>) {
    let mut retail = crate::modes::aral::fixtures::packets(concat!(
        "0439\t000005e1000001fc000000000000\n",
        "041d\t000005e1c4160000060000000000\n",
        "041c\t000005e1ffffffffbdcccccd1e010000000000000000\n",
        "041c\t000005e1ffffffffbd4ccccd1f010000000000000000\n",
        "044b\t000005e1000007d6000100000000\n",
        "043d\t000005e1000001fc000007dc0000\n",
        "041c\t000005e1ffffffff3e4ccccd1e010000000000000000\n",
        "041c\t000005e1ffffffff3d4ccccd1f010000000000000000",
    ));
    for m in &mut retail {
        m.body[..size_of::<u32>()].copy_from_slice(&1500_u32.to_be_bytes());
    }
    receipt.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(receipt, retail);
}

#[tokio::test]
async fn micro_trace_aral_ringo_spent_foot_26513() {
    let id = "aral_ringo_spent_foot_26513";
    assert_upgrade_receipt(id);
    let receipt = replay_observer(id);
    let first = receipt.iter().position(|m| m.is(Opcode::BuyItem)).unwrap();
    assert_lucky_strike(receipt[first..first + 8].to_vec());
}

#[tokio::test]
async fn micro_trace_aral_idris_shroudstep_27551() {
    assert_trace_group("aral_idris_shroudstep_27551");
}

#[tokio::test]
async fn micro_trace_aral_saw_suppressing_fire_20951() {
    assert_trace_group("aral_saw_suppressing_fire_20951");
}

#[tokio::test]
async fn micro_trace_aral_lyra_ranged_distribution_7681() {
    assert_shared_wave("aral_lyra_ranged_distribution_7681");
}

#[tokio::test]
async fn micro_trace_aral_alpha_tank_distribution_9071() {
    assert_shared_wave("aral_alpha_tank_distribution_9071");
}

#[tokio::test]
async fn micro_trace_aral_idris_tank_credit_18380() {
    assert_trace_group("aral_idris_tank_credit_18380");
}

#[tokio::test]
async fn micro_trace_aral_idris_ranged_credit_18969() {
    assert_trace_group("aral_idris_ranged_credit_18969");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_distribution_20531() {
    assert_shared_wave("aral_varya_ranged_distribution_20531");
}

#[tokio::test]
async fn micro_trace_aral_idris_tank_distribution_22896() {
    assert_shared_wave("aral_idris_tank_distribution_22896");
}

#[tokio::test]
async fn micro_trace_aral_alpha_tank_distribution_26606() {
    assert_shared_wave("aral_alpha_tank_distribution_26606");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_30613() {
    assert_trace_group("aral_lance_threshold_30613");
}

#[tokio::test]
async fn micro_trace_aral_lyra_tank_distribution_34633() {
    assert_shared_wave("aral_lyra_tank_distribution_34633");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_40050() {
    assert_trace_group("aral_idris_threshold_40050");
}

#[tokio::test]
async fn micro_trace_aral_idris_lead_distribution_40123() {
    assert_shared_wave("aral_idris_lead_distribution_40123");
}

#[tokio::test]
async fn micro_trace_aral_alpha_lead_distribution_40291() {
    assert_shared_wave("aral_alpha_lead_distribution_40291");
}

#[tokio::test]
async fn micro_trace_aral_alpha_ranged_distribution_40521() {
    assert_shared_wave("aral_alpha_ranged_distribution_40521");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_41117() {
    assert_trace_group("aral_lance_threshold_41117");
}

#[tokio::test]
async fn micro_trace_aral_idris_tank_distribution_41507() {
    assert_shared_wave("aral_idris_tank_distribution_41507");
}

#[tokio::test]
async fn micro_trace_aral_alpha_lead_distribution_41713() {
    assert_shared_wave("aral_alpha_lead_distribution_41713");
}

#[tokio::test]
async fn micro_trace_aral_idris_ranged_distribution_41897() {
    assert_shared_wave("aral_idris_ranged_distribution_41897");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_44056() {
    assert_trace_group("aral_lorelai_threshold_44056");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_46160() {
    assert_trace_group("aral_idris_threshold_46160");
}

#[tokio::test]
async fn micro_trace_aral_alpha_ranged_distribution_46489() {
    assert_shared_wave("aral_alpha_ranged_distribution_46489");
}

#[tokio::test]
async fn micro_trace_aral_lance_tank_distribution_47132() {
    assert_shared_wave("aral_lance_tank_distribution_47132");
}

#[tokio::test]
async fn micro_trace_aral_varya_lead_distribution_47421() {
    assert_shared_wave("aral_varya_lead_distribution_47421");
}

#[tokio::test]
async fn micro_trace_aral_lance_ranged_distribution_47620() {
    assert_shared_wave("aral_lance_ranged_distribution_47620");
}

#[tokio::test]
async fn micro_trace_aral_lyra_ranged_distribution_50537() {
    assert_shared_wave("aral_lyra_ranged_distribution_50537");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_60688() {
    assert_trace_group("aral_lorelai_threshold_60688");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_62025() {
    assert_trace_group("aral_idris_threshold_62025");
}

#[tokio::test]
async fn micro_trace_aral_alpha_ranged_credit_62675() {
    assert_trace_group("aral_alpha_ranged_credit_62675");
}

#[tokio::test]
async fn micro_trace_aral_alpha_tank_credit_63105() {
    assert_trace_group("aral_alpha_tank_credit_63105");
}

#[tokio::test]
async fn micro_trace_aral_idris_lead_distribution_63234() {
    assert_shared_wave("aral_idris_lead_distribution_63234");
}

#[tokio::test]
async fn micro_trace_aral_idris_ranged_distribution_63685() {
    assert_shared_wave("aral_idris_ranged_distribution_63685");
}

#[tokio::test]
async fn micro_trace_aral_varya_tank_distribution_66979() {
    assert_shared_wave("aral_varya_tank_distribution_66979");
}

#[tokio::test]
async fn micro_trace_aral_varya_tank_distribution_66990() {
    assert_shared_wave("aral_varya_tank_distribution_66990");
}

#[tokio::test]
async fn micro_trace_aral_varya_lead_distribution_67139() {
    assert_shared_wave("aral_varya_lead_distribution_67139");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_distribution_68689() {
    assert_shared_wave("aral_varya_ranged_distribution_68689");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_71489() {
    assert_trace_group("aral_lorelai_threshold_71489");
}

#[tokio::test]
async fn micro_trace_aral_lance_threshold_76529() {
    assert_trace_group("aral_lance_threshold_76529");
}

#[tokio::test]
async fn micro_trace_aral_lance_tank_distribution_85667() {
    assert_shared_wave("aral_lance_tank_distribution_85667");
}

#[tokio::test]
async fn micro_trace_aral_lyra_tank_distribution_92575() {
    assert_shared_wave("aral_lyra_tank_distribution_92575");
}

#[tokio::test]
async fn micro_trace_aral_lyra_lead_distribution_95500() {
    assert_shared_wave("aral_lyra_lead_distribution_95500");
}

#[tokio::test]
async fn micro_trace_aral_celeste_tank_distribution_5698() {
    assert_shared_wave("aral_celeste_tank_distribution_5698");
}

#[tokio::test]
async fn micro_trace_aral_celeste_ranged_distribution_7139() {
    assert_shared_wave("aral_celeste_ranged_distribution_7139");
}

#[tokio::test]
async fn micro_trace_aral_celeste_tank_distribution_14430() {
    assert_shared_wave("aral_celeste_tank_distribution_14430");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_distribution_15358() {
    assert_shared_wave("aral_ylva_tank_distribution_15358");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_distribution_18741() {
    assert_shared_wave("aral_ylva_tank_distribution_18741");
}

#[tokio::test]
async fn micro_trace_aral_ylva_ranged_credit_19110() {
    assert_trace_group("aral_ylva_ranged_credit_19110");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_credit_19116() {
    assert_trace_group("aral_ylva_tank_credit_19116");
}

#[tokio::test]
async fn micro_trace_aral_reim_tank_distribution_23195() {
    assert_shared_wave("aral_reim_tank_distribution_23195");
}

#[tokio::test]
async fn micro_trace_aral_ylva_lead_distribution_23655() {
    assert_shared_wave("aral_ylva_lead_distribution_23655");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_distribution_26326() {
    assert_shared_wave("aral_caine_tank_distribution_26326");
}

#[tokio::test]
async fn micro_trace_aral_celeste_ranged_distribution_26499() {
    assert_shared_wave("aral_celeste_ranged_distribution_26499");
}

#[tokio::test]
async fn micro_trace_aral_reim_ranged_credit_29325() {
    assert_trace_group("aral_reim_ranged_credit_29325");
}

#[tokio::test]
async fn micro_trace_aral_reim_lead_credit_29331() {
    assert_trace_group("aral_reim_lead_credit_29331");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_distribution_29395() {
    assert_shared_wave("aral_caine_tank_distribution_29395");
}

#[tokio::test]
async fn micro_trace_aral_celeste_tank_credit_33090() {
    assert_trace_group("aral_celeste_tank_credit_33090");
}

#[tokio::test]
async fn micro_trace_aral_celeste_ranged_credit_33317() {
    assert_trace_group("aral_celeste_ranged_credit_33317");
}

#[tokio::test]
async fn micro_trace_aral_caine_lead_distribution_33451() {
    assert_shared_wave("aral_caine_lead_distribution_33451");
}

#[tokio::test]
async fn micro_trace_aral_kinetic_threshold_37210() {
    assert_trace_group("aral_kinetic_threshold_37210");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_bear_payout_24358() {
    assert_trace_group("rise_solo_tony_bear_payout_24358");
}

#[tokio::test]
async fn micro_trace_aral_glaive_tank_credit_13474() {
    assert_trace_group("aral_glaive_tank_credit_13474");
}

#[tokio::test]
async fn micro_trace_aral_glaive_ranged_credit_16528() {
    assert_trace_group("aral_glaive_ranged_credit_16528");
}

#[tokio::test]
async fn micro_trace_aral_ringo_ranged_credit_22653() {
    assert_trace_group("aral_ringo_ranged_credit_22653");
}

#[tokio::test]
async fn micro_trace_aral_ringo_tank_credit_22816() {
    assert_trace_group("aral_ringo_tank_credit_22816");
}

#[tokio::test]
async fn micro_trace_aral_amael_tank_credit_24361() {
    assert_trace_group("aral_amael_tank_credit_24361");
}

#[tokio::test]
async fn micro_trace_aral_amael_ranged_credit_24927() {
    assert_trace_group("aral_amael_ranged_credit_24927");
}

#[tokio::test]
async fn micro_trace_rise_solo_skye_lane_distribution_11717() {
    assert_shared_wave("rise_solo_skye_lane_distribution_11717");
}

#[tokio::test]
async fn micro_trace_aral_hero016_tank_distribution_4781() {
    assert_shared_wave("aral_hero016_tank_distribution_4781");
}

#[tokio::test]
async fn micro_trace_aral_hero016_ranged_distribution_6473() {
    assert_shared_wave("aral_hero016_ranged_distribution_6473");
}

#[tokio::test]
async fn micro_trace_aral_ringo_tank_distribution_12669() {
    assert_shared_wave("aral_ringo_tank_distribution_12669");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ranged_distribution_16453() {
    assert_shared_wave("aral_blackfeather_ranged_distribution_16453");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lead_distribution_19915() {
    assert_shared_wave("aral_ringo_lead_distribution_19915");
}

#[tokio::test]
async fn micro_trace_aral_ringo_tank_distribution_20763() {
    assert_shared_wave("aral_ringo_tank_distribution_20763");
}

#[tokio::test]
async fn micro_trace_aral_ringo_lead_distribution_21117() {
    assert_shared_wave("aral_ringo_lead_distribution_21117");
}

#[tokio::test]
async fn micro_trace_aral_karas_tank_distribution_21861() {
    assert_shared_wave("aral_karas_tank_distribution_21861");
}

#[tokio::test]
async fn micro_trace_aral_karas_tank_distribution_24737() {
    assert_shared_wave("aral_karas_tank_distribution_24737");
}

#[tokio::test]
async fn micro_trace_aral_ardan_tank_distribution_24961() {
    assert_shared_wave("aral_ardan_tank_distribution_24961");
}

#[tokio::test]
async fn micro_trace_aral_hero016_tank_distribution_26120() {
    assert_shared_wave("aral_hero016_tank_distribution_26120");
}

#[tokio::test]
async fn micro_trace_aral_hero016_ranged_distribution_26522() {
    assert_shared_wave("aral_hero016_ranged_distribution_26522");
}

#[tokio::test]
async fn micro_trace_aral_ardan_ranged_distribution_27681() {
    assert_shared_wave("aral_ardan_ranged_distribution_27681");
}

#[tokio::test]
async fn micro_trace_aral_ardan_tank_distribution_29698() {
    assert_shared_wave("aral_ardan_tank_distribution_29698");
}

#[tokio::test]
async fn micro_trace_aral_ardan_ranged_distribution_31038() {
    assert_shared_wave("aral_ardan_ranged_distribution_31038");
}

#[tokio::test]
async fn micro_trace_aral_hero016_lead_distribution_32303() {
    assert_shared_wave("aral_hero016_lead_distribution_32303");
}

#[tokio::test]
async fn micro_trace_aral_karas_ranged_distribution_33198() {
    assert_shared_wave("aral_karas_ranged_distribution_33198");
}

#[tokio::test]
async fn micro_trace_aral_ardan_threshold_41026() {
    assert_trace_group("aral_ardan_threshold_41026");
}

#[tokio::test]
async fn micro_trace_aral_ardan_lead_distribution_41047() {
    assert_shared_wave("aral_ardan_lead_distribution_41047");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_41523() {
    assert_trace_group("aral_blackfeather_threshold_41523");
}

#[tokio::test]
async fn micro_trace_aral_karas_lead_distribution_41722() {
    assert_shared_wave("aral_karas_lead_distribution_41722");
}

#[tokio::test]
async fn micro_trace_aral_karas_ranged_distribution_44917() {
    assert_shared_wave("aral_karas_ranged_distribution_44917");
}

#[tokio::test]
async fn micro_trace_aral_ardan_lead_distribution_44960() {
    assert_shared_wave("aral_ardan_lead_distribution_44960");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_45837() {
    assert_trace_group("aral_hero016_threshold_45837");
}

#[tokio::test]
async fn micro_trace_aral_karas_tank_credit_47226() {
    assert_trace_group("aral_karas_tank_credit_47226");
}

#[tokio::test]
async fn micro_trace_aral_hero016_ranged_credit_48024() {
    assert_trace_group("aral_hero016_ranged_credit_48024");
}

#[tokio::test]
async fn micro_trace_aral_ringo_ranged_distribution_50246() {
    assert_shared_wave("aral_ringo_ranged_distribution_50246");
}

#[tokio::test]
async fn micro_trace_aral_karas_ranged_credit_50851() {
    assert_trace_group("aral_karas_ranged_credit_50851");
}

#[tokio::test]
async fn micro_trace_aral_hero016_threshold_52861() {
    assert_trace_group("aral_hero016_threshold_52861");
}

#[tokio::test]
async fn micro_trace_aral_hero016_tank_credit_53642() {
    assert_trace_group("aral_hero016_tank_credit_53642");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_54166() {
    assert_trace_group("aral_blackfeather_threshold_54166");
}

#[tokio::test]
async fn micro_trace_aral_ringo_ranged_distribution_56897() {
    assert_shared_wave("aral_ringo_ranged_distribution_56897");
}

#[tokio::test]
async fn micro_trace_aral_karas_lead_credit_58456() {
    assert_trace_group("aral_karas_lead_credit_58456");
}

#[tokio::test]
async fn micro_trace_aral_karas_lead_distribution_61167() {
    assert_shared_wave("aral_karas_lead_distribution_61167");
}

#[tokio::test]
async fn micro_trace_aral_ardan_threshold_64693() {
    assert_trace_group("aral_ardan_threshold_64693");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_67430() {
    assert_trace_group("aral_blackfeather_threshold_67430");
}

#[tokio::test]
async fn micro_trace_aral_hero016_lead_credit_75972() {
    assert_trace_group("aral_hero016_lead_credit_75972");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_76420() {
    assert_trace_group("aral_lorelai_threshold_76420");
}

#[tokio::test]
async fn micro_trace_aral_ringo_ranged_credit_77263() {
    assert_trace_group("aral_ringo_ranged_credit_77263");
}

#[tokio::test]
async fn micro_trace_aral_ringo_tank_credit_77449() {
    assert_trace_group("aral_ringo_tank_credit_77449");
}

#[tokio::test]
async fn micro_trace_aral_lorelai_threshold_92311() {
    assert_trace_group("aral_lorelai_threshold_92311");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_distribution_4442() {
    assert_shared_wave("aral_ylva_tank_distribution_4442");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_credit_4919() {
    assert_trace_group("aral_caine_tank_credit_4919");
}

#[tokio::test]
async fn micro_trace_aral_caine_ranged_credit_5999() {
    assert_trace_group("aral_caine_ranged_credit_5999");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_distribution_13615() {
    assert_shared_wave("aral_caine_tank_distribution_13615");
}

#[tokio::test]
async fn micro_trace_aral_caine_tank_distribution_14922() {
    assert_shared_wave("aral_caine_tank_distribution_14922");
}

#[tokio::test]
async fn micro_trace_aral_varya_tank_distribution_29014() {
    assert_shared_wave("aral_varya_tank_distribution_29014");
}

#[tokio::test]
async fn micro_trace_aral_varya_lead_distribution_29947() {
    assert_shared_wave("aral_varya_lead_distribution_29947");
}

#[tokio::test]
async fn micro_trace_aral_yates_threshold_31926() {
    assert_trace_group("aral_yates_threshold_31926");
}

#[tokio::test]
async fn micro_trace_aral_caine_lead_credit_38100() {
    assert_trace_group("aral_caine_lead_credit_38100");
}

#[tokio::test]
async fn micro_trace_aral_hero010_ranged_distribution_40275() {
    assert_shared_wave("aral_hero010_ranged_distribution_40275");
}

#[tokio::test]
async fn micro_trace_aral_hero010_tank_distribution_40369() {
    assert_shared_wave("aral_hero010_tank_distribution_40369");
}

#[tokio::test]
async fn micro_trace_aral_hero010_ranged_distribution_40514() {
    assert_shared_wave("aral_hero010_ranged_distribution_40514");
}

#[tokio::test]
async fn micro_trace_aral_ylva_tank_distribution_40894() {
    assert_shared_wave("aral_ylva_tank_distribution_40894");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_distribution_46197() {
    assert_shared_wave("aral_varya_ranged_distribution_46197");
}

#[tokio::test]
async fn micro_trace_aral_yates_threshold_49129() {
    assert_trace_group("aral_yates_threshold_49129");
}

#[tokio::test]
async fn micro_trace_aral_varya_ranged_distribution_50777() {
    assert_shared_wave("aral_varya_ranged_distribution_50777");
}

#[tokio::test]
async fn micro_trace_aral_skye_tank_credit_7992() {
    assert_trace_group("aral_skye_tank_credit_7992");
}

#[tokio::test]
async fn micro_trace_aral_skye_ranged_credit_13214() {
    assert_trace_group("aral_skye_ranged_credit_13214");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_26041() {
    assert_trace_group("aral_blackfeather_threshold_26041");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_30962() {
    assert_trace_group("aral_idris_threshold_30962");
}

#[tokio::test]
async fn micro_trace_aral_idris_tank_credit_33613() {
    assert_trace_group("aral_idris_tank_credit_33613");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_ranged_credit_34449() {
    assert_trace_group("aral_blackfeather_ranged_credit_34449");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_tank_credit_34649() {
    assert_trace_group("aral_blackfeather_tank_credit_34649");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_34733() {
    assert_trace_group("aral_blackfeather_threshold_34733");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_tank_distribution_37857() {
    assert_shared_wave("aral_blackfeather_tank_distribution_37857");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_threshold_40953() {
    assert_trace_group("aral_blackfeather_threshold_40953");
}

#[tokio::test]
async fn micro_trace_aral_idris_threshold_41107() {
    assert_trace_group("aral_idris_threshold_41107");
}

#[tokio::test]
async fn micro_trace_aral_shin_threshold_41463() {
    assert_trace_group("aral_shin_threshold_41463");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_a_origin_9640() {
    assert_trace_group("aral_baptiste_a_origin_9640");
}

#[tokio::test]
async fn micro_trace_aral_baptiste_c_origin_19656() {
    assert_trace_group("aral_baptiste_c_origin_19656");
}

#[tokio::test]
async fn micro_trace_aral_magnus_b_origin_7312() {
    assert_trace_group("aral_magnus_b_origin_7312");
}

#[tokio::test]
async fn micro_trace_aral_vox_c_origin_17781() {
    assert_trace_group("aral_vox_c_origin_17781");
}

#[tokio::test]
async fn micro_trace_aral_celeste_heliogenesis_23739() {
    assert_trace_group("aral_celeste_heliogenesis_23739");
}

#[tokio::test]
async fn micro_trace_aral_lance_impale_97911() {
    assert_trace_group("aral_lance_impale_97911");
}

#[tokio::test]
async fn micro_trace_aral_varya_spear_87495() {
    assert_trace_group("aral_varya_spear_87495");
}

#[tokio::test]
async fn micro_trace_aral_varya_spear_98981() {
    assert_trace_group("aral_varya_spear_98981");
}

#[tokio::test]
async fn micro_trace_aral_blackfeather_elusiveness_17558() {
    assert_trace_group("aral_blackfeather_elusiveness_17558");
}

fn assert_skill_spend(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let slots = match &fixture.action {
        MicroAction::OpeningRanks { slots } => slots.as_slice(),
        MicroAction::LearnAbility { slot } => std::slice::from_ref(slot),
        _ => unreachable!(),
    };
    let mut ranks = fixture.pre_state.prior_ranks.unwrap_or_default();
    // Check both the recording viewer's stream and the caster's individual
    // command replies. Repeated grants of one operand must occupy distinct ticks.
    let actor = u32::from(wire_id(replay.subject));
    let grants: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::GrantAbility)
        .collect();
    assert_eq!(grants.len(), slots.len());
    let commands = &replay.client.history[start..];
    assert_eq!(commands.len(), slots.len());
    for (index, (&slot, (_, batch))) in slots.iter().zip(commands).enumerate() {
        let (at, grant) = grants[index];
        let expected = fixture.expected_sequence[index];
        assert!(expected.accepts(*grant), "{id}: {grant:?}");
        let PacketConstraint::AbilityGrant { slot: operand } = expected.matcher else {
            unreachable!()
        };
        let replies: Vec<_> = batch
            .iter()
            .filter(|m| m.is(Opcode::GrantAbility) && word(&m.body, 0) == Some(actor))
            .collect();
        assert_eq!(replies, [&Message::ability_learned(actor, operand)]);
        if fixture.subject_hero == "Lyra" && slot == 2 {
            assert!(fixture.expected_sequence[index + 1].accepts(packets[at + 1]));
            let passive = AttributeChange {
                actor,
                source: u32::MAX,
                value: 0.5,
                index: NativeItemStat::AttackRange.wire_index(),
                layer: 1,
                set_mode: 0,
            }
            .message();
            let i = batch.iter().position(|m| m == replies[0]).unwrap();
            assert_eq!(batch[i + 1], passive);
        }
        ranks[usize::from(slot)] += 1;
    }
    let room = replay.client.room.lock().unwrap();
    let e = &room.world.entities;
    let seat = replay.subject_seat;
    assert_eq!(e.level(seat), fixture.level);
    assert_eq!(e.ability_ranks(seat), ranks);
    assert_eq!(
        e.skill_points(seat),
        fixture.level - ranks.iter().sum::<u8>()
    );
}

macro_rules! traces {
    ($check:ident, $($name:ident),+ $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                $check(stringify!($name));
            }
        )+
    };
}

mod lane_income {
    use super::*;

    traces!(
        assert_trace_group,
        rise_solo_alpha_return_16813,
        rise_solo_baron_return_27929,
        rise_solo_idris_return_32877,
    );

    traces!(
        assert_shared_wave,
        aral_varya_tank_split_11644,
        aral_lyra_tank_split_11728,
        aral_lyra_lead_split_12400,
        aral_lyra_ranged_split_13913,
        aral_lyra_tank_split_16244,
        aral_varya_ranged_split_22427,
        aral_lance_lead_split_22508,
        aral_varya_tank_split_31410,
        aral_lyra_tank_split_31616,
        aral_varya_lead_split_31908,
        aral_lyra_tank_split_35064,
        aral_lance_lead_split_35409,
        aral_lyra_ranged_split_35456,
        aral_alpha_tank_split_39862,
        aral_idris_tank_split_46003,
        aral_alpha_lead_split_46074,
        aral_alpha_tank_split_46270,
        aral_lyra_ranged_split_53431,
        aral_lyra_tank_split_54157,
        aral_varya_lead_split_54983,
        aral_alpha_tank_split_62273,
        aral_idris_tank_split_64602,
        aral_idris_ranged_split_64890,
        aral_varya_tank_split_68521,
        aral_varya_tank_split_68699,
        aral_varya_lead_split_68862,
        aral_varya_tank_split_70920,
        aral_idris_tank_split_78893,
        aral_idris_ranged_split_83087,
        aral_varya_lead_split_86489,
        aral_varya_tank_split_90052,
        aral_varya_lead_split_91127,
        aral_lyra_ranged_split_92772,
        aral_lyra_tank_split_94551,
        aral_lyra_ranged_split_95684,
        aral_caine_tank_split_10303,
        aral_caine_lead_split_15076,
        aral_ylva_tank_split_22378,
        aral_celeste_ranged_split_29177,
        aral_ylva_tank_split_30783,
        aral_caine_tank_split_40536,
        aral_caine_lead_split_40766,
        aral_glaive_ranged_split_7861,
        aral_inara_tank_split_7969,
        aral_ringo_ranged_split_14695,
        aral_inara_tank_split_15153,
        aral_lance_tank_split_15668,
        aral_karas_lead_split_10142,
        aral_ardan_ranged_split_10690,
        aral_hero016_tank_split_20369,
        aral_hero016_tank_split_29241,
        aral_hero016_ranged_split_29911,
        aral_karas_tank_split_33143,
        aral_karas_tank_split_33243,
        aral_hero016_ranged_split_37992,
        aral_ringo_lead_split_39005,
        aral_hero016_ranged_split_40246,
        aral_ardan_ranged_split_41319,
        aral_karas_tank_split_41601,
        aral_ringo_tank_split_42768,
        aral_ardan_tank_split_44477,
        aral_hero016_tank_split_49373,
        aral_ringo_lead_split_50328,
        aral_hero016_tank_split_54055,
        aral_ringo_tank_split_56372,
        aral_ringo_lead_split_56815,
        aral_hero016_ranged_split_69972,
        aral_lorelai_lead_split_71100,
        aral_hero016_tank_split_74594,
        aral_hero016_ranged_split_75318,
        aral_hero016_tank_split_76247,
        aral_ringo_tank_split_79142,
        aral_hero016_tank_split_79260,
        aral_ringo_lead_split_79508,
        aral_karas_lead_split_87564,
        aral_vox_lead_split_5673,
        aral_magnus_tank_split_11056,
        aral_magnus_ranged_split_11438,
        aral_magnus_lead_split_13815,
        aral_hero010_tank_split_7239,
        aral_hero010_tank_split_7719,
        aral_hero010_lead_split_8835,
        aral_ylva_tank_split_15877,
        aral_hero010_ranged_split_17004,
        aral_hero010_lead_split_17447,
        aral_caine_tank_split_18195,
        aral_hero010_lead_split_41138,
        aral_hero010_lead_split_42728,
        aral_ylva_tank_split_50213,
        aral_varya_lead_split_50515,
        aral_blackfeather_tank_split_6411,
        aral_gwen_ranged_split_6942,
        aral_gwen_lead_split_11538,
        aral_gwen_ranged_split_11679,
        aral_gwen_tank_split_13646,
        aral_gwen_tank_split_17913,
        aral_ylva_tank_split_18728,
        aral_gwen_ranged_split_19340,
        aral_ylva_lead_split_19757,
        aral_gwen_tank_split_20498,
    );
}

mod skill_purchases {
    use super::*;

    traces!(
        assert_skill_spend,
        rise_solo_inara_learn_a1_5924,
        rise_solo_ardan_learn_a1_5920,
        rise_solo_tony_learn_a1_5915,
        rise_solo_tony_learn_a2_22344,
        rise_solo_varya_learn_a1_5911,
        rise_solo_skye_learn_b1_5908,
        rise_solo_alpha_learn_b1_5907,
        rise_solo_alpha_learn_b2_33016,
        rise_solo_idris_learn_a1_5902,
        rise_solo_baron_learn_a1_5899,
        aral_idris_opening_ranks_4836,
        aral_idris_learn_a2_12722,
        aral_idris_learn_b4_28313,
        aral_idris_learn_b5_40196,
        aral_idris_learn_c2_46282,
        aral_idris_learn_a3_62190,
        aral_idris_learn_a4_78488,
        aral_idris_learn_c3_81397,
        aral_alpha_opening_ranks_4285,
        aral_alpha_learn_a2_12087,
        aral_alpha_learn_c1_25122,
        aral_alpha_learn_b4_37585,
        aral_alpha_learn_a3_43068,
        aral_alpha_learn_b5_56506,
        aral_alpha_learn_c2_63582,
        aral_alpha_learn_a4_75856,
        aral_alpha_learn_a5_83498,
        aral_lyra_opening_ranks_4452,
        aral_lyra_learn_b4_31536,
        aral_lyra_learn_b5_44931,
        aral_lyra_learn_c2_56504,
        aral_lyra_learn_a3_67554,
        aral_lyra_learn_a4_77390,
        aral_lyra_learn_c3_91696,
        aral_varya_opening_ranks_3813,
        aral_varya_learn_b2_18710,
        aral_varya_learn_a4_32458,
        aral_varya_learn_a5_48851,
        aral_varya_learn_c2_63991,
        aral_varya_learn_b3_69020,
        aral_varya_learn_b4_83544,
        aral_varya_learn_c3_93032,
        aral_lance_opening_ranks_4594,
        aral_lance_learn_a2_13150,
        aral_lance_learn_c1_30918,
        aral_lance_learn_b5_41376,
        aral_lance_learn_a3_49400,
        aral_lance_learn_c2_62176,
        aral_lance_learn_a4_77146,
        aral_lance_learn_a5_91480,
        aral_caine_opening_ranks_3224,
        aral_celeste_opening_ranks_2592,
        aral_celeste_learn_b2_11130,
        aral_celeste_learn_a4_24878,
        aral_celeste_learn_a5_31786,
        aral_celeste_learn_c2_38509,
        aral_ylva_opening_ranks_2530,
        aral_ylva_learn_c1_21388,
        aral_ylva_learn_a5_36282,
        aral_amael_opening_ranks_3268,
        aral_amael_learn_b2_10595,
        aral_amael_learn_a4_25109,
        aral_amael_learn_a5_32880,
        aral_reim_opening_ranks_2867,
        aral_reim_learn_a4_22671,
        aral_reim_learn_a5_29559,
        aral_reim_learn_c2_36369,
        aral_reim_learn_b3_44339,
        aral_amael_opening_ranks_5129,
        aral_amael_learn_c1_18892,
        aral_amael_learn_a4_19063,
        aral_amael_learn_b2_23977,
        aral_lance_opening_ranks_2914,
        aral_lance_learn_b2_8442,
        aral_lance_learn_a4_21381,
        aral_inara_opening_ranks_4071,
        aral_inara_learn_a4_16252,
        aral_glaive_learn_a4_23494,
        aral_ringo_opening_ranks_2783,
        aral_ringo_learn_a2_8532,
        aral_ringo_learn_c1_15436,
        aral_ringo_learn_b4_22167,
        aral_ardan_opening_ranks_1836,
        aral_ardan_learn_b4_24949,
        aral_ardan_learn_b5_32496,
        aral_ardan_learn_c2_42546,
        aral_ardan_learn_c3_65631,
        aral_hero016_opening_ranks_2090,
        aral_hero016_learn_b3_8716,
        aral_hero016_learn_b4_22399,
        aral_hero016_learn_a3_46100,
        aral_hero016_learn_a4_53008,
        aral_lorelai_opening_ranks_4984,
        aral_lorelai_learn_b3_12058,
        aral_ringo_opening_ranks_1969,
        aral_ringo_learn_b2_8596,
        aral_ringo_learn_a4_21524,
        aral_ringo_learn_b3_31147,
        aral_ringo_learn_c2_39544,
        aral_ringo_learn_a5_47123,
        aral_ringo_learn_b4_56673,
        aral_karas_opening_ranks_4347,
        aral_karas_learn_b3_8795,
        aral_karas_learn_b4_25382,
        aral_karas_learn_b5_33514,
        aral_karas_learn_c2_41978,
        aral_karas_learn_a3_47767,
        aral_karas_learn_a4_58302,
        aral_karas_learn_c3_61332,
        aral_blackfeather_opening_ranks_2850,
        aral_blackfeather_learn_b2_13608,
        aral_blackfeather_learn_a4_30993,
        aral_blackfeather_learn_a5_41885,
        aral_blackfeather_learn_c2_58293,
        aral_blackfeather_learn_b3_82729,
        aral_baptiste_opening_ranks_3661,
        aral_baptiste_learn_a3_9287,
        aral_baptiste_learn_a4_21200,
        aral_hero009_opening_ranks_6457,
        aral_hero009_learn_a3_13984,
        aral_magnus_opening_ranks_3236,
        aral_vox_opening_ranks_3463,
        aral_vox_learn_a2_9939,
        aral_vox_learn_b4_20555,
        aral_saw_opening_ranks_2423,
        aral_hero010_opening_ranks_1721,
        aral_hero010_learn_a4_25274,
        aral_hero010_learn_a5_31753,
        aral_hero010_learn_b3_42156,
        aral_hero010_learn_b4_51896,
        aral_varya_opening_ranks_4899,
        aral_varya_learn_b2_9229,
        aral_varya_learn_a4_30172,
        aral_varya_learn_a5_42745,
        aral_varya_learn_b3_53376,
        aral_caine_opening_ranks_2266,
        aral_caine_learn_b3_21460,
        aral_caine_learn_b5_51595,
        aral_yates_opening_ranks_2317,
        aral_yates_learn_c1_23096,
        aral_ylva_opening_ranks_1545,
        aral_ylva_learn_a4_24641,
        aral_ylva_learn_b4_46232,
        aral_blackfeather_opening_ranks_3838,
        aral_blackfeather_learn_b4_26056,
        aral_blackfeather_learn_b5_34750,
        aral_blackfeather_learn_c2_40973,
        aral_skye_opening_ranks_5700,
        aral_skye_learn_b2_9542,
        aral_skye_learn_a4_27251,
        aral_skye_learn_a5_35604,
        aral_gwen_opening_ranks_4666,
        aral_gwen_learn_b2_10691,
        aral_gwen_learn_c1_19441,
        aral_gwen_learn_a4_27143,
        aral_gwen_learn_a5_40972,
        aral_ylva_opening_ranks_4266,
        aral_ylva_learn_c1_18355,
        aral_ylva_learn_b4_25954,
        aral_ylva_learn_b5_37295,
        aral_idris_opening_ranks_3207,
        aral_idris_learn_a2_23481,
        aral_idris_learn_c1_23801,
        aral_idris_learn_b4_31201,
    );
}

#[tokio::test]
async fn aral_caine_celeste_overlap_37968() {
    assert_shared_wave("aral_caine_celeste_overlap_37968");
}

#[tokio::test]
async fn aral_varya_lance_overlap_86489() {
    let fixture = load("aral_varya_lance_overlap_86489");
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    // Each death starts an uninterrupted payment group. Health impacts
    // between deaths may precede the next group.
    let starts: Vec<_> = packets
        .iter()
        .enumerate()
        .filter_map(|(i, p)| (p.opcode == Opcode::ActorDeath).then_some(i))
        .collect();
    assert_eq!(starts.len(), 3);
    for (start, (offset, count)) in starts.into_iter().zip([(0, 11), (11, 11), (22, 12)]) {
        for (i, expected) in fixture.expected_sequence[offset..offset + count]
            .iter()
            .enumerate()
        {
            let p = packets[start + i];
            assert!(expected.accepts(p), "{i}: {p:?}");
            if p.opcode == Opcode::ApplyBuffExtended {
                assert_eq!(
                    p.buff_source,
                    Some(u32::from(wire_id(TEAMMATE2_SEAT as u32 + 1)))
                );
            }
        }
    }
}

fn assert_income_tick(id: &str) {
    let fixture = load(id);
    let paired = matches!(fixture.mode, MicroMode::Rise5v5Solo) && fixture.step_ticks != 1;
    check_income(&fixture, if paired { 2 } else { 1 });
}

fn assert_three_pulses(id: &str) {
    check_income(&load(id), 3);
}

fn check_income(fixture: &MicroTraceFixture, count: u64) {
    let id = &fixture.id;
    let (mut replay, start) = run_action(fixture);
    let payments: Vec<_> = replay.client.history[start..]
        .iter()
        .filter_map(|(t, b)| {
            let actor = u32::from(wire_id(replay.subject));
            for change in b
                .iter()
                .filter_map(AttributeChange::read)
                .filter(|a| a.actor == actor)
            {
                assert_eq!(
                    (change.source, change.index, change.layer, change.set_mode),
                    (u32::MAX, 39, 0, 1)
                );
            }
            b.iter()
                .any(|m| {
                    ResourceChange::read(m).is_some_and(|r| {
                        r.actor == actor && r.resource() == ActorResource::SpendableGold
                    })
                })
                .then_some(*t)
        })
        .collect();
    let first = 40 * TICK_HZ;
    let period = if fixture.subject_hero == "Varya" {
        TICK_HZ / 10
    } else {
        TICK_HZ
    };
    assert_eq!(fixture.step_ticks, (count - 1) * period + 1);
    assert_eq!(
        payments,
        (0..count)
            .map(|index| first + index * period)
            .collect::<Vec<_>>()
    );
    let packets = replay.packets_since(start);
    check(fixture, &packets).unwrap();
    let income: Vec<_> = packets
        .iter()
        .filter(|m| {
            m.actor == ActorRoleOnWire::Subject
                && matches!(
                    m.opcode,
                    Opcode::ModifyActorResource | Opcode::LevelUp | Opcode::ModifyActorAttribute
                )
        })
        .collect();
    assert_eq!(
        income.len(),
        fixture.expected_sequence.len(),
        "{id} {income:?}"
    );
    for (p, expected) in income.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(*p), "{id} {p:?}");
    }
}

mod passive_payments {
    use super::*;
    traces!(
        assert_income_tick,
        aral_varya_recovery_7384,
        aral_lyra_recovery_7767,
        aral_lyra_growth_11855,
        aral_lyra_recovery_12315,
        aral_varya_growth_12422,
        aral_varya_recovery_12455,
        aral_lyra_growth_21908,
        aral_varya_growth_21974,
        aral_varya_recovery_22003,
        aral_lyra_recovery_22161,
        aral_lyra_growth_31437,
        aral_lyra_recovery_31596,
        aral_varya_growth_32141,
        aral_varya_recovery_32158,
        aral_lyra_growth_43278,
        aral_lorelai_growth_44054,
        aral_varya_growth_46540,
        aral_varya_recovery_48270,
        aral_lyra_recovery_53252,
        aral_lyra_growth_56249,
        aral_varya_growth_56548,
        aral_varya_recovery_56567,
        aral_lorelai_growth_60686,
        aral_lyra_recovery_66012,
        aral_lyra_growth_67201,
        aral_lyra_recovery_67406,
        aral_varya_growth_68536,
        aral_varya_recovery_71364,
        aral_lyra_growth_76324,
        aral_lyra_recovery_76538,
        aral_varya_recovery_85227,
        aral_lyra_growth_91190,
        aral_varya_growth_92832,
        aral_reim_recovery_4441,
        aral_ylva_recovery_4448,
        aral_celeste_recovery_4452,
        aral_amael_recovery_4635,
        aral_reim_growth_9058,
        aral_reim_recovery_9208,
        aral_celeste_growth_9916,
        aral_celeste_recovery_10121,
        aral_amael_growth_10400,
        aral_amael_recovery_10620,
        aral_caine_growth_11165,
        aral_ylva_recovery_13371,
        aral_reim_growth_15533,
        aral_reim_recovery_15642,
        aral_celeste_growth_16729,
        aral_amael_growth_17052,
        aral_celeste_recovery_17058,
        aral_amael_recovery_17286,
        aral_caine_growth_17894,
        aral_ylva_growth_19184,
        aral_reim_growth_22493,
        aral_ylva_recovery_22726,
        aral_reim_recovery_22750,
        aral_celeste_growth_23972,
        aral_celeste_recovery_24083,
        aral_caine_growth_24747,
        aral_amael_growth_24998,
        aral_amael_recovery_25130,
        aral_ylva_growth_25496,
        aral_reim_growth_29473,
        aral_reim_recovery_29604,
        aral_ylva_recovery_30617,
        aral_celeste_growth_30621,
        aral_celeste_recovery_30826,
        aral_caine_growth_31621,
        aral_amael_growth_32669,
        aral_amael_recovery_32905,
        aral_ylva_growth_36202,
        aral_reim_growth_36236,
        aral_ylva_recovery_36423,
        aral_reim_recovery_36454,
        aral_celeste_growth_38191,
        aral_celeste_recovery_38299,
        aral_caine_growth_40157,
        aral_reim_growth_44264,
        aral_reim_recovery_44425,
        aral_ylva_growth_45006,
        aral_glaive_recovery_5920,
        aral_amael_recovery_6644,
        aral_ringo_recovery_6793,
        aral_inara_recovery_7002,
        aral_ringo_growth_8235,
        aral_inara_growth_8945,
        aral_inara_recovery_9983,
        aral_amael_growth_10156,
        aral_glaive_growth_10441,
        aral_ringo_recovery_11943,
        aral_glaive_recovery_12365,
        aral_glaive_growth_14338,
        aral_glaive_recovery_14455,
        aral_ringo_growth_15314,
        aral_ringo_recovery_15414,
        aral_inara_growth_15784,
        aral_inara_recovery_16737,
        aral_amael_recovery_20667,
        aral_ringo_growth_21882,
        aral_glaive_growth_21888,
        aral_ringo_recovery_22027,
        aral_amael_growth_23877,
        aral_amael_recovery_24012,
        aral_inara_recovery_27770,
        aral_glaive_recovery_28545,
        aral_ringo_recovery_4213,
        aral_karas_recovery_5942,
        aral_ringo_growth_8402,
        aral_hero016_growth_8410,
        aral_karas_growth_8607,
        aral_ringo_recovery_8613,
        aral_ardan_growth_8622,
        aral_karas_recovery_8827,
        aral_lorelai_growth_11091,
        aral_ringo_growth_13503,
        aral_ringo_recovery_13647,
        aral_hero016_growth_15424,
        aral_ardan_growth_17116,
        aral_karas_recovery_18633,
        aral_lorelai_growth_20834,
        aral_ringo_growth_21369,
        aral_ringo_recovery_21538,
        aral_hero016_growth_21777,
        aral_lorelai_recovery_22210,
        aral_ardan_growth_24768,
        aral_karas_growth_25135,
        aral_karas_recovery_25399,
        aral_hero016_growth_30051,
        aral_ringo_growth_31005,
        aral_ringo_recovery_31170,
        aral_ardan_growth_32263,
        aral_karas_growth_33289,
        aral_karas_recovery_34393,
        aral_lorelai_recovery_34401,
        aral_hero016_growth_39175,
        aral_ringo_growth_39333,
        aral_ringo_recovery_39594,
        aral_ardan_growth_41024,
        aral_karas_growth_41813,
        aral_karas_recovery_41961,
        aral_ardan_growth_45578,
        aral_hero016_growth_45835,
        aral_ringo_growth_46997,
        aral_karas_growth_47668,
        aral_karas_recovery_47774,
        aral_ringo_recovery_49538,
        aral_hero016_growth_52859,
        aral_ringo_growth_56469,
        aral_ringo_recovery_56619,
        aral_karas_growth_57432,
        aral_karas_recovery_57742,
        aral_hero016_growth_59445,
        aral_karas_growth_61185,
        aral_lorelai_recovery_65404,
        aral_lorelai_growth_65670,
        aral_lorelai_recovery_65918,
        aral_lorelai_growth_76418,
        aral_magnus_recovery_4705,
        aral_vox_recovery_5716,
        aral_baptiste_recovery_7736,
        aral_vox_growth_8614,
        aral_magnus_growth_8619,
        aral_saw_growth_8939,
        aral_vox_recovery_8946,
        aral_baptiste_growth_8957,
        aral_baptiste_recovery_9123,
        aral_magnus_recovery_9704,
        aral_hero009_growth_10317,
        aral_vox_growth_13919,
        aral_baptiste_growth_13931,
        aral_vox_recovery_14242,
        aral_baptiste_recovery_14254,
        aral_magnus_growth_14590,
        aral_magnus_recovery_14698,
        aral_vox_growth_20418,
        aral_vox_recovery_20562,
        aral_baptiste_growth_20919,
        aral_baptiste_recovery_21027,
        aral_saw_recovery_21706,
        aral_magnus_growth_22057,
        aral_magnus_recovery_22301,
        aral_hero010_recovery_5847,
        aral_caine_growth_6338,
        aral_hero010_growth_7340,
        aral_hero010_recovery_7530,
        aral_varya_recovery_7607,
        aral_varya_growth_9062,
        aral_varya_recovery_9090,
        aral_ylva_recovery_10110,
        aral_caine_growth_13675,
        aral_ylva_growth_15954,
        aral_ylva_recovery_16142,
        aral_hero010_growth_16692,
        aral_hero010_recovery_16905,
        aral_varya_growth_17974,
        aral_varya_recovery_18135,
        aral_yates_growth_20739,
        aral_ylva_growth_24386,
        aral_ylva_recovery_24602,
        aral_hero010_growth_25255,
        aral_hero010_recovery_25475,
        aral_varya_growth_29981,
        aral_varya_recovery_30004,
        aral_hero010_growth_31737,
        aral_hero010_recovery_31935,
        aral_caine_growth_36314,
        aral_ylva_growth_38995,
        aral_ylva_recovery_39784,
        aral_hero010_growth_42144,
        aral_hero010_recovery_42471,
        aral_caine_growth_44382,
        aral_varya_recovery_45264,
        aral_ylva_growth_46065,
        aral_ylva_recovery_46234,
        aral_yates_growth_49127,
        aral_hero010_growth_51872,
        aral_hero010_recovery_52077,
        aral_varya_growth_53218,
        aral_varya_recovery_53237,
        aral_gwen_recovery_7787,
        aral_skye_recovery_8038,
        aral_ylva_recovery_8491,
        aral_skye_growth_9369,
        aral_ylva_growth_10525,
        aral_gwen_growth_10531,
        aral_ylva_recovery_10725,
        aral_gwen_recovery_10729,
        aral_skye_recovery_13063,
        aral_skye_growth_17179,
        aral_skye_recovery_17869,
        aral_ylva_growth_18135,
        aral_ylva_recovery_18365,
        aral_gwen_growth_19096,
        aral_gwen_recovery_19460,
        aral_ylva_growth_25692,
        aral_ylva_recovery_25845,
        aral_skye_growth_26248,
        aral_skye_recovery_26459,
        aral_gwen_growth_26865,
        aral_gwen_recovery_27102,
        aral_skye_growth_35438,
        aral_ylva_growth_37059,
        aral_skye_recovery_38415,
        aral_ylva_recovery_39386,
        aral_gwen_growth_40784,
        aral_gwen_recovery_41298,
        rise_solo_baron_regen_10579,
        rise_solo_varya_regen_10342,
        rise_solo_inara_regen_24514,
        rise_solo_varya_split_40268,
        rise_solo_baron_payments_13995,
        rise_solo_skye_payments_14912,
        rise_solo_tony_payments_10597,
        rise_solo_ardan_payments_10599,
    );
}

fn assert_attack_opening(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let plays: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayTargetAbility
        })
        .collect();
    assert_eq!(plays.len(), 1, "{id}");
    let (at, play) = plays[0];
    let PacketDetail::TargetPlay { target, .. } = play.detail else {
        unreachable!()
    };
    assert_eq!(target, u32::from(wire_id(replay.target)));
    let release = &packets[at..at + fixture.expected_sequence.len()];
    for (expected, packet) in fixture.expected_sequence.iter().zip(release) {
        assert!(expected.accepts(*packet), "{id}: {packet:?}");
    }
    if fixture.pre_state.world_template.is_some() {
        let grants: Vec<_> = packets
            .iter()
            .filter(|p| {
                p.actor == ActorRoleOnWire::Subject
                    && matches!(
                        p.detail,
                        PacketDetail::Buff {
                            definition: Some(61 | 66)
                        }
                    )
            })
            .collect();
        let expected = fixture
            .expected_sequence
            .iter()
            .filter(|p| p.opcode == Opcode::ApplyBuffCompact)
            .count();
        assert_eq!(grants.len(), expected, "{id}");
        for grant in &grants {
            assert_eq!(grant.buff_source, Some(u32::from(wire_id(replay.subject))));
            assert!(grant.instance.unwrap() > 0);
        }
        if grants.len() == 1 {
            assert_eq!(
                grants[0].detail,
                PacketDetail::Buff {
                    definition: Some(61)
                }
            );
            return;
        }
    }
    let [sight, team] = &release[release.len() - 2..] else {
        unreachable!()
    };
    for grant in [sight, team] {
        assert_eq!(grant.buff_source, Some(u32::from(wire_id(replay.subject))));
    }
    assert_ne!(sight.instance.unwrap(), team.instance.unwrap());
}

fn assert_cam_bounty(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let rewards: Vec<_> = packets.iter().filter(|p| match p.actor {
        ActorRoleOnWire::Target => matches!(p.opcode, Opcode::ActorDeath | Opcode::ApplyBuffCompact),
        ActorRoleOnWire::Subject => matches!(p.detail, PacketDetail::Resource{resource,..} if resource==ActorResource::SpendableGold.raw()),
        _ => false,
    }).collect();
    assert_eq!(rewards.len(), 3, "{id}: {rewards:?}");
    assert_eq!(
        rewards[1].buff_source,
        Some(u32::from(wire_id(replay.target)))
    );
    for (expected, packet) in fixture.expected_sequence.iter().zip(rewards) {
        assert!(expected.accepts(*packet), "{id}: {packet:?}");
    }
}

fn assert_cluster(id: &str) {
    assert_stun_interrupts(id, 13);
}

mod attack_and_reward_chains {
    use super::*;
    traces!(
        assert_attack_opening,
        rise_solo_idris_opens_inara_8910,
        rise_solo_inara_opens_idris_8472,
        rise_solo_baron_opens_varya_9527,
        rise_solo_varya_opens_baron_9854,
        aral_lance_opens_alpha_5963,
        aral_idris_opens_lance_6008,
        aral_lance_opens_idris_7186,
        aral_lyra_opens_alpha_9566,
        aral_alpha_opens_lance_9899,
        aral_varya_opens_alpha_10200,
        aral_alpha_opens_lyra_10972,
        aral_lyra_opens_idris_15509,
        aral_idris_opens_varya_26073,
        aral_varya_opens_idris_26600,
        aral_alpha_opens_varya_28595,
        aral_lance_opens_lorelai_35852,
        aral_idris_opens_lyra_37771,
        aral_lyra_opens_lorelai_70079,
        aral_reim_opens_celeste_3944,
        aral_celeste_opens_reim_4133,
        aral_ylva_opens_amael_4614,
        aral_amael_opens_ylva_6639,
        aral_ylva_opens_caine_13686,
        aral_celeste_opens_ylva_22735,
        aral_ylva_opens_celeste_22999,
        aral_reim_opens_amael_31792,
        aral_inara_opens_hero016_5541,
        aral_lance_opens_hero016_5548,
        aral_ringo_opens_hero016_5725,
        aral_glaive_opens_inara_6143,
        aral_inara_opens_glaive_6152,
        aral_inara_opens_amael_6525,
        aral_ringo_opens_amael_6731,
        aral_lance_opens_amael_7059,
        aral_ringo_opens_glaive_7917,
        aral_lance_opens_glaive_12384,
        aral_amael_opens_ringo_20481,
        aral_amael_opens_lance_26485,
        aral_hero016_opens_ardan_3453,
        aral_ardan_opens_hero016_3602,
        aral_ringo_opens_ardan_3714,
        aral_ringo_opens_karas_5794,
        aral_karas_opens_hero016_6323,
        aral_hero016_opens_karas_6540,
        aral_blackfeather_opens_hero016_7402,
        aral_karas_opens_ringo_7994,
        aral_ringo_opens_blackfeather_8129,
        aral_ardan_opens_ringo_14447,
        aral_ardan_opens_lorelai_68300,
        aral_hero016_opens_blackfeather_81084,
        aral_karas_opens_lorelai_89522,
        aral_saw_opens_magnus_5122,
        aral_saw_opens_vox_8728,
        aral_vox_opens_saw_9485,
        aral_saw_opens_baptiste_9647,
        aral_baptiste_opens_hero009_10346,
        aral_magnus_opens_hero009_10547,
        aral_vox_opens_hero009_15208,
        aral_magnus_opens_saw_21753,
        aral_hero010_opens_caine_9994,
        aral_ylva_opens_caine_16986,
        aral_caine_opens_ylva_26396,
        aral_varya_opens_caine_32852,
        aral_caine_opens_varya_34025,
        aral_ylva_opens_yates_49265,
        aral_hero010_opens_yates_49437,
        aral_varya_opens_yates_49912,
        aral_caine_opens_hero010_53669,
        aral_ylva_opens_skye_8376,
        aral_skye_opens_blackfeather_18525,
        aral_blackfeather_opens_skye_18622,
        aral_skye_opens_ylva_19149,
        aral_gwen_opens_skye_28046,
        aral_skye_opens_gwen_28631,
        aral_idris_opens_blackfeather_33664,
        aral_blackfeather_opens_idris_33668,
        aral_gwen_opens_idris_43044,
    );
    traces!(
        assert_upgrade_receipt,
        aral_alpha_purchase_17136,
        aral_alpha_purchase_18266,
        aral_reim_purchase_2427,
        aral_ringo_purchase_2567,
        aral_amael_purchase_3186,
        aral_ardan_purchase_1764,
        aral_blackfeather_purchase_13448,
        aral_karas_purchase_15432,
        aral_ardan_purchase_57685,
        aral_ardan_purchase_58641,
        aral_magnus_purchase_3187,
        aral_petal_purchase_7200,
        aral_ylva_purchase_1490,
        aral_varya_purchase_21566,
        aral_caine_purchase_28275,
        aral_gwen_purchase_34786,
    );
    traces!(
        assert_income_tick,
        aral_varya_sustain_48281,
        aral_lyra_sustain_53541,
        aral_varya_sustain_56587,
        aral_lyra_sustain_66190,
        aral_lyra_sustain_67530,
        aral_varya_sustain_71387,
        aral_lyra_sustain_76799,
        aral_varya_sustain_85252,
        aral_varya_sustain_93746,
        aral_celeste_sustain_4645,
        aral_amael_sustain_5109,
        aral_celeste_sustain_10408,
        aral_amael_sustain_10848,
        aral_ylva_sustain_13587,
        aral_celeste_sustain_17176,
        aral_amael_sustain_17403,
        aral_ylva_sustain_22956,
        aral_celeste_sustain_24276,
        aral_amael_sustain_25270,
        aral_ylva_sustain_30801,
        aral_celeste_sustain_31034,
        aral_amael_sustain_33055,
        aral_ylva_sustain_36653,
        aral_celeste_sustain_38464,
        aral_reim_sustain_43552,
        aral_reim_sustain_44575,
        aral_amael_sustain_6812,
        aral_ringo_sustain_7192,
        aral_ringo_sustain_12034,
        aral_ringo_sustain_15626,
        aral_amael_sustain_20820,
        aral_ringo_sustain_22216,
        aral_amael_sustain_24161,
        aral_glaive_sustain_28766,
        aral_karas_sustain_6068,
        aral_karas_sustain_9091,
        aral_karas_sustain_18776,
        aral_karas_sustain_25597,
        aral_karas_sustain_34542,
        aral_karas_sustain_42058,
        aral_karas_sustain_47915,
        aral_ringo_sustain_49868,
        aral_ringo_sustain_56804,
        aral_karas_sustain_57894,
        aral_karas_sustain_61364,
        aral_ringo_sustain_65400,
        aral_karas_sustain_76963,
        aral_karas_sustain_87312,
        aral_saw_sustain_21879,
        aral_varya_sustain_30020,
        aral_ylva_sustain_37274,
        aral_hero010_sustain_39327,
        aral_ylva_sustain_40115,
        aral_hero010_sustain_42724,
        aral_varya_sustain_45281,
        aral_ylva_sustain_46414,
        aral_hero010_sustain_52313,
        aral_varya_sustain_53254,
        aral_gwen_sustain_38411,
        aral_skye_sustain_38542,
        aral_ylva_sustain_39602,
        aral_gwen_sustain_41452,
    );
    traces!(
        assert_trace_group,
        aral_idris_shield_51481,
        aral_reim_release_30853,
        aral_reim_release_35655,
        aral_reim_release_44547,
        aral_reim_release_44900,
        aral_varya_release_53067,
        aral_ylva_shield_18627,
    );
    traces!(assert_reentry, aral_lorelai_spots_lyra_49179,);
    traces!(
        assert_shared_wave,
        aral_varya_lead_assist_order_8172,
        aral_lyra_tank_assist_order_16342,
        aral_lyra_tank_assist_order_54305,
        aral_caine_tank_assist_order_16748,
        aral_caine_tank_assist_order_16932,
        aral_celeste_tank_assist_order_36888,
        aral_inara_tank_assist_order_8197,
        aral_ringo_tank_assist_order_11469,
        aral_ringo_tank_assist_order_11552,
        aral_hero016_tank_assist_order_18359,
        aral_ringo_tank_assist_order_25436,
        aral_ringo_tank_assist_order_31612,
        aral_ringo_tank_assist_order_31931,
        aral_baptiste_tank_assist_order_16228,
        aral_baptiste_tank_assist_order_19245,
        aral_hero010_tank_assist_order_16521,
        aral_ylva_tank_assist_order_50224,
        aral_ylva_tank_assist_order_9866,
        aral_gwen_tank_assist_order_13979,
        aral_ylva_lead_assist_order_20966,
        aral_gwen_tank_assist_order_24312,
        aral_gwen_tank_assist_order_41236,
    );
    traces!(
        assert_cam_bounty,
        aral_alpha_cam_bounty_21248,
        aral_lyra_cam_bounty_68106,
        aral_varya_cam_bounty_92003,
        aral_caine_cam_bounty_6236,
        aral_ringo_cam_bounty_9751,
        aral_hero016_cam_bounty_3937,
        aral_ardan_cam_bounty_7889,
        aral_hero016_cam_bounty_27382,
        aral_karas_cam_bounty_35090,
        aral_hero016_cam_bounty_43449,
        aral_karas_cam_bounty_62960,
        aral_hero010_cam_bounty_8507,
        aral_caine_cam_bounty_19057,
        aral_blackfeather_cam_bounty_32680,
    );
    traces!(assert_cluster, aral_skye_cluster_interrupt_24106,);
}

mod sustained_combat {
    use super::*;

    fn assert_scout(id: &str) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let packets = replay.packets_since(start);
        check(&fixture, &packets).unwrap();
        let actions: Vec<_> = packets
            .iter()
            .filter(|p| {
                matches!(p.opcode, Opcode::ItemActivated | Opcode::EntitySpawn)
                    || p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ApplyBuffCompact
            })
            .collect();
        assert_eq!(actions.len(), 3, "{id} {actions:?}");
        assert_eq!(fixture.expected_sequence.len(), 3);
        for (expected, actual) in fixture.expected_sequence.iter().zip(&actions) {
            assert!(expected.accepts(**actual), "{id} {actual:?}");
        }
        assert_eq!(
            actions[2].buff_source,
            Some(u32::from(wire_id(replay.subject)))
        );
        let device = u32::from(wire_id(replay.target));
        let spawns: Vec<_> = replay.client.history[start..]
            .iter()
            .flat_map(|(_, b)| b)
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
            .filter(|spawn| spawn.actor == device)
            .collect();
        assert_eq!(spawns.len(), 1);
        let [x, _, z] = spawns[0].position;
        assert_eq!(
            actions[0].detail,
            PacketDetail::Coordinates {
                bits: [x.to_bits(), z.to_bits()]
            }
        );
    }

    fn assert_recovery_pair(id: &str) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let packets = replay.packets_since(start);
        check(&fixture, &packets).unwrap();
        let paid: Vec<_> = packets
            .iter()
            .filter(|p| {
                p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ModifyActorResource
            })
            .collect();
        assert_eq!(paid.len(), 8, "{id} {paid:?}");
        assert_eq!(fixture.expected_sequence.len(), 8);
        for (expected, p) in fixture.expected_sequence.iter().zip(paid) {
            assert!(expected.accepts(*p), "{id} {p:?}");
        }
        let interval = if fixture.subject_hero == "Varya" {
            TICK_HZ / 10
        } else {
            TICK_HZ
        };
        let actor = u32::from(wire_id(replay.subject));
        let ticks: Vec<_> = replay.client.history[start..]
            .iter()
            .flat_map(|(t, b)| {
                b.iter()
                    .filter_map(ResourceChange::read)
                    .filter(move |r| r.actor == actor)
                    .map(move |_| *t)
            })
            .collect();
        let first = 40 * TICK_HZ;
        assert_eq!(ticks, [[first; 4], [first + interval; 4]].concat());
    }
    // Captured cases
    traces!(
        assert_attack_opening,
        rise_solo_inara_alternate_idris_8580,
        rise_solo_varya_alternate_baron_9633,
        rise_solo_baron_alternate_varya_22062,
        rise_solo_inara_alternate_idris_28298,
        aral_idris_alternate_lance_9352,
        aral_lance_alternate_alpha_10306,
        aral_varya_alternate_alpha_10956,
        aral_alpha_alternate_lyra_11247,
        aral_lyra_alternate_alpha_11566,
        aral_varya_alternate_alpha_12883,
        aral_lance_alternate_alpha_13046,
        aral_alpha_alternate_lance_13345,
        aral_idris_alternate_lance_14973,
        aral_lance_alternate_alpha_23886,
        aral_alpha_alternate_lance_25039,
        aral_lyra_alternate_alpha_25932,
        aral_lance_alternate_idris_25996,
        aral_varya_alternate_alpha_26289,
        aral_varya_alternate_idris_27608,
        aral_alpha_alternate_varya_28757,
        aral_lyra_alternate_alpha_36586,
        aral_lance_alternate_alpha_37488,
        aral_idris_alternate_lyra_39032,
        aral_varya_alternate_alpha_43750,
        aral_alpha_alternate_lance_45193,
        aral_lyra_alternate_idris_52755,
        aral_idris_alternate_lyra_55275,
        aral_lyra_alternate_alpha_67171,
        aral_celeste_alternate_ylva_6936,
        aral_ylva_alternate_caine_13475,
        aral_celeste_alternate_ylva_14658,
        aral_ylva_alternate_celeste_14678,
        aral_reim_alternate_amael_22574,
        aral_ylva_alternate_amael_30908,
        aral_ylva_alternate_caine_31278,
        aral_ylva_alternate_celeste_42385,
        aral_reim_alternate_caine_43606,
        aral_lance_alternate_hero016_5701,
        aral_inara_alternate_hero016_5927,
        aral_glaive_alternate_inara_5974,
        aral_ringo_alternate_hero016_5995,
        aral_lance_alternate_glaive_6161,
        aral_amael_alternate_inara_6580,
        aral_ringo_alternate_glaive_8082,
        aral_amael_alternate_lance_9270,
        aral_ringo_alternate_amael_9448,
        aral_lance_alternate_amael_9949,
        aral_inara_alternate_glaive_12400,
        aral_ringo_alternate_glaive_15135,
        aral_lance_alternate_glaive_17785,
        aral_amael_alternate_ringo_20787,
        aral_inara_alternate_amael_27188,
        aral_lance_alternate_glaive_28314,
        aral_glaive_alternate_inara_28966,
        aral_ringo_alternate_ardan_3405,
        aral_ringo_alternate_karas_6616,
        aral_hero016_alternate_karas_6696,
        aral_ardan_alternate_hero016_7085,
        aral_ringo_alternate_blackfeather_7946,
        aral_karas_alternate_ringo_8148,
        aral_ringo_alternate_blackfeather_9042,
        aral_karas_alternate_hero016_9380,
        aral_ardan_alternate_hero016_10262,
        aral_karas_alternate_ringo_10618,
        aral_ringo_alternate_ardan_10672,
        aral_ardan_alternate_ringo_11295,
        aral_hero016_alternate_ardan_14392,
        aral_ardan_alternate_ringo_22486,
        aral_karas_alternate_hero016_23348,
        aral_hero016_alternate_ardan_23399,
        aral_ardan_alternate_hero016_34338,
        aral_hero016_alternate_ardan_37194,
        aral_hero016_alternate_ardan_41896,
        aral_karas_alternate_hero016_45787,
        aral_saw_alternate_magnus_7826,
        aral_saw_alternate_baptiste_9426,
        aral_saw_alternate_vox_9507,
        aral_vox_alternate_hero009_10260,
        aral_magnus_alternate_hero009_10450,
        aral_baptiste_alternate_hero009_10551,
        aral_saw_alternate_baptiste_21422,
        aral_baptiste_alternate_saw_21694,
        aral_magnus_alternate_saw_21920,
        aral_hero010_alternate_caine_5610,
        aral_varya_alternate_caine_9798,
        aral_ylva_alternate_caine_17250,
        aral_varya_alternate_caine_18784,
        aral_ylva_alternate_yates_21618,
        aral_hero010_alternate_caine_27028,
        aral_varya_alternate_caine_33117,
        aral_ylva_alternate_caine_44970,
        aral_varya_alternate_yates_49357,
        aral_ylva_alternate_yates_49680,
        aral_varya_alternate_caine_53202,
        aral_skye_alternate_ylva_8426,
        aral_skye_alternate_gwen_27781,
        aral_skye_alternate_ylva_39096,
        aral_ylva_alternate_skye_39528,
    );
    traces!(
        assert_scout,
        aral_alpha_deploy_20543,
        aral_lance_deploy_23467,
        aral_idris_deploy_49930,
        aral_varya_deploy_68153,
        aral_idris_deploy_80217,
        aral_alpha_deploy_81703,
        aral_amael_deploy_3694,
        aral_celeste_deploy_28080,
        aral_ringo_deploy_4132,
        aral_hero016_deploy_3085,
        aral_hero016_deploy_26938,
        aral_ringo_deploy_80326,
        aral_vox_deploy_5783,
        aral_baptiste_deploy_11235,
        aral_ylva_deploy_2523,
        aral_ylva_deploy_33685,
        aral_varya_deploy_40791,
        aral_hero010_deploy_41410,
        aral_blackfeather_deploy_32085,
    );
    traces!(
        assert_recovery_pair,
        aral_lyra_paired_recovery_12796,
        aral_lyra_paired_recovery_24340,
        aral_lyra_paired_recovery_37711,
        aral_lyra_paired_recovery_54427,
        aral_lyra_paired_recovery_75122,
        aral_lyra_paired_recovery_97407,
        aral_varya_paired_recovery_9100,
        aral_varya_paired_recovery_12509,
        aral_varya_paired_recovery_22143,
        aral_varya_paired_recovery_32526,
        aral_varya_paired_recovery_48304,
        aral_varya_paired_recovery_56611,
        aral_varya_paired_recovery_71413,
        aral_varya_paired_recovery_85484,
        aral_varya_paired_recovery_93764,
        aral_reim_paired_recovery_5105,
        aral_reim_paired_recovery_9332,
        aral_reim_paired_recovery_15763,
        aral_reim_paired_recovery_23964,
        aral_reim_paired_recovery_33372,
        aral_ylva_paired_recovery_5113,
        aral_ylva_paired_recovery_13716,
        aral_ylva_paired_recovery_23314,
        aral_ylva_paired_recovery_31009,
        aral_ylva_paired_recovery_42131,
        aral_ringo_paired_recovery_7309,
        aral_ringo_paired_recovery_14874,
        aral_ringo_paired_recovery_17334,
        aral_glaive_paired_recovery_6074,
        aral_glaive_paired_recovery_12521,
        aral_glaive_paired_recovery_14878,
        aral_glaive_paired_recovery_28962,
        aral_inara_paired_recovery_7199,
        aral_inara_paired_recovery_28083,
        aral_amael_paired_recovery_7208,
        aral_amael_paired_recovery_21405,
        aral_karas_paired_recovery_7682,
        aral_karas_paired_recovery_10012,
        aral_karas_paired_recovery_19123,
        aral_karas_paired_recovery_26217,
        aral_karas_paired_recovery_34665,
        aral_karas_paired_recovery_42371,
        aral_karas_paired_recovery_48890,
        aral_karas_paired_recovery_58506,
        aral_karas_paired_recovery_61826,
        aral_lorelai_paired_recovery_22882,
        aral_lorelai_paired_recovery_39598,
        aral_lorelai_paired_recovery_66291,
        aral_ringo_paired_recovery_5785,
        aral_ringo_paired_recovery_9095,
        aral_ringo_paired_recovery_13806,
        aral_ringo_paired_recovery_23269,
        aral_ringo_paired_recovery_32451,
        aral_ringo_paired_recovery_41007,
        aral_ringo_paired_recovery_50046,
        aral_ringo_paired_recovery_56987,
        aral_ringo_paired_recovery_66287,
        aral_vox_paired_recovery_5840,
        aral_vox_paired_recovery_9861,
        aral_vox_paired_recovery_21273,
        aral_magnus_paired_recovery_5720,
        aral_magnus_paired_recovery_9865,
        aral_magnus_paired_recovery_15166,
        aral_baptiste_paired_recovery_8191,
        aral_baptiste_paired_recovery_10322,
        aral_baptiste_paired_recovery_21548,
        aral_hero010_paired_recovery_6025,
        aral_hero010_paired_recovery_8601,
        aral_hero010_paired_recovery_20749,
        aral_hero010_paired_recovery_26993,
        aral_hero010_paired_recovery_39795,
        aral_hero010_paired_recovery_43597,
        aral_hero010_paired_recovery_53577,
        aral_ylva_paired_recovery_10261,
        aral_ylva_paired_recovery_17176,
        aral_ylva_paired_recovery_37454,
        aral_ylva_paired_recovery_40624,
        aral_ylva_paired_recovery_49604,
        aral_varya_paired_recovery_7648,
        aral_varya_paired_recovery_9208,
        aral_varya_paired_recovery_18160,
        aral_varya_paired_recovery_30073,
        aral_varya_paired_recovery_45298,
        aral_varya_paired_recovery_53274,
        aral_gwen_paired_recovery_12779,
        aral_gwen_paired_recovery_19800,
        aral_gwen_paired_recovery_29088,
        aral_gwen_paired_recovery_43064,
        aral_skye_paired_recovery_13618,
        aral_skye_paired_recovery_18145,
        aral_skye_paired_recovery_26661,
        aral_ylva_paired_recovery_8974,
        aral_ylva_paired_recovery_15872,
        aral_ylva_paired_recovery_19794,
        aral_ylva_paired_recovery_26451,
    );
    traces!(
        assert_upgrade_receipt,
        aral_idris_purchase_4204,
        aral_idris_purchase_4255,
        aral_alpha_purchase_15613,
        aral_alpha_purchase_71003,
        aral_alpha_purchase_73429,
        aral_lyra_purchase_82933,
        aral_ringo_purchase_1745,
        aral_ringo_purchase_45191,
        aral_ringo_purchase_58893,
        aral_hero009_purchase_5928,
        aral_varya_purchase_4636,
        aral_blackfeather_purchase_29444,
    );
    traces!(
        assert_trace_group,
        aral_idris_chakram_cast_14266,
        aral_idris_chakram_cast_39212,
        aral_idris_chakram_cast_43426,
        aral_idris_chakram_cast_44484,
        aral_idris_chakram_cast_72613,
        aral_idris_chakram_cast_75379,
        aral_idris_chakram_cast_77075,
        aral_idris_chakram_cast_85605,
        aral_idris_chakram_cast_99129,
    );
    traces!(
        assert_scout,
        aral_lyra_place_cam_67717,
        aral_ylva_place_cam_3859,
        aral_amael_place_cam_27680,
        aral_karas_place_cam_6730,
        aral_blackfeather_place_cam_18336,
        aral_ringo_place_cam_39365,
        aral_hero016_place_cam_48806,
        aral_varya_place_cam_7465,
        aral_caine_place_cam_34868,
    );
}

mod release_chains {
    use super::*;

    fn assert_four_pulses(id: &str) {
        check_income(&load(id), 4);
    }

    mod sustained_releases {
        use super::*;

        traces!(
            assert_attack_opening,
            rise_solo_inara_reveal_idris_27756,
            aral_lance_reveal_alpha_11928,
            aral_varya_reveal_alpha_47577,
            aral_alpha_reveal_lyra_66046,
            aral_lance_reveal_alpha_76830,
            aral_lance_reveal_idris_100549,
            aral_lance_reveal_tower_15917,
            aral_lyra_reveal_tower_32793,
            aral_lance_reveal_tower_33528,
            aral_lyra_reveal_tower_72425,
            aral_lance_reveal_tower_73170,
            aral_alpha_reveal_tower_84497,
            aral_lyra_reveal_alpha_12531,
            aral_varya_reveal_alpha_12556,
            aral_varya_reveal_alpha_24174,
            aral_lyra_reveal_idris_24515,
            aral_ylva_reveal_tank_5563,
            aral_caine_reveal_tank_16696,
            aral_ylva_reveal_tank_22431,
            aral_celeste_reveal_lead_26599,
            aral_celeste_reveal_tank_39527,
            aral_celeste_reveal_tower_27510,
            aral_celeste_reveal_ylva_30656,
            aral_ylva_reveal_amael_30822,
            aral_ylva_reveal_caine_31442,
            aral_celeste_reveal_ylva_39996,
            aral_lance_reveal_ranged_5346,
            aral_ringo_reveal_lead_8369,
            aral_ringo_reveal_lead_17307,
            aral_lance_reveal_glaive_17490,
            aral_ringo_reveal_amael_22056,
            aral_ringo_reveal_amael_22365,
            aral_inara_reveal_amael_27445,
            aral_glaive_reveal_inara_29335,
            aral_ringo_reveal_tower_19430,
            aral_ringo_reveal_tower_19480,
            aral_ringo_reveal_amael_21050,
            aral_lance_reveal_glaive_28574,
            aral_ringo_reveal_lead_91623,
            aral_ringo_reveal_blackfeather_8449,
            aral_ringo_reveal_ardan_33773,
            aral_ringo_reveal_ardan_51505,
            aral_ringo_reveal_karas_65814,
            aral_karas_reveal_lorelai_89341,
            aral_ringo_reveal_tower_57316,
            aral_hero016_reveal_tower_61376,
            aral_ringo_reveal_tower_78477,
            aral_hero016_reveal_turret_82262,
            aral_ringo_reveal_turret_82594,
            aral_ardan_reveal_tower_90601,
            aral_karas_reveal_ringo_10855,
            aral_ringo_reveal_karas_11017,
            aral_ringo_reveal_ardan_11400,
            aral_hero016_reveal_ardan_11547,
            aral_magnus_reveal_tank_4301,
            aral_vox_reveal_tank_10763,
            aral_magnus_reveal_lead_11197,
            aral_vox_reveal_tank_16339,
            aral_vox_reveal_lead_16584,
            aral_saw_reveal_tank_22641,
            aral_baptiste_reveal_tower_6285,
            aral_baptiste_reveal_tower_11885,
            aral_baptiste_reveal_tower_14548,
            aral_magnus_reveal_turret_17230,
            aral_magnus_reveal_crystal_18909,
            aral_baptiste_reveal_crystal_21408,
            aral_saw_reveal_vox_8551,
            aral_vox_reveal_saw_9201,
            aral_vox_reveal_hero009_15740,
            aral_saw_reveal_baptiste_21743,
            aral_magnus_reveal_saw_22324,
            aral_hero010_reveal_tank_3589,
            aral_ylva_reveal_tank_11551,
            aral_hero010_reveal_ranged_16639,
            aral_ylva_reveal_lead_22518,
            aral_ylva_reveal_tank_35084,
            aral_hero010_reveal_tower_18006,
            aral_hero010_reveal_tower_28200,
            aral_varya_reveal_tower_31296,
            aral_hero010_reveal_tower_44196,
            aral_varya_reveal_tower_44454,
            aral_varya_reveal_turret_48373,
            aral_ylva_reveal_caine_44673,
            aral_gwen_reveal_tank_5622,
            aral_ylva_reveal_tank_18280,
            aral_ylva_reveal_lead_20712,
            aral_skye_reveal_tank_35870,
            aral_ylva_reveal_lead_41639,
            aral_gwen_reveal_tower_7341,
            aral_blackfeather_reveal_tower_16109,
            aral_blackfeather_reveal_tower_21930,
            aral_ylva_reveal_tower_22182,
            aral_blackfeather_reveal_turret_39617,
            aral_blackfeather_reveal_turret_41183,
            aral_blackfeather_reveal_skye_18905,
            aral_blackfeather_reveal_idris_33809,
            aral_ylva_reveal_skye_39447,
        );
        traces!(
            assert_four_pulses,
            rise_solo_inara_recovery_4_13073,
            rise_solo_inara_recovery_4_27610,
            rise_solo_tony_recovery_4_16263,
            rise_solo_tony_recovery_4_38349,
            rise_solo_varya_recovery_4_10555,
            rise_solo_varya_recovery_4_25641,
            rise_solo_tony_recovery_4_13999,
            rise_solo_tony_recovery_4_25160,
            aral_varya_recovery_4_7399,
            aral_varya_recovery_4_12616,
            aral_varya_recovery_4_22052,
            aral_varya_recovery_4_32180,
            aral_varya_recovery_4_48360,
            aral_varya_recovery_4_56639,
            aral_varya_recovery_4_71568,
            aral_varya_recovery_4_85282,
            aral_varya_recovery_4_93792,
            aral_lyra_recovery_4_17600,
            aral_lyra_recovery_4_73294,
            aral_celeste_recovery_4_17761,
            aral_celeste_recovery_4_26980,
            aral_celeste_recovery_4_37205,
            aral_celeste_recovery_4_39213,
            aral_ylva_recovery_4_24235,
            aral_ylva_recovery_4_36784,
            aral_reim_recovery_4_6845,
            aral_reim_recovery_4_24268,
            aral_ringo_recovery_4_18310,
            aral_glaive_recovery_4_8096,
            aral_ringo_recovery_4_7184,
            aral_ringo_recovery_4_11334,
            aral_ringo_recovery_4_18434,
            aral_ringo_recovery_4_27630,
            aral_ringo_recovery_4_32714,
            aral_ringo_recovery_4_41819,
            aral_ringo_recovery_4_50790,
            aral_karas_recovery_4_19304,
            aral_karas_recovery_4_29790,
            aral_karas_recovery_4_37224,
            aral_karas_recovery_4_45429,
            aral_karas_recovery_4_59971,
            aral_ylva_recovery_4_18215,
            aral_hero010_recovery_4_6599,
            aral_hero010_recovery_4_13424,
            aral_hero010_recovery_4_25689,
            aral_hero010_recovery_4_41246,
            aral_varya_recovery_4_7758,
            aral_varya_recovery_4_9110,
            aral_varya_recovery_4_18284,
            aral_varya_recovery_4_30277,
            aral_varya_recovery_4_45371,
            aral_ylva_recovery_4_40565,
            aral_gwen_recovery_4_16192,
            aral_gwen_recovery_4_22075,
            aral_gwen_recovery_4_38538,
            aral_skye_recovery_4_15506,
            aral_skye_recovery_4_24620,
            aral_skye_recovery_4_30058,
        );
        traces!(
            assert_income_pair,
            rise_solo_baron_recovery_2_22255,
            aral_lyra_recovery_2_77555,
            aral_ylva_recovery_2_14209,
            aral_reim_recovery_2_34160,
            aral_ringo_recovery_2_7579,
            aral_inara_recovery_2_7487,
            aral_glaive_recovery_2_12775,
            aral_glaive_recovery_2_16058,
            aral_ringo_recovery_2_57576,
            aral_ringo_recovery_2_65503,
            aral_karas_recovery_2_50438,
            aral_saw_recovery_2_22289,
            aral_baptiste_recovery_2_13002,
            aral_baptiste_recovery_2_14598,
            aral_baptiste_recovery_2_21895,
            aral_magnus_recovery_2_7730,
            aral_magnus_recovery_2_10205,
            aral_magnus_recovery_2_15485,
            aral_vox_recovery_2_6958,
            aral_vox_recovery_2_15481,
            aral_vox_recovery_2_22297,
            aral_ylva_recovery_2_10633,
            aral_ylva_recovery_2_25676,
            aral_ylva_recovery_2_44903,
            aral_ylva_recovery_2_50849,
            aral_ylva_recovery_2_20008,
            aral_gwen_recovery_2_43287,
        );
        traces!(
            assert_upgrade_receipt,
            aral_idris_acquire_459_4333,
            aral_lance_acquire_471_18021,
            aral_inara_acquire_459_3905,
            aral_hero016_acquire_475_2012,
            aral_vox_acquire_459_3367,
            aral_hero010_acquire_462_2368,
            aral_gwen_acquire_472_4294,
        );
        traces!(
            assert_three_pulses,
            aral_lyra_recovery_3_26253,
            aral_celeste_recovery_3_8872,
            aral_celeste_recovery_3_12404,
            aral_ylva_recovery_3_4641,
            aral_reim_recovery_3_14796,
            aral_reim_recovery_3_16013,
            aral_reim_recovery_3_36661,
            aral_amael_recovery_3_7496,
            aral_amael_recovery_3_20987,
            aral_inara_recovery_3_15323,
            aral_lorelai_recovery_3_23273,
            aral_karas_recovery_3_8054,
            aral_karas_recovery_3_9358,
            aral_karas_recovery_3_62098,
            aral_vox_recovery_3_10201,
            aral_hero010_recovery_3_24613,
            aral_hero010_recovery_3_43956,
            aral_varya_recovery_3_53293,
            aral_ylva_recovery_3_9237,
            aral_ylva_recovery_3_17171,
            aral_gwen_recovery_3_8311,
        );
        traces!(
            assert_walking_cast,
            aral_amael_release_b_6397,
            aral_amael_release_b_19957,
            aral_amael_release_b_27430,
        );
        traces!(
            assert_trace_group,
            aral_amael_shield_10074,
            aral_caine_shield_44237,
        );
        traces!(assert_reentry, aral_lorelai_rediscover_blackfeather_49629,);
    }

    fn assert_walking_cast(id: &str) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let packets = replay.packets_since(start);
        check(&fixture, &packets).unwrap();
        assert_cast_stop(&fixture, &replay, start);
        let subject = u32::from(wire_id(replay.subject));
        let plays: Vec<_> = packets
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayPointAbility
            })
            .collect();
        assert_eq!(plays.len(), 1);
        let at = plays[0].0;
        let chain = &packets[at - 2..=at + 2];
        assert_eq!(fixture.expected_sequence.len(), chain.len());
        for (step, p) in fixture.expected_sequence.iter().zip(chain) {
            assert!(step.accepts(*p), "{id} {p:?}");
        }
        assert_eq!(chain[4].buff_source, Some(subject));
    }

    fn assert_triple(id: &str) {
        assert_cart(id, 3);
    }

    pub(super) fn assert_cart(id: &str, purchases: u64) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let packets = replay.packets_since(start);
        check(&fixture, &packets).unwrap();
        let actor = u32::from(wire_id(replay.subject));
        let ticks: Vec<_> = replay.client.history[start..]
            .iter()
            .flat_map(|(tick, b)| {
                b.iter()
                    .filter(move |m| {
                        m.is(Opcode::BuyItem) && m.body.starts_with(&actor.to_be_bytes())
                    })
                    .map(move |_| *tick)
            })
            .collect();
        assert_eq!(
            ticks,
            (0..purchases)
                .map(|i| ticks[0] + i * TICK_HZ)
                .collect::<Vec<_>>()
        );
        let receipt: Vec<_> = packets
            .iter()
            .filter(|p| {
                if p.actor != ActorRoleOnWire::Subject {
                    return false;
                }
                match p.detail {
                    PacketDetail::Resource { resource, value } => {
                        resource == ActorResource::SpendableGold.raw() && value < 0.
                    }
                    PacketDetail::Buff { definition: Some(def) } => {
                        fixture.expected_sequence.iter().any(|e| {
                            matches!(e.matcher, PacketConstraint::Buff { definition } if definition == def)
                        })
                    }
                    _ => matches!(
                        p.opcode,
                        Opcode::BuyItem | Opcode::ItemGrant | Opcode::ConsumeItem | Opcode::ModifyActorAttribute
                    ),
                }
            })
            .collect();
        assert_eq!(receipt.len(), fixture.expected_sequence.len(), "{id}");
        for (expected, p) in fixture.expected_sequence.iter().zip(receipt) {
            assert!(expected.accepts(*p), "{id} {p:?}");
            if p.opcode == Opcode::ApplyBuffCompact {
                assert_eq!(p.buff_source, Some(actor));
            }
        }
    }

    fn assert_income_pair(id: &str) {
        let fixture = load(id);
        check_income(&fixture, 2);
    }
    traces!(
        assert_income_tick,
        rise_solo_tony_level_22275,
        rise_solo_skye_level_25478,
        rise_solo_tony_level_42389,
    );
    traces!(
        assert_income_pair,
        rise_solo_tony_level_cycle_24493,
        rise_solo_inara_level_cycle_24514,
        rise_solo_varya_level_cycle_25357,
        rise_solo_baron_level_cycle_33509,
        aral_varya_level_cycle_12422,
        aral_lorelai_level_cycle_16231,
        aral_varya_level_cycle_21974,
        aral_lorelai_level_cycle_32290,
        aral_varya_level_cycle_46540,
        aral_lyra_level_cycle_56249,
        aral_varya_level_cycle_56548,
        aral_varya_level_cycle_68536,
        aral_lorelai_level_cycle_90853,
        aral_varya_level_cycle_92832,
        aral_reim_level_cycle_9058,
        aral_ylva_level_cycle_11665,
        aral_kinetic_level_cycle_13393,
        aral_ylva_level_cycle_19184,
        aral_celeste_level_cycle_23972,
        aral_kinetic_level_cycle_25008,
        aral_celeste_level_cycle_30621,
        aral_caine_level_cycle_31621,
        aral_amael_level_cycle_32669,
        aral_kinetic_level_cycle_37209,
        aral_celeste_level_cycle_38191,
        aral_caine_level_cycle_40157,
        aral_amael_level_cycle_10156,
        aral_hero016_level_cycle_10567,
        aral_glaive_level_cycle_14338,
        aral_amael_level_cycle_17643,
        aral_hero016_level_cycle_21195,
        aral_karas_level_cycle_8607,
        aral_lorelai_level_cycle_11091,
        aral_hero016_level_cycle_15424,
        aral_karas_level_cycle_17764,
        aral_hero016_level_cycle_30051,
        aral_lorelai_level_cycle_30880,
        aral_lorelai_level_cycle_42930,
        aral_karas_level_cycle_47668,
        aral_lorelai_level_cycle_53261,
        aral_ringo_level_cycle_64313,
        aral_hero009_level_cycle_10317,
        aral_saw_level_cycle_19132,
        aral_baptiste_level_cycle_20919,
        aral_hero009_level_cycle_21023,
        aral_magnus_level_cycle_22057,
        aral_caine_level_cycle_6338,
        aral_ylva_level_cycle_7328,
        aral_varya_level_cycle_9062,
        aral_yates_level_cycle_10265,
        aral_caine_level_cycle_13675,
        aral_hero010_level_cycle_25255,
        aral_varya_level_cycle_29981,
        aral_yates_level_cycle_31925,
        aral_varya_level_cycle_42510,
        aral_yates_level_cycle_49127,
        aral_varya_level_cycle_53218,
        aral_skye_level_cycle_9369,
        aral_skye_level_cycle_17179,
        aral_ylva_level_cycle_18135,
        aral_gwen_level_cycle_26865,
        aral_skye_level_cycle_35438,
        aral_ylva_level_cycle_37059,
        rise_solo_varya_dual_pair_10466,
        rise_solo_inara_dual_pair_10809,
        rise_solo_baron_energy_pair_11063,
        rise_solo_skye_health_pair_11073,
        rise_solo_alpha_health_pair_11280,
        rise_solo_tony_energy_pair_12655,
        rise_solo_tony_dual_pair_13373,
        rise_solo_tony_dual_pair_23136,
        rise_solo_baron_dual_pair_23448,
        rise_solo_inara_dual_pair_24835,
        rise_solo_varya_dual_pair_25378,
        rise_solo_skye_health_pair_25772,
        rise_solo_baron_energy_pair_37727,
        rise_solo_varya_health_pair_38228,
        aral_varya_energy_pair_5580,
        aral_alpha_health_pair_6076,
        aral_lyra_energy_pair_6390,
        aral_varya_health_pair_7336,
        aral_lorelai_health_pair_35603,
        aral_ylva_energy_pair_7187,
        aral_caine_health_pair_7196,
        aral_ylva_health_pair_17885,
        aral_reim_health_pair_17994,
        aral_reim_energy_pair_39207,
        aral_celeste_energy_pair_42703,
        aral_ringo_energy_pair_4644,
        aral_inara_health_pair_6220,
        aral_inara_energy_pair_9623,
        aral_amael_energy_pair_10452,
        aral_glaive_health_pair_13268,
        aral_glaive_energy_pair_19523,
        aral_amael_health_pair_26454,
        aral_ringo_energy_pair_3740,
        aral_hero016_health_pair_3999,
        aral_ardan_health_pair_6336,
        aral_lorelai_energy_pair_10432,
        aral_karas_energy_pair_11456,
        aral_ringo_health_pair_15256,
        aral_lorelai_health_pair_18440,
        aral_karas_health_pair_98188,
        aral_vox_energy_pair_4702,
        aral_saw_health_pair_4886,
        aral_baptiste_energy_pair_6005,
        aral_hero009_health_pair_8954,
        aral_saw_energy_pair_21010,
        aral_hero010_energy_pair_3334,
        aral_ylva_energy_pair_3503,
        aral_varya_energy_pair_6661,
        aral_ylva_health_pair_8978,
        aral_yates_health_pair_19147,
        aral_varya_health_pair_51018,
        aral_gwen_energy_pair_6071,
        aral_ylva_energy_pair_6767,
        aral_skye_energy_pair_9118,
    );
    traces!(
        assert_walking_cast,
        aral_baptiste_walking_a_5389,
        aral_baptiste_walking_a_14475,
        aral_magnus_walking_a_6350,
        aral_magnus_walking_a_9529,
        aral_magnus_walking_b_4569,
        aral_magnus_walking_b_10095,
        aral_karas_walking_b_22313,
        aral_karas_walking_b_25240,
        aral_karas_walking_b_40737,
        aral_karas_walking_b_49519,
        aral_karas_walking_b_59955,
        aral_karas_walking_b_76777,
        aral_celeste_walking_a_5038,
        aral_reim_walking_a_4723,
        aral_reim_walking_a_5381,
        aral_reim_walking_a_6644,
        aral_reim_walking_a_7572,
        aral_reim_walking_a_9638,
        aral_reim_walking_a_11388,
        aral_reim_walking_a_14326,
        aral_reim_walking_a_15451,
        aral_reim_walking_a_15937,
        aral_reim_walking_a_16515,
        aral_reim_walking_a_18764,
        aral_reim_walking_a_23061,
        aral_reim_walking_a_23824,
        aral_reim_walking_a_26676,
        aral_reim_walking_a_27221,
        aral_reim_walking_a_32153,
        aral_reim_walking_a_33260,
        aral_reim_walking_a_33665,
        aral_reim_walking_a_34019,
        aral_reim_walking_a_37535,
        aral_reim_walking_a_38074,
        aral_reim_walking_a_38476,
        aral_reim_walking_a_38867,
        aral_idris_walking_b_7104,
        aral_idris_walking_b_9150,
        aral_idris_walking_b_16546,
        aral_idris_walking_b_20653,
        aral_idris_walking_b_22684,
        aral_idris_walking_b_24068,
        aral_idris_walking_b_26297,
        aral_idris_walking_b_41259,
        aral_idris_walking_b_42339,
        aral_idris_walking_b_45633,
        aral_idris_walking_b_47072,
        aral_idris_walking_b_53141,
        aral_idris_walking_b_54811,
        aral_idris_walking_b_64308,
        aral_idris_walking_b_70035,
        aral_idris_walking_b_71137,
        aral_idris_walking_b_80773,
        aral_idris_walking_b_82568,
        aral_idris_walking_b_83631,
        aral_idris_walking_b_87503,
        aral_idris_walking_b_97367,
        aral_amael_walking_b_8987,
        aral_glaive_walking_a_18831,
        aral_glaive_walking_a_27703,
    );
    traces!(
        assert_upgrade_receipt,
        aral_ringo_receipt_25496,
        aral_gwen_receipt_34070,
    );
    traces!(
        assert_trace_group,
        aral_hero016_barrier_7211,
        aral_baptiste_barrier_9664,
    );
    traces!(
        assert_attack_opening,
        aral_lyra_sight_vs_idris_8005,
        aral_lyra_sight_vs_alpha_12037,
        aral_alpha_sight_vs_lance_37475,
        aral_lance_sight_vs_idris_37812,
        aral_alpha_sight_vs_varya_38045,
        aral_alpha_sight_vs_lyra_38533,
        aral_lance_sight_vs_alpha_43129,
        aral_varya_sight_vs_idris_44853,
        aral_varya_sight_vs_alpha_47039,
        aral_lance_sight_vs_lorelai_53639,
        aral_varya_sight_vs_lorelai_70492,
        aral_celeste_sight_vs_ylva_30483,
        aral_amael_sight_vs_ylva_30679,
        aral_ylva_sight_vs_caine_37108,
        aral_ringo_sight_vs_glaive_17435,
        aral_ringo_sight_vs_amael_20614,
        aral_lance_sight_vs_amael_26707,
        aral_ringo_sight_vs_karas_10902,
        aral_ringo_sight_vs_ardan_13955,
        aral_ardan_sight_vs_hero016_23495,
        aral_karas_sight_vs_hero016_33959,
        aral_ardan_sight_vs_ringo_43905,
        aral_hero016_sight_vs_ardan_52104,
        aral_karas_sight_vs_ringo_57746,
        aral_hero016_sight_vs_karas_59983,
        aral_ringo_sight_vs_blackfeather_81146,
        aral_magnus_sight_vs_saw_4670,
        aral_saw_sight_vs_baptiste_7379,
        aral_baptiste_sight_vs_saw_9627,
        aral_baptiste_sight_vs_hero009_15499,
        aral_magnus_sight_vs_hero009_15692,
        aral_vox_sight_vs_saw_22278,
        aral_ylva_sight_vs_caine_25522,
        aral_hero010_sight_vs_caine_53391,
        aral_varya_sight_vs_caine_53427,
        aral_blackfeather_sight_vs_skye_19275,
        aral_ylva_sight_vs_idris_21417,
    );
    traces!(
        assert_reentry,
        aral_lorelai_sight_lance_80828,
        aral_lorelai_sight_blackfeather_40411,
        aral_lorelai_sight_blackfeather_79745,
        aral_yates_sight_ylva_15171,
    );
    traces!(
        assert_triple,
        aral_ringo_three_buys_2492,
        aral_ringo_three_buys_24133,
        aral_hero010_three_buys_34628,
        aral_gwen_three_buys_34070,
    );
    traces!(
        assert_shared_wave,
        aral_alpha_tank_split_39984,
        aral_alpha_tank_split_41330,
        aral_alpha_lead_split_62516,
        aral_alpha_lead_split_63384,
        aral_idris_lead_split_65040,
        aral_idris_lead_split_79404,
        aral_caine_tank_split_37919,
        aral_caine_tank_split_39946,
        aral_ringo_tank_split_43001,
        aral_ardan_tank_split_44669,
        aral_hero016_tank_split_49732,
        aral_hero016_tank_split_56650,
        aral_hero016_ranged_split_79683,
        aral_ringo_tank_split_81560,
        aral_ringo_tank_split_81757,
        aral_ringo_lead_split_82078,
        aral_karas_lead_split_88699,
        aral_karas_lead_split_90396,
        aral_vox_tank_split_5286,
        aral_baptiste_ranged_split_14009,
    );
    traces!(
        assert_attack_opening,
        aral_lance_vs_tank_6818,
        aral_lance_vs_tower_9447,
        aral_lance_vs_ranged_13689,
        aral_lance_vs_tower_14340,
        aral_varya_vs_tower_14629,
        aral_lyra_vs_tower_14684,
        aral_varya_vs_tower_15316,
        aral_lyra_vs_tower_16451,
        aral_lyra_vs_lead_20826,
        aral_lyra_vs_lead_21079,
        aral_lance_vs_lead_21352,
        aral_lance_vs_tank_31042,
        aral_lance_vs_ranged_31542,
        aral_lance_vs_lead_35305,
        aral_alpha_vs_tower_43498,
        aral_alpha_vs_tower_43692,
        aral_lyra_vs_vain_tower_93882,
        aral_lance_vs_vain_tower_94101,
        aral_lyra_vs_vain_tower_94206,
        aral_varya_vs_vain_tower_94294,
        aral_varya_vs_vain_tower_94502,
        rise_solo_baron_vs_melee_37801,
        rise_solo_baron_vs_ranged_39674,
        rise_solo_baron_vs_ranged_40606,
        rise_solo_baron_vs_siege_41044,
        rise_solo_baron_vs_melee_42963,
        aral_ringo_vs_tank_4381,
        aral_lance_vs_tank_4528,
        aral_ringo_vs_tank_4863,
        aral_ringo_vs_lead_4969,
        aral_lance_vs_lead_5024,
        aral_ringo_vs_lead_5054,
        aral_inara_vs_tower_10333,
        aral_ringo_vs_tower_10593,
        aral_lance_vs_tower_10647,
        aral_ringo_vs_tower_10742,
        aral_inara_vs_tower_10846,
        aral_lance_vs_tower_10924,
        aral_lance_vs_ranged_11843,
        aral_lance_vs_lead_15764,
        aral_celeste_vs_tank_6039,
        aral_caine_vs_tank_6282,
        aral_celeste_vs_lead_7346,
        aral_caine_vs_tank_10182,
        aral_celeste_vs_tank_10531,
        aral_celeste_vs_lead_10837,
        aral_caine_vs_lead_10884,
        aral_celeste_vs_tower_12674,
        aral_ylva_vs_tank_13913,
        aral_celeste_vs_ranged_15219,
        aral_caine_vs_ranged_15426,
        aral_celeste_vs_ranged_15459,
        aral_ylva_vs_tank_18539,
        aral_caine_vs_lead_20790,
        aral_celeste_vs_tower_27836,
        aral_ylva_vs_lead_36168,
        aral_ringo_vs_tank_4103,
        aral_ringo_vs_tank_4193,
        aral_ringo_vs_lead_4877,
        aral_ringo_vs_ranged_10331,
        aral_ringo_vs_lead_11756,
        aral_ringo_vs_ranged_13455,
        aral_hero016_vs_tower_51103,
        aral_ringo_vs_tower_51198,
        aral_hero016_vs_tower_51210,
        aral_ringo_vs_tower_51290,
        aral_karas_vs_tower_63783,
        aral_ardan_vs_tower_63873,
        aral_karas_vs_tower_63941,
        aral_ardan_vs_tower_64064,
        aral_saw_vs_tank_3773,
        aral_saw_vs_tank_4318,
        aral_vox_vs_tank_4815,
        aral_vox_vs_lead_5419,
        aral_vox_vs_tower_6374,
        aral_vox_vs_tank_7644,
        aral_vox_vs_lead_11013,
        aral_vox_vs_ranged_11312,
        aral_vox_vs_tower_12439,
        aral_vox_vs_ranged_13906,
        aral_vox_vs_away_crystal_20596,
        aral_vox_vs_away_crystal_20875,
        aral_caine_vs_tank_3449,
        aral_ylva_vs_tank_3672,
        aral_ylva_vs_tank_3858,
        aral_ylva_vs_lead_4578,
        aral_caine_vs_tank_4681,
        aral_ylva_vs_ranged_4783,
        aral_ylva_vs_ranged_5060,
        aral_caine_vs_ranged_5351,
        aral_caine_vs_ranged_5500,
        aral_caine_vs_lead_6132,
        aral_ylva_vs_lead_13023,
        aral_caine_vs_lead_14364,
        aral_varya_vs_tower_14679,
        aral_varya_vs_tower_31837,
        aral_varya_vs_vain_tower_46817,
        aral_ylva_vs_vain_tower_46836,
        aral_ylva_vs_vain_tower_47085,
        aral_ylva_vs_lead_6103,
        aral_ylva_vs_lead_6328,
        aral_blackfeather_vs_tower_9210,
        aral_blackfeather_vs_tower_9274,
        aral_ylva_vs_tank_9668,
        aral_ylva_vs_tank_9919,
        aral_ylva_vs_tower_12262,
        aral_ylva_vs_tower_12392,
        aral_ylva_vs_ranged_13870,
        aral_ylva_vs_ranged_13942,
        aral_skye_vs_tank_15244,
        aral_skye_vs_lead_16262,
        aral_skye_vs_tank_30240,
        aral_blackfeather_vs_vain_tower_39401,
        aral_alpha_release_at_lance_6079,
        aral_lyra_release_at_alpha_8796,
        aral_lyra_release_at_alpha_10363,
        aral_varya_release_at_alpha_10413,
        aral_lance_release_at_alpha_10989,
        aral_varya_release_at_alpha_11454,
        aral_alpha_release_at_lance_12924,
        aral_lance_release_at_alpha_13336,
        aral_idris_release_at_lyra_39173,
        aral_inara_release_at_amael_6636,
        aral_inara_release_at_amael_6803,
        aral_amael_release_at_inara_6821,
        aral_ringo_release_at_amael_6847,
        aral_lance_release_at_amael_6910,
        aral_glaive_release_at_inara_7772,
        aral_glaive_release_at_inara_7928,
        aral_ringo_release_at_glaive_17850,
        aral_amael_release_at_lance_26919,
        aral_lance_release_at_amael_27203,
        aral_ylva_release_at_amael_4957,
        aral_ylva_release_at_amael_5180,
        aral_celeste_release_at_ylva_23003,
        aral_reim_release_at_amael_31692,
        aral_reim_release_at_amael_35585,
        aral_hero016_release_at_ardan_3252,
        aral_ringo_release_at_ardan_3494,
        aral_ardan_release_at_hero016_3667,
        aral_ringo_release_at_ardan_3840,
        aral_ardan_release_at_hero016_6359,
        aral_karas_release_at_hero016_6562,
        aral_karas_release_at_hero016_7131,
        aral_blackfeather_release_at_hero016_9473,
        aral_hero016_release_at_ardan_14570,
        aral_saw_release_at_baptiste_9188,
        aral_saw_release_at_baptiste_9745,
        aral_vox_release_at_hero009_10337,
        aral_baptiste_release_at_hero009_10409,
        aral_vox_release_at_hero009_15334,
        aral_baptiste_release_at_hero009_15586,
        aral_magnus_release_at_hero009_15850,
        aral_magnus_release_at_saw_22084,
        aral_hero010_release_at_caine_10206,
        aral_ylva_release_at_caine_19115,
        aral_varya_release_at_caine_19201,
        aral_varya_release_at_caine_33339,
        aral_ylva_release_at_caine_44793,
        aral_ylva_release_at_skye_8495,
        aral_skye_release_at_blackfeather_18577,
        aral_skye_release_at_gwen_28833,
        aral_gwen_release_at_skye_28902,
        aral_ylva_release_at_skye_39841,
    );
    traces!(
        assert_triple,
        aral_varya_receipt_chain_40342,
        aral_varya_receipt_chain_62548,
        aral_lance_receipt_chain_63395,
        aral_celeste_receipt_chain_43999,
        aral_reim_receipt_chain_40876,
        aral_reim_receipt_chain_41104,
        aral_ringo_receipt_chain_45191,
        aral_ringo_receipt_chain_45844,
        aral_hero016_receipt_chain_62076,
        aral_hero016_receipt_chain_62191,
        aral_karas_receipt_chain_51887,
        aral_karas_receipt_chain_52488,
        aral_varya_receipt_chain_36044,
    );
    traces!(
        assert_three_pulses,
        aral_lyra_three_pulses_14072,
        aral_lyra_three_pulses_24855,
        aral_varya_three_pulses_12552,
        aral_varya_three_pulses_22223,
        aral_alpha_three_pulses_6393,
        aral_lorelai_three_pulses_36035,
        rise_solo_varya_three_pulses_10501,
        rise_solo_inara_three_pulses_11294,
        rise_solo_baron_three_pulses_11515,
        rise_solo_skye_three_pulses_12333,
        rise_solo_tony_three_pulses_14318,
        rise_solo_inara_three_pulses_26092,
        rise_solo_varya_three_pulses_25483,
        rise_solo_skye_three_pulses_27274,
        rise_solo_baron_three_pulses_39359,
        rise_solo_varya_three_pulses_38274,
        aral_glaive_three_pulses_15632,
        aral_glaive_three_pulses_29387,
        aral_inara_three_pulses_8244,
        aral_amael_three_pulses_21936,
        aral_ringo_three_pulses_5639,
        aral_inara_three_pulses_6486,
        aral_amael_three_pulses_26802,
        aral_reim_three_pulses_10111,
        aral_ylva_three_pulses_23755,
        aral_caine_three_pulses_7504,
        aral_ylva_three_pulses_18093,
        aral_reim_three_pulses_19921,
        aral_celeste_three_pulses_43050,
        aral_karas_three_pulses_21268,
        aral_karas_three_pulses_50042,
        aral_ringo_three_pulses_10783,
        aral_ringo_three_pulses_15958,
        aral_hero016_three_pulses_5589,
        aral_lorelai_three_pulses_10787,
        aral_lorelai_three_pulses_18784,
        aral_vox_three_pulses_6310,
        aral_vox_three_pulses_21538,
        aral_saw_three_pulses_5310,
        aral_baptiste_three_pulses_6320,
        aral_hero009_three_pulses_9309,
        aral_saw_three_pulses_21268,
        aral_hero010_three_pulses_22472,
        aral_ylva_three_pulses_17607,
        aral_varya_three_pulses_18253,
        aral_varya_three_pulses_30148,
        aral_hero010_three_pulses_3977,
        aral_yates_three_pulses_19645,
        aral_gwen_three_pulses_20012,
        aral_gwen_three_pulses_29551,
        aral_skye_three_pulses_14284,
        aral_skye_three_pulses_27106,
        aral_ylva_three_pulses_16640,
        aral_ylva_three_pulses_22071,
    );
    traces!(
        assert_walking_cast,
        aral_celeste_moving_a_6707,
        aral_celeste_moving_b_6835,
        aral_celeste_moving_a_7633,
        aral_celeste_moving_a_8207,
        aral_celeste_moving_a_8703,
        aral_celeste_moving_a_9112,
        aral_celeste_moving_a_9580,
        aral_celeste_moving_b_10092,
        aral_celeste_moving_a_10446,
        aral_celeste_moving_a_11535,
        aral_celeste_moving_a_12306,
        aral_celeste_moving_b_12898,
        aral_celeste_moving_a_13168,
        aral_celeste_moving_a_13697,
        aral_celeste_moving_a_14537,
        aral_celeste_moving_a_16309,
        aral_celeste_moving_a_16841,
        aral_celeste_moving_a_18168,
        aral_celeste_moving_b_18593,
        aral_celeste_moving_a_18789,
        aral_celeste_moving_a_19581,
        aral_celeste_moving_a_21550,
        aral_celeste_moving_a_22099,
        aral_celeste_moving_a_25668,
        aral_celeste_moving_a_26188,
        aral_celeste_moving_a_26930,
        aral_celeste_moving_a_28530,
        aral_celeste_moving_a_29218,
        aral_celeste_moving_a_32029,
        aral_celeste_moving_a_32811,
        aral_celeste_moving_a_34350,
        aral_celeste_moving_a_34710,
        aral_celeste_moving_a_35207,
        aral_celeste_moving_a_36710,
        aral_celeste_moving_a_37150,
        aral_celeste_moving_a_38709,
        aral_celeste_moving_a_39168,
        aral_celeste_moving_a_40598,
        aral_celeste_moving_a_41829,
        aral_celeste_moving_a_42364,
        aral_karas_moving_a_7526,
        aral_karas_moving_a_10183,
        aral_karas_moving_a_19035,
        aral_karas_moving_a_23140,
        aral_karas_moving_a_26149,
        aral_karas_moving_a_34300,
        aral_karas_moving_a_40301,
        aral_karas_moving_a_45334,
        aral_karas_moving_a_61108,
        aral_karas_moving_a_63147,
        aral_karas_moving_a_74483,
        aral_karas_moving_a_78146,
        aral_karas_moving_a_93261,
        aral_karas_moving_a_97012,
        aral_karas_moving_a_98501,
    );
    traces!(
        assert_walking_cast,
        aral_celeste_walking_a_5889,
        aral_reim_walking_a_8313,
        aral_reim_walking_a_8895,
        aral_amael_walking_b_9852,
        aral_reim_walking_a_28394,
        aral_reim_walking_a_29033,
        aral_amael_walking_b_29819,
        aral_amael_walking_b_31848,
        aral_reim_walking_a_34315,
        aral_reim_walking_a_34687,
        aral_reim_walking_a_43252,
        aral_reim_walking_a_44084,
        aral_karas_walking_b_78467,
        aral_karas_walking_b_93619,
        aral_karas_walking_b_97156,
        aral_magnus_walking_a_5064,
        aral_baptiste_walking_a_8599,
        aral_magnus_walking_a_11721,
        aral_magnus_walking_a_14200,
        aral_baptiste_walking_a_17278,
        aral_hero010_walking_b_5699,
        aral_hero010_walking_b_9542,
        aral_hero010_walking_b_24434,
        aral_hero010_walking_b_30938,
    );
}

mod solo_contacts {
    use super::*;

    traces!(
        assert_contact,
        rise_skye_outer_16393,
        rise_skye_outer_16690,
        rise_skye_outer_16999,
        rise_varya_outer_19254,
        rise_varya_outer_19727,
        rise_varya_outer_20375,
        rise_inara_outer_26170,
        rise_skye_outer_27394,
        rise_skye_outer_27732,
        rise_skye_outer_27937,
        rise_skye_outer_28250,
        rise_alpha_outer_28416,
        rise_skye_outer_28542,
        rise_skye_outer_28871,
        rise_varya_outer_29205,
        rise_varya_outer_29757,
        rise_varya_outer_31109,
    );

    fn assert_contact(id: &str) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let source = u32::from(wire_id(replay.subject));
        let target = u32::from(wire_id(replay.target));
        let received = replay.packets_since(start);
        if fixture.pre_state.world_template.is_some() {
            let first = fixture.expected_sequence[0].opcode;
            let at = received
                .iter()
                .position(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == first)
                .unwrap_or_else(|| panic!("{id}: {received:?}"));
            let count = 3 + usize::from(first == Opcode::StopActor);
            for (expected, actual) in fixture
                .expected_sequence
                .iter()
                .zip(&received[at..at + count])
            {
                assert!(
                    expected.accepts(*actual),
                    "{id}: {:?}",
                    &received[at..at + count]
                );
            }
        }
        let packets: Vec<_> = received
            .into_iter()
            .filter(|p| match (p.actor, p.detail) {
                (ActorRoleOnWire::Subject, _)
                    if p.opcode == Opcode::StopActor
                        && fixture.pre_state.world_template.is_some() =>
                {
                    true
                }
                (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                    assert_eq!(victim, target);
                    true
                }
                (
                    ActorRoleOnWire::Subject,
                    PacketDetail::Buff {
                        definition: Some(61 | 66 | 605),
                    },
                ) => {
                    assert_eq!(p.buff_source, Some(source));
                    assert!(p.instance.unwrap() > 0);
                    true
                }
                (
                    ActorRoleOnWire::Target,
                    PacketDetail::Buff {
                        definition: Some(826),
                    },
                ) => {
                    assert_eq!(p.buff_source, Some(target));
                    true
                }
                (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                    assert_eq!(p.impact_source, Some(source));
                    true
                }
                _ => false,
            })
            .collect();
        check(&fixture, &packets).unwrap();
        assert_eq!(
            packets.len(),
            fixture.expected_sequence.len(),
            "{id}: {packets:?}"
        );
    }

    traces!(
        assert_contact,
        rise_solo_varya_contact_baron_23108,
        rise_solo_inara_contact_idris_8671,
        rise_solo_inara_contact_idris_9641,
        rise_solo_inara_contact_idris_27438,
        rise_solo_inara_contact_idris_29412,
    );
}

mod capture_chains {
    use super::*;

    traces!(
        assert_contact,
        aral_ylva_release_at_amael_5180_impact,
        aral_lance_alternate_alpha_10306_impact,
        aral_amael_alternate_inara_6580_impact,
        aral_ringo_reveal_karas_6261_impact,
        aral_vox_alternate_hero009_10260_impact,
        aral_ylva_opens_skye_8376_impact,
        aral_lance_vs_ranged_13689_impact,
        aral_lance_vs_lead_21352_impact,
        aral_lance_vs_tank_31042_impact,
        aral_lance_vs_ranged_31542_impact,
        aral_lance_vs_lead_35305_impact,
        aral_lance_swing_lead_22383_impact,
        aral_lance_lane_ranged_95344_impact,
        aral_lance_engage_lead_21745_impact,
        aral_lance_engage_lead_22087_impact,
        aral_lance_opens_hero016_5548_impact,
        aral_lance_alternate_hero016_5701_impact,
        aral_ringo_vs_tank_4381_impact,
        aral_lance_vs_lead_5024_impact,
        aral_lance_vs_lead_15764_impact,
        aral_ringo_reveal_lead_8369_impact,
        aral_lance_swing_hero016_5936_impact,
        aral_amael_swing_lead_23366_impact,
        aral_amael_swing_lead_23447_impact,
        aral_inara_reveal_ranged_5382_impact,
        aral_inara_reveal_tank_8048_impact,
        aral_inara_reveal_lead_8515_impact,
        aral_ringo_reveal_tank_11268_impact,
        aral_inara_lane_tank_8178_impact,
        aral_inara_lane_lead_11653_impact,
        aral_ylva_reveal_tank_5563_impact,
        aral_ringo_vs_tank_4103_impact,
        aral_ringo_vs_tank_4193_impact,
        aral_ringo_vs_lead_11756_impact,
        aral_hero016_swing_tank_20698_impact,
        aral_hero016_reveal_tank_4244_impact,
        aral_hero016_reveal_tank_4320_impact,
        aral_hero016_reveal_lead_4848_impact,
        aral_hero016_reveal_ranged_5484_impact,
        aral_karas_reveal_ranged_6209_impact,
        aral_hero016_lane_tank_4409_impact,
        aral_ringo_lane_tank_20545_impact,
        aral_hero016_lane_ranged_26471_impact,
        aral_ringo_lane_tank_31297_impact,
        aral_ringo_lane_ranged_32522_impact,
        aral_ringo_lane_tank_39456_impact,
        aral_8454_ringo_strike_ranged_21297_impact,
        aral_8454_ardan_strike_ranged_30855_impact,
        aral_magnus_reveal_tank_10802_impact,
        aral_magnus_reveal_tank_10945_impact,
        aral_magnus_lane_ranged_13892_impact,
        aral_magnus_lane_lead_16483_impact,
        aral_magnus_lane_ranged_16669_impact,
        aral_ylva_vs_tank_3672_impact,
        aral_ylva_vs_ranged_4783_impact,
        aral_ylva_vs_ranged_5060_impact,
        aral_ylva_reveal_tank_11551_impact,
        aral_ylva_reveal_lead_22518_impact,
        aral_ylva_reveal_tank_35084_impact,
        aral_hero010_lane_lead_22765_impact,
        aral_hero010_lane_lead_27438_impact,
        aral_hero010_lane_ranged_46112_impact,
        aral_ylva_engage_lead_12652_impact,
        aral_2bec_ylva_engage_tank_40728_impact,
        aral_ylva_vs_lead_6328_impact,
        aral_ylva_vs_tank_9919_impact,
        aral_ylva_vs_ranged_13942_impact,
        aral_ylva_reveal_lead_20712_impact,
        aral_ylva_swing_ranged_25739_impact,
        aral_blackfeather_lane_lead_19661_impact,
        aral_blackfeather_lane_tank_20372_impact,
        aral_blackfeather_lane_ranged_21089_impact,
        aral_inara_alternate_glaive_12400_duel,
        aral_hero016_opens_ardan_3453_duel,
        aral_karas_opens_hero016_6323_duel,
        aral_ardan_alternate_hero016_10262_duel,
        aral_magnus_opens_hero009_10547_duel,
        aral_hero010_opens_caine_9994_duel,
        aral_hero016_opens_karas_6540_duel,
        aral_karas_reveal_hero016_7271_duel,
        aral_karas_alternate_ringo_8148_duel,
        aral_karas_reveal_ringo_10764_duel,
        aral_karas_reveal_ringo_10855_duel,
        aral_karas_reveal_ringo_10936_duel,
        aral_8454_ardan_engage_ringo_14333_duel,
        aral_ardan_pressure_ringo_14614_duel,
        aral_8454_ardan_engage_ringo_22715_duel,
        aral_8454_ardan_strike_ringo_22963_duel,
        aral_ardan_sight_vs_hero016_23495_duel,
        aral_ardan_alternate_hero016_34338_duel,
        aral_ardan_engage_hero016_34461_duel,
        aral_8454_ardan_engage_hero016_34591_duel,
        aral_hero016_alternate_ardan_41896_duel,
        aral_ardan_sight_vs_ringo_43905_duel,
        aral_8454_hero016_engage_ardan_44012_duel,
        aral_ardan_engage_hero016_44287_duel,
        aral_8454_hero016_strike_ardan_45486_duel,
        aral_8454_hero016_engage_ardan_45534_duel,
        aral_hero016_pressure_ardan_45624_duel,
        aral_8454_hero016_engage_ardan_55704_duel,
        aral_8454_hero016_engage_ardan_55835_duel,
        aral_magnus_alternate_hero009_10450_duel,
        aral_magnus_sight_vs_hero009_15692_duel,
        aral_hero010_release_at_caine_10206_duel,
        aral_hero010_pressure_caine_13891_duel,
        aral_hero010_alternate_caine_27028_duel,
        aral_hero010_pressure_caine_27235_duel,
        aral_lance_opens_idris_7186_duel,
        aral_lance_alternate_alpha_13046_duel,
        aral_lance_alternate_alpha_37488_duel,
        aral_lance_sight_vs_alpha_43129_duel,
        aral_lance_release_at_alpha_10989_duel,
        aral_lance_reveal_alpha_11928_duel,
        aral_lance_swing_alpha_58643_duel,
        aral_lance_reveal_idris_9653_duel,
        aral_lance_reveal_alpha_11575_duel,
        aral_lance_reveal_alpha_24397_duel,
        aral_lance_engage_alpha_54259_duel,
        aral_lance_pressure_alpha_28711_duel,
        aral_lance_pressure_alpha_46983_duel,
        aral_lance_pressure_alpha_47519_duel,
        aral_lance_pressure_alpha_60941_duel,
        aral_lance_engage_alpha_25099_duel,
        aral_ff8a_lance_strike_alpha_12758_duel,
        aral_ff8a_lance_strike_alpha_25450_duel,
        aral_ff8a_lance_strike_alpha_28988_duel,
        aral_ff8a_lance_strike_alpha_29441_duel,
        aral_ff8a_lance_strike_alpha_29860_duel,
        aral_ff8a_lance_strike_alpha_57084_duel,
        aral_ff8a_lance_strike_alpha_57547_duel,
        aral_ff8a_lance_strike_alpha_59484_duel,
        aral_lance_opens_glaive_12384_duel,
        aral_lance_alternate_glaive_6161_duel,
        aral_amael_alternate_ringo_20787_duel,
        aral_amael_release_at_inara_6821_duel,
        aral_amael_reveal_inara_6962_duel,
        aral_amael_reveal_ringo_20650_duel,
        aral_amael_pressure_ringo_22115_duel,
        aral_amael_pressure_ringo_22505_duel,
        aral_amael_pressure_ringo_22300_duel,
        aral_amael_pressure_ringo_21978_duel,
        aral_amael_opens_ylva_6639_duel,
        aral_ylva_opens_caine_13686_duel,
        aral_ylva_opens_celeste_22999_duel,
        aral_ylva_alternate_caine_13475_duel,
        aral_amael_sight_vs_ylva_30679_duel,
        aral_ylva_reveal_caine_13652_duel,
        aral_ylva_reveal_amael_31030_duel,
        aral_ringo_alternate_blackfeather_9042_duel,
        aral_ringo_engage_blackfeather_8643_duel,
        aral_8454_ringo_engage_blackfeather_8815_duel,
        aral_8454_ringo_strike_blackfeather_9307_duel,
        aral_vox_release_at_hero009_10337_duel,
        aral_ylva_opens_caine_16986_duel,
        aral_ylva_alternate_caine_17250_duel,
        aral_ylva_alternate_yates_21618_duel,
        aral_ylva_sight_vs_caine_25522_duel,
        aral_ylva_release_at_caine_19115_duel,
        aral_ylva_swing_yates_49957_duel,
        aral_ylva_reveal_yates_21843_duel,
        aral_ylva_reveal_caine_26068_duel,
        aral_ylva_reveal_yates_49387_duel,
        aral_ylva_engage_caine_26180_duel,
        aral_ylva_engage_yates_49486_duel,
        aral_2bec_ylva_engage_caine_26294_duel,
        aral_2bec_ylva_strike_caine_26392_duel,
    );

    fn assert_contact(id: &str) {
        let fixture = load(id);
        let (mut replay, start) = run_action(&fixture);
        let source = u32::from(wire_id(replay.subject));
        let target = u32::from(wire_id(replay.target));
        let packets: Vec<_> = replay
            .packets_since(start)
            .into_iter()
            .filter(|p| match (p.actor, p.detail) {
                (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                    assert_eq!(victim, target);
                    true
                }
                (ActorRoleOnWire::Subject, PacketDetail::Coordinates { .. }) => true,
                (
                    ActorRoleOnWire::Subject,
                    PacketDetail::Buff {
                        definition: Some(61 | 66),
                    },
                ) => {
                    assert_eq!(p.buff_source, Some(source));
                    assert!(p.instance.unwrap() > 0);
                    true
                }
                // As in actor_role(), separate outgoing hits and vamp from
                // return fire by the other lane units in this wave.
                (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                    p.impact_source == Some(source)
                }
                (ActorRoleOnWire::Subject, PacketDetail::HealthImpact { amount, .. })
                    if amount > 0. || p.impact_source == Some(u32::MAX) =>
                {
                    assert_eq!(p.impact_source, Some(u32::MAX));
                    true
                }
                _ => false,
            })
            .collect();
        check(&fixture, &packets).unwrap();
        assert_eq!(
            packets.len(),
            fixture.expected_sequence.len(),
            "{id}: {packets:?}"
        );
    }

    #[tokio::test]
    async fn aral_amael_tank_vamp_24029() {
        let id = "aral_amael_tank_vamp_24029";
        let fixture = load(id);
        assert_eq!(fixture.expected_sequence.len(), 5);
        let sight = &fixture.expected_sequence[2];
        assert_eq!(
            (sight.capture_instance, sight.duration_bits),
            (Some(8076), Some(0x4066))
        );
        assert_contact(id);
    }

    fn assert_sweep(id: &str) {
        let f = load(id);
        assert_stun_interrupts(id, f.expected_sequence.len() - 2);
    }

    fn assert_wounded(id: &str) {
        let f = load(id);
        let (mut replay, start) = run_action(&f);
        let source = u32::from(wire_id(replay.subject));
        let p: Vec<_> = replay
            .packets_since(start)
            .into_iter()
            .filter(|p| {
                p.actor == ActorRoleOnWire::Subject
                    && match p.detail {
                        PacketDetail::Buff {
                            definition: Some(HEALING_FLASK_BUFF),
                        } => {
                            assert_eq!(p.buff_source, Some(source));
                            true
                        }
                        PacketDetail::Resource { resource, .. } => {
                            resource == ActorResource::Barrier.raw()
                        }
                        PacketDetail::HealthImpact { .. } => p.impact_source == Some(source),
                        _ => p.opcode == Opcode::ItemActivated,
                    }
            })
            .collect();
        check(&f, &p).unwrap();
        assert_eq!(p.len(), 4);
    }
    traces!(
        assert_trace_group,
        aral_varya_sprint_28862,
        aral_lyra_sprint_49916,
        aral_idris_sprint_81593,
        aral_lyra_sprint_100628,
        aral_ylva_sprint_34742,
        aral_hero010_sprint_45044,
        aral_reim_sprint_35788,
        aral_caine_sprint_43961,
        aral_reim_sprint_44105,
        aral_hero016_sprint_7321,
        aral_karas_sprint_9663,
        aral_ringo_sprint_14939,
        aral_ringo_sprint_22616,
        aral_ringo_sprint_37718,
        aral_ringo_sprint_49207,
        aral_ringo_sprint_57706,
        aral_karas_sprint_60166,
        aral_ringo_sprint_65367,
        aral_ardan_sprint_72356,
        aral_inara_sprint_29313,
    );
    traces!(
        assert_contact,
        aral_vox_strike_tank_12886,
        aral_vox_strike_tank_12993,
        aral_blackfeather_strike_tank_20586,
        aral_blackfeather_strike_lead_20918,
        aral_blackfeather_strike_lead_17383,
        rise_solo_inara_strike_ranged_18079,
        aral_lance_strike_lead_43516,
        aral_hero010_strike_lead_4293,
        aral_ylva_strike_tank_11680,
        aral_ylva_strike_ranged_22271,
        aral_hero010_strike_lead_22624,
        aral_ylva_strike_tank_40590,
        aral_hero010_strike_lead_45752,
        aral_ylva_strike_lead_50276,
        aral_ylva_strike_tank_10007,
        aral_ylva_strike_lead_13783,
        aral_ylva_strike_ranged_14034,
        aral_ylva_strike_tank_17661,
        aral_ylva_strike_lead_20565,
        aral_magnus_strike_tank_16071,
        aral_amael_strike_tank_10655,
        aral_amael_strike_tank_26423,
        aral_ringo_strike_lead_5185,
        aral_hero016_strike_tank_19068,
        aral_hero016_strike_lead_59291,
        aral_inara_strike_tank_7645,
        aral_inara_strike_lead_8318,
        aral_ringo_strike_tank_11158,
        aral_lance_strike_lead_11280,
        aral_inara_strike_ranged_11852,
        aral_glaive_strike_ranged_12899,
        aral_glaive_strike_tank_13579,
        aral_glaive_strike_lead_14104,
        aral_amael_strike_lead_23535,
        aral_amael_strike_tank_24187,
        aral_amael_strike_ranged_25519,
    );
    traces!(
        assert_reentry,
        aral_lorelai_resight_blackfeather_41881,
        aral_lorelai_resight_blackfeather_50413,
    );
    traces!(
        assert_attack_opening,
        aral_varya_swing_alpha_24475,
        aral_lance_swing_alpha_58643,
        aral_lyra_swing_idris_74409,
        aral_alpha_swing_lance_75677,
        aral_varya_swing_alpha_76905,
        aral_lyra_swing_idris_87685,
        aral_ylva_swing_caine_25764,
        aral_varya_swing_yates_49635,
        aral_ylva_swing_yates_49957,
        aral_skye_swing_ylva_8778,
        aral_skye_swing_blackfeather_23564,
        aral_skye_swing_gwen_28911,
        aral_skye_swing_gwen_29813,
        aral_ylva_swing_skye_39643,
        aral_ylva_swing_skye_40206,
        aral_saw_swing_vox_9077,
        aral_saw_swing_baptiste_9273,
        aral_vox_swing_hero009_10543,
        aral_vox_swing_hero009_15864,
        aral_saw_swing_baptiste_21810,
        aral_saw_swing_baptiste_22268,
        aral_ylva_swing_caine_13828,
        aral_ylva_swing_amael_31111,
        aral_ylva_swing_celeste_42292,
        aral_celeste_swing_ylva_42436,
        aral_reim_swing_caine_43712,
        aral_hero016_swing_ardan_14118,
        aral_ringo_swing_ardan_52853,
        aral_ardan_swing_hero016_61642,
        aral_ardan_swing_ringo_66249,
        aral_ringo_swing_ardan_74628,
        aral_ringo_swing_karas_78401,
        aral_lance_swing_hero016_5936,
        aral_lance_swing_glaive_18374,
        aral_ringo_swing_amael_20949,
        aral_amael_swing_ringo_21275,
        aral_amael_swing_ringo_21806,
        aral_ringo_swing_amael_22593,
        rise_solo_idris_swing_inara_9724,
        rise_solo_baron_swing_varya_10620,
        rise_solo_varya_swing_baron_10628,
        rise_solo_baron_swing_varya_23951,
        rise_solo_inara_swing_idris_28534,
        rise_solo_inara_swing_idris_28878,
        aral_lyra_swing_tank_22168,
        aral_lance_swing_lead_22383,
        aral_alpha_swing_lead_83009,
        aral_varya_swing_lead_95352,
        aral_varya_swing_tank_15653,
        aral_varya_swing_lead_16669,
        aral_caine_swing_tank_23649,
        aral_ylva_swing_tank_42085,
        aral_gwen_swing_ranged_11594,
        aral_ylva_swing_ranged_25739,
        aral_idris_swing_ranged_32501,
        aral_ylva_swing_ranged_37577,
        aral_saw_swing_tank_6065,
        aral_vox_swing_tank_16025,
        aral_vox_swing_ranged_19823,
        aral_vox_swing_lead_20072,
        aral_caine_swing_tank_28942,
        aral_caine_swing_tank_42829,
        aral_reim_swing_tank_44594,
        aral_reim_swing_lead_45029,
        aral_ardan_swing_ranged_17667,
        aral_hero016_swing_tank_20698,
        aral_hero016_swing_tank_74699,
        aral_ardan_swing_tank_89831,
        aral_inara_swing_tank_11449,
        aral_ringo_swing_lead_11645,
        aral_amael_swing_lead_23366,
        aral_amael_swing_lead_23447,
        rise_solo_baron_swing_melee_41983,
        aral_varya_swing_tower_14961,
        aral_lance_swing_tower_33305,
        aral_lance_swing_tower_33958,
        aral_varya_swing_tower_72358,
        aral_hero010_swing_tower_18191,
        aral_hero010_swing_turret_46729,
        aral_hero010_swing_turret_47599,
        aral_ylva_swing_turret_47620,
        aral_blackfeather_swing_tower_17555,
        aral_gwen_swing_tower_21839,
        aral_ylva_swing_tower_22002,
        aral_blackfeather_swing_turret_41066,
        aral_vox_swing_tower_7032,
        aral_magnus_swing_turret_17292,
        aral_magnus_swing_crystal_20679,
        aral_baptiste_swing_crystal_21345,
        aral_caine_swing_tower_11460,
        aral_celeste_swing_tower_12551,
        aral_celeste_swing_tower_27641,
        aral_karas_swing_tower_64309,
        aral_hero016_swing_tower_78120,
        aral_hero016_swing_tower_78322,
        aral_ringo_swing_tower_79994,
        aral_lance_swing_tower_10507,
        aral_inara_swing_tower_11187,
        aral_lance_swing_tower_13627,
        aral_ringo_swing_tower_14299,
    );
    fn assert_six_pulses(id: &str) {
        check_income(&load(id), 6);
    }

    fn assert_five_pulses(id: &str) {
        check_income(&load(id), 5);
    }
    traces!(
        assert_five_pulses,
        aral_lorelai_five_pulses_46150,
        aral_alpha_five_pulses_48913,
        aral_lorelai_five_pulses_66348,
        aral_varya_five_pulses_73010,
        aral_alpha_five_pulses_85104,
        aral_varya_five_pulses_92321,
        aral_varya_five_pulses_93386,
        aral_caine_five_pulses_6594,
        aral_ylva_five_pulses_14041,
        aral_caine_five_pulses_16685,
        aral_yates_five_pulses_19806,
        aral_caine_five_pulses_25042,
        aral_caine_five_pulses_33228,
        aral_caine_five_pulses_41042,
        aral_saw_five_pulses_5081,
        aral_hero009_five_pulses_15170,
        aral_caine_five_pulses_8691,
        aral_caine_five_pulses_19033,
        aral_reim_five_pulses_19539,
        aral_caine_five_pulses_30390,
        aral_caine_five_pulses_37321,
        aral_ylva_five_pulses_40295,
        aral_caine_five_pulses_43319,
        aral_hero016_five_pulses_7547,
        aral_ringo_five_pulses_22366,
        aral_ardan_five_pulses_38549,
        aral_lorelai_five_pulses_40358,
        aral_ardan_five_pulses_42071,
        aral_ardan_five_pulses_63503,
        aral_lorelai_five_pulses_68366,
        aral_inara_five_pulses_6078,
        aral_inara_five_pulses_12369,
        aral_inara_five_pulses_21724,
        aral_amael_five_pulses_26662,
        rise_solo_skye_five_pulses_21919,
        rise_solo_skye_five_pulses_28165,
        rise_solo_varya_five_pulses_39942,
    );
    traces!(
        assert_upgrade_receipt,
        aral_varya_checkout_459_3588,
        aral_alpha_checkout_500_3866,
        aral_lorelai_checkout_461_3950,
        aral_lyra_checkout_473_4972,
        aral_lyra_checkout_509_44224,
        aral_ylva_checkout_462_1458,
        aral_caine_checkout_461_1605,
        aral_hero010_checkout_472_2115,
        aral_yates_checkout_458_2201,
        aral_yates_checkout_473_2234,
        aral_idris_checkout_460_2986,
        aral_ylva_checkout_458_3426,
        aral_ylva_checkout_469_3804,
        aral_blackfeather_checkout_459_4142,
        aral_gwen_checkout_462_4250,
        aral_saw_checkout_500_2146,
        aral_magnus_checkout_512_3127,
        aral_vox_checkout_499_3292,
        aral_saw_checkout_458_20720,
        aral_ylva_checkout_500_2392,
        aral_reim_checkout_459_2421,
        aral_amael_checkout_518_2431,
        aral_caine_checkout_505_2761,
        aral_ardan_checkout_458_1542,
        aral_ardan_checkout_501_1737,
        aral_lorelai_checkout_461_1796,
        aral_ringo_checkout_459_1875,
        aral_karas_checkout_463_3855,
        aral_ringo_checkout_517_2715,
        aral_inara_checkout_459_3885,
        aral_glaive_checkout_500_4056,
        aral_glaive_checkout_508_22542,
    );
    traces!(
        assert_sweep,
        aral_skye_stops_blackfeather_19046,
        aral_lorelai_stops_karas_23923,
    );
    traces!(
        assert_wounded,
        aral_ardan_barrier_14458,
        aral_ardan_barrier_94518,
        aral_karas_barrier_97286,
    );
    traces!(
        assert_trace_group,
        aral_ringo_boots_74448,
        aral_karas_boots_76954,
        aral_ringo_boots_92991,
        aral_karas_boots_97696,
    );
    traces!(
        assert_sweep,
        aral_lance_stops_alpha_24262,
        aral_lance_stops_alpha_42597,
        aral_lance_stops_alpha_46903,
        aral_lance_stops_alpha_76202,
        aral_lance_stops_alpha_78188,
        aral_lance_stops_alpha_84555,
    );
    traces!(
        assert_contact,
        aral_lance_hit_lead_31794,
        aral_lance_hit_lead_34893,
        aral_ringo_hit_lead_8485,
        aral_ringo_hit_lead_8609,
        aral_glaive_hit_lead_13992,
        aral_lance_hit_lead_17234,
        aral_amael_hit_lead_23628,
        aral_amael_hit_ranged_24695,
        aral_amael_hit_ranged_24793,
        aral_ringo_hit_tank_4310,
        aral_ringo_hit_lead_5009,
        aral_ringo_hit_lead_11660,
        aral_ringo_hit_lead_11895,
        aral_ylva_hit_tank_4352,
        aral_ylva_hit_ranged_4914,
        aral_ylva_hit_tank_7066,
        aral_ylva_hit_lead_12881,
        aral_hero010_hit_lead_17107,
        aral_hero010_hit_lead_17320,
        aral_hero010_hit_tank_20482,
        aral_hero010_hit_ranged_22179,
        aral_hero010_hit_ranged_22330,
        aral_ylva_hit_ranged_22354,
        aral_hero010_hit_lead_22508,
        aral_ylva_hit_lead_22647,
        aral_ylva_hit_lead_22759,
        aral_ylva_hit_lead_6453,
        aral_ylva_hit_tank_10082,
        aral_ylva_hit_tank_17816,
        aral_ylva_hit_tank_20251,
        aral_ylva_hit_lead_20897,
        aral_ylva_hit_ranged_21044,
        aral_ylva_hit_lead_25426,
    );
    traces!(
        assert_reentry,
        aral_lorelai_redetect_blackfeather_32213,
        aral_lorelai_redetect_blackfeather_40538,
        aral_lorelai_redetect_blackfeather_51764,
        aral_lorelai_redetect_ardan_75020,
        aral_yates_redetect_hero010_36647,
    );
    traces!(
        assert_attack_opening,
        rise_solo_inara_reveal_idris_8783,
        rise_solo_inara_reveal_idris_8915,
        rise_solo_varya_reveal_baron_9399,
        rise_solo_inara_reveal_idris_9478,
        rise_solo_idris_reveal_inara_9600,
        rise_solo_baron_reveal_varya_9714,
        rise_solo_inara_reveal_idris_9749,
        rise_solo_baron_reveal_varya_9910,
        rise_solo_baron_reveal_varya_22481,
        rise_solo_baron_reveal_varya_23452,
        rise_solo_varya_reveal_baron_23688,
        rise_solo_varya_reveal_baron_24287,
        rise_solo_baron_reveal_varya_24329,
        rise_solo_baron_reveal_varya_24781,
        rise_solo_varya_reveal_baron_24892,
        rise_solo_inara_reveal_idris_28013,
        rise_solo_inara_reveal_idris_29084,
        aral_lance_reveal_idris_9653,
        aral_alpha_reveal_lance_9757,
        aral_varya_reveal_alpha_9895,
        aral_lyra_reveal_alpha_11024,
        aral_alpha_reveal_lyra_11463,
        aral_lance_reveal_alpha_11575,
        aral_alpha_reveal_lance_13114,
        aral_varya_reveal_alpha_13290,
        aral_lance_reveal_alpha_24397,
        aral_lyra_reveal_idris_26695,
        aral_lance_reveal_idris_26892,
        aral_varya_reveal_idris_27950,
        aral_lyra_reveal_idris_28003,
        aral_alpha_reveal_varya_28874,
        aral_lyra_reveal_alpha_30026,
        aral_alpha_reveal_varya_36244,
        aral_alpha_reveal_lyra_54186,
        aral_reim_reveal_celeste_3795,
        aral_ylva_reveal_caine_13652,
        aral_ylva_reveal_celeste_23098,
        aral_celeste_reveal_ylva_23178,
        aral_ylva_reveal_amael_31030,
        aral_reim_reveal_caine_43791,
        aral_inara_reveal_hero016_5664,
        aral_ringo_reveal_hero016_5835,
        aral_amael_reveal_inara_6962,
        aral_inara_reveal_amael_7006,
        aral_ringo_reveal_glaive_15187,
        aral_lance_reveal_glaive_18086,
        aral_amael_reveal_ringo_20650,
        aral_amael_reveal_ringo_21079,
        aral_amael_reveal_lance_27149,
        aral_lance_reveal_amael_27682,
        aral_lance_reveal_glaive_28811,
        aral_ringo_reveal_ardan_3593,
        aral_ringo_reveal_karas_6261,
        aral_ringo_reveal_karas_6722,
        aral_karas_reveal_hero016_7271,
        aral_ringo_reveal_blackfeather_8001,
        aral_ringo_reveal_blackfeather_8476,
        aral_karas_reveal_ringo_10764,
        aral_karas_reveal_ringo_10936,
        aral_ringo_reveal_ardan_11500,
        aral_ardan_reveal_ringo_14101,
        aral_hero016_reveal_ardan_14485,
        aral_hero016_reveal_ardan_14880,
        aral_ardan_reveal_hero016_25299,
        aral_ardan_reveal_hero016_25650,
        aral_karas_reveal_hero016_34478,
        aral_ardan_reveal_ringo_66690,
        aral_hero016_reveal_blackfeather_81150,
        aral_karas_reveal_lorelai_89393,
        aral_saw_reveal_magnus_4600,
        aral_saw_reveal_magnus_4695,
        aral_vox_reveal_saw_9346,
        aral_saw_reveal_vox_9569,
        aral_baptiste_reveal_saw_9724,
        aral_vox_reveal_hero009_10454,
        aral_baptiste_reveal_hero009_10498,
        aral_vox_reveal_hero009_15558,
        aral_saw_reveal_baptiste_21461,
        aral_saw_reveal_baptiste_21915,
        aral_magnus_reveal_saw_22548,
        aral_hero010_reveal_caine_10380,
        aral_ylva_reveal_yates_21843,
        aral_ylva_reveal_caine_26068,
        aral_varya_reveal_caine_33761,
        aral_varya_reveal_caine_33936,
        aral_ylva_reveal_yates_49387,
        aral_skye_reveal_gwen_29943,
        aral_ylva_reveal_skye_40062,
        aral_varya_reveal_tank_6630,
        aral_varya_reveal_tank_7089,
        aral_varya_reveal_lead_8083,
        aral_alpha_reveal_tank_8826,
        aral_alpha_reveal_lead_9181,
        aral_alpha_reveal_ranged_9387,
        aral_alpha_reveal_tank_11962,
        aral_varya_reveal_ranged_13643,
        aral_lyra_reveal_ranged_13741,
        aral_ylva_reveal_tank_5769,
        aral_celeste_reveal_lead_7535,
        aral_reim_reveal_tank_7979,
        aral_reim_reveal_tank_8115,
        aral_reim_reveal_lead_8527,
        aral_caine_reveal_tank_10462,
        aral_caine_reveal_tank_10667,
        aral_celeste_reveal_lead_10976,
        aral_caine_reveal_lead_11010,
        aral_caine_reveal_lead_17010,
        aral_ringo_reveal_tank_4601,
        aral_inara_reveal_ranged_5382,
        aral_lance_reveal_tank_7712,
        aral_inara_reveal_tank_7932,
        aral_inara_reveal_tank_8048,
        aral_inara_reveal_lead_8515,
        aral_ringo_reveal_tank_11268,
        aral_glaive_reveal_tank_13726,
        aral_glaive_reveal_ranged_14511,
        aral_glaive_reveal_ranged_16436,
        aral_hero016_reveal_tank_4244,
        aral_hero016_reveal_tank_4320,
        aral_ringo_reveal_tank_4406,
        aral_ringo_reveal_tank_4426,
        aral_hero016_reveal_lead_4848,
        aral_hero016_reveal_lead_4980,
        aral_hero016_reveal_ranged_5484,
        aral_karas_reveal_lead_5769,
        aral_karas_reveal_ranged_6209,
        aral_saw_reveal_tank_3904,
        aral_vox_reveal_tank_4579,
        aral_vox_reveal_tank_5010,
        aral_vox_reveal_lead_5589,
        aral_vox_reveal_lead_8594,
        aral_magnus_reveal_tank_10802,
        aral_magnus_reveal_tank_10945,
        aral_magnus_reveal_lead_11144,
        aral_magnus_reveal_ranged_11384,
        aral_vox_reveal_ranged_11397,
        aral_hero010_reveal_tank_3943,
        aral_caine_reveal_tank_4012,
        aral_hero010_reveal_lead_4415,
        aral_caine_reveal_ranged_5721,
        aral_caine_reveal_ranged_5924,
        aral_varya_reveal_tank_7194,
        aral_ylva_reveal_tank_7402,
        aral_varya_reveal_ranged_8515,
        aral_gwen_reveal_tank_6053,
        aral_gwen_reveal_lead_10635,
        aral_ylva_reveal_ranged_14118,
        aral_gwen_reveal_ranged_14164,
        aral_ylva_reveal_tank_18553,
        aral_lance_reveal_tower_14664,
        aral_lyra_reveal_tower_15001,
        aral_varya_reveal_tower_16306,
        aral_varya_reveal_tower_16667,
        aral_lance_reveal_tower_32759,
        aral_alpha_reveal_tower_43611,
        aral_lyra_reveal_tower_72817,
        aral_lyra_reveal_turret_94348,
        aral_varya_reveal_turret_94712,
        aral_lyra_reveal_turret_95842,
        aral_varya_reveal_turret_96322,
        aral_inara_reveal_tower_10476,
        aral_ringo_reveal_tower_10534,
        aral_inara_reveal_tower_10563,
        aral_ringo_reveal_tower_10799,
        aral_lance_reveal_tower_10803,
        aral_lance_reveal_tower_13822,
        aral_hero016_reveal_tower_50688,
        aral_ringo_reveal_tower_51244,
        aral_hero016_reveal_tower_51395,
        aral_karas_reveal_tower_63851,
        aral_ardan_reveal_tower_63960,
        aral_karas_reveal_tower_64147,
        aral_ardan_reveal_tower_64326,
        aral_ringo_reveal_tower_78495,
        aral_ringo_reveal_turret_82258,
        aral_hero016_reveal_turret_82319,
        aral_hero016_reveal_turret_82824,
        aral_ringo_reveal_turret_83040,
        aral_baptiste_reveal_tower_6407,
        aral_vox_reveal_tower_6481,
        aral_vox_reveal_tower_6580,
        aral_magnus_reveal_tower_6620,
        aral_magnus_reveal_tower_6765,
        aral_baptiste_reveal_tower_7053,
        aral_vox_reveal_turret_17138,
        aral_magnus_reveal_turret_17477,
        aral_baptiste_reveal_turret_17481,
        aral_baptiste_reveal_turret_17545,
        aral_magnus_reveal_turret_17577,
        aral_vox_reveal_turret_18347,
        aral_magnus_reveal_crystal_19095,
        aral_magnus_reveal_crystal_19291,
        aral_baptiste_reveal_crystal_19495,
        aral_hero010_reveal_tower_18361,
        aral_varya_reveal_tower_19531,
        aral_hero010_reveal_tower_19720,
        aral_varya_reveal_tower_31570,
        aral_hero010_reveal_turret_46697,
        aral_ylva_reveal_turret_47165,
        aral_varya_reveal_turret_47377,
        aral_ylva_reveal_turret_47399,
        aral_varya_reveal_turret_48747,
        aral_blackfeather_reveal_tank_5774,
        aral_blackfeather_reveal_tank_5951,
        aral_blackfeather_reveal_lead_6563,
        aral_blackfeather_reveal_ranged_6748,
        aral_blackfeather_reveal_ranged_6893,
        aral_blackfeather_reveal_tank_8270,
        aral_blackfeather_reveal_tower_8660,
        aral_gwen_reveal_tower_8790,
        aral_blackfeather_reveal_tower_9389,
        aral_ylva_reveal_tower_12510,
        aral_ylva_reveal_tower_17446,
        aral_gwen_reveal_turret_27000,
        aral_blackfeather_reveal_turret_39912,
    );
    traces!(
        assert_six_pulses,
        rise_solo_varya_six_pulses_10682,
        rise_solo_tony_six_pulses_17992,
        rise_solo_inara_six_pulses_18473,
        rise_solo_baron_six_pulses_25466,
        rise_solo_varya_six_pulses_25775,
        rise_solo_tony_six_pulses_28772,
        rise_solo_skye_six_pulses_32216,
        rise_solo_inara_six_pulses_33532,
        aral_varya_six_pulses_5604,
        aral_lyra_six_pulses_8258,
        aral_varya_six_pulses_12771,
        aral_lorelai_six_pulses_47230,
        aral_caine_six_pulses_26865,
        aral_caine_six_pulses_33795,
        aral_ylva_six_pulses_37283,
        aral_lorelai_six_pulses_12993,
        aral_karas_six_pulses_38534,
        aral_lorelai_six_pulses_78738,
        aral_vox_six_pulses_16918,
        aral_varya_six_pulses_6686,
        aral_varya_six_pulses_9599,
        aral_hero010_six_pulses_32722,
        aral_skye_six_pulses_37256,
    );
    traces!(
        assert_upgrade_receipt,
        aral_varya_receipt_459_63258,
        aral_karas_receipt_460_3815,
        aral_ardan_receipt_482_47654,
        aral_hero010_receipt_470_35176,
        aral_varya_receipt_474_36796,
        aral_blackfeather_receipt_492_25588,
        aral_ringo_receipt_463_24706,
        aral_ardan_receipt_539_81941,
        aral_gwen_receipt_476_34484,
    );
    traces!(assert_wounded, aral_karas_barrier_77460,);
    traces!(
        assert_attack_opening,
        rise_solo_skye_lane_melee_9838,
        rise_solo_skye_lane_melee_10340,
        rise_solo_skye_lane_siege_12374,
        rise_solo_varya_lane_melee_12588,
        rise_solo_skye_lane_siege_13113,
        rise_solo_inara_lane_melee_13188,
        rise_solo_inara_lane_melee_13544,
        rise_solo_varya_lane_melee_13795,
        rise_solo_skye_lane_ranged_14958,
        rise_solo_varya_lane_siege_15308,
        rise_solo_skye_lane_ranged_15920,
        rise_solo_inara_lane_siege_16147,
        rise_solo_varya_lane_siege_16285,
        rise_solo_inara_lane_siege_16687,
        rise_solo_varya_lane_ranged_16770,
        rise_solo_inara_lane_ranged_17869,
        rise_solo_inara_lane_ranged_18279,
        rise_solo_inara_lane_melee_24619,
        rise_solo_varya_lane_melee_25383,
        rise_solo_skye_lane_ranged_25556,
        rise_solo_skye_lane_ranged_26198,
        rise_solo_varya_lane_ranged_26971,
        rise_solo_varya_lane_siege_27529,
        rise_solo_varya_lane_siege_27978,
        rise_solo_skye_lane_melee_29274,
        rise_solo_skye_lane_melee_29533,
        rise_solo_inara_lane_siege_29879,
        rise_solo_inara_lane_melee_31661,
        rise_solo_varya_lane_melee_31705,
        rise_solo_skye_lane_siege_32361,
        rise_solo_skye_lane_siege_33646,
        rise_solo_baron_lane_melee_38200,
        rise_solo_baron_lane_ranged_40179,
        aral_idris_lane_lead_15419,
        aral_idris_lane_ranged_18939,
        aral_varya_lane_ranged_19961,
        aral_varya_lane_tank_21887,
        aral_varya_lane_tank_22272,
        aral_lyra_lane_tank_30999,
        aral_lyra_lane_tank_31138,
        aral_varya_lane_tank_31275,
        aral_varya_lane_lead_31824,
        aral_lyra_lane_lead_31886,
        aral_alpha_lane_tank_39636,
        aral_alpha_lane_tower_43800,
        aral_alpha_lane_lead_45928,
        aral_idris_lane_tank_45979,
        aral_alpha_lane_tank_46136,
        aral_alpha_lane_ranged_46394,
        aral_varya_lane_lead_54965,
        aral_alpha_lane_tank_62228,
        aral_lyra_lane_ranged_66387,
        aral_lyra_lane_tank_68440,
        aral_varya_lane_tank_68616,
        aral_varya_lane_lead_68796,
        aral_lyra_lane_tank_70884,
        aral_varya_lane_tank_70897,
        aral_lyra_lane_lead_71022,
        aral_lyra_lane_ranged_71305,
        aral_alpha_lane_lead_75404,
        aral_alpha_lane_ranged_81114,
        aral_alpha_lane_lead_83118,
        aral_alpha_lane_tower_84412,
        aral_varya_lane_tank_92463,
        aral_lyra_lane_lead_92608,
        aral_varya_lane_tank_94941,
        aral_lance_lane_ranged_95344,
        aral_lance_lane_ranged_95664,
        aral_caine_lane_tower_11403,
        aral_reim_lane_tank_11919,
        aral_reim_lane_tank_12011,
        aral_ylva_lane_tank_14058,
        aral_caine_lane_tank_16832,
        aral_caine_lane_lead_17105,
        aral_celeste_lane_lead_17113,
        aral_ylva_lane_tank_18685,
        aral_caine_lane_tower_19600,
        aral_celeste_lane_tank_20035,
        aral_celeste_lane_tank_20850,
        aral_caine_lane_tower_22185,
        aral_caine_lane_lead_23983,
        aral_celeste_lane_tank_24252,
        aral_caine_lane_lead_24391,
        aral_caine_lane_ranged_24634,
        aral_celeste_lane_lead_26431,
        aral_reim_lane_tank_27093,
        aral_caine_lane_tower_27623,
        aral_reim_lane_lead_32696,
        aral_reim_lane_ranged_32876,
        aral_reim_lane_ranged_33016,
        aral_reim_lane_tank_34948,
        aral_reim_lane_tank_35121,
        aral_ylva_lane_lead_36273,
        aral_ylva_lane_ranged_36364,
        aral_reim_lane_ranged_36494,
        aral_ylva_lane_ranged_36508,
        aral_reim_lane_tank_37720,
        aral_caine_lane_tank_39720,
        aral_caine_lane_tank_40377,
        aral_caine_lane_tank_40486,
        aral_caine_lane_lead_40728,
        aral_reim_lane_tank_44457,
        aral_reim_lane_tank_44719,
        aral_ringo_lane_tank_4503,
        aral_lance_lane_tank_4808,
        aral_ringo_lane_tank_7694,
        aral_inara_lane_tank_8178,
        aral_ringo_lane_lead_8764,
        aral_inara_lane_tower_10663,
        aral_ringo_lane_tower_10694,
        aral_ringo_lane_tower_10863,
        aral_inara_lane_tower_10939,
        aral_lance_lane_tower_11082,
        aral_ringo_lane_tank_11406,
        aral_inara_lane_lead_11653,
        aral_lance_lane_tower_14017,
        aral_lance_lane_tank_15599,
        aral_lance_lane_lead_15940,
        aral_ringo_lane_tank_16885,
        aral_glaive_lane_tank_18552,
        aral_ringo_lane_tower_19608,
        aral_amael_lane_ranged_19952,
        aral_ringo_lane_tank_21753,
        aral_ringo_lane_lead_22496,
        aral_amael_lane_tank_23231,
        aral_amael_lane_lead_23709,
        aral_amael_lane_tank_24323,
        aral_amael_lane_tank_24492,
        aral_amael_lane_ranged_24883,
        aral_inara_lane_lead_27116,
        aral_hero016_lane_tank_4409,
        aral_ardan_lane_tank_5710,
        aral_ardan_lane_tank_5893,
        aral_blackfeather_lane_tank_8726,
        aral_karas_lane_lead_8952,
        aral_blackfeather_lane_lead_8979,
        aral_hero016_lane_tank_9956,
        aral_ringo_lane_ranged_10429,
        aral_blackfeather_lane_ranged_16271,
        aral_ringo_lane_tank_18170,
        aral_ringo_lane_tank_20545,
        aral_ardan_lane_tank_24785,
        aral_hero016_lane_ranged_26471,
        aral_karas_lane_lead_26933,
        aral_ringo_lane_tank_31297,
        aral_ringo_lane_ranged_32522,
        aral_ardan_lane_ranged_36424,
        aral_ringo_lane_tank_39456,
        aral_ardan_lane_ranged_41287,
        aral_karas_lane_lead_41648,
        aral_karas_lane_ranged_41786,
        aral_ringo_lane_tank_42969,
        aral_hero016_lane_ranged_47964,
        aral_hero016_lane_tower_57345,
        aral_karas_lane_tank_57850,
        aral_hero016_lane_tower_61638,
        aral_karas_lane_ranged_63201,
        aral_ardan_lane_tower_64123,
        aral_ardan_lane_ranged_65205,
        aral_ringo_lane_tower_79869,
        aral_ringo_lane_lead_81998,
        aral_ringo_lane_turret_82354,
        aral_ardan_lane_tank_85755,
        aral_karas_lane_ranged_90477,
        aral_ringo_lane_lead_92546,
        aral_saw_lane_tank_4088,
        aral_baptiste_lane_tank_5259,
        aral_baptiste_lane_lead_5476,
        aral_magnus_lane_tower_7036,
        aral_baptiste_lane_tower_7384,
        aral_vox_lane_tank_7835,
        aral_vox_lane_lead_8377,
        aral_baptiste_lane_ranged_11417,
        aral_magnus_lane_tower_11814,
        aral_magnus_lane_tower_11919,
        aral_vox_lane_tower_11942,
        aral_vox_lane_tower_12538,
        aral_baptiste_lane_tower_12820,
        aral_vox_lane_tank_13321,
        aral_baptiste_lane_tank_13390,
        aral_magnus_lane_lead_13727,
        aral_magnus_lane_ranged_13892,
        aral_vox_lane_tower_14586,
        aral_magnus_lane_tower_14734,
        aral_vox_lane_tank_16193,
        aral_vox_lane_lead_16443,
        aral_magnus_lane_lead_16483,
        aral_magnus_lane_ranged_16669,
        aral_vox_lane_ranged_16738,
        aral_baptiste_lane_ranged_16776,
        aral_vox_lane_turret_17272,
        aral_baptiste_lane_turret_17625,
        aral_magnus_lane_turret_17696,
        aral_baptiste_lane_turret_18321,
        aral_magnus_lane_crystal_19448,
        aral_baptiste_lane_crystal_19600,
        aral_baptiste_lane_crystal_19807,
        aral_vox_lane_crystal_20369,
        aral_vox_lane_crystal_20479,
        aral_vox_lane_crystal_20784,
        aral_varya_lane_tank_7583,
        aral_varya_lane_ranged_8293,
        aral_caine_lane_ranged_9514,
        aral_varya_lane_tank_11231,
        aral_varya_lane_tank_11654,
        aral_ylva_lane_lead_12217,
        aral_varya_lane_ranged_12319,
        aral_hero010_lane_lead_12358,
        aral_hero010_lane_tank_15978,
        aral_varya_lane_lead_17085,
        aral_ylva_lane_tank_20451,
        aral_hero010_lane_lead_22765,
        aral_caine_lane_tank_23917,
        aral_hero010_lane_lead_27438,
        aral_hero010_lane_tower_28394,
        aral_hero010_lane_tower_28563,
        aral_varya_lane_tank_28659,
        aral_varya_lane_ranged_30220,
        aral_hero010_lane_tower_31939,
        aral_caine_lane_ranged_36334,
        aral_caine_lane_tank_36638,
        aral_caine_lane_lead_37879,
        aral_caine_lane_lead_38073,
        aral_ylva_lane_lead_39524,
        aral_varya_lane_tank_42445,
        aral_varya_lane_tower_44270,
        aral_varya_lane_tank_45411,
        aral_varya_lane_tank_45712,
        aral_hero010_lane_ranged_46112,
        aral_varya_lane_ranged_46136,
        aral_ylva_lane_turret_47259,
        aral_ylva_lane_turret_47729,
        aral_varya_lane_turret_48184,
        aral_varya_lane_lead_50497,
        aral_caine_lane_lead_53516,
        aral_blackfeather_lane_tank_6182,
        aral_blackfeather_lane_tank_6377,
        aral_blackfeather_lane_tower_9528,
        aral_blackfeather_lane_tower_9682,
        aral_blackfeather_lane_tower_12540,
        aral_blackfeather_lane_tank_13325,
        aral_blackfeather_lane_tank_13456,
        aral_blackfeather_lane_ranged_14126,
        aral_blackfeather_lane_tower_16687,
        aral_ylva_lane_lead_19640,
        aral_blackfeather_lane_lead_19661,
        aral_blackfeather_lane_tank_20372,
        aral_blackfeather_lane_ranged_21089,
        aral_ylva_lane_tower_22094,
        aral_blackfeather_lane_tower_22102,
        aral_blackfeather_lane_tower_22200,
        aral_ylva_lane_tower_22449,
        aral_ylva_lane_tank_25342,
        aral_ylva_lane_ranged_25625,
        aral_skye_lane_tank_25933,
        aral_skye_lane_tank_30268,
        aral_skye_lane_tank_30398,
        aral_blackfeather_lane_ranged_34261,
        aral_blackfeather_lane_ranged_34416,
        aral_blackfeather_lane_tank_34540,
        aral_blackfeather_lane_lead_34741,
        aral_blackfeather_lane_ranged_34862,
        aral_blackfeather_lane_ranged_34948,
        aral_blackfeather_lane_tank_36394,
        aral_blackfeather_lane_tank_36584,
        aral_ylva_lane_ranged_37537,
        aral_ylva_lane_lead_37802,
        aral_skye_lane_tank_38855,
        aral_blackfeather_lane_turret_40814,
        aral_blackfeather_lane_lead_41390,
    );
    traces!(
        assert_attack_opening,
        aral_alpha_engage_lance_24546,
        aral_varya_engage_tower_32812,
        aral_lyra_engage_tower_33046,
        aral_varya_engage_tower_33142,
        aral_lance_engage_tower_33718,
        aral_alpha_engage_varya_36176,
        aral_lance_engage_idris_51544,
        aral_lance_engage_alpha_54259,
        aral_alpha_engage_lyra_54375,
        aral_lyra_engage_idris_71687,
        aral_idris_engage_lance_72174,
        aral_alpha_engage_lyra_74632,
        aral_lyra_engage_alpha_75046,
        aral_varya_engage_alpha_77404,
        aral_varya_engage_alpha_84969,
        aral_lance_engage_alpha_85510,
        aral_varya_engage_idris_86356,
        aral_lance_engage_idris_86663,
        aral_alpha_engage_lance_86823,
        aral_alpha_engage_varya_90608,
        aral_lyra_engage_turret_94655,
        aral_varya_engage_turret_95720,
        aral_caine_engage_tank_4839,
        aral_ylva_engage_tank_7681,
        aral_hero010_engage_lead_12591,
        aral_ylva_engage_lead_12652,
        aral_caine_engage_ranged_13993,
        aral_hero010_engage_tank_16164,
        aral_hero010_engage_tank_16351,
        aral_caine_engage_tank_17965,
        aral_hero010_engage_tower_19535,
        aral_hero010_engage_tower_19788,
        aral_ylva_engage_caine_26180,
        aral_varya_engage_tower_32398,
        aral_varya_engage_caine_34092,
        aral_caine_engage_lead_36032,
        aral_caine_engage_lead_37988,
        aral_ylva_engage_tank_40301,
        aral_varya_engage_caine_44805,
        aral_hero010_engage_turret_47737,
        aral_ylva_engage_turret_47929,
        aral_ylva_engage_turret_48306,
        aral_varya_engage_turret_48551,
        aral_ylva_engage_yates_49486,
        aral_gwen_engage_tank_10318,
        aral_gwen_engage_tower_11903,
        aral_blackfeather_engage_tower_17005,
        aral_gwen_engage_ranged_19023,
        aral_gwen_engage_lead_19554,
        aral_blackfeather_engage_tank_20748,
        aral_blackfeather_engage_tower_22511,
        aral_ylva_engage_tower_22566,
        aral_skye_engage_tank_30571,
        aral_idris_engage_lead_31808,
        aral_idris_engage_tank_32261,
        aral_blackfeather_engage_tank_36732,
        aral_ylva_engage_ranged_37648,
        aral_gwen_engage_turret_39338,
        aral_ylva_engage_skye_40389,
        aral_saw_engage_tank_4184,
        aral_baptiste_engage_tower_6988,
        aral_baptiste_engage_tower_12040,
        aral_vox_engage_tower_12090,
        aral_magnus_engage_tower_12290,
        aral_vox_engage_tower_14265,
        aral_magnus_engage_tower_14838,
        aral_vox_engage_turret_17646,
        aral_magnus_engage_turret_17812,
        aral_magnus_engage_turret_17928,
        aral_baptiste_engage_turret_18394,
        aral_vox_engage_turret_18468,
        aral_baptiste_engage_turret_18482,
        aral_vox_engage_tank_18786,
        aral_magnus_engage_crystal_19621,
        aral_magnus_engage_crystal_19803,
        aral_baptiste_engage_crystal_19929,
        aral_baptiste_engage_crystal_20600,
        aral_vox_engage_crystal_20989,
        aral_vox_engage_crystal_21093,
        aral_saw_engage_baptiste_21571,
        aral_saw_engage_baptiste_22032,
        aral_caine_engage_tower_12275,
        aral_caine_engage_lead_17202,
        aral_celeste_engage_lead_17214,
        aral_celeste_engage_tank_20161,
        aral_caine_engage_tank_26108,
        aral_ylva_engage_ranged_36568,
        aral_reim_engage_tank_38002,
        aral_ylva_engage_lead_39872,
        aral_caine_engage_lead_40618,
        aral_caine_engage_tank_43009,
        aral_ringo_engage_blackfeather_8301,
        aral_ringo_engage_blackfeather_8643,
        aral_karas_engage_hero016_23791,
        aral_ardan_engage_hero016_34461,
        aral_ringo_engage_karas_42332,
        aral_ardan_engage_hero016_44287,
        aral_hero016_engage_ardan_45441,
        aral_ringo_engage_tower_51334,
        aral_ringo_engage_ardan_51587,
        aral_hero016_engage_tower_61487,
        aral_ardan_engage_tower_64194,
        aral_ringo_engage_karas_65966,
        aral_ardan_engage_ringo_66166,
        aral_ringo_engage_ardan_66539,
        aral_hero016_engage_ardan_71952,
        aral_hero016_engage_tower_78257,
        aral_karas_engage_ringo_78603,
        aral_ringo_engage_turret_82492,
        aral_hero016_engage_turret_82773,
        aral_hero016_engage_turret_82946,
        aral_ardan_engage_ringo_84051,
        aral_karas_engage_lorelai_89460,
        aral_inara_engage_hero016_5764,
        aral_ringo_engage_amael_9645,
        aral_inara_engage_tower_10753,
        aral_ringo_engage_tower_10911,
        aral_inara_engage_tower_11034,
        aral_ringo_engage_tower_13174,
        aral_lance_engage_tower_14177,
        aral_ringo_engage_glaive_18217,
        aral_lance_engage_glaive_18825,
        aral_amael_engage_ringo_21630,
        aral_ringo_engage_amael_22387,
        rise_solo_alpha_engage_melee_10723,
        rise_solo_alpha_engage_melee_10882,
        rise_solo_varya_engage_melee_13263,
        rise_solo_skye_engage_siege_13438,
        rise_solo_skye_engage_ranged_27004,
        rise_solo_skye_engage_melee_29928,
        rise_solo_skye_engage_melee_30746,
        rise_solo_skye_engage_siege_34490,
        rise_solo_skye_engage_ranged_35626,
        rise_solo_baron_engage_melee_38574,
    );
    traces!(
        assert_contact,
        aral_ylva_contact_lead_22869,
        aral_hero010_contact_lead_22883,
        aral_ylva_contact_tank_40164,
        aral_ylva_contact_lead_40939,
        aral_ylva_contact_lead_45938,
        aral_magnus_contact_tank_16246,
        aral_hero016_contact_tank_4523,
        aral_hero016_contact_tank_4603,
        aral_karas_contact_lead_6027,
        aral_karas_contact_tank_8458,
        aral_ringo_contact_tank_9575,
        aral_ringo_contact_lead_12038,
        aral_hero016_contact_lead_19838,
        aral_hero016_contact_lead_20942,
        aral_ringo_contact_ranged_21395,
        aral_hero016_contact_tank_26085,
        aral_hero016_contact_lead_26292,
        aral_hero016_contact_tank_28092,
        aral_hero016_contact_ranged_29892,
        aral_ringo_contact_tank_31412,
        aral_ardan_contact_tank_32957,
        aral_hero016_contact_tank_39521,
        aral_ringo_contact_lead_39650,
        aral_hero016_contact_lead_39658,
        aral_hero016_contact_lead_39773,
        aral_ringo_contact_lead_39809,
        aral_hero016_contact_ranged_40123,
        aral_hero016_contact_ranged_40226,
        aral_ardan_contact_lead_40855,
        aral_ardan_contact_tank_41448,
        aral_ringo_contact_tank_42529,
        aral_hero016_contact_tank_53847,
        aral_hero016_contact_tank_53936,
        aral_hero016_contact_lead_54117,
        aral_hero016_contact_lead_54207,
        aral_hero016_contact_lead_59581,
        aral_hero016_contact_ranged_59691,
        aral_hero016_contact_ranged_59764,
        rise_solo_inara_contact_melee_14109,
        rise_solo_inara_contact_melee_14726,
        rise_solo_inara_contact_siege_16409,
        rise_solo_inara_contact_siege_17006,
        rise_solo_inara_contact_melee_25199,
        rise_solo_inara_contact_melee_32341,
    );
    traces!(
        assert_four_payments,
        aral_varya_recovery_5787,
        aral_alpha_recovery_7238,
        aral_varya_recovery_7504,
        aral_varya_recovery_12871,
        aral_varya_recovery_22536,
        aral_varya_recovery_32366,
        aral_alpha_recovery_44061,
        aral_varya_recovery_48418,
        aral_lorelai_recovery_53855,
        aral_varya_recovery_56708,
        aral_lorelai_recovery_69945,
        aral_varya_recovery_71651,
        aral_varya_recovery_72722,
        aral_varya_recovery_85519,
        aral_varya_recovery_86062,
        aral_hero010_recovery_4495,
        aral_varya_recovery_6960,
        aral_varya_recovery_7924,
        aral_varya_recovery_9236,
        aral_caine_recovery_10116,
        aral_hero010_recovery_14441,
        aral_varya_recovery_18387,
        aral_caine_recovery_24133,
        aral_varya_recovery_30330,
        aral_caine_recovery_36952,
        aral_varya_recovery_45519,
        aral_ylva_recovery_7185,
        aral_skye_recovery_36080,
        aral_amael_recovery_8865,
        aral_amael_recovery_15539,
        aral_celeste_recovery_19027,
        aral_reim_recovery_20720,
        aral_amael_recovery_22978,
        aral_caine_recovery_25140,
        aral_amael_recovery_29874,
        aral_amael_recovery_34164,
        aral_caine_recovery_38652,
        aral_celeste_recovery_40058,
        aral_lorelai_recovery_11338,
        aral_karas_recovery_23265,
        aral_ringo_recovery_30455,
        aral_ringo_recovery_38202,
        aral_karas_recovery_45955,
        aral_ringo_recovery_53077,
        aral_inara_recovery_21065,
        rise_solo_skye_recovery_13366,
        rise_solo_tony_recovery_15185,
        rise_solo_inara_recovery_16269,
        rise_solo_tony_recovery_17715,
        rise_solo_skye_recovery_29601,
        rise_solo_inara_recovery_30550,
        rise_solo_tony_recovery_32575,
        rise_solo_tony_recovery_39706,
    );
    traces!(
        assert_recovery,
        aral_lyra_recovery_13667,
        aral_hero010_recovery_6345,
        aral_ylva_recovery_9366,
        aral_hero010_recovery_24138,
        aral_hero010_recovery_27351,
        aral_caine_recovery_34359,
        aral_ylva_recovery_45647,
        aral_skye_recovery_8315,
        aral_gwen_recovery_13299,
        aral_skye_recovery_23424,
        aral_ylva_recovery_24843,
        aral_baptiste_recovery_5728,
        aral_saw_recovery_6160,
        aral_vox_recovery_6705,
        aral_vox_recovery_7233,
        aral_hero009_recovery_8404,
        aral_vox_recovery_9113,
        aral_magnus_recovery_10529,
        aral_hero009_recovery_10533,
        aral_baptiste_recovery_15670,
        aral_vox_recovery_15972,
        aral_magnus_recovery_21716,
        aral_baptiste_recovery_22307,
        aral_reim_recovery_4762,
        aral_reim_recovery_17751,
        aral_celeste_recovery_24450,
        aral_reim_recovery_27795,
        aral_reim_recovery_34532,
        aral_reim_recovery_39428,
        aral_hero016_recovery_6078,
        aral_karas_recovery_6661,
        aral_ardan_recovery_6676,
        aral_ringo_recovery_10016,
        aral_karas_recovery_10779,
        aral_karas_recovery_11713,
        aral_ringo_recovery_19127,
        aral_karas_recovery_25834,
        aral_ringo_recovery_26970,
        aral_lorelai_recovery_40068,
        aral_ardan_recovery_41398,
        aral_karas_recovery_58272,
        aral_glaive_recovery_6482,
        aral_inara_recovery_9213,
        aral_glaive_recovery_13037,
        aral_glaive_recovery_13573,
        aral_inara_recovery_14344,
        aral_ringo_recovery_15776,
        aral_glaive_recovery_19862,
        rise_solo_alpha_recovery_12330,
        rise_solo_baron_recovery_21515,
        rise_solo_baron_recovery_40376,
    );
    traces!(
        assert_three_pulses,
        aral_lyra_recovery_10043,
        aral_lyra_recovery_30786,
        aral_lorelai_recovery_36820,
        aral_caine_recovery_14215,
        aral_ylva_recovery_22461,
        aral_varya_recovery_52976,
        aral_varya_recovery_53349,
        aral_gwen_recovery_7040,
        aral_skye_recovery_14745,
        aral_gwen_recovery_23775,
        aral_skye_recovery_29092,
        aral_ylva_recovery_6224,
        aral_ylva_recovery_7495,
        aral_celeste_recovery_9218,
        aral_caine_recovery_20996,
        aral_celeste_recovery_31615,
        aral_ylva_recovery_38170,
        aral_caine_recovery_42708,
        aral_ringo_recovery_6072,
        aral_lorelai_recovery_28351,
        aral_karas_recovery_38011,
        aral_ardan_recovery_39352,
        aral_ringo_recovery_41386,
        aral_lorelai_recovery_89406,
        aral_ringo_recovery_6213,
        aral_glaive_recovery_18977,
        aral_amael_recovery_22970,
    );
    traces!(
        assert_trace_group,
        aral_idris_ranged_credit_27776,
        aral_idris_tank_credit_64509,
        aral_caine_ranged_credit_9932,
        aral_caine_ranged_credit_14085,
        aral_caine_tank_credit_34577,
        aral_caine_tank_credit_35981,
        aral_caine_tank_credit_36769,
        aral_caine_tank_credit_37768,
        aral_caine_ranged_credit_38353,
        aral_caine_tank_credit_43922,
        aral_caine_tank_credit_44226,
        aral_blackfeather_tank_credit_34655,
        aral_blackfeather_tank_credit_34661,
        aral_skye_ranged_credit_37135,
        aral_ylva_ranged_credit_23649,
        aral_celeste_ranged_credit_39940,
        aral_reim_ranged_credit_45017,
        aral_karas_tank_credit_58057,
        aral_karas_tank_credit_58203,
        aral_karas_tank_credit_60991,
        aral_karas_ranged_credit_61215,
        aral_hero016_ranged_credit_75672,
        aral_hero016_lead_credit_77544,
        aral_ringo_tank_credit_77589,
        aral_karas_ranged_credit_87402,
        aral_karas_tank_credit_88322,
        aral_karas_tank_credit_88502,
        aral_karas_ranged_credit_88527,
        aral_glaive_tank_credit_18585,
        aral_amael_tank_credit_24546,
        aral_amael_tank_credit_25292,
        aral_amael_ranged_credit_25677,
    );
    traces!(
        assert_twin_spear,
        aral_varya_twin_spear_7373,
        aral_varya_twin_spear_8853,
        aral_varya_twin_spear_14022,
        aral_varya_twin_spear_15680,
        aral_varya_twin_spear_18157,
        aral_varya_twin_spear_19426,
        aral_varya_twin_spear_20863,
        aral_varya_twin_spear_23398,
        aral_varya_twin_spear_29475,
        aral_varya_twin_spear_32327,
        aral_varya_twin_spear_35984,
        aral_varya_twin_spear_44320,
        aral_varya_twin_spear_45639,
        aral_varya_twin_spear_47983,
        aral_varya_twin_spear_50211,
        aral_varya_twin_spear_51972,
        aral_varya_twin_spear_53502,
        aral_varya_twin_spear_55229,
        aral_varya_twin_spear_66491,
        aral_varya_twin_spear_69977,
        aral_varya_twin_spear_71086,
        aral_varya_twin_spear_73323,
        aral_varya_twin_spear_76087,
        aral_varya_twin_spear_78091,
        aral_varya_twin_spear_79157,
        aral_varya_twin_spear_80289,
        aral_varya_twin_spear_81236,
        aral_varya_twin_spear_82176,
        aral_varya_twin_spear_83099,
        aral_varya_twin_spear_84006,
        aral_varya_twin_spear_89045,
        aral_varya_twin_spear_93732,
        aral_varya_twin_spear_97012,
        aral_2bec_varya_twin_spear_7907,
        aral_2bec_varya_twin_spear_9320,
        aral_2bec_varya_twin_spear_10695,
        aral_2bec_varya_twin_spear_15283,
        aral_2bec_varya_twin_spear_17650,
        aral_2bec_varya_twin_spear_28056,
        aral_2bec_varya_twin_spear_30738,
        aral_2bec_varya_twin_spear_32011,
        aral_2bec_varya_twin_spear_33471,
        aral_2bec_varya_twin_spear_42991,
        aral_2bec_varya_twin_spear_46538,
        aral_2bec_varya_twin_spear_47639,
    );

    fn assert_recovery(id: &str) {
        check_income(&load(id), 2);
    }

    fn assert_four_payments(id: &str) {
        check_income(&load(id), 4);
    }

    traces!(
        assert_contact,
        rise_solo_inara_pressure_siege_17582,
        rise_solo_inara_pressure_melee_23637,
        rise_solo_inara_pressure_melee_24298,
        rise_solo_inara_pressure_melee_31425,
        aral_amael_pressure_ranged_25393,
        aral_hero016_pressure_tank_4709,
        aral_ringo_pressure_tank_9732,
        aral_ringo_pressure_lead_12959,
        aral_hero016_pressure_lead_20859,
        aral_hero016_pressure_lead_21041,
        aral_hero016_pressure_lead_26187,
        aral_hero016_pressure_lead_26385,
        aral_hero016_pressure_tank_27939,
        aral_hero016_pressure_tank_28248,
        aral_hero016_pressure_tank_28803,
        aral_hero016_pressure_tank_28984,
        aral_hero016_pressure_tank_29101,
        aral_hero016_pressure_tank_29208,
        aral_hero016_pressure_lead_29324,
        aral_hero016_pressure_lead_29417,
        aral_hero016_pressure_lead_29521,
        aral_hero016_pressure_lead_29633,
        aral_hero016_pressure_tank_39206,
        aral_hero016_pressure_tank_39349,
        aral_hero016_pressure_lead_39864,
        aral_ringo_pressure_lead_39905,
        aral_ardan_pressure_lead_40676,
        aral_hero016_pressure_lead_43354,
        aral_hero016_pressure_tank_54029,
        aral_hero016_pressure_lead_54271,
        aral_hero016_pressure_tank_56337,
        aral_hero016_pressure_tank_56429,
        aral_hero016_pressure_tank_56509,
        aral_hero016_pressure_tank_56539,
        aral_hero016_pressure_tank_56628,
        aral_hero016_pressure_tank_59089,
        aral_hero016_pressure_tank_59141,
        aral_hero016_pressure_tank_59189,
        aral_hero016_pressure_lead_59247,
        aral_hero016_pressure_lead_59372,
        aral_hero016_pressure_lead_59450,
        aral_hero016_pressure_lead_59489,
        aral_hero016_pressure_ranged_59819,
        aral_ylva_pressure_tank_40479,
        aral_ylva_pressure_tank_42354,
        aral_ylva_pressure_lead_42530,
    );

    traces!(
        assert_attack_opening,
        rise_solo_alpha_pressure_melee_11304,
        rise_solo_alpha_pressure_ranged_13198,
        rise_solo_skye_pressure_melee_18133,
        rise_solo_varya_pressure_melee_21322,
        rise_solo_skye_pressure_siege_22420,
        rise_solo_skye_pressure_siege_23279,
        rise_solo_skye_pressure_ranged_25267,
        rise_solo_alpha_pressure_melee_27829,
        rise_solo_alpha_pressure_ranged_28971,
        rise_solo_skye_pressure_melee_32044,
        rise_solo_varya_pressure_melee_32848,
        rise_solo_skye_pressure_ranged_35849,
        rise_solo_skye_pressure_melee_36835,
        rise_solo_inara_pressure_melee_41726,
        aral_varya_pressure_alpha_11907,
        aral_lance_pressure_tower_15650,
        aral_varya_pressure_tower_17386,
        aral_varya_pressure_ranged_20492,
        aral_lyra_pressure_lead_21452,
        aral_varya_pressure_lead_21469,
        aral_lyra_pressure_lead_22354,
        aral_alpha_pressure_lance_26015,
        aral_lance_pressure_alpha_28132,
        aral_varya_pressure_alpha_28306,
        aral_varya_pressure_alpha_28563,
        aral_lance_pressure_alpha_28711,
        aral_alpha_pressure_lance_30240,
        aral_varya_pressure_tank_31082,
        aral_lyra_pressure_tank_31531,
        aral_lance_pressure_tank_34547,
        aral_alpha_pressure_varya_36568,
        aral_lyra_pressure_alpha_37187,
        aral_lance_pressure_idris_38164,
        aral_lyra_pressure_idris_39020,
        aral_alpha_pressure_lyra_39419,
        aral_alpha_pressure_lead_40088,
        aral_alpha_pressure_lead_40182,
        aral_alpha_pressure_tank_41310,
        aral_alpha_pressure_tank_41486,
        aral_alpha_pressure_ranged_41893,
        aral_alpha_pressure_lance_42519,
        aral_lance_pressure_lead_43730,
        aral_lance_pressure_idris_44315,
        aral_lance_pressure_idris_44737,
        aral_alpha_pressure_lance_44872,
        aral_alpha_pressure_lance_45329,
        aral_alpha_pressure_lead_45826,
        aral_alpha_pressure_tank_46239,
        aral_lance_pressure_alpha_46983,
        aral_lance_pressure_alpha_47519,
        aral_varya_pressure_idris_47848,
        aral_lyra_pressure_idris_51021,
        aral_lyra_pressure_alpha_53621,
        aral_lyra_pressure_idris_55044,
        aral_alpha_pressure_lyra_55266,
        aral_alpha_pressure_lyra_55429,
        aral_lance_pressure_alpha_56127,
        aral_varya_pressure_alpha_56315,
        aral_varya_pressure_alpha_56525,
        aral_alpha_pressure_varya_59205,
        aral_alpha_pressure_varya_59399,
        aral_lance_pressure_alpha_60941,
        aral_alpha_pressure_lance_61884,
        aral_alpha_pressure_tank_62133,
        aral_alpha_pressure_lead_62494,
        aral_alpha_pressure_lead_63187,
        aral_lyra_pressure_alpha_66651,
        aral_varya_pressure_alpha_67017,
        aral_varya_pressure_alpha_67274,
        aral_lyra_pressure_lorelai_70274,
        aral_lance_pressure_tank_70311,
        aral_lyra_pressure_tank_70580,
        aral_lance_pressure_idris_72277,
        aral_varya_pressure_tower_72875,
        aral_varya_pressure_tower_73137,
        aral_lyra_pressure_idris_73560,
        aral_varya_pressure_idris_73730,
        aral_alpha_pressure_lyra_74497,
        aral_lance_pressure_idris_75476,
        aral_lyra_pressure_idris_75546,
        aral_lance_pressure_alpha_75819,
        aral_lyra_pressure_idris_76672,
        aral_varya_pressure_alpha_76729,
        aral_alpha_pressure_lance_76946,
        aral_alpha_pressure_lance_78078,
        aral_alpha_pressure_tank_79389,
        aral_alpha_pressure_tank_80744,
        aral_alpha_pressure_tank_86966,
        aral_lance_pressure_alpha_87291,
        aral_lyra_pressure_idris_87957,
        aral_lyra_pressure_alpha_88723,
        aral_lance_pressure_alpha_89494,
        aral_varya_pressure_alpha_89862,
        aral_alpha_pressure_varya_90458,
        aral_varya_pressure_alpha_90478,
        aral_lyra_pressure_alpha_90828,
        aral_lyra_pressure_lead_92789,
        aral_lyra_pressure_idris_99070,
        aral_caine_pressure_reim_4489,
        aral_caine_pressure_ylva_6766,
        aral_caine_pressure_tower_12067,
        aral_caine_pressure_reim_12506,
        aral_caine_pressure_tank_13134,
        aral_caine_pressure_ylva_13304,
        aral_caine_pressure_ylva_13532,
        aral_ylva_pressure_tank_14467,
        aral_reim_pressure_tank_14689,
        aral_caine_pressure_tank_20283,
        aral_caine_pressure_tower_22739,
        aral_caine_pressure_ylva_23085,
        aral_caine_pressure_tank_23718,
        aral_caine_pressure_lead_24539,
        aral_caine_pressure_ylva_25986,
        aral_caine_pressure_tank_26253,
        aral_caine_pressure_tank_26446,
        aral_caine_pressure_tower_27821,
        aral_caine_pressure_lead_29459,
        aral_caine_pressure_lead_29570,
        aral_ylva_pressure_tank_30586,
        aral_ylva_pressure_tank_30701,
        aral_caine_pressure_ylva_30761,
        aral_reim_pressure_lead_32498,
        aral_caine_pressure_reim_33556,
        aral_reim_pressure_tank_38397,
        aral_caine_pressure_ylva_42218,
        aral_caine_pressure_ylva_42311,
        aral_caine_pressure_tank_42688,
        aral_reim_pressure_tank_44847,
        aral_caine_pressure_reim_4189,
        aral_reim_pressure_tank_12170,
        aral_caine_pressure_tank_16573,
        aral_celeste_pressure_tank_20419,
        aral_caine_pressure_tank_20943,
        aral_caine_pressure_ylva_22939,
        aral_caine_pressure_tank_24063,
        aral_caine_pressure_tank_29296,
        aral_caine_pressure_ylva_31075,
        aral_caine_pressure_ylva_31314,
        aral_celeste_pressure_tank_23834,
        aral_caine_pressure_tank_24226,
        aral_caine_pressure_tank_28616,
        aral_caine_pressure_ylva_31370,
        aral_ringo_pressure_tank_4758,
        aral_inara_pressure_tower_13611,
        aral_inara_pressure_tower_14043,
        aral_ringo_pressure_tower_14407,
        aral_ringo_pressure_glaive_18384,
        aral_ringo_pressure_amael_20879,
        aral_ringo_pressure_amael_21219,
        aral_amael_pressure_ringo_22115,
        aral_amael_pressure_ringo_22505,
        aral_ringo_pressure_tower_13241,
        aral_ringo_pressure_tank_17092,
        aral_ringo_pressure_glaive_18812,
        aral_ringo_pressure_amael_21302,
        aral_amael_pressure_ringo_22300,
        aral_ringo_pressure_glaive_18627,
        aral_amael_pressure_ringo_21447,
        aral_ringo_pressure_amael_21601,
        aral_ringo_pressure_amael_21509,
        aral_amael_pressure_ringo_21978,
        aral_ringo_pressure_amael_21415,
        aral_ringo_pressure_amael_20720,
        aral_ringo_pressure_tank_4542,
        aral_ardan_pressure_lead_6018,
        aral_ardan_pressure_tank_8353,
        aral_blackfeather_pressure_tank_8470,
        aral_ardan_pressure_tank_8734,
        aral_hero016_pressure_tank_9854,
        aral_hero016_pressure_ranged_13427,
        aral_ardan_pressure_ringo_14614,
        aral_ringo_pressure_ardan_14673,
        aral_blackfeather_pressure_tank_16016,
        aral_blackfeather_pressure_ranged_16419,
        aral_blackfeather_pressure_tank_17088,
        aral_blackfeather_pressure_tank_17234,
        aral_karas_pressure_lead_17451,
        aral_ringo_pressure_ranged_19474,
        aral_ringo_pressure_lead_19698,
        aral_karas_pressure_tank_21688,
        aral_karas_pressure_ranged_22742,
        aral_karas_pressure_tank_24453,
        aral_ardan_pressure_lead_26828,
        aral_ringo_pressure_ardan_27726,
        aral_ringo_pressure_lead_29533,
        aral_ringo_pressure_ranged_29828,
        aral_ardan_pressure_ranged_30960,
        aral_hero016_pressure_lead_32278,
        aral_ringo_pressure_ardan_37124,
        aral_ardan_pressure_ranged_37128,
        aral_hero016_pressure_ranged_37272,
        aral_hero016_pressure_ardan_37457,
        aral_ringo_pressure_ardan_38251,
        aral_ringo_pressure_tank_38646,
        aral_ringo_pressure_ardan_41717,
        aral_hero016_pressure_tank_42656,
        aral_hero016_pressure_ranged_43566,
        aral_karas_pressure_tank_44214,
        aral_karas_pressure_tank_44281,
        aral_hero016_pressure_ardan_45624,
        aral_karas_pressure_lead_46355,
        aral_ringo_pressure_karas_49258,
        aral_hero016_pressure_tank_49565,
        aral_hero016_pressure_tank_49706,
        aral_hero016_pressure_lead_49957,
        aral_ringo_pressure_ardan_51714,
        aral_ardan_pressure_hero016_52259,
        aral_ringo_pressure_ardan_52501,
        aral_ardan_pressure_ringo_56268,
        aral_karas_pressure_tank_58096,
        aral_karas_pressure_tank_60925,
        aral_ardan_pressure_ranged_63259,
        aral_karas_pressure_tank_64802,
        aral_ardan_pressure_tank_64815,
        aral_ringo_pressure_karas_66035,
        aral_ringo_pressure_ardan_66370,
        aral_ardan_pressure_ranged_69375,
        aral_hero016_pressure_ardan_72348,
        aral_hero016_pressure_ardan_72400,
        aral_ringo_pressure_karas_78704,
        aral_hero016_pressure_tank_79055,
        aral_hero016_pressure_tank_79239,
        aral_hero016_pressure_lead_79352,
        aral_ringo_pressure_tower_80199,
        aral_hero016_pressure_tower_80203,
        aral_ardan_pressure_ringo_83986,
        aral_ardan_pressure_hero016_84580,
        aral_ardan_pressure_tank_86134,
        aral_ardan_pressure_lead_86447,
        aral_karas_pressure_lead_88645,
        aral_karas_pressure_lead_90161,
        aral_karas_pressure_tower_90970,
        aral_hero016_pressure_karas_93489,
        aral_ardan_pressure_hero016_93905,
        aral_hero016_pressure_lead_96817,
        aral_ringo_pressure_ardan_97530,
        aral_hero016_pressure_ranged_98562,
        aral_saw_pressure_magnus_5042,
        aral_vox_pressure_tower_6886,
        aral_vox_pressure_tank_7448,
        aral_vox_pressure_lead_11172,
        aral_magnus_pressure_tower_12102,
        aral_vox_pressure_tower_12724,
        aral_vox_pressure_tank_13484,
        aral_baptiste_pressure_tank_13497,
        aral_baptiste_pressure_tower_14632,
        aral_vox_pressure_tower_14674,
        aral_baptiste_pressure_lead_16491,
        aral_magnus_pressure_turret_18357,
        aral_magnus_pressure_turret_18514,
        aral_vox_pressure_turret_18608,
        aral_vox_pressure_lead_19967,
        aral_vox_pressure_lead_20231,
        aral_vox_pressure_saw_22464,
        aral_vox_pressure_tower_12235,
        aral_vox_pressure_lead_13805,
        aral_vox_pressure_tower_14453,
        aral_magnus_pressure_tower_14469,
        aral_magnus_pressure_turret_18175,
        aral_vox_pressure_lead_19612,
        aral_vox_pressure_tower_15063,
        aral_vox_pressure_turret_18199,
        aral_ylva_pressure_tank_4101,
        aral_caine_pressure_hero010_5747,
        aral_caine_pressure_tank_9053,
        aral_caine_pressure_ranged_9849,
        aral_caine_pressure_ylva_10074,
        aral_caine_pressure_hero010_10544,
        aral_caine_pressure_lead_10711,
        aral_varya_pressure_tank_11512,
        aral_ylva_pressure_tank_12102,
        aral_varya_pressure_ranged_12700,
        aral_hero010_pressure_lead_12805,
        aral_caine_pressure_tank_13518,
        aral_hero010_pressure_caine_13891,
        aral_caine_pressure_lead_14543,
        aral_hero010_pressure_ranged_16846,
        aral_caine_pressure_ylva_17218,
        aral_caine_pressure_tank_17818,
        aral_caine_pressure_varya_18675,
        aral_caine_pressure_varya_19134,
        aral_hero010_pressure_tank_23002,
        aral_hero010_pressure_tower_23762,
        aral_caine_pressure_hero010_24731,
        aral_caine_pressure_ylva_26169,
        aral_ylva_pressure_caine_26737,
        aral_caine_pressure_ylva_27019,
        aral_hero010_pressure_caine_27235,
        aral_caine_pressure_hero010_27305,
        aral_hero010_pressure_lead_27546,
        aral_varya_pressure_tank_28437,
        aral_varya_pressure_tower_29146,
        aral_varya_pressure_lead_29926,
        aral_caine_pressure_hero010_32521,
        aral_caine_pressure_varya_33022,
        aral_caine_pressure_varya_33173,
        aral_ylva_pressure_lead_35746,
        aral_caine_pressure_tank_35782,
        aral_caine_pressure_tank_35889,
        aral_caine_pressure_lead_36128,
        aral_caine_pressure_tank_36711,
        aral_caine_pressure_tank_37711,
        aral_caine_pressure_ranged_38193,
        aral_hero010_pressure_tower_44342,
        aral_hero010_pressure_tank_45581,
        aral_ylva_pressure_tank_45780,
        aral_varya_pressure_tank_50139,
        aral_ylva_pressure_lead_50480,
        aral_varya_pressure_ranged_50717,
        aral_caine_pressure_ylva_52194,
        aral_caine_pressure_ylva_52470,
        aral_caine_pressure_varya_53319,
        aral_caine_pressure_varya_53407,
        aral_caine_pressure_hero010_53782,
        aral_caine_pressure_hero010_53910,
        aral_gwen_pressure_tower_9480,
        aral_gwen_pressure_tank_13495,
        aral_blackfeather_pressure_tank_13687,
        aral_gwen_pressure_tower_16674,
        aral_blackfeather_pressure_tower_17188,
        aral_blackfeather_pressure_tank_17893,
        aral_gwen_pressure_tank_20123,
        aral_blackfeather_pressure_tower_22373,
        aral_gwen_pressure_lead_24758,
        aral_ylva_pressure_lead_25072,
        aral_blackfeather_pressure_tank_37651,
        aral_blackfeather_pressure_tank_40427,
        aral_gwen_pressure_tank_40435,
        aral_gwen_pressure_tank_40877,
        aral_gwen_pressure_turret_41153,
        aral_blackfeather_pressure_tank_13873,
        aral_gwen_pressure_tank_13905,
        aral_gwen_pressure_tank_23866,
        aral_blackfeather_pressure_tank_37491,
        aral_blackfeather_pressure_tank_37811,
        aral_blackfeather_pressure_tower_16492,
        aral_gwen_pressure_tank_25134,
    );
    fn assert_twin_spear(id: &str) {
        let fixture = load(id);
        assert_eq!(fixture.expected_sequence.len(), 9);
        assert_trace_group(id);
    }
}

impl RoseChain {
    // The other attackers aren't part of this duel. Apply their captured
    // deltas to the simulation in order, leaving all six outgoing hits to the kit.
    fn advance(&self, r: &mut Replay, elapsed: u64) {
        if matches!(elapsed, 15 | 27 | 28 | 31) {
            let i = r.target_index();
            let mut room = r.client.room.lock().unwrap();
            let e = &mut room.world.entities;
            let hits = match elapsed {
                15 => {
                    let [x, y] = self.lead_position; // #17491
                    e.set_position(i, Position { x, y });
                    &self.return_fire[..3]
                }
                27 => &self.return_fire[3..],
                28 => {
                    // The shortened wave has no opposing line to hold the
                    // lead in reach at #17695. Stage it inside melee range.
                    e.set_position(i, Position { x: -3.5, y: 4. });
                    &[][..]
                }
                _ => {
                    assert_eq!(e.hp(i).to_bits(), 0x429510d2);
                    &[][..]
                }
            };
            for &bits in hits {
                e.set_hp(i, e.hp(i) + f32::from_bits(bits));
            }
        }
        match elapsed {
            15 => {
                let [x, height, y] = self.aim;
                r.request_point_cast_at(AbilitySlot::C, Position { x, y }, height);
            }
            28 => r.command(Command::Attack(r.target)),
            _ => r.client.step(&[]),
        }
    }
}

// 8454884c #17598..99. The retail client receives two compact grants.
// These handles are local to the capture. The simulated delivery reserves its own pair.
pub(super) fn rose_contact_grants(id: &str, source: u32, target: u32) -> [Message; 2] {
    use halcyon_protocol::{BuffApplication, BuffPrefix};
    load(id).retail_contact_grants.unwrap().map(|g| {
        assert_eq!(g.opcode, Opcode::ApplyBuffCompact);
        BuffApplication {
            prefix: BuffPrefix {
                source,
                target,
                definition: g.definition,
                instance: g.instance,
                duration_bits: g.duration_bits,
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    })
}

#[tokio::test]
async fn aral_blackfeather_rose_chain_17383() {
    let id = "aral_blackfeather_rose_chain_17383";
    let fixture = load(id);
    let (mut r, start) = run_action(&fixture);
    let source = u32::from(wire_id(r.subject));
    let target = u32::from(wire_id(r.target));
    let all = r.packets_since(start);
    let packets: Vec<_> = all
        .iter()
        .copied()
        .filter(|p| match (p.actor, p.detail) {
            (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                assert_eq!(victim, target);
                true
            }
            (ActorRoleOnWire::Subject, PacketDetail::PointPlay { .. }) => true,
            (
                ActorRoleOnWire::Subject,
                PacketDetail::Buff {
                    definition: Some(646 | 18 | 66),
                },
            ) => {
                assert_eq!(p.buff_source, Some(source));
                true
            }
            (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                p.impact_source == Some(source)
            }
            (ActorRoleOnWire::Subject, PacketDetail::HealthImpact { .. }) => {
                p.impact_source == Some(u32::MAX)
            }
            _ => false,
        })
        .collect();
    assert_eq!(packets.len(), 18);
    assert_eq!(packets.len(), fixture.expected_sequence.len());
    check(&fixture, &packets).unwrap();
    for (m, (instance, definition, duration_bits)) in rose_contact_grants(id, source, target)
        .iter()
        .zip([(5616, 645, 0x2e66), (5617, 641, 0x4700)])
    {
        assert!(m.is(Opcode::ApplyBuffCompact));
        let Fields::BuffApplication(grant) = m.fields().unwrap() else {
            panic!("expected compact grant")
        };
        let prefix = grant.prefix;
        assert_eq!(
            prefix,
            halcyon_protocol::BuffPrefix {
                source,
                target,
                instance,
                definition,
                duration_bits
            }
        );
    }
}

mod engagements {
    use super::*;

    traces!(
        assert_attack_opening,
        aral_alpha_engage_tank_9029,
        aral_alpha_engage_ranged_9498,
        aral_lance_engage_alpha_12242,
        aral_lyra_engage_alpha_12939,
        aral_lance_engage_tower_15355,
        aral_lyra_engage_tank_15953,
        aral_varya_engage_ranged_20276,
        aral_lance_engage_lead_21745,
        aral_lance_engage_lead_22087,
        aral_lance_engage_alpha_24746,
        aral_alpha_engage_lance_24755,
        aral_varya_engage_alpha_24930,
        aral_lance_engage_alpha_25099,
        aral_alpha_engage_lance_26160,
        aral_alpha_engage_lance_26393,
        aral_lyra_engage_alpha_29489,
        aral_lance_engage_tank_30874,
        aral_varya_engage_tank_31555,
        aral_varya_engage_tower_33401,
        aral_lyra_engage_tower_33431,
        aral_alpha_engage_varya_38209,
        aral_alpha_engage_lyra_39241,
        aral_alpha_engage_tank_39728,
        aral_alpha_engage_tank_39923,
        aral_alpha_engage_ranged_40478,
        aral_alpha_engage_lead_41684,
        aral_varya_engage_alpha_43939,
        aral_alpha_engage_tower_43943,
        aral_lance_engage_idris_44125,
        aral_alpha_engage_lance_44771,
        aral_alpha_engage_lead_45774,
        aral_idris_engage_tank_46163,
        aral_alpha_engage_lance_46782,
        aral_varya_engage_alpha_47314,
        aral_lyra_engage_idris_51398,
        aral_idris_engage_lance_53555,
        aral_lyra_engage_alpha_54398,
        aral_alpha_engage_lyra_54532,
        aral_varya_engage_alpha_54738,
        aral_alpha_engage_lyra_54906,
        aral_lance_engage_alpha_55420,
        aral_idris_engage_lyra_55433,
        aral_lance_engage_alpha_56606,
        aral_varya_engage_alpha_56692,
        aral_alpha_engage_varya_57150,
        aral_alpha_engage_varya_57311,
        aral_varya_engage_alpha_57704,
        aral_alpha_engage_lance_59512,
        aral_alpha_engage_lead_62425,
        aral_alpha_engage_tank_62976,
        aral_lyra_engage_alpha_65811,
        aral_alpha_engage_lyra_66761,
        aral_varya_engage_tank_68407,
        aral_lyra_engage_lorelai_69868,
        aral_varya_engage_idris_71909,
        aral_lance_engage_idris_71975,
        aral_varya_engage_tower_72608,
        aral_lyra_engage_idris_73917,
        aral_idris_engage_lance_75202,
        aral_alpha_engage_lance_75990,
        aral_lyra_engage_idris_76965,
        aral_lance_engage_alpha_77123,
        aral_varya_engage_alpha_77140,
        aral_alpha_engage_lance_77183,
        aral_varya_engage_alpha_77696,
        aral_lyra_engage_idris_77715,
        aral_lance_engage_alpha_77948,
        aral_alpha_engage_tank_79041,
        aral_alpha_engage_tank_79308,
        aral_idris_engage_lead_83141,
        aral_varya_engage_alpha_84391,
        aral_alpha_engage_tower_84781,
        aral_varya_engage_alpha_85661,
        aral_lance_engage_idris_85937,
        aral_lyra_engage_alpha_88330,
        aral_alpha_engage_varya_88416,
        aral_lyra_engage_alpha_90150,
        aral_lyra_engage_lead_92385,
        aral_lyra_engage_tank_94965,
        aral_lyra_engage_lead_95256,
        aral_varya_engage_turret_95912,
        aral_lyra_engage_turret_96084,
        aral_lyra_engage_idris_99414,
        aral_8033_ylva_engage_tank_14261,
        aral_8033_celeste_engage_tank_20274,
        aral_8033_ylva_engage_tank_22537,
        aral_8033_caine_engage_tank_28775,
        aral_8033_caine_engage_lead_29778,
        aral_8033_ylva_engage_tank_30740,
        aral_8033_amael_engage_turret_35486,
        aral_8033_ylva_engage_lead_40055,
        aral_b98d_ringo_engage_hero016_5909,
        aral_b98d_ringo_engage_amael_9931,
        aral_b98d_ringo_engage_tower_11019,
        aral_b98d_inara_engage_tower_11310,
        aral_b98d_ringo_engage_tank_11421,
        aral_b98d_ringo_engage_tower_13535,
        aral_b98d_inara_engage_tower_13732,
        aral_b98d_ringo_engage_tower_13882,
        aral_b98d_inara_engage_tower_14934,
        aral_b98d_lance_engage_tank_16960,
        aral_b98d_ringo_engage_tank_16988,
        aral_b98d_amael_engage_tank_25257,
        aral_b98d_amael_engage_ranged_25616,
        aral_8454_ringo_engage_tank_4630,
        aral_8454_karas_engage_lead_6107,
        aral_8454_ardan_engage_lead_6122,
        aral_8454_ardan_engage_ranged_6226,
        aral_8454_ringo_engage_ardan_7487,
        aral_8454_karas_engage_tank_8584,
        aral_8454_karas_engage_tank_8782,
        aral_8454_ringo_engage_blackfeather_8815,
        aral_8454_ardan_engage_lead_8995,
        aral_8454_ringo_engage_tank_9910,
        aral_8454_karas_engage_lead_9949,
        aral_8454_ringo_engage_tank_9983,
        aral_8454_hero016_engage_tank_10051,
        aral_8454_karas_engage_lead_10084,
        aral_8454_hero016_engage_tank_10104,
        aral_8454_ringo_engage_ardan_10815,
        aral_8454_ringo_engage_karas_10979,
        aral_8454_karas_engage_ringo_11039,
        aral_8454_hero016_engage_lead_12786,
        aral_8454_ringo_engage_lead_12854,
        aral_8454_hero016_engage_lead_12937,
        aral_8454_hero016_engage_ranged_13306,
        aral_8454_ringo_engage_ardan_14183,
        aral_8454_ardan_engage_ringo_14333,
        aral_8454_ringo_engage_ardan_14560,
        aral_8454_hero016_engage_ardan_14704,
        aral_8454_ardan_engage_tank_17153,
        aral_8454_ardan_engage_ranged_17552,
        aral_8454_ringo_engage_karas_18321,
        aral_8454_ringo_engage_ranged_19508,
        aral_8454_ringo_engage_ranged_19617,
        aral_8454_ringo_engage_lead_19780,
        aral_8454_ringo_engage_lead_19873,
        aral_8454_ringo_engage_tank_20330,
        aral_8454_ringo_engage_tank_20675,
        aral_8454_karas_engage_tank_21556,
        aral_8454_karas_engage_tank_21619,
        aral_8454_karas_engage_lead_21984,
        aral_8454_ardan_engage_lead_22103,
        aral_8454_ardan_engage_ringo_22715,
        aral_8454_ardan_engage_tank_24562,
        aral_8454_ardan_engage_tank_24928,
        aral_8454_karas_engage_lead_25045,
        aral_8454_ardan_engage_lead_25069,
        aral_8454_hero016_engage_lead_25177,
        aral_8454_ardan_engage_hero016_25798,
        aral_8454_karas_engage_lead_26688,
        aral_8454_ardan_engage_lead_27042,
        aral_8454_karas_engage_lead_27049,
        aral_8454_ardan_engage_ranged_27199,
        aral_8454_ardan_engage_ranged_27351,
        aral_8454_ringo_engage_ardan_27524,
        aral_8454_hero016_engage_tank_28648,
        aral_8454_ringo_engage_ardan_28892,
        aral_8454_ringo_engage_lead_29463,
        aral_8454_ardan_engage_tank_29560,
        aral_8454_ringo_engage_ranged_29881,
        aral_8454_hero016_engage_tank_31109,
        aral_8454_ringo_engage_tank_31539,
        aral_8454_hero016_engage_lead_31721,
        aral_8454_hero016_engage_lead_32000,
        aral_8454_ringo_engage_lead_32121,
        aral_8454_hero016_engage_ranged_32465,
        aral_8454_hero016_engage_ranged_32545,
        aral_8454_ringo_engage_ardan_32877,
        aral_8454_ardan_engage_tank_33099,
        aral_8454_ardan_engage_hero016_34591,
        aral_8454_ringo_engage_ardan_35969,
        aral_8454_ardan_engage_tank_36813,
        aral_8454_ardan_engage_lead_36980,
        aral_8454_hero016_engage_ardan_37603,
        aral_8454_hero016_engage_tank_38476,
        aral_8454_ringo_engage_tank_39203,
        aral_8454_hero016_engage_lead_39937,
        aral_8454_ringo_engage_ranged_40243,
        aral_8454_karas_engage_hero016_40930,
        aral_8454_ardan_engage_lead_40977,
        aral_8454_ringo_engage_karas_41014,
        aral_8454_ardan_engage_tank_41157,
        aral_8454_karas_engage_lead_41239,
        aral_8454_karas_engage_tank_41426,
        aral_8454_ardan_engage_ranged_41640,
        aral_8454_ringo_engage_ardan_41792,
        aral_8454_ardan_engage_hero016_41905,
        aral_8454_ringo_engage_ardan_41917,
        aral_8454_ringo_engage_tank_42608,
        aral_8454_ringo_engage_lead_43190,
        aral_8454_hero016_engage_ardan_44012,
        aral_8454_karas_engage_tank_44097,
        aral_8454_ardan_engage_lead_44548,
        aral_8454_ardan_engage_tank_44639,
        aral_8454_karas_engage_lead_44709,
        aral_8454_ardan_engage_lead_44730,
        aral_8454_karas_engage_ranged_44794,
        aral_8454_hero016_engage_ardan_45534,
        aral_8454_karas_engage_hero016_45616,
        aral_8454_karas_engage_hero016_45685,
        aral_8454_hero016_engage_tank_46308,
        aral_8454_karas_engage_lead_46832,
        aral_8454_hero016_engage_tank_46888,
        aral_8454_karas_engage_tank_47044,
        aral_8454_ringo_engage_karas_49237,
        aral_8454_ringo_engage_karas_49416,
        aral_8454_hero016_engage_lead_49822,
        aral_8454_ringo_engage_ranged_50093,
        aral_8454_ringo_engage_ranged_50195,
        aral_8454_hero016_engage_tower_51294,
        aral_8454_ringo_engage_ardan_51874,
        aral_8454_ardan_engage_hero016_51909,
        aral_8454_ardan_engage_hero016_52090,
        aral_8454_hero016_engage_ardan_52172,
        aral_8454_hero016_engage_ardan_52273,
        aral_8454_ringo_engage_ardan_52316,
        aral_8454_ardan_engage_tank_55258,
        aral_8454_ardan_engage_ringo_55650,
        aral_8454_hero016_engage_ardan_55704,
        aral_8454_hero016_engage_ardan_55835,
        aral_8454_ringo_engage_tank_56316,
        aral_8454_hero016_engage_lead_56708,
        aral_8454_ringo_engage_lead_56743,
        aral_8454_hero016_engage_lead_56746,
        aral_8454_ringo_engage_karas_57635,
        aral_8454_karas_engage_tank_57956,
        aral_8454_karas_engage_tank_58154,
        aral_8454_karas_engage_lead_58232,
        aral_8454_karas_engage_hero016_61578,
        aral_8454_ardan_engage_hero016_61735,
        aral_8454_ardan_engage_tank_62411,
        aral_8454_ardan_engage_tank_62653,
        aral_8454_ardan_engage_lead_62928,
        aral_8454_karas_engage_lead_62998,
        aral_8454_ardan_engage_ranged_63176,
        aral_8454_karas_engage_tower_64060,
        aral_8454_karas_engage_tower_64190,
        aral_8454_ardan_engage_tower_64265,
        aral_8454_karas_engage_tank_64499,
        aral_8454_karas_engage_tank_64597,
        aral_8454_ardan_engage_tank_64724,
        aral_8454_karas_engage_lead_64966,
        aral_8454_ardan_engage_lead_65101,
        aral_8454_ringo_engage_karas_65694,
        aral_8454_ardan_engage_ringo_66359,
        aral_8454_ringo_engage_ardan_66461,
        aral_8454_ardan_engage_lead_69179,
        aral_8454_ardan_engage_ranged_69311,
        aral_8454_ardan_engage_hero016_70190,
        aral_8454_ardan_engage_hero016_70440,
        aral_8454_hero016_engage_ardan_71872,
        aral_8454_hero016_engage_ardan_72443,
        aral_8454_ringo_engage_ardan_74518,
        aral_8454_hero016_engage_tank_74546,
        aral_8454_hero016_engage_ranged_75297,
        aral_8454_hero016_engage_ranged_75597,
        aral_8454_hero016_engage_lead_75733,
        aral_8454_hero016_engage_lead_75802,
        aral_8454_hero016_engage_tank_76205,
        aral_8454_ringo_engage_ranged_77158,
        aral_8454_ringo_engage_tank_77374,
        aral_8454_hero016_engage_tower_78039,
        aral_8454_ringo_engage_tower_78561,
        aral_8454_hero016_engage_tower_78571,
        aral_8454_karas_engage_ringo_78700,
        aral_8454_ringo_engage_karas_78781,
        aral_8454_karas_engage_hero016_78958,
        aral_8454_ringo_engage_tower_80018,
        aral_8454_ringo_engage_turret_82674,
        aral_8454_hero016_engage_turret_82878,
        aral_8454_hero016_engage_turret_83100,
        aral_8454_ardan_engage_tank_85989,
        aral_8454_karas_engage_lorelai_89573,
        aral_8454_karas_engage_lorelai_89625,
        aral_8454_ardan_engage_tower_90528,
        aral_8454_ardan_engage_tower_90688,
        aral_8454_ringo_engage_tank_91451,
        aral_8454_ringo_engage_lead_91710,
        aral_8454_ringo_engage_lead_92612,
        aral_8454_ardan_engage_ringo_97912,
        aral_36d9_vox_engage_tank_5154,
        aral_36d9_magnus_engage_tower_6913,
        aral_36d9_vox_engage_tower_7166,
        aral_36d9_baptiste_engage_tower_7170,
        aral_36d9_magnus_engage_tower_7406,
        aral_36d9_saw_engage_magnus_8056,
        aral_36d9_baptiste_engage_tower_12140,
        aral_36d9_vox_engage_tower_12361,
        aral_36d9_magnus_engage_tower_12455,
        aral_36d9_magnus_engage_tower_12562,
        aral_36d9_vox_engage_lead_13656,
        aral_36d9_magnus_engage_tower_14616,
        aral_36d9_baptiste_engage_tower_14708,
        aral_36d9_vox_engage_tower_14768,
        aral_36d9_magnus_engage_tower_14976,
        aral_36d9_baptiste_engage_lead_16613,
        aral_36d9_vox_engage_turret_17427,
        aral_36d9_magnus_engage_turret_18055,
        aral_36d9_baptiste_engage_turret_18593,
        aral_36d9_magnus_engage_crystal_19980,
        aral_36d9_magnus_engage_crystal_20114,
        aral_36d9_vox_engage_crystal_20694,
        aral_36d9_baptiste_engage_crystal_20698,
        aral_36d9_vox_engage_crystal_21209,
        aral_36d9_saw_engage_baptiste_21519,
        aral_36d9_saw_engage_baptiste_22341,
        aral_2bec_caine_engage_tank_9216,
        aral_2bec_caine_engage_ranged_9663,
        aral_2bec_varya_engage_tank_12094,
        aral_2bec_hero010_engage_lead_12997,
        aral_2bec_varya_engage_lead_13012,
        aral_2bec_caine_engage_tank_13362,
        aral_2bec_caine_engage_ranged_13721,
        aral_2bec_caine_engage_tank_14130,
        aral_2bec_hero010_engage_tank_20613,
        aral_2bec_hero010_engage_tank_20753,
        aral_2bec_ylva_engage_tank_22993,
        aral_2bec_ylva_engage_caine_26294,
        aral_2bec_varya_engage_tank_28928,
        aral_2bec_hero010_engage_tower_29396,
        aral_2bec_varya_engage_tower_29521,
        aral_2bec_varya_engage_lead_29767,
        aral_2bec_caine_engage_ranged_33506,
        aral_2bec_caine_engage_tank_34327,
        aral_2bec_caine_engage_tank_34509,
        aral_2bec_caine_engage_ranged_38285,
        aral_2bec_ylva_engage_tank_40728,
        aral_2bec_ylva_engage_lead_41102,
        aral_2bec_caine_engage_tank_43833,
        aral_2bec_caine_engage_tank_43987,
        aral_2bec_hero010_engage_tower_44005,
        aral_2bec_ylva_engage_caine_45090,
        aral_2bec_varya_engage_lead_45905,
        aral_2bec_hero010_engage_lead_45954,
        aral_2bec_ylva_engage_turret_48114,
        aral_2bec_ylva_engage_turret_48459,
        aral_2bec_ylva_engage_yates_49784,
        aral_2f70_ylva_engage_tower_22322,
        aral_2f70_idris_engage_tank_27964,
        aral_2f70_skye_engage_tank_30702,
        aral_2f70_idris_engage_lead_31932,
        aral_2f70_idris_engage_ranged_32588,
        aral_2f70_idris_engage_ranged_32720,
        aral_2f70_idris_engage_tank_33597,
        rise_alpha_engage_melee_10499,
        rise_skye_engage_melee_10652,
        rise_skye_engage_melee_10851,
        rise_alpha_engage_melee_11578,
        rise_alpha_engage_ranged_12475,
        rise_skye_engage_siege_12731,
        rise_alpha_engage_ranged_12781,
        rise_inara_engage_melee_13763,
        rise_skye_engage_siege_14044,
        rise_varya_engage_melee_14361,
        rise_inara_engage_melee_14413,
        rise_varya_engage_melee_14828,
        rise_skye_engage_ranged_15226,
        rise_inara_engage_melee_15343,
        rise_inara_engage_siege_17311,
        rise_skye_engage_melee_18379,
        rise_idris_engage_siege_20255,
        rise_idris_engage_siege_21352,
        rise_idris_engage_ranged_22078,
        rise_idris_engage_melee_23530,
        rise_inara_engage_melee_24896,
        rise_skye_engage_ranged_25888,
        rise_varya_engage_melee_25932,
        rise_idris_engage_siege_27027,
        rise_varya_engage_siege_28474,
        rise_skye_engage_melee_31103,
        rise_skye_engage_melee_31463,
        rise_inara_engage_melee_32623,
        rise_skye_engage_siege_32717,
        rise_skye_engage_siege_35110,
        rise_skye_engage_ranged_36567,
        rise_baron_engage_melee_38995,
        rise_idris_engage_ranged_41925,
    );
}

// The receipt starts with the energy debit. Keep the play and all its
// immediate grants, overrides and stat updates together on the receiving seat.
mod sustained_releases {
    use super::*;

    fn assert_self_release(id: &str) {
        let fixture = load(id);
        let (mut r, start) = run_action(&fixture);
        let source = u32::from(wire_id(r.subject));
        let packets = r.packets_since(start);
        check(&fixture, &packets).unwrap();
        let plays: Vec<_> = packets
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayTargetAbility
            })
            .collect();
        assert_eq!(plays.len(), 1, "{id}");
        let (at, play) = plays[0];
        assert!(matches!(
            play.detail,
            PacketDetail::TargetPlay {
                target: u32::MAX,
                ..
            }
        ));
        let receipt = &packets[at - 1..at - 1 + fixture.expected_sequence.len()];
        for (step, p) in fixture.expected_sequence.iter().zip(receipt) {
            assert!(step.accepts(*p), "{id}: {p:?}");
            if p.opcode == Opcode::ApplyBuffCompact {
                assert_eq!(p.buff_source, Some(source));
                assert!(p.instance.unwrap() > 0);
            }
        }
    }

    fn assert_follow_up(id: &str) {
        let fixture = load(id);
        let (mut r, start) = run_action(&fixture);
        let source = u32::from(wire_id(r.subject));
        let victim = u32::from(wire_id(r.target));
        let packets = r.packets_since(start);
        let mut hands = Vec::new();
        let mut handles = std::collections::BTreeSet::new();
        let mut actions = Vec::new();
        for p in packets {
            if p.actor != ActorRoleOnWire::Subject {
                continue;
            }
            match p.detail {
                PacketDetail::TargetPlay { selector, target } => {
                    assert_eq!(target, victim);
                    hands.push(selector);
                }
                PacketDetail::Coordinates { .. } => {}
                PacketDetail::Buff {
                    definition: Some(61 | 66),
                } => {
                    assert_eq!(p.buff_source, Some(source));
                    let instance = p.instance.unwrap();
                    assert!(instance > 0 && handles.insert(instance));
                }
                _ => continue,
            }
            actions.push(p);
        }
        assert_eq!(hands.len(), 2);
        assert_ne!(hands[0], hands[1]);
        assert_eq!(actions.len(), fixture.expected_sequence.len(), "{id}");
        check(&fixture, &actions).unwrap();
    }

    traces!(
        assert_self_release,
        aral_2bec_ylva_charge_16864,
        aral_2f70_ylva_charge_7150,
        aral_8033_ylva_charge_41956,
        aral_8033_ylva_charge_13213,
        rise_tony_jawbreaker_12464,
        rise_tony_self_16136,
        rise_tony_self_20029,
        rise_tony_self_25981,
        rise_tony_self_30915,
        rise_tony_self_36465,
        rise_tony_self_41640,
        rise_tony_self_16966,
        rise_tony_self_21310,
        rise_tony_self_27050,
        rise_tony_self_34722,
        rise_tony_self_38910,
        aral_8033_ylva_self_22796,
        aral_8033_ylva_self_29670,
        aral_8033_ylva_self_35758,
        aral_8033_reim_chill_9955,
        aral_8033_reim_chill_15370,
        aral_8033_reim_chill_22473,
        aral_8033_reim_chill_31632,
        aral_8033_reim_chill_33807,
        aral_8033_reim_chill_37790,
        aral_8033_reim_chill_43492,
        aral_b98d_ringo_twirling_5577,
        aral_b98d_ringo_twirling_6571,
        aral_b98d_ringo_twirling_9509,
        aral_b98d_ringo_twirling_10580,
        aral_b98d_ringo_twirling_15360,
        aral_b98d_ringo_twirling_16611,
        aral_b98d_ringo_twirling_22371,
        aral_8454_ringo_twirling_3478,
        aral_8454_ringo_twirling_4414,
        aral_8454_ringo_twirling_9971,
        aral_8454_ringo_twirling_11008,
        aral_8454_ringo_twirling_14153,
        aral_8454_ringo_twirling_15821,
        aral_8454_ringo_twirling_23148,
        aral_8454_ringo_twirling_27515,
        aral_8454_ringo_twirling_31521,
        aral_8454_ringo_twirling_33711,
        aral_8454_ringo_twirling_41772,
        aral_8454_ringo_twirling_42596,
        aral_8454_ringo_twirling_49400,
        aral_8454_ringo_twirling_50718,
        aral_8454_ringo_twirling_56735,
        aral_8454_ringo_twirling_65766,
        aral_8454_ringo_twirling_74552,
        rise_inara_dance_15038,
        rise_inara_dance_17465,
        rise_inara_dance_29579,
        rise_inara_dance_32161,
    );

    traces!(
        assert_follow_up,
        aral_ff8a_lance_follow_up_21745,
        aral_ff8a_lance_follow_up_22087,
        aral_ff8a_alpha_follow_up_40088,
        aral_ff8a_alpha_follow_up_46136,
        aral_ff8a_alpha_follow_up_62133,
        aral_ff8a_alpha_follow_up_79308,
        aral_8033_celeste_follow_up_17113,
        aral_8033_celeste_follow_up_26431,
        aral_8033_ylva_follow_up_36364,
        aral_b98d_ringo_follow_up_4758,
        aral_b98d_ringo_follow_up_4969,
        aral_b98d_amael_follow_up_23366,
        aral_8454_ringo_follow_up_4103,
        aral_8454_hero016_follow_up_4244,
        aral_8454_hero016_follow_up_4320,
        aral_8454_hero016_follow_up_4848,
        aral_8454_blackfeather_follow_up_8270,
        aral_8454_hero016_follow_up_9854,
        aral_8454_karas_follow_up_9949,
        aral_8454_hero016_follow_up_10051,
        aral_8454_hero016_follow_up_12786,
        aral_8454_hero016_follow_up_13306,
        aral_8454_ardan_follow_up_17552,
        aral_8454_ringo_follow_up_19508,
        aral_8454_ringo_follow_up_19780,
        aral_8454_ardan_follow_up_27199,
        aral_8454_ringo_follow_up_29828,
        aral_8454_hero016_follow_up_32465,
        aral_8454_hero016_follow_up_49822,
        aral_8454_ringo_follow_up_50093,
        aral_8454_karas_follow_up_58096,
        aral_8454_hero016_follow_up_75733,
        aral_8454_ringo_follow_up_91623,
        aral_36d9_vox_follow_up_5010,
        aral_36d9_vox_follow_up_7644,
        aral_36d9_vox_follow_up_8377,
        aral_36d9_vox_follow_up_11013,
        aral_36d9_vox_follow_up_16443,
        aral_36d9_magnus_follow_up_19095,
        aral_36d9_magnus_follow_up_19291,
        aral_36d9_magnus_follow_up_19621,
        aral_36d9_magnus_follow_up_19980,
        aral_36d9_vox_follow_up_20479,
        aral_36d9_vox_follow_up_20694,
        aral_36d9_vox_follow_up_20784,
        aral_36d9_vox_follow_up_20989,
        aral_2bec_hero010_follow_up_12591,
        aral_2bec_hero010_follow_up_12805,
        aral_2bec_hero010_follow_up_27438,
        aral_2f70_blackfeather_follow_up_5774,
        aral_2f70_blackfeather_follow_up_6182,
        aral_2f70_blackfeather_follow_up_6748,
        aral_2f70_blackfeather_follow_up_36394,
        aral_2f70_blackfeather_follow_up_36584,
        aral_2f70_blackfeather_follow_up_37651,
    );

    fn assert_shop2(id: &str) {
        release_chains::assert_cart(id, 2);
    }
    traces!(
        assert_shop2,
        aral_8033_reim_cart2_2421,
        aral_8033_reim_cart2_40876,
        aral_8033_reim_cart2_41239,
        aral_b98d_inara_cart2_3885,
        aral_8454_ardan_cart2_1737,
        aral_8454_karas_cart2_3815,
        aral_2bec_yates_cart2_2201,
        aral_2bec_hero010_cart2_34628,
        aral_2f70_blackfeather_cart2_4142,
    );

    fn assert_shop3(id: &str) {
        release_chains::assert_cart(id, 3);
    }
    traces!(assert_shop3, aral_8454_hero016_cart3_62158,);

    fn assert_payment_2(id: &str) {
        check_income(&load(id), 2);
    }
    traces!(
        assert_payment_2,
        aral_ff8a_lyra_sustain_7767_2,
        aral_ff8a_lyra_sustain_15769_2,
        aral_8033_reim_sustain_6216_2,
        aral_8033_celeste_sustain_12973_2,
        aral_8033_celeste_sustain_24741_2,
        aral_8033_reim_sustain_38636_2,
        aral_b98d_ringo_sustain_6793_2,
        aral_8454_ringo_sustain_15621_2,
        aral_8454_lorelai_sustain_65404_2,
        aral_8454_lorelai_sustain_65918_2,
        aral_36d9_baptiste_sustain_7736_2,
        aral_36d9_magnus_sustain_14918_2,
        aral_36d9_baptiste_sustain_15981_2,
        aral_36d9_petal_threshold_22293_2,
        aral_36d9_magnus_sustain_22301_2,
        aral_2bec_hero010_sustain_32157_2,
        aral_2bec_hero010_sustain_40635_2,
        aral_2bec_hero010_sustain_44915_2,
        aral_2bec_varya_sustain_53411_2,
        aral_2f70_ylva_sustain_8491_2,
        rise_skye_threshold_25166_2,
        rise_varya_sustain_38052_2,
        rise_varya_sustain_38160_2,
        rise_tony_sustain_41669_2,
    );

    fn assert_payment_3(id: &str) {
        check_income(&load(id), 3);
    }
    traces!(
        assert_payment_3,
        aral_ff8a_alpha_sustain_36827_3,
        aral_ff8a_lyra_sustain_54427_3,
        aral_ff8a_lyra_threshold_55981_3,
        aral_ff8a_lyra_sustain_56476_3,
        aral_ff8a_varya_sustain_59202_3,
        aral_ff8a_alpha_sustain_75956_3,
        aral_ff8a_varya_threshold_92832_3,
        aral_8033_reim_sustain_17621_3,
        aral_8033_ylva_threshold_19184_3,
        aral_8033_ylva_sustain_42131_3,
        aral_b98d_amael_sustain_6644_3,
        aral_b98d_amael_sustain_10452_3,
        aral_b98d_glaive_sustain_19523_3,
        aral_b98d_amael_sustain_20232_3,
        aral_8454_karas_sustain_6516_3,
        aral_8454_ardan_sustain_9816_3,
        aral_8454_karas_sustain_10299_3,
        aral_8454_hero016_sustain_19134_3,
        aral_8454_hero016_threshold_21545_3,
        aral_8454_lorelai_sustain_29368_3,
        aral_8454_karas_sustain_31167_3,
        aral_8454_karas_sustain_33681_3,
        aral_8454_lorelai_sustain_39598_3,
        aral_8454_karas_sustain_48890_3,
        aral_8454_lorelai_sustain_64869_3,
        aral_8454_lorelai_threshold_65404_3,
        aral_36d9_magnus_sustain_5720_3,
        aral_36d9_vox_threshold_8178_3,
        aral_36d9_saw_sustain_9297_3,
        aral_36d9_vox_sustain_9861_3,
        aral_36d9_magnus_sustain_9865_3,
        aral_36d9_baptiste_sustain_10322_3,
        aral_36d9_saw_sustain_21706_3,
        aral_2bec_hero010_sustain_3334_3,
        aral_2bec_caine_threshold_13675_3,
        aral_2bec_hero010_sustain_23895_3,
        aral_2bec_caine_sustain_44653_3,
        aral_2bec_yates_threshold_49127_3,
        aral_2bec_yates_sustain_49316_3,
        aral_2bec_varya_sustain_51018_3,
        aral_2bec_caine_sustain_52969_3,
        aral_2f70_ylva_sustain_15872_3,
        aral_2f70_ylva_sustain_26451_3,
        aral_2f70_ylva_sustain_39386_3,
        aral_2f70_skye_sustain_39610_3,
        rise_baron_sustain_23448_3,
        rise_baron_sustain_37727_3,
        rise_varya_sustain_38374_3,
    );

    fn assert_payment_4(id: &str) {
        check_income(&load(id), 4);
    }
    traces!(
        assert_payment_4,
        aral_ff8a_varya_sustain_5649_4,
        aral_ff8a_lyra_sustain_8817_4,
        aral_ff8a_alpha_sustain_10392_4,
        aral_ff8a_lyra_sustain_24855_4,
        aral_ff8a_varya_sustain_33623_4,
        aral_ff8a_alpha_sustain_38498_4,
        aral_ff8a_lyra_sustain_39590_4,
        aral_ff8a_varya_sustain_44337_4,
        aral_ff8a_lorelai_sustain_45896_4,
        aral_ff8a_varya_sustain_46574_4,
        aral_ff8a_alpha_sustain_47586_4,
        aral_ff8a_lyra_sustain_49448_4,
        aral_ff8a_varya_sustain_65315_4,
        aral_ff8a_lorelai_sustain_65833_4,
        aral_ff8a_lyra_sustain_67406_4,
        aral_ff8a_varya_sustain_68547_4,
        aral_ff8a_varya_sustain_72646_4,
        aral_ff8a_lyra_sustain_78477_4,
        aral_ff8a_varya_sustain_83115_4,
        aral_ff8a_varya_sustain_85694_4,
        aral_8033_celeste_sustain_4452_4,
        aral_8033_caine_sustain_8982_4,
        aral_8033_reim_sustain_10111_4,
        aral_8033_caine_sustain_12860_4,
        aral_8033_ylva_sustain_15517_4,
        aral_8033_caine_sustain_19343_4,
        aral_8033_reim_sustain_19921_4,
        aral_8033_caine_sustain_25012_4,
        aral_8033_reim_sustain_25127_4,
        aral_8033_ylva_sustain_29713_4,
        aral_8033_ylva_sustain_30801_4,
        aral_8033_caine_threshold_31621_4,
        aral_8033_caine_sustain_31764_4,
        aral_8033_celeste_threshold_38191_4,
        aral_8033_ylva_sustain_39805_4,
        aral_8033_ylva_sustain_42682_4,
        aral_8033_caine_sustain_43222_4,
        aral_8033_amael_threshold_45037_4,
        aral_b98d_ringo_sustain_6071_4,
        aral_b98d_inara_sustain_8244_4,
        aral_b98d_ringo_sustain_10142_4,
        aral_b98d_inara_sustain_12659_4,
        aral_b98d_inara_sustain_13890_4,
        aral_b98d_inara_sustain_22034_4,
        aral_b98d_ringo_sustain_23066_4,
        aral_8454_ringo_sustain_3740_4,
        aral_8454_hero016_sustain_5952_4,
        aral_8454_hero016_sustain_10629_4,
        aral_8454_lorelai_sustain_13509_4,
        aral_8454_karas_threshold_17764_4,
        aral_8454_hero016_sustain_24060_4,
        aral_8454_ardan_sustain_27970_4,
        aral_8454_hero016_threshold_29948_4,
        aral_8454_hero016_sustain_33300_4,
        aral_8454_lorelai_sustain_33428_4,
        aral_8454_lorelai_sustain_40639_4,
        aral_8454_hero016_sustain_41971_4,
        aral_8454_ardan_sustain_41974_4,
        aral_8454_ringo_sustain_43999_4,
        aral_8454_hero016_sustain_47408_4,
        aral_8454_ringo_sustain_57898_4,
        aral_8454_ardan_sustain_63416_4,
        aral_8454_lorelai_sustain_79389_4,
        aral_36d9_saw_sustain_5547_4,
        aral_36d9_vox_sustain_5716_4,
        aral_36d9_baptiste_sustain_6714_4,
        aral_36d9_hero009_sustain_9309_4,
        aral_36d9_hero009_sustain_15049_4,
        aral_36d9_vox_sustain_17364_4,
        aral_36d9_baptiste_sustain_17373_4,
        aral_2bec_varya_sustain_6730_4,
        aral_2bec_caine_sustain_8047_4,
        aral_2bec_caine_sustain_15714_4,
        aral_2bec_ylva_sustain_19431_4,
        aral_2bec_varya_sustain_19888_4,
        aral_2bec_varya_sustain_20729_4,
        aral_2bec_yates_sustain_20994_4,
        aral_2bec_varya_sustain_21094_4,
        aral_2bec_varya_sustain_21655_4,
        aral_2bec_caine_sustain_25470_4,
        aral_2bec_varya_sustain_28076_4,
        aral_2bec_varya_threshold_29981_4,
        aral_2bec_caine_sustain_32978_4,
        aral_2bec_hero010_sustain_33513_4,
        aral_2bec_varya_sustain_34300_4,
        aral_2bec_ylva_sustain_35286_4,
        aral_2bec_varya_sustain_36074_4,
        aral_2bec_varya_sustain_36394_4,
        aral_2bec_varya_sustain_36826_4,
        aral_2bec_caine_sustain_37111_4,
        aral_2bec_ylva_sustain_37274_4,
        aral_2bec_varya_sustain_43081_4,
        aral_2bec_varya_sustain_53467_4,
        aral_2f70_gwen_sustain_8034_4,
        aral_2f70_skye_sustain_19464_4,
        aral_2f70_ylva_sustain_27099_4,
        aral_2f70_gwen_sustain_30055_4,
        aral_2f70_skye_sustain_30971_4,
        aral_2f70_ylva_sustain_35315_4,
        aral_2f70_ylva_sustain_37910_4,
        aral_2f70_skye_sustain_40573_4,
        rise_baron_sustain_10788_4,
        rise_skye_sustain_19510_4,
        rise_skye_sustain_33198_4,
        rise_varya_sustain_38793_4,
    );

    fn assert_payment_5(id: &str) {
        check_income(&load(id), 5);
    }
    traces!(
        assert_payment_5,
        aral_ff8a_varya_threshold_32073_5,
        aral_ff8a_varya_threshold_83000_5,
        aral_8033_reim_threshold_8965_5,
        aral_8033_celeste_sustain_17631_5,
        aral_8033_amael_sustain_22978_5,
        aral_8033_amael_sustain_29874_5,
        aral_8033_celeste_sustain_40058_5,
        aral_8033_caine_threshold_40064_5,
        aral_b98d_glaive_sustain_8096_5,
        aral_b98d_ringo_sustain_18310_5,
        aral_8454_ringo_sustain_7184_5,
        aral_8454_hero016_threshold_15093_5,
        aral_8454_karas_sustain_23265_5,
        aral_8454_lorelai_threshold_30880_5,
        aral_8454_ringo_sustain_41819_5,
        aral_8454_karas_sustain_45955_5,
        aral_8454_ringo_threshold_64313_5,
        aral_36d9_magnus_threshold_21716_5,
        aral_2bec_hero010_sustain_13424_5,
        aral_2bec_varya_threshold_17911_5,
        aral_2f70_ylva_sustain_21709_5,
        aral_2f70_gwen_sustain_22075_5,
        aral_2f70_gwen_threshold_26455_5,
        aral_2f70_skye_sustain_30058_5,
        rise_tony_threshold_20762_5,
    );

    fn assert_payment_6(id: &str) {
        check_income(&load(id), 6);
    }
    traces!(
        assert_payment_6,
        aral_8033_amael_sustain_34044_6,
        aral_8033_celeste_sustain_37205_6,
        aral_8454_ringo_sustain_11334_6,
        aral_8454_lorelai_sustain_22695_6,
        aral_8454_karas_sustain_29790_6,
        aral_8454_ringo_sustain_50790_6,
        aral_2bec_hero010_sustain_25475_6,
        aral_2f70_gwen_sustain_28881_6,
        aral_2f70_skye_threshold_35111_6,
        rise_tony_sustain_20059_6,
    );

    fn assert_payment_7(id: &str) {
        check_income(&load(id), 7);
    }
    traces!(
        assert_payment_7,
        aral_ff8a_varya_sustain_7629_7,
        aral_ff8a_varya_sustain_12579_7,
        aral_ff8a_lorelai_threshold_16231_7,
        aral_ff8a_varya_sustain_22052_7,
        aral_ff8a_lorelai_threshold_32290_7,
        aral_ff8a_varya_sustain_35478_7,
        aral_ff8a_varya_threshold_46418_7,
        aral_ff8a_varya_sustain_48387_7,
        aral_ff8a_varya_threshold_56428_7,
        aral_ff8a_varya_sustain_56852_7,
        aral_ff8a_varya_threshold_68536_7,
        aral_ff8a_varya_sustain_71364_7,
        aral_ff8a_varya_sustain_85227_7,
        aral_ff8a_lorelai_threshold_90853_7,
        aral_8033_ylva_sustain_4448_7,
        aral_8033_amael_sustain_4635_7,
        aral_8033_ylva_threshold_11665_7,
        aral_8033_kinetic_threshold_13393_7,
        aral_8033_amael_sustain_15539_7,
        aral_8033_ylva_sustain_23940_7,
        aral_8033_kinetic_threshold_25008_7,
        aral_8033_kinetic_threshold_37209_7,
        aral_b98d_hero016_threshold_10567_7,
        aral_b98d_glaive_sustain_15319_7,
        aral_b98d_amael_threshold_17643_7,
        aral_b98d_amael_sustain_20987_7,
        aral_b98d_hero016_threshold_21195_7,
        aral_8454_ringo_sustain_27630_7,
        aral_8454_ringo_sustain_36094_7,
        aral_8454_karas_sustain_38534_7,
        aral_8454_lorelai_threshold_42930_7,
        aral_8454_lorelai_threshold_53261_7,
        aral_8454_karas_sustain_59971_7,
        aral_36d9_petal_threshold_11332_7,
        aral_36d9_saw_threshold_19132_7,
        aral_36d9_hero009_threshold_21023_7,
        aral_2bec_varya_sustain_7924_7,
        aral_2bec_varya_threshold_8970_7,
        aral_2bec_varya_sustain_9090_7,
        aral_2bec_yates_threshold_10265_7,
        aral_2bec_varya_sustain_18569_7,
        aral_2bec_yates_threshold_31925_7,
        aral_2bec_varya_sustain_32836_7,
        aral_2bec_varya_threshold_42510_7,
        aral_2bec_varya_sustain_45519_7,
        aral_2f70_shin_threshold_13625_7,
        aral_2f70_skye_sustain_15506_7,
        aral_2f70_skye_sustain_24620_7,
        aral_2f70_shin_threshold_27557_7,
        aral_2f70_shin_threshold_41462_7,
        rise_varya_sustain_10510_7,
        rise_inara_sustain_10601_7,
        rise_tony_sustain_21521_7,
        rise_varya_sustain_25614_7,
        rise_inara_sustain_27610_7,
        rise_tony_sustain_28772_7,
        rise_baron_threshold_33509_7,
    );
}

mod release_sight {
    use super::*;

    traces!(
        assert_attack_opening,
        rise_tony_big_bear_14107,
        rise_tony_crystal_treant_19387,
        rise_alpha_outer_28778,
        aral_ff8a_lance_strike_alpha_12758,
        aral_ff8a_lyra_strike_alpha_13177,
        aral_ff8a_lyra_strike_tank_21837,
        aral_ff8a_varya_strike_alpha_25404,
        aral_ff8a_lance_strike_alpha_25450,
        aral_ff8a_lance_strike_alpha_25768,
        aral_ff8a_varya_strike_alpha_25794,
        aral_ff8a_alpha_strike_lance_26738,
        aral_ff8a_alpha_strike_lance_26940,
        aral_ff8a_alpha_strike_lance_27186,
        aral_ff8a_alpha_strike_lance_27445,
        aral_ff8a_lance_strike_alpha_28281,
        aral_ff8a_alpha_strike_lance_28459,
        aral_ff8a_lance_strike_alpha_28988,
        aral_ff8a_alpha_strike_lance_29343,
        aral_ff8a_lance_strike_alpha_29441,
        aral_ff8a_alpha_strike_lance_29576,
        aral_ff8a_lance_strike_alpha_29732,
        aral_ff8a_lance_strike_alpha_29860,
        aral_ff8a_alpha_strike_lance_29919,
        aral_ff8a_varya_strike_alpha_30081,
        aral_ff8a_alpha_strike_lance_30085,
        aral_ff8a_lance_strike_alpha_30207,
        aral_ff8a_varya_strike_tower_33657,
        aral_ff8a_lyra_strike_tower_33746,
        aral_ff8a_varya_strike_tower_34049,
        aral_ff8a_lyra_strike_tower_34226,
        aral_ff8a_alpha_strike_tank_41403,
        aral_ff8a_alpha_strike_ranged_41808,
        aral_ff8a_alpha_strike_lance_44992,
        aral_ff8a_alpha_strike_lance_48107,
        aral_ff8a_alpha_strike_lance_48188,
        aral_ff8a_varya_strike_alpha_48326,
        aral_ff8a_alpha_strike_lance_48695,
        aral_ff8a_alpha_strike_lance_53548,
        aral_ff8a_alpha_strike_lance_53704,
        aral_ff8a_lyra_strike_idris_53912,
        aral_ff8a_alpha_strike_lyra_55031,
        aral_ff8a_lyra_strike_idris_55389,
        aral_ff8a_varya_strike_alpha_55778,
        aral_ff8a_varya_strike_alpha_56024,
        aral_ff8a_varya_strike_alpha_57074,
        aral_ff8a_lance_strike_alpha_57084,
        aral_ff8a_lance_strike_alpha_57321,
        aral_ff8a_lance_strike_alpha_57547,
        aral_ff8a_alpha_strike_varya_57627,
        aral_ff8a_alpha_strike_varya_58214,
        aral_ff8a_varya_strike_alpha_58316,
        aral_ff8a_alpha_strike_varya_58401,
        aral_ff8a_varya_strike_alpha_58675,
        aral_ff8a_varya_strike_alpha_58838,
        aral_ff8a_varya_strike_alpha_59044,
        aral_ff8a_alpha_strike_varya_59048,
        aral_ff8a_varya_strike_alpha_59273,
        aral_ff8a_lance_strike_alpha_59484,
        aral_ff8a_alpha_strike_lance_59646,
        aral_ff8a_alpha_strike_lance_60129,
        aral_ff8a_alpha_strike_lance_60288,
        aral_ff8a_alpha_strike_lance_61459,
        aral_ff8a_alpha_strike_lance_61566,
        aral_ff8a_lance_strike_alpha_61607,
        aral_ff8a_lance_strike_alpha_61706,
        aral_ff8a_alpha_strike_lance_61756,
        aral_ff8a_alpha_strike_lead_62845,
        aral_ff8a_alpha_strike_lead_63303,
        aral_ff8a_lyra_strike_alpha_66138,
        aral_ff8a_lance_strike_idris_74186,
        aral_ff8a_lance_strike_idris_75211,
        aral_ff8a_lance_strike_idris_76378,
        aral_ff8a_alpha_strike_lance_76621,
        aral_ff8a_alpha_strike_lance_76843,
        aral_ff8a_lyra_strike_idris_77267,
        aral_ff8a_alpha_strike_lance_77303,
        aral_ff8a_alpha_strike_lance_77589,
        aral_ff8a_alpha_strike_lance_77821,
        aral_ff8a_lyra_strike_idris_78022,
        aral_ff8a_lyra_strike_idris_78314,
        aral_ff8a_lance_strike_alpha_78349,
        aral_ff8a_alpha_strike_tank_79144,
        aral_ff8a_alpha_strike_tank_80438,
        aral_ff8a_alpha_strike_tank_80843,
        aral_ff8a_alpha_strike_tank_82700,
        aral_ff8a_alpha_strike_tank_82777,
        aral_ff8a_lance_strike_alpha_84650,
        aral_ff8a_lyra_strike_idris_87346,
        aral_ff8a_varya_strike_idris_87425,
        aral_ff8a_varya_strike_idris_87953,
        aral_ff8a_lance_strike_alpha_88375,
        aral_ff8a_varya_strike_alpha_88385,
        aral_ff8a_lance_strike_alpha_88572,
        aral_ff8a_varya_strike_alpha_88616,
        aral_ff8a_alpha_strike_varya_88791,
        aral_ff8a_lyra_strike_alpha_88989,
        aral_ff8a_lance_strike_alpha_89019,
        aral_ff8a_lyra_strike_alpha_89414,
        aral_ff8a_varya_strike_alpha_89524,
        aral_ff8a_lyra_strike_alpha_89832,
        aral_ff8a_lance_strike_alpha_89962,
        aral_ff8a_varya_strike_alpha_90210,
        aral_ff8a_lyra_strike_alpha_90450,
        aral_ff8a_lance_strike_alpha_90470,
        aral_ff8a_varya_strike_alpha_90736,
        aral_ff8a_lyra_strike_alpha_90758,
        aral_ff8a_varya_strike_alpha_90975,
        aral_ff8a_varya_strike_vain_96080,
        aral_ff8a_lyra_strike_vain_96295,
        aral_ff8a_lyra_strike_idris_100373,
        aral_8033_caine_strike_ylva_6564,
        aral_8033_caine_strike_tower_11753,
        aral_8033_caine_strike_tower_12653,
        aral_8033_caine_strike_ylva_13720,
        aral_8033_caine_strike_tower_22452,
        aral_8033_ylva_strike_tank_22677,
        aral_8033_caine_strike_tank_29111,
        aral_8033_caine_strike_ylva_42463,
        aral_b98d_ringo_strike_amael_6925,
        aral_b98d_ringo_strike_amael_7037,
        aral_b98d_ringo_strike_tower_13327,
        aral_b98d_ringo_strike_tower_13411,
        aral_b98d_ringo_strike_tower_13644,
        aral_b98d_ringo_strike_tower_13707,
        aral_b98d_ringo_strike_tower_13806,
        aral_b98d_inara_strike_tower_13905,
        aral_b98d_ringo_strike_tower_13998,
        aral_b98d_inara_strike_tower_14127,
        aral_b98d_inara_strike_tower_14288,
        aral_b98d_ringo_strike_tower_14334,
        aral_b98d_inara_strike_tower_14425,
        aral_b98d_ringo_strike_tower_14500,
        aral_b98d_ringo_strike_tower_14615,
        aral_b98d_inara_strike_tower_14625,
        aral_b98d_inara_strike_tower_14858,
        aral_b98d_ringo_strike_tower_14901,
        aral_b98d_ringo_strike_tower_14930,
        aral_8454_ringo_strike_tank_4742,
        aral_8454_ringo_strike_blackfeather_9307,
        aral_8454_ringo_strike_karas_11105,
        aral_8454_ringo_strike_karas_11169,
        aral_8454_hero016_strike_tank_12007,
        aral_8454_ringo_strike_tank_12603,
        aral_8454_ringo_strike_lead_13095,
        aral_8454_hero016_strike_lead_13171,
        aral_8454_ringo_strike_ardan_14776,
        aral_8454_hero016_strike_ardan_15042,
        aral_8454_ringo_strike_ardan_15286,
        aral_8454_blackfeather_strike_tank_15903,
        aral_8454_blackfeather_strike_tank_16880,
        aral_8454_karas_strike_lead_17588,
        aral_8454_karas_strike_lead_17680,
        aral_8454_ringo_strike_tank_20695,
        aral_8454_ringo_strike_lead_21048,
        aral_8454_ringo_strike_ranged_21297,
        aral_8454_ardan_strike_ringo_22963,
        aral_8454_ardan_strike_tank_24340,
        aral_8454_karas_strike_tank_24795,
        aral_8454_karas_strike_tank_24888,
        aral_8454_ringo_strike_ardan_27608,
        aral_8454_ringo_strike_lead_29624,
        aral_8454_ardan_strike_tank_29654,
        aral_8454_ardan_strike_ranged_30855,
        aral_8454_ringo_strike_tank_31877,
        aral_8454_hero016_strike_lead_32136,
        aral_8454_ardan_strike_tank_35697,
        aral_8454_ringo_strike_ardan_35990,
        aral_8454_ringo_strike_ardan_36140,
        aral_8454_ringo_strike_ardan_36405,
        aral_8454_ringo_strike_ardan_36674,
        aral_8454_ringo_strike_ardan_36971,
        aral_8454_ringo_strike_ardan_37146,
        aral_8454_ringo_strike_ardan_37453,
        aral_8454_ringo_strike_ardan_37760,
        aral_8454_hero016_strike_ranged_37966,
        aral_8454_hero016_strike_tank_38669,
        aral_8454_hero016_strike_lead_38901,
        aral_8454_hero016_strike_lead_38997,
        aral_8454_hero016_strike_tank_39102,
        aral_8454_karas_strike_tank_41556,
        aral_8454_ringo_strike_ardan_41841,
        aral_8454_ringo_strike_ardan_42039,
        aral_8454_ringo_strike_ardan_43276,
        aral_8454_ringo_strike_ardan_43579,
        aral_8454_ardan_strike_hero016_44088,
        aral_8454_karas_strike_tank_44425,
        aral_8454_karas_strike_tank_44535,
        aral_8454_ardan_strike_lead_44818,
        aral_8454_ardan_strike_lead_44911,
        aral_8454_hero016_strike_ardan_45486,
        aral_8454_karas_strike_lead_46496,
        aral_8454_karas_strike_lead_46641,
        aral_8454_karas_strike_tank_47108,
        aral_8454_karas_strike_hero016_47278,
        aral_8454_karas_strike_ranged_47546,
        aral_8454_hero016_strike_tank_49071,
        aral_8454_hero016_strike_tank_49303,
        aral_8454_ringo_strike_karas_49497,
        aral_8454_hero016_strike_lead_50068,
        aral_8454_ringo_strike_ardan_52147,
        aral_8454_ardan_strike_hero016_52354,
        aral_8454_ringo_strike_ardan_52387,
        aral_8454_ringo_strike_ardan_52660,
        aral_8454_ringo_strike_ardan_53203,
        aral_8454_ringo_strike_ardan_53762,
        aral_8454_ringo_strike_ardan_53874,
        aral_8454_ringo_strike_ardan_55183,
        aral_8454_ringo_strike_ardan_55413,
        aral_8454_ringo_strike_ardan_55481,
        aral_8454_ringo_strike_ardan_55684,
        aral_8454_ringo_strike_ardan_55777,
        aral_8454_ringo_strike_ardan_55936,
        aral_8454_ringo_strike_ardan_56041,
        aral_8454_ringo_strike_ardan_56183,
        aral_8454_karas_strike_tank_58025,
        aral_8454_karas_strike_tank_61019,
        aral_8454_ardan_strike_tank_62768,
        aral_8454_karas_strike_tower_64261,
        aral_8454_karas_strike_tower_64374,
        aral_8454_ardan_strike_tank_64583,
        aral_8454_karas_strike_lead_65074,
        aral_8454_ardan_strike_ringo_66436,
        aral_8454_ringo_strike_ardan_66622,
        aral_8454_ardan_strike_tank_68708,
        aral_8454_ardan_strike_lead_68880,
        aral_8454_ardan_strike_lead_69000,
        aral_8454_ardan_strike_hero016_70290,
        aral_8454_ardan_strike_hero016_70966,
        aral_8454_ardan_strike_hero016_71239,
        aral_8454_ardan_strike_hero016_71487,
        aral_8454_ardan_strike_hero016_71760,
        aral_8454_hero016_strike_ardan_72022,
        aral_8454_ardan_strike_hero016_72026,
        aral_8454_ringo_strike_ardan_74924,
        aral_8454_ringo_strike_ardan_75267,
        aral_8454_hero016_strike_ranged_75649,
        aral_8454_hero016_strike_lead_75919,
        aral_8454_hero016_strike_tank_76044,
        aral_8454_ringo_strike_tank_77555,
        aral_8454_hero016_strike_tower_78499,
        aral_8454_ringo_strike_tower_78641,
        aral_8454_ringo_strike_karas_78907,
        aral_8454_hero016_strike_tower_80022,
        aral_8454_hero016_strike_tower_80103,
        aral_8454_ringo_strike_tower_80296,
        aral_8454_ringo_strike_tower_80360,
        aral_8454_ringo_strike_tank_81408,
        aral_8454_hero016_strike_tank_81701,
        aral_8454_ringo_strike_vain_82874,
        aral_8454_ringo_strike_vain_82980,
        aral_8454_hero016_strike_vain_83149,
        aral_8454_ringo_strike_vain_83248,
        aral_8454_hero016_strike_vain_83266,
        aral_8454_ringo_strike_ardan_83677,
        aral_8454_ardan_strike_ringo_83784,
        aral_8454_ringo_strike_ardan_83853,
        aral_8454_ardan_strike_hero016_84293,
        aral_8454_ardan_strike_hero016_84421,
        aral_8454_ardan_strike_hero016_84652,
        aral_8454_ardan_strike_hero016_84733,
        aral_8454_ardan_strike_hero016_84901,
        aral_8454_ardan_strike_hero016_85154,
        aral_8454_ardan_strike_hero016_85217,
        aral_8454_ardan_strike_hero016_85368,
        aral_8454_ardan_strike_tank_85716,
        aral_8454_ardan_strike_tank_85836,
        aral_8454_ardan_strike_ranged_86207,
        aral_8454_ardan_strike_lead_86396,
        aral_8454_ardan_strike_lead_86575,
        aral_8454_karas_strike_lead_87247,
        aral_8454_karas_strike_lead_87503,
        aral_8454_karas_strike_tank_87594,
        aral_8454_ardan_strike_tank_87597,
        aral_8454_karas_strike_tank_88278,
        aral_8454_karas_strike_tank_88485,
        aral_8454_karas_strike_lead_88571,
        aral_8454_ardan_strike_tank_89922,
        aral_8454_ardan_strike_tank_90051,
        aral_8454_karas_strike_lead_90268,
        aral_8454_karas_strike_lead_90343,
        aral_8454_ardan_strike_tower_90766,
        aral_8454_ardan_strike_tower_90846,
        aral_8454_karas_strike_tower_90890,
        aral_8454_ardan_strike_tower_90974,
        aral_8454_ringo_strike_ranged_91887,
        aral_8454_ringo_strike_tank_92256,
        aral_8454_ringo_strike_tank_92347,
        aral_8454_ringo_strike_ardan_93256,
        aral_8454_hero016_strike_ardan_93953,
        aral_8454_hero016_strike_ardan_93990,
        aral_8454_ringo_strike_ardan_94004,
        aral_8454_ardan_strike_hero016_94078,
        aral_8454_ringo_strike_ardan_94096,
        aral_8454_ringo_strike_ardan_94185,
        aral_8454_ringo_strike_ardan_94309,
        aral_8454_ringo_strike_ardan_94378,
        aral_8454_hero016_strike_tank_94771,
        aral_8454_hero016_strike_tank_94927,
        aral_8454_hero016_strike_lead_95094,
        aral_8454_hero016_strike_lead_95175,
        aral_8454_hero016_strike_lead_95236,
        aral_8454_hero016_strike_ranged_95422,
        aral_8454_hero016_strike_tank_96408,
        aral_8454_hero016_strike_tank_96561,
        aral_8454_hero016_strike_lead_96778,
        aral_8454_hero016_strike_lead_96906,
        aral_8454_ringo_strike_karas_97026,
        aral_8454_ringo_strike_karas_97092,
        aral_8454_ringo_strike_karas_97211,
        aral_8454_ringo_strike_ardan_97362,
        aral_8454_ringo_strike_ardan_97421,
        aral_8454_hero016_strike_ardan_97560,
        aral_8454_ringo_strike_ardan_97585,
        aral_8454_ringo_strike_ardan_97660,
        aral_8454_hero016_strike_ardan_97791,
        aral_8454_ringo_strike_ardan_97986,
        aral_8454_hero016_strike_ardan_97996,
        aral_8454_ringo_strike_karas_99374,
        aral_8454_hero016_strike_ranged_100462,
        aral_8454_hero016_strike_lead_100536,
        aral_8454_hero016_strike_lead_100628,
        aral_8454_hero016_strike_tank_100745,
        aral_36d9_magnus_strike_tower_7188,
        aral_36d9_baptiste_strike_tower_7306,
        aral_36d9_magnus_strike_tower_7676,
        aral_36d9_magnus_strike_tower_7880,
        aral_36d9_vox_strike_tank_8088,
        aral_36d9_magnus_strike_tower_8185,
        aral_36d9_vox_strike_tower_12633,
        aral_36d9_baptiste_strike_tower_12738,
        aral_36d9_magnus_strike_tower_14278,
        aral_36d9_baptiste_strike_tower_14783,
        aral_36d9_vox_strike_tower_14875,
        aral_36d9_vox_strike_tower_14972,
        aral_36d9_vox_strike_vain_17536,
        aral_36d9_vox_strike_vain_17742,
        aral_36d9_vox_strike_vain_17845,
        aral_36d9_magnus_strike_vain_18621,
        aral_36d9_magnus_strike_crystal_20271,
        aral_36d9_magnus_strike_crystal_20428,
        aral_36d9_magnus_strike_crystal_20570,
        aral_36d9_baptiste_strike_crystal_20755,
        aral_36d9_magnus_strike_crystal_20815,
        aral_36d9_magnus_strike_crystal_20913,
        aral_36d9_magnus_strike_crystal_21049,
        aral_36d9_magnus_strike_crystal_21175,
        aral_36d9_magnus_strike_crystal_21310,
        aral_36d9_vox_strike_crystal_21341,
        aral_36d9_vox_strike_crystal_21433,
        aral_36d9_magnus_strike_crystal_21437,
        aral_36d9_saw_strike_baptiste_21617,
        aral_36d9_saw_strike_baptiste_21667,
        aral_36d9_saw_strike_baptiste_21854,
        aral_36d9_saw_strike_baptiste_21975,
        aral_36d9_saw_strike_baptiste_22108,
        aral_36d9_saw_strike_baptiste_22407,
        aral_36d9_saw_strike_baptiste_22484,
        aral_36d9_saw_strike_baptiste_22570,
        aral_2bec_caine_strike_hero010_10392,
        aral_2bec_caine_strike_tank_14247,
        aral_2bec_caine_strike_tank_14714,
        aral_2bec_caine_strike_tank_14843,
        aral_2bec_varya_strike_tank_16041,
        aral_2bec_varya_strike_tank_16326,
        aral_2bec_varya_strike_lead_17425,
        aral_2bec_caine_strike_tank_18118,
        aral_2bec_caine_strike_ylva_18315,
        aral_2bec_caine_strike_hero010_24896,
        aral_2bec_caine_strike_hero010_25145,
        aral_2bec_caine_strike_ylva_25702,
        aral_2bec_caine_strike_ylva_25869,
        aral_2bec_caine_strike_ylva_26029,
        aral_2bec_caine_strike_ylva_26339,
        aral_2bec_ylva_strike_caine_26392,
        aral_2bec_caine_strike_ylva_26822,
        aral_2bec_caine_strike_hero010_27178,
        aral_2bec_caine_strike_varya_32863,
        aral_2bec_caine_strike_varya_33324,
        aral_2bec_caine_strike_varya_33588,
        aral_2bec_caine_strike_varya_33697,
        aral_2bec_caine_strike_varya_33831,
        aral_2bec_caine_strike_varya_33969,
        aral_2bec_caine_strike_varya_34174,
        aral_2bec_caine_strike_tank_34403,
        aral_2bec_caine_strike_ranged_36242,
        aral_2bec_ylva_strike_lead_42659,
        aral_2bec_caine_strike_tank_44134,
        aral_2bec_caine_strike_ylva_44439,
        aral_2bec_hero010_strike_tower_44518,
        aral_2bec_caine_strike_ylva_44636,
        aral_2bec_caine_strike_ylva_44773,
        aral_2bec_caine_strike_ylva_44946,
        aral_2bec_caine_strike_ylva_45040,
        aral_2bec_ylva_strike_tank_45612,
        aral_2bec_ylva_strike_vain_48662,
        aral_2bec_caine_strike_ylva_51971,
        aral_2bec_caine_strike_ylva_52337,
        aral_2bec_caine_strike_varya_52630,
        aral_2bec_caine_strike_varya_52804,
        aral_2bec_caine_strike_varya_52881,
        aral_2bec_caine_strike_varya_52972,
        aral_2bec_caine_strike_varya_53063,
        aral_2bec_caine_strike_varya_53141,
        aral_2bec_caine_strike_varya_53250,
        aral_2bec_caine_strike_hero010_54069,
        aral_2bec_caine_strike_hero010_54146,
        aral_2f70_blackfeather_strike_tower_15778,
        aral_2f70_blackfeather_strike_tower_16842,
        aral_2f70_blackfeather_strike_tower_17275,
        aral_2f70_blackfeather_strike_tower_17414,
        aral_2f70_blackfeather_strike_tower_22622,
        aral_2f70_blackfeather_strike_ranged_35042,
        aral_2f70_blackfeather_strike_tank_37547,
    );
}

#[tokio::test]
async fn aral_8454_ardan_treads_81941() {
    let fixture = load("aral_8454_ardan_treads_81941");
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let handles: Vec<_> = fixture
        .expected_sequence
        .iter()
        .filter_map(|step| (step.opcode == Opcode::CancelBuff).then_some(step.capture_instance))
        .collect();
    assert_eq!(handles, [Some(8475), Some(2089)]);
    let controllers: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ApplyBuffCompact)
        .map(|p| {
            assert_eq!(p.buff_source, Some(1500));
            let PacketDetail::Buff {
                definition: Some(def),
            } = p.detail
            else {
                unreachable!()
            };
            def
        })
        .collect();
    // Three periodic shop aura pairs bracket the two purchases in the replay.
    assert_eq!(controllers, [341, 121, 254, 121, 254, 275, 273, 121, 254]);
    for opcode in [
        Opcode::CancelBuff,
        Opcode::ConsumeItem,
        Opcode::ItemGrant,
        Opcode::BuyItem,
    ] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == opcode)
                .count(),
            fixture
                .expected_sequence
                .iter()
                .filter(|p| p.opcode == opcode)
                .count(),
            "{opcode:?}"
        );
    }
}

fn assert_opposing_income(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    assert_eq!(replay.client.history[start..].len(), 1);
    assert_eq!(replay.client.history[start].0, 40 * TICK_HZ);
    check_opposing_receipts(&fixture, packets);
}

fn assert_opposing_series(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let first = 40 * TICK_HZ;
    let seats = [replay.target, replay.subject].map(|actor| u32::from(wire_id(actor)));
    let history = &replay.client.history[start..];
    assert_eq!(history.len() as u64, TICK_HZ + 1);
    for (index, (tick, messages)) in history.iter().enumerate() {
        assert_eq!(*tick, first + index as u64);
        let paid: Vec<_> = messages
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|r| seats.contains(&r.actor) && r.resource() == ActorResource::SpendableGold)
            .map(|r| r.actor)
            .collect();
        if *tick == first || *tick == first + TICK_HZ {
            assert_eq!(paid, seats, "{id} at {tick}");
        } else {
            assert!(paid.is_empty(), "{id} at {tick}");
        }
    }
    check_opposing_receipts(&fixture, replay.packets_since(start));
}

fn check_opposing_receipts(fixture: &MicroTraceFixture, packets: Vec<ActualPacket>) {
    let id = &fixture.id;
    let receipts: Vec<_> = packets
        .into_iter()
        .filter(|p| {
            matches!(p.actor, ActorRoleOnWire::Subject | ActorRoleOnWire::Target)
                && matches!(
                    p.opcode,
                    Opcode::ModifyActorResource | Opcode::ModifyActorAttribute | Opcode::LevelUp
                )
        })
        .collect();
    check(fixture, &receipts).unwrap();
    assert_eq!(
        receipts.len(),
        fixture.expected_sequence.len(),
        "{id}: {receipts:?}"
    );
    for (actual, expected) in receipts.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(actual), "{id}: {actual:?}");
    }
}

mod recovery_cadence {
    use super::*;

    macro_rules! payments {
        ($count:literal, $($name:ident),+ $(,)?) => {
            $(
                #[tokio::test]
                async fn $name() {
                    check_income(&load(stringify!($name)), $count);
                }
            )+
        };
    }

    payments!(2, aral_8454_hero016_payouts_21666_2,);
    payments!(
        3,
        aral_ff8a_varya_payouts_8671_3,
        aral_ff8a_varya_payouts_32193_3,
        aral_ff8a_varya_payouts_32287_3,
        aral_ff8a_varya_payouts_44869_3,
        aral_ff8a_varya_payouts_47328_3,
        aral_ff8a_varya_payouts_49426_3,
        aral_ff8a_varya_payouts_56771_3,
        aral_ff8a_varya_payouts_65110_3,
        aral_ff8a_varya_payouts_71100_3,
        aral_ff8a_varya_payouts_71450_3,
        aral_ff8a_varya_payouts_73258_3,
        aral_ff8a_varya_payouts_85292_3,
        aral_ff8a_varya_payouts_85565_3,
        aral_ff8a_lyra_payouts_39786_3,
        aral_ff8a_lyra_payouts_49647_3,
        aral_ff8a_lyra_payouts_73511_3,
        aral_ff8a_lyra_payouts_78693_3,
        aral_ff8a_lorelai_payouts_54135_3,
        aral_ff8a_lorelai_payouts_70104_3,
        aral_ff8a_alpha_payouts_37715_3,
        aral_ff8a_alpha_payouts_43094_3,
        rise_varya_payouts_14246_3,
        rise_varya_payouts_29495_3,
        rise_varya_payouts_38478_3,
        rise_inara_payouts_13379_3,
        rise_inara_payouts_30862_3,
        rise_tony_payouts_14630_3,
        rise_tony_payouts_18195_3,
        rise_tony_payouts_25472_3,
        aral_b98d_glaive_payouts_8240_3,
        aral_b98d_glaive_payouts_12655_3,
        aral_b98d_ringo_payouts_8415_3,
        aral_b98d_ringo_payouts_17513_3,
        aral_b98d_ringo_payouts_23200_3,
        aral_b98d_inara_payouts_12525_3,
        aral_b98d_inara_payouts_14040_3,
        aral_8033_reim_payouts_4895_3,
        aral_8033_reim_payouts_25267_3,
        aral_8033_reim_payouts_39312_3,
        aral_8033_ylva_payouts_13951_3,
        aral_8033_ylva_payouts_15650_3,
        aral_8033_ylva_payouts_42836_3,
        aral_8033_celeste_payouts_17888_3,
        aral_8033_celeste_payouts_27188_3,
        aral_8033_celeste_payouts_38779_3,
        aral_8033_amael_payouts_7183_3,
        aral_8033_amael_payouts_19023_3,
        aral_8033_amael_payouts_27480_3,
        aral_8033_caine_payouts_12979_3,
        aral_8033_caine_payouts_25280_3,
        aral_8033_caine_payouts_31969_3,
        aral_8454_ringo_payouts_3868_3,
        aral_8454_ringo_payouts_23445_3,
        aral_8454_ringo_payouts_36244_3,
        aral_8454_ringo_payouts_44192_3,
        aral_8454_ringo_payouts_51813_3,
        aral_8454_karas_payouts_11610_3,
        aral_8454_karas_payouts_42459_3,
        aral_8454_hero016_payouts_10790_3,
        aral_8454_hero016_payouts_24261_3,
        aral_8454_hero016_payouts_33431_3,
        aral_8454_hero016_payouts_42068_3,
        aral_8454_hero016_payouts_45964_3,
        aral_8454_ardan_payouts_6529_3,
        aral_8454_ardan_payouts_28176_3,
        aral_8454_ardan_payouts_42163_3,
        aral_8454_ardan_payouts_63635_3,
        aral_8454_lorelai_payouts_12368_3,
        aral_36d9_magnus_payouts_15299_3,
        aral_36d9_baptiste_payouts_14825_3,
        aral_36d9_hero009_payouts_10431_3,
        aral_2bec_hero010_payouts_6227_3,
        aral_2bec_hero010_payouts_13684_3,
        aral_2bec_hero010_payouts_25903_3,
        aral_2bec_hero010_payouts_41389_3,
        aral_2bec_caine_payouts_8347_3,
        aral_2bec_caine_payouts_33503_3,
        aral_2bec_caine_payouts_37280_3,
        aral_2bec_varya_payouts_6885_3,
        aral_2bec_varya_payouts_8574_3,
        aral_2bec_varya_payouts_9446_3,
        aral_2bec_varya_payouts_20689_3,
        aral_2bec_varya_payouts_21115_3,
        aral_2bec_varya_payouts_21678_3,
        aral_2bec_varya_payouts_29897_3,
        aral_2bec_varya_payouts_35225_3,
        aral_2bec_varya_payouts_36090_3,
        aral_2bec_varya_payouts_36401_3,
        aral_2bec_varya_payouts_36849_3,
        aral_2bec_varya_payouts_43025_3,
        aral_2bec_varya_payouts_45434_3,
        aral_2bec_varya_payouts_54130_3,
        aral_2bec_ylva_payouts_9127_3,
        aral_2bec_ylva_payouts_10434_3,
        aral_2bec_ylva_payouts_35444_3,
        aral_2bec_yates_payouts_21204_3,
        aral_2f70_gwen_payouts_13059_3,
        aral_2f70_gwen_payouts_30218_3,
        aral_2f70_gwen_payouts_38664_3,
        aral_2f70_gwen_payouts_43197_3,
        aral_2f70_skye_payouts_31072_3,
        aral_2f70_skye_payouts_35616_3,
        aral_2f70_ylva_payouts_7364_3,
        aral_2f70_ylva_payouts_27226_3,
        aral_2f70_ylva_payouts_35433_3,
    );
    payments!(
        4,
        aral_ff8a_lorelai_payouts_35799_4,
        rise_varya_payouts_13259_4,
        rise_varya_payouts_25997_4,
        aral_b98d_glaive_payouts_29127_4,
        aral_b98d_amael_payouts_7325_4,
        aral_b98d_inara_payouts_6339_4,
        aral_8033_ylva_payouts_7325_4,
        aral_8033_ylva_payouts_18001_4,
        aral_8033_celeste_payouts_42852_4,
        aral_8033_amael_payouts_12848_4,
        aral_8033_amael_payouts_23170_4,
        aral_8033_amael_payouts_29958_4,
        aral_8033_amael_payouts_34277_4,
        aral_8454_ringo_payouts_22555_4,
        aral_8454_karas_payouts_7872_4,
        aral_8454_karas_payouts_9645_4,
        aral_8454_karas_payouts_50160_4,
        aral_8454_hero016_payouts_15264_4,
        aral_8454_lorelai_payouts_18641_4,
        aral_8454_lorelai_payouts_23091_4,
        aral_8454_lorelai_payouts_68468_4,
        aral_36d9_vox_payouts_21395_4,
        aral_36d9_saw_payouts_21152_4,
        aral_2bec_hero010_payouts_43781_4,
        aral_2bec_ylva_payouts_14210_4,
        aral_2f70_gwen_payouts_29340_4,
        aral_2f70_ylva_payouts_9110_4,
        aral_2f70_ylva_payouts_21898_4,
    );
    payments!(
        5,
        aral_ff8a_varya_payouts_8104_5,
        aral_ff8a_varya_payouts_13939_5,
        aral_ff8a_varya_payouts_22608_5,
        aral_ff8a_varya_payouts_32467_5,
        aral_ff8a_varya_payouts_33689_5,
        aral_ff8a_varya_payouts_48217_5,
        aral_ff8a_varya_payouts_49094_5,
        aral_ff8a_varya_payouts_58898_5,
        aral_ff8a_varya_payouts_69088_5,
        aral_ff8a_varya_payouts_71884_5,
        aral_ff8a_varya_payouts_89063_5,
        aral_ff8a_lorelai_payouts_70646_5,
        rise_baron_payouts_25760_5,
        rise_varya_payouts_12651_5,
        rise_varya_payouts_29379_5,
        rise_inara_payouts_11084_5,
        rise_inara_payouts_27884_5,
        rise_tony_payouts_17441_5,
        rise_tony_payouts_14305_5,
        rise_tony_payouts_29041_5,
        aral_8033_reim_payouts_24075_5,
        aral_8033_ylva_payouts_31604_5,
        aral_8033_celeste_payouts_37315_5,
        aral_8454_ringo_payouts_11459_5,
        aral_8454_ringo_payouts_18637_5,
        aral_8454_ringo_payouts_32888_5,
        aral_8454_ringo_payouts_50990_5,
        aral_8454_karas_payouts_29937_5,
        aral_8454_karas_payouts_39163_5,
        aral_8454_lorelai_payouts_10626_5,
        aral_8454_lorelai_payouts_11199_5,
        aral_36d9_vox_payouts_17023_5,
        aral_2bec_varya_payouts_7470_5,
        aral_2bec_varya_payouts_7787_5,
        aral_2bec_varya_payouts_9336_5,
        aral_2bec_varya_payouts_17997_5,
        aral_2bec_varya_payouts_20587_5,
        aral_2bec_varya_payouts_20853_5,
        aral_2bec_varya_payouts_21165_5,
        aral_2bec_varya_payouts_22091_5,
        aral_2bec_varya_payouts_28410_5,
        aral_2bec_varya_payouts_30054_5,
        aral_2bec_varya_payouts_35096_5,
        aral_2bec_varya_payouts_36145_5,
        aral_2bec_varya_payouts_36443_5,
        aral_2bec_varya_payouts_36912_5,
        aral_2bec_varya_payouts_46218_5,
        aral_2f70_skye_payouts_14459_5,
        aral_2f70_skye_payouts_19618_5,
        aral_2f70_skye_payouts_37454_5,
        aral_2f70_ylva_payouts_16799_5,
        aral_2f70_ylva_payouts_36075_5,
    );
    payments!(
        6,
        aral_ff8a_varya_payouts_7410_6,
        aral_ff8a_varya_payouts_25367_6,
        aral_ff8a_varya_payouts_35828_6,
        aral_ff8a_varya_payouts_46362_6,
        aral_ff8a_varya_payouts_47923_6,
        aral_ff8a_varya_payouts_50224_6,
        aral_ff8a_varya_payouts_57537_6,
        aral_ff8a_varya_payouts_70404_6,
        aral_ff8a_varya_payouts_74369_6,
        aral_ff8a_varya_payouts_86072_6,
        rise_tony_payouts_20378_6,
        aral_b98d_glaive_payouts_15418_6,
        aral_b98d_ringo_payouts_10655_6,
        aral_8033_reim_payouts_19708_6,
        aral_8033_ylva_payouts_4770_6,
        aral_8033_ylva_payouts_24059_6,
        aral_8033_amael_payouts_8678_6,
        aral_8033_amael_payouts_15646_6,
        aral_8454_ringo_payouts_27806_6,
        aral_8454_ringo_payouts_33818_6,
        aral_8454_ringo_payouts_64224_6,
        aral_8454_karas_payouts_60105_6,
        aral_8454_lorelai_payouts_33527_6,
        aral_36d9_baptiste_payouts_5850_6,
        aral_2bec_caine_payouts_6483_6,
        aral_2bec_varya_payouts_33309_6,
        aral_2bec_varya_payouts_45535_6,
        aral_2bec_ylva_payouts_17822_6,
        aral_2f70_skye_payouts_13303_6,
        aral_2f70_skye_payouts_24851_6,
        aral_2f70_ylva_payouts_38045_6,
    );
    payments!(
        7,
        aral_ff8a_varya_payouts_46207_7,
        aral_ff8a_varya_payouts_47808_7,
        aral_ff8a_varya_payouts_68564_7,
        aral_ff8a_varya_payouts_73075_7,
        aral_ff8a_varya_payouts_85034_7,
        aral_ff8a_lyra_payouts_8402_7,
        aral_ff8a_lyra_payouts_51606_7,
        aral_ff8a_lorelai_payouts_66009_7,
        rise_varya_payouts_13774_7,
        rise_varya_payouts_29143_7,
        rise_skye_payouts_22268_7,
        rise_skye_payouts_36886_7,
        rise_tony_payouts_38680_7,
        aral_8033_ylva_payouts_29878_7,
        aral_8033_caine_payouts_37065_7,
        aral_8454_ringo_payouts_58028_7,
        aral_8454_lorelai_payouts_78886_7,
        aral_2bec_hero010_payouts_32985_7,
        aral_2bec_varya_payouts_20498_7,
        aral_2bec_varya_payouts_41653_7,
        aral_2bec_varya_payouts_44702_7,
    );
    payments!(
        8,
        aral_ff8a_varya_payouts_9616_8,
        aral_ff8a_varya_payouts_13732_8,
        aral_ff8a_varya_payouts_25822_8,
        aral_ff8a_varya_payouts_37896_8,
        aral_ff8a_varya_payouts_45973_8,
        aral_ff8a_varya_payouts_50057_8,
        aral_ff8a_varya_payouts_58710_8,
        aral_ff8a_varya_payouts_67793_8,
        aral_ff8a_varya_payouts_71222_8,
        aral_ff8a_varya_payouts_74080_8,
        aral_ff8a_varya_payouts_82962_8,
        aral_ff8a_varya_payouts_84254_8,
        aral_ff8a_varya_payouts_87874_8,
        rise_varya_payouts_14008_8,
        rise_varya_payouts_28318_8,
        rise_skye_payouts_32581_8,
        aral_8033_caine_payouts_33652_8,
        aral_8454_lorelai_payouts_40220_8,
        aral_2bec_varya_payouts_8364_8,
        aral_2bec_varya_payouts_19005_8,
        aral_2bec_varya_payouts_35011_8,
        aral_2bec_varya_payouts_44443_8,
        aral_2bec_varya_payouts_45888_8,
    );
    payments!(
        9,
        aral_ff8a_varya_payouts_9992_9,
        aral_ff8a_varya_payouts_17908_9,
        aral_ff8a_varya_payouts_25571_9,
        aral_ff8a_varya_payouts_37678_9,
        aral_ff8a_varya_payouts_45802_9,
        aral_ff8a_varya_payouts_46943_9,
        aral_ff8a_varya_payouts_49900_9,
        aral_ff8a_varya_payouts_56625_9,
        aral_ff8a_varya_payouts_70564_9,
        aral_ff8a_varya_payouts_73721_9,
        aral_ff8a_varya_payouts_75840_9,
        aral_ff8a_varya_payouts_84796_9,
        aral_ff8a_varya_payouts_86209_9,
        rise_varya_payouts_10476_9,
        rise_varya_payouts_28898_9,
        rise_inara_payouts_37750_9,
        aral_8454_lorelai_payouts_14911_9,
        aral_8454_lorelai_payouts_30303_9,
        aral_2bec_varya_payouts_7069_9,
        aral_2bec_varya_payouts_19914_9,
        aral_2bec_varya_payouts_29745_9,
        aral_2bec_varya_payouts_34064_9,
        aral_2bec_varya_payouts_43744_9,
        aral_2bec_varya_payouts_46041_9,
    );
    payments!(
        10,
        aral_ff8a_varya_payouts_6715_10,
        aral_ff8a_varya_payouts_9748_10,
        aral_ff8a_varya_payouts_14221_10,
        aral_ff8a_varya_payouts_24751_10,
        aral_ff8a_varya_payouts_37408_10,
        aral_ff8a_varya_payouts_45465_10,
        aral_ff8a_varya_payouts_47180_10,
        aral_ff8a_varya_payouts_49755_10,
        aral_ff8a_varya_payouts_68712_10,
        aral_ff8a_varya_payouts_72390_10,
        aral_ff8a_varya_payouts_84641_10,
        aral_ff8a_varya_payouts_88207_10,
        aral_ff8a_lorelai_payouts_14244_10,
        aral_ff8a_lorelai_payouts_30620_10,
        aral_ff8a_lorelai_payouts_88529_10,
        rise_baron_payouts_31177_10,
        rise_varya_payouts_13484_10,
        rise_varya_payouts_25675_10,
        rise_inara_payouts_34407_10,
        rise_skye_payouts_27598_10,
        aral_b98d_amael_payouts_16160_10,
        aral_b98d_inara_payouts_25711_10,
        aral_b98d_hero016_payouts_8950_10,
        aral_b98d_hero016_payouts_19981_10,
        aral_8033_ylva_payouts_10852_10,
        aral_8033_amael_payouts_43556_10,
        aral_8033_kinetic_payouts_12057_10,
        aral_8033_kinetic_payouts_23567_10,
        aral_8033_kinetic_payouts_35535_10,
        aral_8454_lorelai_payouts_13165_10,
        aral_8454_lorelai_payouts_41823_10,
        aral_8454_lorelai_payouts_51817_10,
        aral_36d9_saw_payouts_17735_10,
        aral_36d9_hero009_payouts_19849_10,
        aral_36d9_petal_payouts_10076_10,
        aral_36d9_petal_payouts_20903_10,
        aral_2bec_varya_payouts_7266_10,
        aral_2bec_varya_payouts_8630_10,
        aral_2bec_varya_payouts_9121_10,
        aral_2bec_varya_payouts_29560_10,
        aral_2bec_varya_payouts_45655_10,
        aral_2bec_yates_payouts_9369_10,
        aral_2bec_yates_payouts_30069_10,
        aral_2f70_shin_payouts_12122_10,
        aral_2f70_shin_payouts_25859_10,
        aral_2f70_shin_payouts_39405_10,
    );
    payments!(
        11,
        aral_ff8a_varya_payouts_6439_11,
        aral_ff8a_varya_payouts_9380_11,
        aral_ff8a_varya_payouts_14036_11,
        aral_ff8a_varya_payouts_22091_11,
        aral_ff8a_varya_payouts_37152_11,
        aral_ff8a_varya_payouts_45654_11,
        aral_ff8a_varya_payouts_47453_11,
        aral_ff8a_varya_payouts_49194_11,
        aral_ff8a_varya_payouts_58435_11,
        aral_ff8a_varya_payouts_76501_11,
        aral_ff8a_varya_payouts_78181_11,
        aral_ff8a_varya_payouts_84432_11,
        aral_ff8a_varya_payouts_85743_11,
        aral_ff8a_varya_payouts_87521_11,
        rise_varya_payouts_12885_11,
        rise_varya_payouts_28545_11,
        aral_2bec_varya_payouts_16151_11,
        aral_2bec_varya_payouts_28808_11,
        aral_2bec_varya_payouts_44931_11,
        aral_2bec_varya_payouts_50822_11,
    );
    payments!(
        12,
        aral_ff8a_varya_payouts_6253_12,
        aral_ff8a_varya_payouts_9139_12,
        aral_ff8a_varya_payouts_13519_12,
        aral_ff8a_varya_payouts_25063_12,
        aral_ff8a_varya_payouts_36351_12,
        aral_ff8a_varya_payouts_45234_12,
        aral_ff8a_varya_payouts_49521_12,
        aral_ff8a_varya_payouts_57258_12,
        aral_ff8a_varya_payouts_67154_12,
        aral_ff8a_varya_payouts_71608_12,
        aral_ff8a_varya_payouts_76932_12,
        aral_ff8a_varya_payouts_84018_12,
        aral_ff8a_varya_payouts_88525_12,
        rise_varya_payouts_12290_12,
        rise_varya_payouts_26150_12,
        rise_varya_payouts_39841_12,
        aral_2bec_varya_payouts_15895_12,
        aral_2bec_varya_payouts_29308_12,
        aral_2bec_varya_payouts_44193_12,
        aral_2bec_varya_payouts_50599_12,
    );
    payments!(
        13,
        aral_ff8a_varya_payouts_6040_13,
        aral_ff8a_varya_payouts_8436_13,
        aral_ff8a_varya_payouts_13137_13,
        aral_ff8a_varya_payouts_23847_13,
        aral_ff8a_varya_payouts_36768_13,
        aral_ff8a_varya_payouts_44957_13,
        aral_ff8a_varya_payouts_47998_13,
        aral_ff8a_varya_payouts_48905_13,
        aral_ff8a_varya_payouts_58077_13,
        aral_ff8a_varya_payouts_67594_13,
        aral_ff8a_varya_payouts_70198_13,
        aral_ff8a_varya_payouts_75279_13,
        aral_ff8a_varya_payouts_83605_13,
        aral_ff8a_varya_payouts_87179_13,
        aral_ff8a_varya_payouts_91742_13,
        rise_varya_payouts_11419_13,
        rise_varya_payouts_27921_13,
        aral_2bec_varya_payouts_10325_13,
        aral_2bec_varya_payouts_19592_13,
        aral_2bec_varya_payouts_28516_13,
        aral_2bec_varya_payouts_33797_13,
        aral_2bec_varya_payouts_34829_13,
        aral_2bec_varya_payouts_43912_13,
        aral_2bec_varya_payouts_49734_13,
    );
    payments!(
        14,
        aral_ff8a_varya_payouts_5796_14,
        aral_ff8a_varya_payouts_8197_14,
        aral_ff8a_varya_payouts_12840_14,
        aral_ff8a_varya_payouts_24287_14,
        aral_ff8a_varya_payouts_35996_14,
        aral_ff8a_varya_payouts_44635_14,
        aral_ff8a_varya_payouts_47635_14,
        aral_ff8a_varya_payouts_48614_14,
        aral_ff8a_varya_payouts_57700_14,
        aral_ff8a_varya_payouts_67400_14,
        aral_ff8a_varya_payouts_70008_14,
        aral_ff8a_varya_payouts_74917_14,
        aral_ff8a_varya_payouts_83382_14,
        aral_ff8a_varya_payouts_86855_14,
        aral_ff8a_varya_payouts_91507_14,
        rise_varya_payouts_11076_14,
        rise_varya_payouts_27550_14,
        rise_varya_payouts_39373_14,
        aral_2bec_varya_payouts_8857_14,
        aral_2bec_varya_payouts_10098_14,
        aral_2bec_varya_payouts_19267_14,
        aral_2bec_varya_payouts_20260_14,
        aral_2bec_varya_payouts_29035_14,
        aral_2bec_varya_payouts_33484_14,
        aral_2bec_varya_payouts_34625_14,
        aral_2bec_varya_payouts_41401_14,
        aral_2bec_varya_payouts_43447_14,
        aral_2bec_varya_payouts_50250_14,
        aral_2bec_varya_payouts_53786_14,
    );
    payments!(
        15,
        aral_ff8a_varya_payouts_5594_15,
        aral_ff8a_varya_payouts_7657_15,
        aral_ff8a_varya_payouts_12527_15,
        aral_ff8a_varya_payouts_23563_15,
        aral_ff8a_varya_payouts_35502_15,
        aral_ff8a_varya_payouts_44347_15,
        aral_ff8a_varya_payouts_46607_15,
        aral_ff8a_varya_payouts_48339_15,
        aral_ff8a_varya_payouts_56873_15,
        aral_ff8a_varya_payouts_66506_15,
        aral_ff8a_varya_payouts_68876_15,
        aral_ff8a_varya_payouts_72047_15,
        aral_ff8a_varya_payouts_72670_15,
        aral_ff8a_varya_payouts_83154_15,
        aral_ff8a_varya_payouts_86532_15,
        aral_ff8a_varya_payouts_88836_15,
        rise_varya_payouts_10707_15,
        rise_varya_payouts_27029_15,
        rise_varya_payouts_38840_15,
        aral_2bec_varya_payouts_6674_15,
        aral_2bec_varya_payouts_7950_15,
        aral_2bec_varya_payouts_9762_15,
        aral_2bec_varya_payouts_18598_15,
        aral_2bec_varya_payouts_20047_15,
        aral_2bec_varya_payouts_28091_15,
        aral_2bec_varya_payouts_32848_15,
        aral_2bec_varya_payouts_34330_15,
        aral_2bec_varya_payouts_41167_15,
        aral_2bec_varya_payouts_43102_15,
        aral_2bec_varya_payouts_49300_15,
        aral_2bec_varya_payouts_53481_15,
    );
    payments!(
        2,
        rise_ardan_cadence_19776,
        rise_tony_cadence_40381,
        rise_tony_cadence_11080,
        rise_tony_cadence_20046,
        rise_varya_cadence_38677,
    );
    payments!(
        3,
        rise_ardan_cadence_18471,
        rise_baron_cadence_19755,
        rise_skye_cadence_18201,
        rise_baron_cadence_36040,
        rise_varya_cadence_38579,
    );
    payments!(4, rise_ardan_cadence_17445, rise_baron_cadence_18191,);
    payments!(
        5,
        rise_ardan_cadence_15980,
        rise_baron_cadence_16843,
        rise_tony_cadence_35289,
    );
    payments!(
        6,
        rise_ardan_cadence_13695,
        rise_varya_cadence_42936,
        rise_baron_cadence_14614,
        rise_tony_cadence_10585,
        rise_inara_cadence_21155,
    );
    payments!(
        7,
        rise_ardan_cadence_11082,
        rise_varya_cadence_42668,
        rise_skye_cadence_16257,
    );
    payments!(8, rise_varya_cadence_42387,);
    payments!(9, rise_varya_cadence_42065,);
    payments!(10, rise_varya_cadence_41703,);
    payments!(11, rise_varya_cadence_40743,);
    payments!(12, rise_varya_cadence_40330,);
}

mod opposing_income {
    use super::*;
    traces!(
        assert_opposing_income,
        aral_ff8a_lyra_then_alpha_6074,
        aral_ff8a_lyra_then_alpha_6390,
        aral_ff8a_lyra_then_alpha_7767,
        aral_ff8a_lyra_then_alpha_12128,
        aral_ff8a_lyra_then_alpha_12975,
        aral_ff8a_lyra_then_alpha_15769,
        aral_ff8a_lyra_then_alpha_17358,
        aral_ff8a_lyra_then_alpha_18361,
        aral_ff8a_lyra_then_alpha_22415,
        aral_ff8a_lyra_then_alpha_24340,
        aral_ff8a_lyra_then_alpha_25139,
        aral_ff8a_lyra_then_alpha_30459,
        aral_ff8a_lyra_then_alpha_31596,
        aral_ff8a_lyra_then_alpha_32294,
        aral_ff8a_lyra_then_alpha_36504,
        aral_ff8a_lyra_then_alpha_37711,
        aral_ff8a_lyra_then_alpha_39590,
        aral_ff8a_lyra_then_alpha_43091,
        aral_ff8a_lyra_then_alpha_43460,
        aral_ff8a_lyra_then_alpha_44059,
        aral_ff8a_lyra_then_alpha_44399,
        aral_ff8a_lyra_then_alpha_45595,
        aral_ff8a_lyra_then_alpha_49448,
        aral_ff8a_lyra_then_alpha_53252,
        aral_ff8a_lyra_then_alpha_56476,
        aral_ff8a_lyra_then_alpha_61792,
        aral_ff8a_lyra_then_alpha_62399,
        aral_ff8a_lyra_then_alpha_63567,
        aral_ff8a_lyra_then_alpha_63792,
        aral_ff8a_lyra_then_alpha_66012,
        aral_ff8a_lyra_then_alpha_67406,
        aral_ff8a_lyra_then_alpha_68929,
        aral_ff8a_lyra_then_alpha_69531,
        aral_ff8a_lyra_then_alpha_69695,
        aral_ff8a_lyra_then_alpha_70107,
        aral_ff8a_lyra_then_alpha_71059,
        aral_2bec_ylva_then_yates_3503,
        aral_2bec_ylva_then_caine_3771,
        aral_2bec_ylva_then_caine_5838,
        aral_2bec_ylva_then_caine_6479,
        aral_2bec_ylva_then_caine_7520,
        aral_2bec_ylva_then_yates_8978,
        aral_2bec_ylva_then_caine_9127,
        aral_2bec_ylva_then_yates_10110,
        aral_2bec_ylva_then_caine_10633,
        aral_2bec_ylva_then_yates_10434,
        aral_2bec_ylva_then_yates_10982,
        aral_2bec_ylva_then_caine_13817,
        aral_2bec_ylva_then_yates_16142,
        aral_2bec_ylva_then_caine_16362,
        aral_2bec_ylva_then_yates_19143,
        aral_2bec_ylva_then_caine_19431,
        aral_2bec_ylva_then_caine_20597,
        aral_2bec_ylva_then_yates_20990,
        aral_2bec_ylva_then_caine_21200,
        aral_2bec_ylva_then_yates_22102,
        aral_2bec_ylva_then_caine_22275,
        aral_2bec_ylva_then_yates_23296,
        aral_2bec_ylva_then_caine_23440,
        aral_2bec_ylva_then_caine_24127,
        aral_2bec_ylva_then_yates_24602,
        aral_2bec_ylva_then_caine_25244,
        aral_2bec_ylva_then_yates_24822,
        aral_2bec_ylva_then_caine_25037,
        aral_2bec_ylva_then_caine_27157,
        aral_2bec_ylva_then_yates_35286,
        aral_2bec_ylva_then_yates_36947,
        aral_2bec_ylva_then_yates_37274,
        aral_2bec_ylva_then_yates_39317,
        aral_2bec_ylva_then_yates_39784,
        aral_2bec_ylva_then_yates_46234,
        aral_2bec_ylva_then_yates_48707,
        aral_2bec_ylva_then_yates_49312,
        aral_2bec_ylva_then_yates_50406,
        aral_2bec_ylva_then_yates_51861,
        aral_2f70_gwen_then_skye_6071,
        aral_2f70_gwen_then_shin_6331,
        aral_2f70_ylva_then_skye_6767,
        aral_2f70_ylva_then_shin_6914,
        aral_2f70_ylva_then_skye_7364,
        aral_2f70_gwen_then_skye_7787,
        aral_2f70_gwen_then_shin_8499,
        aral_2f70_ylva_then_skye_8031,
        aral_2f70_gwen_then_skye_8311,
        aral_2f70_ylva_then_skye_8684,
        aral_2f70_ylva_then_shin_9110,
        aral_2f70_ylva_then_skye_8974,
        aral_2f70_ylva_then_skye_9492,
        aral_2f70_gwen_then_skye_9644,
        aral_2f70_ylva_then_shin_9826,
        aral_2f70_ylva_then_shin_10019,
        aral_2f70_gwen_then_shin_10186,
        aral_2f70_ylva_then_skye_10725,
        aral_2f70_gwen_then_skye_11095,
        aral_2f70_ylva_then_shin_10911,
        aral_2f70_gwen_then_shin_11782,
        aral_2f70_ylva_then_skye_11275,
        aral_2f70_ylva_then_skye_11444,
        aral_2f70_gwen_then_skye_11632,
        aral_2f70_ylva_then_skye_12018,
        aral_2f70_ylva_then_shin_12110,
        aral_2f70_ylva_then_skye_12635,
        aral_2f70_ylva_then_skye_12775,
        aral_2f70_ylva_then_skye_13055,
        aral_2f70_gwen_then_skye_13299,
        aral_2f70_ylva_then_shin_13810,
        aral_2f70_gwen_then_shin_13955,
        aral_2f70_ylva_then_skye_15181,
        aral_2f70_ylva_then_shin_15499,
        aral_2f70_gwen_then_skye_15310,
        aral_2f70_ylva_then_skye_17326,
        aral_2f70_gwen_then_skye_17865,
        aral_2f70_ylva_then_skye_17496,
        aral_2f70_gwen_then_skye_17720,
        aral_2f70_ylva_then_skye_18365,
        aral_2f70_ylva_then_shin_20008,
        aral_2f70_ylva_then_skye_18865,
        aral_2f70_ylva_then_skye_19457,
        aral_2f70_gwen_then_skye_19614,
        aral_2f70_gwen_then_shin_20098,
        aral_2f70_ylva_then_skye_19882,
        aral_2f70_ylva_then_skye_20819,
        aral_2f70_gwen_then_skye_20999,
        aral_2f70_ylva_then_skye_22071,
        aral_2f70_ylva_then_skye_22340,
        aral_2f70_gwen_then_skye_22472,
        aral_2f70_gwen_then_skye_22816,
        aral_2f70_ylva_then_skye_23771,
        aral_2f70_gwen_then_skye_23984,
        aral_2f70_ylva_then_skye_25845,
        aral_2f70_ylva_then_skye_26451,
        aral_2f70_gwen_then_skye_26657,
        aral_2f70_ylva_then_skye_27099,
        aral_2f70_ylva_then_shin_27380,
        aral_2f70_gwen_then_skye_27229,
        aral_2f70_gwen_then_shin_27547,
        aral_2f70_ylva_then_shin_27753,
        aral_2f70_gwen_then_shin_28002,
        aral_2f70_gwen_then_skye_30055,
        aral_2f70_gwen_then_shin_30218,
        aral_2f70_ylva_then_skye_30965,
        aral_2f70_gwen_then_skye_31175,
        aral_2f70_ylva_then_skye_31067,
        aral_2f70_ylva_then_skye_31539,
        aral_2f70_ylva_then_skye_31784,
        aral_2f70_ylva_then_skye_32733,
        aral_2f70_ylva_then_skye_32955,
        aral_2f70_gwen_then_skye_33082,
        aral_2f70_gwen_then_skye_33224,
        aral_2f70_gwen_then_skye_33572,
        aral_2f70_ylva_then_skye_35106,
        aral_2f70_ylva_then_shin_35907,
        aral_2f70_gwen_then_skye_35318,
        aral_2f70_ylva_then_skye_35611,
        aral_2f70_gwen_then_skye_35764,
        aral_2f70_ylva_then_skye_37251,
        aral_2f70_ylva_then_shin_37449,
        aral_2f70_ylva_then_skye_38408,
        aral_2f70_gwen_then_skye_38538,
        aral_2f70_gwen_then_shin_38664,
        aral_2f70_ylva_then_skye_38958,
        aral_2f70_ylva_then_skye_39133,
        aral_2f70_ylva_then_skye_39386,
        aral_2f70_ylva_then_shin_39946,
        aral_2f70_ylva_then_skye_40565,
        aral_2f70_gwen_then_skye_40945,
        aral_2f70_gwen_then_skye_41298,
        aral_2f70_gwen_then_shin_41452,
        aral_2f70_ylva_then_shin_41606,
        aral_2f70_gwen_then_shin_41772,
        aral_2f70_ylva_then_skye_42146,
        aral_2f70_ylva_then_shin_42276,
        aral_36d9_petal_then_vox_4700,
        aral_36d9_petal_then_magnus_4890,
        aral_36d9_magnus_then_hero009_4705,
        aral_36d9_saw_then_vox_5081,
        aral_36d9_saw_then_magnus_6305,
        aral_36d9_saw_then_baptiste_5310,
        aral_36d9_saw_then_baptiste_5547,
        aral_36d9_petal_then_baptiste_6440,
        aral_36d9_saw_then_vox_5711,
        aral_36d9_petal_then_vox_6163,
        aral_36d9_vox_then_hero009_5840,
        aral_36d9_vox_then_hero009_5995,
        aral_36d9_magnus_then_hero009_6169,
        aral_36d9_vox_then_hero009_6705,
        aral_36d9_petal_then_vox_7231,
        aral_36d9_petal_then_magnus_7478,
        aral_36d9_petal_then_vox_7725,
        aral_36d9_petal_then_baptiste_7948,
        aral_36d9_vox_then_hero009_8397,
        aral_36d9_petal_then_vox_8944,
        aral_36d9_petal_then_magnus_10076,
        aral_36d9_vox_then_hero009_10201,
        aral_36d9_magnus_then_hero009_8950,
        aral_36d9_saw_then_vox_9108,
        aral_36d9_saw_then_magnus_9297,
        aral_36d9_magnus_then_hero009_9117,
        aral_36d9_saw_then_magnus_9695,
        aral_36d9_saw_then_vox_9857,
        aral_36d9_saw_then_magnus_9973,
        aral_36d9_saw_then_baptiste_11211,
        aral_36d9_vox_then_hero009_10525,
        aral_36d9_magnus_then_hero009_10663,
        aral_36d9_vox_then_hero009_10877,
        aral_36d9_magnus_then_hero009_11039,
        aral_36d9_petal_then_vox_11457,
        aral_36d9_petal_then_magnus_11569,
        aral_36d9_petal_then_baptiste_11653,
        aral_36d9_saw_then_vox_14107,
        aral_36d9_saw_then_baptiste_15477,
        aral_36d9_petal_then_vox_14240,
        aral_36d9_petal_then_baptiste_17874,
        aral_36d9_vox_then_hero009_14428,
        aral_36d9_saw_then_magnus_14690,
        aral_36d9_petal_then_magnus_14912,
        aral_36d9_magnus_then_hero009_16123,
        aral_36d9_saw_then_baptiste_14811,
        aral_36d9_petal_then_baptiste_15293,
        aral_36d9_vox_then_hero009_15041,
        aral_36d9_magnus_then_hero009_15166,
        aral_36d9_saw_then_vox_15821,
        aral_36d9_petal_then_vox_16118,
        aral_36d9_vox_then_hero009_15972,
        aral_36d9_saw_then_vox_19309,
        aral_36d9_saw_then_magnus_19465,
        aral_36d9_saw_then_baptiste_19631,
        aral_36d9_saw_then_vox_20414,
        aral_36d9_saw_then_vox_20558,
        aral_36d9_petal_then_vox_20903,
        aral_36d9_saw_then_vox_20667,
        aral_36d9_saw_then_vox_20791,
        aral_36d9_saw_then_vox_21010,
        aral_36d9_saw_then_magnus_21268,
        aral_36d9_vox_then_hero009_21157,
        aral_36d9_magnus_then_hero009_21399,
        aral_36d9_saw_then_baptiste_21533,
        aral_36d9_saw_then_vox_21706,
        aral_36d9_saw_then_baptiste_21879,
        aral_36d9_saw_then_vox_22048,
        aral_36d9_magnus_then_hero009_22301,
        aral_36d9_petal_then_vox_22504,
        aral_8033_ylva_then_celeste_4448,
        aral_8033_ylva_then_caine_4770,
        aral_8033_celeste_then_kinetic_4645,
        aral_8033_ylva_then_celeste_5916,
        aral_8033_ylva_then_celeste_7187,
        aral_8033_ylva_then_caine_7325,
        aral_8033_ylva_then_celeste_9216,
        aral_8033_ylva_then_caine_9340,
        aral_8033_ylva_then_celeste_10119,
        aral_8033_celeste_then_kinetic_10408,
        aral_8033_ylva_then_celeste_10852,
        aral_8033_ylva_then_caine_10999,
        aral_8033_reim_then_celeste_11155,
        aral_8033_reim_then_caine_11300,
        aral_8033_ylva_then_celeste_12703,
        aral_8033_ylva_then_caine_12852,
        aral_8033_ylva_then_celeste_13253,
        aral_8033_ylva_then_caine_15650,
        aral_8033_celeste_then_kinetic_13609,
        aral_8033_celeste_then_kinetic_16901,
        aral_8033_ylva_then_celeste_17290,
        aral_8033_ylva_then_celeste_17407,
        aral_8033_ylva_then_celeste_17885,
        aral_8033_ylva_then_caine_18001,
        aral_8033_ylva_then_celeste_20341,
        aral_8033_ylva_then_caine_20479,
        aral_8033_ylva_then_celeste_21467,
        aral_8033_ylva_then_caine_21628,
        aral_8033_celeste_then_kinetic_24083,
        aral_8033_celeste_then_kinetic_25134,
        aral_8033_ylva_then_celeste_26857,
        aral_8033_ylva_then_caine_26978,
        aral_8033_ylva_then_celeste_29713,
        aral_8033_ylva_then_caine_29878,
        aral_8033_ylva_then_celeste_30617,
        aral_8033_celeste_then_kinetic_30826,
        aral_8033_ylva_then_celeste_33643,
        aral_8033_ylva_then_caine_33786,
        aral_8033_ylva_then_celeste_36784,
        aral_8033_ylva_then_caine_36914,
        aral_8033_celeste_then_kinetic_37315,
        aral_8033_celeste_then_kinetic_38299,
        aral_8033_ylva_then_celeste_38461,
        aral_8033_ylva_then_caine_38643,
        aral_8033_ylva_then_caine_40295,
        aral_8033_ylva_then_celeste_41992,
        aral_8033_ylva_then_caine_42131,
        aral_8033_celeste_then_kinetic_42703,
        aral_8033_ylva_then_celeste_43311,
        aral_8033_ylva_then_caine_43558,
        aral_8033_celeste_then_kinetic_44059,
        aral_8033_celeste_then_kinetic_44272,
        aral_8033_celeste_then_kinetic_44431,
        aral_8033_ylva_then_celeste_44581,
        aral_8033_ylva_then_caine_44724,
        aral_8033_ylva_then_caine_44868,
        aral_8454_karas_then_ringo_3738,
        aral_8454_ringo_then_ardan_4114,
        aral_8454_hero016_then_ardan_3745,
        aral_8454_karas_then_ringo_3866,
        aral_8454_karas_then_hero016_3992,
        aral_8454_karas_then_ringo_4211,
        aral_8454_ringo_then_ardan_4334,
        aral_8454_karas_then_ringo_5580,
        aral_8454_karas_then_ringo_5942,
        aral_8454_karas_then_lorelai_6068,
        aral_8454_karas_then_hero016_6181,
        aral_8454_ringo_then_ardan_8613,
        aral_8454_karas_then_ringo_8827,
        aral_8454_karas_then_lorelai_9091,
        aral_8454_karas_then_hero016_9358,
        aral_8454_ringo_then_ardan_9649,
        aral_8454_hero016_then_ardan_8837,
        aral_8454_karas_then_lorelai_10779,
        aral_8454_karas_then_lorelai_11191,
        aral_8454_karas_then_ringo_11331,
        aral_8454_karas_then_ringo_11456,
        aral_8454_karas_then_lorelai_11610,
        aral_8454_karas_then_hero016_11713,
        aral_8454_karas_then_lorelai_11856,
        aral_8454_karas_then_ringo_13644,
        aral_8454_ringo_then_ardan_14414,
        aral_8454_karas_then_ringo_13804,
        aral_8454_karas_then_lorelai_13988,
        aral_8454_karas_then_hero016_14258,
        aral_8454_karas_then_ringo_15254,
        aral_8454_karas_then_ringo_15619,
        aral_8454_karas_then_lorelai_15776,
        aral_8454_karas_then_hero016_15956,
        aral_8454_hero016_then_ardan_15628,
        aral_8454_ringo_then_ardan_17265,
        aral_8454_hero016_then_ardan_17419,
        aral_8454_karas_then_ringo_17606,
        aral_8454_ringo_then_ardan_17768,
        aral_8454_karas_then_ringo_17889,
        aral_8454_karas_then_hero016_18000,
        aral_8454_karas_then_ringo_18159,
        aral_8454_karas_then_ringo_18431,
        aral_8454_karas_then_ringo_18633,
        aral_8454_karas_then_lorelai_18776,
        aral_8454_karas_then_hero016_18961,
        aral_8454_karas_then_lorelai_20967,
        aral_8454_karas_then_ringo_21534,
        aral_8454_ringo_then_ardan_23269,
        aral_8454_karas_then_ringo_21656,
        aral_8454_ringo_then_ardan_22063,
        aral_8454_karas_then_hero016_21917,
        aral_8454_hero016_then_ardan_22214,
        aral_8454_karas_then_lorelai_22203,
        aral_8454_ringo_then_ardan_24914,
        aral_8454_hero016_then_ardan_25149,
        aral_8454_karas_then_ringo_25399,
        aral_8454_karas_then_lorelai_25597,
        aral_8454_karas_then_hero016_25834,
        aral_8454_karas_then_ringo_26966,
        aral_8454_ringo_then_ardan_27141,
        aral_8454_karas_then_lorelai_29360,
        aral_8454_hero016_then_ardan_30177,
        aral_8454_karas_then_lorelai_30295,
        aral_8454_karas_then_hero016_30451,
        aral_8454_karas_then_ringo_30586,
        aral_8454_karas_then_lorelai_30709,
        aral_8454_karas_then_hero016_31425,
        aral_8454_karas_then_ringo_31167,
        aral_8454_karas_then_lorelai_31305,
        aral_8454_ringo_then_ardan_32086,
        aral_8454_karas_then_ringo_31655,
        aral_8454_karas_then_hero016_31849,
        aral_8454_ringo_then_ardan_32568,
        aral_8454_hero016_then_ardan_32720,
        aral_8454_karas_then_ringo_33421,
        aral_8454_karas_then_lorelai_33520,
        aral_8454_karas_then_hero016_33681,
        aral_8454_karas_then_ringo_34393,
        aral_8454_karas_then_lorelai_34542,
        aral_8454_karas_then_hero016_34665,
        aral_8454_karas_then_ringo_35726,
        aral_8454_karas_then_lorelai_37021,
        aral_8454_karas_then_ringo_39590,
        aral_8454_karas_then_hero016_39758,
        aral_8454_hero016_then_ardan_39602,
        aral_8454_karas_then_ringo_39883,
        aral_8454_ringo_then_ardan_40065,
        aral_8454_ringo_then_ardan_41210,
        aral_8454_hero016_then_ardan_41536,
        aral_8454_karas_then_lorelai_41526,
        aral_8454_karas_then_ringo_41961,
        aral_8454_karas_then_lorelai_42058,
        aral_8454_karas_then_hero016_42150,
        aral_8454_karas_then_lorelai_43484,
        aral_8454_karas_then_ringo_43995,
        aral_8454_ringo_then_ardan_44192,
        aral_8454_karas_then_ringo_44997,
        aral_8454_ringo_then_ardan_45090,
        aral_8454_karas_then_ringo_45295,
        aral_8454_ringo_then_ardan_45570,
        aral_8454_ringo_then_ardan_45714,
        aral_8454_karas_then_ringo_45955,
        aral_8454_karas_then_hero016_46252,
        aral_8454_hero016_then_ardan_45964,
        aral_8454_karas_then_ringo_46076,
        aral_8454_ringo_then_ardan_46463,
        aral_8454_karas_then_ringo_46876,
        aral_8454_ringo_then_ardan_47111,
        aral_8454_karas_then_ringo_47195,
        aral_8454_ringo_then_ardan_47563,
        aral_8454_hero016_then_ardan_47678,
        aral_8454_karas_then_ringo_47774,
        aral_8454_karas_then_lorelai_47915,
        aral_8454_karas_then_hero016_48139,
        aral_8454_hero016_then_ardan_48042,
        aral_8454_hero016_then_ardan_48312,
        aral_8454_karas_then_ringo_49022,
        aral_8454_ringo_then_ardan_49363,
        aral_8454_karas_then_ringo_49534,
        aral_8454_ringo_then_ardan_49868,
        aral_8454_karas_then_ringo_50787,
        aral_8454_karas_then_lorelai_50987,
        aral_8454_karas_then_hero016_51255,
        aral_8454_ringo_then_ardan_51641,
        aral_8454_hero016_then_ardan_51819,
        aral_8454_karas_then_ringo_52032,
        aral_8454_karas_then_lorelai_52414,
        aral_8454_karas_then_ringo_52603,
        aral_8454_karas_then_hero016_53074,
        aral_8454_hero016_then_ardan_53265,
        aral_8454_karas_then_ringo_53254,
        aral_8454_karas_then_lorelai_53378,
        aral_8454_karas_then_hero016_53583,
        aral_8454_hero016_then_ardan_56263,
        aral_8454_karas_then_ringo_56467,
        aral_8454_karas_then_ringo_56617,
        aral_8454_karas_then_hero016_56985,
        aral_8454_ringo_then_ardan_56804,
        aral_8454_karas_then_ringo_57573,
        aral_8454_ringo_then_ardan_57750,
        aral_8454_hero016_then_ardan_57903,
        aral_8454_karas_then_ringo_57894,
        aral_8454_karas_then_lorelai_58134,
        aral_8454_karas_then_hero016_58272,
        aral_8454_ringo_then_ardan_58028,
        aral_8454_hero016_then_ardan_58143,
        aral_8454_karas_then_ringo_58962,
        aral_b98d_ringo_then_glaive_4644,
        aral_b98d_ringo_then_hero016_5010,
        aral_b98d_ringo_then_amael_4832,
        aral_b98d_inara_then_hero016_5648,
        aral_b98d_ringo_then_hero016_5737,
        aral_b98d_ringo_then_glaive_5917,
        aral_b98d_glaive_then_inara_6216,
        aral_b98d_inara_then_hero016_6078,
        aral_b98d_inara_then_amael_6339,
        aral_b98d_ringo_then_amael_6479,
        aral_b98d_ringo_then_glaive_6793,
        aral_b98d_glaive_then_inara_6999,
        aral_b98d_ringo_then_hero016_7192,
        aral_b98d_ringo_then_amael_7480,
        aral_b98d_inara_then_hero016_7316,
        aral_b98d_ringo_then_glaive_7806,
        aral_b98d_glaive_then_inara_8096,
        aral_b98d_ringo_then_glaive_8415,
        aral_b98d_ringo_then_hero016_8581,
        aral_b98d_ringo_then_amael_8735,
        aral_b98d_ringo_then_glaive_8939,
        aral_b98d_glaive_then_inara_9210,
        aral_b98d_inara_then_hero016_9399,
        aral_b98d_glaive_then_inara_9620,
        aral_b98d_inara_then_hero016_9803,
        aral_b98d_glaive_then_inara_9980,
        aral_b98d_ringo_then_amael_10142,
        aral_b98d_ringo_then_amael_10275,
        aral_b98d_inara_then_amael_11611,
        aral_b98d_inara_then_amael_10446,
        aral_b98d_ringo_then_glaive_10555,
        aral_b98d_glaive_then_inara_10658,
        aral_b98d_ringo_then_hero016_10759,
        aral_b98d_glaive_then_inara_11243,
        aral_b98d_inara_then_hero016_11392,
        aral_b98d_ringo_then_glaive_11943,
        aral_b98d_ringo_then_hero016_12199,
        aral_b98d_inara_then_hero016_11950,
        aral_b98d_ringo_then_amael_13033,
        aral_b98d_glaive_then_inara_12038,
        aral_b98d_inara_then_hero016_12779,
        aral_b98d_inara_then_amael_12902,
        aral_b98d_ringo_then_glaive_12361,
        aral_b98d_glaive_then_inara_12521,
        aral_b98d_glaive_then_inara_13886,
        aral_b98d_inara_then_amael_14155,
        aral_b98d_ringo_then_glaive_14033,
        aral_b98d_ringo_then_glaive_14452,
        aral_b98d_glaive_then_inara_15139,
        aral_b98d_glaive_then_inara_14651,
        aral_b98d_ringo_then_glaive_14874,
        aral_b98d_glaive_then_inara_15319,
        aral_b98d_ringo_then_glaive_15414,
        aral_b98d_ringo_then_hero016_16054,
        aral_b98d_ringo_then_amael_16228,
        aral_b98d_inara_then_amael_15422,
        aral_b98d_glaive_then_inara_15908,
        aral_b98d_inara_then_hero016_16152,
        aral_b98d_inara_then_amael_16334,
        aral_b98d_glaive_then_inara_16733,
        aral_b98d_inara_then_hero016_16924,
        aral_b98d_ringo_then_glaive_19519,
        aral_b98d_glaive_then_inara_19636,
        aral_b98d_glaive_then_inara_19862,
        aral_b98d_ringo_then_hero016_21330,
        aral_b98d_inara_then_hero016_21524,
        aral_b98d_ringo_then_glaive_22027,
        aral_b98d_ringo_then_glaive_22216,
        aral_b98d_glaive_then_inara_22391,
        aral_b98d_ringo_then_glaive_22603,
        aral_b98d_ringo_then_glaive_22908,
        aral_b98d_ringo_then_hero016_23066,
        aral_b98d_ringo_then_glaive_24274,
        aral_b98d_ringo_then_hero016_24397,
        aral_b98d_ringo_then_glaive_24776,
        aral_b98d_ringo_then_hero016_25008,
        aral_b98d_ringo_then_glaive_24886,
        aral_b98d_ringo_then_glaive_25106,
        aral_b98d_ringo_then_hero016_25201,
        aral_b98d_glaive_then_inara_27180,
        aral_b98d_glaive_then_inara_27516,
        aral_b98d_glaive_then_inara_27767,
        aral_b98d_inara_then_hero016_28083,
        aral_b98d_glaive_then_inara_28545,
        aral_b98d_glaive_then_inara_29127,
        aral_b98d_inara_then_hero016_29391,
    );
}

mod consecutive_payments {
    use super::*;

    traces!(
        assert_opposing_series,
        aral_b98d_inara_amael_series_4034,
        aral_b98d_ringo_glaive_series_4106,
        aral_b98d_glaive_inara_series_4108,
        aral_b98d_ringo_glaive_series_4315,
        aral_b98d_glaive_inara_series_4317,
        aral_b98d_inara_amael_series_4469,
        aral_b98d_ringo_glaive_series_4644,
        aral_b98d_glaive_inara_series_4647,
        aral_b98d_inara_amael_series_4837,
        aral_b98d_ringo_glaive_series_5010,
        aral_b98d_glaive_inara_series_5013,
        aral_b98d_glaive_inara_series_5501,
        aral_b98d_inara_amael_series_5503,
        aral_b98d_ringo_glaive_series_5639,
        aral_b98d_ringo_amael_series_5737,
        aral_b98d_ringo_glaive_series_6071,
        aral_b98d_glaive_inara_series_6074,
        aral_b98d_inara_amael_series_6078,
        aral_b98d_ringo_amael_series_6213,
        aral_b98d_glaive_inara_series_6482,
        aral_b98d_inara_amael_series_6633,
        aral_b98d_ringo_amael_series_6793,
        aral_b98d_inara_amael_series_7199,
        aral_b98d_ringo_amael_series_7309,
        aral_b98d_ringo_amael_series_7579,
        aral_b98d_glaive_inara_series_8240,
        aral_b98d_ringo_glaive_series_8415,
        aral_b98d_glaive_inara_series_8584,
        aral_b98d_inara_amael_series_10446,
        aral_b98d_glaive_inara_series_12365,
        aral_b98d_inara_amael_series_12369,
        aral_b98d_glaive_inara_series_12655,
        aral_b98d_inara_amael_series_12659,
        aral_b98d_inara_amael_series_13890,
        aral_b98d_ringo_amael_series_14033,
        aral_b98d_inara_amael_series_14155,
        aral_b98d_ringo_amael_series_14328,
        aral_b98d_ringo_glaive_series_14452,
        aral_b98d_ringo_glaive_series_14874,
        aral_b98d_glaive_inara_series_14878,
        aral_b98d_inara_amael_series_14882,
        aral_b98d_glaive_inara_series_15319,
        aral_b98d_inara_amael_series_15323,
        aral_b98d_ringo_glaive_series_15414,
        aral_b98d_ringo_glaive_series_15776,
        aral_b98d_glaive_inara_series_16058,
        aral_b98d_inara_amael_series_16062,
        aral_b98d_ringo_glaive_series_17768,
        aral_b98d_ringo_glaive_series_19519,
        aral_b98d_ringo_glaive_series_23066,
        aral_b98d_glaive_inara_series_23069,
        aral_b98d_inara_amael_series_23071,
        aral_b98d_ringo_glaive_series_23344,
        aral_b98d_glaive_inara_series_23347,
        aral_b98d_inara_amael_series_23349,
        aral_b98d_glaive_inara_series_23521,
        aral_b98d_glaive_inara_series_23848,
        aral_b98d_glaive_inara_series_24277,
        aral_b98d_glaive_inara_series_25011,
        aral_b98d_glaive_inara_series_25204,
        aral_b98d_glaive_inara_series_25460,
        aral_b98d_ringo_glaive_series_25707,
        aral_b98d_glaive_inara_series_25709,
        aral_b98d_glaive_inara_series_26318,
        aral_8454_karas_ringo_series_3866,
        aral_8454_karas_lorelai_series_3992,
        aral_8454_karas_hero016_series_4112,
        aral_8454_karas_ringo_series_4211,
        aral_8454_karas_lorelai_series_4332,
        aral_8454_karas_lorelai_series_4579,
        aral_8454_karas_lorelai_series_4901,
        aral_8454_karas_lorelai_series_5233,
        aral_8454_karas_ringo_series_5942,
        aral_8454_karas_ringo_series_6516,
        aral_8454_ringo_ardan_series_6520,
        aral_8454_karas_lorelai_series_6661,
        aral_8454_karas_ringo_series_7682,
        aral_8454_karas_lorelai_series_7872,
        aral_8454_karas_ringo_series_8054,
        aral_8454_karas_lorelai_series_8184,
        aral_8454_karas_lorelai_series_9358,
        aral_8454_karas_ringo_series_9645,
        aral_8454_karas_ringo_series_10012,
        aral_8454_ringo_ardan_series_10016,
        aral_8454_karas_lorelai_series_10421,
        aral_8454_karas_ringo_series_10779,
        aral_8454_karas_lorelai_series_10971,
        aral_8454_karas_ringo_series_11456,
        aral_8454_karas_lorelai_series_11610,
        aral_8454_karas_ringo_series_11713,
        aral_8454_karas_lorelai_series_14258,
        aral_8454_karas_lorelai_series_14554,
        aral_8454_karas_lorelai_series_14905,
        aral_8454_karas_hero016_series_15084,
        aral_8454_karas_ringo_series_15254,
        aral_8454_karas_ringo_series_15619,
        aral_8454_karas_lorelai_series_15776,
        aral_8454_karas_ringo_series_15956,
        aral_8454_karas_lorelai_series_16119,
        aral_8454_karas_lorelai_series_16662,
        aral_8454_karas_lorelai_series_17105,
        aral_8454_karas_lorelai_series_17411,
        aral_8454_karas_lorelai_series_17889,
        aral_8454_karas_ringo_series_18633,
        aral_8454_karas_lorelai_series_18776,
        aral_8454_karas_ringo_series_19123,
        aral_8454_karas_hero016_series_19213,
        aral_8454_karas_hero016_series_19404,
        aral_8454_karas_hero016_series_21268,
        aral_8454_karas_hero016_series_21656,
        aral_8454_karas_ringo_series_23265,
        aral_8454_karas_lorelai_series_23441,
        aral_8454_karas_ringo_series_23653,
        aral_8454_karas_lorelai_series_23823,
        aral_8454_karas_lorelai_series_24249,
        aral_8454_karas_lorelai_series_24753,
        aral_8454_karas_ringo_series_25597,
        aral_8454_karas_ringo_series_26217,
        aral_8454_ringo_ardan_series_27959,
        aral_8454_ringo_ardan_series_28347,
        aral_8454_karas_ringo_series_29495,
        aral_8454_karas_lorelai_series_29937,
        aral_8454_karas_hero016_series_30164,
        aral_8454_karas_lorelai_series_30295,
        aral_8454_karas_ringo_series_30586,
        aral_8454_karas_ringo_series_30873,
        aral_8454_karas_lorelai_series_31167,
        aral_8454_karas_lorelai_series_31655,
        aral_8454_karas_lorelai_series_32084,
        aral_8454_karas_ringo_series_32449,
        aral_8454_karas_lorelai_series_32566,
        aral_8454_karas_ringo_series_32712,
        aral_8454_karas_ringo_series_33421,
        aral_8454_karas_lorelai_series_33681,
        aral_8454_hero016_ardan_series_33691,
        aral_8454_karas_ringo_series_33815,
        aral_8454_karas_ringo_series_34096,
        aral_8454_karas_ringo_series_34393,
        aral_8454_karas_hero016_series_34804,
        aral_8454_karas_ringo_series_38198,
        aral_8454_karas_ringo_series_38534,
        aral_8454_ringo_ardan_series_38538,
        aral_8454_karas_ringo_series_38852,
        aral_8454_ringo_ardan_series_38856,
        aral_8454_karas_ringo_series_39590,
        aral_8454_ringo_ardan_series_39594,
        aral_8454_karas_lorelai_series_39758,
        aral_8454_karas_ringo_series_41382,
        aral_8454_hero016_ardan_series_41393,
        aral_8454_hero016_ardan_series_41971,
        aral_8454_ringo_ardan_series_42062,
        aral_8454_hero016_ardan_series_42160,
        aral_8454_karas_ringo_series_42371,
        aral_8454_ringo_ardan_series_42375,
        aral_8454_karas_lorelai_series_42459,
        aral_8454_karas_lorelai_series_45429,
        aral_8454_karas_lorelai_series_45955,
        aral_8454_karas_hero016_series_46076,
        aral_8454_karas_lorelai_series_46252,
        aral_8454_karas_lorelai_series_47316,
        aral_8454_karas_hero016_series_47399,
        aral_8454_karas_lorelai_series_47474,
        aral_8454_karas_lorelai_series_48890,
        aral_8454_karas_ringo_series_49022,
        aral_8454_ringo_ardan_series_49868,
        aral_8454_karas_ringo_series_50042,
        aral_8454_karas_lorelai_series_50160,
        aral_8454_karas_ringo_series_50438,
        aral_8454_ringo_ardan_series_50442,
        aral_8454_ringo_ardan_series_50790,
        aral_8454_karas_ringo_series_50987,
        aral_8454_ringo_ardan_series_51125,
        aral_8454_karas_ringo_series_51374,
        aral_8454_karas_lorelai_series_56802,
        aral_8454_karas_ringo_series_56985,
        aral_8454_hero016_ardan_series_56993,
        aral_8454_karas_lorelai_series_57087,
        aral_8454_karas_ringo_series_57894,
        aral_8454_karas_ringo_series_58272,
        aral_8454_karas_ringo_series_58506,
        aral_8454_karas_lorelai_series_58586,
        aral_8454_karas_lorelai_series_59752,
        aral_8454_karas_lorelai_series_59971,
        aral_8454_karas_lorelai_series_60198,
        aral_8454_karas_lorelai_series_60511,
        aral_8454_karas_lorelai_series_60800,
        aral_8454_ringo_ardan_series_63410,
        aral_8454_ringo_ardan_series_63629,
        aral_8454_ringo_ardan_series_63837,
        aral_36d9_petal_magnus_series_3354,
        aral_36d9_saw_baptiste_series_3352,
        aral_36d9_petal_vox_series_3402,
        aral_36d9_saw_magnus_series_3400,
        aral_36d9_saw_vox_series_3478,
        aral_36d9_petal_magnus_series_3480,
        aral_36d9_petal_vox_series_3551,
        aral_36d9_saw_magnus_series_3549,
        aral_36d9_saw_vox_series_3633,
        aral_36d9_petal_magnus_series_3635,
        aral_36d9_petal_vox_series_3696,
        aral_36d9_saw_magnus_series_3694,
        aral_36d9_saw_vox_series_3841,
        aral_36d9_petal_magnus_series_3843,
        aral_36d9_petal_vox_series_3978,
        aral_36d9_saw_magnus_series_3976,
        aral_36d9_petal_magnus_series_4147,
        aral_36d9_petal_vox_series_4322,
        aral_36d9_saw_magnus_series_4311,
        aral_36d9_petal_baptiste_series_4456,
        aral_36d9_petal_vox_series_4700,
        aral_36d9_petal_baptiste_series_4890,
        aral_36d9_petal_vox_series_5714,
        aral_36d9_saw_magnus_series_5711,
        aral_36d9_saw_vox_series_5835,
        aral_36d9_petal_magnus_series_5838,
        aral_36d9_petal_vox_series_5993,
        aral_36d9_vox_hero009_series_5995,
        aral_36d9_petal_baptiste_series_6163,
        aral_36d9_petal_vox_series_6308,
        aral_36d9_vox_hero009_series_6310,
        aral_36d9_petal_baptiste_series_6440,
        aral_36d9_petal_vox_series_6703,
        aral_36d9_vox_hero009_series_6705,
        aral_36d9_petal_baptiste_series_6852,
        aral_36d9_petal_vox_series_6956,
        aral_36d9_vox_hero009_series_6958,
        aral_36d9_petal_vox_series_7231,
        aral_36d9_vox_hero009_series_7233,
        aral_36d9_petal_magnus_series_7478,
        aral_36d9_magnus_hero009_series_7484,
        aral_36d9_petal_baptiste_series_7725,
        aral_36d9_petal_vox_series_8176,
        aral_36d9_petal_vox_series_9111,
        aral_36d9_petal_vox_series_9479,
        aral_36d9_vox_hero009_series_9481,
        aral_36d9_petal_vox_series_9859,
        aral_36d9_saw_magnus_series_9857,
        aral_36d9_saw_vox_series_9973,
        aral_36d9_petal_magnus_series_9975,
        aral_36d9_petal_vox_series_10199,
        aral_36d9_saw_magnus_series_10197,
        aral_36d9_petal_baptiste_series_10307,
        aral_36d9_petal_magnus_series_10523,
        aral_36d9_magnus_hero009_series_10529,
        aral_36d9_petal_baptiste_series_12984,
        aral_36d9_petal_baptiste_series_14580,
        aral_36d9_petal_baptiste_series_14813,
        aral_36d9_petal_magnus_series_14912,
        aral_36d9_saw_baptiste_series_14910,
        aral_36d9_petal_magnus_series_15160,
        aral_36d9_magnus_hero009_series_15166,
        aral_36d9_saw_baptiste_series_15158,
        aral_36d9_saw_magnus_series_15291,
        aral_36d9_petal_vox_series_15479,
        aral_36d9_magnus_hero009_series_15485,
        aral_36d9_petal_baptiste_series_15655,
        aral_36d9_petal_vox_series_15970,
        aral_36d9_saw_magnus_series_15968,
        aral_36d9_magnus_hero009_series_15975,
        aral_36d9_petal_magnus_series_16434,
        aral_36d9_magnus_hero009_series_16446,
        aral_36d9_saw_baptiste_series_16432,
        aral_36d9_petal_vox_series_16916,
        aral_36d9_saw_baptiste_series_16914,
        aral_36d9_saw_vox_series_17019,
        aral_36d9_petal_baptiste_series_17021,
        aral_36d9_petal_vox_series_17169,
        aral_36d9_saw_vox_series_17360,
        aral_36d9_petal_baptiste_series_17362,
        aral_36d9_petal_vox_series_17514,
        aral_36d9_saw_baptiste_series_17512,
        aral_36d9_saw_vox_series_17609,
        aral_36d9_petal_baptiste_series_17611,
        aral_36d9_petal_baptiste_series_21155,
        aral_36d9_petal_vox_series_21271,
        aral_36d9_vox_hero009_series_21273,
        aral_36d9_saw_vox_series_21390,
        aral_36d9_petal_vox_series_21536,
        aral_36d9_vox_hero009_series_21538,
        aral_36d9_saw_vox_series_21706,
        aral_36d9_petal_magnus_series_21710,
        aral_36d9_magnus_hero009_series_21716,
        aral_36d9_saw_magnus_series_21879,
        aral_36d9_petal_baptiste_series_21883,
        aral_36d9_saw_vox_series_22289,
        aral_36d9_magnus_hero009_series_22301,
        aral_2bec_ylva_yates_series_2734,
        aral_2bec_caine_hero010_series_2738,
        aral_2bec_ylva_caine_series_2811,
        aral_2bec_ylva_yates_series_2877,
        aral_2bec_caine_hero010_series_2881,
        aral_2bec_ylva_caine_series_2972,
        aral_2bec_ylva_yates_series_3044,
        aral_2bec_caine_hero010_series_3048,
        aral_2bec_caine_hero010_series_3330,
        aral_2bec_ylva_yates_series_3503,
        aral_2bec_ylva_yates_series_3968,
        aral_2bec_caine_hero010_series_3973,
        aral_2bec_ylva_yates_series_4485,
        aral_2bec_caine_hero010_series_4491,
        aral_2bec_ylva_caine_series_4690,
        aral_2bec_ylva_yates_series_4859,
        aral_2bec_ylva_yates_series_5294,
        aral_2bec_caine_hero010_series_5298,
        aral_2bec_ylva_caine_series_5466,
        aral_2bec_ylva_yates_series_5594,
        aral_2bec_ylva_yates_series_6016,
        aral_2bec_caine_hero010_series_6020,
        aral_2bec_ylva_yates_series_6334,
        aral_2bec_ylva_caine_series_6479,
        aral_2bec_ylva_yates_series_6590,
        aral_2bec_caine_hero010_series_6594,
        aral_2bec_ylva_caine_series_6750,
        aral_2bec_ylva_yates_series_6857,
        aral_2bec_caine_hero010_series_6861,
        aral_2bec_ylva_yates_series_7805,
        aral_2bec_ylva_caine_series_8043,
        aral_2bec_caine_hero010_series_8594,
        aral_2bec_ylva_yates_series_8978,
        aral_2bec_caine_hero010_series_8983,
        aral_2bec_ylva_yates_series_9366,
        aral_2bec_ylva_yates_series_10110,
        aral_2bec_caine_hero010_series_10116,
        aral_2bec_ylva_caine_series_10261,
        aral_2bec_ylva_yates_series_10434,
        aral_2bec_ylva_caine_series_10633,
        aral_2bec_caine_hero010_series_13822,
        aral_2bec_ylva_yates_series_14041,
        aral_2bec_ylva_caine_series_14210,
        aral_2bec_ylva_yates_series_14429,
        aral_2bec_caine_hero010_series_14434,
        aral_2bec_caine_hero010_series_14768,
        aral_2bec_ylva_yates_series_17176,
        aral_2bec_ylva_yates_series_17607,
        aral_2bec_ylva_caine_series_17822,
        aral_2bec_ylva_yates_series_18215,
        aral_2bec_ylva_caine_series_18406,
        aral_2bec_ylva_yates_series_18589,
        aral_2bec_ylva_yates_series_19431,
        aral_2bec_ylva_caine_series_19641,
        aral_2bec_ylva_yates_series_19802,
        aral_2bec_ylva_yates_series_22102,
        aral_2bec_ylva_yates_series_22461,
        aral_2bec_caine_hero010_series_24133,
        aral_2bec_caine_hero010_series_24608,
        aral_2bec_caine_hero010_series_25470,
        aral_2bec_caine_hero010_series_25898,
        aral_2bec_caine_hero010_series_26300,
        aral_2bec_ylva_yates_series_27343,
        aral_2bec_caine_hero010_series_27347,
        aral_2bec_ylva_yates_series_27677,
        aral_2bec_caine_hero010_series_27870,
        aral_2bec_ylva_yates_series_31482,
        aral_2bec_ylva_caine_series_31727,
        aral_2bec_ylva_yates_series_32147,
        aral_2bec_ylva_yates_series_32711,
        aral_2bec_ylva_caine_series_32974,
        aral_2bec_caine_hero010_series_32978,
        aral_2bec_ylva_yates_series_33224,
        aral_2bec_ylva_caine_series_33499,
        aral_2bec_caine_hero010_series_33503,
        aral_2bec_ylva_yates_series_33690,
        aral_2bec_ylva_caine_series_33900,
        aral_2bec_caine_hero010_series_33904,
        aral_2bec_ylva_yates_series_34126,
        aral_2bec_ylva_caine_series_34355,
        aral_2bec_ylva_yates_series_34539,
        aral_2bec_ylva_caine_series_34725,
        aral_2bec_ylva_yates_series_34838,
        aral_2bec_ylva_yates_series_35286,
        aral_2bec_ylva_yates_series_35652,
        aral_2bec_ylva_yates_series_36148,
        aral_2bec_ylva_yates_series_36453,
        aral_2bec_ylva_yates_series_36947,
        aral_2bec_ylva_yates_series_37274,
        aral_2bec_caine_hero010_series_37280,
        aral_2bec_ylva_caine_series_37454,
        aral_2bec_ylva_yates_series_37624,
        aral_2bec_ylva_yates_series_39784,
        aral_2bec_caine_hero010_series_39790,
        aral_2bec_ylva_yates_series_40624,
        aral_2bec_caine_hero010_series_40630,
        aral_2bec_caine_hero010_series_41240,
        aral_2bec_caine_hero010_series_41544,
        aral_2bec_caine_hero010_series_43591,
        aral_2bec_caine_hero010_series_43950,
        aral_2bec_ylva_yates_series_44903,
        aral_2bec_caine_hero010_series_44909,
        aral_2bec_ylva_yates_series_45647,
        aral_2bec_ylva_yates_series_49604,
        aral_2bec_ylva_yates_series_50849,
        aral_2bec_ylva_caine_series_52965,
        aral_2bec_caine_hero010_series_53571,
        aral_2f70_gwen_shin_series_5073,
        aral_2f70_ylva_shin_series_5198,
        aral_2f70_gwen_skye_series_5310,
        aral_2f70_ylva_skye_series_5408,
        aral_2f70_gwen_shin_series_5410,
        aral_2f70_gwen_skye_series_5497,
        aral_2f70_ylva_shin_series_5495,
        aral_2f70_ylva_skye_series_5587,
        aral_2f70_gwen_shin_series_5589,
        aral_2f70_gwen_skye_series_5716,
        aral_2f70_ylva_shin_series_5714,
        aral_2f70_gwen_skye_series_6071,
        aral_2f70_gwen_skye_series_6770,
        aral_2f70_ylva_shin_series_6767,
        aral_2f70_gwen_skye_series_7040,
        aral_2f70_gwen_shin_series_7188,
        aral_2f70_ylva_shin_series_7364,
        aral_2f70_gwen_skye_series_8034,
        aral_2f70_gwen_shin_series_8311,
        aral_2f70_ylva_shin_series_8491,
        aral_2f70_ylva_shin_series_8974,
        aral_2f70_ylva_skye_series_9110,
        aral_2f70_ylva_shin_series_9237,
        aral_2f70_gwen_shin_series_12779,
        aral_2f70_gwen_skye_series_13299,
        aral_2f70_ylva_skye_series_15872,
        aral_2f70_gwen_skye_series_16192,
        aral_2f70_ylva_shin_series_16188,
        aral_2f70_gwen_shin_series_16391,
        aral_2f70_gwen_skye_series_16644,
        aral_2f70_ylva_shin_series_16640,
        aral_2f70_ylva_skye_series_16799,
        aral_2f70_ylva_shin_series_16986,
        aral_2f70_ylva_shin_series_17326,
        aral_2f70_gwen_skye_series_19460,
        aral_2f70_gwen_skye_series_19800,
        aral_2f70_ylva_shin_series_19794,
        aral_2f70_ylva_skye_series_19882,
        aral_2f70_gwen_shin_series_19886,
        aral_2f70_gwen_skye_series_20012,
        aral_2f70_ylva_shin_series_20008,
        aral_2f70_gwen_shin_series_20098,
        aral_2f70_gwen_shin_series_20999,
        aral_2f70_gwen_shin_series_21298,
        aral_2f70_gwen_shin_series_21713,
        aral_2f70_ylva_shin_series_21898,
        aral_2f70_gwen_shin_series_22075,
        aral_2f70_ylva_shin_series_22178,
        aral_2f70_gwen_shin_series_22344,
        aral_2f70_gwen_skye_series_22816,
        aral_2f70_gwen_shin_series_23775,
        aral_2f70_gwen_skye_series_24616,
        aral_2f70_ylva_skye_series_24843,
        aral_2f70_gwen_shin_series_24847,
        aral_2f70_gwen_skye_series_25101,
        aral_2f70_gwen_skye_series_26455,
        aral_2f70_ylva_shin_series_26451,
        aral_2f70_ylva_skye_series_26653,
        aral_2f70_gwen_skye_series_27102,
        aral_2f70_ylva_shin_series_27099,
        aral_2f70_ylva_skye_series_27226,
        aral_2f70_ylva_shin_series_27380,
        aral_2f70_gwen_shin_series_28881,
        aral_2f70_gwen_skye_series_29088,
        aral_2f70_gwen_shin_series_29340,
        aral_2f70_gwen_skye_series_29743,
        aral_2f70_gwen_skye_series_30055,
        aral_2f70_gwen_shin_series_30218,
        aral_2f70_gwen_skye_series_30361,
        aral_2f70_ylva_skye_series_30538,
        aral_2f70_gwen_shin_series_30541,
        aral_2f70_ylva_shin_series_31308,
        aral_2f70_ylva_shin_series_31539,
        aral_2f70_ylva_shin_series_31784,
        aral_2f70_ylva_shin_series_32166,
        aral_2f70_ylva_shin_series_32733,
        aral_2f70_ylva_shin_series_32955,
        aral_2f70_ylva_shin_series_33222,
        aral_2f70_gwen_shin_series_33572,
        aral_2f70_ylva_shin_series_33733,
        aral_2f70_ylva_shin_series_34221,
        aral_2f70_gwen_skye_series_34555,
        aral_2f70_ylva_shin_series_34553,
        aral_2f70_ylva_skye_series_34725,
        aral_2f70_gwen_skye_series_34880,
        aral_2f70_ylva_shin_series_34878,
        aral_2f70_gwen_shin_series_34977,
        aral_2f70_gwen_skye_series_35109,
        aral_2f70_ylva_skye_series_35315,
        aral_2f70_gwen_shin_series_35318,
        aral_2f70_ylva_shin_series_35433,
        aral_2f70_gwen_skye_series_35614,
        aral_2f70_ylva_skye_series_35761,
        aral_2f70_gwen_shin_series_35764,
        aral_2f70_gwen_skye_series_36078,
        aral_2f70_ylva_shin_series_36075,
        aral_2f70_ylva_skye_series_36226,
        aral_2f70_gwen_shin_series_36229,
        aral_2f70_gwen_skye_series_36365,
        aral_2f70_ylva_shin_series_36362,
        aral_2f70_gwen_shin_series_36576,
        aral_2f70_gwen_shin_series_37064,
        aral_2f70_gwen_skye_series_37254,
        aral_2f70_ylva_skye_series_37449,
        aral_2f70_gwen_shin_series_37452,
        aral_2f70_gwen_skye_series_37602,
        aral_2f70_gwen_shin_series_37758,
        aral_2f70_gwen_skye_series_37913,
        aral_2f70_ylva_shin_series_37910,
        aral_2f70_gwen_shin_series_38048,
        aral_2f70_ylva_shin_series_38198,
        aral_2f70_gwen_skye_series_38411,
        aral_2f70_gwen_shin_series_38538,
        aral_2f70_ylva_shin_series_38661,
        aral_2f70_gwen_shin_series_38809,
        aral_2f70_ylva_shin_series_38958,
        aral_2f70_ylva_shin_series_39386,
        aral_2f70_ylva_skye_series_39602,
        aral_2f70_ylva_skye_series_40565,
        aral_2f70_ylva_shin_series_40780,
        aral_2f70_ylva_skye_series_40941,
        aral_2f70_gwen_shin_series_43064,
        aral_8033_ylva_celeste_series_4448,
        aral_8033_amael_ylva_series_4635,
        aral_8033_ylva_caine_series_4641,
        aral_8033_reim_amael_series_4762,
        aral_8033_ylva_celeste_series_4770,
        aral_8033_amael_ylva_series_4899,
        aral_8033_ylva_caine_series_4903,
        aral_8033_reim_amael_series_5105,
        aral_8033_ylva_celeste_series_5113,
        aral_8033_amael_ylva_series_5245,
        aral_8033_ylva_caine_series_5249,
        aral_8033_ylva_celeste_series_6433,
        aral_8033_reim_amael_series_7179,
        aral_8033_amael_ylva_series_7183,
        aral_8033_ylva_caine_series_7187,
        aral_8033_reim_caine_series_7317,
        aral_8033_ylva_caine_series_7495,
        aral_8033_amael_ylva_series_8969,
        aral_8033_ylva_celeste_series_8973,
        aral_8033_reim_amael_series_9208,
        aral_8033_reim_celeste_series_9332,
        aral_8033_ylva_celeste_series_12376,
        aral_8033_ylva_caine_series_12577,
        aral_8033_amael_ylva_series_12848,
        aral_8033_ylva_caine_series_12852,
        aral_8033_ylva_celeste_series_12971,
        aral_8033_ylva_caine_series_13371,
        aral_8033_amael_ylva_series_15646,
        aral_8033_reim_amael_series_15763,
        aral_8033_amael_ylva_series_15902,
        aral_8033_reim_amael_series_16013,
        aral_8033_ylva_celeste_series_17629,
        aral_8033_reim_celeste_series_17751,
        aral_8033_ylva_celeste_series_17885,
        aral_8033_reim_celeste_series_17994,
        aral_8033_ylva_celeste_series_18246,
        aral_8033_reim_amael_series_19205,
        aral_8033_ylva_celeste_series_19316,
        aral_8033_reim_caine_series_19539,
        aral_8033_reim_amael_series_19708,
        aral_8033_reim_amael_series_20068,
        aral_8033_reim_caine_series_20720,
        aral_8033_reim_caine_series_20980,
        aral_8033_ylva_celeste_series_22956,
        aral_8033_ylva_celeste_series_23314,
        aral_8033_reim_amael_series_23964,
        aral_8033_ylva_caine_series_23940,
        aral_8033_reim_celeste_series_24075,
        aral_8033_reim_celeste_series_24442,
        aral_8033_ylva_caine_series_24426,
        aral_8033_ylva_celeste_series_24700,
        aral_8033_reim_caine_series_25127,
        aral_8033_reim_caine_series_25393,
        aral_8033_ylva_celeste_series_26040,
        aral_8033_amael_ylva_series_29874,
        aral_8033_amael_ylva_series_30046,
        aral_8033_ylva_celeste_series_30801,
        aral_8033_ylva_caine_series_31009,
        aral_8033_ylva_celeste_series_31604,
        aral_8033_reim_amael_series_34160,
        aral_8033_reim_amael_series_34532,
        aral_8033_ylva_celeste_series_36914,
        aral_8033_ylva_caine_series_37055,
        aral_8033_ylva_celeste_series_37199,
        aral_8033_ylva_caine_series_37283,
        aral_8033_ylva_celeste_series_37387,
        aral_8033_ylva_caine_series_37506,
        aral_8033_ylva_celeste_series_37674,
        aral_8033_ylva_celeste_series_38282,
        aral_8033_reim_caine_series_38636,
        aral_8033_reim_celeste_series_39207,
        aral_8033_reim_caine_series_39312,
        aral_8033_reim_celeste_series_39428,
        aral_8033_ylva_celeste_series_40033,
        aral_8033_amael_ylva_series_40293,
        aral_8033_ylva_celeste_series_40295,
        aral_8033_ylva_caine_series_40405,
        aral_8033_amael_ylva_series_42129,
        aral_8033_ylva_celeste_series_42131,
        aral_8033_ylva_caine_series_42279,
        aral_8033_ylva_celeste_series_42682,
        aral_8033_ylva_caine_series_42836,
        aral_8033_ylva_celeste_series_43036,
        aral_8033_ylva_caine_series_43203,
        aral_ff8a_lyra_alpha_series_5609,
        aral_ff8a_lyra_alpha_series_6074,
        aral_ff8a_lyra_alpha_series_6390,
        aral_ff8a_lyra_alpha_series_7235,
        aral_ff8a_lyra_alpha_series_7767,
        aral_ff8a_lyra_alpha_series_10043,
        aral_ff8a_lyra_alpha_series_10527,
        aral_ff8a_lyra_alpha_series_37711,
        aral_ff8a_lyra_alpha_series_39590,
        aral_ff8a_lyra_alpha_series_40042,
        aral_ff8a_lyra_alpha_series_44059,
        aral_ff8a_lyra_alpha_series_44399,
        aral_ff8a_lyra_alpha_series_44766,
        aral_ff8a_lyra_alpha_series_45736,
        aral_ff8a_lyra_alpha_series_46969,
        aral_ff8a_lyra_alpha_series_47584,
        aral_ff8a_lyra_alpha_series_47875,
        aral_ff8a_lyra_alpha_series_48175,
        aral_ff8a_lyra_alpha_series_48501,
        aral_ff8a_lyra_alpha_series_48911,
        aral_ff8a_lyra_alpha_series_49448,
        aral_ff8a_lyra_alpha_series_49812,
        aral_ff8a_lyra_alpha_series_54666,
        aral_ff8a_lyra_alpha_series_55701,
        aral_ff8a_lyra_alpha_series_73511,
        aral_ff8a_lyra_alpha_series_77555,
        aral_ff8a_lyra_alpha_series_78693,
    );

    traces!(
        assert_income_tick,
        rise_varya_span_10342,
        rise_tony_span_10585,
        rise_alpha_span_10587,
        rise_skye_span_10590,
        rise_inara_span_10601,
        rise_baron_span_10788,
        rise_tony_span_10805,
        rise_ardan_span_10807,
        rise_tony_span_11068,
        rise_inara_span_11084,
        rise_varya_span_11362,
        rise_baron_span_11273,
        rise_skye_span_11283,
        rise_ardan_span_11292,
        rise_tony_span_11520,
        rise_varya_span_12299,
        rise_inara_span_11537,
        rise_baron_span_12323,
        rise_skye_span_12333,
        rise_ardan_span_12343,
        rise_varya_span_13234,
        rise_tony_span_13035,
        rise_ardan_span_13071,
        rise_inara_span_13073,
        rise_skye_span_13366,
        rise_tony_span_13691,
        rise_ardan_span_13695,
        rise_inara_span_13697,
        rise_varya_span_14139,
        rise_tony_span_13999,
        rise_skye_span_14005,
        rise_baron_span_14301,
        rise_tony_span_14318,
        rise_ardan_span_14322,
        rise_inara_span_14324,
        rise_tony_span_14618,
        rise_varya_span_15062,
        rise_baron_span_14902,
        rise_tony_span_14918,
        rise_ardan_span_14922,
        rise_tony_span_15185,
        rise_skye_span_15191,
        rise_inara_span_15203,
        rise_varya_span_15972,
        rise_baron_span_15960,
        rise_ardan_span_15980,
        rise_tony_span_16251,
        rise_skye_span_16257,
        rise_tony_span_16263,
        rise_inara_span_16269,
        rise_baron_span_16529,
        rise_ardan_span_16551,
        rise_varya_span_16896,
        rise_skye_span_16853,
        rise_tony_span_16859,
        rise_inara_span_16865,
        rise_baron_span_17120,
        rise_ardan_span_17140,
        rise_tony_span_17429,
        rise_skye_span_17435,
        rise_tony_span_17441,
        rise_varya_span_17814,
        rise_baron_span_17699,
        rise_ardan_span_17719,
        rise_inara_span_17721,
        rise_tony_span_17992,
        rise_skye_span_17998,
        rise_tony_span_18004,
        rise_baron_span_18191,
        rise_ardan_span_18211,
        rise_tony_span_18455,
        rise_skye_span_18461,
        rise_varya_span_18652,
        rise_inara_span_18473,
        rise_baron_span_19181,
        rise_tony_span_19197,
        rise_ardan_span_19201,
        rise_tony_span_19504,
        rise_skye_span_19510,
        rise_inara_span_19523,
        rise_baron_span_19755,
        rise_varya_span_20055,
        rise_skye_span_20052,
        rise_tony_span_20059,
        rise_ardan_span_20063,
        rise_inara_span_20065,
        rise_varya_span_20971,
        rise_tony_span_20749,
        rise_skye_span_20755,
        rise_tony_span_20762,
        rise_ardan_span_20766,
        rise_inara_span_21155,
        rise_tony_span_21521,
        rise_varya_span_21870,
        rise_tony_span_21534,
        rise_ardan_span_21538,
        rise_skye_span_21919,
        rise_inara_span_21932,
        rise_varya_span_22516,
        rise_tony_span_22262,
        rise_ardan_span_22281,
        rise_skye_span_23129,
        rise_inara_span_23142,
        rise_tony_span_23459,
        rise_ardan_span_23476,
        rise_varya_span_24026,
        rise_baron_span_23826,
        rise_skye_span_23839,
        rise_inara_span_23852,
        rise_ardan_span_24154,
        rise_skye_span_24501,
        rise_varya_span_24923,
        rise_ardan_span_24833,
        rise_tony_span_25160,
        rise_skye_span_25166,
        rise_baron_span_25466,
        rise_ardan_span_25490,
        rise_inara_span_25492,
        rise_varya_span_25842,
        rise_tony_span_25766,
        rise_baron_span_26068,
        rise_skye_span_26080,
        rise_varya_span_26367,
        rise_ardan_span_26090,
        rise_inara_span_26092,
        rise_baron_span_27262,
        rise_tony_span_27268,
        rise_skye_span_27274,
        rise_ardan_span_27284,
        rise_varya_span_27831,
        rise_inara_span_27610,
        rise_skye_span_27871,
        rise_ardan_span_27882,
        rise_tony_span_28158,
        rise_inara_span_28178,
        rise_skye_span_28432,
        rise_varya_span_28743,
        rise_ardan_span_28442,
        rise_tony_span_28772,
        rise_inara_span_28792,
        rise_baron_span_29036,
        rise_skye_span_29048,
        rise_ardan_span_29061,
        rise_tony_span_29341,
        rise_varya_span_29657,
        rise_skye_span_29601,
        rise_ardan_span_29610,
        rise_varya_span_30609,
        rise_baron_span_30527,
        rise_tony_span_30531,
        rise_inara_span_30550,
        rise_skye_span_30851,
        rise_ardan_span_30860,
        rise_baron_span_31177,
        rise_tony_span_31181,
        rise_varya_span_31534,
        rise_inara_span_31201,
        rise_skye_span_31561,
        rise_ardan_span_31571,
        rise_baron_span_31831,
        rise_tony_span_31835,
        rise_varya_span_32429,
        rise_skye_span_32216,
        rise_ardan_span_32226,
        rise_baron_span_32571,
        rise_tony_span_32575,
        rise_inara_span_32593,
        rise_skye_span_32905,
        rise_ardan_span_32914,
        rise_varya_span_33376,
        rise_baron_span_33188,
        rise_tony_span_33192,
        rise_varya_span_33792,
        rise_skye_span_33521,
        rise_ardan_span_33530,
        rise_inara_span_33532,
        rise_baron_span_34386,
        rise_tony_span_34390,
        rise_skye_span_34690,
        rise_ardan_span_34699,
        rise_inara_span_34701,
        rise_baron_span_35004,
        rise_tony_span_35008,
        rise_varya_span_35250,
        rise_tony_span_35289,
        rise_ardan_span_35291,
        rise_inara_span_35293,
        rise_baron_span_35581,
        rise_skye_span_35591,
        rise_tony_span_35821,
        rise_ardan_span_35823,
        rise_inara_span_35825,
        rise_varya_span_36176,
        rise_baron_span_36040,
        rise_skye_span_36050,
        rise_ardan_span_36309,
        rise_inara_span_36311,
        rise_varya_span_37078,
        rise_skye_span_36886,
        rise_tony_span_36893,
        rise_ardan_span_36896,
        rise_varya_span_37984,
        rise_inara_span_37750,
        rise_baron_span_38038,
        rise_skye_span_38049,
        rise_ardan_span_38059,
        rise_tony_span_38349,
        rise_inara_span_38355,
        rise_varya_span_38896,
        rise_skye_span_38674,
        rise_ardan_span_38684,
        rise_tony_span_39012,
        rise_inara_span_39018,
        rise_baron_span_39359,
        rise_skye_span_39370,
        rise_ardan_span_39380,
        rise_varya_span_39809,
        rise_tony_span_39706,
        rise_inara_span_39712,
        rise_skye_span_40038,
        rise_ardan_span_40048,
        rise_varya_span_40708,
        rise_tony_span_40392,
        rise_tony_span_40734,
        rise_skye_span_40740,
        rise_varya_span_41634,
        rise_ardan_span_40749,
        rise_inara_span_40751,
        rise_tony_span_41999,
        rise_skye_span_42005,
        rise_ardan_span_42014,
        rise_varya_span_42550,
        rise_baron_span_42373,
        rise_inara_span_42397,
        rise_ardan_span_42719,
    );
}
