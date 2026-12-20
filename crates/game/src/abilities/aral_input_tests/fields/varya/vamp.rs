//! Absolute counters on absorbed contacts and before target feedback.
use super::*;
use halcyon_sim::BasicItem;

fn samples(game: u8) -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/blocked_vamp.tsv"
    ))
    .filter_map(|(g, n, m)| (g == game).then_some((n, m)))
    .collect()
}

#[test]
fn blocked_vamp_reports_the_current_meter_and_landed_eve_precedes_all_22_lockouts() {
    let eve = samples(0);
    let serpent = samples(4);
    for (f, grant_at, definition, updates) in [
        (
            &eve,
            62273,
            Def::ItemEveOfHarvest,
            &[
                (65357, 65450),
                (82008, 82102),
                (83062, 83072),
                (84987, 84991),
                (85402, 85426),
                (85810, 85821),
                (100647, 100666),
            ][..],
        ),
        (
            &serpent,
            62085,
            Def::ItemSerpentMask,
            &[(84543, 84627), (98794, 98960)][..],
        ),
    ] {
        let meter = grant(&f[&grant_at]).unwrap().prefix;
        assert_eq!(meter.definition, definition.as_raw());
        for &(before, after) in updates {
            let prior = f[&before].buff_stack().unwrap();
            let next = f[&after].buff_stack().unwrap();
            assert_eq!((next.target, next.instance), (meter.target, meter.instance));
            assert_eq!(prior, next, "#{after}");
        }
    }
    let mut landed = 0;
    for (&n, m) in &eve {
        if m.buff_stack().is_none()
            || !eve
                .get(&(n + 1))
                .and_then(grant)
                .is_some_and(|b| b.prefix.definition == Def::IdrisABarrierLockout.as_raw())
        {
            continue;
        }
        if n == 82102 {
            assert_eq!(m.buff_stack().unwrap().count, 318);
            continue;
        }
        assert!(eve[&(n - 1)].is(Opcode::HealthImpact));
        let h = ImpactBody::read_body(&eve[&(n - 1)].body).unwrap();
        assert_eq!((h.source, h.target), (1504, 1500));
        assert!(h.operand < 0.);
        assert!(eve[&(n + 2)].is(Opcode::HealthImpact));
        let heal = ImpactBody::read_body(&eve[&(n + 2)].body).unwrap();
        assert_eq!((heal.source, heal.target), (u32::MAX, 1504));
        assert!(heal.operand > 0.);
        landed += 1;
    }
    assert_eq!(landed, 22);
}

#[test]
fn eve_can_only_precede_feedback_delivered_for_the_same_adjacent_hit() {
    use crate::replication::impact::TargetFeedback;
    use halcyon_sim::ItemEvent;

    let f = samples(0);
    let hit = ImpactBody::read_body(&f[&83061].body).unwrap();
    let meter = f[&83062].buff_stack().unwrap();
    let feedback = TargetFeedback {
        event: 0,
        source: hit.source,
        target: hit.target,
        offset: 1,
    };
    for (last, event, source, target, extra, moved) in [
        (Some(feedback), 1, hit.source, Some(hit.target), false, true),
        (None, 1, hit.source, Some(hit.target), false, false),
        (Some(feedback), 1, hit.source, None, false, false),
        (
            Some(feedback),
            1,
            hit.target,
            Some(hit.target),
            false,
            false,
        ),
        (
            Some(feedback),
            1,
            hit.source,
            Some(hit.source),
            false,
            false,
        ),
        (
            Some(feedback),
            2,
            hit.source,
            Some(hit.target),
            false,
            false,
        ),
        (Some(feedback), 1, hit.source, Some(hit.target), true, false),
    ] {
        let mut batch = vec![f[&83061].clone(), f[&83063].clone()];
        if extra {
            batch.push(f[&83064].clone());
        }
        let item = ItemEvent::EquipmentCapacity {
            actor: source,
            kind: BasicItem::EveOfHarvest,
            count: u16::try_from(meter.count).unwrap(),
            impact_target: target,
        };
        let mut expected = batch.clone();
        expected.insert(if moved { 1 } else { batch.len() }, f[&83062].clone());
        TargetFeedback::equipment(last, &mut batch, event, &item, [f[&83062].clone()]);
        assert_eq!(batch, expected);
    }
}

#[tokio::test]
async fn varya_spear_orders_the_eve_meter_before_idris_feedback_and_true_sight() {
    let f = samples(0);
    let input = stun_fixture();
    for blocked in [false, true] {
        aral_with_opponent(
            EntityTemplate::Varya,
            Some(EntityTemplate::Idris),
            |r, rx| {
                equip_at_base(r, 0, BasicItem::EveOfHarvest);
                if blocked {
                    equip_at_base(r, 1, BasicItem::SeraphicShell);
                }
                prepared_spear(r, 20);
                r.world.entities.set_ability_ranks(1, [1, 0, 0]);
                r.world.entities.set_hp(0, 100.);
                let initial = r.world.vamp_capacity(1, BasicItem::EveOfHarvest).unwrap();
                let mut defender = watch(r, &[]);
                r.receive(0, 0, input[&5279].clone()).unwrap();
                let caster = advance(r, rx, TICK_HZ + 10);
                let remaining = r.world.vamp_capacity(1, BasicItem::EveOfHarvest).unwrap();
                assert_eq!(initial == remaining, blocked);
                for sent in [caster, drain(&mut defender)] {
                    let start = at(&sent, Def::VaryaSpearImpact);
                    let sight = at(&sent, Def::RevealToBestowersTeamTrueSight);
                    let contact = &sent[start..=sight];
                    let lockout = contact
                        .iter()
                        .position(|m| {
                            grant(m).is_some_and(|b| {
                                b.prefix.definition == Def::IdrisABarrierLockout.as_raw()
                                    && b.prefix.source == 1501
                            })
                        })
                        .unwrap_or_else(|| panic!("missing 826 {contact:?}"));
                    let meter = contact[lockout - 1]
                        .buff_stack()
                        .unwrap_or_else(|| panic!("missing 0443 before 826 {contact:?}"));
                    assert_eq!((meter.target, meter.count), (1500, u32::from(remaining)));
                    compare_marker(&contact[lockout], &f[&82103], 1501, 1501, None);
                    compare_marker(&contact[contact.len() - 1], &f[&82104], 1501, 1500, None);
                    if blocked {
                        assert_eq!(contact.len(), 10, "{contact:?}");
                        for (j, n) in (82095..=82104).enumerate() {
                            assert_eq!(contact[j].opcode, f[&n].opcode, "#{n}");
                        }
                        for (j, n, target, source) in [
                            (0, 82095, 1501, 1500),
                            (3, 82098, 1501, 1501),
                            (4, 82099, 1500, 1501),
                            (5, 82100, 1501, 1500),
                        ] {
                            compare_marker(&contact[j], &f[&n], target, source, None);
                        }
                        assert!(!contact.iter().any(|m| m.is(Opcode::HealthImpact)));
                    } else {
                        compare_hit(&contact[lockout - 2], &f[&100700], 1501);
                        assert!(contact[lockout + 1].is(Opcode::HealthImpact));
                        let heal = ImpactBody::read_body(&contact[lockout + 1].body).unwrap();
                        assert_eq!((heal.source, heal.target), (u32::MAX, 1500));
                        assert!(heal.operand > 0.);
                    }
                }
            },
        );
    }
}

#[tokio::test]
async fn varya_storm_repeats_eve_after_a_platform_hit_without_restoring_the_opening_balance() {
    let f = samples(0);
    aral(EntityTemplate::Varya, |r, _| {
        equip_at_base(r, 0, BasicItem::EveOfHarvest);
        r.world
            .entities
            .set_position(0, Position { x: -36., y: 4. });
        // This room visits enemy seats in reverse order. Put the exposed
        // victim in seat 5 so the blocked hit follows the paid hit.
        r.world.entities.set_position(5, Position { x: 22., y: 4. });
        r.world.entities.set_hp(0, 100.);
        let (_, mut owner) = take_scene(r, 0);
        let before = r.world.vamp_capacity(1, BasicItem::EveOfHarvest).unwrap();
        super::storm::storm(r);
        let hit = (0..5 * TICK_HZ)
            .map(|_| advance(r, &mut owner, 1))
            .find(|batch| strike_on(batch, Def::VaryaStrikeHitA, 1503).is_some())
            .unwrap();
        let i = strike_on(&hit, Def::VaryaStrikeHitA, 1505).unwrap();
        let j = strike_on(&hit, Def::VaryaStrikeHitA, 1503).unwrap();
        assert!(i < j, "{hit:?}");
        compare_marker(&hit[j], &f[&84989], 1503, 1500, None);
        compare_debit(&hit[j + 1], &f[&84990], 1503);
        let count = hit[j + 2]
            .buff_stack()
            .unwrap_or_else(|| panic!("expected platform 0443: {hit:?}"));
        let previous = hit[i..j].iter().find_map(Message::buff_stack).unwrap();
        assert_eq!(previous, count);
        assert!(count.count < u32::from(before));
        assert_eq!(
            count.count,
            u32::from(r.world.vamp_capacity(1, BasicItem::EveOfHarvest).unwrap())
        );
    });
}
