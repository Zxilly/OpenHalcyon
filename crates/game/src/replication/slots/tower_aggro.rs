//! Each receiver can refer only to slots declared on its own native scene.
use halcyon_data::EntityTemplate;
use std::collections::HashMap;

use halcyon_protocol::{Message, PlayTargetAbilityBody, TowerAggro};
use halcyon_sim::{ActorView, Kind, World};

use super::{actor_slots, point_move};
use crate::modes::{aral, fold_blitz};
use crate::replication::{Batch, messages, mirror::ClientActorMirror};
use crate::{Pick, Room};

mod rotation;

/// Closed vocabulary for turret `0x0415 PlayTargetAbility` slots verified across all 12
/// turret templates in OBB CFF0 (`#292`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurretAbilitySelector {
    DefaultAttack = 0,
    RotateTowardsTarget = 1,
    StopRotatingToTarget = 2,
    Idle = 3,
}

impl TurretAbilitySelector {
    pub(crate) const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::DefaultAttack),
            1 => Some(Self::RotateTowardsTarget),
            2 => Some(Self::StopRotatingToTarget),
            3 => Some(Self::Idle),
            _ => None,
        }
    }
}

/// Encodes `0x0415(turret, target, 1 RotateTowardsTarget)` for turret barrel tracking.
pub(crate) fn rotate_towards_target_message(tower_id: u32, target_id: u32) -> Option<Message> {
    let tower_wire = messages::wire_id(tower_id);
    let target_wire = messages::wire_id(target_id);
    if tower_wire == u16::MAX || target_wire == u16::MAX || tower_wire == target_wire {
        return None;
    }
    Some(Message::ability_target_used(
        u32::from(tower_wire),
        u32::from(target_wire),
        TurretAbilitySelector::RotateTowardsTarget as u8,
    ))
}

/// Returns `true` for turret rotation/idle `0x0415` records (`selector = 1/2/3`) so `.vgr`
/// replay recording preserves official turret barrel orientation state.
pub(crate) fn recordable_turret_rotation(message: &Message) -> bool {
    if !message.is(crate::Opcode::PlayTargetAbility) {
        return false;
    }
    let Ok(body) = PlayTargetAbilityBody::read_exact(&message.body) else {
        return false;
    };
    if !(2000..65535).contains(&body.actor) {
        return false;
    }
    match TurretAbilitySelector::from_raw(body.selector) {
        Some(TurretAbilitySelector::RotateTowardsTarget) => {
            (1500..65535).contains(&body.target) && body.actor != body.target
        }
        Some(TurretAbilitySelector::StopRotatingToTarget | TurretAbilitySelector::Idle) => {
            body.target == body.actor
        }
        _ => false,
    }
}

// Hero ids start at one in both the six-seat and ten-seat maps. A missing
// slot must not turn a visibility-filtered grant into a public update.
const HERO_SEATS: usize = halcyon_protocol::ce::KnownQueue::SoloBots.hero_seats();
pub(crate) type HeroWitnesses<T> = [T; HERO_SEATS];

pub(crate) fn hero_index(actor: u32) -> Option<usize> {
    let index = actor.checked_sub(1)? as usize;
    (index < HERO_SEATS).then_some(index)
}

#[derive(Default)]
pub(crate) struct View {
    pub(crate) mirror: ClientActorMirror,
    pub(crate) guard_links: aral::guard::State,
    pub(crate) bonesaw: aral::bonesaw::State,
    pub(crate) aral_wounds: std::collections::BTreeSet<u32>,
    pub(crate) aral_attack_items: aral::attack_items::State,
    pub(crate) aral_clockwork: std::collections::BTreeMap<u32, u32>,
    pub(crate) aral_atlas: std::collections::BTreeMap<u32, [f32; 2]>,
    pub(crate) aral_defenses: std::collections::BTreeMap<(u32, halcyon_sim::DefensiveItem), u32>,
    pub(crate) aral_slows: std::collections::BTreeMap<(u32, u32, halcyon_sim::ItemSlow), u32>,
    // A catch names the simulation flight; 0410 names its original 040F.
    pub(crate) chakrams: std::collections::BTreeMap<(u32, u32), u32>,
    pub(crate) infusion_effects: HeroWitnesses<aral::item_actions::InfusionWitness>,
    pub(crate) reflex_effects: HeroWitnesses<Option<u32>>,
    /// Last animation instance granted to this viewer, independent of current sight.
    pub(crate) emote_taunts: HeroWitnesses<Option<u32>>,
    pub(crate) aral_stuns: aral::stun::Witnesses,
    pub(crate) aral_shop: aral::shop::State,
    pub(crate) ringo_effects: [Option<u32>; 6],
    pub(crate) shop_base_declared: bool,
    pub(crate) shop_river_declared: bool,
    pub(crate) shop_can_icon_sent: bool,
    pub(crate) shop_allow_active_instance: Option<crate::modes::scene::ShopGrant>,
    pub(crate) rise_shop_refresh: HashMap<u32, crate::modes::scene::rise_shop::ShopVisit>,
    pub(crate) rise_shop_respawns: HashMap<u32, crate::modes::scene::rise_shop::BaseRespawn>,
    actors: HashMap<u32, u8>,
    slots: HashMap<u8, u32>,
    previous: HashMap<u32, TowerState>,
    lane_paths: HashMap<u8, LanePath>,
    pub(crate) movement: point_move::Tracker,
    spawn_visibility: HashMap<u8, aral::spawn::InitialVisibility>,
    pub(crate) caine_ammo: HeroWitnesses<crate::replication::caine::Ammo>,
    pub(crate) caine_markers: Vec<halcyon_sim::CaineMarker>,
    pub(crate) point_flights: HashMap<u32, crate::abilities::hero_wire::point_flights::Flight>,
    observed_projectiles: HashMap<halcyon_sim::ProjectileId, u64>,
}

#[derive(Clone, Copy, Default)]
struct TowerState {
    // Actor identity distinguishes two successive occupants of a recycled slot.
    target: Option<(u32, u8)>,
    clear_at: Option<u64>,
    idle_until: u64,
}

struct LanePath {
    actor: u32,
    destination: halcyon_sim::Position,
    tick: u64,
    pursuit: bool,
}

impl View {
    pub(crate) fn remember_projectile(&mut self, id: halcyon_sim::ProjectileId, generation: u64) {
        self.observed_projectiles.insert(id, generation);
    }

    pub(crate) fn saw_projectile(&self, id: halcyon_sim::ProjectileId, generation: u64) -> bool {
        self.observed_projectiles.get(&id) == Some(&generation)
    }

    pub(crate) fn forget_projectile(&mut self, id: halcyon_sim::ProjectileId) {
        self.observed_projectiles.remove(&id);
    }

    pub fn slot(&self, id: u32) -> Option<u8> {
        self.actors.get(&id).copied()
    }
    fn forget_hero_effects(&mut self, id: u32) {
        if let Some(index) = hero_index(id) {
            self.caine_ammo[index] = Default::default();
            self.infusion_effects[index] = Default::default();
            self.reflex_effects[index] = None;
            self.emote_taunts[index] = None;
        }
    }
    pub(crate) fn release_effect(&mut self, id: u32) -> bool {
        if let Some(slot) = self.actors.remove(&id) {
            self.forget_hero_effects(id);
            self.bonesaw.forget(id);
            self.aral_wounds.remove(&id);
            self.aral_stuns.forget(id);
            self.aral_attack_items.forget(id);
            self.aral_clockwork.remove(&id);
            self.aral_atlas.remove(&id);
            self.aral_defenses.retain(|&(owner, _), _| owner != id);
            self.aral_slows
                .retain(|&(src, target, _), _| id != src && id != target);
            self.caine_markers
                .retain(|m| m.target != id && m.source != id);
            self.slots.remove(&slot);
            self.lane_paths.remove(&slot);
            self.spawn_visibility.remove(&slot);
            self.previous.remove(&id);
            self.movement.remove(id);
            self.mirror.remove(id);
            true
        } else {
            false
        }
    }
    pub fn knows(&self, actor: u32) -> bool {
        self.actors.contains_key(&actor)
    }

    pub fn registered(&self, actor: u32, slot: u8) -> bool {
        self.actors.get(&actor) == Some(&slot)
    }

    pub fn declarations(&mut self, batch: &[Message]) {
        self.declarations_at(batch, 0);
    }

    /// Recover previously issued controls only from a new snapshot. A live
    /// declaration pass can also contain untracked, one-shot markers.
    pub(crate) fn restore_scene(&mut self, world: &World, batch: &[Message]) {
        self.declarations_at(batch, world.tick);
        self.restore_emotes(batch);
        aral::stun::restore(world, self, batch);
    }

    pub(crate) fn restore_emotes(&mut self, batch: &[Message]) {
        for message in batch {
            if message.is(crate::Opcode::ApplyBuffCompact)
                && let Ok(halcyon_protocol::Fields::BuffApplication(buff)) = message.fields()
                && buff.prefix.definition == halcyon_protocol::BuffDefinition::EmoteTaunt.as_raw()
                && let Some(index) = buff
                    .prefix
                    .target
                    .checked_sub(u32::from(messages::wire_id(0)))
                    .and_then(hero_index)
            {
                self.emote_taunts[index] = Some(buff.prefix.instance);
            }
        }
    }

    /// All 130 pristine c65272bb births announce the first corner before
    /// clearing the owner's provisional mask. The next sight pass sets 15.
    pub(crate) fn append_rise_births(&mut self, world: &World, batch: &[Message], out: &mut Batch) {
        let mut resets = Vec::new();
        for message in batch {
            out.push(message.clone());
            if !message.is(crate::Opcode::EntitySpawn) {
                continue;
            }
            let Some(spawn) = crate::replication::compact::pristine_lane_birth(&message.body)
            else {
                continue;
            };
            let id = spawn.actor - u32::from(messages::wire_id(0));
            if self.registered(id, spawn.slot)
                && let Some(destination) = world.solo_birth_corner(id)
            {
                self.lane_paths.insert(
                    spawn.slot,
                    LanePath {
                        actor: id,
                        destination,
                        tick: world.tick,
                        pursuit: false,
                    },
                );
                out.push(point_move::destination(spawn.slot, destination));
                resets.push(Message::actor_visibility(
                    spawn.actor,
                    spawn.team_index,
                    halcyon_protocol::VISIBILITY_BIT_NORMAL,
                    [halcyon_protocol::MASK_HIDDEN, 0],
                ));
            }
        }
        out.extend(resets);
    }

    pub fn declarations_at(&mut self, batch: &[Message], tick: u64) {
        self.observe(batch, tick, |_| false);
    }

    /// A live spawn can already be registered at its event boundary. Its
    /// following snapshot still restores effects, but must not reset ammo or
    /// erase an in-flight route admitted later in the same tick.
    fn observe(&mut self, batch: &[Message], tick: u64, registered: impl Fn(u32) -> bool) {
        let mut heroes = [false; HERO_SEATS];
        for m in batch {
            if !m.is(crate::Opcode::HeroSpawn) && !m.is(crate::Opcode::EntitySpawn) {
                self.mirror.observe_sent(m, tick);
            }
            // A reconnect may begin with an already armed Double Down.
            // Only a granted instance can authorize its later cancellation.
            if m.is(crate::Opcode::ApplyBuffCompact) {
                crate::abilities::legacy::ringo::restore(self, m);
                crate::replication::caine::observe_empty(self, m);
            }
            if m.is(crate::Opcode::ApplyBuffExtended) {
                crate::replication::caine::restore(self, &heroes, m);
            }
            let (slot, wire, is_vain_node) = match m.known_opcode() {
                Some(crate::Opcode::EntitySpawn) => {
                    let Ok(spawn) = halcyon_protocol::EntitySpawnBody::read_body(&m.body) else {
                        continue;
                    };
                    (
                        spawn.slot,
                        spawn.actor,
                        spawn.template == u32::from(EntityTemplate::VainNode.as_raw()),
                    )
                }
                Some(crate::Opcode::HeroSpawn) => {
                    let Ok(spawn) =
                        halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body)
                    else {
                        continue;
                    };
                    (
                        spawn.slot,
                        spawn.actor,
                        spawn.template as u16 == EntityTemplate::VainNode.as_raw(),
                    )
                }
                _ => continue,
            };
            // The mirror also owns presentation children (slots 150..=199).
            // They must survive a snapshot, without entering actor targeting.
            let id = wire.checked_sub(1499);
            let is_child = super::actor_slots::CHILD_SLOT_RANGE.contains(&slot);
            let already_seen = !is_child && id.is_some_and(&registered);
            if !already_seen {
                self.mirror.observe_sent(m, tick);
            }
            if is_child || slot >= super::actor_slots::ACTOR_SLOTS {
                continue;
            }
            // Full declarations may use zero as an unset slot. Only the Solo
            // template-297 armory has a verified real registration there.
            if slot == 0 && !(wire == 2000 && is_vain_node) {
                continue;
            }
            let Some(id) = id else {
                continue;
            };
            let hero = hero_index(id).filter(|_| m.is(crate::Opcode::HeroSpawn));
            if let Some(index) = hero {
                heroes[index] = true;
            }
            if already_seen {
                continue;
            }
            if let Some(index) = hero {
                self.caine_ammo[index] = Default::default();
            }
            if let Some(initial) = aral::spawn::InitialVisibility::read(m) {
                self.spawn_visibility.insert(slot, initial);
            } else {
                self.spawn_visibility.remove(&slot);
            }
            if let Some(old) = self.slots.insert(slot, id)
                && old != id
            {
                self.forget_hero_effects(old);
                self.bonesaw.forget(old);
                self.aral_wounds.remove(&old);
                self.aral_stuns.forget(old);
                self.aral_attack_items.forget(old);
                self.aral_clockwork.remove(&old);
                self.aral_atlas.remove(&old);
                self.aral_defenses.retain(|&(owner, _), _| owner != old);
                self.aral_slows
                    .retain(|&(src, target, _), _| old != src && old != target);
                self.caine_markers
                    .retain(|m| m.target != old && m.source != old);
                self.actors.remove(&old);
                self.previous.remove(&old);
            }
            if let Some(old) = self.actors.insert(id, slot)
                && old != slot
            {
                self.slots.remove(&old);
                self.spawn_visibility.remove(&old);
                self.previous.remove(&id);
            }
        }
    }

    fn append_lane_path(
        &mut self,
        world: &World,
        tick: u64,
        actor: ActorView<'_>,
        blitz_origin: Option<halcyon_sim::Position>,
        visible: &impl Fn(u32) -> bool,
        out: &mut Batch,
    ) {
        let Some(&slot) = self.actors.get(&actor.id) else {
            return;
        };
        if actor.hp() <= 0. || !visible(actor.id) {
            self.spawn_visibility.remove(&slot);
            self.lane_paths.remove(&slot);
            return;
        }
        // 0403 interrupts the previous route. Do not send a pre-step
        // anchor over the slide, and reissue even an unchanged goal afterwards.
        if self.mirror.in_forced_move(actor.id, tick) {
            self.lane_paths.remove(&slot);
            return;
        }
        let Some((destination, followed)) = actor.lane_step() else {
            return;
        };
        if followed.is_some_and(|id| !visible(id) || !self.actors.contains_key(&id)) {
            self.lane_paths.remove(&slot);
            return;
        }
        let contact_cell = blitz_origin.is_some();
        let pursuit = followed.is_some() && !contact_cell;
        let renewed = contact_cell && followed.is_some_and(|id| actor.renews_lane_path(tick, id));
        if let Some(last) = self.lane_paths.get(&slot)
            && last.actor == actor.id
            && last.pursuit == pursuit
            && !(renewed && last.tick != tick)
            && (last.destination == destination
                || (!contact_cell && tick.saturating_sub(last.tick) < halcyon_sim::TICK_HZ / 5))
        {
            return;
        }
        self.lane_paths.insert(
            slot,
            LanePath {
                actor: actor.id,
                destination,
                tick,
                pursuit,
            },
        );
        let unowned_minion = actor.kind == Kind::Minion && actor.owner.is_none();
        let corr_emitted_this_tick = self
            .mirror
            .get(actor.id)
            .is_some_and(|m| m.last_corr_tick == Some(tick));
        if let Some(origin) = blitz_origin {
            if corr_emitted_this_tick {
                out.push(point_move::destination(slot, destination));
            } else {
                point_move::append_blitz_path(
                    out,
                    slot,
                    destination,
                    crate::replication::messages::wire_id(actor.id),
                    origin,
                );
                if let Some(corr) = out.last() {
                    self.mirror.observe_sent(corr, tick);
                }
            }
        } else if pursuit && !unowned_minion {
            out.push(point_move::pursue(world, slot, destination));
        } else {
            out.push(point_move::destination(slot, destination));
        }
        if let Some(initial) = self.spawn_visibility.remove(&slot) {
            out.extend(initial.rows());
        }
    }

    pub fn append(&mut self, world: &World, visible: impl Fn(u32) -> bool, out: &mut Batch) {
        for (index, actor) in point_move::movement_actors(world) {
            if actor.kind == Kind::Minion
                && EntityTemplate::from_raw(actor.type_id)
                    .is_some_and(|t| t.is_aral_lane_minion() || t.is_solo_lane_minion())
            {
                self.mirror.update_active_move_speed(
                    actor.id,
                    world.actor_move_speed_snapshot(index).effective,
                );
                let origin = actor
                    .lane_step()
                    .and_then(|(_, target)| point_move::blitz_lane_origin(world, actor, target));
                self.append_lane_path(world, world.tick, actor, origin, &visible, out);
                continue;
            }
            self.append_single_tower_aggro(world, actor, &visible, out);
        }
    }

    /// Emits `0x048C SendAggroState` (and `0x0415 sel 1/2/3` rotation for turrets) for all
    /// visible turret and 5v5 crystal targets across any mode without legacy lane-minion overrides.
    pub fn append_tower_aggro(
        &mut self,
        world: &World,
        visible: impl Fn(u32) -> bool,
        out: &mut Batch,
    ) {
        for (_, actor) in point_move::movement_actors(world) {
            if matches!(actor.kind, Kind::Tower | Kind::Crystal) {
                self.append_single_tower_aggro(world, actor, &visible, out);
            }
        }
    }

    fn append_single_tower_aggro(
        &mut self,
        world: &World,
        tower: ActorView<'_>,
        visible: &impl Fn(u32) -> bool,
        out: &mut Batch,
    ) {
        let is_rotatable_turret = tower.kind == Kind::Tower
            && matches!(
                EntityTemplate::from_raw(tower.type_id),
                Some(
                    EntityTemplate::Turret
                        | EntityTemplate::VainTurret
                        | EntityTemplate::OuterTurret5v5
                        | EntityTemplate::Turret5v5
                        | EntityTemplate::ArmoryTurret5v5
                        | EntityTemplate::HfOuterTurret
                        | EntityTemplate::HfMiddleTurret
                        | EntityTemplate::HfBaseTurret
                        | EntityTemplate::HfVainTurret
                )
            );
        // 5v5 VainCrystal emits `0x048C` aggro line only; per OBB CFF0 `#312`, VainCrystal
        // does NOT have Turret `RotateTowardsTarget/StopRotating/Idle` slots (1/2/3).
        let is_aggro_crystal = tower.kind == Kind::Crystal
            && matches!(
                EntityTemplate::from_raw(tower.type_id),
                Some(EntityTemplate::VainCrystalHome5v5 | EntityTemplate::VainCrystalAway5v5)
            );
        if !is_rotatable_turret && !is_aggro_crystal {
            return;
        }
        let Some(&slot) = self.actors.get(&tower.id) else {
            return;
        };
        let aral_slot = world.aral_structure_slot(tower.id);
        if tower.hp() <= 0. && aral_slot.is_some() {
            self.clear_fallen_aral_tower(tower.id, slot, world.tick, out);
            return;
        }
        if tower.hp() <= 0. || !visible(tower.id) {
            self.previous.remove(&tower.id);
            return;
        }
        let target = tower.attack_target().and_then(|id| {
            let target = world
                .entities
                .view(world.entities.binary_search_by_key(&id, |e| e.id).ok()?);
            if target.hp() <= 0.
                || target.team == tower.team
                || !matches!(target.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || !visible(id)
            {
                return None;
            }
            self.actors.get(&id).map(|&slot| (id, slot))
        });
        let previous = self.previous.get(&tower.id);
        if previous.is_some_and(|state| state.target == target) {
            return;
        }
        let rotation_slot = aral_slot.or_else(|| {
            if !is_rotatable_turret || !world.is_solo_rise() {
                return None;
            }
            halcyon_protocol::SoloStructure::at_actor(u32::from(messages::wire_id(tower.id)))
                .filter(|p| p.template() == tower.type_id && p.team_index() == tower.team)
                .map(|p| p.slot())
        });
        if let Some(map_slot) = rotation_slot {
            self.append_rotation(world, tower.id, map_slot, slot, target, out);
            return;
        }
        let previous_target = previous.and_then(|state| state.target);
        self.previous.insert(
            tower.id,
            TowerState {
                target,
                ..TowerState::default()
            },
        );
        if is_rotatable_turret {
            let tower_wire = messages::wire_id(tower.id);
            if tower_wire != u16::MAX {
                let tower_wire = u32::from(tower_wire);
                if previous_target.is_some() {
                    out.push(Message::ability_target_used(
                        tower_wire,
                        tower_wire,
                        TurretAbilitySelector::StopRotatingToTarget as u8,
                    ));
                    if target.is_none() {
                        out.push(Message::ability_target_used(
                            tower_wire,
                            tower_wire,
                            TurretAbilitySelector::Idle as u8,
                        ));
                    }
                }
                if let Some((target_id, _)) = target
                    && let Some(rot) = rotate_towards_target_message(tower.id, target_id)
                {
                    out.push(rot);
                }
            }
        }
        out.push(
            TowerAggro {
                tower_slot: slot,
                target_slot: target.map(|(_, slot)| slot),
            }
            .message()
            .unwrap(),
        );
    }
}

pub(crate) enum ObserverScene {
    Aral(Box<aral::spawn::WaveSlots>),
    Solo(Box<actor_slots::ActorSlots>),
}

impl ObserverScene {
    pub fn new(room: &Room) -> Option<Self> {
        if room.legacy_aral() {
            Some(Self::Aral(Default::default()))
        } else if room.solo_scene() && room.seats[0].control_world {
            let slots = if room.known_queue
                == Some(halcyon_protocol::ce::KnownQueue::BattleRoyaleBotsSolo)
            {
                actor_slots::ActorSlots::from_aral_roster(&room.world.entities)
            } else if fold_blitz::is_managed(room.known_queue) {
                actor_slots::ActorSlots::from_mapped_roster(
                    &room.world.entities,
                    fold_blitz::hero_slot,
                )
            } else {
                actor_slots::ActorSlots::from_roster(&room.world.entities)
            };
            Some(Self::Solo(Box::new(slots)))
        } else {
            None
        }
    }

    pub(crate) fn declaration(
        &mut self,
        world: &World,
        picks: &[Pick],
        data: Option<&halcyon_data::GameData>,
        id: u32,
        fresh: bool,
    ) -> Option<Message> {
        let index = world.entities.binary_search_by_key(&id, |e| e.id).ok()?;
        let actor = world.entities.view(index);
        match self {
            Self::Aral(slots) => slots.declaration(world, actor, picks, data, 0, fresh),
            Self::Solo(_) if world.aral_structure_slot(id).is_some() => {
                aral::spawn::structure(world, actor)
            }
            Self::Solo(slots) => slots.declaration_at(world, actor, picks, data, fresh),
        }
    }

    pub fn prepare(
        &mut self,
        world: &World,
        picks: &[Pick],
        data: Option<&halcyon_data::GameData>,
        view: &mut View,
        batch: &mut Batch,
        fresh_spawns: bool,
    ) {
        batch.retain_mut(|message| {
            if !message.is(crate::Opcode::HeroSpawn) {
                return true;
            }
            let Ok(spawn) = halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
            else {
                return false;
            };
            let Some(id) = spawn.actor.checked_sub(1499) else {
                return false;
            };
            // ARAL roster snapshots already carry the fixed hero slot. The
            // live wave allocator rejects dead actors, leaving their grants
            // without a declaration if we try to allocate them again.
            if !fresh_spawns
                && matches!(self, Self::Aral(_))
                && spawn.death_state == halcyon_protocol::HeroDeathState::Dead
                && world.aral_hero_pad(id).is_some()
            {
                return true;
            }
            let replacement = self.declaration(world, picks, data, id, fresh_spawns);
            if let Some(m) = replacement {
                *message = m;
                true
            } else {
                false
            }
        });
        self.finish(world, view, batch, |_| false);
    }

    pub(crate) fn finish(
        &mut self,
        world: &World,
        view: &mut View,
        batch: &mut Batch,
        registered: impl Fn(u32) -> bool,
    ) {
        view.observe(batch, world.tick, registered);
        self.release(batch);
        view.append(world, |_| true, batch);
    }

    pub fn release(&mut self, batch: &[Message]) {
        for message in batch {
            if message.opcode != crate::wire_opcode::DestroyEntity {
                continue;
            }
            let Ok(destroy) = halcyon_protocol::DestroyEntityBody::read_body(&message.body) else {
                continue;
            };
            let Some(id) = destroy.actor.checked_sub(1499) else {
                continue;
            };
            match self {
                Self::Aral(slots) => slots.destroy_sent(id, 0),
                Self::Solo(slots) => slots.destroy_sent(id),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::messages;
    use halcyon_sim::Position;

    fn test_world() -> (World, u32, u32) {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let tower = world
            .entities
            .iter_views()
            .find(|a| world.aral_structure_slot(a.id) == Some(7))
            .unwrap();
        let (tid, pos) = (tower.id, tower.position());
        let hero_idx = world
            .entities
            .iter()
            .position(|a| a.kind == Kind::Hero && a.team == 1)
            .unwrap();
        let hero = world.entities.view(hero_idx);
        let hid = hero.id;
        world.entities.set_position(
            hero_idx,
            Position {
                x: pos.x + 1.,
                y: pos.y,
            },
        );
        for _ in 0..20 {
            world.step();
            if world
                .entities
                .iter_views()
                .find(|a| a.id == tid)
                .unwrap()
                .attack_target()
                == Some(hid)
            {
                return (world, tid, hid);
            }
        }
        panic!("tower never acquired nearby enemy hero")
    }

    fn declaration(id: u32, slot: u8) -> Message {
        let mut body = vec![0; 122];
        body[8..12].copy_from_slice(&(id + 1499).to_be_bytes());
        body[116] = slot;
        Message::known(crate::Opcode::EntitySpawn, body)
    }
    fn frames(view: &mut View, world: &World, visible: impl Fn(u32) -> bool) -> Vec<TowerAggro> {
        let mut out = Vec::new();
        view.append(world, visible, &mut out);
        out.iter().filter_map(TowerAggro::decode).collect()
    }

    #[test]
    fn native_slot_zero_is_reserved_for_the_declared_solo_armory() {
        let mut view = View::default();
        let mut armory = halcyon_protocol::SoloStructure::at_slot(0)
            .unwrap()
            .message(2000);
        view.declarations(std::slice::from_ref(&armory));
        assert_eq!(view.slot(501), Some(0));
        armory.body[8..12].copy_from_slice(&2001u32.to_be_bytes());
        view.declarations(&[armory, declaration(1, 0)]);
        assert_eq!(view.slot(501), Some(0));
        assert_eq!(view.slot(502), None);
        assert_eq!(view.slot(1), None);
    }

    #[test]
    fn live_target_requires_both_declarations_and_current_visibility() {
        let (world, tower, hero) = test_world();
        let mut view = View::default();
        assert!(frames(&mut view, &world, |_| true).is_empty());
        view.declarations(&[declaration(tower, 7)]);
        let state = |target_slot| TowerAggro {
            tower_slot: 7,
            target_slot,
        };
        assert_eq!(frames(&mut view, &world, |_| true), [state(None)]);
        view.declarations(&[declaration(hero, 17)]);
        assert_eq!(frames(&mut view, &world, |_| true), [state(Some(17))]);
        assert!(frames(&mut view, &world, |_| true).is_empty());
        assert_eq!(
            frames(&mut view, &world, |id| id != hero),
            [state(None), state(None)]
        );
        assert!(frames(&mut view, &world, |id| id != tower).is_empty());
        assert_eq!(frames(&mut view, &world, |_| true), [state(Some(17))]);
        view.declarations(&[declaration(10000, 17)]);
        assert_eq!(
            frames(&mut view, &world, |_| true),
            [state(None), state(None)]
        );
        let mut reconnect = View::default();
        reconnect.declarations(&[declaration(tower, 7), declaration(hero, 17)]);
        assert_eq!(frames(&mut reconnect, &world, |_| true), [state(Some(17))]);
    }

    #[test]
    fn lane_route_does_not_overwrite_a_knockback_until_landing() {
        let (mut world, _, _) = test_world();
        world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        let index =
            loop {
                world.step();
                if let Some(index) = world.entities.iter_views().position(|e| {
                    e.kind == Kind::Minion && matches!(e.lane_step(), Some((_, None)))
                }) {
                    break index;
                }
                assert!(world.tick < 320);
            };
        let mut view = View::default();
        let mut out = Vec::new();
        let minion = world.entities.view(index);
        let id = minion.id;
        let pos = minion.position();
        let dest = Position {
            x: pos.x + 6.,
            y: pos.y,
        };
        let now = world.tick;
        view.declarations(&[declaration(id, 22)]);
        view.append_lane_path(&world, now, minion, None, &|_| true, &mut out);
        assert_eq!(out.len(), 1);
        out.clear();
        view.mirror.mark_forced_move(
            id,
            halcyon_sim::ForcedMoveKind::Knockback,
            pos,
            dest,
            24.,
            0.25,
            now,
        );
        for tick in now..now + 5 {
            view.append_lane_path(&world, tick, minion, Some(pos), &|_| true, &mut out);
            assert!(out.is_empty(), "{tick}: {out:?}");
        }
        view.append_lane_path(&world, now + 5, minion, Some(dest), &|_| true, &mut out);
        assert_eq!(
            out,
            [
                point_move::destination(22, minion.lane_step().unwrap().0),
                Message::position(crate::replication::messages::wire_id(id), dest.x, dest.y),
            ]
        );
    }

    #[test]
    fn moving_lane_minions_use_each_receivers_slot_and_current_destination() {
        let (mut world, _, _) = test_world();
        world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        let mut view = View::default();
        let mut observer = View::default();
        let mut out = Vec::new();
        let id = loop {
            world.step();
            if let Some(e) = world.entities.iter_views().find(|e| {
                e.kind == Kind::Minion && e.team == 0 && matches!(e.lane_step(), Some((_, None)))
            }) {
                break e.id;
            }
            assert!(
                world.tick < 320,
                "expected the first wave's authoritative movement"
            );
        };
        let current = |w: &World| {
            w.entities
                .iter_views()
                .find(|e| e.id == id)
                .unwrap()
                .lane_step()
                .unwrap()
                .0
        };
        let first = current(&world);
        view.append(&world, |_| true, &mut out);
        assert!(out.is_empty());
        view.declarations(&[declaration(id, 22)]);
        observer.declarations(&[declaration(id, 73)]);
        view.append(&world, |_| true, &mut out);
        observer.append(&world, |_| true, &mut out);
        assert_eq!(
            out,
            [
                point_move::destination(22, first),
                point_move::destination(73, first)
            ]
        );
        out.clear();
        view.append(&world, |_| true, &mut out);
        assert!(out.is_empty());
        view.append(&world, |_| false, &mut out);
        view.append(&world, |_| true, &mut out);
        assert_eq!(out, [point_move::destination(22, first)]);
        out.clear();
        let m = world
            .entities
            .iter_views()
            .find(|e| e.id == id)
            .unwrap()
            .position();
        let enemy_idx = world
            .entities
            .iter()
            .position(|e| e.team == 1 && e.kind == Kind::Hero)
            .unwrap();
        let enemy = world.entities.view(enemy_idx);
        let hero = enemy.id;
        world.entities.set_position(
            enemy_idx,
            Position {
                x: m.x + 6.,
                y: m.y,
            },
        );
        for _ in 0..16 {
            world.step();
            if matches!(world.entities.iter_views().find(|e|e.id==id).unwrap().lane_step(),Some((_,Some(target))) if target==hero)
            {
                break;
            }
        }
        let minion = world.entities.iter_views().find(|e| e.id == id).unwrap();
        let (point, target) = minion.lane_step().expect("expected pursuit");
        assert_eq!(target, Some(hero));
        view.append(&world, |_| true, &mut out);
        assert!(out.is_empty(), "unregistered pursuit target");
        view.declarations(&[declaration(hero, 17)]);
        view.append(&world, |a| a != hero, &mut out);
        assert!(out.is_empty(), "hidden pursuit target");
        let t = world.tick + 4;
        view.append_lane_path(&world, t, minion, None, &|_| true, &mut out);
        assert_eq!(out, [point_move::destination(22, point)]);
        out.clear();
        view.append_lane_path(
            &world,
            t,
            minion,
            Some(minion.position()),
            &|a| a != hero,
            &mut out,
        );
        assert!(out.is_empty(), "contact cells still require a visible peer");
        view.append_lane_path(
            &world,
            t,
            minion,
            Some(minion.position()),
            &|_| true,
            &mut out,
        );
        assert_eq!(
            out,
            [
                point_move::destination(22, point),
                Message::position(
                    crate::replication::messages::wire_id(id),
                    minion.position().x,
                    minion.position().y
                )
            ]
        );
        out.clear();
        let minion_idx = world.entities.gameplay_index(id).unwrap();
        let recycled_id = id + 10000;
        world.entities[minion_idx].id = recycled_id;
        view.declarations(&[declaration(recycled_id, 22)]);
        view.append_lane_path(
            &world,
            t,
            world.entities.view(minion_idx),
            None,
            &|_| true,
            &mut out,
        );
        assert_eq!(out, [point_move::destination(22, point)]);
        out.clear();
        world.entities[minion_idx].id = id;
        view.append_lane_path(
            &world,
            t,
            world.entities.view(minion_idx),
            None,
            &|_| true,
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn blitz_march_pairs_each_new_waypoint_with_its_origin() {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut view = View::default();
        let mut out = Batch::new();
        let mut observer = View::default();
        let mut actor = None;
        let mut previous = None;
        let mut count = 0;
        for _ in 0..9 * halcyon_sim::TICK_HZ {
            let before = actor.map(|i| world.entities.position(i));
            world.step();
            let Some(index) = actor.or_else(|| {
                world
                    .entities
                    .iter()
                    .position(|e| e.kind == Kind::Minion && e.team == 1)
            }) else {
                continue;
            };
            let id = world.entities[index].id;
            if actor.is_none() {
                view.declarations(&[declaration(id, 22)]);
                observer.declarations(&[declaration(id, 22)]);
                actor = Some(index);
            }
            let (destination, _) = world.entities.lane_step(index).unwrap();
            out.clear();
            view.append(&world, |other| other == id, &mut out);
            let mut socket = Vec::new();
            point_move::append_movement(
                &world,
                None,
                &mut observer,
                &std::collections::HashSet::from([id]),
                false,
                &mut socket,
            );
            if previous == Some(destination) {
                assert!(out.is_empty());
                continue;
            }
            // The captured red birth and first turn use the same MoveTo/Position pair.
            let origin = before.unwrap_or(Position { x: 71.28, y: 12.93 });
            assert_eq!(
                out,
                [
                    point_move::destination(22, destination),
                    Message::position(
                        crate::replication::messages::wire_id(id),
                        origin.x,
                        origin.y
                    ),
                ]
            );
            assert_eq!(socket, out);
            previous = Some(destination);
            count += 1;
        }
        assert!(count >= 2);
    }

    #[test]
    fn blitz_opening_contact_republishes_the_path_with_its_new_origin() {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut view = View::default();
        let mut socket = View::default();
        let mut first = None;
        for _ in 0..35 * halcyon_sim::TICK_HZ {
            world.step();
            let Some(actor) = world
                .entities
                .iter_views()
                .find(|a| a.type_id == EntityTemplate::TankMinion.as_raw() && a.team == 0)
            else {
                continue;
            };
            let Some((point, Some(peer))) = actor.lane_step() else {
                continue;
            };
            let Some(origin) = actor.walk_origin(world.tick) else {
                continue;
            };
            let visible = std::collections::HashSet::from([actor.id, peer]);
            if first.is_none() {
                let rows = [declaration(actor.id, 22), declaration(peer, 23)];
                view.declarations(&rows);
                socket.declarations(&rows);
            }
            let mut direct = Vec::new();
            view.append_lane_path(
                &world,
                world.tick,
                actor,
                Some(origin),
                &|id| visible.contains(&id),
                &mut direct,
            );
            let mut received = Vec::new();
            point_move::append_movement(&world, None, &mut socket, &visible, false, &mut received);
            let (start, first_point, first_origin) =
                *first.get_or_insert((world.tick, point, origin));
            if world.tick == start + halcyon_sim::TICK_HZ / 10 {
                assert_eq!(point, first_point);
                assert_ne!(origin, first_origin);
                let mut expected = Vec::new();
                point_move::append_blitz_path(
                    &mut expected,
                    22,
                    point,
                    crate::replication::messages::wire_id(actor.id),
                    origin,
                );
                assert_eq!(direct, expected);
                assert!(
                    received
                        .windows(expected.len())
                        .any(|pair| pair == expected)
                );
                return;
            }
        }
        panic!("first tank never published its follow-up contact path");
    }

    #[test]
    fn blitz_tank_corrects_arrival_then_holds_its_contact_cell_once() {
        assert_blitz_contact_hold(EntityTemplate::TankMinion, false);
    }

    #[test]
    fn blitz_lead_corrects_arrival_then_holds_hero_contact_once() {
        assert_blitz_contact_hold(EntityTemplate::LeadMinion, true);
    }

    fn assert_blitz_contact_hold(template: EntityTemplate, chase_hero: bool) {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut observer = View::default();
        let mut arrival = None;
        let mut saw_hold = false;
        let mut hero_target = None;
        for _ in 0..40 * halcyon_sim::TICK_HZ {
            world.step();
            let Some((index, unit)) = world
                .entities
                .iter()
                .enumerate()
                .find(|(_, e)| e.type_id == template.as_raw() && e.team == 1)
            else {
                continue;
            };
            let id = unit.id;
            if chase_hero && hero_target.is_none() {
                let hero = world
                    .entities
                    .iter()
                    .position(|a| a.kind == Kind::Hero && a.team == 0)
                    .unwrap();
                let pos = world.entities.position(index);
                let target = world.entities[hero].id;
                world.entities.set_position(
                    hero,
                    Position {
                        x: pos.x - 7.,
                        y: pos.y,
                    },
                );
                world
                    .entities
                    .set_order(index, halcyon_sim::Command::Attack(target));
                hero_target = Some(target);
            }
            if !observer.knows(id) {
                observer.declarations(&[declaration(id, 22)]);
            }
            let target = world.entities.view(index).attack_target();
            let mut visible = std::collections::HashSet::from([id]);
            if let Some(target) = target {
                visible.insert(target);
                if !observer.knows(target) {
                    observer.declarations(&[declaration(target, 23)]);
                }
            }
            let moving = world.entities.movement_step(index, world.tick).is_some();
            let mut batch = Vec::new();
            point_move::append_movement(&world, None, &mut observer, &visible, false, &mut batch);
            let pos = world.entities.position(index);
            let hold = point_move::destination(22, pos);
            if saw_hold {
                assert!(!moving);
                assert!(!batch.contains(&hold));
                return;
            }
            if !moving && arrival.take().is_some_and(|prior| prior == (pos, target)) {
                assert_eq!(batch.iter().filter(|message| **message == hold).count(), 1);
                saw_hold = true;
            } else if moving
                && target.is_some()
                && (!chase_hero || target == hero_target)
                && world.entities.lane_step(index) == Some((pos, target))
            {
                assert!(batch.contains(&Message::position(
                    crate::replication::messages::wire_id(id),
                    pos.x,
                    pos.y
                )));
                arrival = Some((pos, target));
            } else {
                arrival = None;
            }
        }
        panic!("red lane minion never settled into attack range");
    }

    #[test]
    fn observer_snapshot_uses_its_own_declared_slots() {
        let (world, tower, hero) = test_world();
        let mut view = View::default();
        let mut scene = ObserverScene::Aral(Default::default());
        let picks: Vec<_> = world
            .entities
            .iter_views()
            .filter(|e| e.kind == Kind::Hero)
            .map(|_| Pick {
                handle: "Guest".into(),
                preferences: Default::default(),
                name: "Ringo".into(),
                skin: 0,
                selected: true,
                locked: true,
            })
            .collect();
        let mut batch: Vec<_> = [tower, hero]
            .iter()
            .map(|id| {
                let e = world.entities.iter_views().find(|e| e.id == *id).unwrap();
                messages::spawn(e, &picks, None)
            })
            .collect();
        scene.prepare(&world, &picks, None, &mut view, &mut batch, false);
        assert_eq!(batch[0].body[116], 7);
        let slot = batch[1].body[745];
        assert_eq!(
            batch.iter().find_map(TowerAggro::decode),
            Some(TowerAggro {
                tower_slot: 7,
                target_slot: Some(slot)
            })
        );
        let mut next = Vec::new();
        scene.prepare(&world, &picks, None, &mut view, &mut next, false);
        assert!(next.is_empty());
    }

    fn aral_tower_frames(view: &mut View, world: &World, visible: impl Fn(u32) -> bool) -> Batch {
        let mut out = Vec::new();
        view.append_tower_aggro(world, visible, &mut out);
        for msg in &mut out {
            assert!(crate::transport::recording::is_recordable_message(
                msg.clone()
            ));
            msg.pad_transport_body();
        }
        out
    }

    fn check_reveal(msg: &Message) -> u32 {
        assert!(msg.is(crate::Opcode::ApplyBuffCompact));
        // ARAL 08 #9305. Only the instance depends on the allocator.
        assert_eq!(&msg.body[..10], &[0, 0, 7, 215, 0, 0, 7, 215, 64, 102]);
        assert_eq!(&msg.body[14..], &[0, 61, 0, 0, 0, 0, 0, 0]);
        u32::from_be_bytes(msg.body[10..14].try_into().unwrap())
    }

    fn aral_clear() -> Message {
        Message::known(
            crate::Opcode::SendAggroState,
            [7, 255, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        )
    }

    fn check_stop_idle(rows: &[Message]) {
        // ARAL 08 #7476..7480, after the death of minion 4444.
        let [stop, reveal, clear, idle, second] = rows else {
            panic!("{rows:?}");
        };
        assert!(stop.is(crate::Opcode::PlayTargetAbility));
        assert_eq!(stop.body, [0, 0, 7, 215, 0, 0, 7, 215, 2, 0, 0, 0, 0, 0]);
        assert_eq!(*clear, aral_clear());
        assert!(idle.is(crate::Opcode::PlayTargetAbility));
        assert_eq!(idle.body, [0, 0, 7, 215, 0, 0, 7, 215, 3, 0, 0, 0, 0, 0]);
        assert_eq!(check_reveal(reveal) + 1, check_reveal(second));
    }

    #[tokio::test]
    async fn solo_rise_assigns_before_turning_and_stops_once_on_a_fallen_target() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let world = &mut room.world;
        assert!(world.is_solo_rise());
        let tower = 2009 - u32::from(messages::wire_id(0));
        let tower_index = world.entities.gameplay_index(tower).unwrap();
        let hero = world.entities[5].id;
        let pos = world.entities.position(tower_index);
        world.entities.set_position(5, pos);
        let mut view = View::default();
        view.declarations(&[declaration(tower, 9), declaration(hero, 20)]);
        for _ in 0..10 * halcyon_sim::TICK_HZ {
            world.step();
            if world.entities.view(tower_index).attack_target() == Some(hero)
                && world.attack_revealed_this_tick(tower_index)
            {
                break;
            }
        }
        assert!(world.attack_revealed_this_tick(tower_index));
        // An early shot can arrive during the ordinary idle interval.
        view.previous.entry(tower).or_default().idle_until = world.tick + 1;
        let frames = |view: &mut View, world: &World| {
            let mut out = Vec::new();
            view.append(world, |_| true, &mut out);
            for m in &mut out {
                assert!(crate::transport::recording::is_recordable_message(
                    m.clone()
                ));
                m.pad_transport_body();
            }
            out
        };
        let reveal = |message: &Message| {
            assert!(message.is(crate::Opcode::ApplyBuffCompact));
            assert_eq!(&message.body[..10], &[0, 0, 7, 217, 0, 0, 7, 217, 64, 102]);
            assert_eq!(&message.body[14..], &[0, 61, 0, 0, 0, 0, 0, 0]);
            u32::from_be_bytes(message.body[10..14].try_into().unwrap())
        };
        // c65272bb #12404..12406, substituting our own hero for 1520.
        let lock = frames(&mut view, world);
        let [assign, turn, first] = lock.as_slice() else {
            panic!("{lock:?}");
        };
        assert!(assign.is(crate::Opcode::SendAggroState));
        assert_eq!(assign.body, [9, 20, 65, 16, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        let mut expected = [0, 0, 7, 217, 0, 0, 5, 240, 1, 0, 0, 0, 0, 0];
        expected[6..8].copy_from_slice(&messages::wire_id(hero).to_be_bytes());
        assert!(turn.is(crate::Opcode::PlayTargetAbility));
        assert_eq!(turn.body, expected);
        assert!(frames(&mut view, world).is_empty());
        world.entities.set_hp(5, 0.);
        assert!(frames(&mut view, world).is_empty());
        world.tick += halcyon_sim::TICK_HZ / 10;
        // c65272bb #14464..14468.
        let loss = frames(&mut view, world);
        let [stop, second, clear, idle, third] = loss.as_slice() else {
            panic!("{loss:?}");
        };
        assert_eq!(stop.body, [0, 0, 7, 217, 0, 0, 7, 217, 2, 0, 0, 0, 0, 0]);
        assert_eq!(clear.body, [9, 255, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(idle.body, [0, 0, 7, 217, 0, 0, 7, 217, 3, 0, 0, 0, 0, 0]);
        assert_ne!(reveal(first), reveal(second));
        assert_eq!(reveal(second) + 1, reveal(third));
        assert!(frames(&mut view, world).is_empty());
    }

    #[test]
    fn aral_live_target_loss_brackets_stop_with_two_clears() {
        let (mut world, tower, hero) = test_world();
        let mut view = View::default();
        view.declarations(&[declaration(tower, 7), declaration(hero, 17)]);
        let lock = aral_tower_frames(&mut view, &world, |_| true);
        // ARAL 08 #9303..9305. 048C precedes the rotation.
        let [aggro, turn, reveal] = lock.as_slice() else {
            panic!("{lock:?}")
        };
        assert!(aggro.is(crate::Opcode::SendAggroState));
        assert_eq!(aggro.body, [7, 17, 65, 16, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert!(turn.is(crate::Opcode::PlayTargetAbility));
        assert_eq!(turn.body, [0, 0, 7, 215, 0, 0, 5, 221, 1, 0, 0, 0, 0, 0]);
        let instance = check_reveal(reveal);
        assert!(aral_tower_frames(&mut view, &world, |_| true).is_empty());
        let mut other = View::default();
        other.declarations(&[declaration(tower, 7), declaration(hero, 31)]);
        let lock = aral_tower_frames(&mut other, &world, |_| true);
        assert_eq!(lock[0].body[1], 31);
        assert_eq!(check_reveal(&lock[2]), instance);
        // ARAL 08 #10125..10130. The hero survives the loss of lock.
        world.tick += 1;
        let loss = aral_tower_frames(&mut view, &world, |id| id != hero);
        assert_eq!(loss[0], aral_clear());
        check_stop_idle(&loss[1..]);
        assert!(aral_tower_frames(&mut view, &world, |id| id != hero).is_empty());
    }

    #[test]
    fn aral_direct_switch_does_not_stop_or_idle() {
        let (mut world, tower, hero) = test_world();
        world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        world.step();
        let creep = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap()
            .id;
        let mut view = View::default();
        view.declarations(&[
            declaration(tower, 7),
            declaration(hero, 17),
            declaration(creep, 22),
        ]);
        let mut out = Vec::new();
        view.append_rotation(&world, tower, 7, 7, Some((creep, 22)), &mut out);
        assert_eq!(out.len(), 3);
        world.tick += 1;
        let switch = aral_tower_frames(&mut view, &world, |_| true);
        let [aggro, turn, reveal] = switch.as_slice() else {
            panic!("{switch:?}")
        };
        assert_eq!(TowerAggro::decode(aggro).unwrap().target_slot, Some(17));
        assert_eq!(turn.body, [0, 0, 7, 215, 0, 0, 5, 221, 1, 0, 0, 0, 0, 0]);
        assert_ne!(check_reveal(reveal), check_reveal(&out[2]));
    }

    #[test]
    fn aral_removed_minion_finishes_stop_before_the_next_lock() {
        let (mut world, tower, hero) = test_world();
        world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        world.step();
        let index = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        let creep = world.entities[index].id;
        let mut view = View::default();
        view.declarations(&[
            declaration(tower, 7),
            declaration(hero, 17),
            declaration(creep, 22),
        ]);
        view.append_rotation(&world, tower, 7, 7, Some((creep, 22)), &mut Vec::new());
        world.entities.set_hp(index, 0.);
        world.step();
        assert!(world.entities.gameplay_index(creep).is_none());
        for _ in 0..2 {
            assert!(aral_tower_frames(&mut view, &world, |_| true).is_empty());
            world.tick += 1;
        }
        check_stop_idle(&aral_tower_frames(&mut view, &world, |_| true));
        world.tick += 1;
        assert!(aral_tower_frames(&mut view, &world, |_| true).is_empty());
        world.tick += 1;
        let out = aral_tower_frames(&mut view, &world, |_| true);
        assert_eq!(out.len(), 3);
        assert_eq!(TowerAggro::decode(&out[0]).unwrap().target_slot, Some(17));
        assert_eq!(
            out[1].body[8],
            TurretAbilitySelector::RotateTowardsTarget as u8
        );
        check_reveal(&out[2]);
    }

    #[test]
    fn aral_target_death_and_tower_death_each_clear_once_after_the_death() {
        let (mut world, tower, hero) = test_world();
        let mut view = View::default();
        view.declarations(&[declaration(tower, 7), declaration(hero, 17)]);
        let _ = aral_tower_frames(&mut view, &world, |_| true);
        for id in [hero, tower] {
            let index = world.entities.gameplay_index(id).unwrap();
            world.entities.set_hp(index, 0.);
            for _ in 0..2 {
                assert!(aral_tower_frames(&mut view, &world, |_| true).is_empty());
                world.tick += 1;
            }
            let loss = aral_tower_frames(&mut view, &world, |_| true);
            if id == hero {
                check_stop_idle(&loss);
            } else {
                assert_eq!(loss, [aral_clear()]);
            }
            world.tick += 3;
            assert!(aral_tower_frames(&mut view, &world, |_| true).is_empty());
        }
    }
}
