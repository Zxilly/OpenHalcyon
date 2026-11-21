use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{fmt, str::FromStr};

macro_rules! opcodes {
    ($( $(#[$doc:meta])* $name:ident = $raw:literal => $wire_name:literal, )*) => {
        /// CE opcodes. Some identifiers retain early capture labels for API compatibility.
        /// In particular, `PlayerReconnected` clears two actor flags. Use `Message::actor_flags`
        /// to decode the receiver operations for 0x03EA through 0x03EC.
        #[derive(Debug, Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[repr(u16)]
        pub enum Opcode {
            $(
                $(#[$doc])*
                $name = $raw,
            )*
        }

        impl Opcode {
            pub const fn raw(self) -> u16 { self as u16 }
            pub const fn as_str(self) -> &'static str { match self { $( Self::$name => $wire_name, )* } }
            pub fn from_name(name: &str) -> Option<Self> {
                match name { $( $wire_name => Some(Self::$name), )* _ => None }
            }
            pub const ALL: &'static [Self] = &[$(Self::$name,)*];
        }
        /// Raw constants for pattern matching on legacy APIs carrying unrecognized opcodes.
        #[allow(non_upper_case_globals)]
        pub mod wire_opcode {
            $(
                $(#[$doc])*
                pub const $name: u16 = super::Opcode::$name.raw();
            )*
        }

        impl TryFrom<u16> for Opcode {
            type Error = u16;
            fn try_from(raw: u16) -> Result<Self, Self::Error> {
                match raw { $( $raw => Ok(Self::$name), )* other => Err(other) }
            }
        }
    };
}

/// Lossless CE wire opcode representation preserving unknown `u16` discriminants.
#[derive(Debug, Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WireOpcode {
    /// A catalogued build-147219 [`Opcode`] variant.
    Known(Opcode),
    /// An uncatalogued wire opcode value preserved without loss.
    Unknown(u16),
}

impl WireOpcode {
    /// Decodes a raw 16-bit wire opcode into [`WireOpcode`], preserving unknown values.
    #[must_use]
    pub fn from_raw(raw: u16) -> Self {
        match Opcode::try_from(raw) {
            Ok(opcode) => Self::Known(opcode),
            Err(other) => Self::Unknown(other),
        }
    }

    /// Returns the raw 16-bit wire discriminant.
    #[must_use]
    pub const fn raw(self) -> u16 {
        match self {
            Self::Known(opcode) => opcode.raw(),
            Self::Unknown(raw) => raw,
        }
    }

    /// Returns the catalogued [`Opcode`] if recognized.
    #[must_use]
    pub const fn known(self) -> Option<Opcode> {
        match self {
            Self::Known(opcode) => Some(opcode),
            Self::Unknown(_) => None,
        }
    }
}

impl From<Opcode> for WireOpcode {
    fn from(opcode: Opcode) -> Self {
        Self::Known(opcode)
    }
}

impl From<u16> for WireOpcode {
    fn from(raw: u16) -> Self {
        Self::from_raw(raw)
    }
}

impl From<WireOpcode> for u16 {
    fn from(opcode: WireOpcode) -> Self {
        opcode.raw()
    }
}

impl fmt::Display for WireOpcode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Known(opcode) => formatter.write_str(opcode.as_str()),
            Self::Unknown(raw) => write!(formatter, "Unknown(0x{raw:04X})"),
        }
    }
}

impl Serialize for WireOpcode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            match self {
                Self::Known(opcode) => serializer.serialize_str(opcode.as_str()),
                Self::Unknown(raw) => serializer.serialize_u16(*raw),
            }
        } else {
            serializer.serialize_u16(self.raw())
        }
    }
}

impl<'de> Deserialize<'de> for WireOpcode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = WireOpcode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a registered CE opcode name or unsigned 16-bit wire opcode")
            }

            fn visit_str<E: de::Error>(self, name: &str) -> Result<WireOpcode, E> {
                Opcode::from_name(name)
                    .map(WireOpcode::Known)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Str(name), &self))
            }

            fn visit_u64<E: de::Error>(self, raw: u64) -> Result<WireOpcode, E> {
                u16::try_from(raw)
                    .map(WireOpcode::from_raw)
                    .map_err(|_| E::invalid_value(de::Unexpected::Unsigned(raw), &self))
            }
        }
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(Visitor)
        } else {
            deserializer.deserialize_u16(Visitor)
        }
    }
}

/// Audit classification for placeholder, unseen, reserved, and spectator timeline opcodes.
#[derive(Debug, Clone, Copy, Eq, Hash, PartialEq)]
pub enum OpcodeAuditCategory {
    /// One of the six `Unresolved*` opcodes with retained raw discriminant and evidence notes.
    Unresolved,
    /// One of the four `*Unseen*` opcodes absent from baseline captures.
    Unseen,
    /// One of the five `ReservedNoop*` slots ignored by the client receiver.
    ReservedNoop,
    /// Observer exit and spectator timeline control opcodes (`0x0474`..=`0x0477`).
    ObserverTimelineControl,
}

/// Static audit record documenting wire evidence for an audited [`Opcode`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct OpcodeAuditEntry {
    pub opcode: Opcode,
    pub category: OpcodeAuditCategory,
    /// Confirmed unpadded wire body length in bytes, when established by Android/Windows binary evidence.
    pub wire_body_bytes: Option<usize>,
    pub summary: &'static str,
}

impl Opcode {
    /// Semantic alias for [`Opcode::SpectatorExitMatchRequest`] (`0x0474`).
    pub const SPECTATOR_EXIT_MATCH: Self = Self::SpectatorExitMatchRequest;
    /// Semantic alias for [`Opcode::PauseTutorial`] (`0x0475`) when used for spectator timeline pause/resume.
    pub const SPECTATOR_PAUSE_RESUME: Self = Self::PauseTutorial;
    /// Semantic alias for [`Opcode::SetSimulationSpeed`] (`0x0476`) when used for spectator playback speed.
    pub const SPECTATOR_TIMELINE_SPEED: Self = Self::SetSimulationSpeed;
    /// Semantic alias for [`Opcode::SetPlayerAsSpectator`] (`0x0477`) when used for spectator timeline seek.
    pub const SPECTATOR_TIMELINE_SEEK: Self = Self::SetPlayerAsSpectator;

    /// Complete audit inventory covering all 6 `Unresolved*`, 4 `*Unseen*`, 5 `ReservedNoop*`,
    /// and 4 observer/timeline control opcodes (`0x0474`..=`0x0477`).
    pub const AUDITED_OPCODES: &'static [OpcodeAuditEntry] = &[
        OpcodeAuditEntry {
            opcode: Self::Unseen03F6,
            category: OpcodeAuditCategory::Unseen,
            wire_body_bytes: Some(8),
            summary: "C->S alternate movement request (2x BE f32); Android receiver ignores, outbound wrapper packs 8-byte MoveAlternate",
        },
        OpcodeAuditEntry {
            opcode: Self::Unseen03F7,
            category: OpcodeAuditCategory::Unseen,
            wire_body_bytes: Some(1),
            summary: "C->S unseen 1-byte movement-adjacent tag; Android outbound packs 1 opaque byte, ignored by receiver",
        },
        OpcodeAuditEntry {
            opcode: Self::ReservedNoop040C,
            category: OpcodeAuditCategory::ReservedNoop,
            wire_body_bytes: None,
            summary: "Reserved no-op slot immediately after DestroyEntity; ignored by receiver, no confirmed writer",
        },
        OpcodeAuditEntry {
            opcode: Self::RequestActivateAbilityUnseen,
            category: OpcodeAuditCategory::Unseen,
            wire_body_bytes: Some(17),
            summary: "C->S alternate/vector ability request (4x BE32 + u8 selector); active outbound packer mode 2",
        },
        OpcodeAuditEntry {
            opcode: Self::CreateZoneOfControlUnseen,
            category: OpcodeAuditCategory::Unseen,
            wire_body_bytes: Some(29),
            summary: "Bidirectional fixed 33-byte frame (29-byte body: 2x BE32 + 5x f32 + u8) for zone creation",
        },
        OpcodeAuditEntry {
            opcode: Self::ReservedNoop0426,
            category: OpcodeAuditCategory::ReservedNoop,
            wire_body_bytes: None,
            summary: "Reserved no-op slot after ModifyBasicAttackTarget; ignored by receiver, no confirmed writer",
        },
        OpcodeAuditEntry {
            opcode: Self::ReservedNoop042A,
            category: OpcodeAuditCategory::ReservedNoop,
            wire_body_bytes: None,
            summary: "Reserved no-op slot after ModifyAbilityCharges; ignored by receiver, no confirmed writer",
        },
        OpcodeAuditEntry {
            opcode: Self::ReservedNoop042D,
            category: OpcodeAuditCategory::ReservedNoop,
            wire_body_bytes: None,
            summary: "Reserved no-op slot after CampVisibility; ignored by receiver, no confirmed writer",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved0450,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(1),
            summary: "C->S 1-byte combat tag after HUDQuickMessage; Android outbound writes 1 opaque byte",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved0457,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(1),
            summary: "C->S 1-byte draft tag before DraftRefreshRequest; Android outbound writes 1 opaque byte",
        },
        OpcodeAuditEntry {
            opcode: Self::SpectatorExitMatchRequest,
            category: OpcodeAuditCategory::ObserverTimelineControl,
            wire_body_bytes: Some(1),
            summary: "C->S spectator exit match request (1-byte zero operand, 6 bytes Blowfish-padded)",
        },
        OpcodeAuditEntry {
            opcode: Self::PauseTutorial,
            category: OpcodeAuditCategory::ObserverTimelineControl,
            wire_body_bytes: Some(4),
            summary: "Bidirectional 4-byte BE u32 pause/resume control (0 = resume, 1 = pause/toggle); Practice & spectator timeline",
        },
        OpcodeAuditEntry {
            opcode: Self::SetSimulationSpeed,
            category: OpcodeAuditCategory::ObserverTimelineControl,
            wire_body_bytes: Some(4),
            summary: "4-byte BE f32 simulation/playback speed multiplier (spectator timeline range 0.25..=4.0)",
        },
        OpcodeAuditEntry {
            opcode: Self::SetPlayerAsSpectator,
            category: OpcodeAuditCategory::ObserverTimelineControl,
            wire_body_bytes: Some(5),
            summary: "5-byte BE32 target + u8 unit mode spectator state / timeline seek control (0=tick, 1=f32 sec bits, 2=ms)",
        },
        OpcodeAuditEntry {
            opcode: Self::ReservedNoop047A,
            category: OpcodeAuditCategory::ReservedNoop,
            wire_body_bytes: None,
            summary: "Reserved no-op slot after KickPlayer; ignored by receiver, no confirmed writer",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved047B,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(1),
            summary: "C->S 1-byte combat tag adjacent to spectator controls; both clients emit 1 opaque byte",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved047C,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(1),
            summary: "S->C 5-byte fixed frame (1-byte ControlByte body) read at offset 0",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved047F,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(4),
            summary: "S->C 8-byte fixed frame (4-byte BE32 body) following StateChange",
        },
        OpcodeAuditEntry {
            opcode: Self::Unresolved048E,
            category: OpcodeAuditCategory::Unresolved,
            wire_body_bytes: Some(8),
            summary: "C->S 8-byte combat tag immediately after PostMatchStats; Android outbound writes 8 opaque bytes",
        },
    ];

    /// Looks up the static audit entry for this opcode, if present.
    #[must_use]
    pub fn audit_entry(self) -> Option<&'static OpcodeAuditEntry> {
        Self::AUDITED_OPCODES
            .iter()
            .find(|entry| entry.opcode == self)
    }

    /// Returns the audit classification category for this opcode, if audited.
    #[must_use]
    pub fn audit_category(self) -> Option<OpcodeAuditCategory> {
        self.audit_entry().map(|entry| entry.category)
    }

    /// Returns `true` if this opcode is one of the six `Unresolved*` placeholders.
    #[must_use]
    pub fn is_unresolved(self) -> bool {
        self.audit_category() == Some(OpcodeAuditCategory::Unresolved)
    }

    /// Returns `true` if this opcode is one of the four `*Unseen*` opcodes.
    #[must_use]
    pub fn is_unseen(self) -> bool {
        self.audit_category() == Some(OpcodeAuditCategory::Unseen)
    }

    /// Returns `true` if this opcode is one of the five `ReservedNoop*` slots.
    #[must_use]
    pub fn is_reserved_noop(self) -> bool {
        self.audit_category() == Some(OpcodeAuditCategory::ReservedNoop)
    }

    /// Returns `true` if this opcode belongs to observer exit or spectator timeline controls (`0x0474`..=`0x0477`).
    #[must_use]
    pub fn is_observer_timeline_control(self) -> bool {
        self.audit_category() == Some(OpcodeAuditCategory::ObserverTimelineControl)
    }
}

impl fmt::Display for Opcode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Opcode {
    type Err = crate::UnknownOpcodeName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::from_name(name).ok_or(UnknownOpcodeName)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownOpcodeName;

impl fmt::Display for UnknownOpcodeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unknown CE opcode name")
    }
}

impl std::error::Error for UnknownOpcodeName {}

impl From<Opcode> for u16 {
    fn from(opcode: Opcode) -> Self {
        opcode.raw()
    }
}

impl Serialize for Opcode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(self.as_str())
        } else {
            serializer.serialize_u16(self.raw())
        }
    }
}

impl<'de> Deserialize<'de> for Opcode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Opcode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a registered CE opcode name or unsigned 16-bit opcode")
            }
            fn visit_str<E: de::Error>(self, name: &str) -> Result<Opcode, E> {
                Opcode::from_name(name)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Str(name), &self))
            }
            fn visit_u64<E: de::Error>(self, raw: u64) -> Result<Opcode, E> {
                u16::try_from(raw)
                    .ok()
                    .and_then(|n| Opcode::try_from(n).ok())
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Unsigned(raw), &self))
            }
        }
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(Visitor)
        } else {
            deserializer.deserialize_u16(Visitor)
        }
    }
}

opcodes! {
    ClockSync = 0x0000 => "ClockSync",
    TransportAck = 0x0001 => "TransportKeepAlive_or_Ack",
    ClientHello = 0x0005 => "ClientHello_Plaintext",
    ServerHelloAck = 0x0006 => "ServerHelloAck_Plaintext",
    RegisterPlayerUuid = 0x03e8 => "ActionRegisterPlayer_UUID",
    MatchSettings = 0x03e9 => "ActionMatchSettings",
    PlayerAfk = 0x03ea => "ActionPlayerAFK",
    PlayerDeserter = 0x03eb => "ActionPlayerDeserter",
    PlayerReconnected = 0x03ec => "ActionPlayerReconnected",
    PlayerLoadedScene = 0x03ed => "ActionPlayerLoadedScene",
    PlayerInfo = 0x03ee => "ActionPlayerInfo",
    StartMatch = 0x03ef => "ActionStartMatch",
    ShowMatchPrepSequence = 0x03f0 => "ActionShowMatchPrepSequence",
    EndMatch = 0x03f1 => "ActionEndMatch",
    EntitySpawn = 0x03f2 => "ActionEntitySpawn",
    HeroSpawn = 0x03f3 => "ActionHeroSpawn",
    RequestMoveJoystick = 0x03f4 => "ActionRequestMoveJoystick_Client",
    RequestMovePoint = 0x03f5 => "ActionRequestMovePoint_Client",
    /// Audited `*Unseen*`: C->S alternate movement request (8-byte BE `MoveAlternate` body); ignored by Android receiver.
    Unseen03F6 = 0x03f6 => "Action_Unseen_03F6",
    /// Audited `*Unseen*`: C->S 1-byte opaque outbound tag; ignored by Android receiver.
    Unseen03F7 = 0x03f7 => "Action_Unseen_03F7",
    MoveTo = 0x03f8 => "ActionMoveTo",
    MoveToServerAuthoritative = 0x03f9 => "ActionMoveToServerAuthoritative",
    MoveAndFace = 0x03fa => "ActionMoveAndFaceTarget",
    StopActor = 0x03fb => "ActionStopActor",
    ResetMovement = 0x03fc => "ActionResetMovement_Client",
    MoveToPredictive = 0x03fd => "ActionMoveToPredictive_Client",
    MoveToAuthoritative = 0x03fe => "ActionMoveToAuthoritative_Client",
    StopAuthoritative = 0x03ff => "ActionStopAuthoritative_Client",
    StopNavigating = 0x0400 => "ActionStopNavigating_Client",
    FaceDir = 0x0401 => "ActionFaceDir",
    AutoActorBounce = 0x0402 => "ActionAutoActorBounce",
    AutoMoveTo = 0x0403 => "ActionAutoMoveTo",
    AutoMoveToActorResponse = 0x0404 => "ActionAutoMoveToActorResponse",
    AutoMoveToLocation = 0x0405 => "ActionAutoMoveToLocation_Client",
    AutoOrbit = 0x0406 => "ActionAutoOrbit",
    CancelAutoOrbit = 0x0407 => "ActionCancelAutoOrbit",
    AttachToActor = 0x0408 => "ActionAttachToActor_Client",
    TeleportTo = 0x0409 => "ActionTeleportTo",
    Teleport = 0x040a => "ActionTeleport_Client",
    DestroyEntity = 0x040b => "ActionEntityDestroy",
    /// Audited `ReservedNoop*`: reserved no-op tag immediately after `DestroyEntity`; no confirmed writer.
    ReservedNoop040C = 0x040c => "Reserved_Noop_040C",
    FireProjectile = 0x040d => "ActionFireProjectile_Homing",
    FirePointProjectile = 0x040e => "ActionFireProjectile_Point",
    FireDirectedProjectile = 0x040f => "ActionFireProjectile_FullVector",
    DetonateProjectile = 0x0410 => "ActionDetonateProjectile",
    RequestTargetAbility = 0x0411 => "ActionRequestActivateAbility_Target",
    RequestPointAbility = 0x0412 => "ActionRequestActivateAbility_Point",
    /// Audited `*Unseen*`: C->S vector/alternate ability activation (`AbilityAlternate`: 4x BE32 + u8 selector).
    RequestActivateAbilityUnseen = 0x0413 => "ActionRequestActivateAbility_Unseen",
    RequestCancelAbility = 0x0414 => "ActionRequestCancelAbility_Client",
    PlayTargetAbility = 0x0415 => "ActionPlayAbility_Target",
    PlayPointAbility = 0x0416 => "ActionPlayAbility_Point",
    PlayAbility = 0x0417 => "ActionPlayAbility",
    PlayVoiceOver = 0x0418 => "ActionPlayVoiceOver",
    PlayPfxAtLocation = 0x0419 => "ActionPlayEffect_ByHash",
    OverrideAbility = 0x041a => "ActionOverrideAbility",
    ClearAbilityOverride = 0x041b => "ActionClearAbilityOverride",
    ModifyActorAttribute = 0x041c => "ActionModifyActorAttribute",
    ModifyActorResource = 0x041d => "ActionModifyActorResource",
    HealthImpact = 0x041e => "ActionImpactHealth",
    ModifyGameModeVar = 0x041f => "ActionModifyGameModeVar",
    /// Audited `*Unseen*`: bidirectional 29-byte body (33-byte frame) zone creation action (`2x BE32 + 5x f32 + u8`).
    CreateZoneOfControlUnseen = 0x0420 => "Action_Unseen_0420",
    CreateZoneOfControl = 0x0421 => "ActionCreateZoneOfControl",
    CreateRectZoneOfControl = 0x0422 => "ActionCreateZoneOfControl_Rect",
    DestroyZoneOfControl = 0x0423 => "ActionDestroyZoneOfControl",
    RequestModifyBasicAttackTarget = 0x0424 => "ActionRequestModifyBasicAttackTarget",
    ModifyBasicAttackTarget = 0x0425 => "ActionModifyBasicAttackTarget",
    /// Audited `ReservedNoop*`: reserved no-op slot after `ModifyBasicAttackTarget`; ignored by receiver.
    ReservedNoop0426 = 0x0426 => "Reserved_Noop_0426",
    PauseCooldown = 0x0427 => "ActionPauseCooldown",
    ModifyCooldown = 0x0428 => "ActionModifyCooldown",
    ModifyAbilityCharges = 0x0429 => "ActionModifyAbilityCharges",
    /// Audited `ReservedNoop*`: reserved no-op slot after `ModifyAbilityCharges`; ignored by receiver.
    ReservedNoop042A = 0x042a => "Reserved_Noop_042A",
    ModifyVisibility = 0x042b => "ActionModifyVisibility",
    CampVisibility = 0x042c => "ActionCampVisibility",
    /// Audited `ReservedNoop*`: reserved no-op slot after `CampVisibility`; ignored by receiver.
    ReservedNoop042D = 0x042d => "Reserved_Noop_042D",
    MoveToCorrection = 0x042e => "ActionMoveToCorrection",
    ActorUndead = 0x042f => "ActionActorUndead",
    ActorDeath = 0x0430 => "ActionActorDie",
    ActorDead = 0x0431 => "ActionActorDead",
    ActorRespawn = 0x0432 => "ActionActorRespawn",
    ActorRespawnTimer = 0x0433 => "ActionStartRespawnTimer",
    LevelUp = 0x0434 => "ActionLevelUp",
    MakeAnnouncement = 0x0435 => "ActionAnnouncement",
    RequestUpgradeAbility = 0x0436 => "ActionRequestUpgradeAbility_Client",
    QuickBuyItem = 0x0437 => "ActionQuickBuyItem",
    ReorderItem = 0x0438 => "ActionReorderItem",
    BuyItem = 0x0439 => "ActionBuyItem",
    GrantAbility = 0x043a => "ActionGrantAbility",
    DowngradeAbility = 0x043b => "ActionDowngradeAbility",
    CancelAbility = 0x043c => "ActionCancelAbility",
    ItemGrant = 0x043d => "ActionGrantItem",
    ApplyBuffCompact = 0x043e => "ActionApplyBuff_Compact",
    ApplyBuffExtended = 0x043f => "ActionApplyBuff_Extended",
    ShowFlyoutText = 0x0440 => "ActionShowFlyoutText",
    ModifyBuffDuration = 0x0441 => "ActionModifyBuffDuration",
    ModifyBuffMaxStacks = 0x0442 => "ActionModifyBuffMaxStacks",
    ModifyBuffStack = 0x0443 => "ActionModifyBuffStack",
    ModifyItemStack = 0x0444 => "ActionModifyItemStack",
    CancelBuff = 0x0445 => "ActionCancelBuff",
    TimeoutBuff = 0x0446 => "ActionTimeoutBuff",
    DecrementBuffStack = 0x0447 => "ActionDecrementBuffStack",
    RequestActivateItemSelf = 0x0448 => "ActionRequestActivateItem_Self",
    RequestActivateItemTarget = 0x0449 => "ActionRequestActivateItem_Target",
    RequestActivateItemPoint = 0x044a => "ActionRequestActivateItem_Point",
    ConsumeItem = 0x044b => "ActionConsumeItem",
    ItemActivated = 0x044c => "ActionItemActivated",
    SellItem = 0x044d => "ActionSellItem",
    Ping = 0x044e => "ActionPing",
    HUDQuickMessage = 0x044f => "ActionHUDQuickMessage",
    /// Audited `Unresolved*`: C->S 1-byte opaque combat tag after `HUDQuickMessage`; ignored by Android receiver.
    Unresolved0450 = 0x0450 => "Action_Unseen_0450",
    SyncWorldClock = 0x0451 => "ActionSyncWorldClock",
    CrystalShattered = 0x0452 => "ActionCrystalShattered",
    DraftCatalogEntry = 0x0453 => "ActionDraftCatalogEntry",
    DraftModeAnnouncement = 0x0454 => "ActionDraftModeAnnouncement",
    DraftReadyAccept = 0x0455 => "ActionDraftReadyAccept",
    DraftRerollHero = 0x0456 => "ActionDraftRerollHero",
    /// Audited `Unresolved*`: C->S 1-byte opaque draft tag before `DraftRefreshRequest`; ignored by Android receiver.
    Unresolved0457 = 0x0457 => "Action_Unseen_0457",
    DraftRefreshRequest = 0x0458 => "ActionDraftRefreshRequest",
    DraftRosterFull = 0x0459 => "ActionDraftRosterFull",
    DraftRosterAral = 0x045a => "ActionDraftRosterARAL",
    DraftRosterRanked = 0x045b => "ActionDraftRosterRanked",
    SceneReadinessRows = 0x045c => "ActionSceneReadinessRows",
    DraftSelectTeamOrSlot = 0x045d => "ActionDraftSelectTeamOrSlot",
    DraftSelectHero = 0x045e => "ActionDraftSelectHero",
    DraftSelectSkin = 0x045f => "ActionDraftSelectSkin",
    DraftSelectRole = 0x0460 => "ActionDraftSelectRole",
    DraftSelectPosition = 0x0461 => "ActionDraftSelectPosition",
    DraftSelectBuildPath = 0x0462 => "ActionDraftSelectBuildPath",
    DraftLockHero = 0x0463 => "ActionDraftLockHero",
    DraftSelectBan = 0x0464 => "ActionDraftSelectBan",
    DraftConfirmBan = 0x0465 => "ActionDraftConfirmBan",
    DraftSkipBan = 0x0466 => "ActionDraftSkipBan",
    DraftSwapRequest = 0x0467 => "ActionDraftSwapRequest",
    DraftSwapResponse = 0x0468 => "ActionDraftSwapResponse",
    DraftSwapCancel = 0x0469 => "ActionDraftSwapCancel",
    DraftSwapDecline = 0x046a => "ActionDraftSwapDecline",
    DraftReadyControl = 0x046b => "ActionDraftReadyControl",
    DraftTransitionToLoading = 0x046c => "ActionDraftTransitionToLoading",
    SceneReadyConfirm = 0x046d => "ActionSceneReadyConfirm",
    RequestSceneSnapshot = 0x046e => "ActionRequestSceneSnapshot",
    SceneSettings = 0x046f => "ActionSceneSettings",
    SceneLoadedDismiss = 0x0470 => "ActionSceneLoadedDismiss",
    ConfirmSceneOwner = 0x0471 => "ActionConfirmSceneOwner",
    SetSurrenderStateRequest = 0x0472 => "ActionRequestSurrenderVote",
    TeamSurrenderStateChanged = 0x0473 => "ActionTeamSurrenderStateChanged",
    /// Observer control (`0x0474`): C->S spectator exit match request (1-byte zero operand, 6 bytes padded).
    SpectatorExitMatchRequest = 0x0474 => "ActionSpectatorExitMatchRequest",
    /// Observer/tutorial timeline control (`0x0475`): 4-byte BE `u32` pause/resume command (`0` = resume, `1` = pause/toggle).
    PauseTutorial = 0x0475 => "ActionPauseTutorial",
    /// Observer timeline control (`0x0476`): 4-byte BE `f32` simulation/playback speed multiplier (`0.25x..=4.0x`).
    SetSimulationSpeed = 0x0476 => "ActionSetSimulationSpeed",
    /// Observer timeline control (`0x0477`): 5-byte (`u32` target + `u8` mode) spectator seek/state packet (6 bytes padded).
    SetPlayerAsSpectator = 0x0477 => "ActionSetPlayerAsSpectator",
    SetMinimapSpawnPhase = 0x0478 => "ActionSetMinimapSpawnPhase",
    KickPlayer = 0x0479 => "ActionKickPlayer_ForceDisconnect",
    /// Audited `ReservedNoop*`: reserved no-op slot after `KickPlayer`; ignored by receiver.
    ReservedNoop047A = 0x047a => "Reserved_Noop_047A",
    /// Audited `Unresolved*`: C->S 1-byte `OutboundOperands::Byte` combat tag adjacent to spectator controls.
    Unresolved047B = 0x047b => "Action_Unseen_047B",
    /// Audited `Unresolved*`: S->C 5-byte fixed frame (1-byte `Fields::ControlByte` body) read at offset 0.
    Unresolved047C = 0x047c => "Action_Unseen_047C",
    TutorialStateChangedResponse = 0x047d => "ActionTutorialStateChangedResponse",
    StateChange = 0x047e => "ActionStateChange_Client",
    /// Audited `Unresolved*`: S->C 8-byte fixed frame (4-byte BE32 body) following `StateChange`.
    Unresolved047F = 0x047f => "Action_Unseen_047F",
    AralRerollState = 0x0480 => "ActionAralRerollState",
    EquipTalent = 0x0481 => "ActionEquipTalent",
    UnequipTalent = 0x0482 => "ActionUnequipTalent",
    InvalidateTalent = 0x0483 => "ActionInvalidateTalent",
    RequestEquipTalent = 0x0484 => "ActionRequestEquipTalent",
    RequestRecommendedBuildPath = 0x0485 => "ActionRequestRecommendedBuildPath",
    RequestLevelLogicEvent = 0x0486 => "ActionRequestLevelLogicEvent_Client",
    SetBuildPath = 0x0487 => "ActionSetBuildPath",
    SetRecommendedBuildPath = 0x0488 => "ActionSetRecommendedBuildPath",
    SyncAbilityBehavior = 0x0489 => "ActionSyncAbilityBehavior",
    InitCooldown = 0x048a => "ActionInitCooldown",
    ModifyBuffVar = 0x048b => "ActionModifyBuffVar",
    SendAggroState = 0x048c => "ActionSendAggroState_Client",
    PostMatchStats = 0x048d => "ActionPostMatchStats",
    /// Audited `Unresolved*`: C->S 8-byte opaque combat tag immediately after `PostMatchStats`.
    Unresolved048E = 0x048e => "Action_Unseen_048E",
    RejectBuyItem = 0x048f => "ActionRejectBuyItem_Client",
    BroadcastSwapTarget = 0x0490 => "ActionBroadcastSwapTarget",
}

#[cfg(test)]
mod tests {
    use super::{Opcode, OpcodeAuditCategory, WireOpcode};
    use crate::{Message, READ_SIZES};
    use std::collections::BTreeSet;

    const _: () =
        assert!(Opcode::DraftCatalogEntry.raw() == halcyon_types::DRAFT_CATALOG_ENTRY_TAG);

    #[test]
    fn every_reader_has_one_named_opcode_and_unknown_values_round_trip() {
        assert!(
            Opcode::ALL
                .windows(2)
                .all(|pair| pair[0].raw() < pair[1].raw())
        );
        for &(wire, _) in READ_SIZES {
            let opcode = Opcode::try_from(wire).expect("known Android receiver");
            assert_eq!(Message::known(opcode, []).opcode, wire);
        }
        for &opcode in Opcode::ALL {
            assert_eq!(Opcode::try_from(opcode.raw()), Ok(opcode));
        }
        let raw = [0xfa, 0xce, 0xab, 0xcd];
        let message = Message::from_plain(&raw).unwrap();
        assert_eq!(message.known_opcode(), None);
        assert_eq!(message.opcode, u16::from_be_bytes([0xfa, 0xce]));
        assert_eq!(message.body, [0xab, 0xcd]);
        assert_eq!(
            WireOpcode::from_raw(message.opcode),
            WireOpcode::Unknown(0xface)
        );
    }

    #[test]
    fn opcode_audit_inventory_and_lossless_wire_opcode_roundtrip() {
        let mut seen = BTreeSet::new();
        let mut unresolved = 0usize;
        let mut unseen = 0usize;
        let mut reserved = 0usize;
        let mut observer = 0usize;
        for entry in Opcode::AUDITED_OPCODES {
            assert!(
                seen.insert(entry.opcode.raw()),
                "duplicate audit entry {:?}",
                entry.opcode
            );
            assert!(!entry.summary.is_empty());
            assert_eq!(Opcode::audit_entry(entry.opcode), Some(entry));
            match entry.category {
                OpcodeAuditCategory::Unresolved => {
                    unresolved += 1;
                    assert!(entry.opcode.is_unresolved());
                }
                OpcodeAuditCategory::Unseen => {
                    unseen += 1;
                    assert!(entry.opcode.is_unseen());
                }
                OpcodeAuditCategory::ReservedNoop => {
                    reserved += 1;
                    assert!(entry.opcode.is_reserved_noop());
                    assert_eq!(entry.wire_body_bytes, None);
                }
                OpcodeAuditCategory::ObserverTimelineControl => {
                    observer += 1;
                    assert!(entry.opcode.is_observer_timeline_control());
                }
            }
        }
        assert_eq!(unresolved, 6);
        assert_eq!(unseen, 4);
        assert_eq!(reserved, 5);
        assert_eq!(observer, 4);
        assert_eq!(
            Opcode::SPECTATOR_EXIT_MATCH,
            Opcode::SpectatorExitMatchRequest
        );
        assert_eq!(Opcode::SPECTATOR_PAUSE_RESUME, Opcode::PauseTutorial);
        assert_eq!(Opcode::SPECTATOR_TIMELINE_SPEED, Opcode::SetSimulationSpeed);
        assert_eq!(
            Opcode::SPECTATOR_TIMELINE_SEEK,
            Opcode::SetPlayerAsSpectator
        );

        for wire in [
            WireOpcode::Known(Opcode::PauseTutorial),
            WireOpcode::Known(Opcode::SetSimulationSpeed),
            WireOpcode::Known(Opcode::SetPlayerAsSpectator),
            WireOpcode::Known(Opcode::Unresolved047C),
            WireOpcode::Unknown(0xfeed),
            WireOpcode::Unknown(u16::MAX),
        ] {
            let json = serde_json::to_string(&wire).unwrap();
            assert_eq!(serde_json::from_str::<WireOpcode>(&json).unwrap(), wire);
            let mut cbor = Vec::new();
            ciborium::into_writer(&wire, &mut cbor).unwrap();
            assert_eq!(
                ciborium::from_reader::<WireOpcode, _>(&cbor[..]).unwrap(),
                wire
            );
        }
    }
}
