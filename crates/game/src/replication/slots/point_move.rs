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

/// Keep an active pursuit while both endpoints lie beyond one update
/// interval and the next predicted steps agree within 0.1 world units.
fn same_pursuit_segment(pos: Position, old: Position, new: Position, speed: f32) -> bool {
    const MAX_STEP_DIFFERENCE: f32 = 0.1;
    let travel = speed * PATH_UPDATE_TICKS as f32 / TICK_HZ as f32;
    let step = |goal: Position| {
        let len = distance(pos, goal);
        if travel <= 0.0 || len <= travel {
            return None;
        }
        Some(Position {
            x: (goal.x - pos.x) * travel / len,
            y: (goal.y - pos.y) * travel / len,
        })
    };
    matches!((step(old), step(new)), (Some(a), Some(b)) if distance(a, b) <= MAX_STEP_DIFFERENCE)
}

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
    /// Tick of the most recent ability cast started/executed by each actor so cast-lock
    /// stops emit `0x03FB` on the cast tick instead of 1 tick later mid-cast.
    last_cast_tick: HashMap<u32, u64>,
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

    /// Record an ability cast on `tick` so any resulting stop emits on the cast tick.
    pub fn record_cast(&mut self, actor: u32, tick: u64) {
        self.last_cast_tick.insert(actor, tick);
    }

    /// Whether this viewer had already received a route for the actor.
    pub fn remove(&mut self, actor: u32) -> bool {
        self.pending_stop.remove(&actor);
        self.active.remove(&actor).is_some()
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
    out.push(stop(world, source, position));
    out.push(face(world, source, target, position));
    if !view.mirror.recent_hero_corr(source, world.tick) {
        out.push(Message::position(
            messages::wire_id(source),
            position.x,
            position.y,
        ));
        view.mirror.observe_sent(out.last().unwrap(), world.tick);
    }
}

/// Whether a walking hero's forward progress this tick is too small for its own pace.
fn terrain_blocked(progress: f32, pace: f32) -> bool {
    progress < (pace * 0.5).min(0.05)
}

pub(crate) fn append_movement(
    world: &World,
    predicting_actor: Option<u32>,
    view: &mut View,
    tracked: &HashSet<u32>,
    native_lane_routes: bool,
    out: &mut Vec<Message>,
) {
    append_routes(
        world,
        predicting_actor,
        view,
        tracked,
        |view, id| tracked.contains(&id) && view.knows(id),
        native_lane_routes,
        out,
    );
}

pub(crate) fn append_observer_movement(world: &World, view: &mut View, out: &mut Vec<Message>) {
    // Spectators follow hero walks only, but a pursuit can end at any declared actor.
    let heroes = world
        .entities
        .iter()
        .filter(|actor| actor.kind == Kind::Hero && view.knows(actor.id))
        .map(|actor| actor.id)
        .collect();
    append_routes(world, None, view, &heroes, View::knows, false, out);
}

fn append_routes(
    world: &World,
    predicting_actor: Option<u32>,
    view: &mut View,
    tracked: &HashSet<u32>,
    can_target: impl Fn(&View, u32) -> bool,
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
    view.movement
        .last_cast_tick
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
            // Never discard a hero's route merely because its target or waypoint is in fog.
            // Emit the current legal Detour corner (`point`) instead of a cross-wall `route_goal()`
            // so heroes bend cleanly around walls without straight-line dead-reckoning drift.
            raw_step.map(|(point, target)| {
                let known_target = target.filter(|&id| can_target(view, id));
                (point, known_target)
            })
        } else {
            raw_step.filter(|(_, target)| target.is_none_or(|id| can_target(view, id)))
        };
        // Stuck-actor guard: if a remote hero's authoritative position made `< 0.05u` forward
        // progress toward a distant waypoint (`> 0.35u`), it is blocked by terrain/collision.
        // A heavily slowed hero legitimately steps less, so its own pace lowers that bound;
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
                let pace = world.actor_move_speed_snapshot(index).effective / TICK_HZ as f32;
                progress.is_some_and(|delta| terrain_blocked(delta, pace))
            });
        let effective_step = if stuck_hero { None } else { step };
        let lane_minion = lane_minion(actor);
        let unowned_minion = actor.kind == Kind::Minion && actor.owner.is_none();
        let solo_bot =
            native_lane_routes && world.is_5v5_enabled() && actor.kind == Kind::Hero && actor.bot;
        let solo_lane_minion = native_lane_routes
            && world.is_5v5_enabled()
            && unowned_minion
            && halcyon_data::EntityTemplate::from_raw(actor.type_id)
                .is_some_and(halcyon_data::EntityTemplate::is_solo_lane_minion);
        let route = |point, target: Option<u32>| {
            // In c65272bb 29 of 34 bot cast interruptions follow a planar
            // route. Use that route for a fixed goal, reserving the forced
            // pursuit for a moving target. Keep the target in Path so that
            // reaching attack range still faces and interrupts correctly.
            let chase = target.is_some_and(|id| {
                !solo_bot
                    || world
                        .entities
                        .gameplay_index(id)
                        .is_some_and(|i| world.entities.walked_position(i, tick).is_some())
            });
            if chase && !unowned_minion {
                pursue(world, slot, point)
            } else {
                destination(slot, point)
            }
        };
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
            .is_some_and(|m| m.last_corr_tick == Some(tick));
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
                        return false;
                    }
                    if path.target != target {
                        return true;
                    }
                    if distance(path.point, point) < PATH_UPDATE_DISTANCE {
                        return false;
                    }
                    predicts_movement
                        || !actor.bot
                        || target.is_none()
                        || reversed_direction
                        || !same_pursuit_segment(
                            pos,
                            path.point,
                            point,
                            world.actor_move_speed_snapshot(index).effective,
                        )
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
            let mut emitted_route_index = None;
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
                    } else {
                        emitted_route_index = Some(out.len());
                        out.push(route(point, target));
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
                let pos = actor.position();
                let before_sync = out.len();
                let corrected = view.mirror.protective_position_sync(
                    id,
                    pos,
                    || messages::movement_point(world, pos)[1],
                    tick,
                    out,
                );
                // A protective `0x0409 TeleportTo` snaps the client actor to rest, cancelling
                // any `0x03F8`/`0x03F9` emitted earlier in the same tick. Move the newly emitted
                // route after `0x0409 + 0x042E` so the client snaps first and then walks cleanly.
                if let Some(route_idx) = emitted_route_index
                    && corrected
                    && out[before_sync..]
                        .iter()
                        .any(|m| m.is(crate::Opcode::TeleportTo))
                {
                    let route_msg = out.remove(route_idx);
                    out.push(route_msg);
                }
                // When a mid-walk hero correction fires on a tick that did not emit a new route,
                // re-affirm the currently active route (without bypassing the flip debounce) so
                // the client continues walking cleanly from the corrected anchor.
                if corrected
                    && !should_emit
                    && actor.kind == Kind::Hero
                    && let Some(active) = view.movement.active.get(&id)
                {
                    out.push(route(active.point, active.target));
                }
            }
        } else if view.movement.active.contains_key(&id) {
            // An active 0x0403 forced move already supersedes any prior walk on the
            // client; silently drop the stale walk path instead of emitting 0x03FB
            // StopActor mid-dash (which would prematurely abort the dash).
            if view.mirror.in_forced_move(id, tick) {
                view.movement.remove(id);
                continue;
            }
            // Stop debounce: require 2 consecutive `step == None` ticks before emitting `0x03FB`
            // on remote heroes unless terrain-blocked or attacking, eliminating
            // 7–10Hz `0x03F9 <-> 0x03FB` animation-reset twitching.
            let immediate_stop = actor.kind != Kind::Hero
                || predicts_movement
                || stuck_hero
                || actor.attack_target().is_some()
                || world.entities.has_active_cast(index)
                || view.movement.last_cast_tick.get(&id) == Some(&tick);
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
                    && path.target.is_some_and(|id| can_target(view, id))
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
            let solo_lane_stop_settled =
                solo_lane_minion && (path.point == pos || actor.attack_target().is_some());
            let send_correction = !solo_bot
                && !solo_lane_stop_settled
                && !corr_emitted_this_tick
                && !view.mirror.recent_non_hero_corr(id, tick)
                && !view.mirror.recent_hero_corr(id, tick);
            if !suppress_minion_stop {
                let target = actor.attack_target().filter(|&id| can_target(view, id));
                let prediction_error =
                    view.mirror
                        .get_mut(id)
                        .filter(|_| !predicts_movement)
                        .map(|m| {
                            m.advance_prediction(tick);
                            distance(m.predicted_pos, pos)
                        });
                let snap_before_stop = prediction_error.is_some_and(|error| {
                    error > crate::replication::mirror::PROTECTIVE_CORRECTION_MAX_DIST
                });
                // All 1,978 captured ARAL move-and-face actions are anchored by
                // the same X/Z correction. At a normal pursuit arrival this pair
                // ends the path without resetting the attack animation with 03FB.
                let face_arrival = actor.kind == Kind::Hero
                    && actor.bot
                    && target.is_some()
                    && target == path.target
                    && send_correction
                    && !stuck_hero
                    && !view.mirror.in_forced_move(id, tick)
                    && prediction_error.is_some_and(|error| {
                        error < crate::replication::mirror::PROTECTIVE_CORRECTION_MIN_DIST
                    });
                if !view.mirror.try_emit_tracked_stop(id, pos, tick) {
                    continue;
                }
                if snap_before_stop && !corr_emitted_this_tick {
                    out.push(Message::actor_relocation(
                        u32::from(wire),
                        crate::replication::messages::movement_point(world, pos),
                        0,
                    ));
                }
                if !face_arrival {
                    out.push(stop(world, id, pos));
                }
                if let Some(target) = target {
                    out.push(face(world, id, target, pos));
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
            if send_correction {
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
    let tick = room.world.tick;
    room.project_all_observers(|view| {
        if let Some(view) = view {
            view.mirror.observe_sent(path, tick);
        }
        Some(vec![path.clone()])
    });
}

const SERVER_MOVE_PRESERVE_TARGET: u8 = 1;
const STOP_AT_POSITION: u8 = 0;

pub(crate) fn pursue(world: &World, slot: u8, point: Position) -> Message {
    ServerMoveBody {
        selector: slot,
        values: messages::movement_point(world, point),
        flag: SERVER_MOVE_PRESERVE_TARGET,
    }
    .encode()
}

pub(crate) fn stop(world: &World, actor: u32, point: Position) -> Message {
    StopActorBody {
        actor: u32::from(messages::wire_id(actor)),
        values: messages::movement_point(world, point),
        flag: STOP_AT_POSITION,
    }
    .encode_padded()
}

fn face(world: &World, actor: u32, target: u32, point: Position) -> Message {
    MoveAndFaceBody {
        actor: u32::from(messages::wire_id(actor)),
        reference: u32::from(messages::wire_id(target)),
        values: messages::movement_point(world, point),
    }
    .encode_padded()
}

/// In Solo 5v5 c65272bb all 34 bot stops immediately precede a play by
/// that same actor (33 target, one point). Both triples in chunks 7 and 9
/// have the order Face, Stop, Play. Only pair existing actions in this tick.
pub(crate) fn pair_solo_cast_stops(world: &World, batch: &mut [Message]) {
    use halcyon_protocol::{Opcode, PlayPointAbilityBody, PlayTargetAbilityBody};

    for i in (0..batch.len()).rev() {
        if !batch[i].is(Opcode::StopActor) {
            continue;
        }
        let Ok(stop) = StopActorBody::read_exact_or_padded(&batch[i].body) else {
            continue;
        };
        let Some(actor) = stop
            .actor
            .checked_sub(u32::from(messages::wire_id(0)))
            .and_then(|id| world.entities.gameplay_index(id))
            .map(|index| &world.entities[index])
        else {
            continue;
        };
        if actor.kind != Kind::Hero || !actor.bot {
            continue;
        }
        let Some((offset, target)) = batch[i + 1..].iter().enumerate().find_map(|(offset, msg)| {
            let (caster, target) = match msg.known_opcode()? {
                Opcode::PlayTargetAbility => {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&msg.body).ok()?;
                    (play.actor, Some(play.target))
                }
                Opcode::PlayPointAbility => {
                    let play = PlayPointAbilityBody::read_exact_or_padded(&msg.body).ok()?;
                    (play.actor, None)
                }
                _ => return None,
            };
            (caster == stop.actor).then_some((offset, target))
        }) else {
            continue;
        };
        let play = i + 1 + offset;
        // The pursuit projector emits Stop then Face. Keep any opt-in
        // corrections and other actors' messages in their original order.
        let with_face = batch[i + 1].is(Opcode::MoveAndFace)
            && MoveAndFaceBody::read_exact_or_padded(&batch[i + 1].body).is_ok_and(|face| {
                face.actor == stop.actor
                    && Some(face.reference) == target
                    && face.values == stop.values
            });
        if with_face {
            batch.swap(i, i + 1);
            batch[i..play].rotate_left(2);
        } else {
            batch[i..play].rotate_left(1);
        }
    }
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
    Some(
        halcyon_protocol::FaceDirBody {
            actor: u32::from(wire),
            direction: [dx / len, 0., dz / len],
        }
        .encode(),
    )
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
    full_spawn_body(world, actor, picks, data, legacy_aral).encode()
}

pub(crate) fn aral_pad_height(team: u8) -> f32 {
    if team == 0 { 1.297_397_4 } else { 1.777_397_4 }
}

pub(crate) fn aral_hero_height(world: &World, team: u8, pos: Position) -> f32 {
    // Keep the exact authored elevation on the opening pads.
    if world.in_spawn_stage(team, pos) {
        aral_pad_height(team)
    } else {
        world
            .ground_height(pos)
            .unwrap_or_else(|| aral_pad_height(team))
    }
}

pub(crate) fn full_spawn_body(
    world: &World,
    actor: ActorView<'_>,
    picks: &[Pick],
    data: Option<&halcyon_data::GameData>,
    legacy_aral: bool,
) -> halcyon_protocol::HeroSpawnBody {
    let mut body = messages::hero_spawn_body(Some(world), actor, picks, data);
    if legacy_aral && let Some(slot) = aral_slot(&actor) {
        body.slot = slot;
        body.position[1] = aral_hero_height(world, actor.team, actor.position());
        body.forward[0] = if actor.team == 0 { 1.0 } else { -1.0 };
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::Opcode;

    fn point(x: u32, z: u32) -> Position {
        Position {
            x: f32::from_bits(x),
            y: f32::from_bits(z),
        }
    }

    #[test]
    fn solo_movement_matches_c65272bb_frames() {
        let mut world = World::new(1, 1);
        world.use_sovereigns_rise_5v5(None).unwrap();

        // Chunk 2 @ 20.043715 and chunk 4 @ 49.856770. Only the server
        // pursuit has a height and flag. The ordinary route stays planar.
        let route = destination(15, point(0, 0x4263_e148));
        assert!(route.is(Opcode::MoveTo));
        assert_eq!(route.body, b"\x0f\0\0\0\0\x42\x63\xe1\x48");
        let chase = pursue(&world, 20, point(0xc102_c6f1, 0x3f69_0ac1));
        assert!(chase.is(Opcode::MoveToServerAuthoritative));
        assert_eq!(
            chase.body,
            b"\x14\xc1\x02\xc6\xf1\x3d\x75\xbe\x29\x3f\x69\x0a\xc1\x01"
        );

        // Chunk 7 @ 72.833344, wire actor 1522 and target 8445.
        let pos = point(0x4183_44da, 0x425d_3344);
        let facing = face(&world, 23, 6946, pos);
        assert!(facing.is(Opcode::MoveAndFace));
        assert_eq!(
            facing.body,
            b"\0\0\x05\xf2\0\0\x20\xfd\x41\x83\x44\xda\x3d\x75\xbe\x29\x42\x5d\x33\x44\0\0"
        );
        let halt = stop(&world, 23, pos);
        assert!(halt.is(Opcode::StopActor));
        assert_eq!(
            halt.body,
            b"\0\0\x05\xf2\x41\x83\x44\xda\x3d\x75\xbe\x29\x42\x5d\x33\x44\0\0\0\0\0\0"
        );

        // Chunk 4 @ 44.115200, wire actor 1520.
        let mut out = Vec::new();
        crate::replication::mirror::encode_forced_move(
            &world,
            21,
            halcyon_sim::ForcedMoveKind::Dash,
            Position::default(),
            point(0xc0b3_af95, 0x3e86_10c7),
            16.,
            0.,
            0.,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert!(out[0].is(Opcode::AutoMoveTo));
        assert_eq!(
            out[0].body,
            b"\0\0\x05\xf0\x41\x80\0\0\xc0\xb3\xaf\x95\x3d\x75\xbe\x29\x3e\x86\x10\xc7\0\0"
        );
    }

    #[test]
    fn aral_movement_matches_empirical_ground_instead_of_solo_elevation() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(1, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.install_map_data(data).unwrap();
        // Original ARAL samples in protocol_empirical/opcodes_observed.json.
        let chase = pursue(&world, 21, point(0xc12e_fec1, 0x3fad_1f64));
        assert_eq!(
            chase.body,
            b"\x15\xc1\x2e\xfe\xc1\x3d\x19\x2e\x1f\x3f\xad\x1f\x64\x01"
        );
        let halt = stop(&world, 1, point(0xc113_6ce7, 0x408c_8105));
        assert_eq!(
            halt.body,
            b"\0\0\x05\xdc\xc1\x13\x6c\xe7\x3d\x19\x2e\x1f\x40\x8c\x81\x05\0\0\0\0\0\0"
        );
    }

    #[test]
    fn aral_walk_and_stop_snaps_carry_the_ground_height() {
        for stopping in [false, true] {
            let mut world = World::new(3, 6);
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
            world
                .install_map_data(halcyon_data::GameData::builtin())
                .unwrap();
            // Captured lane point with a 0.037 ground height.
            let origin = point(0xc12e_fec1, 0x3fad_1f64);
            world.entities.set_position(0, origin);
            let mut view = View::default();
            for index in 0..2 {
                let mut spawn =
                    messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
                spawn.slot = 14 + index as u8;
                view.declarations(&[spawn.encode()]);
            }
            let visible = HashSet::from([1, 2]);
            let goal = Position {
                x: origin.x + 12.,
                y: origin.y,
            };
            world
                .command(1, halcyon_sim::Command::MoveTo(goal))
                .unwrap();
            world.step();
            let mut out = Vec::new();
            append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
            assert!(out.iter().any(|m| m.is(Opcode::MoveTo)));

            let displaced = Position {
                x: origin.x + 7.,
                y: origin.y,
            };
            world.entities.set_position(0, displaced);
            if stopping {
                world.command(1, halcyon_sim::Command::Stop).unwrap();
            }
            let mut snaps = Vec::new();
            for _ in 0..3 {
                world.step();
                out.clear();
                append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
                let ground = messages::movement_point(&world, world.entities.position(0));
                assert_ne!(ground[1], 0.);
                snaps.extend(
                    out.iter()
                        .filter(|m| m.is(Opcode::TeleportTo))
                        .map(|m| (m.clone(), Message::actor_relocation(1500, ground, 0))),
                );
            }
            assert_eq!(snaps.len(), 1, "stopping: {stopping}");
            assert_eq!(snaps[0].0, snaps[0].1);
        }
    }

    #[test]
    fn pursuit_keeps_a_straight_leg_but_refreshes_turns_and_short_endpoints() {
        let origin = Position { x: 1., y: 2. };
        let old = Position { x: 5., y: 2. };
        let keeps = |x, y| same_pursuit_segment(origin, old, Position { x, y }, 5.);
        assert!(keeps(8., 2.));
        assert!(keeps(4., 2.1));
        assert!(!keeps(1.5, 2.));
        assert!(!keeps(1., 5.));
        assert!(!keeps(-2., 2.));
        assert!(!same_pursuit_segment(
            origin,
            Position { x: 1.5, y: 2. },
            old,
            5.
        ));
    }

    #[test]
    fn solo_bot_keeps_target_but_only_forces_pursuit_of_a_walking_opponent() {
        use halcyon_sim::Command;
        for moving in [false, true] {
            let mut world = World::new(1, 1);
            world.use_sovereigns_rise_5v5(None).unwrap();
            world.tick = 30 * TICK_HZ;
            world.entities.set_position(0, Position { x: -4., y: 0. });
            world.entities.set_position(5, Position { x: 4., y: 0. });
            world.entities[5].bot = false;
            world.entities.set_order(5, Command::Attack(1));
            if moving {
                world
                    .command(1, Command::MoveTo(Position { x: -8., y: 0. }))
                    .unwrap();
            }
            world.step();
            world.entities[5].bot = true;
            let (point, target) = world.entities.movement_step(5, world.tick).unwrap();
            assert_eq!(target, Some(1));
            let mut view = View::default();
            for index in [0, 5] {
                let mut spawn =
                    messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
                spawn.slot = 14 + index as u8;
                view.declarations(&[spawn.encode()]);
            }
            let mut out = Vec::new();
            append_movement(
                &world,
                Some(1),
                &mut view,
                &HashSet::from([1, 6]),
                true,
                &mut out,
            );
            let expected = if moving {
                pursue(&world, 19, point)
            } else {
                destination(19, point)
            };
            assert!(out.contains(&expected), "moving={moving}: {out:?}");
            assert_eq!(view.movement.active[&6].target, Some(1));
        }
    }

    fn stop_lane_minion(template: EntityTemplate) -> (World, View, u32, Vec<Message>) {
        let mut world = World::new(3, 6);
        if template.is_solo_lane_minion() {
            world.use_sovereigns_rise_5v5(None).unwrap();
        } else {
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
        }
        world.tick = TICK_HZ;
        let actor = &mut world.entities[0];
        actor.kind = Kind::Minion;
        actor.type_id = template.as_raw();
        let id = actor.id;
        let goal = Position { x: 1., y: 0. };
        world.entities.set_position(0, goal);
        let spawn = halcyon_protocol::EntitySpawnBody::new(
            u32::from(template.as_raw()),
            0,
            u32::from(messages::wire_id(id)),
            22,
            0,
        );
        let mut view = View::default();
        view.declarations(&[spawn.encode()]);
        view.movement
            .record_move_request(id, goal, world.tick - 1, false);
        view.mirror
            .record_move_issued(id, goal, None, 4., world.tick - 1);
        let tracked = HashSet::from([id]);
        let mut out = Vec::new();
        append_movement(&world, None, &mut view, &tracked, true, &mut out);
        (world, view, id, out)
    }

    #[test]
    fn solo_rise_lane_minion_walk_stop_omits_redundant_042e() {
        for template in [
            EntityTemplate::MinionRange5v5,
            EntityTemplate::MinionMelee5v5,
            EntityTemplate::MinionSiege5v5,
            EntityTemplate::MinionCaptain5v5,
        ] {
            let (world, view, id, out) = stop_lane_minion(template);
            assert!(out.is_empty(), "{template:?}: {out:?}");
            assert!(!view.movement.active.contains_key(&id));
            let mirror = view.mirror.get(id).unwrap();
            assert!(mirror.active_move.is_none());
            assert_eq!(mirror.last_known_pos, world.entities.position(0));
            assert_eq!(mirror.predicted_pos, mirror.last_known_pos);
            assert_eq!(mirror.predicted_tick, world.tick);
        }
    }

    #[test]
    fn solo_rise_lane_minion_interrupted_route_emits_042e() {
        let mut world = World::new(3, 6);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.tick = TICK_HZ;
        let actor = &mut world.entities[0];
        actor.kind = Kind::Minion;
        actor.type_id = EntityTemplate::MinionRange5v5.as_raw();
        let id = actor.id;
        let stopped = Position { x: 1., y: 0. };
        let advertised = Position { x: 5., y: 0. };
        world.entities.set_position(0, stopped);
        let spawn = halcyon_protocol::EntitySpawnBody::new(
            u32::from(EntityTemplate::MinionRange5v5.as_raw()),
            0,
            u32::from(messages::wire_id(id)),
            22,
            0,
        );
        let mut view = View::default();
        view.declarations(&[spawn.encode()]);
        view.movement
            .record_move_request(id, advertised, world.tick - 1, false);
        view.mirror
            .record_move_issued(id, advertised, None, 4., world.tick - 1);
        let tracked = HashSet::from([id]);
        let mut out = Vec::new();
        append_movement(&world, None, &mut view, &tracked, true, &mut out);
        assert_eq!(
            out,
            [Message::position(
                messages::wire_id(id),
                stopped.x,
                stopped.y
            )]
        );
    }

    #[test]
    fn aral_lane_minion_stop_preserves_existing_042e_contract() {
        let (world, _, id, out) = stop_lane_minion(EntityTemplate::LeadMinion);
        let pos = world.entities.position(0);
        assert_eq!(
            out,
            [Message::position(messages::wire_id(id), pos.x, pos.y)]
        );
    }

    #[test]
    fn solo_rise_lane_minion_forced_displacement_still_emits_042e() {
        use halcyon_sim::ForcedMoveKind::Bounce;
        let (world, mut view, id, mut out) = stop_lane_minion(EntityTemplate::MinionMelee5v5);
        let origin = world.entities.position(0);
        let dest = Position { x: 5., y: 0. };
        let tick = world.tick + 1;
        crate::replication::mirror::encode_forced_move(
            &world, id, Bounce, origin, dest, 8., 2., 0.5, &mut out,
        );
        view.mirror
            .mark_forced_move(id, Bounce, origin, dest, 8., 0.5, tick);
        // The actual landing fell one unit short of the advertised endpoint.
        let landing = Position { x: 4., y: 0. };
        assert!(view.mirror.protective_position_sync(
            id,
            landing,
            || panic!("minion corrections must not sample terrain"),
            tick + TICK_HZ / 2,
            &mut out
        ));
        let wire = messages::wire_id(id);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], Message::actor_bounce(u32::from(wire), 2., 0.5));
        assert!(out[1].is(Opcode::AutoMoveTo));
        assert_eq!(out[2], Message::position(wire, landing.x, landing.y));
    }

    #[test]
    fn solo_bot_stops_pair_only_with_their_own_first_cast() {
        let mut world = World::new(1, 1);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let pos = Position { x: 2., y: 1. };
        let own = stop(&world, 1, pos);
        let halt = stop(&world, 2, pos);
        let facing = face(&world, 2, 1, pos);
        let correction = Message::position(1501, pos.x, pos.y);
        let other = stop(&world, 3, pos);
        let own_play = Message::ability_target_used(1500, 1501, 14);
        let play = Message::ability_target_used(1501, 1500, 14);
        let point_play = Message::ability_point_used(1502, [4., 0., 2.], 0);
        let later = Message::ability_target_used(1501, 1500, 15);
        let mut batch = vec![
            own.clone(),
            halt.clone(),
            facing.clone(),
            correction.clone(),
            other.clone(),
            own_play.clone(),
            play.clone(),
            point_play.clone(),
            later.clone(),
        ];
        pair_solo_cast_stops(&world, &mut batch);
        assert_eq!(
            batch,
            [
                own, correction, own_play, facing, halt, play, other, point_play, later
            ]
        );
    }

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
    fn bot_pursuit_arrival_uses_one_anchored_face_without_a_redundant_stop() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        let pos = Position { x: 0., y: 0. };
        let goal = Position { x: 1., y: 0. };
        world.entities.set_position(0, pos);
        world.entities.set_position(1, goal);
        world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
        world.entities[0].bot = true;
        world.tick = 12;
        let visible = HashSet::from([1, 2]);
        let make_view = || {
            let mut view = View::default();
            for index in 0..2 {
                let mut spawn =
                    messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
                spawn.slot = 14 + index as u8;
                view.declarations_at(&[spawn.encode()], world.tick - 1);
            }
            view.movement.active.insert(
                1,
                Path {
                    point: goal,
                    target: Some(2),
                    tick: world.tick - 1,
                },
            );
            view.mirror
                .record_move_issued(1, goal, Some(2), 4., world.tick - 1);
            view
        };
        let mut view = make_view();
        let mut out = Vec::new();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert_eq!(
            out,
            [
                face(&world, 1, 2, pos),
                Message::position(1500, pos.x, pos.y)
            ]
        );
        assert!(!view.movement.active.contains_key(&1));
        let mirror = view.mirror.get(1).unwrap();
        assert!(mirror.active_move.is_none());
        assert_eq!(mirror.predicted_pos, pos);
        assert_eq!(mirror.last_corr_tick, Some(world.tick));
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(out.is_empty());

        // Preserve explicit stops on a real desync or when the correction is throttled.
        for stale_anchor in [false, true] {
            let mut view = make_view();
            let mirror = view.mirror.get_mut(1).unwrap();
            if stale_anchor {
                mirror.predicted_pos = Position { x: -2., y: 0. };
            } else {
                mirror.last_corr_tick = Some(world.tick - 1);
            }
            out.clear();
            append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
            assert_eq!(out[0], stop(&world, 1, pos));
            assert_eq!(out[1], face(&world, 1, 2, pos));
            assert_eq!(
                out.iter().any(|m| m.is(Opcode::MoveToCorrection)),
                stale_anchor
            );
        }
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
    fn stuck_guard_follows_the_pace_of_a_heavily_slowed_hero() {
        let pace = |speed: f32| speed / TICK_HZ as f32;
        // Magnus at an 85% slow walks 0.0285u per tick and is not blocked.
        let slowed = pace(3.8 * 0.15);
        assert!(slowed < 0.05);
        assert!(!terrain_blocked(slowed, slowed));
        assert!(terrain_blocked(0., slowed));
        // An unslowed hero keeps the 0.05u bound.
        assert!(!terrain_blocked(0.05, pace(3.8)));
        assert!(terrain_blocked(0.049, pace(3.8)));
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

    #[test]
    fn active_forced_move_drops_stale_walk_without_emitting_premature_stop_actor() {
        let mut world = World::new(3, 4);
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world.entities.set_position(1, Position { x: 2.0, y: 0.0 });
        let mut view = View::default();
        for index in 0..2 {
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
            spawn.slot = 14 + index as u8;
            view.declarations(&[spawn.encode()]);
        }
        let visible = HashSet::from([1, 2]);
        // Start remote hero 1 walking so `view.movement.active` holds its walk path.
        world
            .command(
                1,
                halcyon_sim::Command::MoveTo(Position { x: 10.0, y: 0.0 }),
            )
            .unwrap();
        world.step();
        let mut out = Vec::new();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(view.movement.active.contains_key(&1));

        // Simulate a direct 0x0403 dash (e.g. Amael C) observed in `mirror` while
        // `view.movement.active` still holds the pre-cast walk path.
        let dash = halcyon_protocol::ForcedMove {
            actor: u32::from(messages::wire_id(1)),
            speed: 12.0,
            destination: [6.0, f32::from_bits(0x3d192e1f), 0.0],
            mode: halcyon_protocol::ForcedMoveMode::Dash,
        }
        .message();
        view.mirror.observe_batch(&[dash], world.tick);
        assert!(view.mirror.in_forced_move(1, world.tick + 1));

        // On the next tick during the dash (`movement_step == None`), `append_movement`
        // must drop the stale walk silently instead of emitting premature `0x03FB`.
        world.command(1, halcyon_sim::Command::Stop).unwrap();
        world.step();
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(
            out.iter().all(|m| !m.is(Opcode::StopActor)),
            "in-flight 0x0403 forced move must not emit premature 0x03FB StopActor: {out:?}"
        );
        assert!(!view.movement.active.contains_key(&1));
    }

    #[test]
    fn active_cast_emits_stop_actor_on_cast_tick_without_debounce_delay() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 4, data).unwrap();
        world.select_hero(0, "Silvernail", data).unwrap();
        world.enable_builtin_hero_kits();
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world.entities.set_position(1, Position { x: 5.0, y: 0.0 });
        world.entities.set_ability_ranks(0, [1, 1, 1]);
        let mut view = View::default();
        for index in 0..2 {
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
            spawn.slot = 14 + index as u8;
            view.declarations(&[spawn.encode()]);
        }
        let visible = HashSet::from([1, 2]);
        world
            .command(
                1,
                halcyon_sim::Command::MoveTo(Position { x: 12.0, y: 0.0 }),
            )
            .unwrap();
        world.step();
        let mut out = Vec::new();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(view.movement.active.contains_key(&1));

        // Casting an ability (even with 0-tick windup, like Silvernail A Stake) must emit
        // 0x03FB on the cast tick itself rather than deferring 1 tick mid-cast.
        world
            .command(
                1,
                halcyon_sim::Command::Cast {
                    slot: halcyon_sim::AbilitySlot::A,
                    target: halcyon_sim::CastTarget::Point(Position { x: 6.0, y: 0.0 }),
                },
            )
            .unwrap();
        let events = world.step();
        let mut saw_cast = false;
        for ev in &events {
            if let halcyon_sim::Event::Combat(
                halcyon_sim::CombatEvent::CastStarted { source, .. }
                | halcyon_sim::CombatEvent::Cast { source, .. },
            ) = *ev
            {
                view.movement.record_cast(source, world.tick);
                saw_cast = true;
            }
        }
        assert!(saw_cast, "Silvernail A cast must emit a combat cast event");
        out.clear();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        assert!(
            out.iter().any(|m| m.is(Opcode::StopActor)),
            "cast-lock tick must emit 0x03FB StopActor immediately: {out:?}"
        );
        assert!(!view.movement.active.contains_key(&1));
    }

    #[test]
    fn protective_teleport_snap_precedes_same_tick_new_route() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 4, data).unwrap();
        world.entities.set_position(0, Position { x: 21.0, y: 4.0 });
        world.entities.set_position(1, Position { x: 0.0, y: 0.0 });
        let mut view = View::default();
        for index in 0..2 {
            let mut spawn =
                messages::hero_spawn_body(Some(&world), world.entities.view(index), &[], None);
            spawn.slot = 14 + index as u8;
            view.declarations(&[spawn.encode()]);
        }
        let visible = HashSet::from([1, 2]);
        // Server hero is >5u away from the mirror's last known position (e.g. a dash cut short
        // by terrain) on the exact tick a new walk order begins.
        world.entities.set_position(0, Position { x: 15.0, y: 4.0 });
        world
            .command(1, halcyon_sim::Command::MoveTo(Position { x: 6.5, y: 2.0 }))
            .unwrap();
        world.step();
        let mut out = Vec::new();
        append_movement(&world, Some(2), &mut view, &visible, false, &mut out);
        let opcodes: Vec<_> = out.iter().filter_map(Message::known_opcode).collect();
        assert_eq!(
            opcodes,
            vec![Opcode::TeleportTo, Opcode::MoveToCorrection, Opcode::MoveTo,],
            "protective 0x0409 snap must precede same-tick 0x03F8 MoveTo so teleport does not cancel the walk"
        );
    }
}
