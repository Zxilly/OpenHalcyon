//! ARAL 04. Both sides see the contact while Shroud prevents HP loss.
use super::*;
use halcyon_protocol::{AttributeChange, ModifyCooldownBody, PlayTargetAbilityBody};
use halcyon_sim::BasicItem;

type Samples = BTreeMap<usize, Message>;

fn samples() -> Samples {
    [
        include_str!("../../../../modes/aral/fixtures/blocked_vamp.tsv"),
        include_str!("../../../../modes/aral/fixtures/rona_ground.tsv"),
        include_str!("../../../../modes/aral/fixtures/rona_red_mist.tsv"),
        include_str!("../../../../modes/aral/fixtures/rona_second_hit.tsv"),
    ]
    .into_iter()
    .flat_map(fixtures::indexed)
    .filter_map(|(game, n, msg)| (game == 4).then_some((n, msg)))
    .collect()
}

fn request(f: &Samples, r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, n: usize) -> Message {
    if f[&n].is(Opcode::PlayPointAbility) {
        let p = PlayPointAbilityBody::read_exact_or_padded(&f[&n].body).unwrap();
        let pos = PositionBody::read_body(&f[&(n + 1)].body).unwrap();
        r.world
            .entities
            .set_position(0, Position { x: pos.x, y: pos.y });
        r.world.entities.set_position(
            1,
            Position {
                x: p.coordinates[0],
                y: p.coordinates[2],
            },
        );
        return RequestPointAbilityBody {
            coordinates: p.coordinates,
            selector: p.selector,
        }
        .encode_padded();
    }
    let play = PlayTargetAbilityBody::read_exact_or_padded(&f[&n].body).unwrap();
    let target = if play.target == u32::MAX {
        red_mist::prepare(r, rx, 3);
        u32::MAX
    } else {
        1501
    };
    RequestTargetAbilityBody {
        selector: play.selector,
        target,
    }
    .encode_padded()
}

fn check(actual: &Message, expected: &Message, n: usize, count: u16) {
    let local = |wire| match wire {
        1501 => 1500,
        1500 | 1504 => 1501,
        _ => panic!("unknown actor {wire}"),
    };
    assert_eq!(actual.opcode, expected.opcode, "#{n}: {actual:?}");
    if let Some(b) = grant(expected) {
        let mut want = b.prefix;
        let got = grant(actual).unwrap();
        want.source = local(want.source);
        want.target = local(want.target);
        want.instance = got.prefix.instance;
        assert_eq!((got.prefix, got.extras), (want, b.extras), "#{n}");
    } else if let Some(mut attr) = AttributeChange::read(expected) {
        attr.actor = local(attr.actor);
        assert_eq!(AttributeChange::read(actual), Some(attr), "#{n}");
    } else if let Some(mut rage) = ResourceChange::read(expected) {
        rage.actor = local(rage.actor);
        assert_eq!(ResourceChange::read(actual), Some(rage), "#{n}");
    } else if let Some(meter) = expected.buff_stack() {
        let got = actual.buff_stack().unwrap();
        assert_eq!(
            (got.target, got.count),
            (local(meter.target), u32::from(count)),
            "#{n}"
        );
    } else {
        assert!(expected.is(Opcode::ModifyCooldown));
        let mut timer = ModifyCooldownBody::read_exact_or_padded(&expected.body).unwrap();
        timer.owner = local(timer.owner);
        assert_eq!(actual, &timer.encode_padded(), "#{n}");
    }
}

#[tokio::test]
async fn rona_shroud_tests_both_foesplitter_components_and_preserves_sight_meter_and_rage_order() {
    let f = samples();
    for (cast, observations) in [
        (93353, &[93432, 93433, 93434, 93435, 93436, 93437][..]),
        (
            98882,
            &[
                98955, 98956, 98957, 98958, 98959, 98960, 98963, 98964, 98967, 98968,
            ][..],
        ),
        (84534, &[84623, 84624, 84625, 84626, 84627][..]),
    ] {
        aral_with_opponent(
            EntityTemplate::Rona,
            Some(EntityTemplate::Ardan),
            |r, rx| {
                r.world.entities.set_ability_ranks(0, [4, 5, 3]);
                equip_at_base(r, 0, BasicItem::SerpentMask);
                equip_at_base(r, 1, BasicItem::SeraphicShell);
                let input = request(&f, r, rx, cast);
                let initial = r.world.vamp_capacity(1, BasicItem::SerpentMask).unwrap();
                let mut defender = watch_from(r, 1);
                r.visible[1].extend([1, 2]);
                r.receive(0, 0, input).unwrap();
                let owner = advance(r, rx, TICK_HZ / 2 + 4);
                let witness = std::iter::from_fn(|| defender.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .collect::<Vec<_>>();
                assert_eq!(
                    r.world.vamp_capacity(1, BasicItem::SerpentMask),
                    Some(initial)
                );
                for sent in [owner, witness] {
                    assert!(
                        hits(&sent, 1501).is_empty(),
                        "#{cast}: {:?}",
                        hits(&sent, 1501)
                    );
                    let marker = sent
                        .iter()
                        .position(|m| {
                            grant(m).is_some_and(|b| {
                                b.prefix.definition == Def::ItemSeraphicShellIsActive.as_raw()
                            })
                        })
                        .unwrap_or_else(|| panic!("missing Shroud #{cast}: {sent:?}"));
                    let start = marker - if cast == 84534 { 1 } else { 2 };
                    for (i, &n) in observations.iter().enumerate() {
                        check(&sent[start + i], &f[&n], n, initial);
                    }
                    assert_eq!(contacts(&sent, Def::RevealToBestowersTeam).len(), 2);
                }
            },
        );
    }
}
