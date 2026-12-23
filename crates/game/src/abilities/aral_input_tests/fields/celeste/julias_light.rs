//! Capture 8033dd36 #4126..28. Celeste 1502 strikes Reim 1505 there. The local
//! control room uses 1500 and 1501 and allocates its own effect instances.

use super::*;
use halcyon_protocol::BuffPrefix;
use halcyon_sim::Command;

/// The two grants of #4127 and #4128.
const RECORDED: [BuffPrefix; 2] = [
    BuffPrefix {
        target: 1505,
        source: 1502,
        duration_bits: 0x3e00,
        instance: 4474,
        definition: 67,
    },
    BuffPrefix {
        target: 1505,
        source: 1502,
        duration_bits: 0x3e00,
        instance: 4475,
        definition: 69,
    },
];

#[tokio::test]
async fn celeste_basic_attack_grants_the_recorded_sight_pair_right_after_its_damage() {
    aral_with_opponent(
        EntityTemplate::Celeste,
        Some(EntityTemplate::Reim),
        |r, rx| {
            for i in 2..6 {
                let x = if r.world.entities[i].team == 0 {
                    -78.
                } else {
                    79.
                };
                r.world.entities.set_position(i, Position { x, y: 0. });
            }
            r.world.command(1, Command::Attack(2)).unwrap();
            let (batch, at) = (0..3 * TICK_HZ)
                .find_map(|_| {
                    let batch = advance(r, rx, 1);
                    let at = batch.iter().position(|m| {
                        m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body)
                                .is_ok_and(|hit| (hit.target, hit.source) == (1501, 1500))
                    })?;
                    Some((batch, at))
                })
                .expect("Celeste's basic attack");
            let first = grant(&batch[at + 1]).expect("sight grant").prefix.instance;
            for (offset, recorded) in RECORDED.into_iter().enumerate() {
                let message = &batch[at + 1 + offset];
                assert!(message.is(Opcode::ApplyBuffCompact));
                let live = grant(message).unwrap();
                let mut expected = recorded;
                expected.target = 1501;
                expected.source = 1500;
                expected.instance = first + (recorded.instance - RECORDED[0].instance);
                assert_eq!(live.prefix, expected);
                assert_eq!(live.extras, None);
                assert!(crate::transport::recording::is_recordable_message(
                    message.clone()
                ));
            }
            let pairs = batch
                .iter()
                .filter_map(grant)
                .filter(|b| matches!(b.prefix.definition, 67 | 69))
                .count();
            assert_eq!(pairs, 2, "one pair per landed attack");
        },
    );
}
