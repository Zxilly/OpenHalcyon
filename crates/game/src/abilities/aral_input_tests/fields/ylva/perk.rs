//! Capture 8033dd36 #3463. Actor 1503 senses the hidden 1502 there. The local
//! control room uses 1500 and 1501 and allocates its own effect instance.

use super::*;
use halcyon_protocol::VisibilityBody;
use halcyon_sim::Command;

const RECORDED: &str = "000005de000005df3c00000011100416000000000000";
const INTERVAL: u64 = 2 * TICK_HZ;

fn pulse(m: &Message) -> Option<halcyon_protocol::BuffPrefix> {
    marker(m, BuffDefinition::YlvaPerkDetected)
}

fn is_victim_visibility(m: &Message) -> bool {
    m.is(Opcode::ModifyVisibility)
        && VisibilityBody::read_body(&m.body).is_ok_and(|row| row.actor == 1501)
}

#[tokio::test]
async fn ylva_team_receives_the_recorded_pulse_while_the_target_stays_hidden() {
    let recorded = Message::known(Opcode::ApplyBuffCompact, fixtures::bytes(RECORDED));
    let sample = pulse(&recorded).unwrap();
    assert_eq!(
        (sample.target, sample.source, sample.instance),
        (1502, 1503, 4368)
    );
    aral_with_opponent(
        EntityTemplate::Ylva,
        Some(EntityTemplate::Caine),
        |r, rx| {
            for i in 2..6 {
                let x = if r.world.entities[i].team == 0 {
                    -78.
                } else {
                    79.
                };
                r.world.entities.set_position(i, Position { x, y: 0. });
            }
            // The prey crosses the lane just beyond Ylva's sight and well within
            // the twenty metres of her passive.
            let ends = [-1.7, -0.3].map(|y| Position { x: 5.85, y });
            r.world
                .entities
                .set_position(0, Position { x: -14., y: -1. });
            r.world.entities.set_position(1, ends[0]);
            let mut enemy = watch_from(r, 1);
            // The room starts with the prey in sight. Hide it before measuring,
            // and end on a scan that must ignore it while it stands still.
            let settling = advance(r, rx, 2 * INTERVAL - r.world.tick % INTERVAL);
            assert!(settling.iter().any(is_victim_visibility));
            assert!(!settling.iter().any(|m| pulse(m).is_some()));
            while enemy.try_recv().is_ok() {}
            assert!(!r.world.visible_index(0, 1));

            let mut sent = vec![];
            for tick in 0..2 * INTERVAL {
                let goal = ends[usize::from(tick / 3 % 2 == 0)];
                r.world.command(2, Command::MoveTo(goal)).unwrap();
                sent.extend(advance(r, rx, 1));
                assert!(!r.world.visible_index(0, 1));
            }
            let pulses: Vec<_> = sent.iter().filter(|m| pulse(m).is_some()).collect();
            assert_eq!(pulses.len(), 2);
            for message in &pulses {
                let live = pulse(message).unwrap();
                let mut expected = sample;
                expected.target = 1501;
                expected.source = 1500;
                expected.instance = live.instance;
                assert_eq!(live, expected);
                assert_eq!(live.duration_bits, 0x3c00);
                assert!(message.is(Opcode::ApplyBuffCompact));
                assert_eq!(message.body.len(), recorded.body.len());
                assert_eq!(message.body[10..14], live.instance.to_be_bytes());
                assert_eq!(message.body[14..], recorded.body[14..]);
                assert!(crate::transport::recording::is_recordable_message(
                    (*message).clone()
                ));
            }
            assert_ne!(
                pulse(pulses[0]).unwrap().instance,
                pulse(pulses[1]).unwrap().instance
            );
            // The cue itself reveals nothing and tells the target nothing.
            assert!(!sent.iter().any(is_victim_visibility));
            for def in [
                BuffDefinition::Revealed,
                BuffDefinition::GloballyVisible,
                BuffDefinition::GloballyVisibleTrueSight,
                BuffDefinition::ShowGloballyVisible,
            ] {
                assert!(
                    !sent
                        .iter()
                        .any(|m| marker(m, def).is_some_and(|b| b.target == 1501))
                );
            }
            let mut seen = 0;
            while let Ok(batch) = enemy.try_recv() {
                for m in batch.into_records() {
                    seen += 1;
                    assert!(pulse(&m).is_none());
                }
            }
            assert!(seen > 0, "the enemy seat is connected");
        },
    );
}
