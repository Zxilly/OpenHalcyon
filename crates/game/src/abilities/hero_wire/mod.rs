//! Complete 61-hero (all 57 playable HeroKits + 4 templates) typed wire replication.
//!
//! Emits `halcyon_protocol` frames for projectiles, ground zones, delayed blasts,
//! traps, segment ring arenas, dashes/blinks, knockbacks/bounces, buffs/barriers,
//! healing pulses, CC statuses/flyouts, cooldowns, charges, recasts, and form swaps.

use halcyon_sim::{CombatEvent, ImpactEffect, LifecycleEvent};
use std::collections::{BTreeMap, BTreeSet};

use halcyon_data::{
    AbilityForm, AbilitySlot as DataAbilitySlot, EntityTemplate, PfxArchetype, PfxRole,
    archetype_pfx, hero_ability_pfx, hero_projectile_def_idx, lookup_hero_ability_slots_by_raw,
    resolve_slot_pfx,
};
use halcyon_protocol::{
    BuffChange, BuffDefinition, BuffMutation, BuffStack, CooldownMode, ForcedMoveMode, Message,
};
use halcyon_sim::{
    AbilitySlot, Actors, CastTarget, Event, Kind, NativeItemStat, Position, TICK_HZ,
};

use crate::Room;
use crate::abilities::catalog::{self, CatalogSlotRole};
use crate::abilities::cooldowns::fnv1a_32;
use crate::replication::messages::wire_id;
use crate::replication::slots::tower_aggro::View;
use crate::transport::{Delivery, TeamBatch};

pub(crate) mod packets;
pub(crate) mod profiles;
mod stealth;
#[cfg(test)]
mod tests;

use profiles::{
    BuffKind, BuffTarget, BuffWireSpec, CcKind, HitEffectSpec, MotionKind, MotionWireSpec,
    ProjectileKind, ProjectileWireSpec, SlotWireSpec, ZoneKind, ZoneWireSpec, hero_wire_profile,
};

const ALL_SLOTS: [AbilitySlot; 3] = [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C];

const fn sim_slot_idx(slot: AbilitySlot) -> usize {
    match slot {
        AbilitySlot::A => 0,
        AbilitySlot::B => 1,
        AbilitySlot::C => 2,
    }
}

#[derive(Clone, Debug)]
struct ActiveProjectile {
    simulation: Option<halcyon_sim::ProjectileId>,
    achilles_target: Option<u32>,
    id: u32,
    caster_id: u32,
    caster_wire: u32,
    origin: Position,
    dir: (f32, f32),
    heading_rad: f32,
    range: f32,
    end_tick: u64,
    piercing: bool,
    returning: bool,
    hit_pfx_key: u32,
    hit_actors: BTreeSet<u32>,
    detonated: bool,
}

#[derive(Clone, Debug)]
struct ActiveZone {
    id: u32,
    caster_id: u32,
    caster_wire: u32,
    slot: AbilitySlot,
    pos: Position,
    heading_rad: f32,
    end_tick: u64,
    delayed_blast: bool,
    linked_projectile: Option<u32>,
    impact_pfx_key: u32,
    is_channel: bool,
}

#[derive(Clone, Debug)]
struct ActiveWireBuff {
    target_id: u32,
    target_wire: u32,
    instance: Option<u32>,
    expires_tick: u64,
    stat_undo: Option<(u32, NativeItemStat, f32)>,
}

#[derive(Clone, Debug)]
struct ActiveRecast {
    caster_id: u32,
    caster_wire: u32,
    slot: AbilitySlot,
    primary_selector: u8,
    ability_id: &'static str,
    cd_seconds: f32,
    cd_on_recast: bool,
    expires_tick: u64,
}

#[derive(Clone, Debug)]
struct ActiveHitWindow {
    projectiles: Vec<halcyon_sim::ProjectileId>,
    achilles_target: Option<u32>,
    caster_id: u32,
    caster_wire: u32,
    hit: HitEffectSpec,
    hit_pfx_key: u32,
    heal_pfx_key: u32,
    expires_tick: u64,
    hit_targets: BTreeSet<u32>,
}

struct RonaWhirlwindWire {
    whirlwind: u32,
    fortification: u32,
    stacks: u32,
    channeling: bool,
}

/// Room-wide runtime HeroKit wire replication state (stored on seat 0's `NativeAbilities`).
pub(crate) struct HeroWireTracker {
    next_projectile_id: u32,
    next_zone_id: u32,
    next_buff_instance: u32,
    last_tick: u64,
    last_dir: BTreeMap<u32, (f32, f32)>,
    last_pos: BTreeMap<u32, Position>,
    last_form: BTreeMap<u32, u8>,
    last_ammo: BTreeMap<(u32, u8), u8>,
    projectiles: Vec<ActiveProjectile>,
    zones: Vec<ActiveZone>,
    buffs: Vec<ActiveWireBuff>,
    stealth_buffs: BTreeMap<u32, stealth::WireStealth>,
    rona_whirlwinds: BTreeMap<u32, RonaWhirlwindWire>,
    recasts: Vec<ActiveRecast>,
    hit_windows: Vec<ActiveHitWindow>,
}

impl Default for HeroWireTracker {
    fn default() -> Self {
        Self {
            next_projectile_id: 2200,
            next_zone_id: 20_000,
            next_buff_instance: 30_000,
            last_tick: 0,
            last_dir: BTreeMap::new(),
            last_pos: BTreeMap::new(),
            last_form: BTreeMap::new(),
            last_ammo: BTreeMap::new(),
            projectiles: Vec::new(),
            zones: Vec::new(),
            buffs: Vec::new(),
            stealth_buffs: BTreeMap::new(),
            rona_whirlwinds: BTreeMap::new(),
            recasts: Vec::new(),
            hit_windows: Vec::new(),
        }
    }
}

impl HeroWireTracker {
    fn alloc_projectile(&mut self) -> u32 {
        let id = self.next_projectile_id;
        self.next_projectile_id = self.next_projectile_id.saturating_add(1).max(2200);
        id
    }

    fn alloc_zone(&mut self) -> u32 {
        let id = self.next_zone_id;
        self.next_zone_id = self.next_zone_id.saturating_add(1).max(20_000);
        id
    }

    fn alloc_buff(&mut self) -> u32 {
        let id = self.next_buff_instance;
        self.next_buff_instance = self.next_buff_instance.saturating_add(1).max(30_000);
        id
    }

    fn maybe_reset_for_tick(&mut self, tick: u64) {
        if tick < self.last_tick {
            *self = Self::default();
        }
        self.last_tick = tick;
    }
}

const fn data_slot(slot: AbilitySlot) -> DataAbilitySlot {
    match slot {
        AbilitySlot::A => DataAbilitySlot::A,
        AbilitySlot::B => DataAbilitySlot::B,
        AbilitySlot::C => DataAbilitySlot::C,
    }
}

fn seconds_to_ticks(sec: f32) -> u64 {
    ((sec.max(0.05)) * TICK_HZ as f32).round().max(1.0) as u64
}

fn ability_id_for_hero_slot(type_id: u16, slot: DataAbilitySlot, form: u8) -> &'static str {
    if let Some(slots) = lookup_hero_ability_slots_by_raw(type_id) {
        if form != 0
            && let Some(id) = slots.ability_id_for_form(slot, AbilityForm::Alternate)
        {
            return id;
        }
        return slots.ability_id(slot);
    }
    hero_wire_profile(type_id)
        .map(|p| p.slot(slot, form).ability_id)
        .unwrap_or("")
}

fn heading_from_dir(dir: (f32, f32)) -> f32 {
    let rad = dir.1.atan2(dir.0);
    if rad.is_finite() { rad } else { 0.0 }
}

fn heading_between(from: Position, to: Position, fallback: (f32, f32)) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    if dx.hypot(dy) > 1e-4 {
        heading_from_dir((dx, dy))
    } else {
        heading_from_dir(fallback)
    }
}

fn hit_fallback_archetype(hit: HitEffectSpec) -> PfxArchetype {
    if hit.heal_pulse {
        PfxArchetype::HealPulse
    } else if matches!(
        hit.cc,
        Some((
            CcKind::Stun
                | CcKind::Root
                | CcKind::Silence
                | CcKind::Fear
                | CcKind::Sleep
                | CcKind::Taunt,
            _,
        ))
    ) {
        PfxArchetype::CrowdControl
    } else {
        PfxArchetype::StandardImpact
    }
}

fn resolve_pfx_hash(type_id: u16, slot: AbilitySlot, role: PfxRole, fallback: PfxArchetype) -> u32 {
    EntityTemplate::from_raw(type_id)
        .map_or_else(
            || archetype_pfx(fallback),
            |tpl| resolve_slot_pfx(tpl, data_slot(slot), role, fallback),
        )
        .hash
}

fn resolve_zone_pfx_hashes(type_id: u16, slot: AbilitySlot, kind: ZoneKind) -> (u32, u32) {
    let slot_idx = data_slot(slot).ordinal() as u8;
    let tpl = EntityTemplate::from_raw(type_id);
    let cast_hash = match kind {
        ZoneKind::Trap => {
            tpl.and_then(|t| {
                hero_ability_pfx(t, slot_idx, PfxRole::Trap)
                    .or_else(|| hero_ability_pfx(t, slot_idx, PfxRole::Zone))
            })
            .unwrap_or_else(|| archetype_pfx(PfxArchetype::TrapTrigger))
            .hash
        }
        ZoneKind::ChannelZone => {
            tpl.and_then(|t| {
                hero_ability_pfx(t, slot_idx, PfxRole::Channel)
                    .or_else(|| hero_ability_pfx(t, slot_idx, PfxRole::Zone))
            })
            .unwrap_or_else(|| archetype_pfx(PfxArchetype::GroundZone))
            .hash
        }
        ZoneKind::GroundAoE | ZoneKind::DelayedBlast | ZoneKind::RingArena | ZoneKind::Tether => {
            tpl.and_then(|t| {
                hero_ability_pfx(t, slot_idx, PfxRole::Zone)
                    .or_else(|| hero_ability_pfx(t, slot_idx, PfxRole::Cast))
            })
            .unwrap_or_else(|| archetype_pfx(PfxArchetype::GroundZone))
            .hash
        }
    };
    let impact_fallback = match kind {
        ZoneKind::Trap => PfxArchetype::TrapTrigger,
        ZoneKind::DelayedBlast | ZoneKind::RingArena => PfxArchetype::AoEBlast,
        ZoneKind::GroundAoE | ZoneKind::Tether | ZoneKind::ChannelZone => {
            PfxArchetype::StandardImpact
        }
    };
    let impact_hash = resolve_pfx_hash(type_id, slot, PfxRole::Impact, impact_fallback);
    (cast_hash, impact_hash)
}

fn rank_cooldown(cooldowns: &[f32; 5], rank: u8) -> f32 {
    let idx = usize::from(rank.saturating_sub(1)).min(4);
    cooldowns[idx]
}

fn unit_dir_or_default(
    origin: Position,
    aim: Position,
    team: u8,
    tracker: &HeroWireTracker,
    caster_id: u32,
) -> (f32, f32) {
    let dx = aim.x - origin.x;
    let dy = aim.y - origin.y;
    let d = dx.hypot(dy);
    if d.is_finite() && d > 1e-3 {
        return (dx / d, dy / d);
    }
    if let Some(&dir) = tracker.last_dir.get(&caster_id) {
        return dir;
    }
    if team == 0 { (1.0, 0.0) } else { (-1.0, 0.0) }
}

fn target_point(
    entities: &Actors<'_>,
    caster_pos: Position,
    caster_team: u8,
    caster_id: u32,
    range: f32,
    target: CastTarget,
    tracker: &HeroWireTracker,
) -> (Position, Option<u32>, Option<usize>) {
    match target {
        CastTarget::Point(p) => (p, None, None),
        CastTarget::Entity(tid) => {
            if let Some(tidx) = entities.iter().position(|e| e.id == tid) {
                (entities.position(tidx), Some(tid), Some(tidx))
            } else {
                (caster_pos, Some(tid), None)
            }
        }
        CastTarget::SelfCast => {
            let (ux, uy) =
                unit_dir_or_default(caster_pos, caster_pos, caster_team, tracker, caster_id);
            let step = range.clamp(1.0, 6.0);
            (
                Position {
                    x: caster_pos.x + ux * step,
                    y: caster_pos.y + uy * step,
                },
                None,
                None,
            )
        }
    }
}

#[derive(Clone, Copy)]
struct PendingProjectileFire {
    proj_id: u32,
    profile_word: u32,
    operand: u16,
    kind: ProjectileKind,
    origin: Position,
    aim: Position,
    radius: f32,
    speed: f32,
    target_id: Option<u32>,
}

impl PendingProjectileFire {
    fn for_view(&self, view: &View, source: u32) -> Option<Message> {
        let caster_slot = view.slot(source)?;
        match self.kind {
            ProjectileKind::Directed { .. } => packets::fire_directed(
                self.proj_id,
                self.profile_word,
                self.operand,
                caster_slot,
                self.origin,
                self.aim,
                self.speed,
            ),
            ProjectileKind::Point => packets::fire_point(
                self.proj_id,
                self.profile_word,
                self.operand,
                caster_slot,
                self.aim,
                self.radius,
            ),
            ProjectileKind::Tracked => {
                let target_slot = match self.target_id {
                    Some(id) => view.slot(id)?,
                    None => caster_slot,
                };
                packets::fire_tracked(
                    self.proj_id,
                    self.profile_word,
                    self.operand,
                    caster_slot,
                    target_slot,
                    self.speed,
                )
            }
        }
    }
}

fn project_viewer_messages(
    view: Option<&View>,
    source: u32,
    pending_projectile: &[PendingProjectileFire],
    batch: &[Message],
    needs_zone_gate: bool,
) -> Vec<Message> {
    let mut out = Vec::with_capacity(batch.len() + pending_projectile.len());
    if let Some(view) = view {
        out.extend(
            pending_projectile
                .iter()
                .filter_map(|p| p.for_view(view, source)),
        );
    }
    if needs_zone_gate {
        let knows_source = view.is_some_and(|v| v.knows(source));
        for m in batch {
            if !knows_source
                && matches!(
                    m.known_opcode(),
                    Some(
                        crate::Opcode::CreateZoneOfControl | crate::Opcode::CreateRectZoneOfControl
                    )
                )
            {
                continue;
            }
            out.push(m.clone());
        }
    } else {
        out.extend_from_slice(batch);
    }
    out
}

/// Deliver a cast batch with per-viewer `0x040d`/`0x040e`/`0x040f` scene-slot projection and
/// `0x0421`/`0x0422` source-knowledge gating.
fn deliver_hero_cast_batch(
    room: &mut Room,
    source: u32,
    target: Option<u32>,
    pending_projectile: &[PendingProjectileFire],
    batch: &[Message],
) {
    let needs_zone_gate = batch.iter().any(|m| {
        matches!(
            m.known_opcode(),
            Some(crate::Opcode::CreateZoneOfControl | crate::Opcode::CreateRectZoneOfControl)
        )
    });
    if batch.is_empty() && pending_projectile.is_empty() {
        return;
    }
    let needs_projection = !pending_projectile.is_empty() || needs_zone_gate;
    let caster_idx = room.world.entities.iter().position(|e| e.id == source);
    // Losing sight of the caster must not leave earlier, locally created
    // zones behind. The connection writer emits only registered teardowns.
    let mut hidden_teardowns = None;
    let mut send_hidden_teardowns = |seat: &crate::room::Seat| {
        if let Some(peer) = seat.gameplay_peer() {
            let teardowns = hidden_teardowns.get_or_insert_with(|| {
                batch
                    .iter()
                    .filter(|m| m.is(crate::Opcode::DestroyZoneOfControl))
                    .cloned()
                    .collect::<Vec<_>>()
            });
            if !teardowns.is_empty() {
                peer.send(Delivery::Private(teardowns.clone()));
            }
        }
    };
    if !needs_projection {
        if let Some(idx) = caster_idx
            && let Some(seat) = room.seats.get(idx)
            && (seat.world_actor_written || seat.peers[1].is_some())
            && let Some(peer) = seat.gameplay_peer()
        {
            peer.send(Delivery::Private(batch.to_vec()));
        }
        let mut shared = None;
        for (seat, actor) in room.seats.iter().zip(&room.world.entities) {
            if actor.id == source || !(seat.world_actor_written || seat.peers[1].is_some()) {
                continue;
            }
            let visible = &room.visible[usize::from(actor.team)];
            if !visible.contains(&source) || !target.is_none_or(|id| visible.contains(&id)) {
                send_hidden_teardowns(seat);
                continue;
            }
            if let Some(peer) = seat.gameplay_peer() {
                let team_batch = shared
                    .get_or_insert_with(|| TeamBatch::new(batch.to_vec()))
                    .clone();
                peer.send(Delivery::Team(team_batch));
            }
        }
        room.publish_observers(batch);
        return;
    }

    if let Some(idx) = caster_idx
        && let Some(seat) = room.seats.get(idx)
        && (seat.world_actor_written || seat.peers[1].is_some())
        && let Some(peer) = seat.gameplay_peer()
    {
        let msgs = project_viewer_messages(
            room.scene_views.get(idx),
            source,
            pending_projectile,
            batch,
            needs_zone_gate,
        );
        if !msgs.is_empty() {
            peer.send(Delivery::Private(msgs));
        }
    }
    for (seat_idx, (seat, actor)) in room.seats.iter().zip(&room.world.entities).enumerate() {
        if actor.id == source || !(seat.world_actor_written || seat.peers[1].is_some()) {
            continue;
        }
        let visible = &room.visible[usize::from(actor.team)];
        if !visible.contains(&source) || !target.is_none_or(|id| visible.contains(&id)) {
            send_hidden_teardowns(seat);
            continue;
        }
        if let Some(peer) = seat.gameplay_peer() {
            let msgs = project_viewer_messages(
                room.scene_views.get(seat_idx),
                source,
                pending_projectile,
                batch,
                needs_zone_gate,
            );
            if !msgs.is_empty() {
                peer.send(Delivery::Private(msgs));
            }
        }
    }
    room.project_observer_scenes(|view| {
        let msgs = project_viewer_messages(
            Some(view),
            source,
            pending_projectile,
            batch,
            needs_zone_gate,
        );
        (!msgs.is_empty()).then_some(msgs)
    });
}

/// Deliver a non-empty wire batch to the caster seat, every visible witness seat,
/// and all active authorized observers, respecting visibility and scene-knowledge rules.
pub(super) fn deliver_hero_batch(
    room: &mut Room,
    source: u32,
    target: Option<u32>,
    batch: &[Message],
) {
    deliver_hero_cast_batch(room, source, target, &[], batch);
}

fn with_tracker<R>(room: &mut Room, f: impl FnOnce(&mut HeroWireTracker) -> R) -> Option<R> {
    let tick = room.world.tick;
    let seat0 = room.seats.first_mut()?;
    seat0.native_abilities.kit_wire.maybe_reset_for_tick(tick);
    Some(f(&mut seat0.native_abilities.kit_wire))
}

struct CastParts<'a> {
    projectile: Option<ProjectileWireSpec>,
    zone: Option<ZoneWireSpec>,
    motion: Option<MotionWireSpec>,
    buffs: &'a [BuffWireSpec],
    hit: Option<HitEffectSpec>,
}

#[derive(Clone, Copy)]
struct CastEmitCtx<'a> {
    simulation: Option<halcyon_sim::ProjectileId>,
    achilles_target: Option<u32>,
    caster_id: u32,
    caster_wire: u32,
    caster_type_id: u16,
    caster_team: u8,
    slot: AbilitySlot,
    origin: Position,
    aim: Position,
    dir: (f32, f32),
    target_id: Option<u32>,
    target_idx: Option<usize>,
    ability_id: &'a str,
    tick: u64,
}

struct HitContext {
    caster_wire: u32,
    caster_pos: Position,
    victim_id: u32,
    victim_wire: u32,
    victim_pos: Position,
    hit_pfx_key: u32,
    heal_pfx_key: u32,
    heading_rad: f32,
    tick: u64,
}

fn resolve_cast_parts(spec: &SlotWireSpec, recast_mode: bool) -> CastParts<'_> {
    if recast_mode && let Some(recast) = spec.recast {
        return CastParts {
            projectile: recast.projectile,
            zone: recast.zone,
            motion: recast.motion,
            buffs: recast.buffs,
            hit: recast.hit,
        };
    }
    CastParts {
        projectile: spec.projectile,
        zone: spec.zone,
        motion: spec.motion,
        buffs: spec.buffs,
        hit: spec.hit,
    }
}

fn emit_projectile(
    batch: &mut Vec<Message>,
    tracker: &mut HeroWireTracker,
    ctx: &CastEmitCtx<'_>,
    proj: ProjectileWireSpec,
) -> PendingProjectileFire {
    let proj_id = tracker.alloc_projectile();
    let profile_word = fnv1a_32(ctx.ability_id);
    let operand = hero_projectile_def_idx(ctx.caster_type_id, data_slot(ctx.slot));
    let slot_idx = data_slot(ctx.slot).ordinal() as u8;
    let cast_pfx = EntityTemplate::from_raw(ctx.caster_type_id)
        .and_then(|tpl| {
            hero_ability_pfx(tpl, slot_idx, PfxRole::Projectile)
                .or_else(|| hero_ability_pfx(tpl, slot_idx, PfxRole::Cast))
        })
        .unwrap_or_else(|| archetype_pfx(PfxArchetype::ProjectileLaunch))
        .hash;
    let hit_pfx_key = resolve_pfx_hash(
        ctx.caster_type_id,
        ctx.slot,
        PfxRole::Impact,
        PfxArchetype::StandardImpact,
    );
    let heading_rad = heading_from_dir(ctx.dir);
    let flight_dist = match proj.kind {
        ProjectileKind::Directed {
            returning: true, ..
        } => proj.range * 2.0,
        _ => proj.range,
    };
    let flight_ticks = seconds_to_ticks((flight_dist / proj.speed.max(1.0)).clamp(0.15, 6.0));
    let (piercing, returning) = match proj.kind {
        ProjectileKind::Directed {
            piercing,
            returning,
        } => (piercing, returning),
        ProjectileKind::Point | ProjectileKind::Tracked => (false, false),
    };
    let pending = PendingProjectileFire {
        proj_id,
        profile_word,
        operand,
        kind: proj.kind,
        origin: ctx.origin,
        aim: ctx.aim,
        radius: proj.radius,
        speed: proj.speed,
        target_id: ctx.target_id,
    };
    batch.push(packets::play_pfx(
        cast_pfx,
        ctx.caster_wire,
        ctx.origin,
        packets::LAUNCH_Y,
        heading_rad,
    ));
    tracker.projectiles.push(ActiveProjectile {
        simulation: ctx.simulation,
        achilles_target: ctx.achilles_target,
        id: proj_id,
        caster_id: ctx.caster_id,
        caster_wire: ctx.caster_wire,
        origin: ctx.origin,
        dir: ctx.dir,
        heading_rad,
        range: proj.range,
        end_tick: ctx.tick + flight_ticks,
        piercing,
        returning,
        hit_pfx_key,
        hit_actors: BTreeSet::new(),
        detonated: false,
    });
    pending
}

fn emit_zone(
    batch: &mut Vec<Message>,
    tracker: &mut HeroWireTracker,
    ctx: &CastEmitCtx<'_>,
    zone: ZoneWireSpec,
    linked_projectile: Option<u32>,
) {
    let pos = if zone.self_anchored {
        ctx.origin
    } else {
        ctx.aim
    };
    let (cast_pfx_key, impact_pfx_key) =
        resolve_zone_pfx_hashes(ctx.caster_type_id, ctx.slot, zone.kind);
    let dur_ticks = seconds_to_ticks(zone.seconds);
    let zone_id = tracker.alloc_zone();
    let heading_rad = heading_from_dir(ctx.dir);

    batch.push(packets::play_pfx(
        cast_pfx_key,
        ctx.caster_wire,
        pos,
        packets::GROUND_Y,
        heading_rad,
    ));
    if let Some(m) = packets::zone_create(zone_id, ctx.caster_wire, zone.radius, heading_rad) {
        batch.push(m);
    }
    tracker.zones.push(ActiveZone {
        id: zone_id,
        caster_id: ctx.caster_id,
        caster_wire: ctx.caster_wire,
        slot: ctx.slot,
        pos,
        heading_rad,
        end_tick: ctx.tick + dur_ticks,
        delayed_blast: zone.kind == ZoneKind::DelayedBlast,
        linked_projectile,
        impact_pfx_key,
        is_channel: zone.kind == ZoneKind::ChannelZone,
    });

    if zone.ring_segments > 0 {
        let count = usize::from(zone.ring_segments);
        for i in 0..count {
            let a0 = (i as f32) * std::f32::consts::TAU / (count as f32);
            let a1 = ((i + 1) as f32) * std::f32::consts::TAU / (count as f32);
            let p0 = Position {
                x: pos.x + zone.radius * a0.cos(),
                y: pos.y + zone.radius * a0.sin(),
            };
            let p1 = Position {
                x: pos.x + zone.radius * a1.cos(),
                y: pos.y + zone.radius * a1.sin(),
            };
            let seg_id = tracker.alloc_zone();
            if let Some(m) = packets::zone_rect(seg_id, ctx.caster_wire, p0, p1) {
                batch.push(m);
                tracker.zones.push(ActiveZone {
                    id: seg_id,
                    caster_id: ctx.caster_id,
                    caster_wire: ctx.caster_wire,
                    slot: ctx.slot,
                    pos,
                    heading_rad,
                    end_tick: ctx.tick + dur_ticks,
                    delayed_blast: false,
                    linked_projectile: None,
                    impact_pfx_key,
                    is_channel: false,
                });
            }
        }
    }
}

fn emit_motion(batch: &mut Vec<Message>, ctx: &CastEmitCtx<'_>, motion: MotionWireSpec) {
    let caster_pos = ctx.origin;
    let aim = ctx.aim;
    let dir = ctx.dir;
    let dest = match motion.kind {
        MotionKind::Dash
            if ctx.caster_type_id == EntityTemplate::Alpha.as_raw()
                && ctx.slot == AbilitySlot::B =>
        {
            // on_cast reads the authority's post-release position. Core Charge
            // already placed Alpha at its standoff, so send that endpoint.
            caster_pos
        }
        MotionKind::BackwardHop => Position {
            x: caster_pos.x - dir.0 * motion.range.min(5.0),
            y: caster_pos.y - dir.1 * motion.range.min(5.0),
        },
        MotionKind::Dash | MotionKind::Blink => {
            let d = (aim.x - caster_pos.x).hypot(aim.y - caster_pos.y);
            if d > 0.25 && d <= motion.range + 0.5 {
                aim
            } else {
                Position {
                    x: caster_pos.x + dir.0 * motion.range.min(12.0),
                    y: caster_pos.y + dir.1 * motion.range.min(12.0),
                }
            }
        }
    };
    let heading_rad = heading_between(caster_pos, dest, dir);
    let departure_pfx = resolve_pfx_hash(
        ctx.caster_type_id,
        ctx.slot,
        PfxRole::Cast,
        PfxArchetype::DashTrail,
    );
    batch.push(packets::play_pfx(
        departure_pfx,
        ctx.caster_wire,
        caster_pos,
        packets::GROUND_Y,
        heading_rad,
    ));
    match motion.kind {
        MotionKind::Blink => {
            let arrival_pfx = resolve_pfx_hash(
                ctx.caster_type_id,
                ctx.slot,
                PfxRole::Impact,
                PfxArchetype::DashTrail,
            );
            batch.push(packets::teleport_to(ctx.caster_wire, dest));
            batch.push(packets::play_pfx(
                arrival_pfx,
                ctx.caster_wire,
                dest,
                packets::GROUND_Y,
                heading_rad,
            ));
        }
        MotionKind::Dash | MotionKind::BackwardHop => {
            batch.push(packets::forced_move(
                ctx.caster_wire,
                dest,
                motion.speed,
                ForcedMoveMode::Dash,
            ));
            if motion.bounce_height > 0.0 {
                let dur = (motion.range / motion.speed.max(1.0)).clamp(0.25, 1.0);
                batch.push(packets::actor_bounce(
                    ctx.caster_wire,
                    motion.bounce_height,
                    dur,
                ));
            }
        }
    }
}

const fn buff_kind_definition(kind: BuffKind) -> Option<BuffDefinition> {
    match kind {
        BuffKind::Speed => Some(BuffDefinition::FlatSpeedBoost),
        BuffKind::Stealth => Some(BuffDefinition::Stealth),
        BuffKind::Untargetable => Some(BuffDefinition::Untargetable),
        BuffKind::Stasis => Some(BuffDefinition::Stasis),
        BuffKind::CleanseImmune => Some(BuffDefinition::Cleanse),
        BuffKind::AttackSpeed
        | BuffKind::EmpowerAttacks
        | BuffKind::StatBoost
        | BuffKind::Barrier
        | BuffKind::FortifiedHealth
        | BuffKind::HealOverTime
        | BuffKind::DamageReduction
        | BuffKind::FormSwap => None,
    }
}

fn emit_buffs(
    batch: &mut Vec<Message>,
    tracker: &mut HeroWireTracker,
    ctx: &CastEmitCtx<'_>,
    entities: &Actors<'_>,
    buffs: &[BuffWireSpec],
) {
    for &b in buffs {
        let def = buff_kind_definition(b.kind);
        let dur_ticks = seconds_to_ticks(b.duration);
        let mut recipients: Vec<(u32, u32)> = Vec::new();
        match b.target {
            BuffTarget::SelfCaster => recipients.push((ctx.caster_id, ctx.caster_wire)),
            BuffTarget::AllyOrSelf => {
                if let (Some(tid), Some(tidx)) = (ctx.target_id, ctx.target_idx)
                    && entities[tidx].team == ctx.caster_team
                {
                    recipients.push((tid, u32::from(wire_id(tid))));
                } else {
                    recipients.push((ctx.caster_id, ctx.caster_wire));
                }
            }
            BuffTarget::AllAllies => {
                for e in entities.iter_views() {
                    if e.kind == Kind::Hero && e.team == ctx.caster_team && e.hp() > 0.0 {
                        recipients.push((e.id, u32::from(wire_id(e.id))));
                    }
                }
                if recipients.is_empty() {
                    recipients.push((ctx.caster_id, ctx.caster_wire));
                }
            }
            BuffTarget::EnemyTarget => {
                if let (Some(tid), Some(tidx)) = (ctx.target_id, ctx.target_idx)
                    && entities[tidx].team != ctx.caster_team
                {
                    recipients.push((tid, u32::from(wire_id(tid))));
                }
            }
        }
        for (recv_id, recv_wire) in recipients {
            let instance = def.and_then(|def| {
                let instance = tracker.alloc_buff();
                let applied =
                    packets::apply_buff(recv_wire, ctx.caster_wire, instance, def, b.duration)?;
                batch.push(applied);
                Some(instance)
            });
            let stat_undo =
                b.stat
                    .filter(|_| def.is_none() || instance.is_some())
                    .map(|(stat, delta)| {
                        let native_stat = profiles::to_native_stat(stat);
                        batch.push(packets::attribute_delta(
                            recv_wire,
                            ctx.caster_wire,
                            native_stat,
                            delta,
                        ));
                        (recv_wire, native_stat, -delta)
                    });
            if instance.is_some() || stat_undo.is_some() {
                tracker.buffs.push(ActiveWireBuff {
                    target_id: recv_id,
                    target_wire: recv_wire,
                    instance,
                    expires_tick: ctx.tick + dur_ticks,
                    stat_undo,
                });
            }
            if let Some(fly) = b.flyout
                && let Some(m) =
                    packets::flyout(recv_wire, profiles::to_flyout(fly), ctx.caster_wire)
            {
                batch.push(m);
            }
        }
    }
}

const fn cc_kind_definition(cc: CcKind) -> BuffDefinition {
    match cc {
        CcKind::Stun => BuffDefinition::Stunned,
        CcKind::Root => BuffDefinition::Rooted,
        CcKind::Slow => BuffDefinition::Slow,
        CcKind::Silence => BuffDefinition::Silence,
        CcKind::Fear => BuffDefinition::Fear,
        CcKind::Sleep => BuffDefinition::Sleep,
        CcKind::Taunt => BuffDefinition::Taunt,
        CcKind::MortalWound => BuffDefinition::MortalWound,
        CcKind::Reveal => BuffDefinition::RevealToBestowersTeam,
    }
}

fn apply_hit_effects(
    batch: &mut Vec<Message>,
    tracker: &mut HeroWireTracker,
    ctx: &HitContext,
    hit: HitEffectSpec,
    achilles_impact: bool,
) {
    batch.push(packets::play_pfx(
        ctx.hit_pfx_key,
        ctx.caster_wire,
        ctx.victim_pos,
        packets::LAUNCH_Y,
        ctx.heading_rad,
    ));
    if let Some((cc, secs)) = hit.cc {
        let def = if achilles_impact {
            BuffDefinition::RingoAchillesShotSlow
        } else {
            cc_kind_definition(cc)
        };
        let instance = tracker.alloc_buff();
        if let Some(m) = packets::apply_buff(ctx.victim_wire, ctx.caster_wire, instance, def, secs)
        {
            batch.push(m);
            tracker.buffs.push(ActiveWireBuff {
                target_id: ctx.victim_id,
                target_wire: ctx.victim_wire,
                instance: Some(instance),
                expires_tick: ctx.tick + seconds_to_ticks(secs),
                stat_undo: None,
            });
        }
    }
    if let Some(fly) = hit.flyout
        && let Some(m) = packets::flyout(ctx.victim_wire, profiles::to_flyout(fly), ctx.caster_wire)
    {
        batch.push(m);
    }
    if hit.knockback_dist.abs() > 0.1 {
        let dx = ctx.victim_pos.x - ctx.caster_pos.x;
        let dy = ctx.victim_pos.y - ctx.caster_pos.y;
        let dist = dx.hypot(dy);
        let (ux, uy) = if dist > 1e-3 {
            (dx / dist, dy / dist)
        } else {
            (1.0, 0.0)
        };
        let kb_dest = if hit.knockback_dist > 0.0 {
            Position {
                x: ctx.victim_pos.x + ux * hit.knockback_dist,
                y: ctx.victim_pos.y + uy * hit.knockback_dist,
            }
        } else {
            let pull_mag = (-hit.knockback_dist).min((dist - 1.0).max(0.5));
            Position {
                x: ctx.victim_pos.x - ux * pull_mag,
                y: ctx.victim_pos.y - uy * pull_mag,
            }
        };
        batch.push(packets::forced_move(
            ctx.victim_wire,
            kb_dest,
            24.0,
            ForcedMoveMode::Knockback,
        ));
    }
    if hit.bounce_height > 0.0 {
        batch.push(packets::actor_bounce(
            ctx.victim_wire,
            hit.bounce_height,
            hit.bounce_duration.max(0.4),
        ));
    }
    if hit.heal_pulse {
        batch.push(packets::play_pfx(
            ctx.heal_pfx_key,
            ctx.caster_wire,
            ctx.caster_pos,
            packets::LAUNCH_Y,
            ctx.heading_rad,
        ));
    }
}

fn sync_dual_form_override(
    batch: &mut Vec<Message>,
    tracker: &mut HeroWireTracker,
    actor_id: u32,
    actor_wire: u32,
    type_id: u16,
    current_form: u8,
) -> bool {
    if type_id != 281 {
        return false;
    }
    let prev = *tracker.last_form.get(&actor_id).unwrap_or(&0);
    if prev == current_form {
        return false;
    }
    tracker.last_form.insert(actor_id, current_form);
    if current_form != 0 {
        for (primary, shadow) in [(0u32, 1u32), (2, 3), (4, 5)] {
            batch.push(packets::override_ability(actor_wire, primary, shadow, 0));
        }
    } else {
        for primary in [0u32, 2, 4] {
            batch.push(packets::clear_override(actor_wire, primary));
        }
    }
    true
}

/// Emit the full HeroKit follow-up wire packet batch right after the ability release frame.
pub(super) fn on_cast(
    room: &mut Room,
    idx: usize,
    source: u32,
    slot: AbilitySlot,
    target: CastTarget,
    role: Option<CatalogSlotRole>,
    projectiles: &[halcyon_sim::CastProjectile],
) {
    let Some(actor) = room.world.entities.get_view(idx) else {
        return;
    };
    if actor.type_id == halcyon_data::EntityTemplate::Rona.as_raw()
        && slot == AbilitySlot::C
        && !room.world.rona_whirlwind_active(source)
    {
        on_cancel(room, source);
        return;
    }
    let Some(profile) = hero_wire_profile(actor.type_id) else {
        return;
    };
    let rank = actor.ability_ranks()[sim_slot_idx(slot)];
    if rank == 0 && !(actor.type_id == 281 && slot == AbilitySlot::C) {
        return;
    }
    let mut batch = Vec::new();
    let mut local_tracker = HeroWireTracker::default();
    let tracker = room.seats.first_mut().map_or(&mut local_tracker, |seat0| {
        &mut seat0.native_abilities.kit_wire
    });
    let tick = room.world.tick;
    tracker.maybe_reset_for_tick(tick);

    let new_form = room.world.kit_form(source);
    let prev_form = *tracker.last_form.get(&source).unwrap_or(&0);
    // Malene's C swaps `kit_form` during simulation step; emit cooldown/PFX for the form cast.
    let cast_form = if actor.type_id == 281 && slot == AbilitySlot::C && prev_form != new_form {
        prev_form
    } else {
        new_form
    };
    let slot_spec = profile.slot(data_slot(slot), cast_form);
    let ability_id = ability_id_for_hero_slot(actor.type_id, data_slot(slot), cast_form);
    let cd_seconds = rank_cooldown(
        &room
            .world
            .kit_wire_cooldowns(actor.type_id, slot, cast_form),
        rank,
    );
    let caster_wire = u32::from(wire_id(source));
    let ammo_now = slot_spec
        .has_charges
        .then(|| room.world.kit_ammo(source, slot));
    let primary_selector =
        catalog::primary_selector(actor.type_id, slot).unwrap_or(sim_slot_idx(slot) as u8);
    let range = room
        .world
        .effective_cast_range(source, slot)
        .or_else(|| slot_spec.projectile.map(|p| p.range))
        .or_else(|| slot_spec.motion.map(|m| m.range))
        .unwrap_or(6.0);

    let entities = &room.world.entities;
    let recast_active = matches!(role, Some(CatalogSlotRole::Recast(_)))
        || tracker
            .recasts
            .iter()
            .any(|r| r.caster_id == source && r.slot == slot && r.expires_tick > tick);

    let (aim_pos, tid, tidx) = target_point(
        entities,
        actor.position(),
        actor.team,
        source,
        range,
        target,
        tracker,
    );
    let target_id_for_delivery = tid;
    let dir = unit_dir_or_default(actor.position(), aim_pos, actor.team, tracker, source);
    tracker.last_dir.insert(source, dir);
    tracker.last_pos.insert(source, actor.position());

    let parts = resolve_cast_parts(slot_spec, recast_active);
    let achilles_target = if actor.type_id == EntityTemplate::Ringo.as_raw()
        && slot == AbilitySlot::A
        && room.world.uses_standard_blitz_basic_attack_phases()
    {
        tid
    } else {
        None
    };
    let cast_ctx = CastEmitCtx {
        simulation: None,
        achilles_target,
        caster_id: source,
        caster_wire,
        caster_type_id: actor.type_id,
        caster_team: actor.team,
        slot,
        origin: actor.position(),
        aim: aim_pos,
        dir,
        target_id: tid,
        target_idx: tidx,
        ability_id,
        tick,
    };

    let mut pending_projectiles = Vec::new();
    if let Some(spec) = parts.projectile {
        if projectiles.is_empty() {
            pending_projectiles.push(emit_projectile(&mut batch, tracker, &cast_ctx, spec));
        } else {
            for shot in projectiles {
                let mut ctx = CastEmitCtx {
                    simulation: Some(shot.id),
                    ..cast_ctx
                };
                match shot.target {
                    CastTarget::Point(aim) => {
                        ctx.aim = aim;
                        ctx.dir =
                            unit_dir_or_default(ctx.origin, aim, ctx.caster_team, tracker, source);
                    }
                    CastTarget::Entity(id) => ctx.target_id = Some(id),
                    CastTarget::SelfCast => {}
                }
                pending_projectiles.push(emit_projectile(&mut batch, tracker, &ctx, spec));
            }
        }
    }
    let linked_proj = pending_projectiles
        .first()
        .filter(|_| projectiles.is_empty())
        .map(|p| p.proj_id);

    if let Some(zone) = parts.zone {
        if recast_active {
            // Close superseded zone on recast detonation (e.g., Lyra A2 / Warhawk B2).
            let mut kept = Vec::with_capacity(tracker.zones.len());
            for z in tracker.zones.drain(..) {
                if z.caster_id == source && z.slot == slot && !z.delayed_blast {
                    if let Some(m) = packets::zone_destroy(z.id) {
                        batch.push(m);
                    }
                } else {
                    kept.push(z);
                }
            }
            tracker.zones = kept;
        }
        emit_zone(&mut batch, tracker, &cast_ctx, zone, linked_proj);
    } else if slot_spec.ability_id == "Ability__Silvernail__A" {
        let stake_pfx = resolve_pfx_hash(
            actor.type_id,
            slot,
            PfxRole::Trap,
            PfxArchetype::TrapTrigger,
        );
        batch.push(packets::play_pfx(
            stake_pfx,
            caster_wire,
            aim_pos,
            packets::GROUND_Y,
            heading_from_dir(dir),
        ));
    }

    if let Some(motion) = parts.motion {
        emit_motion(&mut batch, &cast_ctx, motion);
    }

    let buff_visual_cast = matches!(
        (EntityTemplate::from_raw(actor.type_id), slot),
        (Some(EntityTemplate::Sayoc), AbilitySlot::B)
            | (Some(EntityTemplate::Flicker), AbilitySlot::C)
            | (Some(EntityTemplate::Rona), AbilitySlot::C)
    );
    if !buff_visual_cast
        && parts.projectile.is_none()
        && parts.zone.is_none()
        && parts.motion.is_none()
    {
        let cast_pfx = resolve_pfx_hash(
            actor.type_id,
            slot,
            PfxRole::Cast,
            PfxArchetype::StandardImpact,
        );
        batch.push(packets::play_pfx(
            cast_pfx,
            caster_wire,
            if target == CastTarget::SelfCast {
                cast_ctx.origin
            } else {
                aim_pos
            },
            packets::GROUND_Y,
            heading_from_dir(dir),
        ));
    }

    emit_buffs(&mut batch, tracker, &cast_ctx, entities, parts.buffs);

    let mut hit_targets = BTreeSet::new();
    if let Some(hit) = parts.hit {
        let hit_pfx_key = resolve_pfx_hash(
            actor.type_id,
            slot,
            PfxRole::Impact,
            hit_fallback_archetype(hit),
        );
        let heal_pfx_key =
            resolve_pfx_hash(actor.type_id, slot, PfxRole::Buff, PfxArchetype::HealPulse);
        let heading_rad = heading_from_dir(dir);
        if let (Some(enemy_id), Some(enemy_idx)) = (tid, tidx)
            && entities[enemy_idx].team != actor.team
            && achilles_target.is_none()
            && projectiles.is_empty()
        {
            let enemy_pos = entities.position(enemy_idx);
            let hit_ctx = HitContext {
                caster_wire,
                caster_pos: actor.position(),
                victim_id: enemy_id,
                victim_wire: u32::from(wire_id(enemy_id)),
                victim_pos: enemy_pos,
                hit_pfx_key,
                heal_pfx_key,
                heading_rad,
                tick,
            };
            apply_hit_effects(&mut batch, tracker, &hit_ctx, hit, false);
            hit_targets.insert(enemy_id);
        }
        let win_ticks =
            if slot_spec.is_channel || parts.zone.is_some() || parts.projectile.is_some() {
                seconds_to_ticks(2.5)
            } else {
                seconds_to_ticks(0.6)
            };
        tracker.hit_windows.push(ActiveHitWindow {
            projectiles: projectiles.iter().map(|p| p.id).collect(),
            achilles_target,
            caster_id: source,
            caster_wire,
            hit,
            hit_pfx_key,
            heal_pfx_key,
            expires_tick: tick + win_ticks,
            hit_targets,
        });
    }

    // Handle Recast override lifecycle vs cooldown emission.
    if recast_active {
        if let Some(pos) = tracker
            .recasts
            .iter()
            .position(|r| r.caster_id == source && r.slot == slot)
        {
            let rec = tracker.recasts.remove(pos);
            batch.push(packets::clear_override(
                caster_wire,
                u32::from(rec.primary_selector),
            ));
        }
        batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(ability_id),
            cd_seconds,
            CooldownMode::Set,
        ));
    } else if let Some(rec) = slot_spec.recast {
        batch.push(packets::override_ability(
            caster_wire,
            u32::from(primary_selector),
            u32::from(rec.override_selector),
            0,
        ));
        tracker.recasts.push(ActiveRecast {
            caster_id: source,
            caster_wire,
            slot,
            primary_selector,
            ability_id,
            cd_seconds,
            cd_on_recast: rec.cd_on_recast,
            expires_tick: tick + seconds_to_ticks(rec.window_seconds),
        });
        if !rec.cd_on_recast {
            batch.push(packets::modify_cooldown(
                caster_wire,
                fnv1a_32(ability_id),
                cd_seconds,
                CooldownMode::Set,
            ));
        }
    } else {
        batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(ability_id),
            cd_seconds,
            CooldownMode::Set,
        ));
    }

    for &reset_slot in slot_spec.resets_slots {
        let reset_id = ability_id_for_hero_slot(actor.type_id, reset_slot, new_form);
        batch.push(packets::modify_cooldown(
            caster_wire,
            fnv1a_32(reset_id),
            0.0,
            CooldownMode::Set,
        ));
    }

    let observed_resets: &[AbilitySlot] =
        match (halcyon_data::EntityTemplate::from_raw(actor.type_id), slot) {
            (Some(halcyon_data::EntityTemplate::Caine), AbilitySlot::B) => {
                &[AbilitySlot::A, AbilitySlot::C]
            }
            (Some(halcyon_data::EntityTemplate::Kinetic), AbilitySlot::B) => &[AbilitySlot::A],
            _ => &[],
        };
    if !observed_resets.is_empty()
        && let Some(cooldowns) = room.world.actor_cooldowns(source)
    {
        for &reset in observed_resets {
            if cooldowns[sim_slot_idx(reset)] == tick {
                let ability = ability_id_for_hero_slot(actor.type_id, data_slot(reset), new_form);
                batch.push(packets::modify_cooldown(
                    caster_wire,
                    fnv1a_32(ability),
                    0.,
                    CooldownMode::Set,
                ));
            }
        }
    }

    if let Some(ammo) = ammo_now {
        tracker
            .last_ammo
            .insert((source, sim_slot_idx(slot) as u8), ammo);
        batch.push(packets::modify_charges(
            caster_wire,
            u32::from(primary_selector),
            u32::from(ammo),
        ));
    }

    sync_dual_form_override(
        &mut batch,
        tracker,
        source,
        caster_wire,
        actor.type_id,
        new_form,
    );

    if actor.type_id != halcyon_data::EntityTemplate::Rona.as_raw()
        && (slot == AbilitySlot::C || actor.energy() < actor.max_energy())
    {
        batch.push(packets::resource_set(
            caster_wire,
            halcyon_protocol::ActorResource::SecondaryResource,
            actor.energy(),
        ));
    }

    deliver_hero_cast_batch(
        room,
        source,
        target_id_for_delivery,
        &pending_projectiles,
        &batch,
    );
}

/// Handle explicit player cast/channel cancellation (`0x0414`).
pub(crate) fn on_cancel(room: &mut Room, caster_id: u32) {
    let cancelled_whirlwind = room.world.cancel_rona_whirlwind(caster_id);
    let mut batch = Vec::new();
    let caster_wire = u32::from(wire_id(caster_id));
    let whirlwind_tail = room.world.rona_whirlwind_buffs(caster_id);
    with_tracker(room, |tracker| {
        if cancelled_whirlwind {
            sync_rona_whirlwind(tracker, &mut batch, caster_id, whirlwind_tail);
        }
        let mut keep_recasts = Vec::with_capacity(tracker.recasts.len());
        for rec in tracker.recasts.drain(..) {
            if rec.caster_id == caster_id {
                batch.push(packets::clear_override(
                    caster_wire,
                    u32::from(rec.primary_selector),
                ));
                if rec.cd_on_recast {
                    batch.push(packets::modify_cooldown(
                        caster_wire,
                        fnv1a_32(rec.ability_id),
                        rec.cd_seconds,
                        CooldownMode::Set,
                    ));
                }
            } else {
                keep_recasts.push(rec);
            }
        }
        tracker.recasts = keep_recasts;

        let mut keep_zones = Vec::with_capacity(tracker.zones.len());
        for z in tracker.zones.drain(..) {
            if z.caster_id == caster_id && z.is_channel {
                if let Some(m) = packets::zone_destroy(z.id) {
                    batch.push(m);
                }
            } else {
                keep_zones.push(z);
            }
        }
        tracker.zones = keep_zones;
    });
    deliver_hero_batch(room, caster_id, None, &batch);
}

/// Emit hit PFX, projectile detonation, CC/knockbacks, heal PFX, and death cleanup
/// driven by simulation `Damage`, `Heal`, `Move`, and `Death` events.
pub(crate) fn on_combat_event(room: &mut Room, event: &Event) {
    let tick = room.world.tick;
    match *event {
        Event::Lifecycle(LifecycleEvent::Move { id, position }) => {
            with_tracker(room, |tracker| {
                if let Some(prev) = tracker.last_pos.insert(id, position) {
                    let dx = position.x - prev.x;
                    let dy = position.y - prev.y;
                    let d = dx.hypot(dy);
                    if d > 1e-3 {
                        tracker.last_dir.insert(id, (dx / d, dy / d));
                    }
                }
            });
        }
        Event::Combat(CombatEvent::ProjectileEnded {
            projectile,
            source,
            position,
            target,
            ..
        }) => {
            let mut batch = Vec::new();
            with_tracker(room, |tracker| {
                tracker.hit_windows.retain_mut(|w| {
                    if w.projectiles.is_empty() {
                        return true;
                    }
                    w.projectiles.retain(|id| *id != projectile);
                    !w.projectiles.is_empty()
                });
                if let Some(index) = tracker
                    .projectiles
                    .iter()
                    .position(|p| p.simulation == Some(projectile))
                {
                    let p = tracker.projectiles.remove(index);
                    if !p.detonated
                        && let Some(m) = packets::detonate_projectile(
                            p.id,
                            position.unwrap_or(p.origin),
                            packets::LAUNCH_Y,
                            u8::from(!p.returning),
                        )
                    {
                        batch.push(m);
                    }
                }
            });
            deliver_hero_batch(room, source, target, &batch);
        }
        Event::Combat(CombatEvent::Damage {
            source,
            target,
            effect,
            projectile,
            ..
        }) => {
            let achilles = effect == ImpactEffect::RingoAchillesShot;
            // The ordinary 89 projectile from the same caster must not
            // detonate an in-flight Achilles 93 or apply its slow.
            let matches_impact = |bound: Option<u32>| match bound {
                Some(aim) => achilles && aim == target,
                None => !achilles,
            };
            let Some(src_ent) = room.world.entities.iter_views().find(|e| e.id == source) else {
                return;
            };
            let Some(tgt_ent) = room.world.entities.iter_views().find(|e| e.id == target) else {
                return;
            };
            if src_ent.team == tgt_ent.team {
                return;
            }
            let target_wire = u32::from(wire_id(target));
            let source_pos = src_ent.position();
            let target_pos = tgt_ent.position();
            let target_alive = tgt_ent.hp() > 0.;
            let mut batch = Vec::new();
            with_tracker(room, |tracker| {
                for proj in &mut tracker.projectiles {
                    if proj.caster_id == source
                        && proj.simulation == projectile
                        && matches_impact(proj.achilles_target)
                        && !proj.detonated
                        && !proj.hit_actors.contains(&target)
                    {
                        proj.hit_actors.insert(target);
                        batch.push(packets::play_pfx(
                            proj.hit_pfx_key,
                            proj.caster_wire,
                            target_pos,
                            packets::LAUNCH_Y,
                            proj.heading_rad,
                        ));
                        if proj.simulation.is_none() && !proj.piercing {
                            proj.detonated = true;
                            if let Some(m) = packets::detonate_projectile(
                                proj.id,
                                target_pos,
                                packets::LAUNCH_Y,
                                1,
                            ) {
                                batch.push(m);
                            }
                        }
                        break;
                    }
                }
                let mut windows = std::mem::take(&mut tracker.hit_windows);
                let impact_heading = heading_between(source_pos, target_pos, (1.0, 0.0));
                for win in &mut windows {
                    if win.caster_id == source
                        && projectile.map_or(win.projectiles.is_empty(), |id| {
                            win.projectiles.contains(&id)
                        })
                        && matches_impact(win.achilles_target)
                        && (!win.projectiles.is_empty() || win.expires_tick >= tick)
                        && !win.hit_targets.contains(&target)
                    {
                        win.hit_targets.insert(target);
                        let hit_ctx = HitContext {
                            caster_wire: win.caster_wire,
                            caster_pos: source_pos,
                            victim_id: target,
                            victim_wire: target_wire,
                            victim_pos: target_pos,
                            hit_pfx_key: win.hit_pfx_key,
                            heal_pfx_key: win.heal_pfx_key,
                            heading_rad: impact_heading,
                            tick,
                        };
                        if !achilles || target_alive {
                            apply_hit_effects(&mut batch, tracker, &hit_ctx, win.hit, achilles);
                        }
                        break;
                    }
                }
                tracker.hit_windows = windows;
            });
            deliver_hero_batch(room, source, Some(target), &batch);
        }
        Event::Combat(CombatEvent::Heal {
            source,
            target,
            amount,
            ..
        }) => {
            if amount < 1.0 {
                return;
            }
            let Some(tgt_ent) = room.world.entities.iter_views().find(|e| e.id == target) else {
                return;
            };
            let heading_rad = room
                .world
                .entities
                .iter_views()
                .find(|e| e.id == source)
                .map_or(0.0, |src| {
                    heading_between(src.position(), tgt_ent.position(), (1.0, 0.0))
                });
            let src_wire = u32::from(wire_id(source));
            let heal_pfx = archetype_pfx(PfxArchetype::HealPulse).hash;
            let m = packets::play_pfx(
                heal_pfx,
                src_wire,
                tgt_ent.position(),
                packets::LAUNCH_Y,
                heading_rad,
            );
            deliver_hero_batch(room, source, Some(target), &[m]);
        }
        Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
            let mut batch = Vec::new();
            with_tracker(room, |tracker| {
                let mut keep_buffs = Vec::with_capacity(tracker.buffs.len());
                for b in tracker.buffs.drain(..) {
                    if b.target_id == id {
                        if let Some(instance) = b.instance
                            && let Some(m) = packets::end_buff(b.target_wire, instance, false)
                        {
                            batch.push(m);
                        }
                        if let Some((actor, stat, delta)) = b.stat_undo {
                            batch.push(packets::attribute_delta(actor, actor, stat, delta));
                        }
                    } else {
                        keep_buffs.push(b);
                    }
                }
                tracker.buffs = keep_buffs;

                let mut keep_zones = Vec::with_capacity(tracker.zones.len());
                for z in tracker.zones.drain(..) {
                    if z.caster_id == id && z.is_channel {
                        if let Some(m) = packets::zone_destroy(z.id) {
                            batch.push(m);
                        }
                    } else {
                        keep_zones.push(z);
                    }
                }
                tracker.zones = keep_zones;

                let mut keep_recasts = Vec::with_capacity(tracker.recasts.len());
                for r in tracker.recasts.drain(..) {
                    if r.caster_id == id {
                        batch.push(packets::clear_override(
                            r.caster_wire,
                            u32::from(r.primary_selector),
                        ));
                    } else {
                        keep_recasts.push(r);
                    }
                }
                tracker.recasts = keep_recasts;
            });
            deliver_hero_batch(room, id, None, &batch);
        }
        _ => {}
    }
}

fn sync_rona_whirlwind(
    tracker: &mut HeroWireTracker,
    batch: &mut Vec<Message>,
    id: u32,
    state: Option<(u32, Option<f32>)>,
) {
    let wire = u32::from(wire_id(id));
    let Some((stacks, tail)) = state else {
        if let Some(previous) = tracker.rona_whirlwinds.remove(&id)
            && previous.channeling
        {
            batch.extend(packets::end_buff(wire, previous.whirlwind, false));
            batch.extend(packets::end_buff(wire, previous.fortification, false));
        }
        return;
    };
    if !tracker.rona_whirlwinds.contains_key(&id) {
        let whirlwind = tracker.alloc_buff();
        let fortification = tracker.alloc_buff();
        if tail.is_none() {
            batch.extend(packets::apply_buff(
                wire,
                wire,
                whirlwind,
                BuffDefinition::RonaWhirlwind,
                -1.0,
            ));
        }
        batch.extend(packets::apply_buff(
            wire,
            wire,
            fortification,
            BuffDefinition::RonaWhirlwindFortification,
            tail.unwrap_or(-1.0),
        ));
        tracker.rona_whirlwinds.insert(
            id,
            RonaWhirlwindWire {
                whirlwind,
                fortification,
                stacks: 1,
                channeling: tail.is_none(),
            },
        );
    }
    let previous = tracker.rona_whirlwinds.get_mut(&id).unwrap();
    if stacks != previous.stacks {
        previous.stacks = stacks;
        batch.extend(
            BuffStack {
                target: wire,
                instance: previous.fortification,
                count: stacks,
                suffix: &[],
            }
            .to_message()
            .ok(),
        );
    }
    if previous.channeling
        && let Some(secs) = tail
    {
        previous.channeling = false;
        batch.extend(packets::end_buff(wire, previous.whirlwind, false));
        batch.extend(
            BuffMutation {
                target: wire,
                instance: previous.fortification,
                change: BuffChange::Duration(secs),
                padding: &[],
            }
            .to_message()
            .ok(),
        );
    }
}

fn collect_rona_whirlwinds(
    world: &halcyon_sim::World,
    tracker: &mut HeroWireTracker,
    batches: &mut BTreeMap<u32, Vec<Message>>,
) {
    for actor in world
        .entities
        .iter_views()
        .filter(|actor| actor.type_id == EntityTemplate::Rona.as_raw())
    {
        let state = world.rona_whirlwind_buffs(actor.id);
        if state.is_some() || tracker.rona_whirlwinds.contains_key(&actor.id) {
            sync_rona_whirlwind(
                tracker,
                batches.entry(actor.id).or_default(),
                actor.id,
                state,
            );
        }
    }
}

/// Casual ARAL uses its own ability publisher. Only Red Mist uses this tracker there.
pub(super) fn publish_rona_whirlwinds(room: &mut Room) {
    let Some(seat) = room.seats.first_mut() else {
        return;
    };
    let mut batches = BTreeMap::new();
    let tracker = &mut seat.native_abilities.kit_wire;
    tracker.maybe_reset_for_tick(room.world.tick);
    collect_rona_whirlwinds(&room.world, tracker, &mut batches);
    for (source, batch) in batches {
        deliver_hero_batch(room, source, None, &batch);
    }
}

/// Restore a visible Rona's active Red Mist buffs for a fresh viewer snapshot.
///
/// Mirrors `sync_rona_whirlwind`'s live emission using the tracker's stable instances so a
/// reconnecting seat re-declares the hero first and then re-applies the channeling whirlwind,
/// the fortification tail with its remaining time, and the current stack count. Expired or
/// cancelled channels restore nothing, and hidden Rona heroes never reach this call.
pub(crate) fn rona_whirlwind_opening(room: &Room, hero: u32, batch: &mut Vec<Message>) {
    let Some((stacks, tail)) = room.world.rona_whirlwind_buffs(hero) else {
        return;
    };
    let Some(active) = room
        .seats
        .first()
        .and_then(|seat| seat.native_abilities.kit_wire.rona_whirlwinds.get(&hero))
    else {
        return;
    };
    let wire = u32::from(wire_id(hero));
    if active.channeling
        && let Some(m) = packets::apply_buff(
            wire,
            wire,
            active.whirlwind,
            BuffDefinition::RonaWhirlwind,
            -1.0,
        )
    {
        batch.push(m);
    }
    if let Some(m) = packets::apply_buff(
        wire,
        wire,
        active.fortification,
        BuffDefinition::RonaWhirlwindFortification,
        tail.unwrap_or(-1.0),
    ) {
        batch.push(m);
    }
    if let Ok(m) = (BuffStack {
        target: wire,
        instance: active.fortification,
        count: stacks,
        suffix: &[],
    })
    .to_message()
    {
        batch.push(m);
    }
}

/// Expire timed projectiles/zones/blasts/buffs/recasts and synchronize form/ammo/resource deltas.
pub(crate) fn end_of_tick(room: &mut Room) {
    if room.seats.is_empty() {
        return;
    }
    let tick = room.world.tick;
    let entities = &room.world.entities;
    let forms: Vec<(u32, u8)> = entities
        .iter_views()
        .filter(|e| e.kind == Kind::Hero && e.type_id == 281)
        .map(|e| (e.id, room.world.kit_form(e.id)))
        .collect();

    let mut ammo_snapshots: Vec<(u32, u8, u8, u8)> = Vec::new();
    for e in entities.iter_views() {
        if e.kind != Kind::Hero {
            continue;
        }
        let Some(profile) = hero_wire_profile(e.type_id) else {
            continue;
        };
        for slot in ALL_SLOTS {
            if profile.slot(data_slot(slot), 0).has_charges
                && let Some(sel) = catalog::primary_selector(e.type_id, slot)
            {
                ammo_snapshots.push((
                    e.id,
                    sim_slot_idx(slot) as u8,
                    sel,
                    room.world.kit_ammo(e.id, slot),
                ));
            }
        }
    }

    let mut per_source_batches: BTreeMap<u32, Vec<Message>> = BTreeMap::new();
    let tracker = &mut room.seats[0].native_abilities.kit_wire;
    tracker.maybe_reset_for_tick(tick);
    {
        // 1. Projectiles reaching end of flight or return to caster.
        let mut keep_proj = Vec::with_capacity(tracker.projectiles.len());
        for p in tracker.projectiles.drain(..) {
            if p.simulation.is_none() && p.end_tick <= tick {
                if !p.detonated {
                    let end_pos = if p.returning {
                        entities
                            .iter_views()
                            .find(|e| e.id == p.caster_id)
                            .map_or(p.origin, |e| e.position())
                    } else {
                        Position {
                            x: p.origin.x + p.dir.0 * p.range,
                            y: p.origin.y + p.dir.1 * p.range,
                        }
                    };
                    if let Some(m) = packets::detonate_projectile(
                        p.id,
                        end_pos,
                        packets::LAUNCH_Y,
                        u8::from(!p.returning),
                    ) {
                        per_source_batches.entry(p.caster_id).or_default().push(m);
                    }
                }
            } else {
                keep_proj.push(p);
            }
        }
        tracker.projectiles = keep_proj;

        // 2. Ground zones / delayed blasts / ring arenas / traps expiring.
        let mut detonated_proj_ids = Vec::new();
        let mut keep_zones = Vec::with_capacity(tracker.zones.len());
        for z in tracker.zones.drain(..) {
            if z.end_tick <= tick {
                let batch = per_source_batches.entry(z.caster_id).or_default();
                if z.delayed_blast {
                    batch.push(packets::play_pfx(
                        z.impact_pfx_key,
                        z.caster_wire,
                        z.pos,
                        packets::GROUND_Y,
                        z.heading_rad,
                    ));
                    if let Some(proj_id) = z.linked_projectile {
                        if let Some(m) =
                            packets::detonate_projectile(proj_id, z.pos, packets::GROUND_Y, 1)
                        {
                            batch.push(m);
                        }
                        detonated_proj_ids.push(proj_id);
                    }
                }
                if let Some(m) = packets::zone_destroy(z.id) {
                    batch.push(m);
                }
            } else {
                keep_zones.push(z);
            }
        }
        tracker.zones = keep_zones;
        for proj in &mut tracker.projectiles {
            if detonated_proj_ids.contains(&proj.id) {
                proj.detonated = true;
            }
        }

        // 3. Timed buff timeouts and temporary stat reversions.
        let mut keep_buffs = Vec::with_capacity(tracker.buffs.len());
        for b in tracker.buffs.drain(..) {
            if b.expires_tick <= tick {
                let batch = per_source_batches.entry(b.target_id).or_default();
                if let Some(instance) = b.instance
                    && let Some(m) = packets::end_buff(b.target_wire, instance, true)
                {
                    batch.push(m);
                }
                if let Some((actor, stat, delta)) = b.stat_undo {
                    batch.push(packets::attribute_delta(actor, actor, stat, delta));
                }
            } else {
                keep_buffs.push(b);
            }
        }
        tracker.buffs = keep_buffs;
        collect_rona_whirlwinds(&room.world, tracker, &mut per_source_batches);

        // 4. Recast window expirations.
        let mut keep_recasts = Vec::with_capacity(tracker.recasts.len());
        for rec in tracker.recasts.drain(..) {
            if rec.expires_tick <= tick {
                let batch = per_source_batches.entry(rec.caster_id).or_default();
                batch.push(packets::clear_override(
                    rec.caster_wire,
                    u32::from(rec.primary_selector),
                ));
                if rec.cd_on_recast {
                    batch.push(packets::modify_cooldown(
                        rec.caster_wire,
                        fnv1a_32(rec.ability_id),
                        rec.cd_seconds,
                        CooldownMode::Set,
                    ));
                }
            } else {
                keep_recasts.push(rec);
            }
        }
        tracker.recasts = keep_recasts;

        // 5. Prune expired hit windows.
        tracker
            .hit_windows
            .retain(|w| !w.projectiles.is_empty() || w.expires_tick >= tick);

        // 6. Malene dual-form transitions.
        for (actor_id, form) in forms {
            let actor_wire = u32::from(wire_id(actor_id));
            let batch = per_source_batches.entry(actor_id).or_default();
            sync_dual_form_override(batch, tracker, actor_id, actor_wire, 281, form);
        }

        // 7. Ability charge / ammo deltas (regen ticks, etc.).
        for (actor_id, slot_idx, sel, ammo) in ammo_snapshots {
            if let Some(&prev) = tracker.last_ammo.get(&(actor_id, slot_idx)) {
                if prev != ammo {
                    tracker.last_ammo.insert((actor_id, slot_idx), ammo);
                    let actor_wire = u32::from(wire_id(actor_id));
                    per_source_batches
                        .entry(actor_id)
                        .or_default()
                        .push(packets::modify_charges(
                            actor_wire,
                            u32::from(sel),
                            u32::from(ammo),
                        ));
                }
            } else {
                tracker.last_ammo.insert((actor_id, slot_idx), ammo);
            }
        }
    }

    stealth::sync(room);
    for (source, batch) in per_source_batches {
        deliver_hero_batch(room, source, None, &batch);
    }
}
