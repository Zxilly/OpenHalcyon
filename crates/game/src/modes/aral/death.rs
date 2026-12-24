//! Finish a witnessed death across ARAL and 5v5/3v3/Blitz after the presentation delay.

use crate::abilities::hero_wire::inara;
use crate::replication::{
    Batch, SeatTickFrame,
    messages::{hero_respawn_height, spawn_stage_height, wire_id},
    slots::tower_aggro::View,
};
use crate::{Message, Room, Seat, transport};
use halcyon_protocol::{
    ActorDeadBody, BuffApplication, BuffDefinition, BuffPrefix, DestroyEntityBody,
};
use halcyon_sim::LifecycleEvent;
use halcyon_sim::{Event, Kind, World};
use tokio::sync::mpsc;

const MAX_SEATS: usize = 10;
const HERO_CORPSE_TICKS: u64 = 18 * halcyon_sim::TICK_HZ / 10;
const MINION_CORPSE_TICKS: u64 = 38 * halcyon_sim::TICK_HZ / 10;
/// Binary16 -1.0, the native duration of an effect without a timeout.
const PERMANENT_DURATION_BITS: u16 = 0xbc00;
/// Two instances per wire actor, separate from the Recall range at `0x31_0000`.
/// Every receiver derives the same pair, so no allocation is shared with seats.
const CRYSTAL_DEATH_BUFF_INSTANCE_BASE: u32 = 0x32_0000;

pub(crate) struct Pending {
    id: u32,
    minion: bool,
    reveal: Option<Message>,
    after_death: Batch,
    /// Celeste's own effect, sent once her death counters are written.
    after_counters: Option<Message>,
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
        // 8033dd36 #42452..42465: 0430, 043E/61, 0433, the death counters, then
        // 043E/537 with the instance allocated just before the reveal's.
        let after_counters = (!minion && is_celeste(&room.world, id))
            .then(|| {
                permanent_self_buff(
                    u32::from(wire_id(id)),
                    room.allocate_combat_buff_instance(),
                    BuffDefinition::CelesteDeathVfx,
                )
            })
            .flatten();
        // ARAL and all six Rise deaths in c65272bb have a fresh 043E/61
        // immediately before the timer (ARAL) or the death counter (Rise).
        let reveal = if (legacy || room.world.is_5v5_enabled()) && !minion {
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
                        ..
                    }) if source == id => Some(crate::abilities::cooldowns::sigil(source, seconds)),
                    _ => None,
                })
            })
            .flatten();
        let mut after_death = Vec::new();
        if !minion {
            room.ability_wire
                .take_death_attributes(id, &mut after_death);
        }
        after_death.extend(cooldown);
        let delay = if minion {
            room.ability_wire
                .treant_cleanup_delay(id)
                .unwrap_or(MINION_CORPSE_TICKS)
        } else {
            HERO_CORPSE_TICKS
        };
        room.dead_actors.push(Pending {
            id,
            after_death,
            after_counters,
            reveal,
            minion,
            due: room.world.tick + delay,
            generations,
            teams,
            observers,
        });
    }
}

fn is_celeste(world: &World, id: u32) -> bool {
    world.entities.gameplay_index(id).is_some_and(|index| {
        world.entities[index].type_id == halcyon_data::EntityTemplate::Celeste.as_raw()
    })
}

/// Build a self-applied effect that stays until its actor is removed.
fn permanent_self_buff(actor: u32, instance: u32, definition: BuffDefinition) -> Option<Message> {
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            duration_bits: PERMANENT_DURATION_BITS,
            instance,
            definition: definition.as_raw(),
        },
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .ok()
}

/// ff8a37e1 #98493..98497: 0452, 0430, then 043E/61 and 043E/17 on the crystal.
/// Its reveal has the higher instance although it is sent first.
fn crystal_death_buffs(id: u32) -> impl Iterator<Item = Message> {
    let actor = wire_id(id);
    let camera = CRYSTAL_DEATH_BUFF_INSTANCE_BASE + u32::from(actor) * 2;
    let declared = actor != u16::MAX;
    [
        declared
            .then(|| {
                crate::replication::attack_reveal_buff_message(
                    id,
                    camera + 1,
                    BuffDefinition::Revealed,
                )
            })
            .flatten(),
        declared
            .then(|| permanent_self_buff(u32::from(actor), camera, BuffDefinition::AttachCamera))
            .flatten(),
    ]
    .into_iter()
    .flatten()
}

/// Share a live hero's death reveal with observers, without creating it on reconnect.
/// A shattered Vain Crystal instead reveals itself and attaches the match-end camera.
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
    if world
        .entities
        .gameplay_index(id)
        .is_some_and(|index| world.entities[index].kind == Kind::Crystal)
    {
        batch.splice(start + 1..start + 1, crystal_death_buffs(id));
        return;
    }
    let death = pending.iter().rev().find(|d| d.id == id);
    let mut next = start + 1;
    if let Some(death) = death {
        batch.splice(next..next, death.after_death.iter().cloned());
        next += death.after_death.len();
    }
    let reveal = death.and_then(|d| d.reveal.as_ref());
    if let Some(message) = reveal {
        batch.insert(next, message.clone());
    }
    let before = batch.len();
    crate::replication::messages::append_respawn_timer(batch, world, id);
    if reveal.is_some() && !world.is_5v5_enabled() && batch.len() != before {
        // Outside Rise the timer directly follows the reveal.
        batch[next + 1..].rotate_right(1);
    }
    batch.extend(death.and_then(|d| d.after_counters.clone()));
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

/// c65272bb #24790..24791, #24841..24842. Finish every declared
/// TreantObserver before its center, then remove both in that same order.
fn cleanup(actor: u32, minion: bool, linked: &[inara::Observer], view: Option<&View>) -> Batch {
    let actors = linked
        .iter()
        .filter_map(|child| child.declared_actor(view?))
        .chain(std::iter::once(actor));
    let mut out = Vec::with_capacity((linked.len() + 1) * 2);
    out.extend(
        actors
            .clone()
            .map(|actor| ActorDeadBody { actor }.encode_padded()),
    );
    if minion {
        out.extend(actors.map(|actor| DestroyEntityBody { actor }.encode_padded()));
    }
    out
}

/// During a running tick the frame flush updates each receiving mirror.
/// The ending phase has no simulation frame, so it sends the same records directly.
pub(crate) fn collect_flush_into_frames(
    room: &mut Room,
    now: u64,
    seat_frames: &mut [SeatTickFrame],
) {
    flush_due(room, now, Some(seat_frames));
}

pub(crate) fn flush(room: &mut Room, now: u64) {
    flush_due(room, now, None);
}

fn flush_due(room: &mut Room, now: u64, mut seat_frames: Option<&mut [SeatTickFrame]>) {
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
        let linked = room.ability_wire.retire_treant_observers(death.id, now);
        let project = |view: Option<&View>| cleanup(actor, death.minion, &linked, view);
        if death.minion {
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
            room.publish_witnessed_death(
                &death.observers,
                death.minion.then_some(death.id),
                project,
            );
        }
        for (index, (seat, gen_at_death)) in room.seats.iter().zip(death.generations).enumerate() {
            if let Some(peer) = seat.gameplay_peer()
                && Some(peer.generation) == gen_at_death
            {
                let mut view = room.scene_views.get_mut(index);
                let out = project(view.as_deref());
                if let Some(frames) = &mut seat_frames {
                    let Some(frame) = frames.get_mut(index) else {
                        continue;
                    };
                    frame.phase5_cleanup_clock.extend(out);
                } else {
                    if let Some(view) = view.as_deref_mut() {
                        view.mirror.observe_batch(&out, room.world.tick);
                    }
                    peer.send(transport::Delivery::Team(transport::TeamBatch::new(out)));
                }
                if !legacy
                    && death.minion
                    && let Some(view) = view
                {
                    view.release_effect(death.id);
                }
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
                // A running scene queues its snapshot before the next tick.
                // Between 0471 and 046D it already receives the matching 0432.
                seat.control_events_ready()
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
    async fn solo_rise_reveals_the_fallen_hero_before_counting_the_death() {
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
        let tick = room.world.tick;
        room.world.entities.set_hp(index, 0.);
        room.world.entities.set_respawn(index, tick + 120);
        let _ = room.world.take_actor_deltas();
        // c65272bb, 43.044s. Actor IDs differ from the dense Solo seat
        // mapping, while the instance and compact payload below are literal.
        room.next_combat_buff_instance = 0x23a7.into();
        let events = [Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 })];
        schedule(&mut room, &events);
        room.replicate(&events);
        let out: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(transport::Delivery::into_records)
            .filter(|m| m.body.starts_with(&actor.to_be_bytes()))
            .collect();
        let start = out.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
        let reveal = &out[start + 1];
        assert!(reveal.is(Opcode::ApplyBuffCompact));
        assert_eq!(reveal.body[4..8], actor.to_be_bytes());
        assert_eq!(
            reveal.body[8..],
            [0x40, 0x66, 0, 0, 0x23, 0xa7, 0, 0x3d, 0, 0, 0, 0, 0, 0]
        );
        assert!(out[start + 2].is(Opcode::ModifyActorAttribute));
        assert_eq!(out[start + 2].body[12], 42);
        assert_eq!(out.iter().filter(|m| *m == reveal).count(), 1);
        let mut reconnect = Vec::new();
        crate::replication::messages::append_dead_hero_reconnect_state(
            &mut reconnect,
            &room.world,
            id,
        );
        assert!(reconnect.iter().all(|m| !m.is(Opcode::ApplyBuffCompact)));
    }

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
