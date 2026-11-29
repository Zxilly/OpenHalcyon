use crate::Room;
use crate::replication::messages::wire_id;
#[cfg(test)]
use crate::transport;
use halcyon_data::EntityTemplate;
use halcyon_protocol::Message;
use halcyon_sim::LifecycleEvent;
use halcyon_sim::{Event, Kind, World};

const NONE: u32 = u32::MAX;
const FIRST_WAVE: u32 = 0x140b_e4b6;
const BLITZ_MATCH_START: u32 = halcyon_protocol::AnnouncementKey::BLITZ_MATCH_START_WIRE;
const FIRST_BLOOD: u32 = 0x4648_2c5d;

#[derive(Default)]
pub(crate) struct Announcements {
    wave_started: bool,
    hero_died: bool,
}

impl Announcements {
    fn events(&mut self, world: &World, events: &[Event]) -> Vec<Message> {
        let mut out = Vec::new();
        let hero_count = world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Hero)
            .count()
            .clamp(1, 10) as u32;
        let prep_ticks = world
            .blitz_state()
            .map(|state| state.variant.prep_ticks())
            .or_else(|| {
                world
                    .is_5v5_enabled()
                    .then_some(crate::modes::scene::spawn_stage::FIVE_LANE_PREP_TICKS)
            });
        // Official Blitz (`seat-0-game.down.tsv`, `#339`): zero `0x0435` during `def=255`
        // shopping delay; emit `BlitzMatchStart` (`0xc109_1f9b`) right when `def=255` unlocks.
        if world.blitz_state().is_some()
            && !self.wave_started
            && prep_ticks.is_some_and(|end| world.tick >= end)
        {
            self.wave_started = true;
            append(&mut out, BLITZ_MATCH_START, None, hero_count);
        }
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Spawn { id })
                    if !self.wave_started
                        && world.blitz_state().is_none()
                        && prep_ticks.is_none_or(|end| world.tick >= end) =>
                {
                    if world.entities.iter().any(|e| {
                        e.id == id
                            && e.kind == Kind::Minion
                            && matches!(
                                EntityTemplate::from_raw(e.type_id),
                                Some(
                                    EntityTemplate::TankMinion
                                        | EntityTemplate::LeadMinion
                                        | EntityTemplate::RangedMinion
                                        | EntityTemplate::MinionMelee5v5
                                        | EntityTemplate::MinionRange5v5
                                        | EntityTemplate::MinionSiege5v5
                                        | EntityTemplate::MinionCaptain5v5
                                )
                            )
                    }) {
                        self.wave_started = true;
                        append(&mut out, FIRST_WAVE, None, hero_count);
                    }
                }
                Event::Lifecycle(LifecycleEvent::Death {
                    id: victim @ 1..=10,
                    killer,
                }) if !self.hero_died
                    && world
                        .entities
                        .gameplay_index(victim)
                        .is_some_and(|i| world.entities[i].kind == Kind::Hero) =>
                {
                    self.hero_died = true;
                    if (1..=10).contains(&killer)
                        && world
                            .entities
                            .gameplay_index(killer)
                            .is_some_and(|i| world.entities[i].kind == Kind::Hero)
                    {
                        append(
                            &mut out,
                            FIRST_BLOOD,
                            Some(u32::from(wire_id(killer))),
                            hero_count,
                        );
                    }
                }
                _ => {}
            }
        }
        out
    }
}

fn append(out: &mut Vec<Message>, key: u32, killer: Option<u32>, hero_count: u32) {
    let wire_key = halcyon_protocol::AnnouncementKey::from_wire(key);
    for recipient in (1500..(1500 + hero_count)).rev().chain([NONE]) {
        out.push(
            halcyon_protocol::AnnouncementBody {
                recipient,
                subject: killer.unwrap_or(recipient),
                key: wire_key,
                arg: if killer.is_some() { 125 } else { NONE },
                param1: NONE,
                param2: NONE,
            }
            .encode(),
        );
    }
}

pub(crate) fn recordable(body: &[u8]) -> bool {
    let Ok(packet) = halcyon_protocol::AnnouncementBody::read_exact(body) else {
        return false;
    };
    (packet.recipient == NONE || (1500..=1509).contains(&packet.recipient))
        && [packet.param1, packet.param2] == [NONE; 2]
        && match packet.key.to_wire() {
            FIRST_WAVE | BLITZ_MATCH_START => {
                packet.subject == packet.recipient && packet.arg == NONE
            }
            FIRST_BLOOD => (1500..=1509).contains(&packet.subject) && packet.arg == 125,
            _ => false,
        }
}

/// Collects room-wide `0x0435 MakeAnnouncement` frames into Phase 5 of each active seat's
/// `SeatTickFrame` (and publishes to observers) across all modes.
pub(crate) fn collect_into_frames(
    room: &mut Room,
    events: &[Event],
    seat_frames: &mut [crate::replication::SeatTickFrame],
) {
    let out = room.aral_announcements.events(&room.world, events);
    if out.is_empty() {
        return;
    }
    room.publish_observers(&out);
    for (seat_idx, seat) in room.seats.iter().enumerate() {
        let ready =
            seat.peers[1].is_some() || (seat.world_actor_written && seat.preamble.confirmed());
        if ready
            && seat.gameplay_peer().is_some()
            && let Some(frame) = seat_frames.get_mut(seat_idx)
        {
            frame.phase5_cleanup_clock.extend(out.iter().cloned());
        }
    }
}

#[cfg(test)]
pub(crate) fn publish(room: &mut Room, events: &[Event]) {
    let out = room.aral_announcements.events(&room.world, events);
    if out.is_empty() {
        return;
    }
    room.publish_observers(&out);
    let batch = transport::TeamBatch::new(out);
    for seat in &room.seats {
        if seat.world_actor_written
            && seat.preamble.confirmed()
            && seat.peers[1].is_none()
            && let Some(peer) = &seat.peers[0]
        {
            peer.send(transport::Delivery::Team(batch.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use halcyon_sim::LifecycleEvent;

    use super::*;

    #[tokio::test]
    async fn registered_native_seats_share_the_batch_and_rejoin_skips_past_events() {
        use crate::{Peer, host::manager::Rooms};
        use halcyon_types::{MatchHost, Reservation};
        use tokio::sync::{mpsc, watch};
        use uuid::Uuid;

        let host = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        host.reserve(Reservation {
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![],
            talent_levels: vec![],
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap();
        let shared = host.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let mut readers = Vec::new();
        for (i, seat) in room.seats.iter_mut().enumerate() {
            let actor = 1500 + i as u32;
            let mut enter = actor.to_be_bytes().to_vec();
            enter.extend([1, 0]);
            for msg in [
                Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
                Message::known(crate::Opcode::ConfirmSceneOwner, enter),
                Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            ] {
                seat.preamble.observe(&msg, actor);
            }
            seat.world_actor_written = i < 2;
            let (tx, rx) = mpsc::channel(4);
            seat.peers[0] = Some(Peer {
                generation: i as u64 + 1,
                tx,
                stalled: watch::channel(false).0,
            });
            readers.push(rx);
        }
        let death = [Event::Lifecycle(LifecycleEvent::Death { id: 3, killer: 6 })];
        publish(&mut room, &death);
        let (transport::Delivery::Team(a), transport::Delivery::Team(b)) = (
            readers[0].try_recv().unwrap(),
            readers[1].try_recv().unwrap(),
        ) else {
            panic!("expected shared announcement");
        };
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert!(readers[2..].iter_mut().all(|rx| rx.try_recv().is_err()));
        room.seats[2].world_actor_written = true;
        publish(&mut room, &death);
        assert!(readers.iter_mut().all(|rx| rx.try_recv().is_err()));
    }

    #[test]
    fn first_wave_and_hero_kill_follow_actual_events_once_per_room() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let mut state = Announcements::default();
        for _ in 1..15 * halcyon_sim::TICK_HZ {
            let events = world.step();
            assert!(state.events(&world, &events).is_empty());
        }
        let spawn = world.step();
        let wave = state.events(&world, &spawn);
        assert_eq!(wave.len(), 7);
        for (row, recipient) in wave.iter().zip((1500u32..=1505).rev().chain([NONE])) {
            assert!(recordable(&row.body));
            assert_eq!(&row.body[..4], &recipient.to_be_bytes());
            assert_eq!(&row.body[..4], &row.body[4..8]);
        }
        assert!(state.events(&world, &spawn).is_empty());
        let death = Event::Lifecycle(LifecycleEvent::Death { id: 5, killer: 2 });
        let first = state.events(&world, std::slice::from_ref(&death));
        assert_eq!(first.len(), 7);
        assert!(
            first
                .iter()
                .all(|m| recordable(&m.body) && m.body[4..8] == 1501u32.to_be_bytes())
        );
        assert!(
            state
                .events(&world, std::slice::from_ref(&death))
                .is_empty()
        );
        let mut other = Announcements::default();
        assert!(
            other
                .events(
                    &world,
                    &[
                        Event::Lifecycle(LifecycleEvent::Death { id: 1, killer: 502 }),
                        death
                    ]
                )
                .is_empty()
        );
    }

    #[test]
    fn blitz_suppresses_early_wave_announcement_and_emits_match_start_at_unlock() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut state = Announcements::default();
        // First Blitz minion wave spawns at t=5s while `def=255` prep is still active:
        // must emit ZERO `0x0435` announcements during prep (`#339`).
        for _ in 1..halcyon_sim::map_blitz::BLITZ_PREP_TICKS {
            let events = world.step();
            assert!(
                state.events(&world, &events).is_empty(),
                "Blitz must not emit 0x0435 during prep tick {}",
                world.tick
            );
        }
        // At `tick == BLITZ_PREP_TICKS` (15.0s), emit 7x `BlitzMatchStart` (`0xc109_1f9b`).
        let unlock_events = world.step();
        let announced = state.events(&world, &unlock_events);
        assert_eq!(announced.len(), 7);
        for (row, recipient) in announced.iter().zip((1500u32..=1505).rev().chain([NONE])) {
            assert!(recordable(&row.body));
            let body = halcyon_protocol::AnnouncementBody::read_exact(&row.body).unwrap();
            assert_eq!(body.recipient, recipient);
            assert_eq!(body.subject, recipient);
            assert_eq!(body.key, halcyon_protocol::AnnouncementKey::BlitzMatchStart);
        }
        assert!(state.events(&world, &unlock_events).is_empty());
    }
}
