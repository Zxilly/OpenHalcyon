//! Capture 8033dd36 #4126..28. Celeste 1502 strikes Reim 1505 there. The local
//! control room uses 1500 and 1501 and allocates its own effect instances.

use super::*;
use halcyon_protocol::BuffDefinition;
use halcyon_sim::Command;

/// Complete 043E bodies of #4127 and #4128, including alignment.
const RECORDED: [&str; 2] = [
    "000005e1000005de3e000000117a0043000000000000",
    "000005e1000005de3e000000117b0045000000000000",
];
const TARGET: std::ops::Range<usize> = 0..4;
const SOURCE: std::ops::Range<usize> = 4..8;
const INSTANCE: std::ops::Range<usize> = 10..14;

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
            let revealed = |r: &Room| {
                r.world
                    .active_actor_buffs(2)
                    .iter()
                    .any(|b| b.kind == halcyon_sim::SimBuffKind::Revealed)
            };
            assert!(!revealed(r));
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
            assert!(r.world.entities.hp(1) > 0.);
            assert!(revealed(r));
            assert!(
                !batch.iter().filter_map(grant).any(|b| {
                    b.prefix.target == 1501
                        && b.prefix.definition == BuffDefinition::Revealed.as_raw()
                }),
                "Julia's Light already supplies the target's sight"
            );
            let first = grant(&batch[at + 1]).expect("sight grant").prefix.instance;
            for (offset, recorded) in RECORDED.into_iter().enumerate() {
                let message = &batch[at + 1 + offset];
                assert!(message.is(Opcode::ApplyBuffCompact));
                let live = grant(message).unwrap();
                let mut expected = fixtures::bytes(recorded);
                expected[TARGET].copy_from_slice(&1501_u32.to_be_bytes());
                expected[SOURCE].copy_from_slice(&1500_u32.to_be_bytes());
                expected[INSTANCE].copy_from_slice(&(first + offset as u32).to_be_bytes());
                assert_eq!(message.body, expected);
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
