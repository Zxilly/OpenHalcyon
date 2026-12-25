//! Drive native replay walking with the same route and stop packets as the live scene.
use crate::Room;
use crate::replication::{Batch, messages::wire_id, slots::point_move};
use halcyon_protocol::{
    ActorRespawnBody, DeathBody, HeroSpawnBody, MoveAndFaceBody, MoveToBody, Opcode,
    PlayTargetAbilityBody, PositionBody, ServerMoveBody, StopActorBody, TeleportToBody,
};
use halcyon_sim::{Kind, Position, TICK_HZ};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
struct Route {
    point: Position,
    pursuit: bool,
    sent_tick: u64,
}

#[derive(Default)]
pub(crate) struct ReplayLocomotion {
    routes: HashMap<u32, Route>,
    last_stop_tick: HashMap<u32, u64>,
}

impl ReplayLocomotion {
    pub(crate) fn append(&mut self, room: &Room, seat: usize, batch: &mut Batch, checkpoint: bool) {
        if !room.solo_scene()
            || batch
                .iter()
                .any(|m| m.is(Opcode::EndMatch) || m.is(Opcode::PostMatchStats))
        {
            return;
        }
        let Some(viewer) = room.world.entities.get(seat) else {
            return;
        };
        let view = &room.scene_views[seat];
        let tick = room.world.tick;
        let mut routed = HashSet::new();
        let mut placement = HashSet::new();
        let mut action = HashSet::new();
        let mut stopped = HashSet::new();
        let mut declared = HashMap::new();
        let owner_wire = u32::from(wire_id(viewer.id));
        let mut duplicate_stops = false;
        for message in batch.iter() {
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    if let Ok(body) = HeroSpawnBody::read_unpadded_or_padded(&message.body) {
                        declared.insert(body.actor, body.slot);
                    }
                }
                Some(Opcode::MoveTo) => {
                    if let Ok((body, _)) = MoveToBody::read_with_padding(&message.body) {
                        routed.insert(body.selector);
                    }
                }
                Some(Opcode::MoveToServerAuthoritative) => {
                    if let Ok((body, _)) = ServerMoveBody::read_with_padding(&message.body) {
                        routed.insert(body.selector);
                    }
                }
                Some(Opcode::MoveAndFace) => {
                    if let Ok(body) = MoveAndFaceBody::read_exact_or_padded(&message.body) {
                        // The live projector already supplied the arrival position and
                        // target. Do not append an owner stop that cancels the facing.
                        placement.insert(body.actor);
                    }
                }
                Some(Opcode::AutoMoveTo) => {
                    if let Some(body) = message.forced_move() {
                        placement.insert(body.actor);
                    }
                }
                Some(Opcode::TeleportTo) => {
                    if let Ok((body, _)) = TeleportToBody::read_with_padding(&message.body) {
                        placement.insert(body.actor);
                    }
                }
                Some(Opcode::ActorRespawn) => {
                    if let Ok((body, _)) = ActorRespawnBody::read_with_padding(&message.body) {
                        placement.insert(body.actor);
                    }
                }
                Some(Opcode::ActorDeath) => {
                    if let Ok(body) = DeathBody::read_body(&message.body) {
                        placement.insert(body.victim);
                    }
                }
                Some(Opcode::StopActor) => {
                    if let Ok((body, _)) = StopActorBody::read_with_padding(&message.body)
                        && (self.last_stop_tick.get(&body.actor) == Some(&tick)
                            || !stopped.insert(body.actor))
                    {
                        duplicate_stops = true;
                    }
                }
                Some(Opcode::PlayTargetAbility) => {
                    if let Ok((body, _)) = PlayTargetAbilityBody::read_with_padding(&message.body) {
                        action.insert(body.actor);
                    }
                }
                _ => {}
            }
        }
        if duplicate_stops {
            let mut seen_this_batch = HashSet::new();
            batch.retain(|message| {
                if !message.is(Opcode::StopActor) {
                    return true;
                }
                StopActorBody::read_with_padding(&message.body).map_or(true, |(body, _)| {
                    self.last_stop_tick.get(&body.actor) != Some(&tick)
                        && seen_this_batch.insert(body.actor)
                })
            });
        }
        for &actor in &stopped {
            self.last_stop_tick.insert(actor, tick);
        }
        let mut walks = HashMap::new();
        let mut changes = Vec::new();
        for (index, hero) in room
            .world
            .entities
            .iter_views()
            .enumerate()
            .filter(|(_, hero)| hero.kind == Kind::Hero)
        {
            let actor = u32::from(wire_id(hero.id));
            let slot = declared.get(&actor).copied().or_else(|| view.slot(hero.id));
            let Some(slot) = slot else {
                self.routes.remove(&actor);
                continue;
            };
            if hero.hp() <= 0.0
                || !room.world.visible_index(viewer.team, index)
                || placement.contains(&actor)
            {
                self.routes.remove(&actor);
                continue;
            }
            if stopped.contains(&actor) {
                self.routes.remove(&actor);
                continue;
            }
            let step = room
                .world
                .entities
                .movement_step(index, tick)
                .map(|(point, target)| {
                    let visible_target = target.filter(|id| {
                        view.knows(*id)
                            && room
                                .world
                                .entities
                                .gameplay_index(*id)
                                .is_some_and(|i| room.world.visible_index(viewer.team, i))
                    });
                    // Match the live projector's current navigation corner. A final
                    // goal across a wall would send the replay down a different leg.
                    (point, visible_target)
                });
            let Some((point, target)) = step else {
                // Only synthesize `0x03FB` for the predicting owner seat; non-owner heroes
                // already emit authoritative stops via `point_move` inside `SeatTickFrame`.
                // Never synthesize a stop while the actor is mid-dash / forced-moving
                // (e.g. across a chunk boundary), which would cancel the active slide.
                let sliding = view.mirror.get(hero.id).is_some_and(|sent| {
                    sent.slide_position(tick).is_some()
                        || sent
                            .forced_move_until_tick
                            .is_some_and(|until| tick <= until)
                });
                if self.routes.remove(&actor).is_some()
                    && actor == owner_wire
                    && !sliding
                    && !routed.contains(&slot)
                    && self.last_stop_tick.get(&actor) != Some(&tick)
                    && room.world.entities.walked_position(index, tick).is_none()
                {
                    self.last_stop_tick.insert(actor, tick);
                    changes.push(point_move::stop(&room.world, hero.id, hero.position()));
                }
                continue;
            };
            let already_sent = routed.contains(&slot);
            let pursuit = target.is_some();
            let requires_route = checkpoint
                || declared.contains_key(&actor)
                || self.routes.get(&actor).is_none_or(|old| {
                    old.pursuit != pursuit
                        || old.point != point
                            && ((old.point.x - point.x).hypot(old.point.y - point.y) >= 0.5
                                || tick.saturating_sub(old.sent_tick) >= TICK_HZ / 5)
                });
            if already_sent || requires_route && !action.contains(&actor) {
                if !already_sent {
                    changes.push(if pursuit {
                        point_move::pursue(&room.world, slot, point)
                    } else {
                        point_move::destination(slot, point)
                    });
                }
                self.routes.insert(
                    actor,
                    Route {
                        point,
                        pursuit,
                        sent_tick: tick,
                    },
                );
            }
            if !action.contains(&actor)
                && !declared.contains_key(&actor)
                && let Some(walked) = room.world.entities.walked_position(index, tick)
                && walked == hero.position()
            {
                walks.insert(actor, walked);
            }
        }
        batch.retain(|message| {
            if !message.is(Opcode::MoveToCorrection) {
                return true;
            }
            PositionBody::read_body(&message.body).map_or(true, |body| {
                !walks
                    .get(&body.actor)
                    .is_some_and(|walked| walked.x == body.x && walked.y == body.y)
            })
        });
        batch.extend(changes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::confirm_seeded_solo_room;
    use halcyon_protocol::Message;
    use halcyon_types::BotDifficulty;

    #[tokio::test]
    async fn recorded_owner_arrival_retains_the_face_anchor_without_appending_a_stop() {
        let (_, _, shared, _receiver, _) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            None,
            Some(BotDifficulty::Medium),
            Some(20_261_280),
        );
        let room = shared.lock().unwrap();
        let actor = u32::from(wire_id(room.world.entities[0].id));
        let pos = room.world.entities.position(0);
        let mut replay = ReplayLocomotion::default();
        replay.routes.insert(
            actor,
            Route {
                point: room.world.entities.position(1),
                pursuit: true,
                sent_tick: room.world.tick,
            },
        );
        let arrival = MoveAndFaceBody {
            actor,
            reference: u32::from(wire_id(room.world.entities[1].id)),
            values: [pos.x, 0., pos.y],
        }
        .encode_padded();
        let correction = Message::position(actor as u16, pos.x, pos.y);
        let mut messages = vec![arrival.clone(), correction.clone()];
        replay.append(&room, 0, &mut messages, false);
        assert_eq!(messages, [arrival, correction]);
        assert!(!replay.routes.contains_key(&actor));
    }

    #[tokio::test]
    async fn a_replay_drives_real_owner_walking_stops_and_keeps_forced_placement() {
        let (_, _, shared, mut receiver, _) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            None,
            Some(BotDifficulty::Medium),
            Some(20_261_280),
        );
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        let holder = room.world.entities[0].id;
        let wire = wire_id(holder);
        let selector = room.hero_slot(&room.world.entities[0]).unwrap();
        let mut replay = ReplayLocomotion::default();
        for _ in 0..(50 * TICK_HZ) {
            room.tick_capturing_events();
            while receiver.try_recv().is_ok() {}
            if let Some((point, None)) = room.world.entities.movement_step(0, room.world.tick) {
                let position = room.world.entities.position(0);
                let correction = Message::position(wire, position.x, position.y);
                let mut wire_messages = vec![correction.clone()];
                replay.append(&room, 0, &mut wire_messages, false);
                assert!(wire_messages.contains(&point_move::destination(selector, point)));
                assert!(!wire_messages.contains(&correction));
                let placement =
                    Message::actor_relocation(u32::from(wire), [position.x, 0.0, position.y], 1);
                let mut wire_messages = vec![placement.clone(), correction.clone()];
                let mut forced = ReplayLocomotion::default();
                forced.append(&room, 0, &mut wire_messages, false);
                assert!(wire_messages.starts_with(&[placement, correction]));
                assert!(!wire_messages.contains(&point_move::destination(selector, point)));
                for _ in 0..(30 * TICK_HZ) {
                    room.tick_capturing_events();
                    while receiver.try_recv().is_ok() {}
                    let mut messages = vec![];
                    replay.append(&room, 0, &mut messages, false);
                    if messages.contains(&point_move::stop(
                        &room.world,
                        holder,
                        room.world.entities.position(0),
                    )) {
                        return;
                    }
                }
                panic!("the owner only received route starts, without its real stop");
            }
        }
        panic!("the owner never reached ordinary legal walking");
    }

    #[tokio::test]
    async fn recorded_owner_active_forced_move_does_not_synthesize_stop_actor() {
        let (_, _, shared, _receiver, _) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            None,
            Some(BotDifficulty::Medium),
            Some(20_261_280),
        );
        let mut room = shared.lock().unwrap();
        let holder = room.world.entities[0].id;
        let actor = u32::from(wire_id(holder));
        let pos = room.world.entities.position(0);
        let tick = room.world.tick;
        let dest = Position {
            x: pos.x + 6.0,
            y: pos.y,
        };
        room.scene_views[0].mirror.mark_forced_move(
            holder,
            halcyon_sim::ForcedMoveKind::Dash,
            pos,
            dest,
            12.0,
            0.5,
            tick,
        );

        let mut replay = ReplayLocomotion::default();
        replay.routes.insert(
            actor,
            Route {
                point: dest,
                pursuit: false,
                sent_tick: tick,
            },
        );
        let mut messages = Vec::new();
        replay.append(&room, 0, &mut messages, false);
        assert!(
            !messages.iter().any(|m| m.is(Opcode::StopActor)),
            "must not synthesize 0x03FB StopActor while owner has an active forced move: {messages:?}"
        );
        assert!(!replay.routes.contains_key(&actor));
    }
}
