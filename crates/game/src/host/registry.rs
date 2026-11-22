use std::collections::HashMap;
use uuid::Uuid;

use crate::Shared;

/// Match-ID-keyed registry of active and recently ended rooms.
#[derive(Default)]
pub(crate) struct RoomRegistry {
    rooms: HashMap<Uuid, Shared>,
}

impl RoomRegistry {
    pub(super) fn get(&self, id: &Uuid) -> Option<&Shared> {
        self.rooms.get(id)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Shared> {
        self.rooms.values()
    }

    pub(super) fn handles(&self) -> Vec<Shared> {
        self.values().cloned().collect()
    }

    pub(super) fn insert(&mut self, id: Uuid, room: Shared) {
        assert!(!self.rooms.contains_key(&id), "duplicate room identity");
        self.rooms.insert(id, room);
    }

    pub(super) fn remove(&mut self, id: &Uuid) {
        self.rooms.remove(id);
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Shared) -> bool) {
        self.rooms.retain(|_, room| keep(room));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rooms;
    use halcyon_types::{HostError, MatchHost, Reservation};
    use std::sync::Arc;

    fn solo(id: Uuid, player: Uuid) -> Reservation {
        Reservation {
            match_id: id,
            players: vec![player],
            mode: halcyon_protocol::ce::KnownQueue::SoloBots.as_str().into(),
            teams: vec![],
            talent_levels: vec![],
            difficulty: None,
        }
    }

    #[tokio::test]
    async fn capacity_and_stable_room_handles_survive_entity_reuse() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let (first, second, player) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let staged = rooms.prepare(solo(first, player)).unwrap();
        let handle = rooms.room(first).unwrap();
        assert_eq!(
            rooms.prepare(solo(first, player)).unwrap().address,
            staged.address
        );
        assert_eq!(rooms.hosting_counts(), (1, 0, 0, 10));
        assert!(matches!(
            rooms.prepare(solo(second, player)),
            Err(HostError::HostUnavailable)
        ));
        rooms.discard(first).unwrap();
        assert!(*handle.lock().unwrap().stop.borrow());
        assert!(rooms.room(first).is_none());
        assert_eq!(rooms.hosting_counts(), (0, 0, 0, 0));

        let hosted = rooms.reserve(solo(second, player)).unwrap();
        let replacement = rooms.room(second).unwrap();
        assert!(!Arc::ptr_eq(&handle, &replacement));
        assert_eq!(
            rooms.reserve(solo(second, player)).unwrap().address,
            hosted.address
        );
        assert!(rooms.room(first).is_none());
        assert_eq!(rooms.hosting_counts(), (1, 1, 9, 0));
    }
}
