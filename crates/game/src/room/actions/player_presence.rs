use crate::Message;
use crate::host::admin_views::RoomPhase;
use crate::replication::{Batch, messages::wire_id};
use crate::room::{Peer, Room, Seat};
use crate::transport::Delivery;
use halcyon_protocol::{ActorFlagChange, ActorFlags};

#[derive(Default)]
pub(crate) struct Presence {
    world_channels: [bool; 2],
    absence: Absence,
    ever_deserted: bool,
}

impl Presence {
    pub(crate) fn is_deserter(&self) -> bool {
        self.ever_deserted || matches!(self.absence, Absence::Deserter)
    }

    pub(crate) fn is_absent(&self) -> bool {
        !matches!(self.absence, Absence::Present)
    }
}

#[derive(Clone, Copy, Default)]
enum Absence {
    #[default]
    Present,
    Afk {
        since: u64,
    },
    Deserter,
}

const DESERTER_TICKS: u64 = 5 * 60 * halcyon_sim::TICK_HZ;

impl Seat {
    pub(super) fn presence_peer(&self) -> Option<&Peer> {
        (0..2).rev().find_map(|ch| {
            self.peers[ch]
                .as_ref()
                .filter(|_| self.presence.world_channels[ch])
        })
    }
}

impl Room {
    fn presence_message(&self, seat: usize, change: ActorFlagChange) -> Message {
        ActorFlags::new(wire_id(self.world.entities[seat].id).into(), change).to_message()
    }

    pub(crate) fn absent_players(&self) -> Batch {
        let mut batch = Batch::new();
        for (i, seat) in self.seats.iter().enumerate() {
            if matches!(seat.presence.absence, Absence::Present) {
                continue;
            }
            batch.push(self.presence_message(i, ActorFlagChange::Afk));
            if matches!(seat.presence.absence, Absence::Deserter) {
                batch.push(self.presence_message(i, ActorFlagChange::Deserter));
            }
        }
        batch
    }

    /// Called after a running world advances on the simulation clock.
    pub(crate) fn advance_absences(&mut self) {
        for i in 0..self.seats.len() {
            let presence = &mut self.seats[i].presence;
            if let Absence::Afk { since } = presence.absence
                && self.world.tick.saturating_sub(since) >= DESERTER_TICKS
            {
                presence.absence = Absence::Deserter;
                presence.ever_deserted = true;
                self.announce_presence(i, ActorFlagChange::Deserter);
            }
        }
    }

    /// The scoreboard addresses roster seats, including dead or out-of-sight heroes.
    fn announce_presence(&mut self, seat: usize, change: ActorFlagChange) {
        let message = self.presence_message(seat, change);
        for (i, recipient) in self.seats.iter().enumerate() {
            if i != seat
                && let Some(peer) = recipient.presence_peer()
            {
                peer.send(Delivery::Private(vec![message.clone()]));
            }
        }
        self.publish_observers(std::slice::from_ref(&message));
    }

    pub(crate) fn world_connected(&mut self, seat: usize, channel: usize) {
        let presence = &mut self.seats[seat].presence;
        presence.world_channels[channel] = true;
        if !matches!(std::mem::take(&mut presence.absence), Absence::Present)
            && self.phase == RoomPhase::Running
        {
            self.announce_presence(seat, ActorFlagChange::Reconnected);
            self.surrender_presence(seat, false);
        }
        let snapshot = self.absent_players();
        if !snapshot.is_empty()
            && let Some(peer) = &self.seats[seat].peers[channel]
        {
            peer.send(Delivery::Private(snapshot));
        }
    }

    pub(crate) fn world_disconnected(&mut self, seat: usize, channel: usize) {
        let track = self.tracks_absences();
        let presence = &mut self.seats[seat].presence;
        if std::mem::take(&mut presence.world_channels[channel])
            && track
            && self.phase == RoomPhase::Running
            && !presence.world_channels.contains(&true)
        {
            presence.absence = Absence::Afk {
                since: self.world.tick,
            };
            self.announce_presence(seat, ActorFlagChange::Afk);
            self.surrender_presence(seat, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Peer;
    use crate::host::manager::Rooms;
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[tokio::test]
    async fn competitive_running_ticks_promote_absent_players_while_practice_skips_afk() {
        for (mode, count, expected) in [
            ("casual_aral", 6, true),
            ("ranked", 6, true),
            ("5v5_pvp_casual", 10, true),
            ("blitz_3v3", 6, true),
            ("5v5_practice", 1, false),
        ] {
            let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
            let id = Uuid::new_v4();
            rooms
                .reserve(Reservation {
                    match_id: id,
                    players: (0..count).map(|_| Uuid::new_v4()).collect(),
                    teams: vec![],
                    mode: mode.into(),
                    talent_levels: vec![],
                    difficulty: None,
                })
                .unwrap();
            let shared = rooms.room(id).unwrap();
            let mut room = shared.lock().unwrap();
            room.phase = RoomPhase::Running;
            room.world_connected(0, 0);
            room.world_disconnected(0, 0);
            room.world.tick = DESERTER_TICKS - 1;
            room.tick();
            assert_eq!(room.world.tick, DESERTER_TICKS);
            assert_eq!(
                room.absent_players()
                    .iter()
                    .any(|m| m.is(crate::Opcode::PlayerDeserter)),
                expected
            );
        }
    }

    #[tokio::test]
    async fn last_world_close_sets_afk_and_only_a_restored_world_clears_it() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: Vec::new(),
                mode: "casual_aral".into(),
                talent_levels: Vec::new(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase = RoomPhase::Running;
        let attach = |room: &mut Room, seat: usize, ch: usize, generation: u64| {
            let (tx, rx) = mpsc::channel(8);
            room.seats[seat].peers[ch] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation,
                tx,
                stalled: watch::channel(false).0,
            });
            rx
        };
        let mut witness = attach(&mut room, 1, 0, 1);
        room.world_connected(1, 0);
        let _control = attach(&mut room, 0, 0, 2);
        let _data = attach(&mut room, 0, 1, 3);
        room.world_connected(0, 0);
        room.world_connected(0, 1);
        room.detach(0, 1, 3);
        room.detach(0, 0, 0);
        assert!(witness.try_recv().is_err());
        room.detach(0, 0, 2);
        let read = |rx: &mut mpsc::Receiver<Delivery>| {
            let Delivery::Private(batch) = rx.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(batch.len(), 1);
            let flags = batch[0].actor_flags().unwrap();
            assert_eq!(flags.actor, 1500);
            flags.change
        };
        assert_eq!(read(&mut witness), ActorFlagChange::Afk);
        let mut late = attach(&mut room, 2, 0, 4);
        room.world_connected(2, 0);
        assert_eq!(read(&mut late), ActorFlagChange::Afk);
        room.world.tick = DESERTER_TICKS - 1;
        room.advance_absences();
        assert!(witness.try_recv().is_err());
        room.world.tick += 1;
        room.advance_absences();
        assert_eq!(read(&mut witness), ActorFlagChange::Deserter);
        assert_eq!(read(&mut late), ActorFlagChange::Deserter);
        room.advance_absences();
        assert!(witness.try_recv().is_err());
        let mut later = attach(&mut room, 3, 0, 6);
        room.world_connected(3, 0);
        let Delivery::Private(batch) = later.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            batch
                .iter()
                .map(|m| m.actor_flags().unwrap().change)
                .collect::<Vec<_>>(),
            [ActorFlagChange::Afk, ActorFlagChange::Deserter]
        );
        let _fresh = attach(&mut room, 0, 0, 5);
        room.detach(0, 0, 2);
        assert!(witness.try_recv().is_err());
        room.world_connected(0, 0);
        assert_eq!(read(&mut witness), ActorFlagChange::Reconnected);
        assert_eq!(read(&mut late), ActorFlagChange::Reconnected);
        assert!(room.absent_players().is_empty());
        room.world_connected(0, 0);
        assert!(witness.try_recv().is_err());
        room.detach(0, 0, 5);
        assert_eq!(read(&mut witness), ActorFlagChange::Afk);
        room.world.tick += DESERTER_TICKS - 1;
        room.advance_absences();
        assert!(witness.try_recv().is_err());
    }
}
