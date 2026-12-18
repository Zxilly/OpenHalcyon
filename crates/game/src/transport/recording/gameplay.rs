//! Structural checks for native gameplay records that can appear in every map mode.
use halcyon_data::CombatChildTemplate;
use halcyon_protocol::{
    ActorBounceBody, BuffChange, CancelAbilityBody, EntitySpawnBody, EntityStatMask, Fields,
    ForcedMove, MAX_KINDRED_BUFF_DEF_ID, MAX_PROJECTILE_DEF_IDX, Message, ModifyAbilityChargesBody,
    ModifyCooldownBody, MoveAndFaceBody, MoveToBody, Opcode, ProjectileAction, ProjectileFire,
    ServerMoveBody, SetMinimapSpawnPhaseBody, StaticActionLayout, StopActorBody, TeleportToBody,
    ZoneAction,
};

fn zero(padding: &[u8]) -> bool {
    padding.iter().all(|&b| b == 0)
}

fn projectile<const N: usize, const S: usize>(body: ProjectileFire<'_, N, S>) -> bool {
    body.operand <= MAX_PROJECTILE_DEF_IDX
        && body.values.into_iter().all(f32::is_finite)
        && zero(body.padding)
}

/// Hero effects use their own template table and the slot pool shared with
/// Inara observers. Accept only the pristine birth emitted by hero_wire.
fn combat_child_spawn(spawn: &EntitySpawnBody, template: CombatChildTemplate) -> bool {
    let [x, height, z] = spawn.position;
    let [dx, _, dz] = spawn.forward;
    if !(40_000..u32::from(u16::MAX)).contains(&spawn.actor)
        || !(200..=250).contains(&spawn.slot)
        || !matches!(spawn.owner_actor(), Some(1500..=1509))
        || !matches!(spawn.team_index, 1 | 2)
        || ![x, height, z, dx, dz].into_iter().all(f32::is_finite)
        || (dx.hypot(dz) - 1.).abs() >= 1e-3
    {
        return false;
    }
    let mut expected = EntitySpawnBody::new(
        u32::from(template.as_raw()),
        template.skin_for_owner(Some(spawn.skin)),
        spawn.actor,
        spawn.slot,
        spawn.team_index,
    );
    expected.set_owner_actor(spawn.owner_actor());
    let ground = match template {
        CombatChildTemplate::SkyeMissileVolley | CombatChildTemplate::SkyeLineMissileVolley
            if height.to_bits() == EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS =>
        {
            height
        }
        CombatChildTemplate::BaptisteZombie
        | CombatChildTemplate::LyraPortal
        | CombatChildTemplate::LyraSigil
        | CombatChildTemplate::LorelaiFishFood
        | CombatChildTemplate::LorelaiSplashdown
        | CombatChildTemplate::LyraBulwark
        | CombatChildTemplate::CelesteStar
        | CombatChildTemplate::CelesteCore
        | CombatChildTemplate::ReimA
        | CombatChildTemplate::ReimC
        | CombatChildTemplate::ArdanArena
        | CombatChildTemplate::ArdanArenaWarningIndicator
        | CombatChildTemplate::YlvaTrap
        | CombatChildTemplate::YlvaShatteredFangTrap
        | CombatChildTemplate::SkaarfGoop
        | CombatChildTemplate::RonaRupturedGround
        | CombatChildTemplate::VaryaStrikeA
        | CombatChildTemplate::VaryaStrikeB
        | CombatChildTemplate::VaryaStrikeC
        | CombatChildTemplate::VaryaStrikeTalent => height,
        _ => f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS),
    };
    expected.position = [x, ground, z];
    expected.visibility_required = if template == CombatChildTemplate::LyraBulwark
        && height.to_bits() == EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS
        && spawn.visibility_required == EntitySpawnBody::BULWARK_VISIBILITY_REQUIRED
    {
        EntitySpawnBody::BULWARK_VISIBILITY_REQUIRED
    } else {
        EntitySpawnBody::VISIBILITY_ALL_REQUIRED
    };
    if template.starts_with_team_visibility() {
        expected.forward = [dx, template.forward_y(dx, dz), dz];
        expected.visibility_mask[usize::from(spawn.team_index)] =
            halcyon_protocol::VISIBILITY_BIT_NORMAL;
    } else {
        expected.forward = [dx, 0., dz];
        expected.visibility_mask[..3].fill(EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    }
    expected.set_stat_mask(EntityStatMask::Pristine);
    spawn.bit_eq(&expected)
}

fn entity_spawn(bytes: &[u8]) -> bool {
    use crate::{
        modes::{aral, fold_blitz},
        replication::compact,
    };
    use halcyon_data::EntityTemplate;
    let Ok((spawn, padding)) = EntitySpawnBody::read_padded(bytes) else {
        return false;
    };
    let Ok(raw) = u16::try_from(spawn.template) else {
        return false;
    };
    if !zero(padding) {
        return false;
    }
    if crate::abilities::hero_wire::scout_devices::recordable(&spawn) {
        return true;
    }
    if let Some(child) = CombatChildTemplate::from_raw(raw) {
        return combat_child_spawn(&spawn, child);
    }
    let Some(template) = EntityTemplate::from_raw(raw) else {
        return false;
    };
    if template.is_hero()
        || spawn.slot >= 200
        || spawn.team_index > 2
        || spawn.flag117 > 1
        || spawn.flag118 > 2
        || !spawn
            .position
            .into_iter()
            .chain(spawn.forward)
            .chain([
                spawn.hp,
                spawn.max_hp,
                spawn.radius,
                spawn.word64,
                spawn.word84,
            ])
            .all(f32::is_finite)
    {
        return false;
    }
    let native = &bytes[..EntitySpawnBody::BODY_LEN];
    // A neutral dragon must retain its camp profile on replay. A missing
    // lane index alone would also accept a lane-minion or empty skin.
    if matches!(
        template,
        EntityTemplate::Ghostwing | EntityTemplate::BlackclawUncaptured
    ) {
        return compact::recordable_camp_unit(native);
    }
    if compact::recordable_structure(native)
        || compact::recordable_minion_birth(native)
        || compact::recordable_camp_unit(native)
        || aral::spawn::recordable(native)
        || fold_blitz::recordable_blitz_lane_spawn(&spawn)
    {
        return true;
    }
    if template.is_solo_lane_minion() || template.is_aral_lane_minion() {
        return spawn.flag117 == 0
            && matches!(
                (spawn.lane_index, spawn.team_index),
                (0..=2, 1) | (3..=5, 2)
            );
    }
    if template == EntityTemplate::BlackclawCaptured
        && spawn.lane_index != EntitySpawnBody::NO_LANE_INDEX
    {
        return spawn.skin == EntitySpawnBody::JUNGLE_MINION_SKIN
            && spawn.slot >= 52
            && spawn.flag117 == 0
            && spawn.owner_actor().is_none()
            && spawn.hp > 0.0
            && spawn.hp <= spawn.max_hp
            && matches!((spawn.lane_index, spawn.team_index), (1, 1) | (4, 2));
    }
    spawn.lane_index == EntitySpawnBody::NO_LANE_INDEX
}

/// Checks typed server messages across native game modes before adding them to a replay.
pub(super) fn recordable(m: &Message) -> bool {
    let Some(op) = m.known_opcode() else {
        return false;
    };
    use halcyon_protocol::{
        AttributeChange, BuyItemBody, ConsumeItemBody, HeroSpawnBody, ItemGrantBody,
        MatchSettingsBody, PositionBody, ResourceChange, SceneSettingsBody, WorldClockBody,
    };
    match op {
        Opcode::MatchSettings => {
            MatchSettingsBody::read_padded(&m.body).is_ok_and(|(_, p)| zero(p))
        }
        Opcode::HeroSpawn => HeroSpawnBody::read_unpadded_or_padded(&m.body)
            .is_ok_and(|b| b.slot < 200 && b.hp.is_finite()),
        Opcode::ModifyActorAttribute => AttributeChange::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.value.is_finite() && zero(p)),
        Opcode::ModifyActorResource => ResourceChange::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.index <= 15 && b.value.is_finite() && zero(p)),
        Opcode::MoveToCorrection => {
            matches!(m.body.len(), 12 | 14)
                && PositionBody::read_body(&m.body).is_ok_and(|b| {
                    b.x.is_finite() && b.y.is_finite() && zero(&m.body[PositionBody::BODY_LEN..])
                })
        }
        Opcode::BuyItem => BuyItemBody::read_with_padding(&m.body).is_ok_and(|(_, p)| zero(p)),
        Opcode::ItemGrant => ItemGrantBody::read_with_padding(&m.body).is_ok_and(|(_, p)| zero(p)),
        Opcode::ConsumeItem => {
            ConsumeItemBody::read_with_padding(&m.body).is_ok_and(|(_, p)| zero(p))
        }
        Opcode::SyncWorldClock => WorldClockBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.seconds.is_finite() && zero(p)),
        Opcode::DraftTransitionToLoading | Opcode::SceneLoadedDismiss => {
            matches!(m.body.len(), 0 | 1 | 6) && zero(&m.body)
        }
        Opcode::SceneSettings => m
            .body
            .get(..SceneSettingsBody::BODY_LEN)
            .is_some_and(|prefix| {
                SceneSettingsBody::read_body(prefix).is_ok_and(|b| b.elapsed_seconds.is_finite())
                    && matches!(m.body.len(), 69 | 70)
                    && zero(&m.body[SceneSettingsBody::BODY_LEN..])
            }),
        Opcode::EntitySpawn => entity_spawn(&m.body),
        Opcode::ModifyVisibility => {
            matches!(m.fields(), Ok(Fields::ActorVisibility {actor,index:0..=7,state:0..=15,masks:[0..=15,0..=15],remaining}) if actor <= u32::from(u16::MAX) && zero(remaining))
        }
        Opcode::MoveTo => MoveToBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.selector < 200 && b.x.is_finite() && b.y.is_finite() && zero(p)),
        Opcode::MoveToServerAuthoritative => {
            ServerMoveBody::read_with_padding(&m.body).is_ok_and(|(b, p)| {
                b.selector < 200
                    && b.flag <= 1
                    && b.values.into_iter().all(f32::is_finite)
                    && zero(p)
            })
        }
        Opcode::MoveAndFace => MoveAndFaceBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.values.into_iter().all(f32::is_finite) && zero(p)),
        Opcode::FaceDir => {
            matches!(m.body.len(), 16 | 18)
                && m.body[4..16]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|&w| f32::from_be_bytes(w).is_finite())
                && zero(&m.body[16..])
        }
        Opcode::StopActor => StopActorBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.flag <= 1 && b.values.into_iter().all(f32::is_finite) && zero(p)),
        Opcode::AutoActorBounce => ActorBounceBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.height.is_finite() && b.duration.is_finite() && zero(p)),
        Opcode::AutoMoveTo => ForcedMove::read_with_padding(&m.body).is_ok_and(|(b, p)| {
            b.speed.is_finite() && b.destination.into_iter().all(f32::is_finite) && zero(p)
        }),
        Opcode::TeleportTo => TeleportToBody::read_with_padding(&m.body).is_ok_and(|(b, p)| {
            b.actor <= u32::from(u16::MAX)
                && b.flag <= 1
                && b.position.into_iter().all(f32::is_finite)
                && zero(p)
        }),
        Opcode::FireProjectile
        | Opcode::FirePointProjectile
        | Opcode::FireDirectedProjectile
        | Opcode::DetonateProjectile => match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireTracked(b))) => projectile(b),
            Ok(Fields::Projectile(ProjectileAction::FirePoint(b))) => projectile(b),
            Ok(Fields::Projectile(ProjectileAction::FireDirected(b))) => projectile(b),
            Ok(Fields::Projectile(ProjectileAction::Detonate {
                position, padding, ..
            })) => position.into_iter().all(f32::is_finite) && zero(padding),
            _ => false,
        },
        Opcode::PlayAbility | Opcode::PlayVoiceOver => StaticActionLayout::for_opcode(m.opcode)
            .and_then(|l| l.read(&m.body))
            .is_some_and(|b| zero(b.padding())),
        Opcode::PlayPfxAtLocation => m.play_pfx_at_location().is_some_and(|b| {
            b.position.into_iter().all(f32::is_finite)
                && b.yaw_rad().is_finite()
                && b.padding.is_none_or(|p| zero(&p))
        }),
        Opcode::CreateZoneOfControl
        | Opcode::CreateRectZoneOfControl
        | Opcode::DestroyZoneOfControl => {
            matches!(m.zone_action(),Some(ZoneAction::Create{suffix,..} | ZoneAction::Rectangle{suffix,..} | ZoneAction::Destroy{suffix,..}) if zero(suffix))
        }
        Opcode::ModifyCooldown => ModifyCooldownBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.cooldown_mode().is_some() && b.value.is_finite() && zero(p)),
        Opcode::ModifyAbilityCharges => ModifyAbilityChargesBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.mode <= 1 && zero(p)),
        Opcode::CancelAbility => CancelAbilityBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| b.is_item <= 1 && b.cancel_shared <= 1 && zero(p)),
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
            matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition<=MAX_KINDRED_BUFF_DEF_ID && zero(b.suffix)
            && (b.prefix.duration().is_finite() || crate::replication::caine::recordable_increment(b))
            && match b.prefix.definition {
                id if id == halcyon_protocol::BuffDefinition::Ace.as_raw() =>
                    crate::replication::ace::recordable(b, halcyon_sim::AceBuff::Regeneration),
                id if id == halcyon_protocol::BuffDefinition::MinionAce.as_raw() =>
                    crate::replication::ace::recordable(b, halcyon_sim::AceBuff::Minion),
                id if id == halcyon_protocol::BuffDefinition::TurretDamageReduction5v5.as_raw() =>
                    crate::replication::structure_effects::recordable(m),
                id if id == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw() =>
                    crate::modes::scene::spawn_stage::recordable_shopping_delay(b),
                _ => true,
            })
        }
        Opcode::CancelBuff | Opcode::TimeoutBuff | Opcode::ModifyBuffDuration => {
            m.buff_mutation().is_some_and(|b| {
                zero(b.padding) && !matches!(b.change,BuffChange::Duration(s) if !s.is_finite())
            })
        }
        Opcode::ShowFlyoutText => m
            .flyout()
            .is_some_and(|b| b.text().is_some() && b.padding.is_none_or(|p| zero(&p))),
        Opcode::SetMinimapSpawnPhase => SetMinimapSpawnPhaseBody::read_with_padding(&m.body)
            .is_ok_and(|(b, p)| {
                b.phase.raw() <= 3
                    && b.duration_seconds.is_finite()
                    && b.duration_seconds >= 0.
                    && zero(p)
            }),
        _ => false,
    }
}
