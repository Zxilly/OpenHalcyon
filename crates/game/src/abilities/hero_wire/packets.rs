//! Typed `halcyon_protocol` builders for HeroKit combat wire replication.
//!
//! All serialization uses typed `halcyon_protocol` packet structs and encoders;
//! no manual byte slicing or endian packing is performed here.

use crate::Message;
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffExtras, BuffMutation,
    BuffPrefix, BuffStack, CancelAbilityBody, ClearAbilityOverrideBody, CooldownMode,
    DestroyEntityBody, EntitySpawnBody, Flyout, FlyoutText, ModifyAbilityChargesBody,
    ModifyCooldownBody, OverrideAbilityBody, PlayPfxAtLocation, ProjectileAction, ProjectileFire,
    ResourceChange, ZoneAction,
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

fn normalize_dir_2d(dx: f32, dz: f32) -> (f32, f32) {
    let planar = dx.hypot(dz);
    if planar.is_finite() && planar > 1e-4 {
        (dx / planar, dz / planar)
    } else {
        (1.0, 0.0)
    }
}

pub(super) fn fire_oriented(
    shot: &super::PendingProjectileFire,
    slot: u8,
    origin: [f32; 3],
    facing: [f32; 2],
    direction: [f32; 2],
) -> Option<Message> {
    ProjectileAction::FireDirected(ProjectileFire {
        projectile: shot.proj_id,
        profile_word: shot.profile_word,
        values: [
            origin[0],
            origin[1],
            origin[2],
            facing[0],
            facing[1],
            direction[0],
            direction[1],
            0.,
        ],
        operand: shot.operand,
        slots: [slot, slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x040f` `FireDirectedProjectile` with exact unit 2D facing/flight direction and optional
/// speed override (`0.0` instructs the client C++ `ProjectileDef` factory to use its native speed).
///
/// Verified ARM64 layout (`0x829e80..0x829ef0`, `0xc02d30..0xc02da8`, `0xc808c4`):
/// `values = [caster_x, caster_y, caster_z, dir_x, dir_z, dir_x, dir_z, speed_override]`.
pub(super) fn fire_directed_with_dir(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    origin: Position,
    direction: [f32; 2],
    speed_override: f32,
) -> Option<Message> {
    if operand > halcyon_protocol::MAX_PROJECTILE_DEF_IDX {
        return None;
    }
    let (ux, uz) = normalize_dir_2d(direction[0], direction[1]);
    let wire_speed = if speed_override.is_finite() && speed_override > 0.0 {
        speed_override
    } else {
        0.0
    };
    ProjectileAction::FireDirected(ProjectileFire {
        projectile,
        profile_word,
        values: [origin.x, GROUND_Y, origin.y, ux, uz, ux, uz, wire_speed],
        operand,
        slots: [caster_slot, caster_slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x040f` `FireDirectedProjectile` aimed from `origin` toward `aim`.
#[cfg(test)]
pub(super) fn fire_directed(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    origin: Position,
    aim: Position,
    speed_override: f32,
) -> Option<Message> {
    fire_directed_with_dir(
        projectile,
        profile_word,
        operand,
        caster_slot,
        origin,
        [aim.x - origin.x, aim.y - origin.y],
        speed_override,
    )
}

/// Emit `0x040e` `FirePointProjectile` toward world ground point `point`.
///
/// Official Baron A VGR wire format carries `values = [dst_x, 0.0, dst_z, 0.0]` (`param = 0.0`).
pub(super) fn fire_point(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    caster_slot: u8,
    point: [f32; 3],
    param: f32,
) -> Option<Message> {
    if operand > halcyon_protocol::MAX_PROJECTILE_DEF_IDX {
        return None;
    }
    // For Skye B the last float is the pod side (+1 left, -1 right).
    let signed = operand == halcyon_sim::ProjectileDefinition::SkyeSuriStrike as u16;
    let wire_param = if param.is_finite() && (signed || param > 0.0) {
        param
    } else {
        0.0
    };
    ProjectileAction::FirePoint(ProjectileFire {
        projectile,
        profile_word,
        values: [point[0], point[1], point[2], wire_param],
        operand,
        slots: [caster_slot, caster_slot],
        padding: &[],
    })
    .message()
}

/// Emit `0x040d` `FireProjectile` (tracked unit-homing shot).
///
/// Official hero tracked projectiles pass `speed = 0.0` so the client uses the
/// C++ `ProjectileDef` factory default flight speed.
pub(super) fn fire_tracked(
    projectile: u32,
    profile_word: u32,
    operand: u16,
    slots: [u8; 3],
    speed: f32,
) -> Option<Message> {
    if operand > halcyon_protocol::MAX_PROJECTILE_DEF_IDX {
        return None;
    }
    let wire_speed = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        0.0
    };
    ProjectileAction::FireTracked(ProjectileFire {
        projectile,
        profile_word,
        values: [wire_speed],
        operand,
        slots,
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

/// Emit `0x0419` `PlayPfxAtLocation` with an authentic CFF0 `effect_key` and Y-axis rotation `yaw_rad`.
pub(super) fn play_pfx(
    effect_key: u32,
    actor: u32,
    pos: Position,
    height: f32,
    yaw_rad: f32,
) -> Message {
    let heading = if yaw_rad.is_finite() { yaw_rad } else { 0.0 };
    PlayPfxAtLocation {
        effect_key,
        actor,
        position: [pos.x, height, pos.y],
        unknown_word: 0,
        padding: None,
    }
    .with_yaw_rad(heading)
    .to_message()
}

/// Official Recall completion PFX key (`FNV1a_32("Effect_Withdraw_Finish") = 0x48d95353`).
pub(crate) const EFFECT_WITHDRAW_FINISH_PFX: u32 = 0x48d9_5353;

/// Emit `0x0419` `PlayPfxAtLocation` for Recall/Withdraw completion (`Effect_Withdraw_Finish`).
pub(crate) fn play_withdraw_finish_pfx(actor: u32, pos: Position) -> Message {
    PlayPfxAtLocation {
        effect_key: EFFECT_WITHDRAW_FINISH_PFX,
        actor,
        position: [pos.x, 0.0, pos.y],
        unknown_word: 0,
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
    facing_rad: f32,
) -> Option<Message> {
    ZoneAction::Create {
        id,
        source,
        anchor,
        parameters: [radius.to_bits(), (-1.0_f32).to_bits(), facing_rad.to_bits()],
        flag: 1,
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x0423` `DestroyZoneOfControl`.
pub(super) fn zone_destroy(id: u32) -> Option<Message> {
    ZoneAction::Destroy { id, suffix: &[] }.to_message().ok()
}

/// Emit `0x043e` `ApplyBuffCompact` using a raw `*KindredBuffs*` table index (`0..=1380`).
pub(super) fn apply_buff_raw(
    target: u32,
    source: u32,
    instance: u32,
    definition: u16,
    seconds: f32,
) -> Option<Message> {
    if definition > halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID {
        return None;
    }
    compact_grant(raw_prefix(target, source, instance, definition, seconds))
}

fn raw_prefix(
    target: u32,
    source: u32,
    instance: u32,
    definition: u16,
    seconds: f32,
) -> BuffPrefix {
    let duration_bits = if definition == BuffDefinition::LanceStaminaPause.as_raw()
        || definition == BuffDefinition::LanceImmobilize.as_raw()
        || definition == BuffDefinition::AmaelACharging.as_raw()
        // ARAL 00 #40898 and #62313 are one binary16 step below nearest.
        || definition == BuffDefinition::AlphaThrusterPfx.as_raw()
    {
        BuffPrefix::truncated_duration_bits(seconds)
    } else {
        duration_bits(seconds)
    };
    BuffPrefix {
        target,
        source,
        duration_bits,
        instance,
        definition,
    }
}

fn heartthrob_grant(prefix: BuffPrefix, stacks: u32) -> Message {
    BuffApplication {
        prefix,
        extras: Some(BuffExtras {
            stacks: u16::try_from(stacks).expect("Heartthrob stack count"),
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Heartthrob grant")
}

/// 8454884c #7172..73 and #7309. A fresh multi-stack mark carries
/// its count in the grant. A single stack uses the compact spelling.
/// Return the count still needing a separate modification, if any.
pub(super) fn initial_grant(
    prefix: BuffPrefix,
    stacks: u32,
    aral: bool,
) -> Option<(Message, Option<u32>)> {
    if aral && prefix.definition == BuffDefinition::BlackfeatherHeartThrob.as_raw() && stacks > 1 {
        Some((heartthrob_grant(prefix, stacks), None))
    } else {
        Some((compact_grant(prefix)?, (stacks != 1).then_some(stacks)))
    }
}

pub(super) fn feint_impact(target: u32, source: u32, instance: u32, stacks: u32) -> Message {
    heartthrob_grant(
        buff_prefix(
            target,
            source,
            instance,
            BuffDefinition::BlackfeatherAImpactEffect,
            0.1,
        ),
        stacks,
    )
}

pub(super) fn compact_grant(prefix: BuffPrefix) -> Option<Message> {
    BuffApplication {
        prefix,
        extras: None,
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Solo c65272bb: Attack1 has a compact marker, Attack2 carries the tube
/// flag in the third extended word. A new instance precedes each projectile.
pub(super) fn baron_tube(actor: u32, instance: u32, alternate: bool) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            instance,
            definition: BuffDefinition::BaronPerkAAlternateTubes.as_raw(),
        },
        extras: alternate.then_some(BuffExtras {
            stacks: 1,
            words: [0, 0, 1, 0],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Baron tube marker")
}

/// c65272bb has 23 padded live applications and three unpadded snapshots.
pub(super) fn baron_mortar_slow(
    target: u32,
    source: u32,
    instance: u32,
    seconds: f32,
    amount: f32,
    live: bool,
) -> Message {
    let mut prefix = BuffPrefix::timed_self(target, instance, BuffDefinition::BaronASlow, seconds);
    prefix.source = source;
    BuffApplication {
        prefix,
        extras: Some(BuffExtras {
            stacks: 1,
            words: [amount.to_bits(), 0, 0, 0],
        }),
        suffix: if live { &[0; 4] } else { &[] },
    }
    .to_message()
    .expect("Baron mortar slow")
}

/// Emit `0x043e` `ApplyBuffCompact`.
pub(crate) fn apply_buff(
    target: u32,
    source: u32,
    instance: u32,
    definition: BuffDefinition,
    seconds: f32,
) -> Option<Message> {
    compact_grant(buff_prefix(target, source, instance, definition, seconds))
}

/// Build the exact advertised timer once. Reconnect deadlines use the
/// simulation duration, while subsequent updates use this binary16 clock.
pub(super) fn buff_prefix(
    target: u32,
    source: u32,
    instance: u32,
    definition: BuffDefinition,
    seconds: f32,
) -> BuffPrefix {
    // The control window drives expiry. The fully charged visual persists
    // until the shot, an explicit cancel or the control window closing.
    let seconds = if matches!(
        definition,
        BuffDefinition::YlvaACharged
            | BuffDefinition::AmaelACharged
            | BuffDefinition::LanceGuardOverdrive
    ) {
        -1.0
    } else {
        seconds
    };
    raw_prefix(target, source, instance, definition.as_raw(), seconds)
}

/// Emit `0x0441` `ModifyBuffDuration`.
pub(super) fn update_buff_duration(target: u32, instance: u32, seconds: f32) -> Option<Message> {
    BuffMutation {
        target,
        instance,
        change: BuffChange::Duration(seconds),
        padding: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x0443` `ModifyBuffStack`.
pub(super) fn update_buff_stack(target: u32, instance: u32, count: u32) -> Option<Message> {
    BuffStack {
        target,
        instance,
        count,
        suffix: &[],
    }
    .to_message()
    .ok()
}

/// Emit `0x040b` `DestroyEntity` to remove an expired combat child entity (`0x03F2`) from clients.
pub(super) fn destroy_entity(actor: u32) -> Message {
    DestroyEntityBody { actor }.encode_padded()
}

/// Finite grants that need an explicit cancel on expiry: native f24=0, plus the
/// capture-verified overrides (4 f24=0 defs that expire without 0x0445 and 6 f24=1
/// defs that still emit 0x0445 on timeout).
/// Kit marks determine grant ordering independently of expiry.
pub(super) const fn requires_cancel_on_timeout(def: BuffDefinition) -> bool {
    match def {
        BuffDefinition::ItemStormguardBannerHitPfx
        | BuffDefinition::GlaiveCritPfx
        | BuffDefinition::RebootCooldown
        | BuffDefinition::GwenPerkTimer => false,
        BuffDefinition::Untargetable
        | BuffDefinition::LanceGuardOverdrive
        | BuffDefinition::RonaWhirlwind
        | BuffDefinition::RonaWhirlwindFortification
        | BuffDefinition::AmaelACharged
        | BuffDefinition::YlvaACharged => true,
        _ => !def.native_flags().client_expires_on_timeout(),
    }
}

pub(super) const fn is_kit_mark(def: BuffDefinition) -> bool {
    matches!(
        def,
        BuffDefinition::VoxResonance
            | BuffDefinition::MagnusPerkSpellMark
            | BuffDefinition::SamuelBStandingInDarkField
            | BuffDefinition::LorelaiWaterSourceEmpowered
            | BuffDefinition::SkaarfBurn
            | BuffDefinition::RingoHellfireBrewBurn
            // The follow-up cancels 578 before granting 572 in the same tick.
            | BuffDefinition::RonaAttackFasterAfterSecondB
            | BuffDefinition::TakaMortalWound
            | BuffDefinition::RezaVolatileSpark
            | BuffDefinition::BlackfeatherHeartThrob
            | BuffDefinition::SawHeroicPerkSpinUp
            | BuffDefinition::SawRoadieRun
            | BuffDefinition::AnkaADaggerMark
            | BuffDefinition::MihoPerkExpose
            | BuffDefinition::MihoPerkMaxStacks
            | BuffDefinition::KrulShadowsEmpowerMe
            | BuffDefinition::KrulSpectralSmiteDebuff
            | BuffDefinition::FortressPrey
            | BuffDefinition::FortressBleeding
            | BuffDefinition::SkyeLockedOnTarget
            | BuffDefinition::AmaelACharged
            | BuffDefinition::YlvaACharging
            | BuffDefinition::YlvaAChargeControl
            | BuffDefinition::YlvaACharged
            | BuffDefinition::KineticChargedPlasma
            | BuffDefinition::InaraBIsMarkedHero
            | BuffDefinition::InaraPMarkedTreant
            | BuffDefinition::CaineOutOfAmmo
            | BuffDefinition::MihoPerkExposeCooldown
            | BuffDefinition::AlphaCoreOverloadStacksBuff
            | BuffDefinition::AlphaCoreOverloadStacksDebuff
            | BuffDefinition::OzoBounceSpeed
            | BuffDefinition::KenseiBEmpowered
            | BuffDefinition::LeoPerkSpeedBoost
            | BuffDefinition::LeoCDashAndEmpower
            | BuffDefinition::AdagioArcaneFire
            | BuffDefinition::AdagioAgentOfWrath
            | BuffDefinition::SanfengASuccessfulCounter
    )
}

/// Emit `0x0445` `CancelBuff` for early buff cancellations (`timed_out == false`).
///
/// Official CE 4.13.4 replays emit zero `0x0446` (`TimeoutBuff`) frames: clients expire short
/// timed buffs locally without a server timeout packet, so generic natural timeouts
/// (`timed_out == true`) intentionally return `None`.
pub(super) fn end_buff(target: u32, instance: u32, timed_out: bool) -> Option<Message> {
    if timed_out {
        return None;
    }
    BuffMutation {
        target,
        instance,
        change: BuffChange::Cancel,
        padding: &[],
    }
    .to_message()
    .ok()
}

/// Early removals and indefinite grants always need `CancelBuff`.
/// For finite grants the native expiry flag decides whether to send it.
pub(super) fn end_buff_for_def(
    target: u32,
    instance: u32,
    def: BuffDefinition,
    initial_seconds: f32,
    timed_out: bool,
) -> Option<Message> {
    let force_cancel = initial_seconds <= 0.0 || requires_cancel_on_timeout(def);
    end_buff(target, instance, timed_out && !force_cancel)
}

pub(super) fn grant_effect(
    target: u32,
    source: u32,
    instance: u32,
    def: BuffDefinition,
    seconds: f32,
    dir: Option<[f32; 2]>,
) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target,
            source,
            instance,
            definition: def.as_raw(),
            duration_bits: BuffPrefix::truncated_duration_bits(seconds),
        },
        extras: dir.map(|[x, z]| BuffExtras {
            stacks: 1,
            words: [x.to_bits(), z.to_bits(), 0, 0],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("valid combat effect")
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ChildOwner {
    pub wire: u32,
    skin: Option<u32>,
}

impl ChildOwner {
    pub(super) fn declared(views: &[super::View], actor: u32) -> Self {
        let skin = views
            .iter()
            .find_map(|v| v.mirror.get(actor)?.hero.as_ref().map(|h| h.skin));
        Self {
            wire: u32::from(super::wire_id(actor)),
            skin,
        }
    }
}
impl From<u32> for ChildOwner {
    fn from(wire: u32) -> Self {
        Self { wire, skin: None }
    }
}

/// Android Actor::findSkinDef requires a skin recognized by the child template.
pub(super) fn spawn_child_entity(
    template: halcyon_data::CombatChildTemplate,
    actor: u32,
    owner: impl Into<ChildOwner>,
    slot: u8,
    team: u8,
    position: [f32; 3],
    dir: (f32, f32),
) -> Message {
    child_body(template, actor, owner.into(), slot, team, position, dir).encode()
}

pub(super) fn child_body(
    template: halcyon_data::CombatChildTemplate,
    actor: u32,
    owner: ChildOwner,
    slot: u8,
    team: u8,
    position: [f32; 3],
    dir: (f32, f32),
) -> EntitySpawnBody {
    let (fx, fz) = normalize_dir_2d(dir.0, dir.1);
    let wire_team = if team == 0 { 1 } else { 2 };
    let mut body = EntitySpawnBody::new(
        u32::from(template.as_raw()),
        template.skin_for_owner(owner.skin),
        actor,
        slot,
        wire_team,
    );
    body.position = position;
    if template.starts_with_team_visibility() {
        body.forward = [fx, template.forward_y(fx, fz), fz];
        body.set_team_visibility(
            halcyon_protocol::MASK_HIDDEN,
            halcyon_protocol::VISIBILITY_BIT_NORMAL,
        );
    } else {
        body.forward = [fx, 0., fz];
        body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        body.visibility_mask[..3].fill(EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    }
    if template == halcyon_data::CombatChildTemplate::LyraBulwark
        && position[1].to_bits() == EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS
    {
        body.visibility_required = EntitySpawnBody::BULWARK_VISIBILITY_REQUIRED;
    } else if template == halcyon_data::CombatChildTemplate::GenericLocator {
        body.visibility_required = EntitySpawnBody::VOX_PULSE_VISIBILITY_REQUIRED;
    }
    body.set_owner_actor(Some(owner.wire));
    body.set_stat_mask(halcyon_protocol::EntityStatMask::Pristine);
    body
}

/// Emit `0x043c` `CancelAbility`.
pub(super) fn cancel_ability(actor: u32, selector: u8, cancel_shared: bool) -> Message {
    CancelAbilityBody {
        actor,
        reference: u32::from(selector),
        is_item: 0,
        cancel_shared: u8::from(cancel_shared),
    }
    .encode_padded()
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
        index: stat.wire_index(),
        layer: stat.layer(),
        set_mode: 0,
    }
    .message()
}

/// Emit `0x041d` `ModifyActorResource` resource update (`index: 3` energy/kit bar).
pub(super) fn resource_set(
    actor: u32,
    resource: halcyon_protocol::ActorResource,
    value: f32,
) -> Message {
    ResourceChange {
        actor,
        value,
        index: resource.raw(),
        set_mode: 1,
        flags: [1, 0],
    }
    .message()
}

/// Emit `0x0440` `ShowFlyoutText` without a source actor.
pub(super) fn flyout(actor: u32, text: FlyoutText) -> Option<Message> {
    Some(Flyout::status(actor, text).to_message())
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

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Opcode;

    #[test]
    fn fire_directed_encodes_exact_unit_2d_vectors_without_26_deg_distortion() {
        let origin = Position { x: 10.0, y: 20.0 };
        let cases = [
            // Due east (+X)
            (Position { x: 25.0, y: 20.0 }, (1.0f32, 0.0f32)),
            // Due north (+Z / sim +Y)
            (Position { x: 10.0, y: 35.0 }, (0.0f32, 1.0f32)),
            // Diagonal (+X, +Z)
            (
                Position { x: 20.0, y: 30.0 },
                (
                    std::f32::consts::FRAC_1_SQRT_2,
                    std::f32::consts::FRAC_1_SQRT_2,
                ),
            ),
            // Negative diagonal (-X, -Z)
            (
                Position { x: 0.0, y: 10.0 },
                (
                    -std::f32::consts::FRAC_1_SQRT_2,
                    -std::f32::consts::FRAC_1_SQRT_2,
                ),
            ),
        ];

        for (aim, (exp_dx, exp_dz)) in cases {
            let msg =
                fire_directed(2201, 0x3e32_70a0, 52, 16, origin, aim, 0.0).expect("valid 0x040F");
            let ProjectileAction::FireDirected(wire) =
                ProjectileAction::read_body(Opcode::FireDirectedProjectile, &msg.body)
                    .expect("decode 0x040F")
            else {
                panic!("expected FireDirected");
            };
            assert_eq!(wire.projectile, 2201);
            assert_eq!(wire.profile_word, 0x3e32_70a0);
            assert_eq!(wire.operand, 52);
            assert_eq!(wire.slots, [16, 16]);
            assert_eq!(wire.values[0], origin.x);
            assert_eq!(wire.values[1], 0.0);
            assert_eq!(wire.values[2], origin.y);
            assert!((wire.values[3] - exp_dx).abs() < 1e-6);
            assert!((wire.values[4] - exp_dz).abs() < 1e-6);
            assert!((wire.values[5] - exp_dx).abs() < 1e-6);
            assert!((wire.values[6] - exp_dz).abs() < 1e-6);
            assert_eq!(wire.values[7], 0.0);
            // Facing and flight vectors are unit length (no 26.6 deg LAUNCH_Y bias).
            assert!((wire.values[3].hypot(wire.values[4]) - 1.0).abs() < 1e-6);
            assert!((wire.values[5].hypot(wire.values[6]) - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn baron_tube_markers_match_both_solo_launch_bodies() {
        // c65272bb at 39.123s and 40.166s, before transport padding.
        let first = baron_tube(1523, 8909, false);
        assert!(first.is(Opcode::ApplyBuffCompact));
        assert_eq!(
            &first.body[..],
            &[0, 0, 5, 243, 0, 0, 5, 243, 188, 0, 0, 0, 34, 205, 2, 74]
        );
        let second = baron_tube(1523, 8965, true);
        assert!(second.is(Opcode::ApplyBuffExtended));
        assert_eq!(
            &second.body[..],
            &[
                0, 0, 5, 243, 0, 0, 5, 243, 188, 0, 0, 0, 35, 5, 2, 74, 0, 1, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 1, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn fire_point_baron_a_encodes_ground_dst_and_zero_param() {
        let dst = Position { x: 18.5, y: -4.25 };
        let msg = fire_point(2202, 0xace1_5df5, 13, 17, [dst.x, GROUND_Y, dst.y], 0.0)
            .expect("valid 0x040E");
        let ProjectileAction::FirePoint(wire) =
            ProjectileAction::read_body(Opcode::FirePointProjectile, &msg.body)
                .expect("decode 0x040E")
        else {
            panic!("expected FirePoint");
        };
        assert_eq!(wire.projectile, 2202);
        assert_eq!(wire.profile_word, 0xace1_5df5);
        assert_eq!(wire.operand, 13);
        assert_eq!(wire.slots, [17, 17]);
        assert_eq!(wire.values, [18.5, 0.0, -4.25, 0.0]);
    }

    #[test]
    fn fire_tracked_preserves_zero_factory_speed_and_end_buff_suppresses_timeout() {
        let msg = fire_tracked(2203, 0x3e32_70a0, 117, [16, 19, 17], 0.0).expect("valid 0x040D");
        // ARM64 0xc02c18 reads the owner, muzzle actor and target as three independent slots.
        let expected_body = [
            0x00, 0x00, 0x08, 0x9b, 0x3e, 0x32, 0x70, 0xa0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x75,
            0x10, 0x13, 0x11,
        ];
        assert_eq!(&msg.body[..], &expected_body);
        let ProjectileAction::FireTracked(wire) =
            ProjectileAction::read_body(Opcode::FireProjectile, &msg.body).expect("decode 0x040D")
        else {
            panic!("expected FireTracked");
        };
        assert_eq!(wire.projectile, 2203);
        assert_eq!(wire.profile_word, 0x3e32_70a0);
        assert_eq!(wire.operand, 117);
        assert_eq!(wire.slots, [16, 19, 17]);
        assert_eq!(wire.values, [0.0]);

        assert!(end_buff(1500, 9001, true).is_none());
        let cancelled = end_buff(1500, 9001, false).expect("early cancel emits 0x0445");
        assert!(cancelled.is(Opcode::CancelBuff));
    }

    #[test]
    fn requires_cancel_on_timeout_exceptions_match_native_table_diff() {
        let mut forced_false = Vec::new();
        let mut forced_true = Vec::new();
        for raw in 0..=halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID {
            let Some(def) = BuffDefinition::from_raw(raw) else {
                continue;
            };
            let table = !def.native_flags().client_expires_on_timeout();
            let actual = requires_cancel_on_timeout(def);
            if actual != table {
                if actual {
                    forced_true.push(def);
                } else {
                    forced_false.push(def);
                }
            }
        }
        assert_eq!(
            forced_false,
            vec![
                BuffDefinition::ItemStormguardBannerHitPfx,
                BuffDefinition::GlaiveCritPfx,
                BuffDefinition::RebootCooldown,
                BuffDefinition::GwenPerkTimer,
            ]
        );
        assert_eq!(
            forced_true,
            vec![
                BuffDefinition::Untargetable,
                BuffDefinition::RonaWhirlwind,
                BuffDefinition::RonaWhirlwindFortification,
                BuffDefinition::LanceGuardOverdrive,
                BuffDefinition::YlvaACharged,
                BuffDefinition::AmaelACharged,
            ]
        );
    }

    #[test]
    fn cleared_by_death_matches_native_table_and_covers_actor_death_sim_buffs() {
        for raw in 0..=halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID {
            let Some(def) = BuffDefinition::from_raw(raw) else {
                continue;
            };
            assert_eq!(
                super::super::cleared_by_death(def),
                def.native_flags().cleared_by_death(),
                "{def:?}"
            );
        }
        for def in [
            BuffDefinition::IdrisAEmpoweredAttackAvailable,
            BuffDefinition::IdrisRangedEmpoweredAttackAvailable,
            BuffDefinition::AlphaCoreOverloadStacksBuff,
            BuffDefinition::AlphaCoreOverloadStacksDebuff,
            BuffDefinition::GlaiveAfterburnKnockbackWindUp,
        ] {
            assert!(
                super::super::cleared_by_death(def),
                "{def:?} must remain f2c=0 for ActorDeath sim_buffs suppression"
            );
        }
    }

    #[test]
    fn spawn_child_entity_encodes_verified_default_skin_never_empty_skin() {
        for (tmpl, expected_skin) in [
            (
                halcyon_data::CombatChildTemplate::LanceALandingIndicator,
                0xc4ce_dcb1,
            ),
            (
                halcyon_data::CombatChildTemplate::BaronAWarning,
                0x5b65_dad4,
            ),
            (halcyon_data::CombatChildTemplate::KestrelTrap, 0x45f1_9f31),
        ] {
            let msg = spawn_child_entity(
                tmpl,
                40_000,
                1500,
                200,
                0,
                [10.0, GROUND_Y, -2.0],
                (1.0, 0.0),
            );
            let body = EntitySpawnBody::read_body(&msg.body).expect("decode 0x03F2");
            assert_eq!(body.template, u32::from(tmpl.as_raw()));
            assert_eq!(body.skin, expected_skin);
            assert_ne!(body.skin, EntitySpawnBody::EMPTY_SKIN);
            assert_ne!(body.skin, 0);
        }
    }
}
