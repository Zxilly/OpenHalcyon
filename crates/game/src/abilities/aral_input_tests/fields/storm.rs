//! The original ARAL 00 caster was 1504. Issue its 0415 selector through
//! 0411 on seat zero. Only the session identifiers and clock are local.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody};

const ORIGINAL: &str = include_str!("../../../modes/aral/fixtures/varya_storm.tsv");

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(ORIGINAL)
        .map(|(_, i, m)| (i, m))
        .collect()
}

fn begin(r: &mut Room) {
    let play = PlayTargetAbilityBody::read_exact_or_padded(&fixture()[&34269].body).unwrap();
    for (seat, x) in [(1, 3.), (3, -4.), (5, 7.)] {
        r.world.entities.set_position(seat, Position { x, y: 4. });
        if seat != 1 {
            declare_victim(r, seat, 16 + seat as u8);
        }
    }
    r.world.entities.set_ability_ranks(0, [0, 0, 1]);
    r.world.entities.set_energy(0, 300.);
    let request = RequestTargetAbilityBody {
        target: u32::MAX,
        selector: play.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
}

fn hits(sent: &[Message]) -> Vec<ImpactBody> {
    sent.iter()
        .filter(|m| m.is(Opcode::HealthImpact))
        .map(|m| ImpactBody::read_body(&m.body).unwrap())
        .filter(|b| b.source == 1500 && b.target == 1501)
        .collect()
}

#[tokio::test]
async fn varya_storm_pays_at_channel_and_warns_every_enemy_before_three_full_hits() {
    let orig = fixture();
    aral(EntityTemplate::Varya, |r, rx| {
        begin(r);
        let mut sent = advance(r, rx, 1);
        let start = sent
            .iter()
            .position(|m| m.is(Opcode::PlayTargetAbility))
            .expect("immediate play");
        assert_eq!(sent[start], Message::ability_target_used(1500, u32::MAX, 8));
        let debit = ResourceChange::read(&sent[start - 1]).unwrap();
        let charge = ResourceChange::read(&orig[&34267]).unwrap();
        assert_eq!(
            (debit.actor, debit.index, debit.value),
            (1500, charge.index, charge.value)
        );
        assert_eq!(sent[start + 1], Message::position(1500, 0., 4.));
        let mut targets = vec![];
        for (offset, sample) in (34271..=34276).enumerate() {
            let actual = grant(&sent[start + 2 + offset]).expect("warning");
            let expected = grant(&orig[&sample]).unwrap();
            let a = actual.prefix;
            let b = expected.prefix;
            assert_eq!(
                (a.source, a.definition, a.duration_bits),
                (1500, b.definition, b.duration_bits)
            );
            if sample == 34272 {
                let extras = actual.extras.unwrap();
                assert_eq!(extras.stacks, 1);
                assert!((f32::from_bits(extras.words[0]) - 30.).abs() < 0.1);
                assert_eq!(&extras.words[1..], &expected.extras.unwrap().words[1..]);
            } else {
                assert!(actual.extras.is_none());
            }
            if sample >= 34274 {
                targets.push(a.target)
            }
        }
        assert_eq!(targets, [1505, 1503, 1501]);
        sent.extend(advance(r, rx, TICK_HZ));
        let snap = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        let cast = |m: &Message| {
            grant(m).is_some_and(|g| g.prefix.definition == Def::VaryaStormCast.as_raw())
        };
        let start_cast = grant(sent.iter().find(|m| cast(m)).unwrap()).unwrap();
        let restored = grant(snap.iter().find(|m| cast(m)).unwrap()).unwrap();
        assert_eq!(
            start_cast.extras.unwrap().words,
            restored.extras.unwrap().words
        );
        assert_eq!(start_cast.prefix.instance, restored.prefix.instance);
        assert!(restored.prefix.duration() < start_cast.prefix.duration());
        sent.extend(advance(r, rx, 2 * TICK_HZ + 3));
        let first = sent
            .iter()
            .filter_map(spawn)
            .filter(|b| b.template == u32::from(Child::VaryaStrikeA.as_raw()))
            .collect::<Vec<_>>();
        assert_eq!(first.len(), 3);
        assert!(hits(&sent).is_empty());
        let snap = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        for field in &first {
            assert!(
                snap.iter()
                    .filter_map(spawn)
                    .any(|b| b.actor == field.actor && b.slot == field.slot)
            );
        }
        sent.extend(advance(r, rx, TICK_HZ + 5));
        assert_eq!(hits(&sent).len(), 1);
        let snap = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(
            !snap
                .iter()
                .filter_map(spawn)
                .any(|f| first.iter().any(|b| b.actor == f.actor))
        );
        sent.extend(advance(r, rx, 7 * TICK_HZ));
        assert_eq!(
            sent.iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .count(),
            1
        );
        assert_eq!(
            sent.iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == 1500 && c.index == charge.index && c.value < 0.)
                .count(),
            1
        );
        let hits = hits(&sent);
        assert_eq!(hits.len(), 3);
        for (hit, index) in hits.iter().zip([35212, 35475, 35787]) {
            let expected = ImpactBody::read_body(&orig[&index].body).unwrap();
            assert_eq!(
                (hit.word, hit.byte, hit.flag),
                (expected.word, expected.byte, expected.flag)
            );
            assert!(hit.operand < 0.);
            assert_eq!(hit.operand, hits[0].operand);
        }
        for n in [34539, 34862, 35208, 35472, 35784] {
            let expected = grant(&orig[&n]).unwrap().prefix;
            let target = if n < 35208 { 1500 } else { 1501 };
            let count = sent
                .iter()
                .filter_map(grant)
                .filter(|g| {
                    g.prefix.definition == expected.definition
                        && g.prefix.duration_bits == expected.duration_bits
                        && g.prefix.source == 1500
                        && g.prefix.target == target
                })
                .count();
            assert_eq!(count, 1, "#{n}");
        }
        for (born, end) in [
            (34956, [35285, 35298, 35299, 36119, 36137]),
            (35304, [35533, 35553, 35554, 36494, 36509]),
            (35602, [35827, 35837, 35838, 36728, 36736]),
        ] {
            let expected = spawn(&orig[&born]).unwrap();
            let want = grant(&orig[&(born + 1)]).unwrap().prefix;
            let mut count = 0;
            for (idx, m) in sent.iter().enumerate() {
                let Some(field) = spawn(m).filter(|b| b.template == expected.template) else {
                    continue;
                };
                assert!(crate::transport::recording::is_recordable_message(
                    m.clone()
                ));
                let marker = grant(&sent[idx + 1]).unwrap().prefix;
                assert_eq!(
                    (
                        marker.target,
                        marker.source,
                        marker.definition,
                        marker.duration_bits
                    ),
                    (field.actor, 1500, want.definition, want.duration_bits)
                );
                assert_eq!(field.visibility_mask[1], expected.visibility_mask[2]);
                if born == 34956 {
                    for k in 0..8 {
                        let mut actual = sent[idx + 2 + k].clone();
                        actual.pad_transport_body();
                        let original = &orig[&(34988 + k)];
                        assert_eq!(actual.opcode, original.opcode);
                        assert_eq!(actual.body[4..], original.body[4..]);
                    }
                }
                verify_cleanup(&orig, &end, field.actor, &sent);
                count += 1;
            }
            assert_eq!(count, 3);
        }
    })
}

#[tokio::test]
async fn varya_storm_interrupted_channel_clears_warning_and_never_strikes() {
    aral(EntityTemplate::Varya, |r, rx| {
        begin(r);
        let start = advance(r, rx, 4);
        let target = r.seats[0]
            .native_abilities
            .catalog_cast
            .as_ref()
            .unwrap()
            .target;
        assert!(
            r.world
                .cancel_cast(r.world.entities[0].id, AbilitySlot::C, target)
        );
        let sent = advance(r, rx, 7 * TICK_HZ);
        assert!(hits(&sent).is_empty());
        assert!(
            !sent
                .iter()
                .filter_map(spawn)
                .any(|b| b.template == u32::from(Child::VaryaStrikeA.as_raw()))
        );
        let mut count = 0;
        for g in start
            .iter()
            .filter_map(grant)
            .filter(|g| g.prefix.definition == Def::VaryaStormWarning.as_raw())
        {
            assert!(sent.iter().any(|m| {
                m.buff_mutation().is_some_and(|b| {
                    b.target == g.prefix.target && b.change == halcyon_protocol::BuffChange::Cancel
                })
            }));
            count += 1;
        }
        assert_eq!(count, 3);
    });
}
