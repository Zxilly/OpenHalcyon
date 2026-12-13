//! The three ARAL previews contain 138 grants across both teams, including
//! all opening ranks of the five other seats before combat. A grant carries
//! the hero's primary selector, not the zero-based skill button.
use crate::abilities::catalog;
use crate::replication::messages::wire_id;
use crate::transport::{Delivery, TeamBatch};
use crate::{Message, Room};
use halcyon_sim::{Event, Kind, ProgressionEvent};

/// Virtual players learn before their actions are submitted for this tick.
/// Human requests reply separately and do not generate Learned events.
pub(in crate::abilities) fn publish(room: &mut Room, events: &[Event]) {
    for event in events {
        let Event::Progression(ProgressionEvent::Learned { source, slot }) = *event else {
            continue;
        };
        let Some(index) = room.world.entities.gameplay_index(source) else {
            continue;
        };
        let hero = &room.world.entities[index];
        if hero.kind != Kind::Hero {
            continue;
        }
        let Some(selector) = catalog::learn_operand(hero.type_id, slot) else {
            continue;
        };
        let grant = Message::ability_learned(wire_id(source).into(), selector.into());
        let mut shared = None;
        for (seat, view) in room.seats.iter().zip(&room.scene_views) {
            if (seat.world_actor_written || seat.peers[1].is_some())
                && view.knows(source)
                && let Some(peer) = seat.gameplay_peer()
            {
                let batch = shared.get_or_insert_with(|| TeamBatch::new(vec![grant.clone()]));
                peer.send(Delivery::Team(batch.clone()));
            }
        }
        room.publish_observer_actor(source, &[grant]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities;
    use crate::{Opcode, Peer, Rooms};
    use halcyon_protocol::{HeroSpawnBody, ce::KnownQueue};
    use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn grant(slot: AbilitySlot) -> Event {
        ProgressionEvent::Learned { source: 5, slot }.into()
    }

    fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect()
    }

    #[tokio::test]
    async fn learned_ranks_reach_declared_aral_seats_once_before_paid_plays() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let match_id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                mode: KnownQueue::CasualAral.as_str().into(),
                teams: vec![0, 0, 1, 0, 1, 1],
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        let mut streams = Vec::new();
        for i in [0, 1, 4] {
            let (tx, rx) = mpsc::channel(64);
            room.seats[i].peers[1] = Some(Peer {
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
            streams.push(rx);
        }
        room.visible[0].clear();
        room.visible[1].insert(5);
        // All 13 distinct templates that actually learned in the previews.
        for (template, operands) in [
            (273, [0, 3, 4]),
            (268, [0, 1, 2]),
            (269, [0, 2, 3]),
            (275, [0, 1, 2]),
            (915, [0, 1, 2]),
            (285, [0, 1, 2]),
            (436, [0, 2, 3]),
            (925, [0, 1, 2]),
            (266, [0, 1, 2]),
            (440, [0, 1, 2]),
            (249, [0, 2, 3]),
            (243, [0, 1, 2]),
            (413, [0, 4, 8]),
        ] {
            room.world.entities[4].type_id = template;
            let spawn = HeroSpawnBody::new(template.into(), 0, 1504, 2, 20).encode();
            for i in [0, 4] {
                room.scene_views[i].declarations(std::slice::from_ref(&spawn));
            }
            for (slot, selector) in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
                .into_iter()
                .zip(operands)
            {
                room.world.tick += 1;
                let events = [grant(slot)];
                abilities::publish_before_impacts(&mut room, &events);
                abilities::publish(&mut room, &events);
                let expected = Message::ability_learned(1504, selector);
                assert_eq!(drain(&mut streams[0]), std::slice::from_ref(&expected));
                assert!(drain(&mut streams[1]).is_empty());
                assert_eq!(drain(&mut streams[2]), [expected]);
            }
        }
        // ff8a37e1 #92746: another C rank uses the same selector again.
        let events = [
            grant(AbilitySlot::C),
            CombatEvent::CastReleased {
                source: 5,
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
                energy_spent: Some(450.),
            }
            .into(),
        ];
        room.world.tick += 1;
        abilities::publish_before_impacts(&mut room, &events);
        abilities::publish(&mut room, &events);
        let batch = drain(&mut streams[2]);
        assert_eq!(batch.len(), 3);
        assert!(batch[0].is(Opcode::GrantAbility));
        let mut grant = batch[0].clone();
        grant.pad_transport_body();
        assert_eq!(
            &grant.body[..],
            &[0, 0, 5, 224, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0]
        );
        assert!(batch[1].is(Opcode::ModifyActorResource));
        assert!(batch[2].is(Opcode::PlayTargetAbility));
        assert_eq!(drain(&mut streams[0]), [batch[0].clone()]);
        assert!(drain(&mut streams[1]).is_empty());
    }
}
