//! In-match combat, movement, lifecycle, buff, zone/orbit, ability, and item wire codecs.

mod abilities;
mod buff_flags;
mod buff_limits;
mod buffs;
mod impacts;
mod inventory;
mod items;
mod lifecycle;
mod movement;
mod zones_orbits;

pub(crate) use abilities::RequestEquipTalentWire;
pub use abilities::{
    CancelAbilityBody, ClearAbilityOverrideBody, CooldownMode, DowngradeAbilityBody,
    EquippedTalent, GrantAbilityBody, InitCooldownBody, InitCooldownPayload, InvalidateTalentBody,
    LaneBasicSwing, MAX_PROJECTILE_DEF_IDX, ModifyAbilityChargesBody, ModifyCooldownBody,
    NeutralPointAbility, OverrideAbilityBody, PlayPfxAtLocation, PlayPointAbilityBody,
    PlayTargetAbilityBody, ProjectileAction, ProjectileFire, RequestCancelAbilityBody,
    RequestPointAbilityBody, RequestTargetAbilityBody, RequestUpgradeAbilityBody, TalentSelection,
    TreantOrbSelector, UnequipTalentBody,
};
pub use buff_flags::{
    FLAG_CLIENT_EXPIRES_ON_TIMEOUT, FLAG_HITS_UNTARGETABLE, FLAG_SURVIVES_DEATH, NATIVE_BUFF_COUNT,
    NATIVE_BUFF_FLAGS, NativeBuffFlags,
};
pub use buff_limits::ModifyBuffMaxStacksBody;
pub use buffs::{
    BuffApplication, BuffChange, BuffDefinition, BuffExtras, BuffMutation, BuffPrefix, BuffStack,
    DecrementBuffStackBody, MAX_KINDRED_BUFF_DEF_ID,
};
pub use impacts::{
    ActorAttributeBody, ActorFlagChange, ActorFlags, ActorResource, AttributeChange, DeathBody,
    EntityStatBody, EntityStatPrefix, HealthImpactType, ImpactBody, ModifyBasicAttackTargetBody,
    RequestModifyBasicAttackTargetBody, ResourceChange, StatModifierPrefix,
};
pub use inventory::{ItemStack, ItemStacks, reconcile_inventory};
pub use items::{
    BuyItemBody, ConsumeItemBody, ItemAction, ItemActivationMode, ItemGrantBody,
    RecommendedBuildPath, RejectBuyItemBody, RequestRecommendedBuildPathBody,
    SetRecommendedBuildPathBody,
};
pub use lifecycle::{
    ActorDeadBody, ActorRespawnBody, ActorUndeadBody, CampVisibilityBody, CampVisibilityState,
    DestroyEntityBody, LevelUpBody, MASK_BRUSH, MASK_FULL, MASK_HIDDEN, MASK_NORMAL,
    MASK_NORMAL_STEALTH, MASK_TRUE_SIGHT, MinimapSpawnPhase, ModifyVisibilityBody,
    RespawnTimerBody, SetMinimapSpawnPhaseBody, VISIBILITY_AUX_VIEWERS, VISIBILITY_BIT_BRUSH,
    VISIBILITY_BIT_DEEP_STEALTH, VISIBILITY_BIT_NORMAL, VISIBILITY_BIT_STEALTH,
    VISIBILITY_VIEWER_COUNT, VisibilityBody,
};
pub use movement::{
    ActorBounceBody, FaceDirBody, ForcedMove, ForcedMoveMode, MoveAndFaceBody, MoveCmd,
    MovePointRequestBody, MoveToBody, PositionBody, ServerMoveBody, StopActorBody, TeleportToBody,
};
pub use zones_orbits::{OrbitAction, OrbitPosition, SendAggroStateBody, TowerAggro, ZoneAction};
