//! Finish a witnessed death across ARAL and 5v5/3v3/Blitz after the presentation delay.

use crate::replication::{
    Batch,
    messages::{hero_respawn_height, spawn_stage_height, wire_id},
};
use crate::{Message, Room, Seat, transport};
use halcyon_sim::LifecycleEvent;
use halcyon_sim::{Event, Kind, World};
use tokio::sync::mpsc;

const MAX_SEATS: usize = 10;

pub(crate) struct Pending {
    id: u32,
    minion: bool,
    reveal: Option<Message>,
    cooldown: Option<Message>,
    due: u64,
    teams: u8,
    // An attached but unready socket must not inherit another socket's declaration.
    generations: [Option<u64>; MAX_SEATS],
    observers: Vec<mpsc::WeakSender<Batch>>,
}

impl Pending {
    pub(crate) fn witnessed_by(&self, actor: u32, seat: usize, generation: u64) -> bool {
        self.id == actor && self.generations.get(seat) == Some(&Some(generation))
    }
}

pub(crate) fn schedule(room: &mut Room, events: &[Event]) {
    let legacy = room.legacy_aral();
    for event in events {
        let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *event else {
            continue;
        };
        let minion = match room.world.entities.binary_search_by_key(&id, |e| e.id) {
            Ok(i) if room.world.entities[i].kind == Kind::Hero => false,
            // World::step removes dead Minion and Neutral actors; keep structures in place.
            Err(_) => true,
            _ => continue,
        };
        let observers = room.death_observers();
        let mut generations = [None; MAX_SEATS];
        let mut teams = 0u8;
        if !legacy && minion {
            for (index, (seat, actor)) in room
                .seats
                .iter()
                .zip(&room.world.entities)
                .enumerate()
                .take(MAX_SEATS)
            {
                let known = room
                    .scene_views
                    .get(index)
                    .is_some_and(|view| view.knows(id))
                    || room.visible[usize::from(actor.team)].contains(&id);
                if known {
                    teams |= 1 << actor.team;
                    if let Some(peer) = seat.gameplay_peer() {
                        generations[index] = Some(peer.generation);
                    }
                }
            }
            if generations.iter().all(Option::is_none) && observers.is_empty() {
                continue;
            }
            // Fold/Blitz PvP also uses the shared native dynamic slot table.
            room.solo_slots.defer_destroy(id);
        }
        let reveal = if legacy && !minion {
            crate::replication::attack_reveal_buff_message(
                id,
                room.allocate_combat_buff_instance(),
                halcyon_protocol::BuffDefinition::Revealed,
            )
        } else {
            None
        };
        // ARAL 00 #55185..55188 orders 0430, 0428, 043E, 0433.
        let cooldown = (!minion)
            .then(|| {
                events.iter().find_map(|event| match *event {
                    Event::HeroAbility(halcyon_sim::HeroAbilityEvent::LyraSigilCooldown {
                        source,
                        seconds,
                        on_death: true,
                    }) if source == id => Some(crate::abilities::cooldowns::sigil(source, seconds)),
                    _ => None,
                })
            })
            .flatten();
        room.dead_actors.push(Pending {
            id,
            cooldown,
            reveal,
            minion,
            due: room.world.tick + halcyon_sim::TICK_HZ * if minion { 38 } else { 18 } / 10,
            generations,
            teams,
            observers,
        });
    }
}

/// Each live ARAL death has a separate self-reveal before the respawn timer.
/// Share its handle with observers, without creating it on reconnect.
pub(crate) fn append_presentation(
    world: &World,
    pending: &[Pending],
    id: u32,
    batch: &mut Batch,
    start: usize,
) {
    if !batch
        .get(start)
        .is_some_and(|m| m.is(crate::Opcode::ActorDeath))
    {
        return;
    }
    let death = pending.iter().rev().find(|d| d.id == id);
    let mut next = start + 1;
    if let Some(message) = death.and_then(|d| d.cooldown.as_ref()) {
        batch.insert(next, message.clone());
        next += 1;
    }
    if let Some(message) = death.and_then(|d| d.reveal.as_ref()) {
        batch.insert(next, message.clone());
        next += 1;
        let before = batch.len();
        crate::replication::messages::append_respawn_timer(batch, world, id);
        if batch.len() != before {
            batch[next..].rotate_right(1);
        }
    } else {
        crate::replication::messages::append_respawn_timer(batch, world, id);
    }
}

pub(crate) fn witness(pending: &mut [Pending], id: u32, team: u8, seats: &[Seat], world: &World) {
    if let Some(death) = pending.iter_mut().rev().find(|d| d.id == id) {
        death.teams |= 1 << team;
        for (index, (seat, actor)) in seats
            .iter()
            .zip(&world.entities)
            .enumerate()
            .take(MAX_SEATS)
        {
            if actor.team == team
                && let Some(peer) = seat.gameplay_peer()
            {
                death.generations[index] = Some(peer.generation);
            }
        }
    }
}

/// Collects due `0x0431 ActorDead` (and `0x040B DestroyEntity` for minions) into each
/// witnessing seat's Phase 5 buffer so `flush_seat_frames` sends them in the single causal
/// tick frame and updates `ClientActorMirror`.
pub(crate) fn collect_flush_into_frames(
    room: &mut Room,
    now: u64,
    seat_frames: &mut [crate::replication::SeatTickFrame],
) {
    let legacy = room.legacy_aral();
    let mut i = 0;
    while i < room.dead_actors.len() {
        if room.dead_actors[i].due > now {
            i += 1;
            continue;
        }
        let death = room.dead_actors.remove(i);
        if !death.minion
            && room
                .world
                .entities
                .iter_views()
                .any(|e| e.id == death.id && e.hp() > 0.)
        {
            continue;
        }
        let actor = u32::from(wire_id(death.id));
        let mut out = vec![halcyon_protocol::ActorDeadBody { actor }.encode_padded()];
        if death.minion {
            out.push(halcyon_protocol::DestroyEntityBody { actor }.encode_padded());
            if legacy {
                for team in 0..2 {
                    if death.teams & (1 << team) != 0 {
                        room.aral_slots.destroy_sent(death.id, team);
                    }
                }
            } else {
                room.solo_slots.destroy_sent(death.id);
            }
        }
        if !death.observers.is_empty() {
            room.publish_witnessed_death(&death.observers, &out);
        }
        for (index, (seat, gen_at_death)) in room.seats.iter().zip(death.generations).enumerate() {
            if let Some(peer) = seat.gameplay_peer()
                && Some(peer.generation) == gen_at_death
                && let Some(frame) = seat_frames.get_mut(index)
            {
                frame.phase5_cleanup_clock.extend(out.iter().cloned());
                if !legacy
                    && death.minion
                    && let Some(view) = room.scene_views.get_mut(index)
                {
                    view.release_effect(death.id);
                }
            }
        }
    }
}

pub(crate) fn flush(room: &mut Room, now: u64) {
    let legacy = room.legacy_aral();
    let tick = room.world.tick;
    // The window contains only the last 3.8 seconds of actual deaths.
    let mut i = 0;
    while i < room.dead_actors.len() {
        if room.dead_actors[i].due > now {
            i += 1;
            continue;
        }
        let death = room.dead_actors.remove(i);
        if !death.minion
            && room
                .world
                .entities
                .iter_views()
                .any(|e| e.id == death.id && e.hp() > 0.)
        {
            continue;
        }
        let actor = u32::from(wire_id(death.id));
        let mut out = vec![halcyon_protocol::ActorDeadBody { actor }.encode_padded()];
        if death.minion {
            out.push(halcyon_protocol::DestroyEntityBody { actor }.encode_padded());
            if legacy {
                for team in 0..2 {
                    if death.teams & (1 << team) != 0 {
                        room.aral_slots.destroy_sent(death.id, team);
                    }
                }
            } else {
                room.solo_slots.destroy_sent(death.id);
            }
        }
        if !death.observers.is_empty() {
            room.publish_witnessed_death(&death.observers, &out);
        }
        let batch = transport::TeamBatch::new(out.clone());
        for (index, (seat, gen_at_death)) in room.seats.iter().zip(death.generations).enumerate() {
            if let Some(peer) = seat.gameplay_peer()
                && Some(peer.generation) == gen_at_death
            {
                if let Some(view) = room.scene_views.get_mut(index) {
                    view.mirror.observe_batch(&out, tick);
                    if !legacy && death.minion {
                        view.release_effect(death.id);
                    }
                }
                peer.send(transport::Delivery::Team(batch.clone()));
            }
        }
    }
}

pub(crate) fn publish_approaches(room: &mut Room, events: &[Event]) {
    for ev in events {
        let Event::Lifecycle(LifecycleEvent::RespawnApproach { id, team, home }) = *ev else {
            continue;
        };
        let legacy = room.legacy_aral();
        let pad_height = hero_respawn_height(&room.world, room.known_queue, id);
        let height = pad_height.unwrap_or_else(|| spawn_stage_height(&room.world, home, 0.0));
        let actor = wire_id(id);
        let mut out = vec![Message::actor_relocation(
            u32::from(actor),
            [home.x, height, home.y],
            1,
        )];
        if legacy {
            out.push(Message::position(actor, home.x, home.y));
        }
        room.publish_observer_actor(id, &out);
        let batch = transport::TeamBatch::new(out);
        let enemy_visible = room.world.sees_position(1 - team, home);
        for (i, seat) in room.seats.iter().enumerate() {
            let registered = if legacy {
                seat.world_actor_written
                    && seat.preamble.confirmed()
                    && seat.peers[1].is_none()
                    && room.scene_views[i].knows(id)
            } else {
                seat.scene_events_ready() && (room.scene_views[i].knows(id) || !room.solo_scene())
            };
            // ARAL and Solo Rise show the fixed pad even for a fallen enemy
            // in fog. Require the same outstanding 0430 as the later 0432.
            let witnessed = pad_height.is_some()
                && room.scene_views[i].knows(id)
                && room.scene_views[i].mirror.can_emit_respawn(id);
            if registered
                && (room.world.entities[i].team == team || enemy_visible || witnessed)
                && let Some(peer) = seat.gameplay_peer()
            {
                if pad_height.is_some() {
                    // Otherwise the respawn move appears to jump from the
                    // death site and triggers a second, flag-zero teleport.
                    room.scene_views[i]
                        .mirror
                        .observe_batch(batch.messages(), room.world.tick);
                }
                peer.send(transport::Delivery::Team(batch.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opcode;
    use halcyon_protocol::{ActorDeadBody, ActorRespawnBody, TeleportToBody};
    use halcyon_sim::Position;

    #[tokio::test]
    async fn solo_rise_witness_receives_one_hidden_pad_approach_without_a_correction() {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let viewer = room.world.entities[0].team;
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != viewer)
            .unwrap();
        let id = room.world.entities[index].id;
        let actor = u32::from(wire_id(id));
        let fallen = Position { x: 0., y: 0. };
        let tick = room.world.tick;
        room.world.entities.set_position(index, fallen);
        room.world.entities.set_hp(index, 0.);
        room.world.entities.set_respawn(index, tick + 7);
        let _ = room.world.take_actor_deltas();
        room.scene_views[0].mirror.observe_flush(
            &[
                Message::position(wire_id(id), fallen.x, fallen.y),
                Message::actor_death(actor, 1500),
                ActorDeadBody { actor }.encode_padded(),
            ],
            tick,
        );
        let approach = room
            .tick_capturing_events()
            .into_iter()
            .find_map(|ev| match ev {
                Event::Lifecycle(LifecycleEvent::RespawnApproach { id: who, home, .. })
                    if who == id =>
                {
                    Some(home)
                }
                _ => None,
            })
            .unwrap();
        assert!(!room.world.sees_position(viewer, approach));
        assert_eq!(room.world.entities.hp(index), 0.);
        assert_eq!(room.world.entities.position(index), fallen);
        let mirror = &room.scene_views[0].mirror;
        assert!(mirror.can_emit_respawn(id));
        assert_eq!(mirror.get(id).unwrap().last_known_pos, approach);
        for _ in 0..6 {
            room.tick();
        }
        // c65272bb: all six enemy revivals use a single 0409/1, no ARAL
        // correction, and exactly the same zero-height coordinates in 0432.
        let frames: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .filter(|m| {
                matches!(
                    m.known_opcode(),
                    Some(Opcode::TeleportTo | Opcode::MoveToCorrection | Opcode::ActorRespawn)
                ) && m.body.starts_with(&actor.to_be_bytes())
            })
            .collect();
        assert_eq!(frames.len(), 2);
        assert!(frames[0].is(Opcode::TeleportTo));
        let (landing, _) = TeleportToBody::read_with_padding(&frames[0].body).unwrap();
        assert_eq!(landing.flag, 1);
        assert_eq!(landing.position, [approach.x, 0., approach.y]);
        assert!(frames[1].is(Opcode::ActorRespawn));
        assert_eq!(
            ActorRespawnBody::read_padded_zero(&frames[1].body)
                .unwrap()
                .position,
            landing.position
        );
        assert!(!room.scene_views[0].mirror.can_emit_respawn(id));
    }
}
