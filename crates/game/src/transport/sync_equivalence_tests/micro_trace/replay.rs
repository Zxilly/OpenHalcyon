//! Replays short cause-and-effect chains from official captures.
//!
//! `scripts/extract_micro_traces.py` decodes every expected sequence from the
//! capture rows named in its fixture. The runner performs the same action in a
//! real room and reads only the packets one client receives: the subject's own,
//! or that of the teammate or enemy who recorded the capture.
use crate::protocol_invariants_tests::confirm_solo_roster;
use crate::replication::messages::wire_id;
use crate::transport::Delivery;
use crate::transport::sync_equivalence_tests::{Client, aral_room_with_heroes};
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
pub(in crate::transport) struct Observer {
    seat: usize,
    rx: mpsc::Receiver<Delivery>,
    wire_instances: bool,
}

impl Observer {
    fn join(client: &Client, observer: usize) -> Self {
        Self::join_with_opening(client, observer).0
    }

    pub(in crate::transport) fn join_with_opening(
        client: &Client,
        observer: usize,
    ) -> (Self, Vec<Message>) {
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

    pub(in crate::transport) fn join_wire(client: &Client, seat: usize) -> Self {
        Self {
            wire_instances: true,
            ..Self::join(client, seat)
        }
    }

    pub(in crate::transport) fn drain(&mut self) -> Vec<Message> {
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
    let path = super::directory().join(format!("{id}.json"));
    let source = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let fixture: MicroTraceFixture =
        serde_json::from_slice(&source).unwrap_or_else(|error| panic!("{id}: {error}"));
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
pub(in crate::transport) fn replay_client(id: &str) -> (Client, usize) {
    let (replay, start) = run_action(&load(id));
    (replay.client, start)
}

/// Stationary owner control for the Rise bot releases. Keep the same gear,
/// swing, and preparation time, but do not issue the bot's approach order.
pub(in crate::transport) fn stationary_owner_control(id: &str) -> (Client, usize) {
    let mut fixture = load(id);
    assert!(matches!(fixture.mode, MicroMode::Rise5v5Solo));
    assert!(matches!(fixture.action, MicroAction::AttackFromRest));
    assert!(fixture.pre_state.subject_seat.take().is_some());
    fixture.viewer = Viewer::Subject;
    let (replay, start) = run_action(&fixture);
    (replay.client, start)
}

/// Pause a captured sequence before the next server tick for interruption tests.
pub(in crate::transport) fn replay_client_until(
    id: &str,
    ticks: u64,
    purchases: &[u32],
) -> (Client, usize) {
    let mut fixture = load(id);
    assert!(ticks <= fixture.step_ticks);
    fixture.step_ticks = ticks;
    fixture.pre_state.items.extend_from_slice(purchases);
    let (replay, start) = run_action(&fixture);
    (replay.client, start)
}

/// Inspect the teammate's rewritten release alongside the caster's checkpoint.
pub(in crate::transport) fn witnessed_cast(id: &str) -> (Client, Vec<Message>) {
    let (mut replay, _) = run_action(&load(id));
    let witness = replay.observer.as_mut().unwrap().drain();
    (replay.client, witness)
}

/// Read the recording seat's messages when a private reply differs from the broadcast.
pub(in crate::transport) fn replay_observer(id: &str) -> Vec<Message> {
    let (mut replay, _) = run_action(&load(id));
    replay.observer.as_mut().unwrap().drain()
}

fn assert_micro_trace(id: &str) {
    let fixture = load(id);
    if let Err(diff) = check(&fixture, &replay(&fixture)) {
        panic!("{diff}");
    }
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
/// b98d3255 #26513..20. Only the buyer changes from capture seat 5 to
/// replay seat 0. Compare the entire receipt, including consume flags.
pub(in crate::transport) fn assert_lucky_strike(mut receipt: Vec<Message>) {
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
pub(in crate::transport) fn rose_contact_grants(
    id: &str,
    source: u32,
    target: u32,
) -> [Message; 2] {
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

#[path = "invariants.rs"]
mod invariants;
pub(super) use invariants::{Invariant, verify};
