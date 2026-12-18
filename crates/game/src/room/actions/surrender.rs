//! Surrender ballots across 3v3, 5v5, Blitz, ARAL, and Solo/Co-op bot modes.
//! Timers run on the authoritative room clock.
use crate::Message;
use crate::replication::messages::wire_id;
use crate::room::Room;
use crate::transport::{Delivery, TeamBatch};
use halcyon_protocol::{
    MAX_SURRENDER_SLOTS, SurrenderPhase as Phase, SurrenderVote as Vote,
    ce::{KnownQueue, NativeMode},
};
use halcyon_sim::{Kind, TICK_HZ};

/// Initial HUD countdown from GameMode_* at byte 132. Pure Blitz accepts
/// an earlier unanimous vote on the game stream (see six-seat-client.md).
const ARAL_MIN_SURRENDER_SECONDS: u64 = 300;
const STANDARD_MIN_SURRENDER_SECONDS: u64 = 720;

/// Majority yes votes required to pass a surrender ballot among `active_humans`.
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
        ) => 2,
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

// The official client stores ARAL and Pure Blitz rows in order of first participation.
// An AFK change can create a row before there is a poll. Respondents who
// first appear after opening have no cooldown until the next poll.
const THREE_PLAYER_SLOTS: usize = 3;
const VOTE_TICKS: u64 = 30 * TICK_HZ;
const RETRY_TICKS: u64 = 120 * TICK_HZ;
const PASSED_TICKS: u64 = 15 * TICK_HZ;
const FAILED_TICKS: u64 = 5 * TICK_HZ;

#[derive(Clone, Copy)]
struct Participant {
    slot: usize,
    cooldown: u64,
}

#[derive(Default)]
struct Participants([Option<Participant>; THREE_PLAYER_SLOTS]);

impl Participants {
    fn register(&mut self, slot: usize) {
        if self.0.iter().flatten().any(|p| p.slot == slot) {
            return;
        }
        if let Some(entry) = self.0.iter_mut().find(|p| p.is_none()) {
            *entry = Some(Participant { slot, cooldown: 0 });
        }
    }
}

#[derive(Default)]
pub(crate) struct Ballot {
    phase: Phase,
    count: usize,
    votes: [Vote; MAX_SURRENDER_SLOTS],
    deadline: u64,
    retry_at: u64,
    participants: Option<Participants>,
}

impl Ballot {
    pub fn passed(&self) -> bool {
        self.phase == Phase::Passed
    }

    fn vote(&mut self, slot: usize, rules: BallotRules, value: Vote, now: u64) -> bool {
        let BallotRules {
            count,
            human_mask,
            required,
            min_open_tick,
        } = rules;
        if !(1..=MAX_SURRENDER_SLOTS).contains(&count)
            || slot >= count
            || required == 0
            || (human_mask & (1 << slot)) == 0
            || !matches!(value, Vote::Yes | Vote::No)
        {
            return false;
        }
        // The native HUD clears the initial countdown on an allied AFK
        // (vote 3). A declined ballot still has its own retry interval.
        let early = self.participants.is_some() && self.votes[..count].contains(&Vote::Abstain);
        if self.phase == Phase::Idle
            && value == Vote::Yes
            && now >= self.retry_at
            && (early || now >= min_open_tick)
        {
            self.phase = Phase::Open;
            self.count = count;
            self.deadline = now + VOTE_TICKS;
            self.retry_at = now + RETRY_TICKS;
            if let Some(rows) = &mut self.participants {
                rows.register(slot);
                for participant in rows.0.iter_mut().flatten() {
                    participant.cooldown = self.retry_at;
                }
            }
            for (idx, state) in self.votes[..count].iter_mut().enumerate() {
                *state = if (human_mask & (1 << idx)) != 0 {
                    Vote::None
                } else if self.participants.is_some() {
                    Vote::Abstain
                } else {
                    Vote::Yes
                };
            }
        }
        if self.phase != Phase::Open
            || count != self.count
            || now >= self.deadline
            || self.votes[slot] != Vote::None
        {
            return false;
        }
        if let Some(rows) = &mut self.participants {
            rows.register(slot);
        }
        self.votes[slot] = value;
        self.resolve(rules, now);
        true
    }

    fn resolve(&mut self, rules: BallotRules, now: u64) {
        let active = (0..rules.count).filter(|&i| rules.human_mask & (1 << i) != 0);
        let humans = active.clone().count() as u32;
        let required = rules.required.min(humans);
        if self.phase != Phase::Open || required == 0 || now >= self.deadline {
            return;
        }
        let count = |v| active.clone().filter(|&i| self.votes[i] == v).count() as u32;
        if count(Vote::Yes) >= required {
            self.phase = Phase::Passed;
            self.deadline = now + PASSED_TICKS;
        } else if count(Vote::No) > humans - required {
            self.phase = Phase::Failed;
            self.deadline = now + FAILED_TICKS;
        }
    }

    fn record_presence(&mut self, slot: usize, absent: bool, rules: BallotRules, now: u64) {
        let rows = self.participants.get_or_insert_default();
        rows.register(slot);
        if absent {
            self.votes[slot] = Vote::Abstain;
        } else if self.votes[slot] == Vote::Abstain {
            self.votes[slot] = Vote::None;
        }
        self.resolve(rules, now);
    }

    fn three_player_board(&self, team: u8, wire_actors: &[u32]) -> Option<Message> {
        let rows = self.participants.as_ref()?;
        let seconds = |ticks: u64| ticks as f32 / TICK_HZ as f32;
        Message::aral_surrender_board(
            team + 1,
            self.phase.raw(),
            seconds(self.deadline),
            rows.0.map(|p| p.map_or(u32::MAX, |p| wire_actors[p.slot])),
            rows.0
                .map(|p| p.map_or(Vote::None, |p| self.votes[p.slot]).raw()),
            rows.0.map(|p| p.map_or(0., |p| seconds(p.cooldown))),
        )
        .ok()
    }

    fn advance(&mut self, now: u64) -> bool {
        if now < self.deadline {
            return false;
        }
        match self.phase {
            Phase::Open => {
                self.phase = Phase::Failed;
                self.deadline = now + FAILED_TICKS;
            }
            Phase::Failed => {
                self.phase = Phase::Idle;
                self.deadline = 0;
                // The client closes the panel locally. The next presence event
                // still includes the previous votes and their cooldowns.
                return self.participants.is_none();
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
        // Both clients initialize the Pure Blitz HUD to 180 seconds, but
        // the public match accepts all three requests at 41.0–41.2 seconds.
        // Use the action unlock for this queue. Keep the full timer for ARAL.
        if self.known_queue == Some(KnownQueue::BlitzPvpPure) {
            return halcyon_sim::BLITZ_PREP_TICKS;
        }
        let secs = match self.known_queue.map(KnownQueue::mode) {
            Some(NativeMode::Aral) => ARAL_MIN_SURRENDER_SECONDS,
            Some(
                NativeMode::CasualFold
                | NativeMode::RankedFold
                | NativeMode::Onslaught
                | NativeMode::Rumble,
            ) => STANDARD_MIN_SURRENDER_SECONDS,
            // GameMode_* flag 0x45 clears the initial HUD timer.
            Some(
                NativeMode::SoloBots
                | NativeMode::Practice
                | NativeMode::Tutorial
                | NativeMode::CoopBots
                | NativeMode::Private
                | NativeMode::PrivateBots
                | NativeMode::PrivateDraft,
            ) => 0,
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
        if ballot.retry_at == 0
            && ballot
                .participants
                .as_ref()
                .is_none_or(|rows| rows.0[0].is_none())
        {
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
        if ballot.participants.is_some() {
            ballot.three_player_board(team, &wire_actors)
        } else {
            let cooldowns = [cooldown; MAX_SURRENDER_SLOTS];
            Message::team_surrender_board(
                team + 1,
                ballot.phase.raw(),
                seconds(ballot.deadline),
                &wire_actors[..count],
                &ballot.votes.map(Vote::raw)[..count],
                &cooldowns[..count],
            )
            .ok()
        }
    }

    pub(crate) fn blitz_surrender_snapshot(&self, team: u8) -> Option<Message> {
        let other = 1 - team;
        let passed = self.surrender[usize::from(other)].passed();
        self.surrender_snapshot(if passed { other } else { team })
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
                    && let Some(peer) = seat.gameplay_peer().or_else(|| seat.presence_peer())
                {
                    peer.send(Delivery::Team(delivery.clone()));
                }
            }
        }
    }

    fn uses_participant_rows(&self) -> bool {
        self.known_queue.is_some_and(|queue| {
            queue == KnownQueue::BlitzPvpPure
                || (queue.mode() == NativeMode::Aral && !queue.is_single_human())
        })
    }

    fn voter(&self, seat: usize) -> Option<(u8, usize, BallotRules)> {
        let actor = self.world.entities.get(seat)?;
        if actor.bot || seat >= self.players.len() {
            return None;
        }
        let roster = self.voting_team(actor.team)?;
        let slot = roster.slot_of(actor.id)?;
        let rules = BallotRules {
            count: roster.count,
            human_mask: roster.human_mask,
            required: required_yes_votes(self.known_queue, roster.human_mask.count_ones()),
            min_open_tick: self.min_surrender_ticks(),
        };
        Some((actor.team, slot, rules))
    }

    pub(super) fn surrender_presence(&mut self, seat: usize, absent: bool) {
        if self.world.pending_blitz_surrender().is_none()
            && self.uses_participant_rows()
            && let Some((team, slot, rules)) = self.voter(seat)
            && rules.count == THREE_PLAYER_SLOTS
        {
            self.surrender[usize::from(team)].record_presence(slot, absent, rules, self.world.tick);
            self.publish_ballot(team);
        }
    }

    pub(crate) fn vote_surrender(&mut self, seat: usize, value: u8) {
        // The Revamp asset disables voting. Its 9001 s entry is never
        // reached during a round. Pure and Solo both use Standard.
        if self.world.pending_blitz_surrender().is_some()
            || self.world.pending_aral_winner().is_some()
            || self.world.blitz_state().is_some_and(|state| {
                state.variant == halcyon_sim::maps::blitz::BlitzVariant::Revamp
            })
        {
            return;
        }
        let Some((team, slot, rules)) = self.voter(seat) else {
            return;
        };
        if self.uses_participant_rows() && rules.count == THREE_PLAYER_SLOTS {
            self.surrender[usize::from(team)]
                .participants
                .get_or_insert_default();
        }
        if self.surrender[usize::from(team)].vote(
            slot,
            rules,
            Vote::from_wire(value),
            self.world.tick,
        ) {
            self.publish_ballot(team);
        }
    }

    fn publish_ballot(&mut self, team: u8) {
        self.send_surrender(team);
        if self.surrender[usize::from(team)].passed() {
            let deferred = match self.known_queue {
                Some(KnownQueue::BlitzPvpPure) => self.world.begin_blitz_surrender(1 - team),
                Some(KnownQueue::CasualAral) => self.world.begin_aral_surrender(1 - team),
                _ => false,
            };
            if !deferred {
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

        // Combat is still locked during preparation.
        room.world.tick = halcyon_sim::BLITZ_PREP_TICKS - 1;
        room.receive(1, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), None);

        room.world.tick = 41 * TICK_HZ;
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
                    assert_eq!(
                        Phase::from_wire(board.phase),
                        if step == 2 {
                            Phase::Passed
                        } else {
                            Phase::Open
                        }
                    );
                    let mut expected = [u32::MAX; THREE_PLAYER_SLOTS];
                    expected[..=step].copy_from_slice(&[1501, 1503, 1505][..=step]);
                    assert_eq!(board.actors, expected);
                    assert_eq!(
                        board
                            .votes
                            .iter()
                            .filter(|&&vote| vote == Vote::Yes.raw())
                            .count(),
                        step + 1
                    );
                }
            }
        }
        assert_eq!(room.world.pending_blitz_surrender(), Some(0));
    }

    #[test]
    fn aral_participation_and_cooldowns_follow_all_22_captured_boards() {
        use crate::modes::aral::fixtures::bytes;
        use halcyon_protocol::{Fields, LiveFields};

        // Only the three declared entries of each array are evidence. The other
        // thirteen entries varied independently of the simulation.
        let mut sample = None;
        let mut ballot = Ballot::default();
        let mut actors = [0; THREE_PLAYER_SLOTS];
        let mut human_mask = 0;
        let mut counts = [0; 4];
        for line in include_str!("../../modes/aral/fixtures/aral_surrender.tsv")
            .lines()
            .skip(1)
        {
            let [id, action, actor, at, prefix, votes, cooldowns, header]: [&str; 8] = line
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            if sample != Some(id) {
                sample = Some(id);
                ballot = Ballot {
                    participants: Some(Participants::default()),
                    ..Default::default()
                };
                actors.fill(0);
                human_mask = 0b111;
            }
            let actor: u32 = actor.parse().unwrap();
            // Choose an internal roster order different from the wire rows.
            let slot = actors
                .iter()
                .rposition(|&a| a == actor)
                .or_else(|| actors.iter().rposition(|&a| a == 0))
                .unwrap();
            actors[slot] = actor;
            let now = (at.parse::<f64>().unwrap() * TICK_HZ as f64).round() as u64;
            assert!(!ballot.advance(now), "{line}");
            if action == "afk" {
                human_mask &= !(1u16 << slot);
            } else {
                human_mask |= 1u16 << slot;
            }
            let rules = BallotRules {
                count: THREE_PLAYER_SLOTS,
                human_mask,
                required: required_yes_votes(Some(KnownQueue::CasualAral), human_mask.count_ones()),
                min_open_tick: ARAL_MIN_SURRENDER_SECONDS * TICK_HZ,
            };
            match action {
                "afk" | "back" => ballot.record_presence(slot, action == "afk", rules, now),
                "yes" => assert!(ballot.vote(slot, rules, Vote::Yes, now), "{line}"),
                "no" => assert!(ballot.vote(slot, rules, Vote::No, now), "{line}"),
                _ => panic!("{line}"),
            }

            let header = bytes(header);
            let body = ballot.three_player_board(header[0] - 1, &actors).unwrap();
            let Fields::Live(LiveFields::AralSurrenderBoard(row)) = body.fields().unwrap() else {
                panic!("{line}")
            };
            let prefix = bytes(prefix);
            let cooldowns = bytes(cooldowns);
            let on_tick = |actual: f32, expected: [u8; 4]| {
                let seconds = f32::from_be_bytes(expected);
                assert!((actual - seconds).abs() <= 0.5 / TICK_HZ as f32, "{line}");
            };
            let ([deadline, ids @ ..], []) = prefix.as_chunks::<4>() else {
                panic!("{line}")
            };
            let (timers, []) = cooldowns.as_chunks::<4>() else {
                panic!("{line}")
            };
            assert_eq!(ids.len(), THREE_PLAYER_SLOTS);
            assert_eq!(timers.len(), THREE_PLAYER_SLOTS);
            on_tick(row.deadline, *deadline);
            for (i, &id) in ids.iter().enumerate() {
                assert_eq!(row.actors[i].to_be_bytes(), id, "{line}");
            }
            for (i, &timer) in timers.iter().enumerate() {
                on_tick(row.cooldowns[i], timer);
            }
            assert_eq!(row.votes.as_slice(), bytes(votes), "{line}");
            assert_eq!(
                [row.wire_team, row.phase, THREE_PLAYER_SLOTS as u8],
                header.as_slice(),
                "{line}"
            );
            counts[usize::from(row.phase)] += 1;
        }
        assert_eq!(counts, [14, 4, 2, 2]);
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
        assert!(!ballot.vote(0, rules, Vote::No, 0));
        assert!(!ballot.vote(0, rules, Vote::Unknown(8), 0));
        assert!(ballot.vote(0, rules, Vote::Yes, 0));
        assert!(!ballot.vote(0, rules, Vote::Yes, 1));
        assert!(ballot.vote(2, rules, Vote::No, 1));
        assert_eq!(ballot.phase, Phase::Failed);
        assert!(!ballot.advance(5 * TICK_HZ));
        assert!(ballot.advance(5 * TICK_HZ + 1));
        assert!(!ballot.vote(1, rules, Vote::Yes, 120 * TICK_HZ - 1));
        assert!(ballot.vote(1, rules, Vote::Yes, 120 * TICK_HZ));
        assert_eq!(&ballot.votes[..3], &[Vote::None, Vote::Yes, Vote::None]);
        assert!(ballot.advance(150 * TICK_HZ));
        assert!(!ballot.vote(0, rules, Vote::Yes, 150 * TICK_HZ));
    }

    #[test]
    fn five_player_and_solo_bot_ballots_resolve_without_bot_stalls() {
        // 5v5 passes 4/5 even when one teammate votes no, and fails only on 2nd no.
        let five_rules = BallotRules {
            count: 5,
            human_mask: 0b1_1111,
            required: 4,
            min_open_tick: 720 * TICK_HZ,
        };
        let mut five = Ballot::default();
        assert!(!five.vote(0, five_rules, Vote::Yes, 100));
        assert!(five.vote(0, five_rules, Vote::Yes, 720 * TICK_HZ));
        assert!(five.vote(1, five_rules, Vote::No, 720 * TICK_HZ + 1));
        assert_eq!(five.phase, Phase::Open);
        assert!(five.vote(2, five_rules, Vote::Yes, 720 * TICK_HZ + 2));
        assert!(five.vote(3, five_rules, Vote::Yes, 720 * TICK_HZ + 3));
        assert!(!five.passed());
        assert!(five.vote(4, five_rules, Vote::Yes, 720 * TICK_HZ + 4));
        assert!(five.passed());

        // 3v3 Fold passes 2/3 even when one teammate votes no.
        let three_rules = BallotRules {
            count: 3,
            human_mask: 0b111,
            required: 2,
            min_open_tick: 720 * TICK_HZ,
        };
        let mut three = Ballot::default();
        assert!(three.vote(0, three_rules, Vote::Yes, 720 * TICK_HZ));
        assert!(three.vote(1, three_rules, Vote::No, 720 * TICK_HZ + 1));
        assert_eq!(three.phase, Phase::Open);
        assert!(three.vote(2, three_rules, Vote::Yes, 720 * TICK_HZ + 2));
        assert!(three.passed());

        let solo_rules = BallotRules {
            count: 5,
            human_mask: 0b0_0001,
            required: 1,
            min_open_tick: 0,
        };
        let mut solo = Ballot::default();
        assert!(solo.vote(0, solo_rules, Vote::Yes, 50));
        assert!(solo.passed());
        assert_eq!(&solo.votes[..5], &[Vote::Yes; 5]);

        let coop_rules = BallotRules {
            count: 5,
            human_mask: 0b0_0011,
            required: 2,
            min_open_tick: 0,
        };
        let mut coop_partial = Ballot::default();
        assert!(coop_partial.vote(0, coop_rules, Vote::Yes, 50));
        assert!(!coop_partial.passed());
        assert!(coop_partial.vote(1, coop_rules, Vote::Yes, 51));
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
        room.world.tick = 41 * TICK_HZ;
        room.receive(1, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), None);
        room.receive(3, 1, Message::aral_surrender_request())
            .unwrap();
        assert_eq!(room.world.pending_blitz_surrender(), Some(0));
    }
}
