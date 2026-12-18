use super::*;
use crate::host::manager::Shared;
use crate::transport::Delivery;
use crate::{Opcode, Peer, Rooms};
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub(super) fn room_with_six_seats() -> Shared {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: KnownQueue::CasualAral.as_str().into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            difficulty: None,
            talent_levels: vec![],
        })
        .unwrap();
    rooms.room(id).unwrap()
}

pub(super) fn connect(room: &mut Room, seat: usize) -> mpsc::Receiver<Delivery> {
    let (tx, rx) = mpsc::channel(64);
    let actor = u32::from(messages::wire_id(room.world.entities[seat].id));
    for request in [
        crate::Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        halcyon_protocol::ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
        crate::Message::known(Opcode::SceneReadyConfirm, [0; 6]),
    ] {
        room.seats[seat].preamble.observe(&request, actor);
    }
    assert!(room.seats[seat].preamble.confirmed());
    room.seats[seat].world_actor_written = true;
    room.seats[seat].peers[0] = Some(Peer {
        generation: 1,
        tx,
        stalled: watch::channel(false).0,
    });
    rx
}

#[tokio::test]
async fn aral_crystal_and_surrender_keep_different_credit_rules_until_the_final_result() {
    use halcyon_protocol::{
        AttributeChange, EndMatchBody, EndMatchReason, ResourceChange, SurrenderVote,
    };
    use halcyon_sim::{Command, Kind, Position, TICK_HZ};

    for surrender in [false, true] {
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        let mut clients: Vec<_> = (0..6).map(|seat| connect(&mut room, seat)).collect();
        let mut received: [Vec<Message>; 6] = Default::default();
        let mut drain = |received: &mut [Vec<Message>; 6]| {
            for (rx, records) in clients.iter_mut().zip(received) {
                records.extend(
                    std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records),
                );
            }
        };
        room.world.tick = 308 * TICK_HZ;
        // Team 1's crystal is vulnerable, but a projectile after the vote
        // must not turn a passed surrender into a shatter.
        let mut crystal = None;
        for i in 6..room.world.entities.len() {
            let e = &room.world.entities[i];
            if e.team == 1 {
                match e.kind {
                    Kind::Tower => {
                        room.world.entities.set_hp(i, 0.);
                    }
                    Kind::Crystal => {
                        crystal = Some(i);
                    }
                    _ => {}
                }
            }
        }
        let crystal = crystal.unwrap();
        let target = room.world.entities[crystal].id;
        let position = room.world.entities.position(crystal);
        room.world.entities.set_hp(crystal, 0.1);
        room.world.entities.set_position(0, position);
        room.world.command(1, Command::Attack(target)).unwrap();
        room.world.entities.set_position(1, Position::default());
        room.world
            .entities
            .set_position(3, Position { x: 1., y: 0. });
        if surrender {
            for seat in 3..6 {
                room.vote_surrender(seat, SurrenderVote::Yes.raw());
            }
        } else {
            for _ in 0..TICK_HZ {
                room.tick();
                drain(&mut received);
                if room.phase == crate::RoomPhase::Ending {
                    break;
                }
            }
        }
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert_eq!(room.world.pending_aral_winner(), Some(0));
        assert!(!room.accepts_gameplay_input());
        let start = room.world.tick;
        // ARAL 06/07 and 01/02: attacks still resolve. 0430, 0433
        // and 041D/8 survive both paths. Only the vote pays a bounty.
        room.world.entities.set_hp(3, 0.1);
        room.world.command(2, Command::Attack(4)).unwrap();
        let delay = if surrender { 15 } else { 6 } * TICK_HZ;
        for tick in 1..=delay {
            assert!(!*room.stop.borrow());
            room.tick();
            assert_eq!(room.world.tick, start + tick);
            drain(&mut received);
        }
        assert!(*room.stop.borrow());
        assert_eq!(room.world.winner, Some(0));
        assert_eq!(room.world.entities.hp(crystal) > 0., surrender);
        let scored = u32::from(surrender);
        assert_eq!(
            room.world
                .player_score(2)
                .unwrap()
                .combat_counters
                .kill_streak,
            scored
        );
        assert_eq!(
            room.world
                .player_score(4)
                .unwrap()
                .combat_counters
                .death_streak,
            scored
        );
        assert_eq!(
            room.world
                .player_score(2)
                .unwrap()
                .gold_income
                .last_hit_bounties
                > 0,
            surrender
        );
        room.tick();
        drain(&mut received);
        for (seat, stream) in received.iter().enumerate() {
            let results: Vec<_> = stream
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is(Opcode::EndMatch))
                .collect();
            assert_eq!(results.len(), 1, "seat {seat}");
            let (at, msg) = results[0];
            assert!(stream[at - 1].is(Opcode::PostMatchStats));
            let result = EndMatchBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!(result.team_word, 1);
            assert_eq!(
                result.reason,
                if surrender {
                    EndMatchReason::Surrender
                } else {
                    EndMatchReason::CrystalShattered
                }
            );
            assert_eq!(
                stream
                    .iter()
                    .filter(|m| m.is(Opcode::CrystalShattered))
                    .count(),
                usize::from(!surrender)
            );
        }
        let stream = &received[1];
        for opcode in [
            Opcode::ActorDeath,
            Opcode::ActorRespawnTimer,
            Opcode::ActorDead,
        ] {
            assert!(
                stream
                    .iter()
                    .any(|m| m.is(opcode) && m.body.starts_with(&1503u32.to_be_bytes())),
                "{opcode:?}"
            );
        }
        let counters: Vec<_> = stream
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| {
                matches!(
                    a.index,
                    AttributeChange::HERO_DEATHS_INDEX | AttributeChange::HERO_KILLS_INDEX
                )
            })
            .map(|a| (a.actor, a.index))
            .collect();
        assert_eq!(
            counters,
            if surrender {
                vec![(1503, 42), (1501, 41)]
            } else {
                Vec::new()
            }
        );
        assert!(
            stream
                .iter()
                .filter_map(ResourceChange::read)
                .any(|r| r.actor == 1501 && r.index == 8 && r.value > 2.)
        );
    }
}
