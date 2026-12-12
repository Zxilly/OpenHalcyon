//! Deterministic straight-lane validation map. Coordinates are project world units.
//! Vision, spawn offsets, windup, attack cadence, retreat and respawn are project rules.

mod ai;
mod combat;
mod ecs;
mod heroes;
mod items;
pub mod maps;
mod nav;

pub use ai::{
    AbilityRole, ActiveItemCategory, ActiveItemIntent, BotDiagnostics, BotHeroDiagnostics,
    ClassifiedAbility, HeroIntentCatalog, HeroKitIntent, HeroPolicyDecision, MacroMode,
    ObjectiveInfo, ObjectiveKind, TargetPattern, ThreatAssessment,
};
pub use combat::native_learn::{
    known_native_learn_operand, native_learn_operand, native_learn_request,
};
pub use combat::{ATTACK_REVEAL_DURATION_BITS, ATTACK_REVEAL_TICKS, AbilitySlot, CastTarget};
pub use ecs::actors::{ActorView, Actors, MutView};
pub use ecs::components::{
    ActorAttackTarget, ActorDeltaBatch, ActorIdentity, ActorLifecycle, ActorModeScore, ActorOrder,
    ActorProgression, ActorReplicatedStats, ActorShieldState, ActorTransform, ActorVisibilityState,
    ActorVitals,
};
pub use ecs::events::{
    ActiveCombatChild, ActiveSimBuff, ArcRecursionPhase, CastProjectile, CombatEvent,
    DamagePresentation, Event, ForcedMoveKind, HealKind, HeroAbilityEvent, ItemEvent,
    LifecycleEvent, LyraHeavyRelease, ObjectiveEvent, ProgressionEvent, ProjectileDefinition,
    ProjectileEnd, ProjectileId, ProjectileLaunchKind, RewardSource, SimBuffKind,
};
pub use ecs::rules::{SOLO_CRYSTAL_START_INSTANCES, WorldRules};
pub use ecs::score::{CombatCounters, DamageSchool, PlayerScore, TeamScore};
pub use ecs::world::{
    Command, Entity, FlatSpeedDecay, HeroStatLayers, HeroWireItemSlot, ImpactEffect, Kind,
    MoveSpeedSnapshot, Position, Room, RoomState, TICK_HZ, World, rules_digest, rules_version,
};
pub use halcyon_data::RULES_VERSION;
pub use heroes::engine::{ActiveStealth, StealthKind, StealthSource};
pub use heroes::native::amael::KickKind;
pub use heroes::talents::TalentStatBonus;
pub use items::actives::DamageOrigin;
pub use items::actives::ItemTarget;
pub use items::actives::STORMGUARD_COOLDOWN_KEY;
pub use items::aral_inventory::{ARAL_ITEM_CAPACITY, AralInventory, AralItem, AralStarter};
pub use items::shop::{BasicItem, HeldItem, ItemSale, ItemStats, NativeItemStat, Purchase};
pub use items::vision_devices::{VisionDevice, VisionDeviceKind};
pub use maps::aral::ARAL_PREP_TICKS;
pub use maps::blitz::{BLITZ_PREP_TICKS, BlitzTalentSlot};
pub use maps::fold_3v3::FOLD_3V3_PREP_TICKS;
pub use maps::minimap::MinimapCamp;
pub use maps::sovereigns_5v5::{
    CampKind5v5, CampVisibilityState5v5, CampVisibilityTransition5v5, Hero5v5Status,
    SOVEREIGNS_5V5_PREP_TICKS,
};
pub use maps::{blitz as map_blitz, fold_3v3 as map_3v3, sovereigns_5v5 as map_5v5};
