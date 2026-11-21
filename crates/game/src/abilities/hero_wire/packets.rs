//! Typed `halcyon_protocol` builders for HeroKit combat wire replication.
//!
//! All serialization uses typed `halcyon_protocol` packet structs and encoders;
//! no manual byte slicing or endian packing is performed here.

use crate::Message;
use crate::abilities::cooldowns::fnv1a_32;
use halcyon_protocol::{
    ActorBounceBody, AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffMutation,
    BuffPrefix, ClearAbilityOverrideBody, CooldownMode, Flyout, FlyoutText, ForcedMove,
    ForcedMoveMode, ModifyAbilityChargesBody, ModifyCooldownBody, OverrideAbilityBody,
    PlayPfxAtLocation, ProjectileAction, ProjectileFire, ResourceChange, TeleportToBody,
    ZoneAction,
};
use halcyon_sim::{NativeItemStat, Position};

pub(super) const GROUND_Y: f32 = 0.0;
pub(super) const LAUNCH_Y: f32 = 0.5;
pub(super) const INFINITE_DURATION_BITS: u16 = 0xbc00;

/// Compute wire IEEE-754 binary16 duration bits using `halcyon_protocol`.
pub(super) fn duration_bits(seconds: f32) -> u16 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return INFINITE_DURATION_BITS;
    }
    BuffPrefix::timed_self(0, 0, BuffDefinition::WeaponInfusion, seconds).duration_bits
}

/// Deterministic FNV-1a PFX effect key for a hero slot/stage.
pub(super) const fn pfx_key(label: &str) -> u32 {
    fnv1a_32(label)
}

/// Deterministic non-zero buff definition identifier derived from an FNV-1a label.
pub(super) const fn buff_def(label: &str) -> u16 {
    let h = fnv1a_32(label);
    let folded = ((h ^ (h >> 16)) & 0x7fff) as u16;
    if folded == 0 { 1 } else { folded }
}

/// Emit `0x040f` `FireDirectedProjectile` with unit direction + speed.
pub(super) fn fire_directed(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    origin: Position,
    aim: Position,
    speed: f32,
) -> Option<Message> {
    let dx = aim.x - origin.x;
    let dz = aim.y - origin.y;
    let planar = dx.hypot(dz);
    let (ux, uz) = if planar.is_finite() && planar > 1e-4 {
        (dx / planar, dz / planar)
    } else {
        (1.0, 0.0)
    };
    let length = 1.0f32.hypot(LAUNCH_Y);
    ProjectileAction::FireDirected(ProjectileFire {
        projectile,
        profile_word,
        values: [
            origin.x,
            LAUNCH_Y,
            origin.y,
            ux / length,
            uz.hypot(LAUNCH_Y).copysign(uz) / length,
            ux,
            uz,
            speed.max(1.0),
        ],
        operand,
        slots: [caster_slot, caster_slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x040e` `FirePointProjectile` toward world ground point `point`.
pub(super) fn fire_point(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    point: Position,
    radius: f32,
) -> Option<Message> {
    ProjectileAction::FirePoint(ProjectileFire {
        projectile,
        profile_word,
        values: [point.x, GROUND_Y, point.y, radius.max(0.0)],
        operand,
        slots: [caster_slot, caster_slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x040d` `FireProjectile` (tracked unit-homing shot).
pub(super) fn fire_tracked(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    target_slot: u8,
    speed: f32,
) -> Option<Message> {
    ProjectileAction::FireTracked(ProjectileFire {
        projectile,
        profile_word,
        values: [speed.max(1.0)],
        operand,
        slots: [caster_slot, caster_slot, target_slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x0410` `DetonateProjectile`.
pub(super) fn detonate_projectile(
    projectile: u32,
    pos: Position,
    height: f32,
    flag: u8,
) -> Option<Message> {
    ProjectileAction::Detonate {
        projectile,
        position: [pos.x, height, pos.y],
        flag,
        padding: &[],
    }
    .message()
}

/// Emit `0x0419` `PlayPfxAtLocation`.
pub(super) fn play_pfx(
    effect_key: u32,
    actor: u32,
    pos: Position,
    height: f32,
    param: f32,
) -> Message {
    PlayPfxAtLocation {
        effect_key,
        actor,
        position: [pos.x, height, pos.y],
        unknown_word: param.to_bits(),
        padding: None,
    }
    .to_message()
}

/// Emit `0x0421` `CreateZoneOfControl`.
pub(super) fn zone_create(
    id: u32,
    source: u32,
    anchor: u32,
    radius: f32,
    duration_sec: f32,
    kind_tag: u32,
    self_anchored: bool,
) -> Option<Message> {
    ZoneAction::Create {
        id,
        source,
        anchor,
        parameters: [radius.to_bits(), duration_sec.to_bits(), kind_tag],
        flag: u8::from(self_anchored),
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x0422` `CreateRectZoneOfControl` line-segment wall/barrier.
pub(super) fn zone_rect(id: u32, owner: u32, p0: Position, p1: Position) -> Option<Message> {
    ZoneAction::Rectangle {
        id,
        owner,
        p0_xz_bits: [p0.x.to_bits(), p0.y.to_bits()],
        p1_xz_bits: [p1.x.to_bits(), p1.y.to_bits()],
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x0423` `DestroyZoneOfControl`.
pub(super) fn zone_destroy(id: u32) -> Option<Message> {
    ZoneAction::Destroy { id, suffix: &[] }.to_message().ok()
}

/// Emit `0x0403` `AutoMoveTo` (`ForcedMove` dash or knockback).
pub(super) fn forced_move(actor: u32, dest: Position, speed: f32, mode: ForcedMoveMode) -> Message {
    ForcedMove {
        actor,
        speed: speed.max(0.5),
        destination: [dest.x, GROUND_Y, dest.y],
        mode,
    }
    .message()
}

/// Emit `0x0409` `TeleportTo`.
pub(super) fn teleport_to(actor: u32, dest: Position) -> Message {
    TeleportToBody {
        actor,
        position: [dest.x, GROUND_Y, dest.y],
        flag: 0,
    }
    .encode_padded()
}

/// Emit `0x0402` `AutoActorBounce` vertical knockup/hop.
pub(super) fn actor_bounce(actor: u32, height: f32, duration: f32) -> Message {
    ActorBounceBody {
        actor,
        height,
        duration,
        enabled: 1,
    }
    .encode_padded()
}

/// Emit `0x043e` `ApplyBuffCompact`.
pub(super) fn apply_buff(
    target: u32,
    source: u32,
    instance: u32,
    definition: u16,
    seconds: f32,
) -> Option<Message> {
    BuffApplication {
        prefix: BuffPrefix {
            target,
            source,
            duration_bits: duration_bits(seconds),
            instance,
            definition,
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x0445` `CancelBuff` or `0x0446` `TimeoutBuff`.
pub(super) fn end_buff(target: u32, instance: u32, timed_out: bool) -> Option<Message> {
    BuffMutation {
        target,
        instance,
        change: if timed_out {
            BuffChange::Timeout
        } else {
            BuffChange::Cancel
        },
        padding: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x041c` `ModifyActorAttribute` additive delta.
pub(super) fn attribute_delta(
    actor: u32,
    source: u32,
    stat: NativeItemStat,
    delta: f32,
) -> Message {
    AttributeChange {
        actor,
        source,
        value: delta,
        index: stat as u8,
        layer: stat.layer(),
        set_mode: 0,
    }
    .message()
}

/// Emit `0x041d` `ModifyActorResource` resource update (`index: 3` energy/kit bar).
pub(super) fn resource_set(actor: u32, index: u8, value: f32) -> Message {
    ResourceChange {
        actor,
        value,
        index,
        set_mode: 1,
        flags: [1, 0],
    }
    .message()
}

/// Emit `0x0440` `ShowFlyoutText`.
pub(super) fn flyout(actor: u32, text: FlyoutText, source: u32) -> Option<Message> {
    Some(Flyout::new(actor, text, source).to_message())
}

/// Emit `0x0428` `ModifyCooldown`.
pub(super) fn modify_cooldown(owner: u32, key: u32, value: f32, mode: CooldownMode) -> Message {
    ModifyCooldownBody::from_mode(owner, key, value, mode).encode_padded()
}

/// Emit `0x0429` `ModifyAbilityCharges`.
pub(super) fn modify_charges(owner: u32, ability_slot: u32, count: u32) -> Message {
    ModifyAbilityChargesBody {
        owner,
        ability_slot,
        operand: count,
        mode: 1,
    }
    .encode_padded()
}

/// Emit `0x041a` `OverrideAbility`.
pub(super) fn override_ability(actor: u32, key: u32, replacement: u32, flag: u8) -> Message {
    OverrideAbilityBody {
        actor,
        key,
        replacement,
        flag,
    }
    .encode_padded()
}

/// Emit `0x041b` `ClearAbilityOverride`.
pub(super) fn clear_override(actor: u32, key: u32) -> Message {
    ClearAbilityOverrideBody { actor, key }.encode_padded()
}
