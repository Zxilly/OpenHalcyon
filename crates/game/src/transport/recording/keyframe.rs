mod ability_timers;
pub(super) mod blitz;
mod children;
#[cfg(test)]
mod continuity;
#[cfg(test)]
mod mines;
mod scouts;

use self::ability_timers::RiseAbilityTimers;
use crate::Room;
use crate::abilities::hero_wire::{alpha, idris};
use crate::abilities::legacy::reboot;
use crate::modes::{
    aral, fold_blitz,
    scene::{self, spawn_common},
};
use crate::replication::slots::point_move;
use crate::replication::wire_buffs::effect_deadline;
use crate::replication::{self, Batch, compact, messages, slots::actor_slots::ActorSlots};
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffExtras, BuffPrefix,
    ConsumeItemBody, CooldownMode, DestroyEntityBody, EntitySpawnBody, Fields, HeroDeathState,
    HeroSpawnBody, InitCooldownBody, ItemGrantBody, MatchSettingsBody, Message,
    ModifyBuffMaxStacksBody, ModifyCooldownBody, NativeBuffFlags, Opcode, PlayerInfoBody,
    ce::KnownQueue,
};
use halcyon_sim::{Kind, TICK_HZ};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
};

/// A chunk boundary can be stamped with the next tick, while a reconnect
/// captures the scene after the stamped tick has already run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TickPhase {
    Before,
    After,
}

// A lock or pending launch can end in fog. Folding compact pulses by
// definition alone would then carry the previous lifetime's first ID
// into the next one. Only correct a grant this seat already restores.
#[derive(Default)]
struct SkyeOwners(BTreeMap<(u32, u16), u32>);

impl SkyeOwners {
    fn witness(&mut self, prefix: BuffPrefix, seen: impl FnOnce(u32) -> bool) {
        if prefix.target == prefix.source
            && matches!(
                BuffDefinition::from_raw(prefix.definition),
                Some(
                    BuffDefinition::SkyeLockedOnSkye
                        | BuffDefinition::SkyeJumpJetsPending
                        | BuffDefinition::SkyeCircleStrafing
                )
            )
            && seen(prefix.instance)
        {
            self.0
                .insert((prefix.target, prefix.definition), prefix.instance);
        }
    }

    fn reconcile(&self, rows: &mut [Message]) {
        if self.0.is_empty() {
            return;
        }
        for row in rows {
            if let Ok(Fields::BuffApplication(mut app)) = row.fields()
                && app.prefix.target == app.prefix.source
                && let Some(&owner) = self.0.get(&(app.prefix.target, app.prefix.definition))
                && owner != app.prefix.instance
            {
                app.prefix.instance = owner;
                *row = app.to_message().expect("same checkpoint grant");
            }
        }
    }
}

/// Closed, seat-scoped scene state frozen at capture time.
pub(crate) struct Snapshot {
    pub(super) buff_boundary: u64,
    skye_owners: SkyeOwners,
    pub(crate) tick: u64,
    phase: TickPhase,
    solo_rise: bool,
    ability_timers: RiseAbilityTimers,
    reboots: Vec<reboot::Resume>,
    settings: Message,
    roster: Batch,
    actors: Batch,
    visible: BTreeSet<u32>,
    masked_blitz: Vec<blitz::Masked>,
    masked_units: BTreeMap<u32, MaskedUnit>,
    scene: Message,
}

impl Snapshot {
    pub(crate) fn capture(room: &Room, seat: usize, tick: u64) -> Self {
        let viewer = &room.world.entities[seat];
        let view = &room.scene_views[seat];
        let profile = replication::ReplicationModeProfile::for_room(room);
        let native_dynamic = room.world.is_5v5_enabled()
            || (profile.mode == replication::ReplicationMode::FiveVFive && profile.control_stream);
        let solo_rise = room.known_queue == Some(KnownQueue::SoloBots);
        let aral = room.legacy_aral();
        let settings = if solo_rise {
            // All 14 c65272bb checkpoints leave the two local pick words
            // empty. Live loading and reconnect still need the selected pick.
            let actor = u32::from(messages::wire_id(viewer.id));
            let mut body = MatchSettingsBody::world(actor, KnownQueue::SoloBots.asset());
            body.team = viewer.team + 1;
            body.encode()
        } else {
            let mut message = messages::world_settings(seat, &room.queue);
            super::super::reconnect::populate_world_settings(
                &mut message,
                viewer,
                &room.picks[seat],
            );
            message
        };
        let roster = (0..room.picks.len())
            .map(|seat| messages::info(&room.world, &room.players, &room.picks, seat, !solo_rise))
            .filter_map(|message| {
                let mut info = PlayerInfoBody::read_body(&message.body).ok()?;
                info.redact();
                let mut redacted = message;
                info.write_body(&mut redacted.body).ok()?;
                Some(redacted)
            })
            .collect();
        let mut actors = Vec::new();
        let mut opening_shop_icons = Vec::new();
        let mut ability_timers = RiseAbilityTimers::default();
        room.camp_markers
            .append_keyframe(&mut actors, &room.world, viewer.team + 1);
        let mut visible = BTreeSet::new();
        let mut masked_blitz = Vec::new();
        let mut masked_units = BTreeMap::new();
        for (index, actor) in room.world.entities.iter_views().enumerate() {
            let in_sight = actor.hp() > 0. && room.world.visible_index(viewer.team, index);
            // c65272bb includes all ten registered heroes at every checkpoint.
            // The full broadcast retains their slots through fog and death.
            let full_roster = solo_rise && profile.control_stream && actor.kind == Kind::Hero;
            // An ARAL checkpoint, like a running scene request, must retain
            // the six registered slots and the map's destroyed towers.
            let public_aral =
                aral && matches!(actor.kind, Kind::Hero | Kind::Tower | Kind::Crystal);
            let slot = view.slot(actor.id).or_else(|| {
                (actor.id == viewer.id)
                    .then(|| room.hero_slot(&actor))
                    .flatten()
            });
            let Some(slot) = slot else { continue };
            let wire = messages::wire_id(actor.id);
            if wire == u16::MAX {
                continue;
            }
            // c65272bb restores all 26 registered structures plus both
            // teams' lanes and ordinary camps. A seat's last 03F2 and its
            // subsequent 042B rows supply all 24 visibility bytes.
            let rise_unit = if solo_rise && profile.control_stream && actor.kind != Kind::Hero {
                view.mirror
                    .get(actor.id)
                    .and_then(|sent| sent.rise_checkpoint(actor, slot, tick, in_sight))
            } else {
                None
            };
            let inline_visibility = full_roster || rise_unit.is_some();
            if !(in_sight || inline_visibility || public_aral) {
                if actor.kind == Kind::Hero
                    && (room.is_standard_blitz() || fold_blitz::is_managed(room.known_queue))
                    && let Some(hero) = blitz::Masked::capture(room, seat, index, slot)
                {
                    masked_blitz.push(hero);
                } else if (matches!(actor.kind, Kind::Minion | Kind::Neutral)
                    || (actor.kind == Kind::Tower && fold_blitz::is_managed(room.known_queue)))
                    && view.registered(actor.id, slot)
                    && let Some(sent) = view.mirror.get(actor.id)
                    && sent.slot == slot
                    && !sent.dead
                    && (sent.last_known_hp > 0. || (aral && actor.kind == Kind::Minion))
                {
                    masked_units.insert(
                        u32::from(wire),
                        MaskedUnit {
                            aral_lane: aral
                                && actor.kind == Kind::Minion
                                && halcyon_data::EntityTemplate::from_raw(actor.type_id)
                                    .is_some_and(halcyon_data::EntityTemplate::is_aral_lane_minion),
                            slot,
                            position: sent.last_known_pos,
                            hp: sent.last_known_hp,
                        },
                    );
                }
                continue;
            }
            let mut published_waypoint = None;
            let mut slide = None;
            // The declaration resets the client's path. Only a launch
            // delivered on this slot can supply a position and a route.
            let mut resume = |position: &mut [f32; 3]| {
                if actor.hp() > 0.
                    && (!aral || in_sight)
                    && let Some((point, motion)) = view
                        .mirror
                        .get(actor.id)
                        .filter(|sent| sent.slot == slot)
                        .and_then(|sent| sent.slide_snapshot(tick))
                {
                    position[0] = point.x;
                    if !aral && !room.world.is_5v5_enabled() && actor.kind == Kind::Hero {
                        position[1] = messages::fold_ground_height(&room.world, point, position[1]);
                    }
                    position[2] = point.y;
                    slide = Some(motion);
                }
            };
            let declaration = if actor.kind == Kind::Hero {
                let mut body = if aral {
                    let hidden = actor.team != viewer.team && !in_sight;
                    let Some(mut hero) = aral::spawn::roster_hero(room, actor, hidden) else {
                        continue;
                    };
                    replication::mirror::project_aral_charge(&room.world, index, seat, &mut hero);
                    if hero.slot != slot || !view.registered(actor.id, slot) {
                        continue;
                    }
                    // Retain only the state that this seat could have seen.
                    // Live coordinates and pending routes remain private under fog.
                    if hidden && let Some(last) = view.mirror.get(actor.id) {
                        let pos = last.last_known_pos;
                        hero.position[0] = pos.x;
                        hero.position[2] = pos.y;
                        // The next reveal adds the missed balance relative to
                        // this seat's last 03F3 or 041D, even after a seek.
                        if let Some(sent) = &last.hero
                            && replication::hero_progress::uses_secondary_deltas(
                                &room.world,
                                room.known_queue,
                                actor.id,
                            )
                        {
                            hero.alt_energy = sent.secondary;
                        }
                        if actor.hp() > 0.0 && last.last_known_hp > 0.0 {
                            // The public limit includes equipment and level
                            // growth. Never replace this seat's last observed
                            // HP with the enemy's current private value.
                            hero.hp = last.last_known_hp.min(actor.max_hp());
                        }
                        if actor.hp() > 0.0 && last.last_known_energy >= 0.0 {
                            hero.energy = last.last_known_energy.min(actor.max_energy());
                        }
                        // A later sight gain delivers shield deltas against
                        // the balance this seat saw before losing sight.
                        // Keep the post-absorption pools through a seek.
                        if actor.hp() > 0.0 && !last.dead {
                            hero.barrier = last.hp_shields.barrier;
                            hero.max_barrier = hero.barrier;
                            hero.fortified_health = last.hp_shields.fortified_health;
                        }
                    }
                    hero
                } else {
                    let mut body = messages::hero_spawn_body(
                        Some(&room.world),
                        actor,
                        &room.picks,
                        room.data.as_deref(),
                    );
                    if room.solo_scene() && room.seats[seat].control_world {
                        let selector_bot = actor.bot
                            && actor
                                .id
                                .checked_sub(1)
                                .is_none_or(|i| (i as usize) >= room.players.len());
                        body.apply_solo_profile(selector_bot, actor.team, room.world.tick);
                    }
                    crate::room::populate_hero_spawn_body(room, actor, &mut body);
                    room.adjust_5v5_snapshot_bars(actor, &mut body);
                    if room.world.tick > 0 {
                        if in_sight
                            && let Some([dx, dz]) = room.world.actor_motion_direction(actor.id)
                        {
                            // Verified 130/130 in c65272bb keyframes: quadrant I
                            // (`dx >= 0 && dz >= 0`) carries `-0.0` in `forward[1]`.
                            let fy = if dx >= 0.0 && dz >= 0.0 { -0.0 } else { 0.0 };
                            body.forward = [dx, fy, dz];
                        } else if room.solo_scene() && room.seats[seat].control_world {
                            body.forward = [1.0, -0.0, 0.0];
                        }
                    }
                    body
                };
                body.slot = slot;
                if solo_rise {
                    let sent = view.mirror.get(actor.id);
                    if full_roster {
                        let Some(sent) = sent.filter(|s| {
                            s.slot == slot
                                && view.registered(actor.id, slot)
                                && room.hero_slot(&actor) == Some(slot)
                        }) else {
                            continue;
                        };
                        let Some(hero) = sent.hero.as_ref().filter(|h| {
                            h.template == body.template
                                && h.team == body.team
                                && (actor.hp() <= 0.) == (h.death != HeroDeathState::Alive)
                        }) else {
                            continue;
                        };
                        // All 130 original hero snapshots contain the exact
                        // three rows from the last 03F3 plus subsequent 042B.
                        body.visibility_required = hero.required;
                        body.visibility_mask = hero.mask;
                        body.visibility_aux = hero.aux;
                        body.death_state = hero.death;
                        if !in_sight {
                            // Retain progress on a public route, without adding
                            // a pursuit target or an unannounced navigation goal.
                            body.position = hero.position;
                            if actor.hp() > 0. {
                                published_waypoint = hero.waypoint.filter(|point| {
                                    [point.x, point.y] != [hero.position[0], hero.position[2]]
                                        && room
                                            .world
                                            .entities
                                            .movement_step(index, room.world.tick)
                                            .is_some()
                                });
                                if sent.last_known_hp <= 0. {
                                    continue;
                                }
                                body.hp = sent.last_known_hp;
                            }
                        }
                    }
                    ability_timers.capture(&room.world, index, &body);
                }
                // The next additive 041C is relative to this seat's published
                // layers, including any anonymous slow still awaiting removal.
                if (solo_rise
                    || room.is_standard_blitz()
                    || fold_blitz::is_managed(room.known_queue)
                    || aral)
                    && let Some(sent) = view.mirror.get(actor.id)
                    && sent.move_speed_base > 0.
                {
                    body.move_speed = sent.move_speed_base;
                    body.move_speed_bonus = sent.move_speed_flat;
                    body.move_speed_pct = sent.move_speed_pct;
                }
                resume(&mut body.position);
                if aral {
                    // The shop polygon includes the sloping exit. Only the
                    // registration pad has an authored Y. Sample the same
                    // terrain as StopActor at the final seat-visible point.
                    let [x, _, y] = body.position;
                    let point = halcyon_sim::Position { x, y };
                    body.position[1] = if room.world.aral_hero_pad(actor.id) == Some(point) {
                        point_move::aral_pad_height(actor.team)
                    } else {
                        room.world
                            .ground_height(point)
                            .unwrap_or_else(|| point_move::aral_pad_height(actor.team))
                    };
                }
                let mut message = body.encode();
                if solo_rise {
                    message.body.truncate(HeroSpawnBody::UNPADDED_LEN);
                }
                Some(message)
            } else if aral
                && actor.kind == Kind::Minion
                && halcyon_data::EntityTemplate::from_raw(actor.type_id)
                    .is_some_and(halcyon_data::EntityTemplate::is_aral_lane_minion)
            {
                aral::spawn::lane_snapshot(actor, slot).map(|mut body| {
                    resume(&mut body.position);
                    body.encode()
                })
            } else if let Some((body, waypoint)) = rise_unit {
                published_waypoint = waypoint;
                Some(body.encode())
            } else if let Some(message) = native_dynamic
                .then(|| ActorSlots::compact_dynamic_declaration(actor, slot, false))
                .flatten()
            {
                Some(message)
            } else {
                let skin = spawn_common::extra_non_hero_skin(actor.type_id)
                    .or_else(|| {
                        halcyon_data::EntityTemplate::from_raw(actor.type_id)
                            .and_then(fold_blitz::non_hero_skin)
                    })
                    .unwrap_or(match actor.kind {
                        Kind::Tower | Kind::Crystal | Kind::Armory => {
                            halcyon_protocol::EntitySpawnBody::STRUCTURE_SKIN
                        }
                        Kind::Minion => halcyon_protocol::EntitySpawnBody::MINION_SKIN,
                        _ => halcyon_protocol::EntitySpawnBody::EMPTY_SKIN,
                    });
                (room
                    .legacy_aral()
                    .then(|| aral::spawn::structure(&room.world, actor))
                    .flatten())
                .or_else(|| compact::structure(room.world.tick, actor))
                .filter(|message| {
                    halcyon_protocol::EntitySpawnBody::read_body(&message.body)
                        .is_ok_and(|body| body.slot == slot)
                })
                .or_else(|| {
                    spawn_common::dynamic_entity_spawn(
                        slot,
                        actor,
                        skin,
                        0,
                        200,
                        room.world.blitz_spawn_rotation(actor.id),
                        fold_blitz::standard_blitz_lane_index(&room.world, actor),
                    )
                    .map(|body| body.encode())
                })
            };
            if let Some(declaration) = declaration {
                if !aral || in_sight {
                    visible.insert(u32::from(wire));
                }
                actors.push(declaration);
                if actor.kind == Kind::Hero {
                    let target = if aral && !in_sight {
                        let ammo = replication::slots::tower_aggro::hero_index(actor.id)
                            .map(|index| view.caine_ammo[index])
                            .unwrap_or_default();
                        messages::HeroSnapshot::MaskedAralRecording(ammo)
                    } else {
                        messages::HeroSnapshot::Recording
                    };
                    messages::append_hero_snapshot_for(&mut actors, &room.world, actor, target);
                    fold_blitz::append_blitz_score_snapshot(&mut actors, actor);
                    // Visible recipients get their recorded effect below. Freeze
                    // public opening and respawn visits before a boundary cancel.
                    if aral
                        && !in_sight
                        && actor.hp() > 0.
                        && let Some(icon) =
                            view.aral_shop
                                .checkpoint_icon(index, u32::from(wire), room.world.tick)
                    {
                        // Only extended opening icons can refer to a keeper.
                        // Compact respawn icons stay beside the hero.
                        if icon.is(Opcode::ApplyBuffExtended) {
                            opening_shop_icons.push(icon);
                        } else {
                            actors.push(icon);
                        }
                    }
                    if aral && in_sight {
                        // Only the local caster loses its own input history on
                        // seek. Other seats keep their observed effects only.
                        if actor.id == viewer.id {
                            actors.extend(room.ability_wire.skedaddle_on_seek(actor.id, tick));
                        }
                        // 03F3 clears the route. Resume only the last corner this
                        // seat received, not a pending order or a hidden pursuit.
                        if let Some(sent) = view.mirror.get(actor.id)
                            && let Some(waypoint) = sent.hero.as_ref().and_then(|h| h.waypoint)
                            && sent.active_move.is_some_and(|m| m.destination == waypoint)
                            && actor.position() != waypoint
                            && room
                                .world
                                .entities
                                .movement_step(index, room.world.tick)
                                .is_some()
                        {
                            published_waypoint = Some(waypoint);
                        }
                    }
                } else if actor.kind == Kind::Minion {
                    replication::ace::append_snapshot(&mut actors, &room.world, actor.id);
                }
                if let Some(motion) = slide {
                    actors.push(motion.encode_padded());
                } else if let Some(point) = published_waypoint {
                    actors.push(replication::slots::point_move::destination(slot, point));
                } else if solo_rise
                    && in_sight
                    && let Some((waypoint, pursuit)) =
                        room.world.entities.movement_step(index, room.world.tick)
                    && pursuit.is_none_or(|target| {
                        room.world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|i| room.world.visible_index(viewer.team, i))
                    })
                {
                    actors.push(replication::slots::point_move::destination(slot, waypoint));
                }
                if inline_visibility || (public_aral && !in_sight) {
                    // Visibility is inline. A new 042B would overwrite
                    // the masks observed by this receiver.
                    continue;
                }
                let special_visibility = replication::append_special_hero_visibility(
                    &mut actors,
                    &room.world,
                    index,
                    actor,
                    viewer.team,
                );
                if !special_visibility && actor.team != viewer.team {
                    let (row, _) = replication::actor_visibility_rows(
                        &room.world,
                        index,
                        actor,
                        viewer.team,
                        true,
                    );
                    actors.push(row.message(actor.id, viewer.team));
                }
            }
        }
        if solo_rise && profile.control_stream {
            // All 34 dead lane and jungle snapshots in c65272bb have zero
            // HP and life state 1. None resumes a route or active effects.
            for (id, body) in view.mirror.rise_corpses() {
                if view.registered(id, body.slot) && !visible.contains(&body.actor) {
                    actors.push(body.encode());
                }
            }
        }
        if native_dynamic {
            replication::captain::snapshot(
                &mut actors,
                &room.world,
                |id| visible.contains(&u32::from(messages::wire_id(id))),
                true,
            );
        }
        if room.world.is_5v5_enabled() {
            // Effects retains the individual buff applications. Restore the
            // additive attributes once per declared tower, even after refreshes.
            for (tower, effect) in room.world.active_turret_effects() {
                let actor = u32::from(messages::wire_id(tower));
                if visible.contains(&actor)
                    && let halcyon_sim::TurretEffect::Amplify { delta, .. } = effect
                {
                    replication::aral_towers::damage_modifiers(&mut actors, actor, delta);
                }
            }
        }
        if solo_rise {
            room.ability_wire.append_inara_keyframe(
                &room.world,
                viewer.team,
                &mut actors,
                &mut visible,
            );
            if room.world.is_5v5_enabled() {
                scene::rise_shop::append_checkpoint(view, &mut actors, &mut visible);
            }
        }
        if aral {
            // Keeper-sourced shop icons need their public source declared on seek.
            for (actor, message) in aral::shop::keepers() {
                if visible.insert(actor) {
                    actors.push(message);
                }
            }
            actors.extend(opening_shop_icons);
        }
        scouts::append(room, viewer.team, &mut actors, &mut visible);
        // Orient any visible living turret toward its current visible target so seeking to a
        // keyframe immediately rotates the barrel instead of leaving it frozen at rest pose.
        // All 13 non-opening Solo Rise headers omit live 0415 actions.
        // The public roster also includes towers currently under fog.
        for actor in room.world.entities.iter_views().filter(|_| !solo_rise) {
            if actor.kind != Kind::Tower || actor.hp() <= 0.0 {
                continue;
            }
            let tower_wire = messages::wire_id(actor.id);
            if tower_wire == u16::MAX || !visible.contains(&u32::from(tower_wire)) {
                continue;
            }
            if let Some(target_id) = actor.attack_target()
                && let Some(target_idx) = room.world.entities.gameplay_index(target_id)
                && room.world.entities.hp(target_idx) > 0.0
                && room.world.visible_index(viewer.team, target_idx)
                && room.world.entities[target_idx].team != actor.team
                && visible.contains(&u32::from(messages::wire_id(target_id)))
                && let Some(rot) = replication::slots::tower_aggro::rotate_towards_target_message(
                    actor.id, target_id,
                )
            {
                actors.push(rot);
            }
        }
        room.ability_wire.append_shimmer_orbits(
            &room.world,
            |id| visible.contains(&u32::from(messages::wire_id(id))),
            &mut actors,
        );
        let mut skye_owners = SkyeOwners::default();
        {
            let mut resumed = Batch::new();
            room.ability_wire.resume_skye(
                tick,
                &|id| visible.contains(&u32::from(messages::wire_id(id))),
                &mut resumed,
            );
            for row in resumed {
                if let Ok(Fields::BuffApplication(app)) = row.fields()
                    && (solo_rise
                        || app.prefix.definition == BuffDefinition::SkyeCircleStrafing.as_raw())
                    && let Some(id) = app.prefix.target.checked_sub(messages::wire_id(0).into())
                    && let Some(sent) = view.mirror.get(id)
                {
                    skye_owners.witness(app.prefix, |instance| {
                        sent.active_buffs.contains_key(&instance)
                    });
                }
            }
        }
        Self {
            skye_owners,
            buff_boundary: room.wire_buff_instances.boundary(),
            tick,
            phase: if room.world.tick < tick {
                TickPhase::Before
            } else {
                TickPhase::After
            },
            solo_rise,
            ability_timers,
            reboots: reboot::Resume::capture(&room.world, Some(viewer.team)),
            settings,
            roster,
            actors,
            visible,
            masked_blitz,
            masked_units,
            scene: messages::scene_mode_at(&room.queue, 1, tick),
        }
    }

    pub(super) fn settings(&self) -> Message {
        self.settings.clone()
    }

    /// The first checkpoint precedes the live roster. Consume only the
    /// matching scene header, leaving subsequent readiness echoes intact.
    pub(super) fn opening(&self, batch: &mut Batch) -> Batch {
        let mut out = self.roster.clone();
        out.push(self.settings());
        out.push(self.scene.clone());
        out.push(Message::known(Opcode::SceneLoadedDismiss, [0]));
        if let Some(index) = batch.iter().position(|m| m.is(Opcode::SceneSettings)) {
            batch.remove(index);
            if batch
                .get(index)
                .is_some_and(|m| m.is(Opcode::SceneLoadedDismiss))
            {
                batch.remove(index);
            }
        }
        batch.retain(|m| !m.is(Opcode::MatchSettings));
        out
    }

    pub(super) fn covers_opening_record(&self, message: &Message) -> bool {
        match message.known_opcode() {
            Some(
                Opcode::PlayerInfo
                | Opcode::MatchSettings
                | Opcode::SceneSettings
                | Opcode::SceneLoadedDismiss,
            ) => true,
            // Hidden and dead ARAL heroes still occupy roster slots. Their
            // declaration is covered even though resuming their effects or
            // paths would leak information. Never swallow a reused slot.
            Some(Opcode::HeroSpawn) => HeroSpawnBody::read_unpadded_or_padded(&message.body)
                .is_ok_and(|body| {
                    self.actors.iter().any(|row| {
                        row.is(Opcode::HeroSpawn)
                            && HeroSpawnBody::read_unpadded_or_padded(&row.body).is_ok_and(|hero| {
                                (hero.actor, hero.template, hero.team, hero.slot)
                                    == (body.actor, body.template, body.team, body.slot)
                            })
                    })
                }),
            Some(Opcode::SyncWorldClock) => {
                !self.solo_rise
                    && halcyon_protocol::WorldClockBody::read_exact_or_padded(&message.body)
                        .is_ok_and(|clock| clock.seconds == self.tick as f32 / TICK_HZ as f32)
            }
            // A visible ID alone cannot cover a new slot assignment, nor
            // can a registered hero cover a non-hero with that ID.
            Some(Opcode::EntitySpawn) => {
                EntitySpawnBody::read_padded(&message.body).is_ok_and(|(body, _)| {
                    self.actors.iter().any(|row| {
                        row.is(Opcode::EntitySpawn)
                            && EntitySpawnBody::read_padded(&row.body).is_ok_and(|(entity, _)| {
                                (
                                    entity.actor,
                                    entity.template,
                                    entity.team_index,
                                    entity.slot,
                                ) == (body.actor, body.template, body.team_index, body.slot)
                            })
                    })
                })
            }
            Some(
                Opcode::BuyItem
                | Opcode::ItemGrant
                | Opcode::ModifyVisibility
                | Opcode::CampVisibility
                | Opcode::SetMinimapSpawnPhase,
            ) => self.actors.contains(message),
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn render_observed(&self, records: &[Message]) -> Batch {
        self.render_observed_at(self.tick, records)
    }

    #[cfg(test)]
    pub(crate) fn render_timeline(&self, records: &[(u64, Batch)]) -> Batch {
        let mut effects = Effects::default();
        let mut blitz = (!self.masked_blitz.is_empty()).then(blitz::Recording::default);
        for (i, (tick, frames)) in records.iter().enumerate() {
            effects.observe_recorded(*tick, frames, self.solo_rise, blitz.is_some());
            if let Some(recording) = &mut blitz {
                if i == 0 {
                    recording.begin_scene(frames);
                } else {
                    recording.observe(frames);
                }
            }
        }
        self.render_recorded(&effects, &[], blitz.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn render_observed_at(&self, tick: u64, records: &[Message]) -> Batch {
        let mut effects = Effects::default();
        effects.observe_for(tick, records, self.solo_rise);
        self.render(&effects)
    }

    #[cfg(test)]
    pub(super) fn render(&self, effects: &Effects) -> Batch {
        self.render_before(effects, &[])
    }

    #[cfg(test)]
    pub(super) fn render_before(&self, effects: &Effects, deltas: &[Message]) -> Batch {
        self.render_recorded(effects, deltas, None)
    }

    pub(super) fn render_recorded(
        &self,
        effects: &Effects,
        deltas: &[Message],
        blitz: Option<&blitz::Recording>,
    ) -> Batch {
        let mut out = self.roster.clone();
        out.push(self.settings());
        out.push(self.scene.clone());
        if !self.solo_rise {
            out.push(messages::world_clock(self.tick));
        }
        let mut actors = self.actors.iter().peekable();
        while let Some(message) = actors.next() {
            out.push(message.clone());
            if message.is(Opcode::HeroSpawn)
                && let Ok(hero) = HeroSpawnBody::read_summary_prefix(&message.body)
                && self.visible.contains(&hero.actor)
            {
                // Dynamic inventory timers precede the hero's built-in presets.
                while let Some(timer) =
                    actors.next_if(|row| self.solo_rise && row.is(Opcode::InitCooldown))
                {
                    out.push(timer.clone());
                }
                effects.append_initializers(
                    self.tick,
                    hero.actor,
                    &mut out,
                    self.solo_rise.then_some(&self.ability_timers),
                );
            }
        }
        let masked = blitz.map_or_else(BTreeSet::new, |recording| {
            recording.append(&self.masked_blitz, deltas, &mut out)
        });
        let mut visible = self.visible.clone();
        effects
            .children
            .append(self.tick, &mut visible, &mut out, deltas);
        // A later 0441/0443 can refer to either endpoint without another
        // declaration (Fold +1009, 930.40). Only reuse this seat's last
        // observed spawn while the same actor still owns the slot.
        let known_unit = |actor: u32| {
            let last = self.masked_units.get(&actor)?;
            let spawn = effects.unit_spawns.get(&actor)?;
            // A pristine ARAL birth (287..289) delegates vitals to the
            // client. Its zero HP field is not a death. Only the recorded
            // declaration can establish that exception, never live HP.
            let pristine_lane =
                last.aral_lane && spawn.stat_mask() == halcyon_protocol::EntityStatMask::Pristine;
            (spawn.slot == last.slot && (last.hp > 0. || pristine_lane)).then_some((last, spawn))
        };
        // ARAL also delivers a first Ace grant in fog, without a new
        // spawn (1106a106 +1093, 3040 at 372.15). Preserve witnessed
        // lane slots before either an application or a refresh.
        let mut required: BTreeSet<_> = self
            .masked_units
            .iter()
            .filter_map(|(&id, last)| last.aral_lane.then_some(id))
            .collect();
        for b in effects
            .buffs
            .values()
            .filter(|b| b.active_at(seconds(self.tick)))
        {
            let BuffPrefix {
                target,
                source,
                definition,
                ..
            } = b.prefix;
            // Base stores in Fold and Blitz are public, fixed scenery.
            // Use only this seat's declaration, never a sight query for
            // a missing source. Rise and ARAL already own their keepers.
            if definition == BuffDefinition::ShopAllowStorePurchase.as_raw()
                && visible.contains(&target)
                && !visible.contains(&source)
                && let Some(store) = effects.unit_spawns.get(&source)
                && store.template
                    == u32::from(halcyon_data::EntityTemplate::NeutralJungleMinionStore.as_raw())
                && !out.iter().any(|m| {
                    m.is(Opcode::EntitySpawn)
                        && EntitySpawnBody::read_body(&m.body)
                            .is_ok_and(|other| other.slot == store.slot)
                })
            {
                out.push(store.encode());
                visible.insert(source);
            }
            let declared = |id| visible.contains(&id) || masked.contains(&id);
            // Fold unlocks protected towers in fog. Only their witnessed
            // declaration can supply a slot for the world-sourced 205.
            if definition == BuffDefinition::MinionAce.as_raw()
                || (definition == BuffDefinition::TurretInvulnerable.as_raw() && source == u32::MAX)
            {
                required.insert(target);
            } else if b.masked_counter()
                && (declared(target) || known_unit(target).is_some())
                && (declared(source) || known_unit(source).is_some())
            {
                required.extend([target, source]);
            }
        }
        for actor in required {
            if let Some((last, spawn)) = known_unit(actor) {
                let mut body = spawn.clone();
                body.position[0] = last.position.x;
                body.position[2] = last.position.y;
                if last.hp > 0. {
                    body.hp = last.hp.min(body.max_hp);
                }
                body.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
                out.push(body.encode());
            }
        }
        effects.append_observed(
            self.tick,
            self.phase,
            &visible,
            &masked,
            &mut out,
            self.solo_rise,
        );
        for reboot in &self.reboots {
            reboot.append(&mut out);
        }
        self.skye_owners.reconcile(&mut out);
        if self.solo_rise {
            promote_rise_grants(&mut out);
            scene::rise_snapshot::order(&mut out);
        }
        out.push(Message::known(Opcode::SceneLoadedDismiss, [0]));
        out
    }
}

/// Public inventory and roster for a completed Blitz replay.
pub(crate) struct BlitzSettlement {
    heroes: Vec<(u32, Message, halcyon_protocol::ItemStacks)>,
}

impl BlitzSettlement {
    pub(crate) fn capture(room: &Room, seat: usize) -> Option<Self> {
        room.world.blitz_state()?;
        room.world.winner?;
        let heroes = room
            .world
            .entities
            .iter_views()
            .filter(|actor| actor.kind == Kind::Hero)
            .filter_map(|actor| {
                let mut body = messages::hero_spawn_body(
                    Some(&room.world),
                    actor,
                    &room.picks,
                    room.data.as_deref(),
                );
                body.slot = room.hero_slot(&actor)?;
                if room.solo_scene() && room.seats[seat].control_world {
                    let selector_bot = actor.bot
                        && actor
                            .id
                            .checked_sub(1)
                            .is_none_or(|i| (i as usize) >= room.players.len());
                    body.apply_solo_profile(selector_bot, actor.team, room.world.tick);
                }
                crate::room::populate_hero_spawn_body(room, actor, &mut body);
                let wire = body.actor;
                // The client owns every slot from HeroSpawn. The purchase log
                // excludes free starters and would consume both at settlement.
                let items = body.inventory_stacks().expect("valid settlement inventory");
                Some((wire, body.encode(), items))
            })
            .collect();
        Some(Self { heroes })
    }
}

/// Tracks actors and item instances delivered to one Blitz scene or replay chunk.
#[derive(Default)]
pub(crate) struct BlitzInventory(BTreeMap<u32, halcyon_protocol::ItemStacks>);

impl BlitzInventory {
    pub(crate) fn observe(&mut self, records: &[Message]) {
        for frame in records {
            match frame.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                        && let Ok(items) = spawn.inventory_stacks()
                    {
                        self.0.entry(spawn.actor).or_default().extend(items);
                    }
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok((body, _)) = DestroyEntityBody::read_with_padding(&frame.body) {
                        self.0.remove(&body.actor);
                    }
                }
                Some(Opcode::ItemGrant) => {
                    if let Ok((item, _)) = ItemGrantBody::read_with_padding(&frame.body)
                        && let Some(items) = self.0.get_mut(&item.actor)
                    {
                        item.apply_to(items);
                    }
                }
                Some(Opcode::ItemActivated) => {
                    if let Some((actor, handle)) = frame.self_targeted_item()
                        && let Some(items) = self.0.get_mut(&actor)
                    {
                        halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
                    }
                }
                Some(Opcode::ConsumeItem) => {
                    if let Ok((item, _)) = ConsumeItemBody::read_with_padding(&frame.body)
                        && let Some(items) = self.0.get_mut(&item.actor)
                    {
                        item.apply_to(items);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn reconcile_terminal(&mut self, batch: &mut Batch, settlement: &BlitzSettlement) {
        let Some(statistics) = batch
            .iter()
            .rposition(|frame| frame.is(Opcode::PostMatchStats))
        else {
            self.observe(batch);
            return;
        };
        let score_count = batch[..statistics]
            .iter()
            .rev()
            .take_while(|frame| {
                AttributeChange::read(frame).is_some_and(|change| {
                    change.index == AttributeChange::BLITZ_POINTS_INDEX && change.set_mode != 0
                })
            })
            .count();
        let start = statistics - score_count;
        self.observe(&batch[..start]);
        let mut missing = Vec::new();
        for (actor, spawn, held) in &settlement.heroes {
            if let Some(items) = self.0.get(actor) {
                missing.extend(halcyon_protocol::reconcile_inventory(*actor, items, held));
            } else {
                missing.push(spawn.clone());
            }
        }
        self.observe(&missing);
        self.observe(&batch[start..]);
        batch.splice(start..start, missing);
    }
}

/// Seat-zero effect state survives a recorder reconnect, including a partial first chunk.
#[derive(Default, Clone)]
pub(crate) struct SharedEffects(Arc<Mutex<Effects>>);

impl SharedEffects {
    pub(super) fn lock(&self) -> MutexGuard<'_, Effects> {
        self.0.lock().unwrap()
    }
}

struct MaskedUnit {
    aral_lane: bool,
    slot: u8,
    position: halcyon_sim::Position,
    hp: f32,
}

/// Maintains the remaining effects observed on the already sanitized player stream.
#[derive(Default)]
pub(super) struct Effects {
    children: children::CombatChildren,
    unit_spawns: BTreeMap<u32, EntitySpawnBody>,
    buffs: BTreeMap<(u32, u32), ActiveBuff>,
    /// Permanent Solo Rise `RiverAuraChecker` (`186`) grants, kept separate from
    /// dynamic `buffs` so a colliding live buff internal ID can never overwrite or
    /// cancel a hero's map aura in keyframes.
    river_checkers: BTreeMap<(u32, u32), ActiveBuff>,
    // Core Charge may deliver the compact increment separately from 0441.
    overload_refreshes: BTreeMap<(u32, u32), u64>,
    tower_increments: BTreeSet<(u32, u32)>,
    // The 5v5 recording keeps each hero's 048A presets in declaration order
    // after its 03F3, even when the remaining time has reached zero.
    initializers: BTreeMap<u32, Vec<ActiveCooldown>>,
    standalone_timers: BTreeMap<(u32, u32), f64>,
}

struct ActiveBuff {
    prefix: BuffPrefix,
    extras: Option<BuffExtras>,
    end: Option<f64>,
    stacks: Option<u32>,
    max_stacks: Option<u16>,
}

impl ActiveBuff {
    /// Public map rules and equipped talents survive death and fog.
    /// Other controllers can use the same extra words as a talent.
    fn roster_rule(&self) -> bool {
        static TALENTS: std::sync::LazyLock<BTreeSet<u16>> = std::sync::LazyLock::new(|| {
            halcyon_data::GameData::builtin()
                .talents()
                .filter_map(|t| halcyon_data::talent_buff_definition(&t.id))
                .collect()
        });
        self.prefix.target == self.prefix.source
            && self.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
            && self.end.is_none()
            && (matches!(
                BuffDefinition::from_raw(self.prefix.definition),
                Some(
                    BuffDefinition::Standard3v3ScoutCamAdjust
                        | BuffDefinition::AralHeroStats
                        | BuffDefinition::AralHeroRegen
                        | BuffDefinition::BlitzRegeneration
                        | BuffDefinition::ItemTravel
                )
            ) || (matches!(self.extras, Some(BuffExtras {
                stacks: 1, words: [0, 0, level, 0]
            }) if level != 0 && u8::try_from(level).is_ok())
                && TALENTS.contains(&self.prefix.definition)))
    }

    fn persistent_controller(&self) -> bool {
        // Phinn has both a scene passive and a compact simulation grant.
        // Only the passive spans death. Respawn redeclares the simulation
        // slot, so a checkpoint on the corpse must not open it early.
        if self.prefix.definition == BuffDefinition::PhinnPerkResistCc.as_raw()
            && let Some(hero) = self.prefix.target.checked_sub(messages::wire_id(0).into())
            && self.prefix.instance
                == halcyon_sim::sim_buff_instance(hero, halcyon_sim::SimBuffKind::PhinnUnstoppable)
        {
            return false;
        }
        self.roster_rule() || scene::hero_passives::persists_through_death(self.prefix)
    }

    // A witnessed counter can still be refreshed before sight returns.
    // Keep only that instance and its last published deadline, never a
    // fresh copy of the simulation's private status list.
    fn masked_counter(&self) -> bool {
        let Some(def) = BuffDefinition::from_raw(self.prefix.definition) else {
            return false;
        };
        // Ordinary finite combat effects expire on the client and are
        // retired on death. Visibility and movement belong to the seat's
        // mirror, not to the masked declaration. Keep the separately
        // witnessed counters below even when their native flags differ.
        let flags = def.native_flags();
        if self.end.is_some()
            && flags.client_expires_on_timeout()
            && flags.cleared_by_death()
            && !matches!(
                def,
                BuffDefinition::FlatSpeedBoost
                    | BuffDefinition::GloballyVisible
                    | BuffDefinition::GloballyVisibleTrueSight
                    | BuffDefinition::GloballyVisibleTrueSight5v5Boss
                    | BuffDefinition::ShowGloballyVisible
                    | BuffDefinition::BlitzGloballyVisible
                    | BuffDefinition::Revealed
                    | BuffDefinition::RevealToBestowersTeam
                    | BuffDefinition::RevealToBestowersTeamTrueSight
                    | BuffDefinition::RevealedThroughBrushAndWalls
            )
        {
            return true;
        }
        matches!(
            def,
            BuffDefinition::TalentBonusDamageAttackSpeed
                | BuffDefinition::KoshkaHeroicPerkBloodRush
                | BuffDefinition::TakaHeroicPerkKi
                | BuffDefinition::AlphaCoreOverloadStacksBuff
                | BuffDefinition::AlphaCoreOverloadStacksDebuff
                | BuffDefinition::AdagioArcaneFire
                | BuffDefinition::AdagioAgentOfWrath
                | BuffDefinition::BlackfeatherHeartThrob
                | BuffDefinition::KrulSpectralSmiteDebuff
                | BuffDefinition::ReimFrostSlow
        )
    }

    // Roster membership alone does not establish sight. Carry a timed
    // self-counter only when the seat saw stack evidence. Adrenaline
    // also uses a compact first grant followed only by duration updates
    // (1103a103 +1093, 502.95..513.85), before any stack packet.
    fn roster_counter(&self) -> bool {
        self.prefix.target == self.prefix.source
            && self.end.is_some()
            && (self.stacks.is_some()
                || self.max_stacks.is_some()
                || self.extras.is_some_and(|extra| extra.stacks > 1)
                || self.prefix.definition == BuffDefinition::KestrelAdrenaline.as_raw())
            && self.masked_counter()
    }

    // A roster declaration is sufficient for a self grant witnessed
    // before sight was lost. These slots can be spent without a reveal.
    fn roster_self_grant(&self) -> bool {
        if self.prefix.target != self.prefix.source {
            return false;
        }
        use BuffDefinition::*;
        match BuffDefinition::from_raw(self.prefix.definition) {
            Some(
                SpawnStageMatchStartShoppingDelay
                | SpawnStageMidMatchSpeedBoost
                | TalentBonusDefense
                | TalentBonusAttackSpeed
                | SkyeJumpJetsPending
                | IshtarPassiveBAttackSpeed
                | TakaHeroicPerkKi
                | FlickerCStealth
                | RezaCNetherform
                | TakaSmokeBombInvisibility,
            ) => self.end.is_some(),
            Some(
                ShopCanShopIcon
                | SkyeLockedOnSkye
                | GwenPerkReady
                | RingoDoubleDownCritNext
                | MaleneDarkForm
                | AmaelPowerReady
                | ViolaGrantBallata
                | YlvaACharged,
            ) => self.end.is_none(),
            _ => false,
        }
    }

    fn infusion(&self) -> bool {
        self.prefix.target == self.prefix.source
            && matches!(
                BuffDefinition::from_raw(self.prefix.definition),
                Some(BuffDefinition::WeaponInfusion | BuffDefinition::CrystalInfusion)
            )
    }

    fn active_at(&self, now: f64) -> bool {
        self.end.is_none_or(|end| end > now)
    }

    // ARAL 02 #14390..27951. Each hit adds a separate application.
    // The first handle receives all three resets, even across death.
    fn bloodsong(&self) -> bool {
        self.prefix.definition == BuffDefinition::GlaiveAbilityPerkBloodsong.as_raw()
            && self.prefix.target == self.prefix.source
            && self.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
            && self.end.is_none()
    }
}

struct ActiveCooldown {
    until: f64,
    init: InitCooldownBody,
}

fn seconds(tick: u64) -> f64 {
    tick as f64 / TICK_HZ as f64
}

/// A full scene redeclares every mine still visible to this seat.
/// Standalone readiness echoes do not replace the existing declarations.
pub(super) fn fresh_scene(batch: &[Message]) -> bool {
    batch.iter().any(|m| m.is(Opcode::SceneSettings))
        && batch.iter().any(|m| m.is(Opcode::HeroSpawn))
}

impl Effects {
    pub(super) fn reset_mines(&mut self) {
        self.unit_spawns.clear();
        self.children.reset_mines(|actor| {
            self.buffs.retain(|(target, _), _| *target != actor);
        });
    }

    #[cfg(test)]
    pub(super) fn observe(&mut self, tick: u64, batch: &[Message]) {
        self.observe_for(tick, batch, false);
    }

    #[cfg(test)]
    fn observe_for(&mut self, tick: u64, batch: &[Message], solo_rise: bool) {
        self.observe_recorded(tick, batch, solo_rise, false);
    }

    pub(super) fn observe_recorded(
        &mut self,
        tick: u64,
        batch: &[Message],
        solo_rise: bool,
        fold_blitz: bool,
    ) {
        let now = seconds(tick);
        self.children.expire(tick, |actor| {
            self.buffs.retain(|(target, _), _| *target != actor);
        });
        // An addressed renewal or cancel can arrive in any delivery on the
        // deadline tick. Fresh applications only match grants still active.
        self.buffs.retain(|_, b| b.end.is_none_or(|end| end >= now));
        self.overload_refreshes.retain(|_, at| *at == tick);
        self.standalone_timers.retain(|_, until| *until >= now);

        for message in batch {
            // Celeste's indefinite death effect is applied after ActorDeath.
            // Some streams resume without the intervening corpse cleanup.
            if message.is(Opcode::ActorDead) || message.is(Opcode::ActorRespawn) {
                if let Ok(Fields::ActorLifecycle { actor, .. } | Fields::Respawn { actor, .. }) =
                    message.fields()
                {
                    self.buffs.retain(|(target, _), buff| {
                        *target != actor
                            || buff.prefix.definition != BuffDefinition::CelesteDeathVfx.as_raw()
                    });
                }
                continue;
            }
            if matches!(
                message.known_opcode(),
                Some(
                    Opcode::EntitySpawn
                        | Opcode::TeleportTo
                        | Opcode::AutoMoveTo
                        | Opcode::ModifyVisibility
                        | Opcode::ModifyActorAttribute
                        | Opcode::ModifyActorResource
                        | Opcode::HealthImpact
                )
            ) {
                if message.is(Opcode::EntitySpawn)
                    && let Ok(spawn) = EntitySpawnBody::read_body(&message.body)
                {
                    self.unit_spawns.retain(|_, old| old.slot != spawn.slot);
                    if matches!(
                        spawn.skin,
                        EntitySpawnBody::MINION_SKIN
                            | EntitySpawnBody::JUNGLE_MINION_SKIN
                            | EntitySpawnBody::STRUCTURE_SKIN
                    ) {
                        self.unit_spawns.insert(spawn.actor, spawn);
                    }
                }
                self.children.observe(tick, message, |actor| {
                    self.buffs.retain(|(target, _), _| *target != actor);
                });
                continue;
            }
            if !matches!(
                message.known_opcode(),
                Some(
                    Opcode::ApplyBuffCompact
                        | Opcode::ApplyBuffExtended
                        | Opcode::ModifyBuffDuration
                        | Opcode::CancelBuff
                        | Opcode::TimeoutBuff
                        | Opcode::ModifyBuffMaxStacks
                        | Opcode::ModifyBuffStack
                        | Opcode::DecrementBuffStack
                        | Opcode::InitCooldown
                        | Opcode::ModifyCooldown
                        | Opcode::ActorDeath
                        | Opcode::DestroyEntity
                )
            ) {
                continue;
            }
            if let Ok(Fields::BuffApplication(app)) = message.fields() {
                // Ordinary snapshots restore ambient payouts directly. Keep
                // both Ace grants for declarations built from seat history.
                if matches!(
                    BuffDefinition::from_raw(app.prefix.definition),
                    Some(
                        // ARAL 00 #25331 accompanies a one-shot heal. The
                        // checkpoint already contains its resulting health.
                        BuffDefinition::HealPercentUsingBuffVar
                            | BuffDefinition::AmbientGoldPayout
                            | BuffDefinition::AmbientGoldStacks
                            | BuffDefinition::TreantRecovery
                            | BuffDefinition::HealingTreantBarrier
                            | BuffDefinition::MinionCaptain
                            | BuffDefinition::MinionCaptainBuff
                            | BuffDefinition::BaptistePerkEmpowered
                            | BuffDefinition::CaineCKillMarkerController
                            | BuffDefinition::CaineAmmoPerk
                            | BuffDefinition::CaineAmmoPerkTalent
                            | BuffDefinition::CaineAmmoControl
                            | BuffDefinition::CaineOutOfAmmo
                            | BuffDefinition::CaineSpeedBoost
                            | BuffDefinition::CaineBFastCast
                    )
                ) {
                    continue;
                }
                // c65272bb #17183, #39049 and #41458. 203 first declares
                // the counter, then increments it with fresh compact handles.
                // A rejoin sends its absolute count on the original handle.
                if app.extras.is_none() && replication::rise_map::power_payload(app.prefix) {
                    if !self
                        .tower_increments
                        .insert((app.prefix.target, app.prefix.instance))
                    {
                        continue;
                    }
                    if let Some(active) = self.buffs.values_mut().find(|b| {
                        b.active_at(now)
                            && b.prefix.target == app.prefix.target
                            && replication::rise_map::power_payload(b.prefix)
                    }) {
                        if active.prefix.instance != app.prefix.instance {
                            use halcyon_sim::map_5v5::OuterTurretPower;
                            let cap =
                                u32::from(OuterTurretPower::stacks(OuterTurretPower::DURATION));
                            let initial = active.extras.map_or(1, |e| u32::from(e.stacks));
                            active.stacks =
                                Some(active.stacks.unwrap_or(initial).saturating_add(1).min(cap));
                        }
                        continue;
                    }
                }
                if let Some(capacity) = scene::hero_passives::increment_capacity(&app) {
                    // Compact increments have their own untimed handles. Merge
                    // them into the original counter instead of replaying heals.
                    if let Some(counter) = self.buffs.values_mut().find(|b| {
                        b.active_at(now)
                            && b.prefix.target == app.prefix.target
                            && b.prefix.definition == app.prefix.definition
                    }) {
                        let n = counter
                            .stacks
                            .unwrap_or_else(|| counter.extras.map_or(0, |e| u32::from(e.stacks)));
                        counter.stacks = Some(n.saturating_add(1).min(capacity));
                    }
                    continue;
                }
                // A disconnected seat may miss the sale or upgrade. Replaying
                // the former controller here would also apply a retained one
                // twice alongside the current inventory in the actor snapshot.
                if scene::hero_passives::transient_launcher(app.prefix)
                    || aral::inventory::equipment::restored_by_inventory(app.prefix)
                {
                    continue;
                }
                let duration = app.prefix.duration();
                let is_shopping_delay = app.prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw();
                let end = if is_shopping_delay
                    && let Some(extras) = app.extras
                    && f32::from_bits(extras.words[0]).is_finite()
                    && f32::from_bits(extras.words[0]) > 0.
                {
                    // The unlock lands on a tick. Rounding a partial f32
                    // countdown keeps that boundary exact.
                    let countdown = f32::from_bits(extras.words[0]) * TICK_HZ as f32;
                    Some(seconds(tick.saturating_add(countdown.round() as u64)))
                } else if app.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS {
                    app.extras
                        .is_none()
                        .then(|| self.children.marker_end(app.prefix))
                        .flatten()
                        .map(seconds)
                } else if duration.is_finite() && duration > 0. {
                    let end = effect_deadline(tick, app.prefix, None);
                    Some(
                        replication::structure_effects::controller_deadline(app.prefix)
                            .map_or(end, |tick| end.min(seconds(tick))),
                    )
                } else {
                    continue;
                };
                if app.extras.is_none()
                    && app.prefix.target == app.prefix.source
                    && BuffDefinition::from_raw(app.prefix.definition)
                        .is_some_and(alpha::is_overload)
                    && let Some(key) = self.overload_refreshes.keys().find(|&&key| {
                        self.buffs.get(&key).is_some_and(|b| {
                            b.active_at(now)
                                && b.prefix.target == app.prefix.target
                                && b.prefix.source == app.prefix.source
                                && b.prefix.definition == app.prefix.definition
                                && b.prefix.instance != app.prefix.instance
                        })
                    })
                    && let Some(active) = self.buffs.get_mut(key)
                {
                    let initial = active.extras.map_or(1, |e| u32::from(e.stacks));
                    active.stacks = Some(active.stacks.unwrap_or(initial).saturating_add(1));
                    continue;
                }
                if let Some(original) = scene::rise_shop::refreshed_base_grant(app) {
                    let actor = app.prefix.target;
                    let range = (actor, 0)..=(actor, u32::MAX);
                    let is_store_grant =
                        app.prefix.definition == BuffDefinition::ShopAllowStorePurchase.as_raw();
                    // Purchase permissions (`174`) expire naturally; only the icon is
                    // cancelled. Fold self and base-keeper pulses into the first active
                    // permission and preserve seven recharge stacks (c65272bb at 50.042).
                    if let Some((_, active)) = self.buffs.range_mut(range).find(|(_, b)| {
                        b.active_at(now)
                            && (b.prefix.source == actor
                                || (is_store_grant
                                    && scene::rise_shop::is_base_keeper(b.prefix.source)))
                            && b.prefix.definition == app.prefix.definition
                            && b.extras == Some(original)
                    }) {
                        active.end = active
                            .end
                            .zip(end)
                            .map(|(previous, next)| previous.max(next));
                        continue;
                    }
                }
                // c65272bb turret 2009 grants 9671, 9828, 9970, 10077 and 10194
                // live. The 60.015 checkpoint folds them into 9671 with two
                // stacks and the last grant's 0.485 seconds.
                if tower_ramp(app.prefix)
                    && app.extras.is_none()
                    && let Some(active) = self
                        .buffs
                        .range_mut((app.prefix.target, 0)..=(app.prefix.target, u32::MAX))
                        .map(|(_, b)| b)
                        .find(|b| b.active_at(now) && tower_ramp(b.prefix))
                {
                    if active.prefix.instance != app.prefix.instance {
                        let count = active
                            .stacks
                            .unwrap_or_else(|| active.extras.map_or(1, |e| u32::from(e.stacks)));
                        active.stacks = Some(count.saturating_add(1).min(TOWER_RAMP_STACKS));
                    }
                    active.end = end;
                    continue;
                }
                use crate::abilities::hero_wire::Reapply;
                let policy = Reapply::observed(app.prefix, app.extras, solo_rise);
                if policy != Reapply::Independent
                    && let Some((&key, active)) = self
                        .buffs
                        .range_mut((app.prefix.target, 0)..=(app.prefix.target, u32::MAX))
                        .find(|(_, b)| {
                            b.active_at(now)
                                && b.prefix.source == app.prefix.source
                                && b.prefix.definition == app.prefix.definition
                                && (app.prefix.definition != BuffDefinition::RiverBonus.as_raw()
                                    || b.extras == app.extras)
                                && Reapply::observed(b.prefix, b.extras, solo_rise) == policy
                        })
                {
                    if policy == Reapply::Refresh {
                        active.end = end;
                        active.extras = app.extras;
                        continue;
                    }
                    // A replacement's subsequent mutations address the new ID.
                    self.buffs.remove(&key);
                }
                if replication::rise_map::is_checker(app.prefix) {
                    self.river_checkers.insert(
                        (app.prefix.target, app.prefix.instance),
                        ActiveBuff {
                            prefix: app.prefix,
                            extras: app.extras,
                            end: None,
                            stacks: None,
                            max_stacks: None,
                        },
                    );
                    continue;
                }
                let key = (app.prefix.target, app.prefix.instance);
                self.overload_refreshes.remove(&key);
                self.buffs.insert(
                    key,
                    ActiveBuff {
                        prefix: app.prefix,
                        extras: app.extras,
                        end,
                        stacks: None,
                        max_stacks: None,
                    },
                );
                continue;
            }
            if let Some(mutation) = message.buff_mutation() {
                let key = (mutation.target, mutation.instance);
                match mutation.change {
                    BuffChange::Duration(duration) if duration.is_finite() && duration > 0. => {
                        if let Some(buff) = self.buffs.get_mut(&key) {
                            buff.end = Some(effect_deadline(tick, buff.prefix, Some(duration)));
                            if BuffDefinition::from_raw(buff.prefix.definition)
                                .is_some_and(alpha::is_overload)
                            {
                                self.overload_refreshes.insert(key, tick);
                            }
                        }
                    }
                    _ => {
                        self.buffs.remove(&key);
                    }
                }
                continue;
            }
            if let Some(stack) = message.buff_stack() {
                let key = (stack.target, stack.instance);
                let mut remove = false;
                let mut clear_other_bloodsong = false;
                if let Some(buff) = self.buffs.get_mut(&key)
                    && buff.active_at(now)
                {
                    let clamped = buff
                        .max_stacks
                        .map_or(stack.count, |max| stack.count.min(u32::from(max)));
                    buff.stacks = Some(clamped);
                    if stack.count == 0 {
                        if NativeBuffFlags::from_raw(buff.prefix.definition)
                            .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                        {
                            remove = true;
                        } else if buff.bloodsong() {
                            clear_other_bloodsong = true;
                        }
                    }
                }
                if remove {
                    self.buffs.remove(&key);
                } else if clear_other_bloodsong {
                    self.buffs.retain(|&(target, instance), other| {
                        target != stack.target || instance == stack.instance || !other.bloodsong()
                    });
                }
                continue;
            }
            if message.is(Opcode::ModifyBuffMaxStacks)
                && let Ok(limit) = ModifyBuffMaxStacksBody::read_exact_or_padded(&message.body)
            {
                let key = (limit.target, limit.instance);
                let mut remove = false;
                if let Some(buff) = self.buffs.get_mut(&key)
                    && buff.active_at(now)
                {
                    let cap = limit.native_max_stacks();
                    buff.max_stacks = Some(cap);
                    let current = buff.stacks.unwrap_or_else(|| {
                        buff.extras.map_or(1, |extras| u32::from(extras.stacks))
                    });
                    let max = u32::from(cap);
                    if current > max {
                        buff.stacks = Some(max);
                        if max == 0
                            && NativeBuffFlags::from_raw(buff.prefix.definition)
                                .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                        {
                            remove = true;
                        }
                    }
                }
                if remove {
                    self.buffs.remove(&key);
                }
                continue;
            }
            if message.is(Opcode::DecrementBuffStack)
                && let Ok(delta) =
                    halcyon_protocol::DecrementBuffStackBody::read_exact_or_padded(&message.body)
            {
                let key = (delta.target, delta.instance);
                let mut remove = false;
                if let Some(buff) = self.buffs.get_mut(&key)
                    && buff.active_at(now)
                {
                    let initial = buff.extras.map_or(1, |extras| u32::from(extras.stacks));
                    let next = buff.stacks.unwrap_or(initial).saturating_sub(delta.count);
                    buff.stacks = Some(next);
                    if next == 0
                        && NativeBuffFlags::from_raw(buff.prefix.definition)
                            .is_some_and(NativeBuffFlags::ends_on_zero_stacks)
                    {
                        remove = true;
                    }
                }
                if remove {
                    self.buffs.remove(&key);
                }
            }
            if message.is(Opcode::InitCooldown)
                && let Ok(body) = InitCooldownBody::read_exact_or_padded(&message.body)
                && body.value.is_finite()
                && body.value >= 0.
            {
                self.standalone_timers.remove(&(body.owner, body.key));
                let rows = self.initializers.entry(body.owner).or_default();
                let cd = ActiveCooldown {
                    until: now + f64::from(body.value),
                    init: body,
                };
                if let Some(row) = rows.iter_mut().find(|row| row.init.key == body.key) {
                    *row = cd;
                } else {
                    rows.push(cd);
                }
            }
            if message.is(Opcode::ModifyCooldown)
                && let Ok(body) = ModifyCooldownBody::read_exact_or_padded(&message.body)
                && let Some(mode) = body.cooldown_mode()
                && body.value.is_finite()
            {
                let until = if let Some(row) = self
                    .initializers
                    .get_mut(&body.owner)
                    .and_then(|rows| rows.iter_mut().find(|row| row.init.key == body.key))
                {
                    &mut row.until
                } else {
                    self.standalone_timers
                        .entry((body.owner, body.key))
                        .or_insert(now)
                };
                *until = match mode {
                    CooldownMode::Set => now + f64::from(body.value.max(0.)),
                    CooldownMode::Adjust => until.max(now) + f64::from(body.value),
                };
            }
            if let Ok(Fields::ActorDeath { victim, .. }) = message.fields() {
                self.children.remove(victim);
                self.unit_spawns.remove(&victim);
                self.buffs.retain(|(target, _), buff| {
                    *target != victim || buff.persistent_controller()
                        || buff.bloodsong()
                        // Fold and Rise cancel the original infusion after respawn.
                        // ARAL retires its wire slot on death.
                        || ((solo_rise || fold_blitz) && buff.infusion())
                        || idris::permanent_paths(buff.prefix).is_some()
                        || replication::rise_map::survives_death(buff.prefix)
                        || buff.prefix.definition == BuffDefinition::LyraBulwarkImmunity.as_raw()
                        // c65272bb Alpha keeps instance 10202 through the
                        // next death, with the same deadline as Reboot 048A.
                        || (buff.prefix.definition == BuffDefinition::RebootCooldown.as_raw()
                            && buff.prefix.source == victim && buff.end.is_some())
                });
            }
            if message.is(Opcode::DestroyEntity)
                && let Ok(body) =
                    halcyon_protocol::DestroyEntityBody::read_exact_or_padded(&message.body)
            {
                self.children.remove(body.actor);
                self.unit_spawns.remove(&body.actor);
                self.buffs.retain(|(target, _), _| *target != body.actor);
                self.river_checkers
                    .retain(|(target, _), _| *target != body.actor);
                self.initializers.remove(&body.actor);
                self.standalone_timers
                    .retain(|(target, _), _| *target != body.actor);
            }
        }
        self.standalone_timers.retain(|_, until| *until > now);
    }

    fn append_initializers(
        &self,
        tick: u64,
        owner: u32,
        out: &mut Batch,
        rise: Option<&RiseAbilityTimers>,
    ) {
        if let Some(rows) = self.initializers.get(&owner) {
            let now = seconds(tick);
            out.extend(
                rows.iter()
                    .filter(|row| {
                        rise.is_none()
                            || !crate::abilities::cooldowns::rise_inventory_key(row.init.key)
                    })
                    .map(|row| {
                        let mut init = row.init;
                        init.value = (row.until - now).max(0.) as f32;
                        if rise.is_none()
                            && init.key == crate::abilities::cooldowns::ALPHA_REBOOT_KEY
                        {
                            init.flags[0] = u8::from(init.value == 0.);
                        }
                        if let Some(timers) = rise {
                            timers.apply(&mut init);
                        }
                        init.encode()
                    }),
            );
        }
    }

    #[cfg(test)]
    fn append(&self, tick: u64, visible: &BTreeSet<u32>, out: &mut Batch) {
        self.append_snapshot(tick, visible, out, false);
    }

    #[cfg(test)]
    fn append_snapshot(
        &self,
        tick: u64,
        visible: &BTreeSet<u32>,
        out: &mut Batch,
        solo_rise: bool,
    ) {
        self.append_observed(
            tick,
            TickPhase::Before,
            visible,
            &BTreeSet::new(),
            out,
            solo_rise,
        );
        if solo_rise {
            promote_rise_grants(out);
        }
    }

    fn append_observed(
        &self,
        tick: u64,
        phase: TickPhase,
        visible: &BTreeSet<u32>,
        masked_blitz: &BTreeSet<u32>,
        out: &mut Batch,
        solo_rise: bool,
    ) {
        let now = seconds(tick);
        let devices = scouts::declared(out);
        // A public death identifies a source on reconnect and seek. Check
        // the declarations actually sent, without adding recipients to sight.
        let roster_hp: BTreeMap<_, _> = out
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .filter_map(|m| HeroSpawnBody::read_summary_prefix(&m.body).ok())
            .map(|hero| (hero.actor, hero.hp))
            .collect();
        let declared_units: BTreeSet<_> = out
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .filter_map(|m| {
                EntitySpawnBody::read_body(&m.body)
                    .ok()
                    .map(|body| body.actor)
            })
            .collect();
        let mut ordered: Vec<_> = self
            .river_checkers
            .iter()
            .chain(self.buffs.iter())
            .collect();
        ordered.sort_by_key(|(key, _)| *key);
        for (_, buff) in ordered {
            // The ARAL scene already restores public opening and respawn
            // visits. Only a witnessed ordinary visit needs the cache.
            if buff.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw()
                && out.iter().any(|m| {
                    matches!(m.fields(),
                    Ok(Fields::BuffApplication(app)) if app.prefix.target == buff.prefix.target
                        && app.prefix.definition == buff.prefix.definition)
                })
            {
                continue;
            }
            let meter = buff.bloodsong()
                || NativeBuffFlags::from_raw(buff.prefix.definition)
                    .is_some_and(|flags| !flags.ends_on_zero_stacks());
            // A hidden living hero still has its public map rules. A corpse
            // declaration omits scene passives until the hero returns.
            let roster_rule = roster_hp.get(&buff.prefix.target).is_some_and(|&hp| {
                buff.roster_rule()
                    && (hp > 0. || !scene::hero_passives::persists_through_death(buff.prefix))
            });
            // ff8a37e1 #28068..32118: a dead Idris keeps his path until
            // the component debit, then gains the replacement before revival.
            // Only replay a witnessed permanent path on a declared corpse.
            let dead_path = !solo_rise
                && !masked_blitz.contains(&buff.prefix.target)
                && roster_hp
                    .get(&buff.prefix.target)
                    .is_some_and(|&hp| hp <= 0.)
                && idris::permanent_paths(buff.prefix).is_some();
            // ARAL 01 #640..39768 and 02 #14390..27951: public
            // counters keep their original instance through fog and death.
            // A tower's 0447 likewise consumes its opening protection.
            // ARAL can refresh a witnessed timer while
            // either hero is masked. Both roster slots must already exist.
            let roster_timer = matches!(
                BuffDefinition::from_raw(buff.prefix.definition),
                Some(
                    BuffDefinition::ViolaAShield
                        | BuffDefinition::BlackfeatherHeartThrob
                        | BuffDefinition::KrulSpectralSmiteDebuff
                        | BuffDefinition::FlickerBSlow
                )
            ) && buff.end.is_some_and(|end| end > now)
                && roster_hp
                    .get(&buff.prefix.target)
                    .is_some_and(|&hp| hp > 0.)
                && roster_hp.contains_key(&buff.prefix.source);
            // Last Rites defers indicator changes until the target returns
            // to sight. Keep the last delivered indicator on its original
            // pair of declared heroes, without consulting current health in fog.
            let last_rites = buff.prefix.definition == BuffDefinition::CaineCKillMarkerPfx.as_raw()
                && buff.end.is_none()
                && roster_hp
                    .get(&buff.prefix.target)
                    .is_some_and(|&hp| hp > 0.)
                && roster_hp.contains_key(&buff.prefix.source);
            let masked = roster_rule
                || last_rites
                || roster_timer
                || dead_path
                || (buff.roster_self_grant()
                    && roster_hp
                        .get(&buff.prefix.target)
                        .map_or_else(|| masked_blitz.contains(&buff.prefix.target), |&hp| hp > 0.))
                || (buff.roster_counter()
                    && roster_hp
                        .get(&buff.prefix.target)
                        .is_some_and(|&hp| hp > 0.))
                || (buff.masked_counter()
                    && (visible.contains(&buff.prefix.target)
                        || masked_blitz.contains(&buff.prefix.target)
                        || declared_units.contains(&buff.prefix.target))
                    && (visible.contains(&buff.prefix.source)
                        || masked_blitz.contains(&buff.prefix.source)
                        || declared_units.contains(&buff.prefix.source)))
                || (roster_hp.contains_key(&buff.prefix.target)
                    && (blitz::observed_controller(buff) || buff.infusion()))
                || ((buff.prefix.target == buff.prefix.source || buff.prefix.source == u32::MAX)
                    && declared_units.contains(&buff.prefix.target)
                    && buff.prefix.definition == BuffDefinition::TurretInvulnerable.as_raw());
            // Ordinary snapshots already carry authoritative Ace. A masked
            // Fold hero (like a hidden lane unit) can receive a refresh
            // without reappearing. Only replay this seat's observed timer.
            let ace = match BuffDefinition::from_raw(buff.prefix.definition) {
                Some(BuffDefinition::Ace) => Some((
                    halcyon_sim::AceBuff::Regeneration,
                    masked_blitz.contains(&buff.prefix.target),
                )),
                Some(BuffDefinition::MinionAce) => Some((
                    halcyon_sim::AceBuff::Minion,
                    declared_units.contains(&buff.prefix.target),
                )),
                _ => None,
            };
            if let Some((kind, declared)) = ace {
                if !visible.contains(&buff.prefix.target)
                    && declared
                    && buff.prefix.source == buff.prefix.target
                    && let Some(end) = buff.end.filter(|&end| end > now)
                    && let Some(actor) = buff.prefix.target.checked_sub(messages::wire_id(0).into())
                    && let Some(instance) = buff
                        .prefix
                        .instance
                        .checked_sub(messages::wire_id(0).into())
                {
                    replication::ace::append(
                        out,
                        actor,
                        halcyon_sim::AceEffect {
                            instance,
                            remaining_ticks: ((end - now) * TICK_HZ as f64).round() as u64,
                            buff: kind,
                        },
                        halcyon_sim::AceChange::Apply { level_up: false },
                    );
                }
                continue;
            }
            // ARAL retains hidden roster slots. A witnessed Bright Bulwark
            // immunity survives both loss of sight and death. Restore its
            // remaining time only on an actually declared recipient.
            let immunity = buff.prefix.definition == BuffDefinition::LyraBulwarkImmunity.as_raw()
                && !visible.contains(&buff.prefix.target)
                && !masked_blitz.contains(&buff.prefix.target)
                && roster_hp.contains_key(&buff.prefix.target);
            let posthumous = visible.contains(&buff.prefix.target)
                && roster_hp
                    .get(&buff.prefix.source)
                    .is_some_and(|&hp| hp <= 0.);
            if !(visible.contains(&buff.prefix.target) || masked || immunity)
                || (devices.contains(&buff.prefix.target) && scouts::controller(buff.prefix))
                || (solo_rise && scene::rise_shop::keeper_self_effect(buff.prefix))
                || (!masked
                    && buff.prefix.source != u32::MAX
                    && !visible.contains(&buff.prefix.source)
                    && !masked_blitz.contains(&buff.prefix.source)
                    && !posthumous
                    && !self.children.field_controller(buff.prefix))
                || (!meter && buff.stacks == Some(0))
            {
                continue;
            }
            let mut prefix = buff.prefix;
            let mut extras = buff.extras;
            let mut stacks = buff.stacks;
            // All Solo checkpoint effects are extended. ARAL mines
            // use the compact declarations from their live reconnect.
            let extended =
                solo_rise || tower_ramp(prefix) || self.children.extended_grant(prefix.target);
            if extended {
                extras.get_or_insert(SINGLE_STACK);
            }
            // A zero level still declares the meter. All thirteen subsequent
            // Solo checkpoints carry its count inside 043F instead of a new 0443.
            if (meter || extended)
                && let Some(extra) = extras.as_mut()
                && let Some(count) = stacks.and_then(|n| u16::try_from(n).ok())
            {
                extra.stacks = count;
                stacks = None;
            }
            if let Some(end) = buff.end {
                let mut remaining = (end - now) as f32;
                let shopping_delay = prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw();
                if remaining < 0. || (remaining == 0. && phase == TickPhase::After) {
                    continue;
                }
                // A pre-tick seek must declare the handle before this tick's
                // 0445 (shopping delay) or 0441 (Core Overload). Give the
                // latter one tick to receive the renewal, even if split.
                if remaining == 0. && !shopping_delay {
                    if !BuffDefinition::from_raw(prefix.definition).is_some_and(alpha::is_overload)
                    {
                        continue;
                    }
                    remaining = 1. / TICK_HZ as f32;
                }
                if shopping_delay {
                    // c65272bb.1 keeps the original 10.0 s operand once the
                    // countdown is spent. Zero seconds is not recordable.
                    if remaining > 0.
                        && let Some(extra) = extras.as_mut()
                    {
                        extra.words[0] = remaining.to_bits();
                    }
                } else if prefix.definition == BuffDefinition::RebootCooldown.as_raw() {
                    prefix.duration_bits = BuffPrefix::truncated_duration_bits(remaining);
                } else {
                    prefix.set_duration(remaining);
                }
            }
            if let Ok(application) = (BuffApplication {
                prefix,
                extras,
                suffix: &[],
            })
            .to_message()
            {
                out.push(application);
                if let Some((weapon, crystal)) = idris::permanent_paths(prefix) {
                    idris::restore_path(out, prefix.target, weapon, crystal);
                }
                if let Some(count) = stacks
                    && let Ok(stack) = (halcyon_protocol::BuffStack {
                        target: prefix.target,
                        instance: prefix.instance,
                        count,
                        suffix: &[],
                    })
                    .to_message()
                {
                    out.push(stack);
                }
                if let Some(max) = buff.max_stacks {
                    out.push(
                        ModifyBuffMaxStacksBody {
                            target: prefix.target,
                            instance: prefix.instance,
                            max_stacks: u32::from(max),
                        }
                        .encode(),
                    );
                }
            }
        }
        for (&(owner, key), &until) in &self.standalone_timers {
            if solo_rise && crate::abilities::cooldowns::rise_inventory_key(key) {
                continue;
            }
            if visible.contains(&owner) && until > now {
                let value = (until - now) as f32;
                out.push(
                    ModifyCooldownBody::from_mode(owner, key, value, CooldownMode::Set).encode(),
                );
            }
        }
    }
}

const SINGLE_STACK: BuffExtras = BuffExtras {
    stacks: 1,
    words: [0; 4],
};

const TOWER_RAMP_STACKS: u32 = 2;

fn tower_ramp(prefix: BuffPrefix) -> bool {
    prefix.target == prefix.source && prefix.definition == BuffDefinition::TurretDamageAmp.as_raw()
}

/// c65272bb reserves compact applications for new live instances. Normalize
/// the completed checkpoint, including grants supplied directly by the scene.
fn promote_rise_grants(batch: &mut [Message]) {
    for message in batch {
        if message.is(Opcode::ApplyBuffCompact)
            && let Ok(Fields::BuffApplication(mut app)) = message.fields()
            && app.suffix.iter().all(|&b| b == 0)
        {
            app.extras = Some(SINGLE_STACK);
            app.suffix = &[];
            *message = app.to_message().expect("checkpoint grant");
        }
    }
}

/// A rejoin response and its checkpoint describe the same instant. Suppress
/// only identical declarations already restored, never a later live refresh,
/// a different stack count or a repeated additive change.
pub(super) fn remove_restored_effects(checkpoint: &[Message], opening: &mut Batch) {
    let devices = scouts::declared(checkpoint);
    // Compact live grants can have a one-stack extended counterpart.
    // Compare the entire prefix, including duration and source.
    let compact = checkpoint
        .iter()
        .filter_map(|m| {
            if !m.is(Opcode::ApplyBuffExtended) {
                return None;
            }
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            (app.extras == Some(SINGLE_STACK) && app.suffix.is_empty()).then_some(app.prefix)
        })
        .collect::<Vec<_>>();
    let effect = |message: &Message| {
        matches!(
            message.known_opcode(),
            Some(
                Opcode::ApplyBuffCompact
                    | Opcode::ApplyBuffExtended
                    | Opcode::ModifyBuffMaxStacks
                    | Opcode::ModifyBuffStack
                    | Opcode::InitCooldown
                    | Opcode::ActorUndead
            )
        )
    };
    let restored = checkpoint
        .iter()
        .filter(|m| effect(m))
        .map(|m| (m.opcode, m.body.as_slice()))
        .collect::<BTreeSet<_>>();
    // The reconnect declaration carries the same cumulative C bonus as
    // the checkpoint. Consume only its first copy, preserving later learns.
    let range = |m: &Message| {
        let row = AttributeChange::read(m)?;
        (row.index == halcyon_sim::NativeItemStat::AttackRange.wire_index()
            && row.source == u32::MAX
            && row.layer == 1
            && row.set_mode == 0)
            .then_some((row.actor, row.value.to_bits()))
    };
    let mut range_baselines: BTreeSet<_> = checkpoint.iter().filter_map(range).collect();
    opening.retain(|m| {
        if range(m).is_some_and(|bonus| range_baselines.remove(&bonus)) {
            return false;
        }
        if let Some(hp) = halcyon_protocol::ResourceChange::read(m)
            && hp.resource() == halcyon_protocol::ActorResource::Hp
            && hp.set_mode == 1
            && devices.contains(&hp.actor)
        {
            return !checkpoint.contains(m);
        }
        if m.is(Opcode::ApplyBuffCompact)
            && matches!(m.fields(), Ok(Fields::BuffApplication(app))
                if app.suffix.iter().all(|&b| b == 0) && compact.contains(&app.prefix))
        {
            return false;
        }
        !effect(m) || !restored.contains(&(m.opcode, m.body.as_slice()))
    });
}

/// A keyframe starts with its redacted roster and ends at SceneLoadedDismiss.
pub(crate) fn prefix_len(batch: &[Message]) -> Option<usize> {
    let roster = batch
        .iter()
        .take_while(|m| m.is(Opcode::PlayerInfo))
        .count();
    if roster == 0
        || !batch
            .get(roster)
            .is_some_and(|m| m.is(Opcode::MatchSettings))
        || !batch
            .get(roster + 1)
            .is_some_and(|m| m.is(Opcode::SceneSettings))
    {
        return None;
    }
    batch
        .iter()
        .position(|m| m.is(Opcode::SceneLoadedDismiss))
        .map(|n| n + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::manager::Rooms;
    use halcyon_protocol::{
        EntitySpawnBody, MASK_FULL, MASK_HIDDEN, ModifyVisibilityBody, VISIBILITY_BIT_NORMAL,
        VISIBILITY_BIT_STEALTH,
    };
    use halcyon_types::{MatchHost, Reservation};
    use uuid::Uuid;

    fn checkpoint_heroes(batch: &[Message]) -> Vec<HeroSpawnBody> {
        batch
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| {
                assert_eq!(m.body.len(), 746);
                HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap()
            })
            .collect()
    }

    #[test]
    fn control_clocks_keep_the_last_live_tick_and_drop_the_expired_grant() {
        use aral::fixtures::bytes;
        // b98d3255 at 59.4 and ff8a37e1 at 259.65 each have four
        // simulation ticks left at the next ten-second boundary. The
        // Solo tower slow at 849.7 expires exactly on that boundary.
        for (body, start, ticks, elapsed, expected, solo) in [
            (
                "000005e1000005e03a66004006040016",
                1188,
                16,
                12,
                0x3266,
                false,
            ),
            (
                "00000c1d000005df3866004642040016",
                5193,
                11,
                7,
                0x3266,
                false,
            ),
            (
                "000005dd000005e13999004002040016",
                4627,
                14,
                4,
                0x3800,
                false,
            ),
            (
                "000005e2000007d734cd004007060023000000000000",
                16994,
                6,
                2,
                0x3266,
                true,
            ),
            (
                "000005dc000005e13ccd0040010a002e000000000000",
                4337,
                24,
                2,
                0x3c66,
                true,
            ),
        ] {
            let live = Message::known(Opcode::ApplyBuffCompact, bytes(body));
            let Fields::BuffApplication(app) = live.fields().unwrap() else {
                panic!()
            };
            let mut prefix = app.prefix;
            let visible = BTreeSet::from([prefix.target, prefix.source]);
            let mut effects = Effects::default();
            effects.observe(start, &[live]);
            let snapshot = |tick| {
                let mut out = vec![];
                effects.append_snapshot(tick, &visible, &mut out, solo);
                out
            };
            for (offset, remaining) in [(elapsed, expected), (ticks - 1, 0x2a66)] {
                let out = snapshot(start + offset);
                let [grant] = out.as_slice() else {
                    panic!("{body}")
                };
                let Fields::BuffApplication(restored) = grant.fields().unwrap() else {
                    panic!()
                };
                prefix.duration_bits = remaining;
                assert_eq!(restored.prefix, prefix, "{body}");
                assert_eq!(restored.extras, solo.then_some(SINGLE_STACK));
                let reconnect = BuffApplication {
                    prefix,
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .unwrap();
                let mut opening = vec![reconnect];
                remove_restored_effects(&out, &mut opening);
                assert!(opening.is_empty(), "{body}");
            }
            assert!(snapshot(start + ticks).is_empty(), "{body}");
            effects.observe(start + ticks + 1, &[]);
            assert!(effects.buffs.is_empty(), "{body}");
        }
    }

    #[test]
    fn fractional_stuns_keep_their_own_clocks_and_rejoin_refreshes() {
        use aral::fixtures::bytes;
        // ARAL 00 #73818 (Lance) and 07 #8268 (Varya). Neither
        // declaration is an encoding of an integral number of ticks.
        for (body, remaining) in [
            ("000005dc000005e13d3c0000330f0016000000000000", 0x3cd6),
            ("000005df000005de2fae0000119a0016000000000000", 0x251e),
        ] {
            let live = Message::known(Opcode::ApplyBuffCompact, bytes(body));
            let Fields::BuffApplication(app) = live.fields().unwrap() else {
                panic!()
            };
            let prefix = app.prefix;
            let mut effects = Effects::default();
            effects.observe(198, std::slice::from_ref(&live));
            let mut out = vec![];
            effects.append_snapshot(200, &BTreeSet::from([prefix.target]), &mut out, true);
            assert!(out.is_empty());
            let visible = BTreeSet::from([prefix.target, prefix.source]);
            effects.append_snapshot(200, &visible, &mut out, true);
            assert!(matches!(out.as_slice(), [m] if matches!(m.fields(),
                Ok(Fields::BuffApplication(app)) if app.prefix.duration_bits == remaining)));
            let mut refresh = vec![live.clone()];
            remove_restored_effects(&out, &mut refresh);
            assert_eq!(refresh, [live]);
            effects.observe(200, &[Message::actor_death(prefix.target, prefix.source)]);
            out.clear();
            effects.append(201, &visible, &mut out);
            assert!(out.is_empty());
        }
    }

    #[test]
    fn control_duration_updates_and_cancels_address_only_the_live_instance() {
        use aral::fixtures::bytes;
        let mut effects = Effects::default();
        let visible = BTreeSet::from([1505, 1504]);
        let live = Message::known(
            Opcode::ApplyBuffCompact,
            bytes("000005e1000005e03a66004006040016"),
        );
        effects.observe(100, std::slice::from_ref(&live));
        let update = |raw| Message::known(Opcode::ModifyBuffDuration, bytes(raw));
        effects.observe(102, &[update("000005e1004006043e99999a0000")]);
        let mut out = vec![];
        effects.append(108, &visible, &mut out);
        assert!(out.is_empty());
        effects.observe(110, &[live]);
        effects.observe(113, &[update("000005e1004006043df5c28f0000")]);
        effects.observe(
            114,
            &[Message::known(
                Opcode::CancelBuff,
                bytes("000005e100400605000000000000"),
            )],
        );
        effects.append(115, &visible, &mut out);
        assert!(matches!(out.as_slice(), [m] if matches!(m.fields(),
            Ok(Fields::BuffApplication(app)) if app.prefix.duration_bits == 0x251f)));
        effects.observe(
            115,
            &[Message::known(
                Opcode::CancelBuff,
                bytes("000005e100400604000000000000"),
            )],
        );
        assert!(effects.buffs.is_empty());
    }

    fn aral_seek_room() -> (Rooms, Uuid) {
        aral_seek_room_with_data(None)
    }

    fn aral_seek_room_with_data(data: Option<Arc<halcyon_data::GameData>>) -> (Rooms, Uuid) {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, data);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: KnownQueue::CasualAral.as_str().into(),
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        (rooms, id)
    }

    #[tokio::test]
    async fn aral_seek_resumes_the_last_skedaddle_step_and_published_route() {
        use halcyon_sim::{Command, HeroAbilityEvent, Position};
        crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Gwen, |room, _| {
            let start = room.world.tick;
            let cast = HeroAbilityEvent::Skedaddle {
                source: 1,
                immunity_instance: 700,
                speed_instance: 701,
                immunity_seconds: 0.5,
                speed_seconds: 2.2,
                talent_reset: true,
            };
            crate::abilities::publish_before_impacts(room, &[cast.into()]);
            let expiry = start + 44;
            room.world.tick = expiry - 3;
            let goal = Position { x: 12., y: 4. };
            room.world.command(1, Command::MoveTo(goal)).unwrap();
            room.world.step();
            let route = point_move::destination(16, goal);
            let seek = |room: &Room, tick| Snapshot::capture(room, 0, tick).render_timeline(&[]);
            assert!(!seek(room, expiry - 1).contains(&route));
            room.scene_views[0]
                .mirror
                .observe_batch(std::slice::from_ref(&route), room.world.tick);
            let batch = seek(room, expiry - 1);
            let grants = |messages: &[Message]| {
                messages
                    .iter()
                    .filter_map(|m| match m.fields() {
                        Ok(Fields::BuffApplication(b)) if b.prefix.target == 1500 => Some(b.prefix),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                grants(&batch),
                [BuffPrefix::timed_self(
                    1500,
                    701 + u32::from(messages::wire_id(0)),
                    BuffDefinition::GwenBActiveSpeed,
                    0.05,
                )]
            );
            let speed = batch
                .iter()
                .position(|m| m.is(Opcode::ApplyBuffCompact))
                .unwrap();
            let movement = batch.iter().position(|m| *m == route).unwrap();
            assert!(speed < movement);
            assert!(grants(&seek(room, expiry)).is_empty());
        });
    }

    #[tokio::test]
    async fn aral_seek_caps_an_overheal_before_the_next_impact_without_exposing_current_hp() {
        use crate::replication::SeatTickFrame;
        use halcyon_protocol::{ActorResource, HealthImpactType, ResourceChange};
        use tokio::sync::{mpsc, watch};

        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        let (tx, mut rx) = mpsc::channel(4);
        room.seats[0].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let maximum = room.world.entities.max_hp(3) + 150.;
        room.world.entities.set_max_hp(3, maximum);
        room.world.entities.set_hp(3, 25.);
        assert!(!room.world.visible_index(0, 3));
        let observed = |room: &Room| {
            Snapshot::capture(room, 0, room.world.tick)
                .actors
                .into_iter()
                .filter(|m| m.is(Opcode::HeroSpawn))
                .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
                .find(|h| h.actor == 1503)
                .unwrap()
        };
        let before = observed(&room);
        assert_eq!(before.max_hp_pct, 0.);
        assert!(before.max_hp_bonus > 0.);
        assert_eq!(before.max_hp + before.max_hp_bonus, maximum);
        let last_hp = ResourceChange {
            actor: 1503,
            index: ActorResource::Hp.raw(),
            value: maximum - 0.8,
            set_mode: 1,
            flags: [1, 0],
        };
        let regen =
            aral::fixtures::indexed(include_str!("../../modes/aral/fixtures/hero_regen.tsv"))
                .find_map(|(g, i, m)| (g == 6 && i == 5716).then_some(m))
                .unwrap();
        let mut frame = SeatTickFrame::default();
        frame.phase4_impacts_health.extend([
            last_hp.message(),
            regen.clone(),
            Message::health_impact(
                1503,
                1500,
                -37.,
                messages::STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            ),
        ]);
        room.flush_seat_frames(vec![frame]);
        let sent = rx.try_recv().unwrap().into_records();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[1], regen);
        assert_eq!(
            room.scene_views[0].mirror.get(4).unwrap().last_known_hp,
            maximum - 37.
        );
        assert_eq!(observed(&room).hp, maximum - 37.);
        // A stale pre-sale mirror cannot overflow a reduced public limit.
        room.world.entities.set_max_hp(3, maximum - 150.);
        assert_eq!(observed(&room).hp, maximum - 150.);
        room.world.entities.set_hp(3, 0.);
        room.world.entities.set_respawn(3, 10 * TICK_HZ);
        assert_eq!(observed(&room).hp, 0.);
    }

    // b98d3255 #24029..24067. Seek between the alternate play and
    // impact. The teammate must see the same instance through contact.
    #[tokio::test]
    async fn aral_amael_tank_impact_does_not_restart_release_sight() {
        use crate::transport::{
            micro_trace_tests::Observer,
            sync_equivalence_tests::{Client, aral_room_with_heroes},
        };
        use halcyon_protocol::{ImpactBody, PlayTargetAbilityBody};
        use halcyon_sim::{BasicItem, Command, Position};
        let (rooms, shared) = aral_room_with_heroes(
            0xb98d3255,
            ["Amael", "Idris", "Baron", "Ringo", "Ardan", "Gwen"],
        );
        let mut client = Client::from_room(KnownQueue::CasualAral, rooms, shared);
        client.step(&[]);
        client
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_gold(0, 20000);
        for item in [458, 499, 460, 477, 467, 504, 505, 500] {
            client.step(&[(1, Command::Buy(BasicItem::from_template(item).unwrap()))]);
        }
        let (victim, wire) = (0..60 * TICK_HZ)
            .find_map(|_| {
                client.step(&[]);
                let mut room = client.room.lock().unwrap();
                let w = &mut room.world;
                let tank = (0..w.entities.len()).find(|&j| {
                    w.entities[j].type_id == halcyon_data::EntityTemplate::TankMinion.as_raw()
                        && w.entities[j].team == 1
                })?;
                let pos = Position {
                    x: f32::from_bits(0xc215_91b8),
                    y: f32::from_bits(0x40a4_0d2d),
                };
                w.practice_add_levels(1, 7 - w.entities.level(0)).unwrap();
                w.entities.set_hp(0, 500.);
                w.entities.set_position(0, pos);
                w.entities.set_position(
                    tank,
                    Position {
                        x: pos.x + 1.,
                        ..pos
                    },
                );
                let id = w.entities[tank].id;
                room.attack_swing_parity.insert(1, true);
                Some((id, u32::from(messages::wire_id(id))))
            })
            .unwrap();
        client.step(&[]);
        let (mut observer, opening) = Observer::join_with_opening(&client, 2);
        let mut effects = Effects::default();
        effects.observe(client.room.lock().unwrap().world.tick, &opening);
        let mut plays = vec![];
        let mut reveals = vec![];
        let mut hits = vec![];
        let sight = |m: &Message| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == 1500
                    && b.prefix.definition == BuffDefinition::Revealed.as_raw() =>
            {
                Some((b.prefix.instance, b.prefix.duration_bits))
            }
            _ => None,
        };
        for i in 0..14 {
            let attack = [(1, Command::Attack(victim))];
            client.step(if i == 0 { &attack } else { &[] });
            let batch = observer.drain();
            let room = client.room.lock().unwrap();
            effects.observe(room.world.tick, &batch);
            for m in &batch {
                if m.is(Opcode::PlayTargetAbility) {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if (play.actor, play.target) == (1500, wire) {
                        plays.push(play.selector);
                    }
                }
                if let Some(grant) = sight(m) {
                    assert!(hits.is_empty());
                    reveals.push(grant);
                    let checkpoint = Snapshot::capture(&room, 2, room.world.tick).render(&effects);
                    assert_eq!(
                        checkpoint.iter().filter_map(sight).collect::<Vec<_>>(),
                        [grant]
                    );
                }
                if m.is(Opcode::HealthImpact) {
                    let hit = ImpactBody::read_body(&m.body).unwrap();
                    if (hit.source, hit.target) == (1500, wire)
                        || (hit.source, hit.target) == (u32::MAX, 1500)
                    {
                        hits.push((hit.operand.to_bits(), hit.word, hit.byte, hit.flag));
                    }
                }
            }
            if !hits.is_empty() {
                break;
            }
        }
        assert_eq!(plays, [9]);
        assert_eq!(reveals.len(), 1);
        assert_eq!(reveals[0].1, 0x4066);
        assert_eq!(hits, [(0xc331_0000, 5, 0, 0), (0x418d_999a, 5, 0, 0)]);
    }

    #[tokio::test]
    async fn solo_contact_checkpoints_keep_the_release_sight_without_an_impact_refresh() {
        use crate::protocol_invariants_tests::confirm_solo_roster;
        use crate::transport::sync_equivalence_tests::Client;
        use halcyon_protocol::{ImpactBody, ce::KnownQueue};
        use halcyon_sim::{BasicItem, Command, Position};

        // The named opponent, assistance and both levels must be fixed
        // before playing the swing. Solo freezes the assisted side at join.
        for (opening, level, alternate) in [
            (8671, 1, false),
            (9641, 1, true),
            (27438, 2, false),
            (29412, 2, true),
            (23108, 1, false),
        ] {
            let chain = opening == 23108;
            let (hero, enemy) = if chain {
                ("Varya", "Baron")
            } else {
                ("Inara", "Idris")
            };
            let queue = KnownQueue::SoloBots;
            let (rooms, _, room, _, _) = confirm_solo_roster(
                queue.as_str(),
                Some(&[hero, "Tony", "Skye", "Alpha", "Lance", enemy]),
                Some(halcyon_data::BotDifficulty::VeryEasy),
                None,
            );
            let mut client = Client::from_room(queue, rooms, room);
            {
                let mut room = client.room.lock().unwrap();
                for seat in 1..10 {
                    room.world.entities[seat].bot = false;
                }
            }
            client.step(&[]);
            if chain {
                for _ in 0..2 {
                    client.step(&[(1, Command::Buy(BasicItem::CrystalBit))]);
                }
            } else {
                // #8479 shows Idris already knows Shroudstep. This is
                // the prerequisite for his seven-second 826 lockout.
                client.step(&[
                    (1, Command::Buy(BasicItem::StormguardBanner)),
                    (6, Command::Learn(halcyon_sim::AbilitySlot::A)),
                ]);
            }
            for _ in 0..25 {
                client.step(&[]);
            }
            let (source, target) = {
                let mut room = client.room.lock().unwrap();
                room.attack_swing_parity.insert(1, alternate);
                let world = &mut room.world;
                for seat in [0, 5] {
                    world
                        .practice_add_levels(world.entities[seat].id, level - 1)
                        .unwrap();
                }
                world.entities.set_position(0, Position::default());
                world.entities.set_position(5, Position { x: 1., y: 0. });
                (
                    u32::from(messages::wire_id(1)),
                    u32::from(messages::wire_id(6)),
                )
            };
            let start = client.history.len();
            client.step(&[(1, Command::Attack(6))]);
            for _ in 0..17 {
                client.step(&[]);
            }
            let mut sights = vec![];
            let mut plays = vec![];
            let mut hits = vec![];
            let mut lockouts = 0;
            for (_, batch) in &client.history[start..] {
                for m in batch {
                    if m.is(Opcode::PlayTargetAbility) {
                        let play =
                            halcyon_protocol::PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                                .unwrap();
                        if (play.actor, play.target) == (source, target) {
                            plays.push(play.selector);
                        }
                    }
                    if m.is(Opcode::HealthImpact) {
                        let hit = ImpactBody::read_body(&m.body).unwrap();
                        if (hit.source, hit.target) == (source, target) {
                            hits.push((hit.operand.to_bits(), hit.word, hit.byte, hit.flag));
                        }
                    }
                    if let Ok(Fields::BuffApplication(b)) = m.fields() {
                        let p = b.prefix;
                        if p.target == source
                            && p.source == source
                            && matches!(
                                BuffDefinition::from_raw(p.definition),
                                Some(BuffDefinition::Revealed | BuffDefinition::GloballyVisible)
                            )
                        {
                            sights.push((p.definition, p.instance));
                        }
                        if p.target == target
                            && p.definition == BuffDefinition::IdrisABarrierLockout.as_raw()
                        {
                            assert_eq!(hits.len(), 1);
                            lockouts += 1;
                        }
                    }
                }
            }
            let expected = if chain {
                vec![
                    (0xc2c0_2614, 5, 1, 0),
                    (0xc280_ecf6, 1, 1, 0),
                    (0xbf4b_2cb3, 5, 0, 0),
                ]
            } else {
                vec![(if level == 1 { 0xc284_0000 } else { 0xc28a_54f5 }, 5, 0, 0)]
            };
            assert_eq!(hits, expected, "{opening} level {level}, sights {sights:?}");
            assert_eq!(
                plays,
                [if chain {
                    13
                } else if alternate {
                    10
                } else {
                    9
                }]
            );
            assert_eq!(lockouts, usize::from(!chain));
            assert_eq!(sights.iter().map(|s| s.0).collect::<Vec<_>>(), [61, 66]);
            let room = client.room.lock().unwrap();
            let frame =
                Snapshot::capture(&room, 0, room.world.tick).render_timeline(&client.history);
            for (definition, instance) in sights {
                assert!(frame.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.target == source && b.prefix.definition == definition && b.prefix.instance == instance)), "{opening}: {definition} / {instance}");
            }
        }
    }

    #[tokio::test]
    async fn aral_seek_expires_both_spitfire_burns_on_the_last_pulse() {
        use crate::transport::micro_trace_tests::replay_client;
        use halcyon_protocol::ImpactBody;

        let (mut client, start) = replay_client("aral_skaarf_pierce_burn");
        let cast = client.history[start].0;
        // The fixed-step fixture lands both hits at +6. A single tick
        // remains at +85, encoded as binary16 by the buff prefix.
        for elapsed in [85, 86] {
            while client.history.last().unwrap().0 < cast + elapsed {
                client.step(&[]);
            }
            let room = client.room.lock().unwrap();
            let frame =
                Snapshot::capture(&room, 0, room.world.tick).render_timeline(&client.history);
            let grants = frame
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == BuffDefinition::SkaarfBurn.as_raw() =>
                    {
                        Some((b.prefix.target, b.prefix.duration()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            if elapsed == 85 {
                assert_eq!(grants, [(2085, 0.049987793), (2087, 0.049987793)]);
            } else {
                assert!(grants.is_empty());
            }
        }
        let last = &client.history.last().unwrap().1;
        let victims = last
            .iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .map(|m| ImpactBody::read_body(&m.body).unwrap())
            .filter(|hit| hit.source == 1500 && hit.word == 16)
            .map(|hit| hit.target)
            .collect::<Vec<_>>();
        assert_eq!(victims, [2085, 2087]);
    }

    #[tokio::test]
    async fn aral_seek_keeps_the_latest_posthumous_goop_refresh() {
        use crate::transport::micro_trace_tests::replay_client;
        use halcyon_sim::Position;

        // 2becf48d #32682, #32783..33255 show burn hits after death.
        // Move death earlier here so the pool can also refresh the timer.
        let (mut client, _) = replay_client("aral_skaarf_spawn_interrupt");
        let tick = {
            let mut room = client.room.lock().unwrap();
            room.world
                .entities
                .set_position(2, Position { x: 6., y: 0. });
            let death = room.world.apply_true_damage(1, 100000.);
            room.tick_with_command_events(death);
            room.world.tick
        };
        client.drain(tick);
        for _ in 0..12 {
            client.step(&[]);
        }
        let room = client.room.lock().unwrap();
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        assert!(!snapshot.visible.contains(&1500));
        assert!(snapshot.visible.contains(&1501));
        let seek = snapshot.render_timeline(&client.history);
        let burns = seek
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == BuffDefinition::SkaarfBurn.as_raw() =>
                {
                    let p = b.prefix;
                    Some((p.source, p.target, p.instance, p.duration()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(burns, [(1500, 1501, 30021, 4.)]);
    }

    #[test]
    fn infusion_retains_its_deadline_across_fold_and_rise_deaths_only() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let grant = apply_buff(1500, 1500, 9601, BuffDefinition::WeaponInfusion, 150.).unwrap();
        for (rise, fold, expected) in [(true, false, 1), (false, true, 1), (false, false, 0)] {
            let mut effects = Effects::default();
            effects.observe_recorded(0, std::slice::from_ref(&grant), rise, fold);
            effects.observe_recorded(TICK_HZ, &[Message::actor_death(1500, 1501)], rise, fold);
            let mut out = Vec::new();
            effects.append(30 * TICK_HZ, &BTreeSet::from([1500]), &mut out);
            assert_eq!(out.len(), expected);
            if let Some(m) = out.first() {
                assert!(
                    matches!(m.fields(),Ok(Fields::BuffApplication(b)) if b.prefix.instance==9601 && b.prefix.duration()==120.)
                );
            }
        }
    }

    #[test]
    fn masked_counters_require_a_declared_recipient_and_source_and_never_restart() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[apply_buff(1503, 1501, 9602, BuffDefinition::BlackfeatherHeartThrob, 4.).unwrap()],
        );
        for (tick, masked, expected) in [
            (TICK_HZ, vec![1501], 0),
            (TICK_HZ, vec![1503], 0),
            (TICK_HZ, vec![1501, 1503], 1),
            (4 * TICK_HZ, vec![1501, 1503], 0),
        ] {
            let mut out = Vec::new();
            effects.append_observed(
                tick,
                TickPhase::After,
                &BTreeSet::new(),
                &masked.into_iter().collect(),
                &mut out,
                false,
            );
            assert_eq!(out.len(), expected);
            if let Some(m) = out.first() {
                assert!(
                    matches!(m.fields(),Ok(Fields::BuffApplication(b)) if b.prefix.instance==9602 && b.prefix.duration()==3.)
                );
            }
        }
    }

    #[test]
    fn fold_masked_ace_restores_only_a_witnessed_live_handle() {
        use halcyon_protocol::BuffMutation;
        // Fold +1387, chunk 99 #1170 and chunk 100 #866.
        let mut effects = Effects::default();
        let grant = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 5, 0xdf, 0, 0, 5, 0xdf, 0x49, 0, 0, 0, 0x19, 0xe9, 0, 30,
            ],
        );
        let change = |change| {
            BuffMutation {
                target: 1503,
                instance: 6633,
                change,
                padding: &[],
            }
            .to_message()
            .unwrap()
        };
        let seek = |effects: &Effects, tick, visible: &[u32], masked: &[u32]| {
            let mut out = Vec::new();
            effects.append_observed(
                tick,
                TickPhase::After,
                &visible.iter().copied().collect(),
                &masked.iter().copied().collect(),
                &mut out,
                false,
            );
            out
        };
        let masked = &[1503];
        let boundary = 1000 * TICK_HZ;
        let refresh = 1005 * TICK_HZ + 3;
        assert!(seek(&effects, boundary, &[], masked).is_empty());
        effects.observe_recorded(997 * TICK_HZ + 1, &[grant], false, true);
        assert!(seek(&effects, boundary, masked, &[]).is_empty());
        assert!(seek(&effects, boundary, &[], &[1504]).is_empty());
        let expected = |seconds| {
            crate::abilities::hero_wire::packets::apply_buff(
                1503,
                1503,
                6633,
                BuffDefinition::Ace,
                seconds,
            )
            .unwrap()
        };
        assert_eq!(seek(&effects, boundary, &[], masked), [expected(7.05)]);
        effects.observe(refresh, &[change(BuffChange::Duration(10.))]);
        assert_eq!(
            seek(&effects, 1010 * TICK_HZ, &[], masked),
            [expected(5.15)]
        );
        assert!(seek(&effects, refresh + 10 * TICK_HZ, &[], masked).is_empty());
        effects.observe(refresh + 1, &[change(BuffChange::Cancel)]);
        assert!(seek(&effects, refresh + 1, &[], masked).is_empty());
    }

    #[test]
    fn fold_masked_opening_and_defense_do_not_restore_sight() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[BuffApplication::shopping_delay(1501, 2251, 10.)
                .to_message()
                .unwrap()],
        );
        effects.observe(
            9 * TICK_HZ,
            &[
                apply_buff(1501, 1501, 24197, BuffDefinition::TalentBonusDefense, 1.5).unwrap(),
                apply_buff(1501, 1501, 24198, BuffDefinition::Revealed, 2.2).unwrap(),
            ],
        );
        let seek = |tick, phase| {
            let mut out = Vec::new();
            effects.append_observed(
                tick,
                phase,
                &BTreeSet::new(),
                &BTreeSet::from([1501]),
                &mut out,
                false,
            );
            out.iter()
                .map(|m| {
                    let Fields::BuffApplication(b) = m.fields().unwrap() else {
                        panic!()
                    };
                    (b.prefix.instance, b.prefix.duration())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            seek(10 * TICK_HZ, TickPhase::Before),
            [(2251, -1.), (24197, 0.5)]
        );
        assert_eq!(seek(10 * TICK_HZ, TickPhase::After), [(24197, 0.5)]);
        assert!(seek(11 * TICK_HZ, TickPhase::After).is_empty());
    }

    #[test]
    fn fold_masked_combat_timers_keep_only_witnessed_handles_until_expiry() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffMutation;

        let mut effects = Effects::default();
        let refresh = BuffMutation {
            target: 1503,
            instance: 19770,
            change: BuffChange::Duration(6.),
            padding: &[],
        };
        effects.observe(
            900 * TICK_HZ,
            &[apply_buff(1503, 1503, 19770, BuffDefinition::KestrelAdrenaline, 6.).unwrap()],
        );
        effects.observe(905 * TICK_HZ, &[refresh.to_message().unwrap()]);
        effects.observe(
            909 * TICK_HZ,
            &[
                apply_buff(1501, 1500, 25887, BuffDefinition::MortalWound, 3.).unwrap(),
                apply_buff(1503, 1503, 19771, BuffDefinition::GloballyVisible, 2.2).unwrap(),
            ],
        );
        let seek = |effects: &Effects, second, masked: &[u32]| {
            let mut out = Vec::new();
            effects.append_observed(
                second * TICK_HZ,
                TickPhase::After,
                &BTreeSet::new(),
                &masked.iter().copied().collect(),
                &mut out,
                false,
            );
            out.iter()
                .map(|m| {
                    let Fields::BuffApplication(b) = m.fields().unwrap() else {
                        panic!()
                    };
                    (b.prefix.instance, b.prefix.duration())
                })
                .collect::<Vec<_>>()
        };
        let both = &[1500, 1501, 1503];
        assert_eq!(seek(&effects, 910, both), [(25887, 2.), (19770, 1.)]);
        assert!(seek(&effects, 910, &[1501]).is_empty());
        assert_eq!(seek(&effects, 911, both), [(25887, 1.)]);
        effects.observe(
            910 * TICK_HZ,
            &[BuffMutation {
                change: BuffChange::Cancel,
                ..refresh
            }
            .to_message()
            .unwrap()],
        );
        assert_eq!(seek(&effects, 910, both), [(25887, 2.)]);
    }

    #[tokio::test]
    async fn masked_unit_uses_only_its_last_observed_spawn_until_slot_reuse() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        let mut snap = Snapshot::capture(&room, 0, TICK_HZ);
        let actor = 3133;
        let slot = 127;
        snap.masked_units.insert(
            actor,
            MaskedUnit {
                aral_lane: false,
                slot,
                position: halcyon_sim::Position { x: 9., y: 4. },
                hp: 99.,
            },
        );
        let mut spawn = EntitySpawnBody::new(335, EntitySpawnBody::MINION_SKIN, actor, slot, 2);
        spawn.max_hp = 250.;
        let mut effects = Effects::default();
        effects.observe(0, &[spawn.encode()]);
        let declared = |out: &[Message]| {
            out.iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
                .find(|b| b.actor == actor)
        };
        assert!(declared(&snap.render(&effects)).is_none());
        // Fold +1009 R1. A hidden minion receives stacks 4..6 before
        // another spawn. Restore the last observed count after its 03F2.
        let bleed = apply_buff(actor, 1500, 20360, BuffDefinition::FortressBleeding, 4.).unwrap();
        let stack = halcyon_protocol::BuffStack {
            target: actor,
            instance: 20360,
            count: 3,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        effects.observe(0, &[bleed, stack.clone()]);
        let out = snap.render(&effects);
        let spawn_at = out
            .iter()
            .position(|m| declared(std::slice::from_ref(m)).is_some())
            .unwrap();
        let apply_at = out
            .iter()
            .position(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == 20360 && b.prefix.duration() == 3.)
            })
            .unwrap();
        assert!(spawn_at < apply_at);
        assert_eq!(out[apply_at + 1], stack);
        assert_eq!(declared(&out).unwrap().visibility_mask[1], 0);
        assert!(!snap.visible.contains(&actor));
        effects.observe(
            0,
            &[apply_buff(actor, actor, 9603, BuffDefinition::MinionAce, 4.).unwrap()],
        );
        let out = snap.render(&effects);
        let unit = declared(&out).unwrap();
        assert_eq!(
            (
                unit.position[0],
                unit.position[2],
                unit.hp,
                unit.visibility_mask[1]
            ),
            (9., 4., 99., 0)
        );
        assert!(!snap.visible.contains(&actor));
        assert!(out.iter().any(|m|matches!(m.fields(),Ok(Fields::BuffApplication(b)) if b.prefix.instance==9603 && b.prefix.duration()==3.)));
        spawn.actor += 1;
        effects.observe(TICK_HZ, &[spawn.encode()]);
        assert!(declared(&snap.render(&effects)).is_none());
    }

    #[test]
    fn last_rites_retains_only_the_witnessed_indicator_between_declared_heroes() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let grant = apply_buff(1505, 1504, 2407, BuffDefinition::CaineCKillMarkerPfx, -1.).unwrap();
        let mut effects = Effects::default();
        let mut victim = HeroSpawnBody::new(916, 0, 1505, 2, 17);
        victim.hp = 300.;
        let source = HeroSpawnBody::new(916, 0, 1504, 1, 16).encode();
        let seek = |effects: &Effects, mut out: Batch| {
            let n = out.len();
            effects.append(200, &BTreeSet::new(), &mut out);
            out.split_off(n)
        };
        effects.observe(100, std::slice::from_ref(&grant));
        assert!(seek(&effects, vec![victim.encode()]).is_empty());
        assert_eq!(
            seek(&effects, vec![victim.encode(), source.clone()]),
            [grant]
        );
        victim.hp = 0.;
        assert!(seek(&effects, vec![victim.encode(), source]).is_empty());
    }

    #[test]
    fn masked_self_grants_require_a_living_declared_owner_and_the_original_handle() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use BuffDefinition::*;
        for (definition, duration) in [
            (ShopCanShopIcon, -1.),
            (GwenPerkReady, -1.),
            (RingoDoubleDownCritNext, -1.),
            (SkyeLockedOnSkye, -1.),
            (SkyeJumpJetsPending, 0.5),
            (SpawnStageMidMatchSpeedBoost, 5.),
            (TalentBonusAttackSpeed, 3.),
            (MaleneDarkForm, -1.),
            (AmaelPowerReady, -1.),
            (ViolaGrantBallata, -1.),
            (YlvaACharged, -1.),
            (IshtarPassiveBAttackSpeed, 8.),
            (TakaSmokeBombInvisibility, 3.5),
            (TakaHeroicPerkKi, 6.),
            (FlickerCStealth, 8.),
            (RezaCNetherform, 12.),
        ] {
            let mut hero = HeroSpawnBody::new(243, 0, 1503, 2, 17);
            hero.hp = 400.;
            let grant = |source, time| apply_buff(1503, source, 7903, definition, time).unwrap();
            let mut effects = Effects::default();
            let seek = |effects: &Effects, tick, mut out: Batch| {
                let n = out.len();
                effects.append(tick, &BTreeSet::new(), &mut out);
                out.split_off(n)
            };
            effects.observe(195, &[grant(1500, duration)]);
            assert!(seek(&effects, 200, vec![hero.encode()]).is_empty());
            effects.observe(195, &[grant(1503, duration)]);
            assert!(seek(&effects, 200, vec![]).is_empty());
            let remaining = if duration > 0. {
                duration - 0.25
            } else {
                duration
            };
            assert_eq!(
                seek(&effects, 200, vec![hero.encode()]),
                [grant(1503, remaining)],
                "{definition:?}"
            );
            if duration > 0. {
                assert!(
                    seek(
                        &effects,
                        195 + (duration * TICK_HZ as f32) as u64,
                        vec![hero.encode()]
                    )
                    .is_empty()
                );
            }
            hero.hp = 0.;
            assert!(seek(&effects, 200, vec![hero.encode()]).is_empty());
            effects.observe(201, &[Message::actor_death(1503, 1500)]);
            hero.hp = 400.;
            assert!(
                seek(&effects, 202, vec![hero.encode()]).is_empty(),
                "{definition:?}"
            );
        }
    }

    #[test]
    fn masked_shopping_delay_preserves_the_countdown_until_unlock() {
        let mut hero = HeroSpawnBody::new(243, 0, 1503, 2, 17);
        hero.hp = 400.;
        let grant = |t| {
            BuffApplication::shopping_delay(1503, 7033, t)
                .to_message()
                .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe(0, &[grant(15.)]);
        let mut out = vec![hero.encode()];
        effects.append(200, &BTreeSet::new(), &mut out);
        assert_eq!(out[1..], [grant(5.)]);
        out.truncate(1);
        effects.append(301, &BTreeSet::new(), &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn aral_witnessed_debuff_seek_requires_a_living_recipient_and_declared_source() {
        for definition in [
            BuffDefinition::BlackfeatherHeartThrob,
            BuffDefinition::KrulSpectralSmiteDebuff,
            BuffDefinition::FlickerBSlow,
        ] {
            check_roster_timer(definition);
        }
    }

    fn check_roster_timer(definition: BuffDefinition) {
        use crate::abilities::hero_wire::packets::apply_buff;

        let mut effects = Effects::default();
        effects.observe(
            4208,
            &[apply_buff(1503, 1500, 15168, definition, 11.).unwrap()],
        );
        let mut target = HeroSpawnBody::new(243, 0, 1503, 2, 17);
        target.hp = 400.;
        let source = HeroSpawnBody::new(244, 0, 1500, 1, 18).encode();
        let seek = |tick, declarations: Batch| {
            let mut batch = declarations;
            let initial = batch.len();
            effects.append(tick, &BTreeSet::new(), &mut batch);
            batch.split_off(initial)
        };
        let grant = seek(4400, vec![target.encode(), source.clone()]);
        assert_eq!(
            grant,
            [apply_buff(1503, 1500, 15168, definition, 1.4).unwrap()]
        );
        assert!(seek(4400, vec![target.encode()]).is_empty());
        assert!(seek(4400, vec![source.clone()]).is_empty());
        assert!(seek(4428, vec![target.encode(), source.clone()]).is_empty());
        target.hp = 0.;
        assert!(seek(4400, vec![target.encode(), source]).is_empty());
    }

    #[test]
    fn fold_smite_seek_restores_the_renewed_timer_on_a_witnessed_unit() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffMutation;
        let mut effects = Effects::default();
        let grant = |duration| {
            apply_buff(
                5308,
                1500,
                18852,
                BuffDefinition::KrulSpectralSmiteDebuff,
                duration,
            )
            .unwrap()
        };
        effects.observe(18600, &[grant(4.)]);
        for tick in [18668, 18738] {
            effects.observe(
                tick,
                &[BuffMutation {
                    target: 5308,
                    instance: 18852,
                    change: BuffChange::Duration(4.),
                    padding: &[],
                }
                .to_message()
                .unwrap()],
            );
        }
        let recipient =
            EntitySpawnBody::new(363, EntitySpawnBody::JUNGLE_MINION_SKIN, 5308, 42, 3).encode();
        let seek = |tick, visible: BTreeSet<u32>, mut batch: Batch| {
            let initial = batch.len();
            effects.append(tick, &visible, &mut batch);
            batch.split_off(initial)
        };
        assert_eq!(
            seek(18800, BTreeSet::from([1500]), vec![recipient.clone()]),
            [grant(0.9)]
        );
        assert!(seek(18800, BTreeSet::new(), vec![recipient.clone()]).is_empty());
        assert!(seek(18800, BTreeSet::from([1500]), vec![]).is_empty());
        assert!(seek(18818, BTreeSet::from([1500]), vec![recipient]).is_empty());
    }

    #[tokio::test]
    async fn aral_masked_viola_shields_keep_separate_witnessed_deadlines() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffMutation;
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        let seek = |tick, effects: &Effects| {
            let snap = Snapshot::capture(&room, 0, tick);
            assert!(!snap.visible.contains(&1503) && !snap.visible.contains(&1505));
            snap.render(effects)
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == BuffDefinition::ViolaAShield.as_raw() =>
                    {
                        Some((
                            b.prefix.target,
                            b.prefix.source,
                            b.prefix.instance,
                            b.prefix.duration_bits,
                        ))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut effects = Effects::default();
        let boundary = 620 * TICK_HZ;
        let refresh = BuffMutation {
            target: 1503,
            instance: 31751,
            change: BuffChange::Duration(8.15),
            padding: &[],
        }
        .to_message()
        .unwrap();
        let mut unwitnessed = Effects::default();
        unwitnessed.observe(boundary - 10, std::slice::from_ref(&refresh));
        assert!(seek(boundary, &unwitnessed).is_empty());
        effects.observe(
            613 * TICK_HZ + 8,
            &[
                apply_buff(1503, 1503, 31751, BuffDefinition::ViolaAShield, 10.).unwrap(),
                apply_buff(1505, 1503, 31754, BuffDefinition::ViolaAShield, 10.).unwrap(),
            ],
        );
        effects.observe(boundary - 10, &[refresh]);
        assert_eq!(
            seek(boundary, &effects),
            [(1503, 1503, 31751, 0x47a6), (1505, 1503, 31754, 0x42cd),]
        );
        assert_eq!(
            seek(623 * TICK_HZ + 8, &effects),
            [(1503, 1503, 31751, 0x4440)]
        );
        assert!(seek(627 * TICK_HZ + 13, &effects).is_empty());
    }

    #[tokio::test]
    async fn aral_masked_self_counter_keeps_the_last_witnessed_deadline() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffMutation;
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        let mut effects = Effects::default();
        // +1093 1103a103, chunk 50 rows 922 and the refresh at 508.70.
        let counter = BuffDefinition::KestrelAdrenaline;
        let grant = apply_buff(1503, 1503, 23008, counter, 6.).unwrap();
        let refresh = BuffMutation {
            target: 1503,
            instance: 23008,
            change: BuffChange::Duration(3.),
            padding: &[],
        };
        effects.observe(503 * TICK_HZ - 1, &[grant]);
        effects.observe(
            509 * TICK_HZ - 6,
            &[
                refresh.to_message().unwrap(),
                apply_buff(1503, 1503, 23009, BuffDefinition::Revealed, 4.).unwrap(),
                apply_buff(1503, 1503, 23010, BuffDefinition::Rooted, 4.).unwrap(),
            ],
        );
        let seek = |tick, effects: &Effects| {
            let snap = Snapshot::capture(&room, 0, tick);
            assert!(!snap.visible.contains(&1503));
            snap.render(effects)
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if matches!(b.prefix.instance, 23008..=23010) =>
                    {
                        Some((b.prefix.instance, b.prefix.duration_bits))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(seek(510 * TICK_HZ, &effects), [(23008, 0x3ecd)]);
        assert!(seek(512 * TICK_HZ - 6, &effects).is_empty());
        effects.observe(
            510 * TICK_HZ,
            &[BuffMutation {
                change: BuffChange::Cancel,
                ..refresh
            }
            .to_message()
            .unwrap()],
        );
        assert!(seek(511 * TICK_HZ, &effects).is_empty());
    }

    #[tokio::test]
    async fn aral_pristine_wave_declares_masked_ace_recipients_before_refresh() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::EntityStatMask;
        let (rooms, id) =
            aral_seek_room_with_data(Some(Arc::clone(halcyon_data::GameData::builtin())));
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        for _ in 0..60 * TICK_HZ {
            room.world.step();
            if room
                .world
                .entities
                .iter()
                .filter(|e| e.kind == Kind::Minion && e.team == 1)
                .count()
                >= 3
            {
                break;
            }
        }
        let wave = room
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Minion && e.team == 1)
            .map(|(i, _)| i)
            .take(3)
            .collect::<Vec<_>>();
        assert_eq!(wave.len(), 3);
        let mut slots = aral::spawn::WaveSlots::default();
        let mut effects = Effects::default();
        let mut expected = Vec::new();
        let mut grants = Vec::new();
        // +1093 1106a106, three observed 45s grants at 512.10.
        for (index, instance) in wave.into_iter().zip([3325, 3326, 3327]) {
            let actor = room.world.entities.view(index);
            let wire = u32::from(messages::wire_id(actor.id));
            let msg = slots
                .declaration(
                    &room.world,
                    actor,
                    &room.picks,
                    room.data.as_deref(),
                    0,
                    true,
                )
                .unwrap();
            let spawn = EntitySpawnBody::read_body(&msg.body).unwrap();
            assert_eq!(spawn.stat_mask(), EntityStatMask::Pristine);
            room.scene_views[0].declarations(std::slice::from_ref(&msg));
            effects.observe(509 * TICK_HZ, &[msg]);
            grants.push(apply_buff(wire, wire, instance, BuffDefinition::MinionAce, 45.).unwrap());
            room.world.entities.set_hp(index, 17.);
            room.world
                .entities
                .set_position(index, halcyon_sim::Position { x: 56., y: 2. });
            expected.push((spawn, instance));
        }
        // The first 043E can arrive before another sight gain.
        let before = Snapshot::capture(&room, 0, 510 * TICK_HZ).render(&effects);
        for (spawn, _) in &expected {
            let mut hidden = spawn.clone();
            hidden.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
            assert_eq!(before.iter().filter(|m| **m == hidden.encode()).count(), 1);
        }
        effects.observe(512 * TICK_HZ + 2, &grants);
        let snapshot = Snapshot::capture(&room, 0, 520 * TICK_HZ);
        let out = snapshot.render(&effects);
        for (mut spawn, instance) in expected {
            assert!(!snapshot.visible.contains(&spawn.actor));
            spawn.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
            let declared = out.iter().position(|m| *m == spawn.encode()).unwrap();
            let granted = out
                .iter()
                .position(|m| {
                    matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.target == spawn.actor
                        && b.prefix.instance == instance
                        && b.prefix.definition == BuffDefinition::MinionAce.as_raw()
                        && b.prefix.duration_bits == 0x50a3)
                })
                .unwrap();
            assert!(declared < granted);
            assert!(crate::transport::recording::is_recordable_message(
                out[declared].clone()
            ));
        }
    }

    #[tokio::test]
    async fn aral_seek_only_restores_active_grants_to_visible_living_victims() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        let (source, living, hidden, dead) = (1502, 1500, 1503, 1504);
        for index in [2, 4] {
            room.world.entities.set_hp(index, 0.);
            room.world.entities.set_respawn(index, 10 * TICK_HZ);
        }
        let mut effects = Effects::default();
        let burn = BuffDefinition::SkaarfBurn;
        let fire = BuffDefinition::AdagioArcaneFire;
        let start = room.world.tick;
        effects.observe(
            start,
            &[
                apply_buff(living, source, 9187, fire, 4.).unwrap(),
                apply_buff(hidden, source, 9188, burn, 4.).unwrap(),
                apply_buff(dead, source, 9189, burn, 4.).unwrap(),
                apply_buff(living, hidden, 9190, burn, 4.).unwrap(),
                apply_buff(living, source, 9191, burn, 1.).unwrap(),
            ],
        );
        effects.observe(start, &[Message::actor_death(source, living)]);
        room.world.tick += TICK_HZ;
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        assert!(snapshot.visible.contains(&living));
        for actor in [source, hidden, dead] {
            assert!(!snapshot.visible.contains(&actor));
        }
        let grants = |batch: Batch| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if [fire.as_raw(), burn.as_raw()].contains(&b.prefix.definition) =>
                    {
                        Some((b.prefix.instance, b.prefix.duration()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(grants(snapshot.render(&effects)), [(9187, 3.)]);
        room.world.tick += 3 * TICK_HZ;
        assert!(grants(Snapshot::capture(&room, 0, room.world.tick).render(&effects)).is_empty());
    }

    #[tokio::test]
    async fn aral_seek_keeps_witnessed_bulwark_on_a_hidden_hero_until_expiry() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let opening = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&opening);
        assert!(!room.world.visible_index(0, 3));
        let mut effects = Effects::default();
        let immunity = BuffDefinition::LyraBulwarkImmunity;
        let grant = apply_buff(1503, 1500, 9188, immunity, 4.).unwrap();
        let start = room.world.tick;
        effects.observe(start, &[grant]);
        let remaining = |batch: Batch| {
            batch.iter().find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b)) if b.prefix.instance == 9188 => {
                    Some(b.prefix.duration())
                }
                _ => None,
            })
        };
        room.world.tick += TICK_HZ;
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        assert_eq!(remaining(snapshot.render(&effects)), Some(3.));
        assert_eq!(remaining(snapshot.render(&Effects::default())), None);
        room.world.tick += 3 * TICK_HZ;
        assert_eq!(
            remaining(Snapshot::capture(&room, 0, room.world.tick).render(&effects)),
            None
        );
    }

    #[tokio::test]
    async fn aral_seek_keeps_hidden_shields_after_absorption() {
        use halcyon_protocol::{ActorResource, ResourceChange};
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        assert!(!room.world.visible_index(0, 3));
        let grant = |resource: ActorResource, value| {
            ResourceChange {
                actor: 1503,
                index: resource.raw(),
                value,
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let tick = room.world.tick;
        room.scene_views[0].mirror.observe_batch(
            &[
                grant(ActorResource::Barrier, 134.),
                grant(ActorResource::FortifiedHealth, 35.),
                Message::health_impact(1503, 1500, -24., 5, 0, 0),
            ],
            tick,
        );
        let hero = Snapshot::capture(&room, 0, tick)
            .render_timeline(&[])
            .into_iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
            .find(|h| h.actor == 1503)
            .unwrap();
        assert_eq!(
            (hero.barrier, hero.max_barrier, hero.fortified_health),
            (110., 110., 35.)
        );
    }

    #[tokio::test]
    async fn aral_hidden_seek_keeps_the_published_slow_until_its_inverse_delta() {
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        assert!(!room.world.visible_index(0, 3));
        // A hidden Baron retained a 60% slow from 549.40 until 596.55.
        // The next +0.6 is a restoration against the seat's last layers.
        let sent = room.scene_views[0].mirror.get_mut(4).unwrap();
        sent.move_speed_base = 3.6;
        sent.move_speed_flat = 0.5;
        sent.move_speed_pct = -0.6;
        let hero = Snapshot::capture(&room, 0, room.world.tick)
            .render_timeline(&[])
            .into_iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
            .find(|h| h.actor == 1503)
            .unwrap();
        assert_eq!(hero.move_speed_pct + 0.6, 0.);
        assert_eq!(hero.move_speed_bonus, 0.5);
        assert_eq!(hero.move_speed, 3.6);
    }

    #[tokio::test]
    async fn aral_seek_uses_stop_height_on_the_shop_ramp_and_keeps_the_opening_pad() {
        let (rooms, id) =
            aral_seek_room_with_data(Some(Arc::clone(halcyon_data::GameData::builtin())));
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        // ff8a37e1 +193 at 550s. This point still permits shopping.
        let ramp = halcyon_sim::Position {
            x: -81.302_79,
            y: 6.088_506,
        };
        assert!(room.world.in_spawn_stage(0, ramp));
        let terrain = room.world.ground_height(ramp).unwrap();
        assert_ne!(terrain, point_move::aral_pad_height(0));
        room.world.entities.set_position(0, ramp);
        let stop = point_move::stop(&room.world, 1, ramp);
        room.scene_views[1].declarations(&initial);
        room.scene_views[1].mirror.observe_sent(&stop, 1);
        let hero = |room: &Room, seat| {
            Snapshot::capture(room, seat, 2)
                .actors
                .iter()
                .filter(|m| m.is(Opcode::HeroSpawn))
                .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
                .find(|hero| hero.actor == 1500)
                .unwrap()
                .position
        };
        let expected = [ramp.x, terrain, ramp.y];
        assert_eq!(hero(&room, 0), expected);
        let pad = room.world.aral_hero_pad(1).unwrap();
        room.world.entities.set_position(0, pad);
        assert_eq!(
            hero(&room, 0),
            [pad.x, point_move::aral_pad_height(0), pad.y]
        );
        assert!(!room.world.visible_index(1, 0));
        assert_eq!(hero(&room, 1), expected);
    }

    #[tokio::test]
    async fn aral_seek_keeps_the_last_seen_energy_of_a_hidden_enemy() {
        use halcyon_protocol::{ActorResource, ResourceChange};

        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        assert!(!room.world.visible_index(0, 3));
        let maximum = room.world.entities.max_energy(3);
        let seen = maximum - 60.;
        assert!(seen > 0.);
        let change = ResourceChange {
            actor: 1503,
            index: ActorResource::Energy.raw(),
            value: -60.,
            set_mode: 0,
            flags: [1, 0],
        };
        let tick = room.world.tick;
        room.scene_views[0]
            .mirror
            .observe_batch(&[change.message()], tick);
        // The server's own balance must not leak through the fog.
        room.world.entities.set_energy(3, 5.);
        let energy = Snapshot::capture(&room, 0, tick)
            .render_timeline(&[])
            .into_iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
            .find(|h| h.actor == 1503)
            .unwrap()
            .energy;
        assert_eq!(energy, seen);
    }

    #[tokio::test]
    async fn aral_seek_keeps_the_roster_and_lost_towers_without_resuming_fogged_paths() {
        let (rooms, id) = aral_seek_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        let public = room.world.entities.position(1);
        let mut private = public;
        private.x -= 4.0;
        room.world.entities.set_position(1, private);
        room.world.entities.set_hp(1, 25.);
        room.world.entities.set_hp(4, 0.);
        room.world.entities.set_respawn(4, 15 * TICK_HZ);
        let tower = room
            .world
            .entities
            .iter()
            .position(|actor| {
                actor.kind == Kind::Tower && room.world.aral_structure_slot(actor.id) == Some(7)
            })
            .unwrap();
        room.world.entities.set_hp(tower, 0.);
        room.world.tick = 10 * TICK_HZ;
        assert!(!room.world.visible_index(0, 1));
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let batch = snapshot.render(&Effects::default());
        let heroes: Vec<_> = batch
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
            .collect();
        assert_eq!(heroes.len(), 6);
        let hidden = heroes.iter().find(|hero| hero.actor == 1501).unwrap();
        assert_eq!(
            [hidden.position[0], hidden.position[2]],
            [public.x, public.y]
        );
        assert_ne!(hidden.hp, 25.);
        assert_eq!(hidden.visibility_mask[1], MASK_HIDDEN);
        assert!(!snapshot.visible.contains(&1501));
        assert!(
            !batch
                .iter()
                .any(|m| m.is(Opcode::ModifyVisibility)
                    && m.body.starts_with(&1501u32.to_be_bytes()))
        );
        let dead = heroes.iter().find(|hero| hero.actor == 1504).unwrap();
        assert_eq!(dead.death_state, HeroDeathState::Dead);
        assert!(dead.respawn_seconds > 0.);
        let towers: Vec<_> = batch
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
            .filter(|body| body.slot == 7)
            .collect();
        assert_eq!(towers.len(), 1);
        let mut destroyed = towers[0].clone();
        assert_eq!(
            destroyed.life_state(),
            halcyon_protocol::EntityLifeState::Dead
        );
        assert!(crate::transport::recording::is_recordable_message(
            destroyed.encode()
        ));
        destroyed.hp = 3.;
        assert!(!crate::transport::recording::is_recordable_message(
            destroyed.encode()
        ));
    }

    #[tokio::test]
    async fn blitz_seek_requires_a_declaration_for_a_masked_buff_source() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use crate::protocol_invariants_tests::confirm_seeded_solo_room;

        let (_rooms, _, shared, _rx, opening) = confirm_seeded_solo_room(
            KnownQueue::BlitzBotsSolo.as_str(),
            Some(["Adagio", "Leo", "Caine", "Baptiste", "Shin", "Lyra"]),
            None,
            Some(0x5eed_0000),
        );
        let (ally, enemy) = (1500, 1505);
        let snapshot = Snapshot::capture(&shared.lock().unwrap(), 0, 30 * TICK_HZ);
        assert!(snapshot.visible.contains(&ally));
        assert!(!snapshot.visible.contains(&enemy));
        let immunity = BuffDefinition::LyraBulwarkImmunity;
        let mut effects = Effects::default();
        effects.observe(
            snapshot.tick - TICK_HZ,
            &[
                apply_buff(ally, enemy, 9188, immunity, 4.).unwrap(),
                apply_buff(enemy, ally, 9189, immunity, 4.).unwrap(),
            ],
        );
        let seek = |recording: &blitz::Recording| {
            let out = snapshot.render_recorded(&effects, &[], Some(recording));
            out.iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.definition == immunity.as_raw() => {
                        Some((b.prefix.target, b.prefix.source))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut recording = blitz::Recording::default();
        assert!(seek(&recording).is_empty());
        recording.begin_scene(&opening);
        assert_eq!(seek(&recording), [(ally, enemy)]);
    }

    #[tokio::test]
    async fn blitz_seek_samples_the_terrain_at_the_resumed_slide_point() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode};
        use halcyon_sim::{ForcedMoveKind, Position};

        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            KnownQueue::BlitzBotsSolo.as_str(),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        room.tick();
        let id = room.world.entities[0].id;
        let origin = room.world.entities.position(0);
        let end = Position {
            x: origin.x + 16.,
            y: origin.y,
        };
        let launch = ForcedMove {
            actor: u32::from(messages::wire_id(id)),
            speed: 40.,
            destination: messages::movement_point(&room.world, end),
            mode: ForcedMoveMode::Dash,
        };
        let start = room.world.tick;
        let mirror = &mut room.scene_views[0].mirror;
        mirror.mark_forced_move(
            id,
            ForcedMoveKind::Dash,
            origin,
            end,
            launch.speed,
            0.,
            start,
        );
        mirror.observe_flush(&[launch.message()], start);
        let checkpoint = start + 6;
        let point = mirror.get(id).unwrap().slide_position(checkpoint).unwrap();
        let height = room.world.ground_height(point).unwrap();
        assert_ne!(height, room.world.ground_height(origin).unwrap());
        let resumed = Snapshot::capture(&room, 0, checkpoint);
        let hero = resumed
            .actors
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|hero| hero.actor == launch.actor)
            .unwrap();
        assert_eq!(hero.position, [point.x, height, point.y]);
    }

    #[tokio::test]
    async fn rise_seek_resumes_only_the_unfinished_part_of_a_witnessed_slide() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode};
        use halcyon_sim::{ForcedMoveKind, Position};
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let checkpoint = 10 * TICK_HZ;
        room.world.tick = checkpoint - 1;
        let id = room.world.entities[0].id;
        let wire = messages::wire_id(id);
        let origin = room.world.entities.view(0).position();
        let end = Position {
            x: origin.x - 6.,
            y: origin.y,
        };
        let launch = ForcedMove {
            actor: u32::from(wire),
            speed: 40.,
            destination: [end.x, f32::from_bits(0x3d75be29), end.y],
            mode: ForcedMoveMode::Dash,
        };
        let mirror = &mut room.scene_views[0].mirror;
        mirror.mark_forced_move(
            id,
            ForcedMoveKind::Dash,
            origin,
            end,
            launch.speed,
            0.,
            checkpoint - 2,
        );
        mirror.observe_flush(&[launch.message()], checkpoint - 2);
        let resumed = Snapshot::capture(&room, 0, checkpoint);
        let heroes = checkpoint_heroes(&resumed.actors);
        let hero = heroes.iter().find(|h| h.actor == launch.actor).unwrap();
        assert!((hero.position[0] - (origin.x - 4.)).abs() < 0.0001);
        assert_eq!(hero.position[2], origin.y);
        let motions = |snapshot: &Snapshot| {
            snapshot
                .actors
                .iter()
                .filter_map(Message::forced_move)
                .filter(|m| m.actor == launch.actor)
                .collect::<Vec<_>>()
        };
        assert_eq!(motions(&resumed), [launch]);
        assert!(
            resumed
                .actors
                .iter()
                .any(|m| { m.is(Opcode::AutoMoveTo) && m.body.len() == 22 && m.body[21] == 0 })
        );
        assert!(motions(&Snapshot::capture(&room, 0, checkpoint + 1)).is_empty());
        room.scene_views[0].mirror.observe_flush(
            &[Message::position(wire, origin.x - 1., origin.y)],
            checkpoint - 1,
        );
        assert!(motions(&Snapshot::capture(&room, 0, checkpoint)).is_empty());
    }

    #[tokio::test]
    async fn rise_seek_restores_tower_damage_once_and_balances_the_live_reset() {
        use crate::replication::aral_towers::tests::{active_rise_ramp, ramp_changes};

        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let mut effects = Effects::default();
        let tower = active_rise_ramp(&mut room.world, |tick, batch| effects.observe(tick, batch));
        let seek = Snapshot::capture(&room, 0, room.world.tick).render(&effects);
        assert!(seek.iter().any(|m| m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(b, _)| b.actor == tower)));
        assert!(seek.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.target == tower && b.prefix.definition == BuffDefinition::TurretDamageAmp.as_raw())));
        let ramps = seek
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == tower && tower_ramp(b.prefix) =>
                {
                    Some((b.prefix.instance, b.extras))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let [(_, halcyon_sim::TurretEffect::Amplify { instance, .. })] =
            room.world.active_turret_effects()[..]
        else {
            panic!("one active ramp")
        };
        let two_stacks = BuffExtras {
            stacks: 2,
            words: [0; 4],
        };
        assert_eq!(
            ramps,
            [(instance + u32::from(messages::wire_id(0)), Some(two_stacks))]
        );
        let restored = ramp_changes(&seek, tower);
        assert_eq!(restored, [(13, 1.25), (14, 1.25)]);

        let mut live = Batch::new();
        for _ in 1..4 * TICK_HZ {
            for event in room.world.step() {
                messages::append_combat(&mut live, &room.world, &event, |_| true);
            }
        }
        let reset = ramp_changes(&live, tower);
        assert_eq!(reset, [(13, -1.25), (14, -1.25)]);
        for ((_, bonus), (_, delta)) in restored.into_iter().zip(reset) {
            assert_eq!(bonus + delta, 0.);
        }
        let expired = Snapshot::capture(&room, 0, room.world.tick).render(&effects);
        assert!(ramp_changes(&expired, tower).is_empty());
    }

    #[tokio::test]
    async fn rise_seek_declares_the_backdoor_barrier_of_both_teams() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        while room.world.tick < 5 * TICK_HZ {
            room.tick();
        }
        // The c65272bb checkpoint at five seconds: 900 on all 18 turrets and
        // 600 on all six VainNodes, with equal limits. Crystals stay at zero.
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let mut seen = [0; 3];
        for row in snapshot.actors.iter().filter(|m| m.is(Opcode::EntitySpawn)) {
            let body = EntitySpawnBody::read_body(&row.body).unwrap();
            let (kind, barrier) = match (body.actor, body.template) {
                (2000..=2005, 297) => (0, 600.),
                (_, 339..=341) => (1, 900.),
                (2006..=2007, _) => (2, 0.),
                _ => continue,
            };
            seen[kind] += 1;
            assert_eq!(
                (body.barrier(), body.max_barrier()),
                (barrier, barrier),
                "{}",
                body.actor
            );
            assert!(super::super::is_recordable_message(row.clone()));
        }
        assert_eq!(seen, [6, 18, 2]);
    }

    #[tokio::test]
    async fn rise_seek_preserves_all_published_structures_and_their_inline_visibility() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let structures = |snapshot: &Snapshot| {
            snapshot
                .actors
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                .filter(|s| halcyon_protocol::SoloStructure::at_actor(s.actor).is_some())
                .map(|s| (s.actor, s))
                .collect::<BTreeMap<_, _>>()
        };
        let id = 2012 - u32::from(messages::wire_id(0));
        let index = room.world.entities.gameplay_index(id).unwrap();
        assert!(!room.world.visible_index(0, index));
        room.world.entities.set_hp(index, 17.);
        let first = Snapshot::capture(&room, 0, 10 * TICK_HZ);
        let known = structures(&first);
        assert_eq!(known.len(), 26);
        // c65272bb #4765, #4778. Both enemy slots exist under fog.
        for (wire, slot, hp) in [(2007, 7, 20_000.), (2012, 12, 3_000.)] {
            let body = &known[&wire];
            assert_eq!((body.slot, body.hp), (slot, hp));
            assert_eq!(body.visibility_mask, [1, 1, 15, 1, 1, 1, 1, 1]);
            assert_eq!(body.visibility_required, [1; 8]);
            assert_eq!(body.visibility_aux, [0; 8]);
        }
        let view = &mut room.scene_views[0];
        // c65272bb #17233..17239, with the tower ID remapped.
        for i in [0, 1, 3, 4, 5, 6, 7, 8] {
            view.mirror
                .observe_sent(&Message::actor_visibility(2012, i, 1, [3, 0]), 201);
        }
        let next = Snapshot::capture(&room, 0, 20 * TICK_HZ);
        assert_eq!(
            structures(&next)[&2012].visibility_mask,
            [3, 3, 15, 3, 3, 3, 3, 3]
        );
        assert!(!next.actors.iter().any(|m| m.is(Opcode::ModifyVisibility)
            && ModifyVisibilityBody::read_body(&m.body).unwrap().actor == 2012));
        assert!(!next.actors.iter().any(|m| m.is(Opcode::PlayTargetAbility)));
        assert!(room.scene_views[0].release_effect(id));
        let removed = Snapshot::capture(&room, 0, 30 * TICK_HZ);
        assert!(!structures(&removed).contains_key(&2012));
        assert!(!removed.visible.contains(&2012));
    }

    #[tokio::test]
    async fn rise_seek_advances_hidden_minions_only_toward_the_declared_corner() {
        use halcyon_sim::Position;
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * TICK_HZ - 1;
        room.tick();
        let index = room
            .world
            .entities
            .iter()
            .position(|actor| actor.kind == Kind::Minion && actor.team == 1)
            .unwrap();
        let id = room.world.entities[index].id;
        let wire = messages::wire_id(id);
        let slot = room.scene_views[0].slot(id).unwrap();
        let hp = room.world.entities.hp(index);
        room.world
            .entities
            .set_position(index, Position { x: 56., y: 19. });
        room.world.entities.set_hp(index, 11.);
        assert!(!room.world.visible_index(0, index));
        let corner = replication::slots::point_move::destination(slot, Position { x: 60., y: 0. });
        let sent = &mut room.scene_views[0].mirror;
        sent.observe_flush(
            &[
                Message::position(wire, 70., 0.),
                corner.clone(),
                Message::actor_visibility(u32::from(wire), 2, 1, [15, 0]),
            ],
            19 * TICK_HZ,
        );
        let snapshot = Snapshot::capture(&room, 0, 20 * TICK_HZ);
        let body = snapshot
            .actors
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
            .find(|s| s.actor == u32::from(wire))
            .unwrap();
        // c65272bb #7787, a full declaration following a pristine birth.
        assert_eq!((body.hp, body.max_hp, body.move_speed()), (hp, hp, 3.5));
        assert_eq!(body.stat_mask(), halcyon_protocol::EntityStatMask::Full);
        assert_eq!(body.visibility_mask, [0, 0, 15, 0, 0, 0, 0, 0]);
        assert_eq!([body.position[0], body.position[2]], [66.5, 0.]);
        assert!(snapshot.actors.contains(&corner));
        let reached = Snapshot::capture(&room, 0, 23 * TICK_HZ);
        assert!(!reached.actors.contains(&corner));
        // c65272bb #11982. A dead unit remains registered until 040B.
        room.scene_views[0]
            .mirror
            .observe_sent(&Message::actor_death(u32::from(wire), 1500), 23 * TICK_HZ);
        let dead = Snapshot::capture(&room, 0, 24 * TICK_HZ);
        let corpse = dead
            .actors
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
            .find(|s| s.actor == u32::from(wire))
            .unwrap();
        assert_eq!(corpse.life_state(), halcyon_protocol::EntityLifeState::Dead);
        assert_eq!((corpse.hp, corpse.max_hp, corpse.slot), (0., hp, slot));
        assert!(!dead.visible.contains(&corpse.actor));
        assert!(!dead.actors.contains(&corner));
        room.scene_views[0].declarations(&[EntitySpawnBody::new(
            335,
            EntitySpawnBody::MINION_SKIN,
            8001,
            slot,
            1,
        )
        .encode()]);
        let replaced = Snapshot::capture(&room, 0, 24 * TICK_HZ);
        assert!(!replaced.visible.contains(&u32::from(wire)));
        assert!(!replaced.actors.iter().any(|m| m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_body(&m.body).unwrap().actor == corpse.actor));
    }

    #[tokio::test]
    async fn rise_seek_replays_only_this_seats_registered_hero_rows_and_sent_positions() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        room.world.tick = 10 * TICK_HZ;
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
            .unwrap();
        let id = room.world.entities[index].id;
        let wire = messages::wire_id(id);
        let actor = u32::from(wire);
        assert!(!room.world.visible_index(0, index));
        let previous_hp = room.scene_views[0].mirror.get(id).unwrap().last_known_hp;
        room.world.entities.set_hp(index, 17.);
        let mirror = &mut room.scene_views[0].mirror;
        mirror.observe_flush(
            &[
                Message::position(wire, 11., -7.),
                Message::actor_visibility(actor, 0, 3, [2, 0]),
                Message::actor_visibility(actor, 7, 3, [2, 0]),
                Message::actor_visibility(actor, 1, 3, [0, 0]),
                Message::actor_visibility(actor, 8, 1, [15, 0]),
            ],
            199,
        );
        // Prediction can advance without sending a new position.
        mirror.get_mut(id).unwrap().last_known_pos.x = 99.;
        let frozen = Snapshot::capture(&room, 0, 200);
        room.scene_views[0]
            .mirror
            .observe_sent(&Message::actor_visibility(actor, 1, 1, [1, 0]), 201);
        let heroes = checkpoint_heroes(&frozen.actors);
        assert_eq!(heroes.len(), 10);
        let hidden = heroes.iter().find(|h| h.actor == actor).unwrap();
        assert_eq!([hidden.position[0], hidden.position[2]], [11., -7.]);
        assert_eq!(hidden.hp, previous_hp);
        assert_eq!(hidden.visibility_required, [3, 3, 1, 1, 1, 1, 1, 3]);
        assert_eq!(hidden.visibility_mask, [2, 0, 15, 0, 0, 0, 0, 2]);
        assert_eq!(hidden.visibility_aux, [0; 8]);
        assert!(!frozen.actors.iter().any(|m| m.is(Opcode::ModifyVisibility)
            && ModifyVisibilityBody::read_body(&m.body).unwrap().actor == actor));
        assert!(room.scene_views[0].release_effect(id));
        let next = Snapshot::capture(&room, 0, 400);
        assert!(
            !checkpoint_heroes(&next.actors)
                .iter()
                .any(|h| h.actor == actor)
        );
        assert!(!next.visible.contains(&actor));
    }

    #[tokio::test]
    async fn rise_seek_keeps_a_shielded_hero_after_public_impact_without_sampling_idle_hp() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
            .unwrap();
        assert!(!room.world.visible_index(0, index));
        let id = room.world.entities[index].id;
        let actor = u32::from(messages::wire_id(id));
        // As in c65272bb Tony, the barrier absorbs the three 19.2 hits.
        // Subtracting the full operands from this low HP would drop the hero.
        room.world.entities.set_hp(index, 42.);
        room.scene_views[0]
            .mirror
            .get_mut(id)
            .unwrap()
            .last_known_hp = 42.;
        let hits = vec![Message::health_impact(actor, 1500, -19.2, 5, 0, 0); 3];
        let crate::Room {
            scene_views, world, ..
        } = &mut *room;
        scene_views[0].mirror.observe_flush(&hits, 100);
        assert_eq!(scene_views[0].mirror.get(id).unwrap().last_known_hp, 0.);
        scene_views[0].mirror.observe_rise_frame(world, &hits);
        world.entities.set_hp(index, 1.);
        let other = Message::health_impact(1500, actor, -15., 5, 0, 0);
        scene_views[0].mirror.observe_rise_frame(world, &[other]);
        let snapshot = Snapshot::capture(&room, 0, 200);
        let heroes = checkpoint_heroes(&snapshot.actors);
        let hidden = heroes.iter().find(|h| h.actor == actor).unwrap();
        assert_eq!(
            (hidden.hp, hidden.death_state),
            (42., HeroDeathState::Alive)
        );
    }

    #[tokio::test]
    async fn rise_seek_advances_hidden_walks_only_on_the_last_sent_corner() {
        use crate::transport::Delivery;
        use halcyon_protocol::MoveToBody;
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let mut sent = BTreeMap::new();
        // All five hidden enemies are walking in c65272bb chunk 2. A seek
        // restores their progress and repeats the previous live 03F8 corner.
        for _ in 0..20 * TICK_HZ {
            room.tick();
            for message in
                std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records)
            {
                if message.is(Opcode::MoveTo) {
                    let row = MoveToBody::read_body(&message.body).unwrap();
                    sent.insert(row.selector, (row.x, row.y));
                }
            }
        }
        let (index, actor, slot, destination) = room
            .world
            .entities
            .iter_views()
            .enumerate()
            .filter(|(i, actor)| actor.kind == Kind::Hero && !room.world.visible_index(0, *i))
            .find_map(|(i, actor)| {
                let slot = room.scene_views[0].slot(actor.id)?;
                let (point, _) = room.world.entities.movement_step(i, room.world.tick)?;
                (sent.get(&slot) == Some(&(point.x, point.y)) && point != actor.position())
                    .then_some((i, actor.id, slot, point))
            })
            .expect("at least one moving hidden bot with a published waypoint");
        let walked = room
            .world
            .entities
            .walked_position(index, room.world.tick)
            .unwrap();
        let actor = u32::from(messages::wire_id(actor));
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let hero = checkpoint_heroes(&snapshot.actors)
            .into_iter()
            .find(|h| h.actor == actor)
            .unwrap();
        assert_eq!([hero.position[0], hero.position[2]], [walked.x, walked.y]);
        assert_eq!(hero.visibility_mask[1], MASK_HIDDEN);
        let route = replication::slots::point_move::destination(slot, destination);
        assert_eq!(snapshot.actors.iter().filter(|m| **m == route).count(), 1);
        // A direct, unpublished displacement cannot leak into a later snapshot.
        room.world
            .entities
            .set_position(index, halcyon_sim::Position { x: 90., y: 1. });
        let next = Snapshot::capture(&room, 0, room.world.tick);
        assert_eq!(
            checkpoint_heroes(&next.actors)
                .iter()
                .find(|h| h.actor == actor)
                .unwrap()
                .position,
            hero.position,
        );
    }

    #[tokio::test]
    async fn rise_seek_keeps_a_hidden_heros_elevation_after_a_flat_respawn() {
        use crate::transport::Delivery;
        use halcyon_protocol::{ActorDeadBody, ActorRespawnBody, TeleportToBody};

        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let (index, id, elevation) = room
            .world
            .entities
            .iter_views()
            .enumerate()
            .filter(|(i, actor)| actor.kind == Kind::Hero && !room.world.visible_index(0, *i))
            .find_map(|(i, actor)| {
                let sent = room.scene_views[0].mirror.get(actor.id)?;
                Some((i, actor.id, sent.hero.as_ref()?.position[1]))
            })
            .expect("a declared enemy hero out of sight");
        assert_ne!(elevation, 0.);
        let actor = u32::from(messages::wire_id(id));
        let killer = u32::from(messages::wire_id(room.world.entities[0].id));
        let tick = room.world.tick;
        let respawn_tick = tick + TICK_HZ;
        room.world.entities.set_hp(index, 0.);
        room.world.entities.set_respawn(index, respawn_tick);
        let _ = room.world.take_actor_deltas();
        room.scene_views[0].mirror.observe_flush(
            &[
                Message::actor_death(actor, killer),
                ActorDeadBody { actor }.encode_padded(),
            ],
            tick,
        );
        for _ in tick..respawn_tick {
            room.tick();
        }

        // In c65272bb both the approach and the respawn are flat on the wire.
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| {
                (m.is(Opcode::TeleportTo) || m.is(Opcode::ActorRespawn))
                    && m.body.starts_with(&actor.to_be_bytes())
            })
            .collect();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].is(Opcode::TeleportTo));
        let (approach, _) = TeleportToBody::read_with_padding(&sent[0].body).unwrap();
        assert_eq!(approach.flag, replication::mirror::RESPAWN_APPROACH_FLAG);
        let [x, y, z] = approach.position;
        assert_eq!(y, 0.);
        assert!(sent[1].is(Opcode::ActorRespawn));
        let respawn = ActorRespawnBody::read_padded_zero(&sent[1].body).unwrap();
        assert_eq!(respawn.position, approach.position);

        assert!(!room.world.visible_index(0, index));
        let snapshot = Snapshot::capture(&room, 0, respawn_tick);
        let hero = checkpoint_heroes(&snapshot.actors)
            .into_iter()
            .find(|h| h.actor == actor)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::Alive);
        assert_eq!(hero.position, [x, elevation, z]);
    }

    #[tokio::test]
    async fn rise_seek_keeps_bulwark_immunity_on_a_dead_ally_until_expiry() {
        use crate::abilities::hero_wire::packets::apply_buff;

        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Lyra", "Alpha"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let (caster, ally) = (1500, 1501);
        let immunity = BuffDefinition::LyraBulwarkImmunity;
        let grant = apply_buff(ally, caster, 9188, immunity, 4.).unwrap();
        let seek = 30 * TICK_HZ;
        let death = Message::actor_death(ally, 2009);
        room.world.tick = seek;
        room.world.entities.set_hp(1, 0.);
        room.world.entities.set_respawn(1, seek + 7 * TICK_HZ);
        room.scene_views[0].mirror.observe_sent(&death, seek);
        let mut effects = Effects::default();
        effects.observe_for(seek - TICK_HZ, &[grant], true);
        effects.observe_for(seek, &[death], true);
        let checkpoint = Snapshot::capture(&room, 0, seek).render(&effects);
        assert!(
            checkpoint_heroes(&checkpoint)
                .iter()
                .any(|hero| hero.actor == ally && hero.death_state == HeroDeathState::Dead)
        );
        let contacts = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.definition == immunity.as_raw() => {
                        Some((
                            b.prefix.target,
                            b.prefix.source,
                            b.prefix.instance,
                            b.prefix.duration(),
                        ))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(contacts(&checkpoint), [(ally, caster, 9188, 3.)]);
        room.world.tick = seek + 3 * TICK_HZ;
        let expired = Snapshot::capture(&room, 0, room.world.tick).render(&effects);
        assert!(contacts(&expired).is_empty());
    }

    #[tokio::test]
    async fn rise_seek_follows_both_death_phases_and_keeps_alphas_reboot_deadline() {
        use halcyon_protocol::{ActorDeadBody, ActorRespawnBody};
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                Some(&["Alpha"]),
                None,
                None,
            );
        let mut room = shared.lock().unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        // c65272bb Alpha 1520 mapped to the owner. Instance 10202 starts at
        // 56.501s for 85s and remains on her second death at 99.435s.
        const REBOOT: u32 = 0xcd86_19d8;
        let cooldown = BuffApplication {
            prefix: BuffPrefix::timed_self(1500, 10202, BuffDefinition::RebootCooldown, 85.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        effects.observe(
            1130,
            &[
                ModifyCooldownBody::from_mode(1500, REBOOT, 85., CooldownMode::Set).encode(),
                cooldown,
            ],
        );
        room.world.tick = 2000;
        room.world.entities.set_hp(0, 0.);
        room.world.entities.set_respawn(0, 2146);
        let death = Message::actor_death(1500, 2009);
        room.scene_views[0].mirror.observe_sent(&death, 1989);
        effects.observe(1989, &[death]);
        let first = Snapshot::capture(&room, 0, 2000).render(&effects);
        let hero = checkpoint_heroes(&first)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::Dead);
        assert_eq!((hero.hp, hero.respawn_seconds), (0., 7.3));
        let timers: Vec<_> = first
            .iter()
            .filter(|m| m.is(Opcode::InitCooldown))
            .map(|m| InitCooldownBody::read_exact(&m.body).unwrap())
            .filter(|cd| cd.owner == 1500)
            .collect();
        assert_eq!(timers.len(), 11);
        let timer = timers.iter().find(|cd| cd.key == REBOOT).unwrap();
        assert_eq!((timer.value, timer.flags[0]), (41.5, 0));
        assert!(
            first
                .iter()
                .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if m.is(Opcode::ApplyBuffExtended) && b.prefix.target == 1500
                && b.prefix.instance == 10202 && b.prefix.definition == 684
                && b.prefix.duration() == 41.5))
        );
        room.world.tick = 2040;
        room.scene_views[0]
            .mirror
            .observe_sent(&ActorDeadBody { actor: 1500 }.encode_padded(), 2026);
        let corpse = Snapshot::capture(&room, 0, 2040);
        let hero = checkpoint_heroes(&corpse.actors)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::CorpseOrPending);
        assert_eq!((hero.hp, hero.respawn_seconds), (0., 5.3));
        room.world.tick = 2146;
        room.world.entities.set_hp(0, 250.);
        room.scene_views[0].mirror.observe_sent(
            &ActorRespawnBody {
                actor: 1500,
                position: [1., 0., 2.],
            }
            .encode_padded(),
            2146,
        );
        let respawn = Snapshot::capture(&room, 0, 2146);
        let hero = checkpoint_heroes(&respawn.actors)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::Alive);
        assert_eq!((hero.hp, hero.respawn_seconds), (250., -1.));
    }

    #[tokio::test]
    async fn rise_bosses_use_neutral_spawns_and_visibility_across_live_replay_and_rejoin() {
        use crate::replication::slots::tower_aggro::{ObserverScene, View};
        use crate::transport::recording::is_recordable_message;
        use halcyon_sim::map_5v5::{BLACKCLAW_SPAWN_TICK, GHOSTWING_SPAWN_TICK};

        for (tick, template) in [(GHOSTWING_SPAWN_TICK, 331), (BLACKCLAW_SPAWN_TICK, 332)] {
            let (_, _, shared, mut rx, _) =
                crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
            let mut room = shared.lock().unwrap();
            let mut drain = || {
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(|delivery| delivery.into_records())
                    .collect::<Batch>()
            };
            room.world.tick = tick - 1;
            room.tick();
            let index = room
                .world
                .entities
                .iter()
                .position(|e| u32::from(e.type_id) == template)
                .expect("neutral boss spawned on schedule");
            let id = room.world.entities[index].id;
            let wire = u32::from(messages::wire_id(id));
            let viewer = room.world.entities[0].team;
            let declarations = |batch: &[Message]| {
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::EntitySpawn))
                    .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                    .filter(|spawn| spawn.actor == wire)
                    .collect::<Vec<_>>()
            };
            let rows = |batch: &[Message]| {
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyVisibility))
                    .map(|m| ModifyVisibilityBody::read_body(&m.body).unwrap())
                    .filter(|row| row.actor == wire && row.index == viewer + 1)
                    .map(|row| row.masks[0] & VISIBILITY_BIT_NORMAL)
                    .collect::<Vec<_>>()
            };
            let birth = drain();
            let [spawn] = declarations(&birth)
                .try_into()
                .expect("one neutral declaration");
            assert_eq!((spawn.template, spawn.skin), (template, 0x4dd5_b7d0));
            assert_eq!(
                (spawn.team_index, spawn.lane_index),
                (0, EntitySpawnBody::NO_LANE_INDEX)
            );
            assert_eq!(spawn.visibility_mask, [15, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(room.scene_views[0].slot(id), Some(spawn.slot));
            assert_eq!(rows(&birth), [MASK_HIDDEN]);
            assert!(is_recordable_message(spawn.encode()));
            let mut invalid = spawn.clone();
            invalid.skin = EntitySpawnBody::MINION_SKIN;
            assert!(!is_recordable_message(invalid.encode()));
            let replay = |room: &Room| Snapshot::capture(room, 0, tick).render(&Effects::default());
            let [prior] = declarations(&replay(&room)).try_into().unwrap();
            assert_eq!((prior.slot, prior.actor), (spawn.slot, wire));
            assert_eq!((prior.position, prior.hp), (spawn.position, spawn.hp));
            let team_row = usize::from(viewer + 1);
            assert_eq!(prior.visibility_mask[team_row] & VISIBILITY_BIT_NORMAL, 0);

            let mut observer = ObserverScene::new(&room).unwrap();
            let mut view = View::default();
            let mut opening = room.spawn_view(None);
            observer.prepare(
                &room.world,
                &room.picks,
                room.data.as_deref(),
                &mut view,
                &mut opening,
                false,
            );
            let [observed] = declarations(&opening).try_into().unwrap();
            assert_eq!((observed.template, observed.skin), (template, spawn.skin));
            assert_eq!(view.slot(id), Some(observed.slot));

            let home = room.world.entities.position(0);
            let pit = room.world.entities.position(index);
            room.world.entities.set_position(0, pit);
            room.replicate(&[]);
            let reveal = drain();
            assert!(declarations(&reveal).is_empty());
            assert_eq!(rows(&reveal), [VISIBILITY_BIT_NORMAL]);
            let mut resumed = prior;
            for row in reveal
                .iter()
                .filter(|m| m.is(Opcode::ModifyVisibility))
                .filter_map(|m| ModifyVisibilityBody::read_body(&m.body).ok())
                .filter(|row| row.actor == wire)
            {
                let index = usize::from(row.index);
                resumed.visibility_required[index] = row.state;
                resumed.visibility_mask[index] = row.masks[0];
                resumed.visibility_aux[index] = row.masks[1];
            }
            assert_eq!(
                resumed.visibility_mask[team_row] & VISIBILITY_BIT_NORMAL,
                VISIBILITY_BIT_NORMAL
            );
            let snapshot = replay(&room);
            assert_eq!(declarations(&snapshot), std::slice::from_ref(&spawn));
            assert_eq!(rows(&snapshot), [VISIBILITY_BIT_NORMAL]);
            let reconnect = scene::solo_opening(&mut room, 0).unwrap();
            assert_eq!(declarations(&reconnect), std::slice::from_ref(&spawn));
            assert_eq!(rows(&reconnect), [VISIBILITY_BIT_NORMAL]);

            room.world.entities.set_position(0, home);
            room.replicate(&[]);
            let hidden = drain();
            assert!(declarations(&hidden).is_empty());
            assert_eq!(rows(&hidden), [MASK_HIDDEN]);
            // The only state available to a seek here is the declared
            // transform, HP and updated masks. The pit is out of sight.
            let [before] = declarations(&replay(&room)).try_into().unwrap();
            assert_eq!(before.visibility_mask[team_row] & VISIBILITY_BIT_NORMAL, 0);
            let mut private = pit;
            private.x += 2.;
            room.world.entities.set_position(index, private);
            room.world.entities.set_hp(index, spawn.hp * 0.4);
            assert!(!room.world.visible_index(viewer, index));
            assert_eq!(declarations(&replay(&room)), [before]);
            assert!(room.scene_views[0].release_effect(id));
            assert!(declarations(&replay(&room)).is_empty());
        }
    }

    #[tokio::test]
    async fn solo_rise_checkpoints_extend_passives_minion_ace_and_active_reboots() {
        use halcyon_sim::{AceBuff, AceChange, AceEffect, AlphaRebootTimer};

        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Alpha"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        room.world.tick = 60 * TICK_HZ;
        room.world.apply_true_damage(1, 50000.);
        let Some(AlphaRebootTimer::Rebooting { instance, .. }) = room.world.alpha_reboot_timer(1)
        else {
            panic!("expected active Alpha reboot");
        };
        let mut live = reboot::start_messages(1, instance).unwrap();
        live.push(
            BuffApplication {
                prefix: BuffPrefix::timed_self(1500, 2142, BuffDefinition::AlphaPerkReboot, -1.),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap(),
        );
        replication::ace::append(
            &mut live,
            6971,
            AceEffect {
                instance: 8963,
                buff: AceBuff::Minion,
                remaining_ticks: 5 * TICK_HZ,
            },
            AceChange::Apply { level_up: false },
        );
        let grant = |m: &Message| {
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            let p = app.prefix;
            Some((
                (p.target, p.instance, p.definition),
                app.extras,
                m.body.len(),
            ))
        };
        let expected: Vec<_> = live
            .iter()
            .filter_map(grant)
            .map(|(key, extras, _)| {
                assert!(extras.is_none());
                key
            })
            .collect();
        assert_eq!(expected.len(), 3);
        for first in [true, false] {
            let mut snapshot = Snapshot::capture(&room, 0, room.world.tick);
            assert!(!snapshot.reboots.is_empty());
            snapshot.actors.extend(live.iter().cloned());
            let checkpoint = snapshot.render_recorded(&Effects::default(), &[], None);
            assert!(!checkpoint.iter().any(|m| m.is(Opcode::ApplyBuffCompact)));
            let restored: Vec<_> = checkpoint.iter().filter_map(grant).collect();
            for &key in &expected {
                let matching: Vec<_> = restored.iter().copied().filter(|g| g.0 == key).collect();
                assert_eq!(matching, [(key, Some(SINGLE_STACK), 34)]);
            }
            let mut opening = live.clone();
            remove_restored_effects(&checkpoint, &mut opening);
            assert!(!opening.iter().any(|m| m.is(Opcode::ActorUndead)));
            // On the next tick the original reboot has a different duration.
            let remaining: Vec<_> = opening
                .iter()
                .filter_map(grant)
                .map(|((_, _, definition), _, _)| definition)
                .collect();
            if first {
                assert!(remaining.is_empty());
            } else {
                assert_eq!(remaining, [BuffDefinition::Rebooting.as_raw()]);
            }
            room.world.tick += 1;
        }
    }

    #[test]
    fn remove_restored_effects_deduplicates_promoted_solo_rise_grants() {
        // c65272bb segment 5 #268 restores segment 4 #2440 with less time left.
        let compact = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0x3f, 0x21, 0, 0, 0x25, 0x12, 0, 0x3e, 0, 0, 0, 0,
                0, 0,
            ],
        );
        let mut checkpoint = vec![compact.clone()];
        Effects::default().append_snapshot(0, &BTreeSet::new(), &mut checkpoint, true);
        assert_eq!(
            checkpoint[0],
            Message::known(
                Opcode::ApplyBuffExtended,
                [
                    0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0x3f, 0x21, 0, 0, 0x25, 0x12, 0, 0x3e, 0, 1,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ]
            )
        );
        let Fields::BuffApplication(mut refresh) = compact.fields().unwrap() else {
            unreachable!()
        };
        refresh.prefix.set_duration(2.2);
        let mut extension = compact.clone();
        *extension.body.last_mut().unwrap() = 1;
        let mut opening = vec![
            compact.clone(),
            refresh.to_message().unwrap(),
            extension.clone(),
        ];
        remove_restored_effects(&checkpoint, &mut opening);
        assert_eq!(opening, [refresh.to_message().unwrap(), extension.clone()]);
        promote_rise_grants(&mut opening);
        assert_eq!(opening[1], extension);
    }

    #[tokio::test]
    async fn rise_ace_seek_keeps_one_extended_grant_and_the_live_deadline() {
        use crate::transport::Delivery;
        use halcyon_sim::{Command, Position};
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        let team = room.world.entities[0].team;
        let opponent = room
            .world
            .entities
            .iter()
            .position(|e| {
                e.kind == Kind::Hero
                    && e.team != team
                    && e.type_id != halcyon_data::EntityTemplate::Alpha.as_raw()
            })
            .unwrap();
        for i in 0..10 {
            if room.world.entities[i].team != team && i != opponent {
                room.world.entities.set_hp(i, 0.);
                room.world.entities.set_respawn(i, 100 * TICK_HZ);
            }
        }
        let victim = room.world.entities[opponent].id;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        room.world
            .entities
            .set_position(opponent, Position { x: 1., y: 0. });
        room.world.entities.set_hp(opponent, 0.1);
        room.world.command(1, Command::Attack(victim)).unwrap();
        for _ in 0..80 {
            room.tick();
            if room.world.ace_effect(1).is_some() {
                break;
            }
        }
        let ace = |m: &Message| {
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            (app.prefix.target == 1500 && app.prefix.definition == BuffDefinition::Ace.as_raw())
                .then_some((app.prefix, app.extras, m.body.len()))
        };
        let live = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Batch>();
        let [(mut prefix, extras, _)]: [_; 1] = live
            .iter()
            .filter_map(ace)
            .collect::<Vec<_>>()
            .try_into()
            .expect("single live Ace");
        assert!(extras.is_none());
        assert_eq!(prefix.duration(), 10.);
        for _ in 0..7 {
            room.tick();
        }
        prefix.set_duration(10. - 7. / TICK_HZ as f32);
        let snapshot = Snapshot::capture(&room, 0, room.world.tick).render_observed(&live);
        assert_eq!(
            snapshot.iter().filter_map(ace).collect::<Vec<_>>(),
            [(
                prefix,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4]
                }),
                34
            )]
        );
        let mut rejoin = scene::solo_opening(&mut room, 0).unwrap();
        assert_eq!(rejoin.iter().filter_map(ace).next().unwrap().0, prefix);
        remove_restored_effects(&snapshot, &mut rejoin);
        assert!(rejoin.iter().all(|m| ace(m).is_none()));
    }

    #[tokio::test]
    async fn rise_shop_seek_restores_both_teams_and_only_declared_rivers_once() {
        let (_, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        let river_tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
        let mut river_slots = Vec::new();
        for tick in [1, 10 * TICK_HZ, river_tick - 1, river_tick, river_tick + 1] {
            room.world.tick = tick;
            let mut frame = replication::SeatTickFrame::default();
            scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
            let live = frame.into_combined();
            let keepers = |messages: &[Message]| {
                messages
                    .iter()
                    .filter(|m| m.is(Opcode::EntitySpawn))
                    .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                    .filter(|b| matches!(b.template, 329 | 330))
                    .collect::<Vec<_>>()
            };
            let new = keepers(&live);
            if tick == 1 {
                assert_eq!(
                    new.iter().map(|b| b.actor).collect::<Vec<_>>(),
                    [6530, 6531]
                );
            } else if tick == river_tick {
                assert_eq!(
                    new.iter().map(|b| b.actor).collect::<Vec<_>>(),
                    [6532, 6533]
                );
                river_slots = new.iter().rev().map(|b| b.slot).collect();
            } else {
                assert!(new.is_empty(), "duplicate live keepers at {tick}");
            }
            effects.observe(tick, &live);
            let snapshot = Snapshot::capture(&room, 0, tick);
            let replay = snapshot.render(&effects);
            let restored = keepers(&replay);
            let fixed_slots = replay
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .map(|m| EntitySpawnBody::read_body(&m.body).unwrap().slot)
                .filter(|slot| (36..=51).contains(slot))
                .collect::<Vec<_>>();
            assert_eq!(
                fixed_slots,
                [
                    51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 39, 38, 37, 36
                ]
            );
            let expected = if tick < river_tick {
                vec![6531, 6530]
            } else {
                vec![6533, 6532, 6531, 6530]
            };
            assert_eq!(
                restored.iter().map(|b| b.actor).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                restored
                    .iter()
                    .filter(|b| b.template == 330)
                    .map(|b| b.slot)
                    .collect::<Vec<_>>(),
                river_slots
            );
            for keeper in &restored {
                assert_eq!(
                    (keeper.flag117, keeper.hp, keeper.max_hp, keeper.radius),
                    (0, 450., 450., 2.5)
                );
                assert_eq!(keeper.visibility_mask[usize::from(keeper.team_index)], 15);
                assert_eq!(keeper.visibility_required, [1; 8]);
            }
            let rows = replay
                .iter()
                .filter_map(|m| {
                    let Ok(Fields::BuffApplication(b)) = m.fields() else {
                        return None;
                    };
                    if !expected.contains(&b.prefix.target) {
                        return None;
                    }
                    assert_eq!(b.prefix.target, b.prefix.source);
                    assert_eq!(m.body.len(), 34);
                    assert_eq!(
                        b.extras,
                        Some(BuffExtras {
                            stacks: 1,
                            words: [0; 4]
                        })
                    );
                    Some((b.prefix.target, b.prefix.definition, b.prefix.instance))
                })
                .collect::<Vec<_>>();
            // c65272bb checkpoint 1, records 4784..4787.
            let mut expected_rows = vec![
                (6531, 177, 6599),
                (6531, 27, 6600),
                (6530, 177, 6592),
                (6530, 27, 6593),
            ];
            if tick >= river_tick {
                expected_rows.splice(
                    0..0,
                    [
                        (6533, 177, 6608),
                        (6533, 27, 6609),
                        (6532, 177, 6606),
                        (6532, 27, 6607),
                    ],
                );
            }
            assert_eq!(rows, expected_rows);
        }
    }

    #[test]
    fn rise_ambient_gold_snapshot_keeps_one_counter_without_replaying_credit() {
        use crate::replication::hero_progress;
        use halcyon_sim::{Command, Event, Position, ProgressionEvent, World};

        let mut world = World::new(13, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.tick = 19 * TICK_HZ - 1;
        world.step();
        let target = world
            .entities
            .iter()
            .position(|e| {
                e.kind == Kind::Minion
                    && e.team == 1
                    && e.type_id == halcyon_data::EntityTemplate::MinionMelee5v5.as_raw()
            })
            .unwrap();
        let victim = world.entities[target].id;
        let recipient = world.entities[0].id;
        let killer = world.entities[1].id;
        world.entities.set_position(0, Position::default());
        world.entities.set_position(1, Position::default());
        world
            .entities
            .set_position(target, Position { x: 1., y: 0. });
        world.entities.set_hp(target, 0.1);
        world.command(killer, Command::Attack(victim)).unwrap();
        let award = (0..16)
            .find_map(|_| {
                world.step().into_iter().find(|ev| {
                    matches!(ev,
                Event::Progression(ProgressionEvent::AmbientGold { id, .. }) if *id == recipient)
                })
            })
            .expect("nearby lane payout");
        let mut live = Vec::new();
        hero_progress::append(&world, &mut live, &award, |_| true);
        let mut effects = Effects::default();
        effects.observe(world.tick, &live);
        let visible = BTreeSet::from([u32::from(messages::wire_id(recipient))]);
        let mut hero = HeroSpawnBody::default();
        hero_progress::set_spawn(&world, &mut hero, world.entities.view(0));
        assert_eq!(hero.gold, world.entities.gold(0) as f32 + 0.5);
        assert_eq!(hero.cumulative_gold.fract(), 0.5);
        for (elapsed, definitions) in [(2, &[44, 45][..]), (5, &[45][..])] {
            world.tick += elapsed;
            let mut out = Vec::new();
            messages::append_hero_snapshot(&mut out, &world, world.entities.view(0));
            effects.append_snapshot(world.tick, &visible, &mut out, true);
            let buffs: Vec<_> = out
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) => Some(b),
                    _ => None,
                })
                .collect();
            assert_eq!(
                buffs
                    .iter()
                    .map(|b| b.prefix.definition)
                    .collect::<Vec<_>>(),
                definitions
            );
            assert_eq!(buffs.last().unwrap().extras.unwrap().stacks, 18);
            if elapsed == 2 {
                assert!((buffs[0].prefix.duration() - 0.15).abs() < 0.001);
            }
            assert!(
                !out.iter()
                    .filter_map(halcyon_protocol::ResourceChange::read)
                    .any(|r| r.resource() == halcyon_protocol::ActorResource::SpendableGold)
            );
        }
    }

    #[test]
    fn keyframe_keeps_cooldown_presets_with_their_hero_in_registration_order() {
        // First two 048A bodies for actor 1523, Solo c65272bb chunk 0.
        // Ordering by key would reverse this pair.
        let first = InitCooldownBody::read_exact(&[
            0, 0, 5, 0xf3, 0xb8, 0x55, 0xd7, 0x52, 0, 0, 0, 0, 0x40, 0xa0, 0, 0, 1, 1, 1, 0, 1, 0,
        ])
        .unwrap();
        let second = InitCooldownBody::read_exact(&[
            0, 0, 5, 0xf3, 0x1e, 0x27, 0x5d, 0xc1, 0, 0, 0, 0, 0x3f, 0, 0, 0, 1, 1, 1, 0, 1, 0,
        ])
        .unwrap();
        let other = InitCooldownBody {
            owner: 1522,
            ..first
        };
        let unseen = InitCooldownBody {
            owner: 1521,
            ..first
        };
        let hero = HeroSpawnBody::new(261, 0, first.owner, 1, 1).encode();
        let teammate = HeroSpawnBody::new(0, 0, other.owner, 1, 2).encode();
        let snapshot = Snapshot {
            buff_boundary: 0,
            skye_owners: Default::default(),
            tick: TICK_HZ,
            phase: TickPhase::Before,
            solo_rise: false,
            ability_timers: RiseAbilityTimers::default(),
            reboots: Vec::new(),
            roster: vec![],
            settings: Message::known(Opcode::MatchSettings, []),
            scene: Message::known(Opcode::SceneSettings, []),
            actors: vec![hero.clone(), teammate.clone()],
            visible: BTreeSet::from([first.owner, other.owner]),
            masked_blitz: Vec::new(),
            masked_units: BTreeMap::new(),
        };
        let set_timer = |key, value| {
            ModifyCooldownBody::from_mode(first.owner, key, value, CooldownMode::Set).encode()
        };
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                set_timer(first.key, 9.),
                first.encode(),
                second.encode(),
                other.encode(),
                unseen.encode(),
                first.encode(),
                set_timer(first.key, 3.),
                set_timer(42, 4.),
            ],
        );
        let rendered = snapshot.render(&effects);
        let start = rendered
            .iter()
            .position(|m| m.is(Opcode::HeroSpawn))
            .unwrap();
        assert_eq!(
            &rendered[start..],
            &[
                hero,
                InitCooldownBody { value: 2., ..first }.encode(),
                second.encode(),
                teammate,
                other.encode(),
                set_timer(42, 3.),
                Message::known(Opcode::SceneLoadedDismiss, [0]),
            ]
        );
        effects.observe(
            TICK_HZ,
            &[DestroyEntityBody { actor: first.owner }.encode()],
        );
        let remaining: Vec<_> = snapshot
            .render(&effects)
            .into_iter()
            .filter(|m| m.is(Opcode::InitCooldown) || m.is(Opcode::ModifyCooldown))
            .collect();
        assert_eq!(remaining, [other.encode()]);
    }

    #[tokio::test]
    async fn rise_seek_preserves_the_sent_speed_layers_for_subsequent_deltas() {
        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Tony"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let sent = room.scene_views[0].mirror.get_mut(1).unwrap();
        // At 1810s a capped flat bonus of 3.5995 was within 0.15 of the
        // published 3.5. Later updates subtract 2.5 and add 2.5995.
        sent.move_speed_base = 3.9;
        sent.move_speed_flat = 3.5;
        sent.move_speed_pct = 0.;
        let snapshot = Snapshot::capture(&room, 0, 1810 * TICK_HZ);
        room.scene_views[0]
            .mirror
            .get_mut(1)
            .unwrap()
            .move_speed_flat = 1.;
        let hero = snapshot
            .actors
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.move_speed_bonus, 3.5);
        assert_eq!(hero.move_speed_pct, 0.);
        let restored = hero.move_speed + (hero.move_speed_bonus - 2.5 + 2.5995);
        assert!((restored - 7.4995).abs() < 1e-5);
    }

    #[tokio::test]
    async fn blitz_seek_keeps_anonymous_slow_until_the_live_restoration() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let sent = room.scene_views[0].mirror.get_mut(1).unwrap();
        sent.move_speed_base = 3.7;
        sent.move_speed_pct = -0.6;
        let snapshot = Snapshot::capture(&room, 0, 190 * TICK_HZ);
        let hero = snapshot
            .actors
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.move_speed_pct, -0.6);
    }

    #[tokio::test]
    async fn fold_seek_keeps_anonymous_slow_until_the_live_restoration() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("standard_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let sent = room.scene_views[0].mirror.get_mut(1).unwrap();
        sent.move_speed_base = 3.7;
        sent.move_speed_pct = -0.6;
        let snapshot = Snapshot::capture(&room, 0, 190 * TICK_HZ);
        let hero = snapshot
            .actors
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.move_speed_pct, -0.6);
    }

    #[tokio::test]
    async fn blitz_seek_reconciles_public_items_without_regranting_known_instances() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let item = halcyon_sim::BasicItem::WeaponBlade;
        let friendly = room.world.purchase(1, item).unwrap().granted;
        let enemy = room.world.purchase(2, item).unwrap().granted;
        let destroyed = room.world.purchase(4, item).unwrap().granted;
        assert!(BlitzSettlement::capture(&room, 0).is_none());
        room.world.winner = Some(0);
        let settlement = BlitzSettlement::capture(&room, 0).unwrap();

        let mut inventory = BlitzInventory::default();
        let (known, owner_spawn, _) = &settlement.heroes[0];
        let duplicate = ItemGrantBody {
            actor: *known,
            item: 457,
            instance: 2000,
        };
        let stale = ItemGrantBody {
            actor: *known,
            item: item.template(),
            instance: friendly.instance + 1_000,
        };
        let (known_enemy, enemy_spawn, _) = &settlement.heroes[1];
        let (hidden, destroyed_spawn, _) = &settlement.heroes[3];
        inventory.observe(&[
            owner_spawn.clone(),
            duplicate.encode(),
            stale.encode(),
            enemy_spawn.clone(),
            destroyed_spawn.clone(),
            DestroyEntityBody { actor: *hidden }.encode(),
        ]);
        let mut batch = vec![
            crate::replication::result_frames::statistics_snapshot(&room.world).unwrap(),
            crate::replication::result_frames::score_or_time_end(&room.queue, &room.world).unwrap(),
        ];
        inventory.reconcile_terminal(&mut batch, &settlement);

        assert_eq!(inventory.0.len(), 6);
        for (actor, held) in [(known, friendly), (known_enemy, enemy), (hidden, destroyed)] {
            use halcyon_protocol::ItemStack;
            assert_eq!(
                inventory.0[actor],
                BTreeMap::from([
                    (2000, ItemStack::single(457)),
                    (2001, ItemStack::single(526)),
                    (held.instance, ItemStack::single(item.template())),
                ])
            );
        }
        let grants: Vec<_> = batch
            .iter()
            .filter(|frame| frame.is(Opcode::ItemGrant))
            .map(|frame| ItemGrantBody::read_exact(&frame.body).unwrap())
            .collect();
        assert!(!grants.iter().any(|grant| grant.actor == *known));
        assert!(
            !grants.iter().any(|grant| grant.actor == *known_enemy),
            "known_enemy item was already embedded in its HeroSpawn; must not re-grant"
        );
        assert!(!batch.iter().any(|frame| {
            frame.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                    .is_ok_and(|spawn| spawn.actor == *known_enemy)
        }));
        assert!(batch[0].is(Opcode::ConsumeItem));
        let spawn_idx = batch
            .iter()
            .position(|frame| {
                frame.is(Opcode::HeroSpawn)
                    && HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                        .is_ok_and(|spawn| spawn.actor == *hidden)
            })
            .unwrap();
        let hidden_spawn = HeroSpawnBody::read_unpadded_or_padded(&batch[spawn_idx].body).unwrap();
        assert_eq!(hidden_spawn.item_count, 3);
        assert_eq!(
            &hidden_spawn.item_handles[..3],
            &[2000, 2001, destroyed.instance]
        );
        assert_eq!(
            batch.iter().filter(|m| m.is(Opcode::ConsumeItem)).count(),
            1
        );
        assert_eq!(
            ConsumeItemBody::read_exact_or_padded(&batch[0].body)
                .unwrap()
                .instance,
            stale.instance
        );
        assert!(!grants.iter().any(|grant| grant.actor == *hidden));
        assert!(batch[batch.len() - 2].is(Opcode::PostMatchStats));
        assert!(batch.last().unwrap().is(Opcode::EndMatch));
    }

    #[test]
    fn nonhero_stacks_survive_seeks_only_on_the_granted_actor_and_handle() {
        // ARAL 1102a102 +877 #4316, #4372, #4449. The second update
        // follows the 50s seek, so the checkpoint must still declare two.
        let grant = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 7, 215, 0, 0, 5, 223, 68, 0, 0, 0, 46, 58, 1, 218, 0, 0, 0, 0, 0, 0,
            ],
        );
        let update = |target, instance, count| {
            halcyon_protocol::BuffStack {
                target,
                instance,
                count,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        let mut batch = [
            grant,
            update(2007, 11834, 2),
            update(2006, 11834, 7),
            update(2007, 11835, 8),
        ];
        assert!(batch.iter_mut().all(super::super::sanitize));
        effects.observe(969, &batch[..1]);
        effects.observe(985, &batch[1..]);
        let visible = BTreeSet::from([1503, 2007]);
        let mut out = Vec::new();
        effects.append(1000, &visible, &mut out);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(app))
            if app.prefix.target == 2007 && app.prefix.instance == 11834
            && app.prefix.definition == BuffDefinition::KrulSpectralSmiteDebuff.as_raw()));
        assert_eq!(out[1], batch[1]);
        effects.observe(1001, &[update(2007, 11834, 3)]);
        out.clear();
        effects.append_snapshot(1002, &visible, &mut out, true);
        assert!(matches!(out.as_slice(), [m] if matches!(m.fields(),
            Ok(Fields::BuffApplication(app)) if app.prefix.target == 2007
            && app.prefix.instance == 11834 && app.extras.unwrap().stacks == 3)));
        out.clear();
        effects.append(1002, &BTreeSet::from([1503]), &mut out);
        assert!(out.is_empty());
        effects.append(1100, &visible, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn amael_zero_stack_meter_survives_a_seek_as_an_extended_declaration() {
        // c65272bb, 2.000 s initial meter and 5.116 s start-match reset.
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 220, 0, 0, 5, 220, 188, 0, 0, 0, 8, 78, 5, 91, 0, 1, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ModifyBuffStack,
                    [0, 0, 5, 220, 0, 0, 8, 78, 0, 0, 0, 0, 0, 0],
                ),
            ],
        );
        let mut out = Vec::new();
        effects.append(10 * TICK_HZ, &BTreeSet::from([1500]), &mut out);
        assert!(matches!(out.as_slice(), [msg] if matches!(
            msg.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 1371
                && b.prefix.instance == 2126 && b.extras.unwrap().stacks == 0
        )));
    }

    #[test]
    fn amael_aral_seeks_keep_one_controller_through_hits_consumption_and_respawn() {
        use crate::modes::aral::fixtures::indexed;
        let sample: BTreeMap<_, _> = indexed(include_str!("../../modes/aral/fixtures/amael.tsv"))
            .chain(indexed(include_str!(
                "../../modes/aral/fixtures/dash_projectiles.tsv"
            )))
            .filter_map(|(game, n, m)| (game == 1).then_some((n, m)))
            .collect();
        let mut effects = Effects::default();
        let actor = 1504;
        let mut controller = None;
        for (n, count) in [
            (640, 1),
            (1728, 0),
            (4101, 1),
            (4363, 2),
            (6305, 2),
            (6365, 0),
            (35299, 1),
            (39768, 0),
        ] {
            effects.observe(n as u64, std::slice::from_ref(&sample[&n]));
            let mut out = Vec::new();
            effects.append(n as u64 + TICK_HZ, &BTreeSet::from([actor]), &mut out);
            assert_eq!(out.len(), 1, "#{n}");
            let Ok(Fields::BuffApplication(app)) = out[0].fields() else {
                panic!("#{n}")
            };
            assert_eq!(
                app.prefix.definition,
                BuffDefinition::AmaelEmpowerMeter.as_raw()
            );
            assert_eq!(
                app.prefix.instance,
                *controller.get_or_insert(app.prefix.instance)
            );
            assert_eq!(app.extras.unwrap().stacks, count, "#{n}");
        }
    }

    #[test]
    fn bloodsong_seek_retains_the_first_handle_and_only_unspent_hits_across_death() {
        let mut effects = Effects::default();
        let visible = BTreeSet::from([1504]);
        let mut instances = Vec::new();
        let mut resets = Vec::new();
        let mut hits = 0;
        for (_, n, row) in aral::fixtures::indexed(include_str!(
            "../../modes/aral/fixtures/glaive_bloodsong.tsv"
        )) {
            if let Ok(Fields::BuffApplication(app)) = row.fields()
                && app.prefix.definition == BuffDefinition::GlaiveAbilityPerkBloodsong.as_raw()
            {
                instances.push(app.prefix.instance);
                hits += 1;
            } else if let Some(reset) = row.buff_stack() {
                assert_eq!((reset.instance, reset.count), (instances[0], 0));
                resets.push(n);
                instances.truncate(1);
            } else if n != 19226 {
                continue;
            } else {
                assert!(row.is(Opcode::ActorDeath));
                assert_eq!(instances.len(), 17);
            }
            effects.observe(n as u64, &[row]);
            let mut out = Vec::new();
            effects.append(n as u64 + 1, &visible, &mut out);
            let grants = out
                .iter()
                .filter_map(|m| {
                    let Fields::BuffApplication(app) = m.fields().ok()? else {
                        return None;
                    };
                    Some(app.prefix.instance)
                })
                .collect::<Vec<_>>();
            assert_eq!(grants, instances, "#{n}");
            if !resets.is_empty() {
                assert_eq!(out.len(), instances.len() + 1);
                let reset = out[1].buff_stack().unwrap();
                assert_eq!((reset.instance, reset.count), (instances[0], 0));
            }
        }
        assert_eq!(resets, [14718, 17565, 27951]);
        assert_eq!((hits, instances.len()), (34, 12));
        effects.observe(30000, &[DestroyEntityBody { actor: 1504 }.encode()]);
        assert!(effects.buffs.is_empty());
    }

    #[test]
    fn baron_tube_flashes_do_not_accumulate_as_permanent_controller_instances() {
        let mut prefix = BuffPrefix {
            target: 1500,
            source: 1500,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            definition: 586,
            instance: 0x30_1000 + 586,
        };
        let mut effects = Effects::default();
        let extended = BuffExtras {
            stacks: 1,
            words: [0, 0, 1, 0],
        };
        for (instance, extras) in [
            (prefix.instance, Some(extended)),
            (30_000, None),
            (30_001, Some(extended)),
        ] {
            prefix.instance = instance;
            let msg = BuffApplication {
                prefix,
                extras,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            effects.observe(0, &[msg]);
        }
        let mut out = Vec::new();
        effects.append(TICK_HZ, &BTreeSet::from([1500]), &mut out);
        assert!(matches!(out.as_slice(), [message] if matches!(
            message.fields(), Ok(Fields::BuffApplication(buff))
                if buff.prefix.instance == 0x30_1000 + 586 && buff.extras == Some(extended)
        )));
    }

    #[test]
    fn rise_camp_reveal_checkpoints_refresh_the_first_instance_for_declared_actors() {
        // c65272bb, 48.629 s. Hits 9526 and 9559 extend the lifetime
        // of 9490 in the 50.042 s extended declaration.
        let first = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0x40, 0x66, 0, 0, 0x25, 0x12, 0, 62, 0, 0, 0, 0,
                0, 0,
            ],
        );
        let mut refresh = first.clone();
        refresh.body[10..14].copy_from_slice(&9559_u32.to_be_bytes());
        let mut effects = Effects::default();
        effects.observe(0, &[first]);
        effects.observe(TICK_HZ, &[refresh]);
        let mut out = vec![];
        for actor in [1517, 9203] {
            effects.append_snapshot(2 * TICK_HZ, &BTreeSet::from([actor]), &mut out, true);
            assert!(out.is_empty());
        }
        let both = BTreeSet::from([1517, 9203]);
        effects.append_snapshot(2 * TICK_HZ, &both, &mut out, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body.len(), 34);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == 9490 && (b.prefix.duration() - 1.2).abs() < 0.002
                && b.extras == Some(BuffExtras { stacks: 1, words: [0; 4] })));
    }

    #[tokio::test]
    async fn rise_seek_after_second_homeguard_pulse_retires_boost_on_interrupt() {
        let definition = BuffDefinition::SpawnStageMidMatchSpeedBoost;
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        let actor = u32::from(messages::wire_id(hero));
        let handles = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app))
                        if app.prefix.target == actor
                            && app.prefix.definition == definition.as_raw() =>
                    {
                        Some(app.prefix.instance)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut history = Vec::new();
        let [first, latest] = [40 * TICK_HZ, 41 * TICK_HZ].map(|tick| {
            room.world.tick = tick;
            let mut frame = replication::SeatTickFrame::default();
            scene::spawn_stage::collect_into_frames(&mut room, std::slice::from_mut(&mut frame));
            scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
            let live = frame.into_combined();
            room.scene_views[0].mirror.observe_batch(&live, tick);
            let instances = handles(&live);
            assert_eq!(instances.len(), 1);
            history.push((tick, live));
            instances[0]
        });
        assert_ne!(first, latest);
        let seek = room.world.tick + 1;
        let checkpoint = Snapshot::capture(&room, 0, seek).render_timeline(&history);
        assert_eq!(handles(&checkpoint), [latest]);

        room.world.tick = seek;
        room.world
            .entities
            .set_position(0, halcyon_sim::Position::default());
        // The interrupted simulation boost has ended before the sent timer.
        let exit = vec![
            scene::spawn_stage::visible_rise_homeguard(
                &room,
                hero,
                true,
                &room.scene_views[0].mirror,
            )
            .unwrap(),
        ];
        assert!(
            exit.iter()
                .filter_map(Message::buff_mutation)
                .any(|m| m.target == actor
                    && m.instance == latest
                    && m.change == BuffChange::Cancel)
        );
        let mut restored = Effects::default();
        restored.observe_for(seek, &checkpoint, true);
        assert!(restored.buffs.contains_key(&(actor, latest)));
        restored.observe_for(seek, &exit, true);
        assert!(
            !restored
                .buffs
                .values()
                .any(|b| b.prefix.target == actor && b.prefix.definition == definition.as_raw())
        );
    }

    #[tokio::test]
    async fn rise_seek_after_base_refresh_expires_permission_naturally_and_cancels_icon() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        let actor = u32::from(messages::wire_id(hero));
        let icon = scene::spawn_stage::periodic_instance(BuffDefinition::ShopCanShopIcon, hero);
        let handles = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app))
                        if app.prefix.target == actor
                            && app.prefix.definition
                                == BuffDefinition::ShopAllowStorePurchase.as_raw() =>
                    {
                        Some(app.prefix.instance)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut history = Vec::new();
        let [first, latest] = [40 * TICK_HZ, 41 * TICK_HZ].map(|tick| {
            room.world.tick = tick;
            let mut frame = replication::SeatTickFrame::default();
            scene::spawn_stage::collect_into_frames(&mut room, std::slice::from_mut(&mut frame));
            scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
            let live = frame.into_combined();
            room.scene_views[0].mirror.observe_batch(&live, tick);
            let instances = handles(&live);
            assert_eq!(instances.len(), 1);
            history.push((tick, live));
            instances[0]
        });
        assert_ne!(first, latest);
        let seek = room.world.tick + 1;
        let checkpoint = Snapshot::capture(&room, 0, seek).render_timeline(&history);
        assert_eq!(handles(&checkpoint), [first]);

        room.world.tick = seek;
        room.world
            .entities
            .set_position(0, halcyon_sim::Position::default());
        let mut frame = replication::SeatTickFrame::default();
        scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
        assert!(frame.into_combined().is_empty());

        let lapse = 41 * TICK_HZ + 3 * TICK_HZ / 2;
        room.world.tick = lapse;
        let mut frame = replication::SeatTickFrame::default();
        scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
        let exit = frame.into_combined();
        let cancels: Vec<_> = exit
            .iter()
            .filter_map(Message::buff_mutation)
            .filter(|m| m.target == actor && m.change == BuffChange::Cancel)
            .map(|m| m.instance)
            .collect();
        assert_eq!(cancels, [icon]);

        let mut restored = Effects::default();
        restored.observe_for(seek, &checkpoint, true);
        assert!(restored.buffs.contains_key(&(actor, first)));
        restored.observe_for(lapse, &exit, true);
        assert!(!restored.buffs.values().any(|b| b.prefix.target == actor
            && b.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw()));
        // Binary16 remaining duration (1.45s -> 1.4501953s) expires by the next tick.
        assert!(
            !restored
                .buffs
                .values()
                .any(|b| b.active_at(seconds(lapse + 1))
                    && b.prefix.target == actor
                    && b.prefix.definition == BuffDefinition::ShopAllowStorePurchase.as_raw())
        );
    }

    #[test]
    fn rise_base_respawn_checkpoint_preserves_first_self_grants_and_seven_recharge_stacks() {
        // c65272bb actor 1522 at 49.119, 49.627 and 49.720. The 50.042
        // checkpoint retains 9507, 9508 and 9511 despite the fresh IDs.
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 64, 0, 0, 0, 37, 35, 0, 251, 0, 7, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 36, 0, 174, 0, 1, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 188, 0, 0, 0, 37, 39, 0, 173, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 40, 0, 251, 0, 0, 0, 0, 0, 0,
                    ],
                ),
            ],
        );
        effects.observe(
            10,
            &[Message::known(
                Opcode::ApplyBuffExtended,
                [
                    0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 93, 0, 174, 0, 1, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            )],
        );
        effects.observe(
            12,
            &[Message::known(
                Opcode::ApplyBuffExtended,
                [
                    0, 0, 5, 242, 0, 0, 25, 131, 62, 0, 0, 0, 37, 109, 0, 174, 0, 1, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            )],
        );
        let actors = BTreeSet::from([1522, 6531]);
        let mut out = Vec::new();
        effects.append_snapshot(18, &actors, &mut out, true);
        let rows = out
            .iter()
            .map(|m| {
                assert_eq!(m.body.len(), 34);
                let Fields::BuffApplication(b) = m.fields().unwrap() else {
                    panic!("expected fountain buff")
                };
                assert_eq!((b.prefix.source, b.prefix.target), (1522, 1522));
                let extras = b.extras.unwrap();
                (
                    b.prefix.definition,
                    b.prefix.instance,
                    extras.stacks,
                    extras.words[2],
                    (b.prefix.duration() * TICK_HZ as f32).round() as i32,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (251, 9507, 7, 0, 22),
                (174, 9508, 1, 451, 24),
                (173, 9511, 1, 0, -20)
            ]
        );
        out.clear();
        effects.append_snapshot(42, &actors, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance == 9511)
        );
    }

    #[test]
    fn skaarf_burn_seek_keeps_only_the_latest_fan_the_flames_instance() {
        let sample: BTreeMap<_, _> =
            aral::fixtures::indexed(include_str!("../../modes/aral/fixtures/skaarf_goop.tsv"))
                .map(|(_, n, m)| (n, m))
                .collect();
        let mut effects = Effects::default();
        effects.observe(0, std::slice::from_ref(&sample[&5637]));
        for (tick, row, instance) in [(6, 5707, 0x100a), (10, 5754, 0x1014)] {
            effects.observe(tick, std::slice::from_ref(&sample[&row]));
            let mut out = Vec::new();
            effects.append_snapshot(tick, &BTreeSet::from([1501, 1503]), &mut out, false);
            assert_eq!(out.len(), 1);
            let Fields::BuffApplication(burn) = out[0].fields().unwrap() else {
                panic!("expected Skaarf burn")
            };
            assert_eq!(burn.prefix.definition, BuffDefinition::SkaarfBurn.as_raw());
            assert_eq!(burn.prefix.instance, instance);
            assert_eq!(burn.extras.unwrap().stacks, 0);
        }
    }

    #[test]
    fn core_charge_checkpoints_keep_the_refreshed_instance_for_each_overload() {
        // c65272bb, 44.177 and 47.544. The second pair of live IDs never
        // appears in the 50.042 checkpoint. Both original IDs have two stacks.
        let apply = |instance: u32, def: u16| {
            let mut body = [0u8; 22];
            body[..10].copy_from_slice(&[0, 0, 5, 240, 0, 0, 5, 240, 0x48, 0]);
            body[10..14].copy_from_slice(&instance.to_be_bytes());
            body[14..16].copy_from_slice(&def.to_be_bytes());
            Message::known(Opcode::ApplyBuffCompact, body)
        };
        let refresh = |instance: u32| {
            let mut body = [0u8; 14];
            body[..4].copy_from_slice(&[0, 0, 5, 240]);
            body[4..8].copy_from_slice(&instance.to_be_bytes());
            body[8..12].copy_from_slice(&8f32.to_be_bytes());
            Message::known(Opcode::ModifyBuffDuration, body)
        };
        let mut effects = Effects::default();
        effects.observe(884, &[apply(9188, 689), apply(9189, 690)]);
        effects.observe(
            951,
            &[
                refresh(9188),
                refresh(9189),
                apply(9421, 689),
                apply(9422, 690),
            ],
        );
        effects.observe(990, &[refresh(9188), refresh(9189)]);
        let visible = BTreeSet::from([1520]);
        let mut out = vec![];
        effects.append_snapshot(1001, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        for (msg, (definition, instance)) in out.iter().zip([(689, 9188), (690, 9189)]) {
            let Fields::BuffApplication(app) = msg.fields().unwrap() else {
                panic!()
            };
            assert_eq!(
                (app.prefix.definition, app.prefix.instance),
                (definition, instance)
            );
            assert_eq!(app.extras.unwrap().stacks, 2);
            assert!((app.prefix.duration() - 7.441406).abs() < 1. / TICK_HZ as f32);
        }
        // A cancellation addresses the original negative half only.
        effects.observe(
            1002,
            &[Message::known(
                Opcode::CancelBuff,
                [0, 0, 5, 240, 0, 0, 0x23, 0xe5, 0, 0, 0, 0, 0, 0],
            )],
        );
        effects.observe(1003, &[refresh(9188), apply(9780, 689), apply(9781, 690)]);
        out.clear();
        effects.append_snapshot(1004, &visible, &mut out, true);
        let instances: Vec<_> = out
            .iter()
            .map(|msg| {
                let Fields::BuffApplication(app) = msg.fields().unwrap() else {
                    panic!()
                };
                (app.prefix.instance, app.extras.unwrap().stacks)
            })
            .collect();
        assert_eq!(instances, [(9188, 3), (9781, 1)]);
        out.clear();
        effects.append_observed(
            1163,
            TickPhase::After,
            &visible,
            &BTreeSet::new(),
            &mut out,
            true,
        );
        assert!(out.is_empty());
    }

    fn overload_change(target: u32, instance: u32, change: BuffChange) -> Message {
        halcyon_protocol::BuffMutation {
            target,
            instance,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    }

    #[test]
    fn core_charge_duration_updates_can_renew_both_overloads_on_the_expiry_tick() {
        use crate::abilities::hero_wire::packets::apply_buff;

        let actor = 1520;
        let overloads = [
            (9188, BuffDefinition::AlphaCoreOverloadStacksBuff),
            (9189, BuffDefinition::AlphaCoreOverloadStacksDebuff),
        ];
        let grants = overloads.map(|(id, def)| apply_buff(actor, actor, id, def, 8.).unwrap());
        let refreshes =
            overloads.map(|(id, _)| overload_change(actor, id, BuffChange::Duration(8.)));
        let start = 100;
        let deadline = start + 8 * TICK_HZ;
        let mut effects = Effects::default();
        effects.observe(start, &grants);
        effects.observe_for(deadline, &[messages::world_clock(deadline)], false);
        let mut out = Vec::new();
        effects.append_observed(
            deadline,
            TickPhase::After,
            &BTreeSet::from([actor]),
            &BTreeSet::new(),
            &mut out,
            false,
        );
        assert!(out.is_empty());
        effects.observe_for(deadline, &refreshes, false);
        effects.append_snapshot(deadline + 5, &BTreeSet::from([actor]), &mut out, true);
        assert_eq!(out.len(), overloads.len());
        for (message, (instance, definition)) in out.iter().zip(overloads) {
            let Fields::BuffApplication(app) = message.fields().unwrap() else {
                panic!("expected Core Overload")
            };
            assert_eq!(app.prefix.instance, instance);
            assert_eq!(app.prefix.definition, definition.as_raw());
            assert_eq!(app.prefix.duration(), 7.75);
        }

        let mut skipped = Effects::default();
        skipped.observe(start, &grants);
        skipped.observe(deadline + 1, &refreshes);
        assert!(skipped.buffs.is_empty());
    }

    #[test]
    fn core_charge_folds_a_separate_delivery_only_on_the_renewal_tick() {
        use crate::abilities::hero_wire::packets::apply_buff;

        let actor = 1520;
        let cost = BuffDefinition::AlphaCoreOverloadStacksDebuff;
        let grant = |id| apply_buff(actor, actor, id, cost, 8.).unwrap();
        let change = |change| overload_change(actor, 9189, change);
        let deadline = 8 * TICK_HZ;
        for offset in [0, 1] {
            let mut effects = Effects::default();
            effects.observe_for(0, &[grant(9189)], true);
            effects.observe_for(deadline, &[change(BuffChange::Duration(8.))], true);
            effects.observe_for(deadline + offset, &[grant(9422)], true);
            let checkpoint = |effects: &Effects| {
                let mut out = Vec::new();
                effects.append_snapshot(deadline + 2, &BTreeSet::from([actor]), &mut out, true);
                out.iter()
                    .map(|m| {
                        let Fields::BuffApplication(app) = m.fields().unwrap() else {
                            panic!()
                        };
                        (app.prefix.instance, app.extras.unwrap().stacks)
                    })
                    .collect::<Vec<_>>()
            };
            if offset == 0 {
                assert_eq!(checkpoint(&effects), [(9189, 2)]);
                effects.observe_for(deadline + 2, &[change(BuffChange::Cancel)], true);
                assert!(checkpoint(&effects).is_empty());
            } else {
                assert_eq!(checkpoint(&effects), [(9189, 1), (9422, 1)]);
            }
        }
    }

    #[tokio::test]
    async fn core_charge_seek_declares_the_overload_before_the_first_delta_renews_it() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use crate::transport::recording::CHUNK_TICKS;

        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Alpha"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let boundary = 3 * CHUNK_TICKS;
        room.world.tick = boundary - 1;
        let actor = 1500;
        let cost = BuffDefinition::AlphaCoreOverloadStacksDebuff;
        let grant = apply_buff(actor, actor, 9189, cost, 8.).unwrap();
        let delta = [overload_change(actor, 9189, BuffChange::Duration(8.))];
        let mut effects = Effects::default();
        effects.observe_for(boundary - 8 * TICK_HZ, &[grant], true);
        let checkpoint = Snapshot::capture(&room, 0, boundary).render_before(&effects, &delta);
        let overload = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.definition == cost.as_raw() => {
                        assert!(crate::transport::recording::is_recordable_message(
                            m.clone()
                        ));
                        Some(b.prefix)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let declared = overload(&checkpoint);
        assert_eq!(declared.len(), 1);
        assert_eq!((declared[0].target, declared[0].instance), (actor, 9189));
        let duration = declared[0].duration();
        assert!(duration > 0. && duration <= 1. / TICK_HZ as f32);
        let mut seek = Effects::default();
        seek.observe_for(boundary, &checkpoint, true);
        let visible = BTreeSet::from([actor]);
        let mut later = Vec::new();
        seek.append_snapshot(boundary + 1, &visible, &mut later, true);
        assert!(overload(&later).is_empty());
        seek.observe_for(boundary, &delta, true);
        later.clear();
        seek.append_snapshot(boundary + TICK_HZ, &visible, &mut later, true);
        assert_eq!(
            overload(&later),
            [BuffPrefix::timed_self(actor, 9189, cost, 7.)]
        );
    }

    #[test]
    fn attack_reveal_checkpoints_keep_the_first_instance_and_latest_duration() {
        use BuffDefinition::{GloballyVisible, Revealed};
        // Solo c65272bb actor 1515, 35.020..39.644s rounded to 20 Hz.
        // At 40.032s both 043F rows have duration 0x3f3f and stacks=1.
        let pulse = |definition: BuffDefinition, instance| {
            BuffApplication {
                prefix: BuffPrefix {
                    target: 1515,
                    source: 1515,
                    duration_bits: 0x4066,
                    instance,
                    definition: definition.as_raw(),
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe(700, &[pulse(Revealed, 8741)]);
        for (tick, id) in [
            (715, 8767),
            (731, 8805),
            (752, 8844),
            (772, 8884),
            (793, 8935),
        ] {
            effects.observe(tick, &[pulse(Revealed, id), pulse(GloballyVisible, id + 1)]);
        }
        let visible = BTreeSet::from([1515]);
        let mut out = vec![];
        effects.append_snapshot(801, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        for (record, (definition, instance)) in
            out.iter().zip([(Revealed, 8741), (GloballyVisible, 8768)])
        {
            let Fields::BuffApplication(app) = record.fields().unwrap() else {
                panic!()
            };
            assert_eq!(
                (app.prefix.definition, app.prefix.instance),
                (definition.as_raw(), instance)
            );
            assert_eq!(
                app.extras,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4]
                })
            );
            assert!((app.prefix.duration() - 1.8115234).abs() < 1. / TICK_HZ as f32);
        }
        let next = 793 + halcyon_sim::ATTACK_REVEAL_TICKS;
        effects.observe(next, &[pulse(Revealed, 8999)]);
        out.clear();
        effects.append_snapshot(next, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(app)) if app.prefix.instance == 8999)
        );
    }

    #[test]
    fn attack_reveals_do_not_replace_other_visibility_effects() {
        use BuffDefinition::{GloballyVisible, Revealed};
        let apply = |source, instance, definition, duration| {
            let mut prefix = BuffPrefix::timed_self(1500, instance, definition, duration);
            prefix.source = source;
            BuffApplication {
                prefix,
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                apply(1500, 1, GloballyVisible, -1.),
                apply(1500, 2, Revealed, 4.),
                apply(1501, 3, Revealed, 2.2),
                apply(1500, 4, Revealed, 2.2),
                apply(1500, 5, GloballyVisible, 2.2),
            ],
        );
        effects.observe(
            1,
            &[
                apply(1500, 6, Revealed, 2.2),
                apply(1500, 7, GloballyVisible, 2.2),
            ],
        );
        let mut out = vec![];
        let visible = BTreeSet::from([1500, 1501]);
        effects.append(2, &visible, &mut out);
        let ids = out
            .iter()
            .map(|message| {
                let Fields::BuffApplication(app) = message.fields().unwrap() else {
                    panic!()
                };
                app.prefix.instance
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
        out.clear();
        effects.append(5 * TICK_HZ, &visible, &mut out);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(app)) if app.prefix.instance == 1)
        );
    }

    #[test]
    fn rise_skye_seek_only_rebinds_witnessed_self_refreshes() {
        use crate::abilities::hero_wire::packets::apply_buff;
        for (definition, duration) in [
            (BuffDefinition::SkyeLockedOnSkye, -1.),
            (BuffDefinition::SkyeJumpJetsPending, 0.3),
            (BuffDefinition::SkyeCircleStrafing, 1.8),
        ] {
            let grant = |source, id, d| apply_buff(1519, source, id, definition, d).unwrap();
            let mut owners = SkyeOwners::default();
            let active = grant(1519, 9269, duration);
            let Ok(Fields::BuffApplication(app)) = active.fields() else {
                panic!()
            };
            let mut rows = [grant(1519, 9149, duration), grant(1515, 9148, duration)];
            owners.witness(app.prefix, |_| false);
            owners.reconcile(&mut rows);
            assert_eq!(rows[0], grant(1519, 9149, duration));
            owners.witness(app.prefix, |id| id == 9269);
            owners.reconcile(&mut rows);
            assert_eq!(rows, [active, grant(1515, 9148, duration)]);
        }
    }

    #[test]
    fn rise_overlapping_refreshes_keep_the_first_instance_until_expiry() {
        // Solo c65272bb, Skye 1519 at 43.537 and 44.78. A compact
        // application has a fresh ID each time, even within one lifetime.
        let first = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 5, 239, 0, 0, 5, 239, 0x3e, 0xcc, 0, 0, 0x23, 0xbd, 2, 0x5d, 0, 0, 0, 0, 0, 0,
            ],
        );
        let mut second = first.clone();
        second.body[10..14].copy_from_slice(&9269_u32.to_be_bytes());
        let mut effects = Effects::default();
        let visible = BTreeSet::from([1519]);
        effects.observe(0, &[first]);
        effects.observe(TICK_HZ, std::slice::from_ref(&second));
        let mut out = vec![];
        effects.append_snapshot(2 * TICK_HZ, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body.len(), 34);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == 9149 && (b.prefix.duration() - 0.7).abs() < 0.002
                && b.extras == Some(BuffExtras { stacks: 1, words: [0;4] })));
        effects.observe(3 * TICK_HZ, &[second]);
        out.clear();
        effects.append_snapshot(3 * TICK_HZ, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance == 9269)
        );
    }

    #[test]
    fn idris_crystal_path_replays_range_until_the_item_change_not_death() {
        // ARAL 01, 13529..13530, death at 27782, removal at 29307.
        // VGR compact applications omit the live frame's six alignment bytes.
        let prefix = [0, 0, 5, 220, 0, 0, 5, 220, 188, 0, 0, 0, 22, 15, 3, 55];
        let path = Message::known(Opcode::ApplyBuffCompact, [&prefix[..], &[0; 6]].concat());
        let range = Message::known(
            Opcode::ModifyActorAttribute,
            [
                0, 0, 5, 220, 255, 255, 255, 255, 64, 115, 51, 51, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let mut effects = Effects::default();
        effects.observe(1, &[path, range.clone()]);
        effects.observe(2, &[Message::actor_death(1500, 1504)]);
        let visible = BTreeSet::from([1500]);
        let mut out = Vec::new();
        effects.append(3, &BTreeSet::new(), &mut out);
        assert!(out.is_empty());
        effects.append(3, &visible, &mut out);
        assert_eq!(
            out,
            [Message::known(Opcode::ApplyBuffCompact, prefix), range]
        );
        effects.observe(
            4,
            &[Message::known(
                Opcode::CancelBuff,
                [0, 0, 5, 220, 0, 0, 22, 15, 0, 0, 0, 0, 0, 0],
            )],
        );
        out.clear();
        effects.append(5, &visible, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn celeste_death_effect_ends_at_corpse_cleanup_or_respawn() {
        use halcyon_protocol::{ActorDeadBody, ActorRespawnBody};
        const CELESTE: u32 = 1502;
        let death_vfx = BuffApplication {
            prefix: BuffPrefix {
                target: CELESTE,
                source: CELESTE,
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance: 9001,
                definition: BuffDefinition::CelesteDeathVfx.as_raw(),
            },
            extras: None,
            suffix: &[0; 6],
        }
        .to_message()
        .unwrap();
        let checkpoint = |effects: &Effects, tick| {
            let mut out = Vec::new();
            effects.append(tick, &BTreeSet::from([CELESTE]), &mut out);
            out.into_iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(buff)) => Some(buff.prefix.definition),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for cleanup in [true, false] {
            let mut effects = Effects::default();
            effects.observe(1, &[Message::actor_death(CELESTE, 1503), death_vfx.clone()]);
            assert_eq!(checkpoint(&effects, 2), [537]);
            if cleanup {
                effects.observe(3, &[ActorDeadBody { actor: CELESTE }.encode_padded()]);
                assert!(checkpoint(&effects, 4).is_empty());
            }
            effects.observe(
                5,
                &[ActorRespawnBody {
                    actor: CELESTE,
                    position: [1., 0., 2.],
                }
                .encode_padded()],
            );
            assert!(checkpoint(&effects, 6).is_empty());
        }
    }

    #[test]
    fn seek_retains_permanent_map_rules_only_for_declared_heroes() {
        let grant = |target, duration| {
            BuffApplication {
                prefix: BuffPrefix::timed_self(
                    target,
                    2010,
                    BuffDefinition::Standard3v3ScoutCamAdjust,
                    duration,
                ),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        let travel = BuffApplication {
            prefix: BuffPrefix::timed_self(1500, 2012, BuffDefinition::ItemTravel, -1.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let talent = BuffApplication::talent_extended(
            1500,
            2011,
            halcyon_data::talent_buff_definition("Talent_Idris_ShimmerHeal").unwrap(),
            5,
        )
        .to_message()
        .unwrap();
        effects.observe(
            0,
            &[
                grant(1500, -1.),
                grant(1501, -1.),
                grant(1502, 3.),
                talent.clone(),
                travel.clone(),
            ],
        );
        effects.observe(1, &[Message::actor_death(1500, 1501)]);
        let mut hero = HeroSpawnBody::new(243, 0, 1500, 1, 16);
        hero.hp = 0.;
        let mut out = vec![
            hero.encode(),
            HeroSpawnBody::new(244, 0, 1502, 2, 18).encode(),
        ];
        effects.append(2, &BTreeSet::new(), &mut out);
        assert_eq!(out[2..], [grant(1500, -1.), talent.clone()]);
        hero.hp = 500.;
        let mut out = vec![hero.encode()];
        effects.append(3, &BTreeSet::new(), &mut out);
        assert_eq!(out[1..], [grant(1500, -1.), talent, travel]);
    }

    #[test]
    fn phinn_seek_keeps_the_scene_passive_and_waits_for_the_respawn_grant() {
        let hero = 10;
        let actor = u32::from(messages::wire_id(hero));
        let def = BuffDefinition::PhinnPerkResistCc;
        let passive = scene::spawn_stage::periodic_instance(def, hero);
        let slot = halcyon_sim::sim_buff_instance(hero, halcyon_sim::SimBuffKind::PhinnUnstoppable);
        let grant = |instance, extras| {
            BuffApplication {
                prefix: BuffPrefix::timed_self(actor, instance, def, -1.),
                extras,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe_for(
            0,
            &[grant(passive, Some(SINGLE_STACK)), grant(slot, None)],
            true,
        );
        effects.observe_for(1, &[Message::actor_death(actor, 1500)], true);
        let mut out = Vec::new();
        let visible = BTreeSet::from([actor]);
        effects.append_snapshot(2, &visible, &mut out, true);
        assert_eq!(out, [grant(passive, Some(SINGLE_STACK))]);
        effects.observe_for(3, &[grant(slot, None)], true);
        out.clear();
        effects.append_snapshot(4, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        assert!(out.contains(&grant(slot, Some(SINGLE_STACK))));
    }

    #[test]
    fn rise_seek_between_death_and_respawn_drops_simulation_equipment_grants() {
        use crate::abilities::hero_wire;
        use halcyon_sim::{BasicItem, World};

        let mut world = World::new(13, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let hero = world.entities[0].id;
        let actor = u32::from(messages::wire_id(hero));
        let killer = u32::from(messages::wire_id(world.entities[5].id));
        let visible = BTreeSet::from([actor]);
        world.entities.set_gold(0, 5000);
        for (item, definition) in [
            (BasicItem::SprintBoots, BuffDefinition::ItemSprintBoots),
            (
                BasicItem::StormguardBanner,
                BuffDefinition::ItemStormguardBanner,
            ),
            (BasicItem::Stormcrown, BuffDefinition::ItemStormcrown),
        ] {
            world.purchase(hero, item).unwrap();
            let buff = world
                .active_actor_buffs(hero)
                .into_iter()
                .find(|b| hero_wire::sim_buff_to_wire(b.kind) == Some(definition))
                .unwrap();
            let grant = hero_wire::packets::apply_buff(
                actor,
                actor,
                buff.instance,
                definition,
                buff.remaining_seconds,
            )
            .unwrap();
            let mut effects = Effects::default();
            effects.observe_for(0, &[grant], true);
            let mut checkpoint = Vec::new();
            effects.append_snapshot(1, &visible, &mut checkpoint, true);
            assert_eq!(checkpoint.len(), 1, "{definition:?}");

            // The client clears the grant on ActorDeath without a CancelBuff.
            effects.observe_for(2, &[Message::actor_death(actor, killer)], true);
            checkpoint.clear();
            effects.append_snapshot(3, &visible, &mut checkpoint, true);
            assert!(checkpoint.is_empty(), "{definition:?}");

            let inventory = BuffPrefix::timed_self(
                actor,
                scene::spawn_stage::periodic_instance(definition, hero),
                definition,
                buff.remaining_seconds,
            );
            assert!(scene::hero_passives::persists_through_death(inventory));
        }
    }

    #[test]
    fn solo_checkpoints_keep_intrinsic_passives_across_death_but_drop_temporary_buffs() {
        // Solo c65272bb chunk 0, Tony 1521. His durability and Rise tuning
        // have the same instances throughout all fourteen checkpoints.
        let durability = Message::known(
            Opcode::ApplyBuffExtended,
            [
                0, 0, 5, 241, 0, 0, 5, 241, 188, 0, 0, 0, 8, 94, 3, 91, 0, 1, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let tuning = Message::known(
            Opcode::ApplyBuffExtended,
            [
                0, 0, 5, 241, 0, 0, 5, 241, 188, 0, 0, 0, 8, 95, 4, 37, 0, 1, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let temporary = BuffApplication::shopping_delay(1521, 2176, 15.)
            .to_message()
            .unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &[durability, tuning, temporary]);
        effects.observe(1, &[Message::actor_death(1521, 1517)]);
        let mut out = Vec::new();
        effects.append(2, &BTreeSet::from([1521]), &mut out);
        let observed = out
            .iter()
            .map(|msg| {
                let Fields::BuffApplication(b) = msg.fields().unwrap() else {
                    panic!("expected effect")
                };
                assert_eq!(
                    b.extras,
                    Some(BuffExtras {
                        stacks: 1,
                        words: [0; 4]
                    })
                );
                (b.prefix.definition, b.prefix.instance)
            })
            .collect::<Vec<_>>();
        assert_eq!(observed, [(859, 2142), (1061, 2143)]);
    }

    #[test]
    fn rise_timed_turret_controllers_do_not_gain_a_tick_at_startup() {
        let first = [
            Message::known(
                Opcode::ApplyBuffCompact,
                [
                    0, 0, 7, 221, 255, 255, 255, 255, 92, 176, 0, 0, 25, 142, 0, 200,
                ],
            ),
            Message::known(
                Opcode::ApplyBuffCompact,
                [
                    0, 0, 7, 221, 255, 255, 255, 255, 95, 128, 0, 0, 25, 143, 0, 202,
                ],
            ),
        ];
        let mut effects = Effects::default();
        effects.observe(1, &first);
        for (tick, count) in [(299, 2), (300, 1), (479, 1), (480, 0)] {
            let mut out = Vec::new();
            effects.append_snapshot(tick * TICK_HZ, &BTreeSet::from([2013]), &mut out, true);
            assert_eq!(out.len(), count);
        }
    }

    #[test]
    fn rise_river_lockout_starts_a_new_handle_on_the_previous_deadline() {
        use halcyon_sim::map_5v5::{RiverBuff, RiverEffect};

        let mut effects = Effects::default();
        let deadline = RiverBuff::LOCKOUT_TICKS;
        for (tick, instance) in [(0, 8742), (deadline, 8781)] {
            let mut batch = Vec::new();
            let lock = RiverEffect {
                buff: RiverBuff::CombatLockout,
                instance,
                until: tick + deadline,
            };
            replication::rise_map::append_river(&mut batch, 23, lock, None, tick, false);
            effects.observe_for(tick, &batch, true);
        }
        let mut out = Vec::new();
        effects.append_snapshot(deadline, &BTreeSet::from([1522]), &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::RiverCombatLockout.as_raw()
                && b.prefix.instance == 8781 && b.prefix.duration() == 5.));
    }

    #[test]
    fn rise_river_refresh_cancel_and_lethal_lock_use_original_handles() {
        use halcyon_sim::map_5v5::{RiverBuff, RiverEffect, RiverSide};
        use replication::rise_map::append_river;

        let mut effects = Effects::default();
        let visible = BTreeSet::from([1522]);
        let mut out = Vec::new();
        for (tick, instance) in [(0, 8642), (6, 8649)] {
            out.clear();
            let effect = RiverEffect {
                buff: RiverBuff::Bonus(RiverSide::North),
                instance,
                until: tick + 10,
            };
            append_river(&mut out, 23, effect, None, tick, false);
            effects.observe(tick, &out);
        }
        out.clear();
        effects.append_snapshot(11, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        let Fields::BuffApplication(pulse) = out[0].fields().unwrap() else {
            panic!("missing active pulse")
        };
        assert_eq!(
            (pulse.prefix.instance, pulse.prefix.duration()),
            (8642, 0.25)
        );
        assert_eq!(pulse.extras.unwrap().words, [1_f32.to_bits(), 0, 0, 0]);
        for (tick, instance, cancel) in [(12, 8742, Some(8642)), (30, 8781, None)] {
            out.clear();
            let effect = RiverEffect {
                buff: RiverBuff::CombatLockout,
                instance,
                until: tick + 100,
            };
            append_river(&mut out, 23, effect, cancel, tick, false);
            effects.observe(tick, &out);
        }
        effects.observe(30, &[Message::actor_death(1522, 1515)]);
        out.clear();
        effects.append_snapshot(110, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        let Fields::BuffApplication(lock) = out[0].fields().unwrap() else {
            panic!("missing active lock")
        };
        assert_eq!((lock.prefix.instance, lock.prefix.duration()), (8742, 1.));
        out.clear();
        effects.append_snapshot(130, &visible, &mut out, true);
        assert!(out.is_empty());
    }

    #[test]
    fn c65272bb_river_checker_persists_and_outer_power_merges_on_the_first_id() {
        // Live #3457, #17183, #39049. The latter two are compact +10 increments.
        let compact = |body: [u8; 16]| Message::known(Opcode::ApplyBuffCompact, body);
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[compact([
                0, 0, 5, 220, 255, 255, 255, 255, 188, 0, 0, 0, 25, 141, 0, 186,
            ])],
        );
        effects.observe(
            60 * TICK_HZ,
            &[compact([
                0, 0, 7, 216, 255, 255, 255, 255, 188, 0, 0, 0, 42, 82, 0, 203,
            ])],
        );
        effects.observe(75 * TICK_HZ, &[Message::actor_death(1500, 1505)]);
        let second = compact([
            0, 0, 7, 216, 255, 255, 255, 255, 188, 0, 0, 0, 63, 95, 0, 203,
        ]);
        effects.observe(120 * TICK_HZ, &[second.clone(), second]);
        let mut out = Vec::new();
        let visible = BTreeSet::from([1500, 2008]);
        effects.append_snapshot(125 * TICK_HZ, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|m| m.is(Opcode::ApplyBuffExtended)));
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance==6541 && b.prefix.definition==186)
        );
        // #41458 keeps the original handle and two stacks, not two applications.
        assert_eq!(
            out[1].body,
            [
                0, 0, 7, 216, 255, 255, 255, 255, 188, 0, 0, 0, 42, 82, 0, 203, 0, 2, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        effects.observe(125 * TICK_HZ, &out);
        let mut rejoined = Vec::new();
        effects.append_snapshot(126 * TICK_HZ, &visible, &mut rejoined, true);
        assert_eq!(out, rejoined);
    }

    #[test]
    fn live_buff_colliding_with_river_aura_checker_instance_does_not_overwrite_checker() {
        const ACTOR: u32 = 1507;
        const CHECKER_ID: u32 = 6534;
        let mut effects = Effects::default();
        let checker = BuffApplication {
            prefix: BuffPrefix {
                target: ACTOR,
                source: u32::MAX,
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance: CHECKER_ID,
                definition: BuffDefinition::RiverAuraChecker.as_raw(),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        effects.observe_for(0, &[checker], true);

        let attackable = BuffApplication {
            prefix: BuffPrefix {
                target: ACTOR,
                source: 2012,
                duration_bits: 0x4200,
                instance: CHECKER_ID,
                definition: BuffDefinition::TurretAttackableTarget.as_raw(),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        effects.observe_for(8648, &[attackable], true);

        let mut out = Vec::new();
        let visible = BTreeSet::from([ACTOR, 2012]);
        effects.append_snapshot(8648 + 4 * TICK_HZ, &visible, &mut out, true);
        assert!(
            out.iter().any(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.target == ACTOR
                            && b.prefix.instance == CHECKER_ID
                            && b.prefix.definition == BuffDefinition::RiverAuraChecker.as_raw()
                )
            }),
            "RiverAuraChecker (186) at 6534 must survive a colliding live buff: {out:?}"
        );
    }

    #[test]
    fn c65272bb_tower_ramps_checkpoint_the_first_instance_and_stack_count() {
        // Capture times fall between ticks. Feed each grant on its nearest one.
        let tick = |time: f64| (time * TICK_HZ as f64).round() as u64;
        // Turret, live 043E grants, checkpoint, recorded duration, stacks.
        type Burst = (u32, &'static [(f64, u32)], f64, u16, u16);
        let bursts: [Burst; 3] = [
            (
                2009,
                &[
                    (51.077, 9671),
                    (52.386, 9828),
                    (53.826, 9970),
                    (55.132, 10077),
                    (56.501, 10194),
                ],
                60.015,
                0x37c2,
                2,
            ),
            (2013, &[(76.135, 11757)], 80.028, 0x2eaf, 1),
            (
                2009,
                &[(96.690, 13539), (97.973, 13652), (99.435, 13793)],
                100.029,
                0x42cc,
                2,
            ),
        ];
        let visible = BTreeSet::from([2009, 2013]);
        for solo_rise in [false, true] {
            let mut effects = Effects::default();
            for (tower, grants, checkpoint, duration, stacks) in bursts {
                for &(time, instance) in grants {
                    let prefix = BuffPrefix::timed_self(
                        tower,
                        instance,
                        BuffDefinition::TurretDamageAmp,
                        4.,
                    );
                    assert_eq!(prefix.duration_bits, 0x4400);
                    let grant = BuffApplication {
                        prefix,
                        extras: None,
                        suffix: &[],
                    };
                    effects.observe(tick(time), &[grant.to_message().unwrap()]);
                }
                let mut out = Batch::new();
                effects.append_snapshot(tick(checkpoint), &visible, &mut out, solo_rise);
                let [message] = &out[..] else {
                    panic!("{out:?}")
                };
                assert!(message.is(Opcode::ApplyBuffExtended));
                assert_eq!(message.body.len(), 34);
                let Ok(Fields::BuffApplication(app)) = message.fields() else {
                    panic!("{message:?}")
                };
                assert_eq!(
                    (app.prefix.target, app.prefix.source, app.prefix.instance),
                    (tower, tower, grants[0].1)
                );
                let extras = BuffExtras {
                    stacks,
                    words: [0; 4],
                };
                assert_eq!(app.extras, Some(extras));
                // Both endpoints round to a tick, so allow one tick in total.
                let mut recorded = app.prefix;
                recorded.duration_bits = duration;
                let error = (app.prefix.duration() - recorded.duration()).abs();
                assert!(error <= 1. / TICK_HZ as f32, "{app:?}");

                // The ramp ends four seconds after the last grant.
                let expired = tick(grants[grants.len() - 1].0 + 4.05);
                effects.observe(expired, &[]);
                out.clear();
                effects.append_snapshot(expired, &visible, &mut out, solo_rise);
                assert!(out.is_empty(), "{out:?}");
            }
        }
    }

    #[test]
    fn map_sourced_effects_survive_seeking_to_a_visible_target() {
        let mut prefix = BuffPrefix::timed_self(
            2013,
            6542,
            halcyon_protocol::BuffDefinition::TurretDamageReduction5v5,
            300.,
        );
        prefix.source = u32::MAX;
        let application = BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &[application]);
        let mut out = Vec::new();
        effects.append(10 * TICK_HZ, &BTreeSet::from([2013]), &mut out);
        assert!(
            matches!(out.as_slice(), [message] if matches!(message.fields(), Ok(Fields::BuffApplication(buff)) if buff.prefix.source == u32::MAX && buff.prefix.duration() == 290.))
        );
        out.clear();
        effects.append(10 * TICK_HZ, &BTreeSet::new(), &mut out);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn keyframe_keeps_own_hero_visibility_and_native_minion_and_camp_profiles() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![Uuid::new_v4()],
                teams: vec![0],
                mode: "solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_sovereigns_rise_5v5(None).unwrap();

        room.world.tick = 19 * TICK_HZ - 1;
        room.world.step();
        room.world.tick = halcyon_sim::map_5v5::CAMP_SPAWN_TICK - 1;
        room.world.step();
        let hero = room.world.entities.view(0);
        let viewer = hero.team;
        let home = hero.position();
        let hero_wire = u32::from(messages::wire_id(hero.id));
        let (minion, minion_side) = room
            .world
            .entities
            .iter_views()
            .enumerate()
            .find_map(|(i, actor)| {
                (actor.kind == Kind::Minion && actor.team == viewer && actor.solo_side() == -1)
                    .then_some((i, actor.solo_side()))
            })
            .expect("friendly side-lane minion");
        let camp = room
            .world
            .entities
            .iter()
            .position(|actor| actor.kind == Kind::Neutral)
            .expect("5v5 camp unit");
        room.world.entities.set_position(camp, home);
        let mut visibility = room.world.entities.visibility_state(0);
        visibility.stealthed = true;
        room.world.entities.set_visibility_state(0, visibility);

        let actor_wire = |index| u32::from(messages::wire_id(room.world.entities[index].id));
        let (minion_wire, camp_wire) = (actor_wire(minion), actor_wire(camp));
        let declarations = [
            EntitySpawnBody::new(0, 0, minion_wire, 52, viewer + 1).encode(),
            EntitySpawnBody::new(0, 0, camp_wire, 53, 0).encode(),
        ];
        room.scene_views[0].declarations(&declarations);
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let mut rows: Vec<_> = snapshot
            .actors
            .iter()
            .filter(|message| message.is(Opcode::ModifyVisibility))
            .filter_map(|message| ModifyVisibilityBody::read_body(&message.body).ok())
            .filter(|row| row.actor == hero_wire)
            .collect();
        rows.sort_unstable_by_key(|row| row.index == viewer + 1);
        let state = VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_STEALTH;
        assert_eq!(
            rows,
            [
                ModifyVisibilityBody {
                    actor: hero_wire,
                    index: 2 - viewer,
                    state,
                    masks: [MASK_HIDDEN, 0]
                },
                ModifyVisibilityBody {
                    actor: hero_wire,
                    index: viewer + 1,
                    state,
                    masks: [MASK_FULL, 0]
                },
            ]
        );

        let spawn = |wire| {
            snapshot
                .actors
                .iter()
                .filter(|message| message.is(Opcode::EntitySpawn))
                .filter_map(|message| EntitySpawnBody::read_body(&message.body).ok())
                .find(|body| body.actor == wire)
                .expect("dynamic declaration in keyframe")
        };
        let lane = spawn(minion_wire);
        assert_eq!(lane.lane_index, (3 * viewer as i8 + 1 + minion_side) as u8);
        assert_eq!(lane.skin, EntitySpawnBody::MINION_SKIN);
        assert_eq!(lane.slot, 52);
        let camp = spawn(camp_wire);
        assert_eq!(camp.lane_index, EntitySpawnBody::NO_LANE_INDEX);
        assert_eq!(camp.skin, EntitySpawnBody::JUNGLE_MINION_SKIN);
        assert_eq!(camp.slot, 53);
    }

    #[test]
    fn shopping_delay_keyframe_decrements_remaining_seconds_and_drops_after_expiry() {
        let mut effects = Effects::default();
        let initial = BuffApplication::shopping_delay(1500, 2250, 15.0)
            .to_message()
            .expect("shopping delay message");
        effects.observe(0, &[initial]);

        let visible: BTreeSet<u32> = [1500].into_iter().collect();
        let mut at_10s = Vec::new();
        effects.append(10 * halcyon_sim::TICK_HZ, &visible, &mut at_10s);
        assert_eq!(at_10s.len(), 1);
        let Fields::BuffApplication(buff) = at_10s[0].fields().unwrap() else {
            panic!("expected extended BuffApplication");
        };
        assert_eq!(
            buff.prefix.definition,
            halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
        );
        assert_eq!(
            buff.prefix.duration_bits,
            BuffApplication::INFINITE_DURATION_BITS
        );
        let remaining = f32::from_bits(buff.extras.expect("shopping delay extras").words[0]);
        assert!(
            (remaining - 5.0).abs() < 1e-3,
            "t=10.0s keyframe must store 5.0s remaining, got {remaining}"
        );

        let mut at_15s = Vec::new();
        effects.append(15 * halcyon_sim::TICK_HZ, &visible, &mut at_15s);
        assert_eq!(
            at_15s.len(),
            1,
            "the unlock tick's keyframe precedes its 0445 cancel"
        );
        let Fields::BuffApplication(buff) = at_15s[0].fields().unwrap() else {
            panic!("expected extended BuffApplication");
        };
        assert_eq!(
            f32::from_bits(buff.extras.expect("shopping delay extras").words[0]),
            15.0
        );
        assert!(crate::transport::recording::is_recordable_message(
            at_15s[0].clone()
        ));

        let mut after_expiry = Vec::new();
        effects.append(15 * halcyon_sim::TICK_HZ + 1, &visible, &mut after_expiry);
        assert!(
            after_expiry.is_empty(),
            "ShoppingDelay must be omitted strictly past its expiry"
        );
    }

    #[tokio::test]
    async fn solo_rise_unlock_keeps_shopping_delay_only_in_the_pre_tick_checkpoint() {
        use crate::transport::recording::{Opening, rejoin::control_scene};
        use tokio::sync::{mpsc, watch};

        let (_rooms, _, shared, _rx, initial) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let unlock = room.world.match_prep_ticks().unwrap();
        assert_eq!(unlock, 200);
        let delays = |batch: &[Message]| {
            batch.iter().filter(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()))
                .count()
        };
        let effects = room.replay_effects.clone();
        effects.lock().observe(0, &initial);
        room.world.tick = unlock - 1;
        let checkpoint = Snapshot::capture(&room, 0, unlock);
        let player = room.players[0];
        let generation = room.seats[0].gameplay_peer().unwrap().generation;
        room.detach(0, 0, generation);
        room.tick();
        assert_eq!(room.world.tick, unlock);

        // The disconnected recorder did not observe the unlock cancellations.
        let (tx, _rx) = mpsc::channel(64);
        room.attach(player, tx, watch::channel(false).0).unwrap();
        let response = control_scene(&mut room);
        let opening = Opening::capture(&room, 0, &response);
        assert_eq!(opening.snapshot.tick, checkpoint.tick);
        assert_eq!(delays(&response), 0);
        let effects = effects.lock();
        assert_eq!(delays(&checkpoint.render(&effects)), 10);
        assert_eq!(delays(&opening.snapshot.render(&effects)), 0);
    }

    /// c65272bb.1 declares definition 255 for all ten heroes at 10.042 s. The
    /// 0445 rows later in the same chunk address those ten instances.
    #[test]
    fn solo_rise_unlock_keyframe_declares_every_shopping_delay_before_its_cancel() {
        const PREP_SECONDS: f32 = 10.0;
        const PREP_TICKS: u64 = 10 * halcyon_sim::TICK_HZ;
        const FIRST_ACTOR: u32 = 1500;
        const FIRST_INSTANCE: u32 = 2250;
        const HEROES: u32 = 10;

        let mut effects = Effects::default();
        let grants: Vec<_> = (0..HEROES)
            .map(|hero| {
                BuffApplication::shopping_delay(
                    FIRST_ACTOR + hero,
                    FIRST_INSTANCE + hero,
                    PREP_SECONDS,
                )
                .to_message()
                .expect("shopping delay message")
            })
            .collect();
        effects.observe(0, &grants);

        let visible: BTreeSet<u32> = (FIRST_ACTOR..FIRST_ACTOR + HEROES).collect();
        let masked = BTreeSet::new();
        let mut keyframe = Vec::new();
        effects.append_observed(
            PREP_TICKS,
            TickPhase::Before,
            &visible,
            &masked,
            &mut keyframe,
            true,
        );
        let mut declared = BTreeSet::new();
        for message in &keyframe {
            assert!(crate::transport::recording::is_recordable_message(
                message.clone()
            ));
            let Fields::BuffApplication(buff) = message.fields().unwrap() else {
                panic!("expected extended BuffApplication");
            };
            assert_eq!(
                buff.prefix.definition,
                halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
            );
            assert_eq!(
                buff.prefix.duration_bits,
                BuffApplication::INFINITE_DURATION_BITS
            );
            let extras = buff.extras.expect("shopping delay extras");
            assert_eq!(
                (extras.stacks, extras.words[0]),
                (1, PREP_SECONDS.to_bits())
            );
            declared.insert((buff.prefix.target, buff.prefix.instance));
        }
        assert_eq!(keyframe.len(), HEROES as usize);

        let cancels: Vec<_> = (0..HEROES)
            .map(|hero| halcyon_protocol::BuffMutation {
                target: FIRST_ACTOR + hero,
                instance: FIRST_INSTANCE + hero,
                change: halcyon_protocol::BuffChange::Cancel,
                padding: &[],
            })
            .collect();
        assert_eq!(
            cancels
                .iter()
                .map(|cancel| (cancel.target, cancel.instance))
                .collect::<BTreeSet<_>>(),
            declared
        );
        let cancels: Vec<_> = cancels
            .iter()
            .map(|cancel| cancel.to_message().expect("cancel shopping delay"))
            .collect();
        effects.observe(PREP_TICKS, &cancels);
        for tick in [PREP_TICKS, PREP_TICKS + 1, 2 * PREP_TICKS] {
            let mut later = Vec::new();
            effects.append_observed(tick, TickPhase::Before, &visible, &masked, &mut later, true);
            assert!(later.is_empty(), "cancelled delay redeclared at {tick}");
        }
    }

    #[test]
    fn partial_shopping_delay_survives_to_the_exact_unlock_tick() {
        let unlock = 10 * halcyon_sim::TICK_HZ;
        let visible: BTreeSet<u32> = [1500].into_iter().collect();
        // A recording can first see the declaration midway through preparation.
        for start in 1..unlock {
            let mut effects = Effects::default();
            let remaining = (unlock - start) as f32 / halcyon_sim::TICK_HZ as f32;
            let grant = BuffApplication::shopping_delay(1500, 2250, remaining)
                .to_message()
                .expect("shopping delay message");
            effects.observe(start, &[grant]);
            for (tick, expected) in [(unlock, 1), (unlock + 1, 0)] {
                let mut out = Vec::new();
                effects.append(tick, &visible, &mut out);
                assert_eq!(out.len(), expected, "declared at {start}, read at {tick}");
                assert!(
                    out.into_iter()
                        .all(crate::transport::recording::is_recordable_message)
                );
            }
        }
    }

    #[tokio::test]
    async fn solo_rise_opening_talents_and_keyframe_selector_and_forward_match_c65272bb() {
        let (_rooms, _id, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                Some(&[
                    "Amael", "Skye", "Inara", "Alpha", "Ardan", "Tony", "Tony", "Idris", "Varya",
                    "Baron",
                ]),
                None,
                None,
            );

        // Opening 0x03F3 declarations: human seat 0 (Amael) gets guest [10, 10, 5] unlocked
        // catalogue while bots get [1, 1, 1], with no talent equipped.
        let opening_heroes: Vec<HeroSpawnBody> = opening
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .collect();
        assert_eq!(opening_heroes.len(), 10);
        let human = opening_heroes
            .iter()
            .find(|h| h.actor == 1500)
            .expect("human opening hero");
        assert_eq!(human.selector, HeroSpawnBody::HUMAN_SELECTOR);
        assert_eq!(human.talent_count, 3);
        assert_eq!(human.talent_levels[..3], [10, 10, 5]);
        assert_eq!(human.talent_unlocked[..3], [1, 1, 1]);
        assert_eq!(human.equipped_talent_hash, 0);
        for bot in opening_heroes.iter().filter(|h| h.actor != 1500) {
            assert_eq!(bot.talent_count, 3);
            assert_eq!(bot.talent_levels[..3], [1, 1, 1]);
            assert_eq!(bot.talent_unlocked[..3], [1, 1, 1]);
            assert_eq!(bot.equipped_talent_hash, 0);
        }

        // Simulate offline AI takeover on human seat 0 and move two allied heroes into
        // distinct quadrants so keyframe HeroSpawn preserves HUMAN_SELECTOR and real forward.
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        let id0 = room.world.entities[0].id;
        let p0 = room.world.entities.position(0);
        room.world
            .command(
                id0,
                halcyon_sim::Command::MoveTo(halcyon_sim::Position {
                    x: p0.x + 5.0,
                    y: p0.y + 5.0,
                }),
            )
            .unwrap();
        let id2 = room.world.entities[2].id;
        let p2 = room.world.entities.position(2);
        room.world
            .command(
                id2,
                halcyon_sim::Command::MoveTo(halcyon_sim::Position {
                    x: p2.x - 5.0,
                    y: p2.y - 5.0,
                }),
            )
            .unwrap();
        for _ in 0..10 {
            room.tick();
        }
        let snapshot =
            Snapshot::capture(&room, 0, room.world.tick).render_timeline(&[(0, opening)]);
        let heroes = checkpoint_heroes(&snapshot);
        let kf_human = heroes.iter().find(|h| h.actor == 1500).expect("kf human");
        assert_eq!(kf_human.selector, HeroSpawnBody::HUMAN_SELECTOR);
        assert_eq!(kf_human.talent_count, 0);
        assert!(kf_human.forward[0] > 0.0 && kf_human.forward[2] > 0.0);
        assert_eq!(kf_human.forward[1].to_bits(), (-0.0_f32).to_bits());

        let kf_ally = heroes.iter().find(|h| h.actor == 1502).expect("kf ally");
        assert_eq!(kf_ally.selector, 0);
        assert!(kf_ally.forward[0] < 0.0 && kf_ally.forward[2] < 0.0);
        assert_eq!(kf_ally.forward[1].to_bits(), 0.0_f32.to_bits());
    }
}
