//! Independent 042E positions for moving and stationary contacts. The
//! other seven recorded dashes have no precise recipient fix at release.
use super::*;

type Samples = BTreeMap<usize, Message>;

fn position(message: &Message, actor: u32) -> Position {
    assert!(message.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&message.body).unwrap();
    assert_eq!(p.actor, actor);
    Position { x: p.x, y: p.y }
}

#[test]
fn rona_foesplitter_uses_the_full_vector_for_all_nineteen_recorded_dash_speeds() {
    let mut origin = None;
    let mut dashes = 0;
    for (n, m) in records() {
        if m.is(Opcode::MoveToCorrection) {
            let p = PositionBody::read_body(&m.body).unwrap();
            if p.actor == 1501 {
                origin = Some(p);
            }
        }
        if let Some(dash) = m.forced_move() {
            let p = origin.take().unwrap();
            let [x, height, z] = dash.destination;
            let length = (x - p.x).hypot(z - p.y).hypot(height);
            assert_eq!(dash.actor, 1501);
            assert!((length / dash.speed - 0.29).abs() < 0.00001, "#{n}");
            dashes += 1;
        }
    }
    assert_eq!(dashes, 19);
}

fn recipient(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    target: u32,
    anchor: Option<&Message>,
) -> usize {
    let Some(fix) = anchor else {
        // Rona is the other team in the recording. Keep the original
        // structure, layout slot and coordinates, only swap ownership.
        let i = r
            .world
            .entities
            .iter()
            .position(|e| {
                u32::from(wire_id(e.id)) == target && matches!(e.kind, Kind::Tower | Kind::Crystal)
            })
            .unwrap();
        r.world.entities[i].team = 1;
        let slot = r.world.aral_structure_slot(r.world.entities[i].id).unwrap();
        declare_victim(r, i, slot);
        return i;
    };
    let i = if target > 1505 {
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        let i = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        r.world.entities.set_max_hp(i, 3000.);
        r.world.entities.set_hp(i, 3000.);
        declare_victim(r, i, 52);
        i
    } else {
        1
    };
    r.world.entities.set_position(i, position(fix, target));
    i
}

fn check_play(sent: &[Message], f: &Samples, n: usize, target: u32) {
    let mut sample = play(&f[&n]).unwrap();
    sample.actor = 1500;
    sample.target = target;
    let at = sent
        .iter()
        .position(|m| play(m) == Some(sample))
        .unwrap_or_else(|| panic!("no play #{n}"));
    assert_eq!(
        position(&sent[at + 1], 1500),
        position(&f[&(n + 1)], 1501),
        "#{n}"
    );
    check_contact(&sent[at + 2], &f[&(n + 2)], 1500);
    if let Some(sight) = f.get(&(n + 3)).filter(|m| grant(m).is_some()) {
        check_contact(&sent[at + 3], sight, 1500);
    } else {
        assert!(contacts(sent, Def::GloballyVisible).is_empty(), "#{n}");
    }
}

fn send(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    f: &Samples,
    n: usize,
    i: usize,
    bot: bool,
) -> Vec<Message> {
    let sample = play(&f[&n]).unwrap();
    let target = r.world.entities[i].id;
    let point = r.world.entities.position(i);
    let origin = position(&f[&(n + 1)], 1501);
    let rank = f
        .range(..n)
        .filter(|(_, m)| m.is(Opcode::GrantAbility))
        .count() as u8;
    r.world.entities.set_ability_ranks(0, [1, rank, 1]);
    r.world.entities.set_position(0, origin);
    r.world.entities.set_position(2, point);
    let mapped = u32::from(wire_id(target));
    if bot {
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Entity(target),
                },
            )
            .unwrap();
    } else {
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                selector: sample.selector,
                target: mapped,
            }
            .encode_padded(),
        )
        .unwrap();
        assert!(
            r.seats[0].native_abilities.catalog_cast.is_some(),
            "rejected #{n}"
        );
    }
    let mut sent = Vec::new();
    for _ in 0..TICK_HZ / 2 {
        if r.world.entities[i].kind == Kind::Minion {
            r.world.entities.set_order(i, Command::Stop);
            r.world.entities.set_position(i, point);
        }
        sent.extend(advance(r, rx, 1));
    }
    check_play(&sent, f, n, mapped);
    sent
}

fn replay(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    f: &Samples,
    n: usize,
    anchor: Option<usize>,
    bot: bool,
) {
    let sample = play(&f[&n]).unwrap();
    let i = recipient(r, rx, sample.target, anchor.map(|k| &f[&k]));
    let origin = position(&f[&(n + 1)], 1501);
    let sent = send(r, rx, f, n, i, bot);
    let expected = f.range(n..n + 14).find_map(|(_, m)| m.forced_move());
    let mut moves = sent
        .iter()
        .filter_map(Message::forced_move)
        .filter(|m| m.actor == 1500);
    let dest = if let Some(expected) = expected {
        let actual = moves.next().unwrap_or_else(|| panic!("missing dash #{n}"));
        assert_eq!(actual.mode, expected.mode);
        assert!(
            (actual.speed - expected.speed).abs() < 0.002,
            "#{n}: {actual:?} vs {expected:?}"
        );
        near(actual.destination, expected.destination);
        Position {
            x: expected.destination[0],
            y: expected.destination[2],
        }
    } else {
        origin
    };
    assert!(moves.next().is_none(), "unexpected move #{n}");
    let landing = r.world.entities.position(0);
    assert!(
        (landing.x - dest.x).hypot(landing.y - dest.y) < 0.001,
        "landing #{n}: {landing:?} vs {dest:?}"
    );
}

#[tokio::test]
async fn rona_second_hit_projects_the_selected_hero_or_minion_for_both_control_paths() {
    let f: Samples = records().collect();
    for (first, before, second, after) in [(4995, 4989, 5346, 5271), (93512, 93518, 93867, 93906)] {
        for bot in [false, true] {
            aral(EntityTemplate::Rona, |r, rx| {
                let target = play(&f[&first]).unwrap().target;
                let i = recipient(r, rx, target, Some(&f[&before]));
                send(r, rx, &f, first, i, bot);
                let next = play(&f[&second]).unwrap().target;
                let j = if target == next {
                    i
                } else {
                    declare_victim(r, 3, 19);
                    3
                };
                r.world.entities.set_position(j, position(&f[&after], next));
                let sent = send(r, rx, &f, second, j, bot);
                assert!(
                    sent.iter()
                        .all(|m| m.forced_move().is_none_or(|d| d.actor != 1500))
                );
                assert_eq!(r.world.kit_resource(1), 0.);
            });
        }
    }
}

#[tokio::test]
async fn rona_foesplitter_replays_independent_hero_minion_tower_and_crystal_positions() {
    let f: Samples = records().collect();
    // The first twelve pairs have a dash. The other fourteen are in reach.
    for (n, anchor) in [
        (9257, Some(9263)),
        (14189, Some(14188)),
        (18419, Some(18417)),
        (22862, Some(22860)),
        (30494, None),
        (41108, Some(41114)),
        (53284, Some(53296)),
        (72031, Some(72027)),
        (77162, Some(77148)),
        (83424, None),
        (93512, Some(93518)),
        (98882, Some(98922)),
        (4995, Some(4989)),
        (12023, Some(12013)),
        (34235, Some(34239)),
        (42689, Some(42668)),
        (46358, Some(46211)),
        (47982, Some(47874)),
        (50109, Some(50085)),
        (51432, None),
        (54319, Some(54235)),
        (58787, Some(58794)),
        (69943, Some(69836)),
        (73613, Some(73504)),
        (78362, None),
        (82380, None),
    ] {
        aral(EntityTemplate::Rona, |r, rx| {
            replay(r, rx, &f, n, anchor, false)
        });
    }
    aral(EntityTemplate::Rona, |r, rx| {
        replay(r, rx, &f, 98882, Some(98922), true)
    });
}
