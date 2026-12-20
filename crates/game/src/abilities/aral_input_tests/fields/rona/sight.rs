//! ARAL 04. Sight belongs to the victim of each individual area hit.
use super::*;

fn samples() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/rona_sight.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}

#[test]
fn every_recorded_rona_area_hit_uses_the_target_kind_for_its_sight() {
    let f = samples();
    let mut pending = Vec::new();
    let mut totals = [[0; 2]; 3];
    for (&n, m) in &f {
        if let Some(a) = grant(m)
            && a.prefix.definition == Def::RevealToBestowersTeam.as_raw()
        {
            pending.push((a.prefix.source, a.prefix.target));
            continue;
        }
        if !m.is(Opcode::HealthImpact) {
            continue;
        }
        let h = ImpactBody::read_body(&m.body).unwrap();
        if h.operand >= 0. {
            continue;
        }
        assert_eq!((h.source, h.word), (1501, 74));
        let class = match h.target {
            1500..=1505 => {
                assert_eq!(pending, [(h.target, 1501), (1501, h.target)], "#{n}");
                0
            }
            2001..=2007 => {
                assert_eq!(pending, [(1501, h.target)], "#{n}");
                1
            }
            _ => {
                assert!(pending.is_empty(), "#{n}");
                2
            }
        };
        totals[class][usize::from(h.byte)] += 1;
        pending.clear();
    }
    assert!(pending.is_empty());
    assert_eq!(totals, [[24, 24], [17, 9], [10, 34]]);
}

fn check_tower_hit(sent: &[Message], f: &BTreeMap<usize, Message>, n: usize) {
    let got = ImpactBody::read_body(&sent[1].body).unwrap();
    let mut want = ImpactBody::read_body(&f[&n].body).unwrap();
    assert!(
        (got.operand - want.operand).abs() < 0.001,
        "#{n}: {got:?} vs {want:?}"
    );
    want.operand = got.operand;
    assert_eq!(got, want, "#{n}");
    for (i, row) in [(0, n - 1), (2, n + 1)] {
        let mut original = grant(&f[&row]).unwrap().prefix;
        let live = grant(&sent[i])
            .unwrap_or_else(|| panic!("missing #{row}: {sent:?}"))
            .prefix;
        original.instance = live.instance;
        assert_eq!(original, live, "#{row}");
    }
}

#[tokio::test]
async fn into_the_fray_tower_contacts_match_the_nine_recorded_hits_and_two_range_boundaries() {
    let mut f = samples();
    f.extend(fixture());
    for (cast, tower, rank, levels, expected) in [
        (50552, 2007, 3, 1, &[50666, 50862][..]),
        (57203, 2006, 4, 2, &[][..]),
        (61292, 2006, 4, 2, &[61353][..]),
        (77968, 2006, 4, 3, &[78019, 78166][..]),
        (79839, 2005, 4, 3, &[79916, 80059][..]),
        (82094, 2004, 4, 3, &[82236, 82370][..]),
    ] {
        aral_with_opponent(
            EntityTemplate::Ardan,
            Some(EntityTemplate::Rona),
            |r, rx| {
                for second in [240, 360, 480].into_iter().take(levels) {
                    r.world.tick = second * TICK_HZ + TICK_HZ / 10 - 1;
                    advance(r, rx, 1);
                }
                let index = |r: &Room, wire: u32| {
                    r.world
                        .entities
                        .iter()
                        .position(|e| u32::from(wire_id(e.id)) == wire)
                        .unwrap()
                };
                for guard in tower + 1..=2007 {
                    let i = index(r, guard);
                    r.world.entities.set_hp(i, 0.);
                }
                let idx = index(r, tower);
                let slot = r
                    .world
                    .aral_structure_slot(r.world.entities[idx].id)
                    .unwrap();
                declare_victim(r, idx, slot);
                let aim = PlayPointAbilityBody::read_exact_or_padded(&f[&cast].body).unwrap();
                let start = PositionBody::read_body(&f[&(cast + 1)].body).unwrap();
                r.world.entities.set_ability_ranks(1, [rank, 0, 0]);
                r.world.entities.set_position(
                    1,
                    Position {
                        x: start.x,
                        y: start.y,
                    },
                );
                r.world.entities.set_max_hp(1, 10000.);
                r.world.entities.set_hp(1, 10000.);
                r.world
                    .command(
                        2,
                        Command::Cast {
                            slot: AbilitySlot::A,
                            target: CastTarget::Point(Position {
                                x: aim.coordinates[0],
                                y: aim.coordinates[2],
                            }),
                        },
                    )
                    .unwrap();
                let sent = advance(r, rx, 31);
                assert_eq!(contacts(&sent, Def::RonaRupturedGround).len(), 1, "#{cast}");
                let impacts = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        (m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body)
                                .is_ok_and(|h| (h.source, h.target, h.word) == (1501, tower, 74)))
                        .then_some(i)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    impacts.len(),
                    expected.len(),
                    "#{cast} {:?}",
                    r.world.entities.position(1)
                );
                for (i, &n) in impacts.into_iter().zip(expected) {
                    check_tower_hit(&sent[i - 1..=i + 1], &f, n);
                }
                assert_eq!(
                    contacts(&sent, Def::RevealToBestowersTeam).len(),
                    expected.len(),
                    "#{cast}"
                );
                assert!(contacts(&sent, Def::RonaStandingOnRupturedGround).is_empty());
                assert!(contacts(&sent, Def::RonaRupturedGroundFortifiedHealth).is_empty());
            },
        );
    }
}
