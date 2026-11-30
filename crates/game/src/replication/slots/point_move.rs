use halcyon_protocol::{Message, MoveAndFaceBody, ServerMoveBody, StopActorBody};
use halcyon_sim::{ActorView, Entity, Kind, Position, TICK_HZ, World};
use std::collections::{HashMap, HashSet};

use super::tower_aggro::View;
use crate::modes::aral;
use crate::replication::messages;
use crate::transport;
use crate::{Pick, Room};

fn distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

const PATH_UPDATE_DISTANCE: f32 = 0.5;
const PATH_UPDATE_TICKS: u64 = TICK_HZ / 5;

fn lane_minion(actor: ActorView<'_>) -> bool {
    actor.kind == Kind::Minion
        && halcyon_data::EntityTemplate::from_raw(actor.type_id)
            .is_some_and(|t| t.is_aral_lane_minion() || t.is_solo_lane_minion())
}

/// Blitz emits concurrent lane paths in descending actor order. Other actors
/// retain their positions in the movement batch.
pub(super) fn movement_actors(world: &World) -> impl Iterator<Item = (usize, ActorView<'_>)> {
    let blitz = world.uses_standard_blitz_basic_attack_phases();
    let actors = || world.entities.iter_views().enumerate();
    let mut lane = actors().rev().filter(|(_, actor)| lane_minion(*actor));
    actors().map(move |entry| {
        if blitz && lane_minion(entry.1) {
            lane.next().expect("same lane actors in both traversals")
        } else {
            entry
        }
    })
}

#[derive(Clone, Copy)]
struct Path {
    point: Position,
    target: Option<u32>,
    tick: u64,
}

#[derive(Default)]
pub(crate) struct Tracker {
    requested: Option<Path>,
    active: HashMap<u32, Path>,
    /// First `step == None` tick for a remote hero, enforcing a 2-tick stop debounce
    /// to eliminate 7–10Hz `0x03F9 <-> 0x03FB` animation-reset twitching.
    pending_stop: HashMap<u32, u64>,
    /// Last authoritative `(position, tick)` observed for each visible actor to detect
    /// terrain-blocked heroes (`< 0.05u` forward progress toward `point`).
    last_pos: HashMap<u32, (Position, u64)>,
}

impl Tracker {
    pub fn record_move_request(
        &mut self,
        actor: u32,
        point: Position,
        tick: u64,
        joystick: bool,
    ) -> bool {
        if joystick
            && self.requested.is_some_and(|last| {
                distance(last.point, point) < PATH_UPDATE_DISTANCE
                    && tick.saturating_sub(last.tick) < PATH_UPDATE_TICKS
            })
        {
            return false;
        }
        let path = Path {
            point,
            target: None,
            tick,
        };
        self.requested = joystick.then_some(path);
        self.active.insert(actor, path);
        self.pending_stop.remove(&actor);
        true
    }

    pub fn remove(&mut self, actor: u32) {
        self.active.remove(&actor);
        self.pending_stop.remove(&actor);
    }
}

/// Consume only the pursuit this connection was already rendering.
pub(crate) fn append_pursuit_stop(
    world: &World,
    view: &mut View,
    source: u32,
    target: u32,
    out: &mut Vec<Message>,
) {
    if view
        .movement
        .active
        .get(&source)
        .is_none_or(|path| path.target != Some(target))
    {
        return;
    }
    let Some(index) = world.entities.gameplay_index(source) else {
        return;
    };
    view.movement.remove(source);
    let position = world.entities.position(index);
    if !view
        .mirror
        .try_emit_tracked_stop(source, position, world.tick)
    {
        return;
    }
    out.push(stop(source, position));
    out.push(face(source, target, position));
    if !view.mirror.recent_hero_corr(source, world.tick) {
        out.push(Message::position(
            messages::wire_id(source),
            position.x,
            position.y,
        ));
        view.mirror.observe_sent(out.last().unwrap(), world.tick);
    }
}

#[cfg(test)]
pub(crate) fn append_movement(
    world: &World,
    predicting_actor: Option<u32>,
    view: &mut View,
    visible: &HashSet<u32>,
    native_lane_routes: bool,
    out: &mut Vec<Message>,
) {
    append_movement_with_presync(
        world,
        predicting_actor,
        view,
        visible,
        visible,
        native_lane_routes,
        out,
    );
}

pub(crate) fn append_movement_with_presync(
    world: &World,
    predicting_actor: Option<u32>,
    view: &mut View,
    tracked: &HashSet<u32>,
    visible_targets: &HashSet<u32>,
    native_lane_routes: bool,
    out: &mut Vec<Message>,
) {
    let tick = world.tick;
    view.movement
        .active
        .retain(|actor, _| tracked.contains(actor));
    view.movement
        .pending_stop
        .retain(|actor, _| tracked.contains(actor));
    view.movement
        .last_pos
        .retain(|actor, _| tracked.contains(actor));
    for (index, actor) in movement_actors(world) {
        let id = actor.id;
        if !tracked.contains(&id) || actor.hp() <= 0. {
            continue;
        }
        let Some(slot) = view.slot(id) else {
            continue;
        };
        let wire = messages::wire_id(id);
        if wire == u16::MAX {
            continue;
        }
        let pos = actor.position();
        let prev_pos = view.movement.last_pos.insert(id, (pos, tick));
        let predicts_movement = predicting_actor == Some(id);
        let raw_step = world.entities.movement_step(index, tick);
        let step = if actor.kind == Kind::Hero {
            // Never discard a visible hero's route merely because its target or waypoint is in fog.
            // Emit the current legal Detour corner (`point`) instead of a cross-wall `route_goal()`
            // so heroes bend cleanly around walls without straight-line dead-reckoning drift.
            raw_step.map(|(point, target)| {
                let visible_target =
                    target.filter(|tid| visible_targets.contains(tid) && view.knows(*tid));
                (point, visible_target)
            })
        } else {
            raw_step.filter(|(_, target)| {
                target.is_none_or(|tid| visible_targets.contains(&tid) && view.knows(tid))
            })
        };
        // Stuck-actor guard: if a remote hero's authoritative position made `< 0.05u` forward
        // progress toward a distant waypoint (`> 0.35u`), it is blocked by terrain/collision;
        // do not keep emitting `0x03F8`/`0x03F9` into the wall (which launches the client `2.6u`
        // past the obstacle before `0x042E` snaps it back). Emit `0x03FB` once instead.
        let stuck_hero = actor.kind == Kind::Hero
            && !predicts_movement
            && step.is_some_and(|(point, _)| {
                let remaining = distance(pos, point);
                if remaining <= 0.35 {
                    return false;
                }
                let progress = actor
                    .walk_origin(tick)
                    .or_else(|| prev_pos.and_then(|(p, pt)| (tick == pt + 1).then_some(p)))
                    .map(|prev| distance(prev, point) - remaining);
                progress.is_some_and(|delta| delta < 0.05)
            });
        let effective_step = if stuck_hero { None } else { step };
        let lane_minion = lane_minion(actor);
        let unowned_minion = actor.kind == Kind::Minion && actor.owner.is_none();
        let holds_contact = |target: u32| {
            use halcyon_data::EntityTemplate;
            world.uses_standard_blitz_basic_attack_phases()
                && match EntityTemplate::from_raw(actor.type_id) {
                    Some(EntityTemplate::TankMinion) => true,
                    Some(EntityTemplate::LeadMinion) => world
                        .entities
                        .gameplay_index(target)
                        .is_some_and(|index| world.entities[index].kind == Kind::Hero),
                    _ => false,
                }
        };
        let corr_emitted_this_tick = view
            .mirror
            .get(id)
            .is_some_and(|m| m.enter_aoi_tick == Some(tick) || m.last_corr_tick == Some(tick));
        if let Some((point, target)) = effective_step {
            view.movement.pending_stop.remove(&id);
            if !predicts_movement && view.mirror.in_forced_move(id, tick) {
                continue;
            }
            let native_route = native_lane_routes && lane_minion;
            let reached_contact = pos == point && target.is_some_and(holds_contact);
            let mut published_origin = false;
            let last = view.movement.active.get(&id);
            let should_emit = if actor.kind == Kind::Hero {
                last.is_none_or(|path| {
                    // Genuine >= 90-degree direction reversals emit immediately (never delayed
                    // by `PATH_UPDATE_TICKS = 4`) so real turns incur 0.0u dead-reckoning drift.
                    let old_dx = path.point.x - pos.x;
                    let old_dy = path.point.y - pos.y;
                    let new_dx = point.x - pos.x;
                    let new_dy = point.y - pos.y;
                    let old_len = old_dx.hypot(old_dy);
                    let new_len = new_dx.hypot(new_dy);
                    let reversed_direction = old_len > 0.25
                        && new_len > 0.25
                        && (old_dx * new_dx + old_dy * new_dy) / (old_len * new_len) <= 0.0;
                    if !predicts_movement
                        && !reversed_direction
                        && tick.saturating_sub(path.tick) < PATH_UPDATE_TICKS
                    {
                        false
                    } else {
                        path.target != target || distance(path.point, point) >= PATH_UPDATE_DISTANCE
                    }
                })
            } else {
                last.is_none_or(|path| {
                    path.target != target
                        || path.tick != tick
                            && target.is_some_and(|tid| actor.renews_lane_path(tick, tid))
                        || path.point != point
                            && (distance(path.point, point) >= PATH_UPDATE_DISTANCE
                                || tick.saturating_sub(path.tick) >= PATH_UPDATE_TICKS)
                })
            };
            if should_emit {
                let speed = world.actor_move_speed_snapshot(index).effective;
                view.movement.active.insert(
                    id,
                    Path {
                        point,
                        target,
                        tick,
                    },
                );
                if !native_route {
                    view.mirror
                        .record_move_issued(id, point, target, speed, tick);
                }
                if !(native_route || predicts_movement && target.is_none()) {
                    if let Some(origin) = lane_minion
                        .then(|| blitz_lane_origin(world, actor, target))
                        .flatten()
                    {
                        // Never emit a pre-step `origin` 0x042E behind the post-step authoritative
                        // position when Enter-AoI / pre-sync or contact-arrival already owns 0x042E.
                        if corr_emitted_this_tick || reached_contact {
                            out.push(destination(slot, point));
                        } else {
                            append_blitz_path(out, slot, point, wire, origin);
                            view.mirror.observe_sent(out.last().unwrap(), tick);
                            published_origin = true;
                        }
                    } else if target.is_some() && !unowned_minion {
                        out.push(pursue(slot, point));
                    } else {
                        out.push(destination(slot, point));
                    }
                }
            }
            if reached_contact {
                if !corr_emitted_this_tick {
                    let pos = actor.position();
                    out.push(Message::position(wire, pos.x, pos.y));
                    view.mirror.observe_sent(out.last().unwrap(), tick);
                }
            } else if !native_route && !published_origin && !predicts_movement {
                // Protective correction only when dead-reckoned error is 0.6u..=5.0u;
                // abnormal >5.0u desyncs snap via 0x0409(flag=0) + 0x042E.
                // Skipped when `native_route` is active (`tower_aggro::append_lane_path` owns
                // lane minion path/origin frames) to prevent duplicate/backwards same-tick 0x042E.
                view.mirror
                    .update_active_move_speed(id, world.actor_move_speed_snapshot(index).effective);
                let corrected =
                    view.mirror
                        .protective_position_sync(id, actor.position(), tick, out);
                // When a mid-walk hero correction fires on a tick that did not emit a new route,
                // re-affirm the currently active route (without bypassing the flip debounce) so
                // the client continues walking cleanly from the corrected anchor.
                if corrected
                    && !should_emit
                    && actor.kind == Kind::Hero
                    && let Some(active) = view.movement.active.get(&id)
                {
                    out.push(if active.target.is_some() {
                        pursue(slot, active.point)
                    } else {
                        destination(slot, active.point)
                    });
                }
            }
        } else if view.movement.active.contains_key(&id) {
            // Stop debounce: require 2 consecutive `step == None` ticks before emitting `0x03FB`
            // on remote heroes unless terrain-blocked, attacking, or in a forced-move, eliminating
            // 7–10Hz `0x03F9 <-> 0x03FB` animation-reset twitching.
            let immediate_stop = actor.kind != Kind::Hero
                || predicts_movement
                || stuck_hero
                || actor.attack_target().is_some()
                || view.mirror.in_forced_move(id, tick);
            if !immediate_stop {
                let first_stop_tick = *view.movement.pending_stop.entry(id).or_insert(tick);
                if tick <= first_stop_tick {
                    continue;
                }
            }
            view.movement.pending_stop.remove(&id);
            let Some(path) = view.movement.active.remove(&id) else {
                continue;
            };
            if path.point == pos && path.target.is_some_and(holds_contact) {
                // Arrival was corrected on the moving tick. Repeat the contact
                // waypoint once while the observer can still see the same target.
                if path.target == actor.attack_target()
                    && path.target.is_some_and(|target| {
                        visible_targets.contains(&target) && view.knows(target)
                    })
                {
                    out.push(destination(slot, pos));
                }
                continue;
            }
            // Unowned lane minions (all modes: Blitz, 3v3 Fold, 5v5, ARAL) finish a walk leg
            // without spamming `0x0409` teleports or `0x03FB` stops (official Minion `0x0409 == 0`,
            // `0x03FB == 0.63/m`); their `0x0415 PlayTargetAbility` carries target orientation.
            let suppress_minion_stop =
                unowned_minion || (lane_minion && world.uses_standard_blitz_basic_attack_phases());
            if !suppress_minion_stop {
                let snap_before_stop = !predicts_movement
                    && view.mirror.get_mut(id).is_some_and(|m| {
                        m.advance_prediction(tick);
                        distance(m.predicted_pos, pos)
                            > crate::replication::mirror::PROTECTIVE_CORRECTION_MAX_DIST
                    });
                if !view.mirror.try_emit_tracked_stop(id, pos, tick) {
                    continue;
                }
                if snap_before_stop && !corr_emitted_this_tick {
                    out.push(Message::actor_relocation(
                        u32::from(wire),
                        [pos.x, 0.0, pos.y],
                        0,
                    ));
                }
                out.push(stop(id, pos));
                if let Some(target) = actor.attack_target()
                    && visible_targets.contains(&target)
                    && view.knows(target)
                {
                    out.push(face(id, target, pos));
                } else if actor.kind == Kind::Neutral
                    && let Some(face_msg) = face_dir(id, -pos.x, -pos.y)
                {
                    // Official CE emits `0x0401 ActionFaceDir` when jungle/sentry units settle
                    // back at their camp anchor, orienting outward toward the map interior (`#312`).
                    out.push(face_msg);
                }
            } else if let Some(mirrored) = view.mirror.get_mut(id) {
                mirrored.active_move = None;
                mirrored.last_known_pos = pos;
                mirrored.predicted_pos = pos;
                mirrored.predicted_tick = tick;
            }
            if !corr_emitted_this_tick
                && !view.mirror.recent_non_hero_corr(id, tick)
                && !view.mirror.recent_hero_corr(id, tick)
            {
                out.push(Message::position(wire, pos.x, pos.y));
                view.mirror.observe_sent(out.last().unwrap(), tick);
            }
        }
    }
}

pub(super) fn blitz_lane_origin(
    world: &World,
    actor: halcyon_sim::ActorView<'_>,
    target: Option<u32>,
) -> Option<Position> {
    if world.uses_standard_blitz_basic_attack_phases()
        && target.is_none_or(|id| {
            world
                .entities
                .gameplay_index(id)
                .is_some_and(|i| matches!(world.entities[i].kind, Kind::Hero | Kind::Minion))
        })
    {
        actor.walk_origin(world.tick)
    } else {
        None
    }
}

/// Standard Blitz publishes the waypoint followed by the position where the new leg starts.
pub(super) fn append_blitz_path(
    out: &mut Vec<Message>,
    slot: u8,
    point: Position,
    wire: u16,
    origin: Position,
) {
    out.push(destination(slot, point));
    out.push(Message::position(wire, origin.x, origin.y));
}

pub(crate) fn publish_aral(room: &mut Room, origin: usize, path: &Message) {
    let actor = room.world.entities[origin].id;
    let visible: [bool; 2] =
        std::array::from_fn(|team| room.world.visible_index(team as u8, origin));
    let body = halcyon_protocol::MoveToBody::read_body(&path.body).expect("authored movement path");
    let mut shared = None;
    for (i, seat) in room.seats.iter().enumerate() {
        if i != origin
            && visible[usize::from(room.world.entities[i].team)]
            && seat.world_actor_written
            && seat.preamble.confirmed()
            && seat.peers[1].is_none()
            && room.scene_views[i].registered(actor, body.selector)
            && let Some(peer) = &seat.peers[0]
        {
            let batch = shared.get_or_insert_with(|| transport::TeamBatch::new(vec![path.clone()]));
            peer.send(transport::Delivery::Team(batch.clone()));
            let dest = Position {
                x: body.x,
                y: body.y,
            };
            let speed = room.world.actor_move_speed_snapshot(origin).effective;
            room.scene_views[i].movement.active.insert(
                actor,
                Path {
                    point: dest,
                    target: None,
                    tick: room.world.tick,
                },
            );
            room.scene_views[i].mirror.record_move_issued(
                actor,
                dest,
                None,
                speed,
                room.world.tick,
            );
        }
    }
    room.publish_observers(std::slice::from_ref(path));
}

const SERVER_MOVE_PRESERVE_TARGET: u8 = 1;
const STOP_AT_POSITION: u8 = 0;

pub(crate) fn pursue(slot: u8, point: Position) -> Message {
    ServerMoveBody {
        selector: slot,
        values: [point.x, 0., point.y],
        flag: SERVER_MOVE_PRESERVE_TARGET,
    }
    .encode()
}

pub(crate) fn stop(actor: u32, point: Position) -> Message {
    StopActorBody {
        actor: u32::from(messages::wire_id(actor)),
        values: [point.x, 0., point.y],
        flag: STOP_AT_POSITION,
    }
    .encode_padded()
}

pub(crate) fn face(actor: u32, target: u32, point: Position) -> Message {
    MoveAndFaceBody {
        actor: u32::from(messages::wire_id(actor)),
        reference: u32::from(messages::wire_id(target)),
        values: [point.x, 0., point.y],
    }
    .encode_padded()
}

/// Encodes a 16-byte `0x0401 FaceDir` (`ActionFaceDir`) frame with unit XZ facing direction.
pub(crate) fn face_dir(actor: u32, dx: f32, dz: f32) -> Option<Message> {
    let len = dx.hypot(dz);
    if !len.is_finite() || len <= 1e-3 {
        return None;
    }
    let wire = messages::wire_id(actor);
    if wire == u16::MAX {
        return None;
    }
    let mut body = [0u8; 16];
    body[0..4].copy_from_slice(&u32::from(wire).to_be_bytes());
    body[4..8].copy_from_slice(&(dx / len).to_be_bytes());
    body[8..12].copy_from_slice(&0.0f32.to_be_bytes());
    body[12..16].copy_from_slice(&(dz / len).to_be_bytes());
    Some(Message::known(halcyon_protocol::Opcode::FaceDir, body))
}

/// The native path action addresses the actor by the recipient's scene slot.
pub(crate) fn destination(slot: u8, point: Position) -> Message {
    halcyon_protocol::MoveToBody {
        selector: slot,
        x: point.x,
        y: point.y,
    }
    .encode()
}

pub(crate) fn aral_slot(actor: &Entity) -> Option<u8> {
    (actor.kind == Kind::Hero && (1..=aral::SEATS as u32).contains(&actor.id))
        .then(|| 15 + actor.id as u8)
}

/// ARAL heroes use actor-order registration, independent of team assignment.
pub(crate) fn full_spawn(
    world: &World,
    actor: ActorView<'_>,
    picks: &[Pick],
    data: Option<&halcyon_data::GameData>,
    legacy_aral: bool,
) -> Message {
    let mut body = messages::hero_spawn_body(Some(world), actor, picks, data);
    if legacy_aral && let Some(slot) = aral_slot(&actor) {
        body.slot = slot;
        let (height, heading) = if actor.team == 0 {
            (1.297_397_4_f32, 1.0_f32)
        } else {
            (1.777_397_4, -1.0)
        };
        body.position[1] = height;
        body.forward[0] = heading;
    }
    body.encode()
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Opcode;

    #[test]
    fn early_stop_only_consumes_the_matching_observers_active_pursuit() {
        let world = World::new(3, 10);
        let mut view = View::default();
        let mut unseen = View::default();
        let position = world.entities.position(0);
        let mut actor = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        actor.slot = 14;
        view.declarations(&[actor.encode()]);
        let mut batch = Vec::new();
        view.movement.active.insert(
            1,
            Path {
                point: position,
                target: Some(2),
                tick: 0,
            },
        );
        append_pursuit_stop(&world, &mut unseen, 1, 2, &mut batch);
        append_pursuit_stop(&world, &mut view, 1, 3, &mut batch);
        assert!(batch.is_empty());
        append_pursuit_stop(&world, &mut view, 1, 2, &mut batch);
        assert_eq!(batch[0].known_opcode(), Some(Opcode::StopActor));
        assert!(crate::transport::recording::is_recordable_message(
            batch[0].clone()
        ));
        let mut malformed = batch[0].clone();
        *malformed.body.last_mut().unwrap() = 1;
        assert!(!crate::transport::recording::is_recordable_message(
            malformed
        ));
        assert_eq!(batch[1].known_opcode(), Some(Opcode::MoveAndFace));
        assert_eq!(batch[2].known_opcode(), Some(Opcode::MoveToCorrection));
        append_pursuit_stop(&world, &mut view, 1, 2, &mut batch);
        append_movement(
            &world,
            Some(1),
            &mut view,
            &HashSet::from([1]),
            false,
            &mut batch,
        );
        assert_eq!(batch.len(), 3);
    }

    #[test]
    fn blitz_hero_pursuit_omits_backward_origin_042e_and_debounces_flips() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Catherine", data).unwrap();
        world.select_hero(1, "Baron", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..25 * TICK_HZ {
            world.step();
        }
        let origin = Position { x: -1., y: 8. };
        world.entities.set_position(0, origin);
        world.entities.set_position(1, Position { x: 2., y: 8. });
        world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
        world.step();
        assert_ne!(world.entities.position(0), origin);
        for viewer in [1, 2] {
            let mut view = View::default();
            for index in 0..2 {
                let mut spawn =
                    messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
                spawn.slot = 14 + index as u8;
                view.declarations(&[spawn.encode()]);
            }
            let mut out = Vec::new();
            append_movement(
                &world,
                Some(viewer),
                &mut view,
                &HashSet::from([1, 2]),
                false,
                &mut out,
            );
            assert!(
                out.iter().any(|m| m.is(Opcode::MoveToServerAuthoritative)),
                "pursuing hero should emit 0x03F9"
            );
            assert!(
                out.iter().all(|m| !m.is(Opcode::MoveToCorrection)),
                "pursuing hero must not emit backward pre-step origin 0x042E"
            );
            if viewer == 2 {
                // Same-hemisphere (< 90 deg) MoveTo 1 tick later must be debounced (< 4 ticks / 0.20s).
                world
                    .command(1, halcyon_sim::Command::MoveTo(Position { x: 6., y: 2. }))
                    .unwrap();
                world.step();
                let mut same_dir_out = Vec::new();
                append_movement(
                    &world,
                    Some(viewer),
                    &mut view,
                    &HashSet::from([1, 2]),
                    false,
                    &mut same_dir_out,
                );
                assert!(
                    same_dir_out.iter().all(|m| !m.is(Opcode::MoveTo)),
                    "same-hemisphere < 90 deg 0x03F9 -> 0x03F8 flip within < 4 ticks must be debounced"
                );
                // Genuine >= 90 deg direction reversal must emit immediately for 0.0u turn drift.
                world
                    .command(1, halcyon_sim::Command::MoveTo(Position { x: -12., y: 0. }))
                    .unwrap();
                world.step();
                let mut rev_out = Vec::new();
                append_movement(
                    &world,
                    Some(viewer),
                    &mut view,
                    &HashSet::from([1, 2]),
                    false,
                    &mut rev_out,
                );
                assert!(
                    rev_out.iter().any(|m| m.is(Opcode::MoveTo)),
                    "genuine >= 90 deg direction reversal must emit 0x03F8 immediately"
                );
            }
        }
    }

    #[test]
    fn walking_owner_gets_a_destination_and_a_stop_without_tick_corrections() {
        let mut world = World::new(3, 10);
        world.entities.set_position(0, Position { x: 0., y: 0. });
        let mut view = View::default();
        let mut actor = messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        actor.slot = 14;
        view.declarations(&[actor.encode()]);
        let target = Position { x: 6., y: 0. };
        assert!(view.movement.record_move_request(1, target, 0, true));
        assert!(!view.movement.record_move_request(1, target, 1, true));
        world
            .command(1, halcyon_sim::Command::MoveTo(target))
            .unwrap();
        let visible = HashSet::from([1]);
        let mut out = Vec::new();
        for _ in 0..5 {
            world.step();
            append_movement(&world, Some(1), &mut view, &visible, false, &mut out);
        }
        assert!(world.entities.position(0).x > 0.);
        assert!(out.is_empty());

        world.command(1, halcyon_sim::Command::Stop).unwrap();
        world.step();
        append_movement(&world, Some(1), &mut view, &visible, false, &mut out);
        assert_eq!(
            out.iter()
                .filter_map(Message::known_opcode)
                .collect::<Vec<_>>(),
            [Opcode::StopActor, Opcode::MoveToCorrection]
        );
        let (stop_body, _) = StopActorBody::read_with_padding(&out[0].body).unwrap();
        assert_eq!(stop_body.flag, 0);
    }

    #[test]
    fn remote_hero_debounces_single_tick_stop_and_guards_stuck_actor() {
        let mut world = World::new(3, 4);
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(1, Position { x: 2., y: 0. });
        let mut view = View::default();
        for index in 0..2 {
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
            spawn.slot = 14 + index as u8;
            view.declarations(&[spawn.encode()]);
        }
        let visible = HashSet::from([1, 2]);
        // Start remote hero 1 walking east.
        world
            .command(1, halcyon_sim::Command::MoveTo(Position { x: 10., y: 0. }))
            .unwrap();
        world.step();
        let mut out = Vec::new();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(out.iter().any(|m| m.is(Opcode::MoveTo)));

        // Single-tick stop must be debounced (no immediate 0x03FB reset).
        world.command(1, halcyon_sim::Command::Stop).unwrap();
        world.step();
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(
            out.iter().all(|m| !m.is(Opcode::StopActor)),
            "1st isolated step=None tick on remote hero must not immediately emit 0x03FB"
        );

        // 2nd consecutive stopped tick emits 0x03FB cleanly.
        world.step();
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(
            out.iter().any(|m| m.is(Opcode::StopActor)),
            "2nd consecutive step=None tick on remote hero must emit 0x03FB"
        );

        // Resume walking, then freeze position in place (simulating terrain block): stuck guard
        // suppresses 0x03F8 and emits 0x03FB immediately.
        world
            .command(1, halcyon_sim::Command::MoveTo(Position { x: 12., y: 0. }))
            .unwrap();
        world.step();
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(out.iter().any(|m| m.is(Opcode::MoveTo)));

        let stuck_pos = world.entities.position(0);
        world.step();
        // Simulate terrain block: movement_step stays active while authoritative position made 0u progress.
        world.entities.set_position(0, stuck_pos);
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(
            out.iter()
                .all(|m| !m.is(Opcode::MoveTo) && !m.is(Opcode::MoveToServerAuthoritative)),
            "terrain-blocked hero must not emit 0x03F8/0x03F9 into obstacle"
        );
        assert!(
            out.iter().any(|m| m.is(Opcode::StopActor)),
            "terrain-blocked hero must stop immediately via 0x03FB"
        );
    }

    #[test]
    fn smooth_long_walk_stop_never_emits_spurious_0409_teleport() {
        for predicting_viewer in [1u32, 2u32] {
            let mut world = World::new(3, 4);
            let start = Position { x: 0.0, y: 0.0 };
            world.entities.set_position(0, start);
            world.entities.set_position(1, Position { x: 2.0, y: 0.0 });
            let mut view = View::default();
            for index in 0..2 {
                let mut spawn =
                    messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
                spawn.slot = 14 + index as u8;
                view.declarations(&[spawn.encode()]);
            }
            let visible = HashSet::from([1, 2]);
            let dest = Position { x: 10.0, y: 0.0 };
            if predicting_viewer == 1 {
                assert!(view.movement.record_move_request(1, dest, 0, false));
            }
            world
                .command(1, halcyon_sim::Command::MoveTo(dest))
                .unwrap();

            let mut all_msgs = Vec::new();
            // Walk smoothly > 7u so `last_known_pos` falls far behind while `predicted_pos` tracks `pos`.
            for _ in 0..45 {
                world.step();
                append_movement(
                    &world,
                    Some(predicting_viewer),
                    &mut view,
                    &visible,
                    false,
                    &mut all_msgs,
                );
            }
            let moved = distance(start, world.entities.position(0));
            assert!(
                moved > 6.0,
                "expected smooth walk > 6u before stopping, got {moved:.2}u"
            );

            // Stop and flush past the 2-tick remote stop debounce.
            world.command(1, halcyon_sim::Command::Stop).unwrap();
            let mut stop_msgs = Vec::new();
            for _ in 0..3 {
                world.step();
                append_movement(
                    &world,
                    Some(predicting_viewer),
                    &mut view,
                    &visible,
                    false,
                    &mut stop_msgs,
                );
            }
            assert!(
                stop_msgs.iter().any(|m| m.is(Opcode::StopActor)),
                "viewer {predicting_viewer}: stopping after smooth walk must emit 0x03FB"
            );
            assert!(
                stop_msgs.iter().all(|m| !m.is(Opcode::TeleportTo)),
                "viewer {predicting_viewer}: smooth walk > 6u stop must never emit spurious 0x0409 TeleportTo"
            );
        }
    }
}
