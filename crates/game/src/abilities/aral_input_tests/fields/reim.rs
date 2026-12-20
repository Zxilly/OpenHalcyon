//! ARAL 01, seat five viewed from seat two. Reissue the 38
//! reconstructed point requests in a six-seat ARAL control session.
use super::*;

mod frost;

#[tokio::test]
async fn winter_spire_replays_all_38_heights_and_spawns_only_on_first_hit() {
    let orig: BTreeMap<_, _> =
        fixtures::indexed(include_str!("../../../modes/aral/fixtures/reim_spires.tsv"))
            .map(|(_, n, m)| (n, m))
            .collect();
    let mut totals = (0, 0);
    for (&n, m) in &orig {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        let expected = orig.range(n..).find_map(|(_, m)| shots(m)).unwrap();
        let charge = orig
            .range(..n)
            .rev()
            .find_map(|(_, m)| ResourceChange::read(m))
            .unwrap();
        let rank = GameData::builtin()
            .ability_ranks_for_slot(
                EntityTemplate::Reim,
                Slot::A,
                AbilityParameter::EnergyCost.as_str(),
            )
            .unwrap()
            .iter()
            .position(|&x| x == -charge.value)
            .unwrap()
            + 1;
        let pos = PositionBody::read_body(&orig[&(n + 1)].body).unwrap();
        let (&born, birth) = orig.range(n..).find(|(_, m)| spawn(m).is_some()).unwrap();
        let sample = spawn(birth).unwrap();
        aral(EntityTemplate::Reim, |r, rx| {
            r.world
                .entities
                .set_position(0, Position { x: pos.x, y: pos.y });
            r.world.entities.set_ability_ranks(0, [rank as u8, 0, 0]);
            let request = RequestPointAbilityBody {
                coordinates: aim.coordinates,
                selector: aim.selector,
            }
            .encode_padded();
            assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request], "#{n}");
            let mut sent = advance(r, rx, 4);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("missing play #{n}"));
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, aim.selector)
            );
            let debit = ResourceChange::read(&sent[play - 1]).unwrap();
            assert_eq!(
                (debit.actor, debit.index, debit.value),
                (1500, charge.index, charge.value)
            );
            assert_eq!(sent[play + 1], Message::position(1500, pos.x, pos.y));
            let reveal = grant(&sent[play + 2]).unwrap().prefix;
            let original = grant(&orig[&(n + 2)]).unwrap().prefix;
            assert_eq!(
                (
                    reveal.target,
                    reveal.source,
                    reveal.definition,
                    reveal.duration_bits
                ),
                (1500, 1500, original.definition, original.duration_bits)
            );
            let shot = sent.iter().find_map(shots).expect("040E");
            assert_eq!(shot.slots, [16, 16]);
            assert_eq!(
                (shot.profile_word, shot.operand, shot.values),
                (expected.profile_word, expected.operand, expected.values),
                "#{n}"
            );
            assert!(
                !sent
                    .iter()
                    .filter_map(spawn)
                    .any(|s| s.template == sample.template)
            );
            sent.extend(advance(r, rx, 8));
            let idx = sent
                .iter()
                .position(|m| spawn(m).is_some_and(|s| s.template == sample.template))
                .unwrap_or_else(|| panic!("no field #{born}"));
            let field = spawn(&sent[idx]).unwrap();
            assert!(crate::transport::recording::is_recordable_message(
                sent[idx].clone()
            ));
            assert_eq!(field.position, sample.position, "#{born}");
            assert_eq!(field.skin, sample.skin);
            for (a, b) in field.forward.into_iter().zip(sample.forward) {
                assert!((a - b).abs() < 0.002, "#{born}: {a} vs {b}");
            }
            let actual = grant(&sent[idx + 1]).unwrap().prefix;
            let want = grant(&orig[&(born + 1)]).unwrap().prefix;
            assert_eq!(
                (
                    actual.target,
                    actual.source,
                    actual.definition,
                    actual.duration_bits
                ),
                (field.actor, 1500, want.definition, want.duration_bits)
            );
            let snap = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(
                snap.iter()
                    .filter_map(spawn)
                    .any(|s| s.actor == field.actor && s.slot == field.slot)
            );
            assert!(!snap.iter().any(|m| shots(m).is_some()));
            if n == 3663 {
                sent.extend(advance(r, rx, 6 * TICK_HZ));
                verify_cleanup(&orig, &[3921, 3923, 3924, 4572, 4574], field.actor, &sent);
                assert!(
                    !r.ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0)
                        .iter()
                        .filter_map(spawn)
                        .any(|s| s.actor == field.actor)
                );
            }
            assert_eq!(
                sent.iter()
                    .filter(|m| m.is(Opcode::PlayPointAbility))
                    .count(),
                1
            );
            assert_eq!(sent.iter().filter_map(shots).count(), 1);
        });
        totals.0 += 1;
        totals.1 += usize::from(aim.coordinates[1] != 0.);
    }
    assert_eq!(totals, (38, 29));
}

#[tokio::test]
async fn valkyrie_delays_hit_until_warning_ends_and_checks_current_distance() {
    use halcyon_protocol::{BuffDefinition as Def, ImpactBody};
    let orig: BTreeMap<_, _> = fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/reim_valkyrie.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect();
    let aim = PlayPointAbilityBody::read_exact_or_padded(&orig[&33379].body).unwrap();
    let pos = PositionBody::read_body(&orig[&33380].body).unwrap();
    let victim = PositionBody::read_body(&orig[&33531].body).unwrap();
    let sample = spawn(&orig[&33430]).unwrap();
    let hit = ImpactBody::read_body(&orig[&33527].body).unwrap();
    let hits = |sent: &[Message]| {
        sent.iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .filter_map(|m| ImpactBody::read_body(&m.body).ok())
            .filter(|b| b.source == 1500 && b.target == 1501 && b.operand < 0.)
            .collect::<Vec<_>>()
    };
    let mut damage = vec![];
    let center = Position {
        x: aim.coordinates[0],
        y: aim.coordinates[2],
    };
    for (test, final_point) in [
        Position {
            x: victim.x,
            y: victim.y,
        },
        center,
        Position {
            x: center.x + 3.,
            ..center
        },
        Position {
            x: center.x + 4.5,
            ..center
        },
    ]
    .into_iter()
    .enumerate()
    {
        aral(EntityTemplate::Reim, |r, rx| {
            r.world.entities.set_ability_ranks(0, [1, 0, 1]);
            frost::long_winter(r);
            r.world
                .entities
                .set_position(0, Position { x: pos.x, y: pos.y });
            r.world.entities.set_position(1, center);
            let request = RequestPointAbilityBody {
                coordinates: aim.coordinates,
                selector: aim.selector,
            }
            .encode_padded();
            assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request]);
            let mut sent = vec![];
            for _ in 0..15 {
                sent.extend(advance(r, rx, 1));
                if sent.iter().any(|m| m.is(Opcode::PlayPointAbility)) {
                    break;
                }
            }
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .expect("Valkyrie");
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, aim.selector)
            );
            let mut payment = ResourceChange::read(&orig[&33377]).unwrap();
            payment.actor = 1500;
            assert!(
                sent[..play]
                    .iter()
                    .any(|m| ResourceChange::read(m) == Some(payment))
            );
            assert_eq!(sent[play + 1], Message::position(1500, pos.x, pos.y));
            assert_eq!(
                grant(&sent[play + 2]).unwrap().prefix.definition,
                grant(&orig[&33381]).unwrap().prefix.definition
            );
            sent.extend(advance(r, rx, 7));
            assert!(
                !sent
                    .iter()
                    .filter_map(spawn)
                    .any(|b| b.template == sample.template)
            );
            let birth = advance(r, rx, 1);
            let field = birth
                .iter()
                .filter_map(spawn)
                .find(|b| b.template == sample.template)
                .expect("warning");
            assert_eq!(field.position, sample.position);
            assert_eq!(field.skin, sample.skin);
            // Direction reconstructed from #33380 and #33430 differs
            // from the recorded unit vector by 0.000014.
            for (a, b) in field.forward.into_iter().zip(sample.forward) {
                assert!((a - b).abs() < 0.00002, "{a} {b}");
            }
            let warning = birth
                .iter()
                .filter_map(grant)
                .find(|b| b.prefix.target == field.actor)
                .unwrap()
                .prefix;
            let expected = grant(&orig[&33431]).unwrap().prefix;
            assert_eq!(
                (warning.source, warning.definition, warning.duration_bits),
                (1500, expected.definition, expected.duration_bits)
            );
            sent.extend(birth);
            sent.extend(advance(r, rx, 13));
            assert!(hits(&sent).is_empty());
            r.world.entities.set_position(1, final_point);
            let frame = advance(r, rx, 1);
            let impacts = hits(&frame);
            let buffs = frame
                .iter()
                .filter_map(grant)
                .map(|b| b.prefix)
                .filter(|b| b.target == 1501 && b.source == 1500)
                .collect::<Vec<_>>();
            let marked = |def: Def| {
                buffs
                    .iter()
                    .filter(|b| b.definition == def.as_raw())
                    .copied()
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                marked(Def::Stunned).len(),
                usize::from(test < 2),
                "case {test} {buffs:?}"
            );
            assert!(marked(Def::Slow).is_empty() && marked(Def::ReimFrostSlow).is_empty());
            let slow = marked(Def::ReimCSlow);
            assert_eq!(slow.len(), usize::from(test < 3));
            assert_eq!(impacts.len(), usize::from(test < 3));
            if test < 3 {
                assert_eq!((impacts[0].word, impacts[0].byte), (hit.word, hit.byte));
                damage.push(-impacts[0].operand);
            }
            if test == 0 {
                frost::expect_spell(&frame, &orig, 33527);
                assert_eq!(
                    slow[0].duration_bits,
                    grant(&orig[&33528]).unwrap().prefix.duration_bits
                );
                assert_eq!(
                    marked(Def::Stunned)[0].duration_bits,
                    grant(&orig[&33530]).unwrap().prefix.duration_bits
                );
                let reconnect = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0);
                assert!(
                    reconnect
                        .iter()
                        .filter_map(grant)
                        .any(|b| b.prefix == slow[0])
                );
            }
            sent.extend(frame);
            sent.extend(advance(r, rx, 4 * TICK_HZ));
            assert_eq!(hits(&sent).len(), impacts.len());
            verify_cleanup(
                &orig,
                &[33529, 33550, 33551, 34032, 34035],
                field.actor,
                &sent,
            );
        });
    }
    assert!(damage[1] > damage[0] && damage[0] > damage[2], "{damage:?}");
    assert!(
        (damage[2] / damage[1] - 4. / 7.).abs() < 0.001,
        "{damage:?}"
    );
}
