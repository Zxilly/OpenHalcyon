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
