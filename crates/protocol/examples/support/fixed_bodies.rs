//! Check decoded packet types against the original native or aligned bytes.
//! Replaying Message.body alone verifies framing but never exercises the body writer.
use halcyon_protocol::{self as wire, Fields, LiveFields, Message, Opcode};
use std::io;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid typed packet body")
}

fn compare(original: &Message, encoded: Message, native: usize) -> io::Result<Option<usize>> {
    if original.opcode != encoded.opcode {
        return Err(io::Error::other("typed packet opcode changed"));
    }
    if original.body.len() != encoded.body.len() || native > encoded.body.len() {
        return Err(io::Error::other("typed packet length changed"));
    }
    if original.body != encoded.body {
        return Err(io::Error::other("typed packet bytes changed"));
    }
    Ok(Some(native))
}

/// A native-only writer must reproduce its entire prefix before any transport
/// bytes can be appended. A short write must never be hidden by a copied tail.
fn with_tail(original: &Message, mut encoded: Message, native: usize) -> io::Result<Option<usize>> {
    if encoded.body.len() != native {
        return Err(io::Error::other("typed packet prefix length changed"));
    }
    encoded
        .body
        .extend_from_slice(original.body.get(native..).ok_or_else(invalid)?);
    compare(original, encoded, native)
}

fn prefix(body: &[u8], native: usize) -> io::Result<&[u8]> {
    let aligned = (native + 2).next_multiple_of(8) - 2;
    if body.len() != native && body.len() != aligned {
        return Err(invalid());
    }
    Ok(&body[..native])
}

/// Returns the number of body bytes rebuilt by a codec, excluding copied
/// padding or extension data. None denotes a message without a supported codec.
pub(super) fn round_trip(message: &Message) -> io::Result<Option<usize>> {
    let Some(opcode) = message.known_opcode() else {
        return Ok(None);
    };
    let body = &message.body;
    macro_rules! fixed_packets {
        ($($ty:ident),+ $(,)?) => {
            match opcode {
                $(wire::$ty::OPCODE => {
                    let (value, tail) = wire::$ty::read_with_padding(body)?;
                    compare(message, value.encode_with_padding(tail)?, wire::$ty::BODY_LEN)
                })+
                _ => special(message, opcode),
            }
        };
    }
    fixed_packets!(
        ClockSyncBody,
        StartMatchBody,
        EndMatchBody,
        MovePointRequestBody,
        MoveToBody,
        ServerMoveBody,
        MoveAndFaceBody,
        StopActorBody,
        FaceDirBody,
        ActorBounceBody,
        ForcedMove,
        TeleportToBody,
        DestroyEntityBody,
        RequestTargetAbilityBody,
        RequestPointAbilityBody,
        RequestCancelAbilityBody,
        PlayTargetAbilityBody,
        PlayPointAbilityBody,
        OverrideAbilityBody,
        ClearAbilityOverrideBody,
        AttributeChange,
        ResourceChange,
        ModifyGameModeVarBody,
        RequestModifyBasicAttackTargetBody,
        ModifyBasicAttackTargetBody,
        ModifyCooldownBody,
        ModifyAbilityChargesBody,
        ActorUndeadBody,
        ActorDeadBody,
        ActorRespawnBody,
        RespawnTimerBody,
        LevelUpBody,
        AnnouncementBody,
        RequestUpgradeAbilityBody,
        BuyItemBody,
        GrantAbilityBody,
        CancelAbilityBody,
        ItemGrantBody,
        DecrementBuffStackBody,
        ConsumeItemBody,
        MapPing,
        WorldClockBody,
        CrystalShatteredBody,
        SurrenderRequestBody,
        PauseTutorialBody,
        SetSimulationSpeedBody,
        SetPlayerAsSpectatorBody,
        SetMinimapSpawnPhaseBody,
        KickPlayerBody,
        EquippedTalent,
        RequestRecommendedBuildPathBody,
        SetRecommendedBuildPathBody,
        InitCooldownBody,
        SendAggroStateBody,
        StatisticsWireBody,
        RejectBuyItemBody,
    )
}

fn special(message: &Message, opcode: Opcode) -> io::Result<Option<usize>> {
    let body = &message.body;
    macro_rules! write_prefix {
        ($ty:ident) => {{
            let width = wire::$ty::BODY_LEN;
            let value = wire::$ty::read_body(prefix(body, width)?)?;
            let mut encoded = Message::known(opcode, [0; wire::$ty::BODY_LEN]);
            if value.write_body(&mut encoded.body)? != width {
                return Err(invalid());
            }
            with_tail(message, encoded, width)
        }};
    }
    macro_rules! native {
        ($ty:ident) => {{
            let width = wire::$ty::BODY_LEN;
            let value = wire::$ty::read_body(prefix(body, width)?)?;
            with_tail(message, value.encode(), width)
        }};
    }
    match opcode {
        Opcode::ModifyVisibility => write_prefix!(VisibilityBody),
        Opcode::CampVisibility => write_prefix!(CampVisibilityBody),
        Opcode::RequestMoveJoystick => write_prefix!(MoveCmd),
        Opcode::MoveToCorrection => write_prefix!(PositionBody),
        Opcode::ActorDeath => write_prefix!(DeathBody),
        Opcode::HealthImpact => write_prefix!(ImpactBody),
        Opcode::RegisterPlayerUuid => native!(RegisterPlayerUuidBody),
        Opcode::PlayerLoadedScene => native!(PlayerLoadedSceneBody),
        Opcode::ConfirmSceneOwner => native!(ConfirmSceneOwnerBody),
        Opcode::SceneSettings => native!(SceneSettingsBody),
        Opcode::MatchSettings => native!(MatchSettingsBody),
        Opcode::DraftCatalogEntry => native!(DraftCatalogEntryBody),
        Opcode::DraftModeAnnouncement => native!(DraftModeAnnouncementBody),
        Opcode::SceneReadinessRows => native!(SceneReadinessRowsBody),
        Opcode::PlayerInfo => {
            let value = wire::PlayerInfoBody::read_body(body)?;
            compare(message, value.encode(), wire::PlayerInfoBody::COMPACT_LEN)
        }
        Opcode::EntitySpawn => {
            let (value, _) = wire::EntitySpawnBody::read_padded(body)?;
            with_tail(message, value.encode(), wire::EntitySpawnBody::BODY_LEN)
        }
        Opcode::HeroSpawn => {
            let value = wire::HeroSpawnBody::read_unpadded_or_padded(body)?;
            let mut encoded = value.encode();
            encoded.body.truncate(body.len());
            compare(message, encoded, wire::HeroSpawnBody::UNPADDED_LEN)
        }
        Opcode::AralRerollState => {
            let value = wire::AralRerollStateBody::read_body(body)?;
            let mut encoded = value.encode();
            encoded.body.truncate(body.len());
            compare(message, encoded, wire::AralRerollStateBody::NATIVE_LEN)
        }
        Opcode::DraftRosterAral | Opcode::DraftRosterFull => {
            let value = wire::DraftRosterBody::read_body(body)?;
            let mut encoded = Message::known(opcode, vec![0; body.len()]);
            if value.write_body(&mut encoded.body)? != body.len() {
                return Err(invalid());
            }
            compare(message, encoded, wire::DraftRosterBody::BODY_LEN)
        }
        Opcode::RequestEquipTalent => {
            // The request wire struct is private. Its public writer emits
            // the selector plus three reserved zero bytes.
            const TALENT_REQUEST_LEN: usize = 4;
            let raw = prefix(body, TALENT_REQUEST_LEN)?;
            let Some(selection) = wire::TalentSelection::from_wire(raw[0]) else {
                return Ok(None);
            };
            if raw[1..] != [0; 3] {
                return Ok(None);
            }
            with_tail(message, selection.request(), TALENT_REQUEST_LEN)
        }
        Opcode::DraftRefreshRequest
        | Opcode::DraftRerollHero
        | Opcode::DraftTransitionToLoading
        | Opcode::SceneReadyConfirm
        | Opcode::RequestSceneSnapshot
        | Opcode::SceneLoadedDismiss => {
            let Fields::ControlByte { value, .. } = message.fields()? else {
                return Ok(None);
            };
            // The reader names the leading byte only. Do not treat the
            // remaining five bytes as a known constant or another operand.
            let encoded = Message::known(opcode, value.to_be_bytes());
            with_tail(message, encoded, size_of::<u8>())
        }
        _ => match message.draft_action() {
            Some(action) => draft(message, action),
            None => combat(message, opcode),
        },
    }
}

fn draft(message: &Message, action: wire::DraftAction) -> io::Result<Option<usize>> {
    use wire::DraftAction::*;
    let width = match action {
        SelectRole { .. }
        | SelectPosition { .. }
        | SelectBuildPath { .. }
        | LockHero { .. }
        | ConfirmBan { .. }
        | ReadyControl { .. } => size_of::<u8>(),
        SwapRequest { .. } | SwapResponse { .. } | SwapCancel { .. } | SwapDecline { .. } => {
            size_of::<[u8; 2]>()
        }
        // The decoder keeps only the low slot byte of this word.
        SelectSlotOrTeam { .. } if message.body[..3] != [0; 3] => return Ok(None),
        SelectSlotOrTeam { .. } | SelectBan { .. } | SkipBan { .. } => size_of::<u32>(),
        SelectHeroWithSkin { .. } => {
            return compare(message, action.encode(), size_of::<[u32; 2]>());
        }
        SelectSkin { .. } if message.body.len() == size_of::<u32>() => size_of::<u32>(),
        SelectHero { .. } | SelectSkin { .. } => size_of::<u32>() + size_of::<u16>(),
    };
    // The public draft writer emits an aligned message even for native input.
    let mut encoded = action.encode();
    encoded.body.truncate(width);
    with_tail(message, encoded, width)
}

fn combat(message: &Message, opcode: Opcode) -> io::Result<Option<usize>> {
    let (encoded, tail) = match opcode {
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
            let Fields::BuffApplication(buff) = message.fields()? else {
                return Err(invalid());
            };
            (buff.to_message()?, buff.suffix.len())
        }
        Opcode::ModifyBuffDuration | Opcode::CancelBuff | Opcode::TimeoutBuff => {
            let action = message.buff_mutation().ok_or_else(invalid)?;
            (action.to_message()?, action.padding.len())
        }
        Opcode::ModifyBuffStack => {
            let stack = message.buff_stack().ok_or_else(invalid)?;
            (stack.to_message()?, stack.suffix.len())
        }
        Opcode::SellItem
        | Opcode::ReorderItem
        | Opcode::RequestActivateItemSelf
        | Opcode::RequestActivateItemTarget
        | Opcode::RequestActivateItemPoint
        | Opcode::ItemActivated => {
            let Fields::Live(LiveFields::Item(action)) = message.fields()? else {
                return Err(invalid());
            };
            let tail = match &action {
                wire::ItemAction::Reorder { .. } => 0,
                wire::ItemAction::Sell { suffix, .. }
                | wire::ItemAction::Activate { suffix, .. }
                | wire::ItemAction::TargetRequest { suffix, .. }
                | wire::ItemAction::VectorRequest { suffix, .. }
                | wire::ItemAction::Activation { suffix, .. } => suffix.len(),
            };
            (action.to_message()?, tail)
        }
        Opcode::FireProjectile
        | Opcode::FirePointProjectile
        | Opcode::FireDirectedProjectile
        | Opcode::DetonateProjectile => {
            let value =
                wire::ProjectileAction::read_body(opcode, &message.body).ok_or_else(invalid)?;
            let tail = match &value {
                wire::ProjectileAction::FireTracked(v) => v.padding.len(),
                wire::ProjectileAction::FirePoint(v) => v.padding.len(),
                wire::ProjectileAction::FireDirected(v) => v.padding.len(),
                wire::ProjectileAction::Detonate { padding, .. } => padding.len(),
            };
            (value.message().ok_or_else(invalid)?, tail)
        }
        Opcode::CreateZoneOfControl
        | Opcode::CreateRectZoneOfControl
        | Opcode::DestroyZoneOfControl => {
            let zone = message.zone_action().ok_or_else(invalid)?;
            let tail = match &zone {
                wire::ZoneAction::Create { suffix, .. }
                | wire::ZoneAction::Rectangle { suffix, .. }
                | wire::ZoneAction::Destroy { suffix, .. } => suffix.len(),
            };
            (zone.to_message()?, tail)
        }
        Opcode::AutoOrbit | Opcode::CancelAutoOrbit => {
            let orbit = message.orbit_action().ok_or_else(invalid)?;
            let tail = match &orbit {
                wire::OrbitAction::Start { padding, .. }
                | wire::OrbitAction::Cancel { padding, .. } => {
                    padding.map_or(0, |bytes| bytes.len())
                }
            };
            (orbit.to_message(), tail)
        }
        Opcode::PlayPfxAtLocation => {
            let pfx = message.play_pfx_at_location().ok_or_else(invalid)?;
            (pfx.to_message(), pfx.padding.map_or(0, |pad| pad.len()))
        }
        Opcode::ShowFlyoutText => {
            let flyout = message.flyout().ok_or_else(invalid)?;
            (
                flyout.to_message(),
                flyout.padding.map_or(0, |pad| pad.len()),
            )
        }
        Opcode::HUDQuickMessage => {
            let Fields::Live(LiveFields::HudQuickMessage(hud)) = message.fields()? else {
                return Err(invalid());
            };
            (hud.message(), hud.padding.map_or(0, |pad| pad.len()))
        }
        Opcode::PlayerAfk | Opcode::PlayerDeserter | Opcode::PlayerReconnected => {
            const ACTOR_LEN: usize = 4;
            let flags = message.actor_flags().ok_or_else(invalid)?;
            return compare(message, flags.to_message(), ACTOR_LEN);
        }
        _ => return Ok(None),
    };
    let native = message.body.len().checked_sub(tail).ok_or_else(invalid)?;
    compare(message, encoded, native)
}

#[allow(dead_code)] // Also shared by examples that use round_trip's coverage directly.
pub(super) fn verify(message: &Message) -> io::Result<()> {
    round_trip(message).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_variants(opcode: Opcode, width: usize) {
        let mut body = vec![0; width];
        for len in [width, (width + 2).next_multiple_of(8) - 2] {
            body.resize(len, 0xe7);
            assert_eq!(
                round_trip(&Message::known(opcode, body.as_slice()))
                    .unwrap_or_else(|error| { panic!("{opcode:?} body length {len}: {error}") }),
                Some(width),
                "{opcode:?} body length {len}",
            );
        }
    }

    #[test]
    fn native_and_aligned_packet_bodies_count_only_the_native_width() {
        use Opcode::*;
        for (opcode, width) in [
            (ClockSync, 4),
            (StartMatch, 0),
            (EndMatch, 5),
            (RequestMovePoint, 8),
            (MoveTo, 9),
            (MoveToServerAuthoritative, 14),
            (MoveAndFace, 20),
            (StopActor, 17),
            (FaceDir, 16),
            (AutoActorBounce, 16),
            (AutoMoveTo, 21),
            (TeleportTo, 17),
            (DestroyEntity, 4),
            (RequestTargetAbility, 5),
            (RequestPointAbility, 13),
            (RequestCancelAbility, 2),
            (PlayTargetAbility, 9),
            (PlayPointAbility, 17),
            (OverrideAbility, 13),
            (ClearAbilityOverride, 8),
            (ModifyActorAttribute, 15),
            (ModifyActorResource, 12),
            (ModifyGameModeVar, 8),
            (RequestModifyBasicAttackTarget, 5),
            (ModifyBasicAttackTarget, 4),
            (ModifyCooldown, 13),
            (ModifyAbilityCharges, 13),
            (ActorUndead, 4),
            (ActorDead, 4),
            (ActorRespawn, 16),
            (ActorRespawnTimer, 8),
            (LevelUp, 8),
            (MakeAnnouncement, 24),
            (RequestUpgradeAbility, 1),
            (BuyItem, 8),
            (GrantAbility, 8),
            (CancelAbility, 10),
            (ItemGrant, 12),
            (DecrementBuffStack, 12),
            (ConsumeItem, 10),
            (Ping, 22),
            (SyncWorldClock, 4),
            (CrystalShattered, 0),
            (SetSurrenderStateRequest, 1),
            (PauseTutorial, 4),
            (SetSimulationSpeed, 4),
            (SetPlayerAsSpectator, 5),
            (SetMinimapSpawnPhase, 9),
            (KickPlayer, 66),
            (EquipTalent, 6),
            (RequestEquipTalent, 4),
            (RequestRecommendedBuildPath, 1),
            (SetRecommendedBuildPath, 5),
            (InitCooldown, 22),
            (SendAggroState, 8),
            (PostMatchStats, 1612),
            (RejectBuyItem, 0),
        ] {
            check_variants(opcode, width);
        }
    }

    #[test]
    fn original_spawn_widths_and_borrowed_suffixes_round_trip() {
        use Opcode::*;
        for (opcode, width) in [
            (HeroSpawn, 746),
            (EntitySpawn, 122),
            (PlayerInfo, 216),
            (SceneSettings, 69),
            (MatchSettings, 101),
            (SceneReadinessRows, 96),
            (AralRerollState, 82),
            (DraftCatalogEntry, 32),
            (DraftRosterAral, 2584),
            (DraftRosterFull, 2584),
            (ApplyBuffCompact, 16),
            (ApplyBuffExtended, 34),
            (ModifyBuffStack, 12),
            (ModifyBuffDuration, 12),
            (TimeoutBuff, 8),
            (CancelBuff, 8),
            (MoveToCorrection, 12),
            (HealthImpact, 16),
            (ModifyVisibility, 8),
            (AutoOrbit, 32),
            (CancelAutoOrbit, 16),
            (CreateZoneOfControl, 25),
            (CreateRectZoneOfControl, 24),
            (DestroyZoneOfControl, 4),
            (FireProjectile, 17),
            (FirePointProjectile, 28),
            (FireDirectedProjectile, 44),
            (DetonateProjectile, 17),
            (ItemActivated, 21),
            (ReorderItem, 6),
            (RequestActivateItemTarget, 8),
            (RequestActivateItemSelf, 4),
            (RequestActivateItemPoint, 16),
            (SellItem, 8),
            (PlayerAfk, 4),
            (ShowFlyoutText, 10),
            (PlayPfxAtLocation, 24),
            (HUDQuickMessage, 17),
            (DraftRefreshRequest, 1),
            (DraftRerollHero, 1),
            (DraftTransitionToLoading, 1),
            (SceneReadyConfirm, 1),
            (RequestSceneSnapshot, 1),
            (SceneLoadedDismiss, 1),
            (DraftSelectBuildPath, 1),
            (DraftReadyControl, 1),
            (DraftSelectHero, 8),
            (DraftSelectHero, 6),
            (DraftSelectSkin, 6),
        ] {
            check_variants(opcode, width);
        }
    }

    #[test]
    fn preserves_float_bits_actor_width_flags_and_nonzero_tails() {
        // Pre-migration medium Solo archive. The four original games lack 0401.
        let facing = [
            0, 0, 0x14, 0x11, 0x3e, 0xc3, 8, 0x2d, 0, 0, 0, 0, 0x3f, 0x6c, 0xb3, 0x10, 0, 0, 0, 0,
            0, 0,
        ];
        let (face, tail) = wire::FaceDirBody::read_with_padding(&facing).unwrap();
        assert_eq!(face.actor, 0x1411);
        assert_eq!(
            face.direction.map(f32::to_bits),
            [0x3ec3_082d, 0, 0x3f6c_b310]
        );
        assert_eq!(tail, &[0; 6]);
        assert_eq!(face.encode().body, facing[..16]);
        assert_eq!(
            round_trip(&Message::known(Opcode::FaceDir, facing)).unwrap(),
            Some(16)
        );
        // 042E high actor word, signaling NaN, negative zero, alignment.
        let pos = [
            0x12, 0x34, 0x56, 0x78, 0x7f, 0x80, 0, 0x51, 0x80, 0, 0, 0, 0x45, 0xff,
        ];
        assert_eq!(
            round_trip(&Message::known(Opcode::MoveToCorrection, pos)).unwrap(),
            Some(12)
        );
        // ARAL self application with permanent duration and definition 1062.
        let buff = [
            0, 0, 5, 0xe1, 0, 0, 5, 0xe1, 0xbc, 0, 0, 0, 0x27, 0x22, 4, 0x26, 1, 2, 3, 4, 5, 6,
        ];
        assert_eq!(
            round_trip(&Message::known(Opcode::ApplyBuffCompact, buff)).unwrap(),
            Some(16)
        );
        let cancel = [0, 0, 5, 0xdc, 0, 0, 7, 0xd0, 0, 1, 0xde, 0xad, 0xbe, 0xef];
        assert_eq!(
            round_trip(&Message::known(Opcode::CancelAbility, cancel)).unwrap(),
            Some(10)
        );
    }

    #[test]
    fn rejects_short_reads_and_distinguishes_absent_codecs() {
        assert!(round_trip(&Message::known(Opcode::ModifyActorResource, [0; 8])).is_err());
        assert!(round_trip(&Message::known(Opcode::ApplyBuffCompact, [0; 15])).is_err());
        assert!(round_trip(&Message::known(Opcode::FireProjectile, [0; 16])).is_err());
        assert!(round_trip(&Message::known(Opcode::CancelAbility, [0; 11])).is_err());
        assert_eq!(round_trip(&Message::new(0xfffe, [0; 14])).unwrap(), None);
        let talent = Message::known(Opcode::RequestEquipTalent, [0, 1, 0, 0]);
        assert_eq!(round_trip(&talent).unwrap(), None);
    }

    #[test]
    fn a_changed_opcode_length_or_tail_is_a_failure() {
        let original = Message::known(Opcode::CancelAbility, [0; 14]);
        assert!(compare(&original, Message::known(Opcode::ItemGrant, [0; 14]), 10).is_err());
        assert!(
            compare(
                &original,
                Message::known(Opcode::CancelAbility, [0; 10]),
                10
            )
            .is_err()
        );
        let mut revised = original.clone();
        revised.body[13] = 1;
        assert!(compare(&original, revised, 10).is_err());
        assert!(with_tail(&original, Message::known(Opcode::CancelAbility, [0; 9]), 10).is_err());
    }
}
