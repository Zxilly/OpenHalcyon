//! End request measured in live ARAL and recorded 5v5 PvP crystal endings.

use halcyon_sim::LifecycleEvent;
pub(crate) mod statistics;
use halcyon_protocol::{
    Message,
    ce::{KnownQueue, NativeMode},
};
use halcyon_sim::{Kind, World};

pub(crate) fn statistics_snapshot(world: &World) -> std::io::Result<Message> {
    statistics::snapshot(world)
}

/// Existing slow-motion presentation for queues outside Casual ARAL.
const CRYSTAL_SHATTER_SIM_SPEED: f32 = 0.25;

/// Returns the defeated Vain Crystal actor ID across all modes when a match ends by crystal loss.
pub(crate) fn lost_crystal(world: &World) -> Option<u32> {
    let winner = world.winner.or_else(|| world.pending_aral_winner())?;
    if winner > 1 {
        return None;
    }
    world
        .entities
        .iter_views()
        .find(|entity| {
            entity.kind == Kind::Crystal && entity.team == 1 - winner && entity.hp() <= 0.
        })
        .map(|crystal| crystal.id)
}

pub(crate) fn append_postgame(
    out: &mut Vec<Message>,
    ev: &halcyon_sim::Event,
    crystal: Option<u32>,
    legacy_aral: bool,
) {
    if let halcyon_sim::Event::Lifecycle(LifecycleEvent::Death { id, .. }) = ev
        && Some(*id) == crystal
    {
        out.push(halcyon_protocol::CrystalShatteredBody.encode());
        // All five ARAL crystal endings keep the ordinary world clock
        // until 048D. None sends 0476 (e.g. game 06 #21478–21479).
        if legacy_aral {
            return;
        }
        out.push(
            halcyon_protocol::SetSimulationSpeedBody {
                speed: CRYSTAL_SHATTER_SIM_SPEED,
            }
            .encode(),
        );
    }
}

/// Builds the observed reason-zero request only for an authoritative crystal loss.
/// The local ARAL captures place the statistics report and this request about six seconds after death.
pub(crate) fn crystal_end(queue: &str, world: &World) -> Option<Message> {
    if !matches!(
        KnownQueue::parse(queue).map(KnownQueue::mode),
        Some(
            NativeMode::Aral
                | NativeMode::CasualFive
                | NativeMode::SoloBots
                | NativeMode::RankedFive
                | NativeMode::CasualFold
                | NativeMode::RankedFold
                | NativeMode::Blitz
        )
    ) {
        return None;
    }
    let winner = world.winner?;
    if winner > 1
        || !world
            .entities
            .iter_views()
            .any(|e| e.kind == Kind::Crystal && e.team == 1 - winner && e.hp() <= 0.)
    {
        return None;
    }
    Some(
        halcyon_protocol::EndMatchBody {
            team_word: u32::from(winner) + 1,
            reason: halcyon_protocol::EndMatchReason::CrystalShattered,
        }
        .encode_padded(),
    )
}

/// Builds a reason-3 (Score/Time Limit) end frame when a Blitz match ends without crystal shatter.
pub(crate) fn score_or_time_end(queue: &str, world: &World) -> Option<Message> {
    if KnownQueue::parse(queue).map(KnownQueue::mode) != Some(NativeMode::Blitz) {
        return None;
    }
    let winner = world.winner?;
    if winner > 1 {
        return None;
    }
    Some(
        halcyon_protocol::EndMatchBody {
            team_word: u32::from(winner) + 1,
            reason: halcyon_protocol::EndMatchReason::ScoreOrTimeLimit,
        }
        .encode_padded(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Delivery;
    use halcyon_protocol::{Fields, Opcode};
    use tokio::sync::mpsc;

    fn assert_surrender_result(rx: &mut mpsc::Receiver<Delivery>, expected: [u8; 6]) {
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(Opcode::PostMatchStats) || m.is(Opcode::EndMatch))
            .collect();
        let [stats, end] = results.as_slice() else {
            panic!("expected one 048D/03F1 pair")
        };
        assert!(stats.is(Opcode::PostMatchStats));
        let Fields::MatchStatistics(report) = stats.fields().unwrap() else {
            panic!()
        };
        // No crystal was attacked before these votes.
        assert_eq!(report.minion_damage_ratio_inputs()[2..], [0, 0]);
        assert!(end.is(Opcode::EndMatch));
        assert_eq!(end.body, expected);
    }

    #[tokio::test]
    async fn aral_passed_ballot_reports_the_other_team_to_both_sides() {
        use halcyon_types::{MatchHost, Reservation};
        use uuid::Uuid;

        // Independent 03F1 bodies from 8033dd36 and b98d3255 respectively.
        for (voters, expected) in [
            ([1, 3, 5], [0, 0, 0, 1, 2, 0]),
            ([0, 2, 4], [0, 0, 0, 2, 2, 0]),
        ] {
            let rooms =
                crate::Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
            let match_id = Uuid::new_v4();
            rooms
                .reserve(Reservation {
                    match_id,
                    players: (0..6).map(|_| Uuid::new_v4()).collect(),
                    teams: vec![0, 1, 0, 1, 0, 1],
                    mode: "casual_aral".into(),
                    difficulty: None,
                    talent_levels: vec![],
                })
                .unwrap();
            let shared = rooms.room(match_id).unwrap();
            let mut room = shared.lock().unwrap();
            let wire_buffs = room.wire_buff_instances.clone();
            let mut streams: Vec<_> = room
                .seats
                .iter_mut()
                .map(|seat| {
                    let (tx, rx) = mpsc::channel(16);
                    seat.peers[1] = Some(crate::Peer {
                        wire_buffs: wire_buffs.clone(),
                        generation: 1,
                        tx,
                        stalled: tokio::sync::watch::channel(false).0,
                    });
                    rx
                })
                .collect();
            room.phase(crate::RoomPhase::Running);
            room.world.tick = 300 * halcyon_sim::TICK_HZ;
            for voter in voters {
                room.receive(voter, 1, Message::aral_surrender_request())
                    .unwrap();
            }
            assert_eq!(room.phase, crate::RoomPhase::Ending);
            assert!(lost_crystal(&room.world).is_none());
            room.finish_world();
            for rx in &mut streams {
                assert_surrender_result(rx, expected);
            }
        }
    }

    #[tokio::test]
    async fn c65272bb_solo_ballot_uses_surrender_and_untouched_crystal_inputs() {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.receive(0, 0, Message::aral_surrender_request())
            .unwrap();
        room.finish_world();
        assert_surrender_result(&mut rx, [0, 0, 0, 2, 2, 0]);
    }

    #[test]
    fn only_supported_worlds_with_crystal_loss_produce_a_winning_team_request() {
        for winner in [0, 1] {
            let mut w = World::new(10, 1);
            assert!(crystal_end("aral", &w).is_none());
            w.winner = Some(winner);
            assert!(crystal_end("casual_aral", &w).is_none());
            let crystal_idx = w
                .entities
                .iter()
                .position(|e| e.kind == Kind::Crystal && e.team == 1 - winner)
                .unwrap();
            w.entities.set_hp(crystal_idx, 0.);
            assert!(crystal_end("5v5_bots_solo", &w).is_some());
            assert!(crystal_end("5v5_practice", &w).is_none());
            assert!(crystal_end("5v5_pvp_casual", &w).is_some());
            assert!(crystal_end("5v5_pvp_ranked", &w).is_some());
            assert!(crystal_end("3v3_pvp_casual", &w).is_some());
            assert!(crystal_end("3v3_pvp_ranked", &w).is_some());
            assert!(crystal_end("solo_bots", &w).is_some());
            assert!(crystal_end("standard_bots_solo", &w).is_some());
            assert!(crystal_end("battle_royale_bots_solo", &w).is_some());
            assert!(crystal_end("blitz_3v3", &w).is_some());
            assert!(crystal_end("blitz_bots_solo", &w).is_some());
            assert!(crystal_end("blitz_pvp_revamp", &w).is_some());
            assert!(crystal_end("blitz_pvp_pure", &w).is_some());
            for blitz_queue in [
                "blitz_3v3",
                "blitz_bots_solo",
                "blitz_pvp_revamp",
                "blitz_pvp_pure",
            ] {
                let blitz_score = score_or_time_end(blitz_queue, &w).unwrap();
                assert!(matches!(
                    blitz_score.fields().unwrap(),
                    Fields::MatchRequest {
                        team_word,
                        reason: 3,
                        remaining: [0]
                    } if team_word == 1 + u32::from(winner)
                ));
            }
            let message = crystal_end("casual_aral", &w).unwrap();
            if winner == 1 {
                assert_eq!(message.body, [0, 0, 0, 2, 0, 0]); // ff8a37e1
            }
            assert!(
                matches!(message.fields().unwrap(), Fields::MatchRequest {team_word,reason:0,remaining:[0]} if team_word == 1+u32::from(winner))
            );
        }
    }

    #[test]
    fn blitz_crystal_shatter_keeps_the_slow_motion_control() {
        let mut w = World::new(7, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_blitz().unwrap();
        w.winner = Some(0);
        let crystal_idx = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        let crystal_id = w.entities[crystal_idx].id;
        w.entities.set_hp(crystal_idx, 0.0);
        assert_eq!(lost_crystal(&w), Some(crystal_id));

        let mut out = Vec::new();
        let ev = halcyon_sim::Event::Lifecycle(LifecycleEvent::Death {
            id: crystal_id,
            killer: 1,
        });
        append_postgame(&mut out, &ev, lost_crystal(&w), false);
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0].known_opcode(),
            Some(halcyon_protocol::Opcode::CrystalShattered)
        );
        assert_eq!(
            out[1].known_opcode(),
            Some(halcyon_protocol::Opcode::SetSimulationSpeed)
        );
        let speed = halcyon_protocol::SetSimulationSpeedBody::read_exact(&out[1].body).unwrap();
        assert!((speed.speed - CRYSTAL_SHATTER_SIM_SPEED).abs() < 1e-4);
    }
}
