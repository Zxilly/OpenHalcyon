//! Vainglory CE game transport. Decrypted messages preserve every byte,
//! including ambiguous padding, so unknown opcodes can be re-encoded exactly.

pub use halcyon_types::{ce, player_actions, skin_hash};
mod codec;
mod opcode;
mod packets;
mod solo_structure;
pub mod spec;

pub use codec::async_frame;
pub use codec::cipher::{
    HelloEndpoint, MatchCipher, hello, hello_with_port, parse_hello, parse_hello_endpoint,
};
pub use codec::message::{
    ActionWords, ControlEntry, DraftHeroChoice, Fields, LaneMinionSpawn, Message,
};
pub use codec::replay::{ReplayReader, ReplayRecord, ReplayWriter};
pub use codec::wire_text::{self, FixedAscii};
pub use codec::{ACK_FRAME, MAX_PAYLOAD, read_frame};

pub use opcode::{
    Opcode, OpcodeAuditCategory, OpcodeAuditEntry, UnknownOpcodeName, WireOpcode, wire_opcode,
};
pub use solo_structure::SoloStructure;

pub use spec::live::LiveFields;
pub use spec::metadata::{AndroidLayout, READ_SIZES};
pub use spec::outbound::{OUTBOUND_LAYOUTS, OutboundAction, OutboundLayout, OutboundOperands};
pub use spec::static_actions::{STATIC_ACTIONS, StaticAction, StaticActionLayout, StaticValue};

pub use packets::combat::{
    ActorAttributeBody, ActorBounceBody, ActorDeadBody, ActorFlagChange, ActorFlags, ActorResource,
    ActorRespawnBody, ActorUndeadBody, AttributeChange, BuffApplication, BuffChange,
    BuffDefinition, BuffExtras, BuffMutation, BuffPrefix, BuffStack, BuyItemBody,
    CampVisibilityBody, CampVisibilityState, CancelAbilityBody, ClearAbilityOverrideBody,
    ConsumeItemBody, CooldownMode, DeathBody, DecrementBuffStackBody, DestroyEntityBody,
    DowngradeAbilityBody, EntityStatBody, EntityStatPrefix, EquippedTalent,
    FLAG_CLIENT_EXPIRES_ON_TIMEOUT, FLAG_HITS_UNTARGETABLE, FLAG_SURVIVES_DEATH, FaceDirBody,
    ForcedMove, ForcedMoveMode, GrantAbilityBody, HealthImpactType, ImpactBody, InitCooldownBody,
    InitCooldownPayload, InvalidateTalentBody, ItemAction, ItemActivationMode, ItemGrantBody,
    ItemStack, ItemStacks, LaneBasicSwing, LevelUpBody, MASK_BRUSH, MASK_FULL, MASK_HIDDEN,
    MASK_NORMAL, MASK_NORMAL_STEALTH, MASK_TRUE_SIGHT, MAX_KINDRED_BUFF_DEF_ID,
    MAX_PROJECTILE_DEF_IDX, MinimapSpawnPhase, ModifyAbilityChargesBody,
    ModifyBasicAttackTargetBody, ModifyBuffMaxStacksBody, ModifyCooldownBody, ModifyVisibilityBody,
    MoveAndFaceBody, MoveCmd, MovePointRequestBody, MoveToBody, NATIVE_BUFF_COUNT,
    NATIVE_BUFF_FLAGS, NativeBuffFlags, NeutralPointAbility, OrbitAction, OrbitPosition,
    OverrideAbilityBody, PlayPfxAtLocation, PlayPointAbilityBody, PlayTargetAbilityBody,
    PositionBody, ProjectileAction, ProjectileFire, RecommendedBuildPath, RejectBuyItemBody,
    RequestCancelAbilityBody, RequestModifyBasicAttackTargetBody, RequestPointAbilityBody,
    RequestRecommendedBuildPathBody, RequestTargetAbilityBody, RequestUpgradeAbilityBody,
    ResourceChange, RespawnTimerBody, SendAggroStateBody, ServerMoveBody, SetMinimapSpawnPhaseBody,
    SetRecommendedBuildPathBody, StatModifierPrefix, StopActorBody, TalentSelection,
    TeleportToBody, TowerAggro, TreantOrbSelector, UnequipTalentBody, VISIBILITY_AUX_VIEWERS,
    VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_DEEP_STEALTH, VISIBILITY_BIT_NORMAL,
    VISIBILITY_BIT_STEALTH, VISIBILITY_VIEWER_COUNT, VisibilityBody, ZoneAction,
    reconcile_inventory,
};
pub use packets::lobby::draft_5v5 as draft;
pub use packets::lobby::draft_5v5::{
    DraftAction, DraftBuildPath, DraftPosition, RankedDraftPhase, RankedDraftSeat,
    RankedDraftStatePacket,
};
pub use packets::lobby::{
    self, AralRerollStateBody, AralRoster, ConfirmSceneOwnerBody, DraftCatalogEntryBody,
    DraftModeAnnouncementBody, DraftPreferenceFlags, DraftRoster, DraftRosterBody, DraftSlot,
    DraftSlotBody, MatchSettingsBody, MatchSettingsPrefix, PlayerInfoBody, PlayerInfoPrefix,
    PlayerInfoSummaryPrefix, PlayerLoadedSceneBody, RecallRank, RegisterPlayerUuidBody,
    SceneReadinessRow, SceneReadinessRowsBody, SceneSettingsBody,
};
pub use packets::match_ui::{
    AnnouncementBody, AnnouncementKey, AralSurrenderBoard, ClockSyncBody, CrystalShatteredBody,
    EndMatchBody, EndMatchReason, Flyout, FlyoutText, HudQuickMessage, HudQuickSelector,
    KickPlayerBody, MAX_PLAYBACK_SPEED, MAX_SURRENDER_SLOTS, MIN_PLAYBACK_SPEED, MapPing,
    MapPingSelector, MatchStatistics, MatchStatisticsMut, ModifyGameModeVarBody, PauseCommand,
    PauseTutorialBody, PlayerSpectatorState, PlayerStatistics, REPLAY_FORMAT_VERSION,
    REPLAY_MANIFEST_FILE, ReplayChunkMetadata, ReplayManifest, ReplayParticipantSummary,
    SetPlayerAsSpectatorBody, SetSimulationSpeedBody, SpectatorSeekUnit, SpectatorTimelineControl,
    StartMatchBody, StatisticsReport, StatisticsWireBody, SurrenderPhase, SurrenderRequestBody,
    SurrenderVote, TeamStatistics, TeamSurrenderBoard, VGR_HEADER_EXTENSION_OPCODE, VgrHeaderFrame,
    WorldClockBody,
};
pub use packets::spawn::{
    EntityLifeState, EntitySpawnBody, EntityStatMask, HeroDeathState, HeroDraftBuildPath,
    HeroDraftRole, HeroSpawnBody, HeroSpawnPrefix, WireTeam,
};
