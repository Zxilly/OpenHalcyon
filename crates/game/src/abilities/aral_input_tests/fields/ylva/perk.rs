//! Capture 8033dd36 #3463. Actor 1503 senses the hidden 1502 there. The local
//! control room uses 1500 and 1501 and allocates its own effect instance.

use super::*;
use halcyon_protocol::{MoveToBody, ServerMoveBody, VisibilityBody};
use halcyon_sim::Command;

const RECORDED: &str = "000005de000005df3c00000011100416000000000000";
const INTERVAL: u64 = 2 * TICK_HZ;
const PREY_SLOT: u8 = 17;
const INSTANCE: std::ops::Range<usize> = 10..14;

fn pulse(m: &Message) -> Option<halcyon_protocol::BuffPrefix> {
    marker(m, BuffDefinition::YlvaPerkDetected)
}

fn is_victim_visibility(m: &Message) -> bool {
    m.is(Opcode::ModifyVisibility)
        && VisibilityBody::read_body(&m.body).is_ok_and(|row| row.actor == 1501)
}

fn is_victim_route(m: &Message) -> bool {
    match m.known_opcode() {
        Some(Opcode::MoveTo) => MoveToBody::read_body(&m.body).unwrap().selector == PREY_SLOT,
        Some(Opcode::MoveToServerAuthoritative) => {
            ServerMoveBody::read_body(&m.body).unwrap().selector == PREY_SLOT
        }
        _ => false,
    }
}

fn correction(m: &Message) -> Option<Position> {
    if !m.is(Opcode::MoveToCorrection) {
        return None;
    }
    let p = PositionBody::read_body(&m.body).unwrap();
    (p.actor == 1501).then_some(Position { x: p.x, y: p.y })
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
            let brush = Position { x: -21., y: -4.5 };
            r.world
                .entities
                .set_position(0, Position { x: -10., y: -1. });
            r.world.entities.set_position(1, brush);
            let mut enemy = watch_from(r, 1);
            // The room starts with the prey in sight. Hide it before measuring,
            // and end on a scan that must ignore it while it stands still.
            let settling = advance(r, rx, 2 * INTERVAL - r.world.tick % INTERVAL);
            let hidden = settling
                .iter()
                .rev()
                .find(|m| is_victim_visibility(m))
                .unwrap();
            let row = VisibilityBody::read_body(&hidden.body).unwrap();
            assert_eq!(row.masks[0], VisibilityBody::MASK_HIDDEN);
            assert!(!settling.iter().any(|m| pulse(m).is_some()));
            while enemy.try_recv().is_ok() {}
            assert!(!r.world.visible_index(0, 1));

            let mut ally = watch_from(r, 2);
            r.scene_views[2].declarations(&[HeroSpawnBody::new(
                EntityTemplate::Caine.as_raw().into(),
                0,
                1501,
                1,
                PREY_SLOT,
            )
            .encode()]);
            let mut sent = vec![];
            // Walk in opposite directions on the two scans. Neither destination
            // is reached, so advertising the route would disclose future motion.
            for dx in [2.5, -2.5] {
                sent.extend(advance(r, rx, INTERVAL - 3));
                let goal = Position {
                    x: brush.x + dx,
                    ..brush
                };
                r.world.command(2, Command::MoveTo(goal)).unwrap();
                sent.extend(advance(r, rx, 2));
                let before = r.world.entities.position(1);
                let scan = advance(r, rx, 1);
                let current = r.world.entities.position(1);
                assert!(r.world.in_brush(current));
                assert!(!r.world.visible_index(0, 1));
                assert!((current.x - before.x) * dx > 0.);
                assert_ne!(current, goal);
                let sample = scan.windows(3).find(|w| pulse(&w[1]).is_some()).unwrap();
                assert_eq!(correction(&sample[0]), Some(before));
                assert_eq!(correction(&sample[2]), Some(current));
                let allied: Vec<_> = std::iter::from_fn(|| ally.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .filter(|m| correction(m).is_some() || pulse(m).is_some())
                    .collect();
                assert_eq!(allied, sample);
                sent.extend(scan);
                r.world.command(2, Command::Stop).unwrap();
            }
            assert_eq!(sent.iter().filter_map(correction).count(), 4);
            assert!(!sent.iter().any(is_victim_route));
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
                assert_eq!(message.body[INSTANCE], live.instance.to_be_bytes());
                assert_eq!(message.body[INSTANCE.end..], recorded.body[INSTANCE.end..]);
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
