//! Surrender ballots across 3v3, 5v5, Blitz, ARAL, and Solo/Co-op bot modes.
//! Timers run on the authoritative room clock.
use crate::Message;
use crate::replication::messages::wire_id;
use crate::room::Room;
use crate::transport::{Delivery, TeamBatch};
use halcyon_protocol::{
    MAX_SURRENDER_SLOTS,
    ce::{KnownQueue, NativeMode},
};
use halcyon_sim::{Kind, TICK_HZ};

const OPEN: u8 = 1;
const PASSED: u8 = 2;
const FAILED: u8 = 3;
const YES: u8 = 1;
const NO: u8 = 2;

/// Official CFF0 `GameMode_*` (`off=132`) minimum elapsed seconds before surrender opens (`#253`).
const BLITZ_MIN_SURRENDER_SECONDS: u64 = 180;
const ARAL_MIN_SURRENDER_SECONDS: u64 = 300;
const STANDARD_MIN_SURRENDER_SECONDS: u64 = 720;

/// Majority YES votes required to pass a surrender ballot among `active_humans`.
fn required_yes_votes(queue: Option<KnownQueue>, active_humans: u32) -> u32 {
    if active_humans <= 1 {
        return active_humans;
    }
    match queue.map(KnownQueue::mode) {
        Some(NativeMode::Blitz | NativeMode::Aral) => active_humans.min(3),
        Some(
            NativeMode::CasualFold
            | NativeMode::RankedFold
            | NativeMode::Onslaught
            | NativeMode::Rumble,
        ) => match active_humans {
            2 => 2,
            _ => 2,
        },
        _ => match active_humans {
            2 => 2,
            3 => 2,
            4 => 3,
            n => n - 1, // 5v5: 4/5 majority
        },
    }
}

#[derive(Clone, Copy)]
struct BallotRules {
    count: usize,
    human_mask: u16,
    required: u32,
    min_open_tick: u64,
}

#[derive(Default)]
pub(crate) struct Ballot {
    phase: u8,
    count: usize,
    votes: [u8; MAX_SURRENDER_SLOTS],
    deadline: u64,
    retry_at: u64,
}

impl Ballot {
    pub fn passed(&self) -> bool {
        self.phase == PASSED
    }

    fn vote(&mut self, slot: usize, rules: BallotRules, value: u8, now: u64) -> bool {
        let BallotRules {
            count,
            human_mask,
            required,
            min_open_tick,
        } = rules;
        let active_humans = (human_mask & ((1u16 << count) - 1)).count_ones();
        if !(1..=MAX_SURRENDER_SLOTS).contains(&count)
            || slot >= count
            || active_humans == 0
            || required == 0
            || (human_mask & (1 << slot)) == 0
            || !matches!(value, YES | NO)
        {
            return false;
        }
        let required = required.min(active_humans);
        if self.phase == 0 && value == YES && now >= self.retry_at && now >= min_open_tick {
            self.phase = OPEN;
            self.count = count;
            self.votes = [0; MAX_SURRENDER_SLOTS];
            for (idx, slot_vote) in self.votes.iter_mut().enumerate().take(count) {
                if (human_mask & (1 << idx)) == 0 {
                    // Allied AI bots and disconnected/AFK seats never block a surrender vote.
                    *slot_vote = YES;
                }
            }
            self.deadline = now + 30 * TICK_HZ;
            self.retry_at = now + 120 * TICK_HZ;
        }
        if self.phase != OPEN
            || count != self.count
            || now >= self.deadline
            || self.votes[slot] != 0
        {
            return false;
        }
        self.votes[slot] = value;
        let yes_votes = (0..count)
            .filter(|&idx| (human_mask & (1 << idx)) != 0 && self.votes[idx] == YES)
            .count() as u32;
        let no_votes = (0..count)
            .filter(|&idx| (human_mask & (1 << idx)) != 0 && self.votes[idx] == NO)
            .count() as u32;
        if yes_votes >= required {
            self.phase = PASSED;
            self.deadline = now + 15 * TICK_HZ;
        } else if no_votes > active_humans.saturating_sub(required) {
            self.phase = FAILED;
            self.deadline = now + 5 * TICK_HZ;
        }
        true
    }

    fn advance(&mut self, now: u64) -> bool {
        if now < self.deadline {
            return false;
        }
        match self.phase {
            OPEN => {
                self.phase = FAILED;
                self.deadline = now + 5 * TICK_HZ;
            }
            FAILED => {
                self.phase = 0;
                self.deadline = 0;
            }
            _ => return false,
        }
        true
    }
}

struct TeamRoster {
    actors: [u32; MAX_SURRENDER_SLOTS],
    count: usize,
    human_mask: u16,
}

impl TeamRoster {
    fn slot_of(&self, actor_id: u32) -> Option<usize> {
        self.actors[..self.count]
            .iter()
            .position(|&id| id == actor_id)
    }
}

impl Room {
    fn min_surrender_ticks(&self) -> u64 {
        if self.solo_scene() || self.players.len() <= 1 {
            return 0;
        }
        let secs = match self.known_queue.map(KnownQueue::mode) {
            Some(NativeMode::Blitz) => BLITZ_MIN_SURRENDER_SECONDS,
            Some(NativeMode::Aral) => ARAL_MIN_SURRENDER_SECONDS,
            Some(
                NativeMode::CasualFold
                | NativeMode::RankedFold
                | NativeMode::Onslaught
                | NativeMode::Rumble,
            ) => STANDARD_MIN_SURRENDER_SECONDS,
            Some(NativeMode::SoloBots | NativeMode::Practice | NativeMode::Tutorial) => 0,
            _ => STANDARD_MIN_SURRENDER_SECONDS,
        };
        secs * TICK_HZ
    }

    fn voting_team(&self, team: u8) -> Option<TeamRoster> {
        let mut actors = [0u32; MAX_SURRENDER_SLOTS];
        let mut count = 0usize;
        let mut human_mask = 0u16;
        for (seat_idx, entity) in self
            .world
            .entities
            .iter()
            .take(self.picks.len())
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Hero && e.team == team)
        {
            if count >= MAX_SURRENDER_SLOTS {
                return None;
            }
            actors[count] = entity.id;
            let connected_present = self.seats.get(seat_idx).is_some_and(|seat| {
                !seat.presence.is_absent()
                    && seat.gameplay_peer().is_some_and(|peer| !peer.unavailable())
            });
            if !entity.bot && seat_idx < self.players.len() && connected_present {
                human_mask |= 1 << count;
            }
            count += 1;
        }
        (count > 0).then_some(TeamRoster {
            actors,
            count,
            human_mask,
        })
    }

    pub(crate) fn surrender_snapshot(&self, team: u8) -> Option<Message> {
        let ballot = self.surrender.get(usize::from(team))?;
        if ballot.retry_at == 0 {
            return None;
        }
        let roster = self.voting_team(team)?;
        let count = if ballot.count > 0 {
            ballot.count.min(roster.count)
        } else {
            roster.count
        };
        let seconds = |ticks: u64| ticks as f32 / TICK_HZ as f32;
        let cooldown = seconds(ballot.retry_at);
        let wire_actors: [u32; MAX_SURRENDER_SLOTS] = std::array::from_fn(|idx| {
            if idx < count {
                u32::from(wire_id(roster.actors[idx]))
            } else {
                0
            }
        });
        if count == 3
            && wire_actors[..3]
                .iter()
                .all(|&actor| (1500..=1505).contains(&actor))
        {
            Message::aral_surrender_board(
                team + 1,
                ballot.phase,
                seconds(ballot.deadline),
                [wire_actors[0], wire_actors[1], wire_actors[2]],
                [ballot.votes[0], ballot.votes[1], ballot.votes[2]],
                [cooldown; 3],
            )
            .ok()
        } else {
            let cooldowns = [cooldown; MAX_SURRENDER_SLOTS];
            Message::team_surrender_board(
                team + 1,
                ballot.phase,
                seconds(ballot.deadline),
                &wire_actors[..count],
                &ballot.votes[..count],
                &cooldowns[..count],
            )
            .ok()
        }
    }

    fn send_surrender(&self, team: u8) {
        if let Some(message) = self.surrender_snapshot(team) {
            let delivery = TeamBatch::new(vec![message]);
            // The six-player Blitz Pure client capture sends the passed board
            // to both teams, with active and rejected ballots kept team-private.
            let broadcast = self.known_queue == Some(KnownQueue::BlitzPvpPure)
                && self.surrender[usize::from(team)].passed();
            for (seat, hero) in self.seats.iter().zip(&self.world.entities) {
                if (broadcast || hero.team == team)
                    && let Some(peer) = seat.gameplay_peer()
                {
                    peer.send(Delivery::Team(delivery.clone()));
                }
            }
        }
    }

    pub(crate) fn vote_surrender(&mut self, seat: usize, value: u8) {
        if self.world.pending_blitz_surrender().is_some() {
            return;
        }
        let Some(actor) = self.world.entities.get(seat) else {
            return;
        };
        if actor.bot || seat >= self.players.len() {
            return;
        }
        let actor_id = actor.id;
        let team = actor.team;
        let Some(roster) = self.voting_team(team) else {
            return;
        };
        let Some(slot) = roster.slot_of(actor_id) else {
            return;
        };
        let rules = BallotRules {
            count: roster.count,
            human_mask: roster.human_mask,
            required: required_yes_votes(self.known_queue, roster.human_mask.count_ones()),
            min_open_tick: self.min_surrender_ticks(),
        };
        if !self.surrender[usize::from(team)].vote(slot, rules, value, self.world.tick) {
            return;
        }
        self.send_surrender(team);
        if self.surrender[usize::from(team)].passed() {
            if self.known_queue != Some(KnownQueue::BlitzPvpPure)
                || !self.world.begin_blitz_surrender(1 - team)
            {
                self.world.winner = Some(1 - team);
            }
            self.reason = Some(crate::RoomEndReason::Completed);
            self.phase(crate::RoomPhase::Ending);
        }
    }

    pub(crate) fn advance_ballots(&mut self) {
        for team in 0..2 {
            if self.surrender[usize::from(team)].advance(self.world.tick) {
                self.send_surrender(team);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pure_blitz_broadcasts_only_the_passed_surrender_board() {
        use crate::{Opcode, Rooms};
        use halcyon_protocol::{Fields, LiveFields};
        use halcyon_types::{MatchHost, Reservation};
        use tokio::sync::{mpsc, watch};
        use uuid::Uuid;

        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let match_id = Uuid::new_v4();
        let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                match_id,
                players: players.clone(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: "blitz_pvp_pure".into(),
                talent_levels: Vec::new(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        for (seat, &player) in players.iter().enumerate() {
            let (tx, _rx) = mpsc::channel(64);
            room.attach(player, tx, watch::channel(false).0).unwrap();
            room.receive(seat, 0, Message::known(Opcode::DraftLockHero, []))
                .unwrap();
        }
        let mut viewers: Vec<_> = players
            .iter()
            .map(|&player| {
                let (tx, rx) = mpsc::channel(64);
                assert_eq!(
                    room.attach(player, tx, watch::channel(false).0).unwrap().1,
                    1
                );
                rx
            })
            .collect();

        // Surrender is rejected before Blitz's 180s minimum elapsed threshold.
        room.world.tick = BLITZ_MIN_SURRENDER_SECONDS * TICK_HZ - 1;
        room.receive(1, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), None);

        room.world.tick = BLITZ_MIN_SURRENDER_SECONDS * TICK_HZ;
        for (step, voter) in [1, 3, 5].into_iter().enumerate() {
            room.receive(voter, 1, Message::aral_surrender_request())
                .unwrap();
            for (seat, rx) in viewers.iter_mut().enumerate() {
                let boards: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .filter(|msg| msg.is(Opcode::TeamSurrenderStateChanged))
                    .collect();
                assert_eq!(boards.len(), usize::from(seat % 2 == 1 || step == 2));
                for message in boards {
                    let Fields::Live(LiveFields::AralSurrenderBoard(board)) =
                        message.fields().unwrap()
                    else {
                        panic!("expected native three-player board");
                    };
                    assert_eq!(board.wire_team, 2);
                    assert_eq!(board.phase, if step == 2 { PASSED } else { OPEN });
                    assert_eq!(board.actors, [1501, 1503, 1505]);
                    assert_eq!(
                        board.votes.iter().filter(|&&vote| vote == YES).count(),
                        step + 1
                    );
                }
            }
        }
        assert_eq!(room.world.pending_blitz_surrender(), Some(0));
    }

    #[test]
    fn each_seat_votes_once_and_cooldown_survives_closed_ballots() {
        let rules = BallotRules {
            count: 3,
            human_mask: 0b111,
            required: 3,
            min_open_tick: 0,
        };
        let mut ballot = Ballot::default();
        assert!(!ballot.vote(0, rules, NO, 0));
        assert!(!ballot.vote(0, rules, 8, 0));
        assert!(ballot.vote(0, rules, YES, 0));
        assert!(!ballot.vote(0, rules, YES, 1));
        assert!(ballot.vote(2, rules, NO, 1));
        assert_eq!(ballot.phase, FAILED);
        assert!(!ballot.advance(5 * TICK_HZ));
        assert!(ballot.advance(5 * TICK_HZ + 1));
        assert!(!ballot.vote(1, rules, YES, 120 * TICK_HZ - 1));
        assert!(ballot.vote(1, rules, YES, 120 * TICK_HZ));
        assert_eq!(&ballot.votes[..3], &[0, 1, 0]);
        assert!(ballot.advance(150 * TICK_HZ));
        assert!(!ballot.vote(0, rules, YES, 150 * TICK_HZ));
    }

    #[test]
    fn five_player_and_solo_bot_ballots_resolve_without_bot_stalls() {
        // 5v5 passes 4/5 even when one teammate votes NO, and fails only on 2nd NO.
        let five_rules = BallotRules {
            count: 5,
            human_mask: 0b1_1111,
            required: 4,
            min_open_tick: 720 * TICK_HZ,
        };
        let mut five = Ballot::default();
        assert!(!five.vote(0, five_rules, YES, 100));
        assert!(five.vote(0, five_rules, YES, 720 * TICK_HZ));
        assert!(five.vote(1, five_rules, NO, 720 * TICK_HZ + 1));
        assert_eq!(five.phase, OPEN);
        assert!(five.vote(2, five_rules, YES, 720 * TICK_HZ + 2));
        assert!(five.vote(3, five_rules, YES, 720 * TICK_HZ + 3));
        assert!(!five.passed());
        assert!(five.vote(4, five_rules, YES, 720 * TICK_HZ + 4));
        assert!(five.passed());

        // 3v3 Fold passes 2/3 even when one teammate votes NO.
        let three_rules = BallotRules {
            count: 3,
            human_mask: 0b111,
            required: 2,
            min_open_tick: 720 * TICK_HZ,
        };
        let mut three = Ballot::default();
        assert!(three.vote(0, three_rules, YES, 720 * TICK_HZ));
        assert!(three.vote(1, three_rules, NO, 720 * TICK_HZ + 1));
        assert_eq!(three.phase, OPEN);
        assert!(three.vote(2, three_rules, YES, 720 * TICK_HZ + 2));
        assert!(three.passed());

        let solo_rules = BallotRules {
            count: 5,
            human_mask: 0b0_0001,
            required: 1,
            min_open_tick: 0,
        };
        let mut solo = Ballot::default();
        assert!(solo.vote(0, solo_rules, YES, 50));
        assert!(solo.passed());
        assert_eq!(&solo.votes[..5], &[YES; 5]);

        let coop_rules = BallotRules {
            count: 5,
            human_mask: 0b0_0011,
            required: 2,
            min_open_tick: 0,
        };
        let mut coop_partial = Ballot::default();
        assert!(coop_partial.vote(0, coop_rules, YES, 50));
        assert!(!coop_partial.passed());
        assert!(coop_partial.vote(1, coop_rules, YES, 51));
        assert!(coop_partial.passed());
    }

    #[tokio::test]
    async fn disconnected_teammate_is_excluded_from_surrender_human_mask() {
        use crate::{Opcode, Rooms};
        use halcyon_types::{MatchHost, Reservation};
        use tokio::sync::{mpsc, watch};
        use uuid::Uuid;

        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let match_id = Uuid::new_v4();
        let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                match_id,
                players: players.clone(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: "blitz_pvp_pure".into(),
                talent_levels: Vec::new(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        let mut gens = Vec::new();
        let mut _keep_alive_rxs = Vec::new();
        for (seat, &player) in players.iter().enumerate() {
            let (tx, rx) = mpsc::channel(32);
            room.attach(player, tx, watch::channel(false).0).unwrap();
            room.receive(seat, 0, Message::known(Opcode::DraftLockHero, []))
                .unwrap();
            _keep_alive_rxs.push(rx);
        }
        for &player in &players {
            let (tx, rx) = mpsc::channel(32);
            let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
            gens.push(generation);
            _keep_alive_rxs.push(rx);
        }
        // Disconnect seat 5 on team 1; remaining 2 online teammates (seats 1 & 3) pass 2/2.
        room.detach(5, 1, gens[5]);
        room.world.tick = BLITZ_MIN_SURRENDER_SECONDS * TICK_HZ;
        room.receive(1, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), None);
        room.receive(3, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), Some(0));
    }
}
