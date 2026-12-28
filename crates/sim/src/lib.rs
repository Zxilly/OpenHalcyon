//! Deterministic straight-lane validation map. Coordinates are project world units.
//! Vision, spawn offsets, windup, attack cadence, retreat and respawn are project rules.

mod ai;
mod combat;
mod ecs;
mod heroes;
mod items;
pub mod maps;
mod nav;
mod periodic;

pub use ai::{
    AbilityRole, ActiveItemCategory, ActiveItemIntent, BotDiagnostics, BotHeroDiagnostics,
    ClassifiedAbility, HeroIntentCatalog, HeroKitIntent, HeroPolicyDecision, MacroMode,
    ObjectiveInfo, ObjectiveKind, TargetPattern, ThreatAssessment,
};
pub use combat::casting::{CancelledWindup, CastPreview, CooldownAt, DebitAt};
pub use combat::native_learn::{
    known_native_learn_operand, native_learn_operand, native_learn_request,
};
pub use combat::shot::BasicLaunch;
pub use combat::{ATTACK_REVEAL_DURATION_BITS, ATTACK_REVEAL_TICKS, AbilitySlot, CastTarget};
pub use ecs::ace::{AceBuff, AceChange, AceEffect};
pub use ecs::actors::{ActorView, Actors, MutView};
pub use ecs::components::{
    ActorAttackTarget, ActorDeltaBatch, ActorIdentity, ActorLifecycle, ActorModeScore, ActorOrder,
    ActorProgression, ActorReplicatedStats, ActorShieldState, ActorTransform, ActorVisibilityState,
    ActorVitals,
};
pub use ecs::control::Displacement;
pub use ecs::emotes;
pub use ecs::events::{
    ActiveCombatChild, ActiveSimBuff, ArcRecursionPhase, AssistShare, AttackItem, AttackItemChange,
    AttackItemState, CastProjectile, CombatEvent, CombatFeedback, DamagePresentation,
    DashProjectile, DefensiveItem, DelayedStun, DisplacementLock, EquipmentHeal, Event,
    FeedbackEffect, ForcedMoveInterruption, ForcedMoveKind, HealKind, HeroAbilityEvent,
    ImpactEffect, ImpactSight, ItemEvent, ItemSlow, LifecycleEvent, LyraHeavyRelease,
    MagnusTrigger, ObjectiveEvent, ProgressionEvent, ProjectileDefinition, ProjectileEnd,
    ProjectileId, ProjectileLaunchKind, RewardSource, SecondaryOrigin, SimBuffKind,
    SkyeVolleyShape, TeamItemEffect, VoxResonanceTrigger, YlvaMineContact,
};
pub use ecs::rules::{SOLO_CRYSTAL_START_INSTANCES, WorldRules};
pub use ecs::score::{
    AmbientGold, AmbientPayout, CombatCounters, DamageSchool, FIRST_BLOOD_GOLD, HeroDefeat,
    PlayerScore, TeamScore,
};
pub use ecs::world::{
    Command, Entity, FlatSpeedDecay, HeroStatLayers, HeroWireItemSlot, Kind, MAX_CLIENT_AIM_COORD,
    MAX_CLIENT_AIM_HEIGHT, MoveSpeedSnapshot, Position, Room, RoomState, SlowOrigin, TICK_HZ,
    World, is_valid_client_point, is_valid_client_vector, rules_digest, rules_version,
    sim_buff_instance,
};
pub use halcyon_data::RULES_VERSION;
pub use heroes::engine::spin_up::{SPIN_UP_ATTACK_SPEED, SPIN_UP_MOVE_SPEED};
pub use heroes::engine::{ActiveStealth, StealthKind, StealthSource};
pub use heroes::kits::baptiste::{REAP_CAPACITY, REAP_TICKS, Reap};
pub use heroes::kits::caine::{
    CAINE_FAST_CAST_TICKS, CAINE_RELOAD_TICKS, CaineAmmo, CaineImpact, CaineMagazine, CaineMarker,
    CainePerk, CaineTimer,
};
pub use heroes::native::amael::KickKind;
pub use heroes::native::reboot::AlphaRebootTimer;
pub use heroes::native::sigil::SigilDebit;
pub use heroes::native::skedaddle::GWEN_TRAVEL_STEP;
pub use heroes::talents::TalentStatBonus;
pub use items::actives::CapacitorTrigger;
pub use items::actives::DamageOrigin;
pub use items::actives::ItemTarget;
pub use items::actives::STORMGUARD_COOLDOWN_KEY;
pub use items::aral_inventory::{ARAL_ITEM_CAPACITY, AralInventory, AralItem, AralStarter};
pub use items::shop::{
    BasicItem, HeldItem, ItemSale, ItemStats, NativeItemStat, Purchase, PurchaseDelivery,
    RemainingEquipment,
};
pub use items::vision_devices::{VisionDevice, VisionDeviceKind};
pub use maps::aral::{
    ARAL_FIRST_STATIC_ACTOR, ARAL_GUARDS, ARAL_PLATFORM_TICKS, ARAL_PREP_TICKS,
    ARAL_RECHARGE_TICKS, ARAL_RESPAWN_PULSES, ARAL_RESPAWN_SPEED_TICKS, ARAL_SIDE_SLOTS,
    ARAL_STAGE_PULSE_TICKS, ARAL_STAGE_SPEED_TICKS, TurretEffect, aral_lane_move_bonus,
};
pub use maps::blitz::{BLITZ_PREP_TICKS, BlitzTalentSlot};
pub use maps::fold_3v3::FOLD_3V3_PREP_TICKS;
pub use maps::minimap::MinimapCamp;
pub use maps::sovereigns_5v5::{
    CampKind5v5, CampVisibilityState5v5, CampVisibilityTransition5v5, Hero5v5Status,
    SOVEREIGNS_5V5_PREP_TICKS,
};
pub use maps::{blitz as map_blitz, fold_3v3 as map_3v3, sovereigns_5v5 as map_5v5};
