//! ARAL 04. The original Lorelai is remapped from 1502 to input seat 1500.
use super::*;
use halcyon_protocol::{AttributeChange, BuffDefinition as Def, ImpactBody};
use std::collections::BTreeSet;

const POINT: Position = Position { x: 4., y: 4. };

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/lorelai_contacts.tsv"
    ))
    .map(|(_, n, msg)| (n, msg))
    .collect()
}

fn matches_def(message: &Message, def: Def) -> bool {
    grant(message).is_some_and(|g| g.prefix.definition == def.as_raw())
}

fn check_marker(message: &Message, sample: &Message, target: u32) -> u32 {
    let got = grant(message).unwrap();
    let mut expected = grant(sample).unwrap();
    assert_eq!(message.opcode, sample.opcode);
    assert_eq!(
        Def::from_raw(expected.prefix.definition).unwrap().as_raw(),
        got.prefix.definition
    );
    expected.prefix.target = target;
    expected.prefix.source = 1500;
    expected.prefix.instance = got.prefix.instance;
    assert_eq!(got.prefix, expected.prefix);
    got.prefix.instance
}

fn both(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    peer: &mut mpsc::Receiver<Delivery>,
    ticks: u64,
) -> [Vec<Message>; 2] {
    let own = advance(r, rx, ticks);
    let mut other = Vec::new();
    while let Ok(batch) = peer.try_recv() {
        other.extend(batch.into_records());
    }
    [own, other]
}

fn prepare(r: &mut Room) {
    r.world.entities.set_ability_ranks(0, [2, 2, 1]);
    r.world.entities.set_level(0, 7);
    r.world.entities.set_energy(0, 500.);
    r.visible[1].extend([1, 2]);
}

fn point_cast(r: &mut Room, selector: u8) {
    r.receive(
        0,
        0,
        RequestPointAbilityBody {
            coordinates: [POINT.x, 0., POINT.y],
            selector,
        }
        .encode_padded(),
    )
    .unwrap();
}

fn impact(message: &Message) -> Option<ImpactBody> {
    message
        .is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&message.body).unwrap())
        .filter(|b| b.source == 1500 && b.operand < 0.)
}

#[tokio::test]
async fn fish_food_joins_both_sight_lines_when_a_hero_enters_after_the_snap() {
    use halcyon_protocol::VisibilityBody;

    let recorded = fixture();
    let parse = |m: &Message| VisibilityBody::read_body(&m.body).unwrap();
    for distant in [false, true] {
        aral(EntityTemplate::Lorelai, |r, rx| {
            prepare(r);
            let mut peer = watch_from(r, 1);
            r.world.entities.set_position(1, Position { x: 12., y: 4. });
            point_cast(r, 0);
            for sent in both(r, rx, &mut peer, 17) {
                assert!(
                    !sent
                        .iter()
                        .any(|m| impact(m).is_some_and(|b| b.target == 1501))
                );
            }
            if distant {
                r.world
                    .entities
                    .set_position(0, Position { x: -35., y: 4. });
            }
            r.world.clear_attack_reveal(1);
            r.world.clear_attack_reveal(2);
            r.world.entities.set_position(1, POINT);
            let _ = both(r, rx, &mut peer, 3);
            if distant {
                assert!(!r.world.visible_index(0, 1));
                assert!(!r.world.visible_index(1, 0));
            }
            let deliveries = both(r, rx, &mut peer, 1);
            assert!(r.world.visible_index(0, 1));
            assert!(r.world.visible_index(1, 0));
            for (seat, sent) in deliveries.iter().enumerate() {
                let hit = sent
                    .iter()
                    .position(|m| impact(m).is_some_and(|b| b.target == 1501))
                    .unwrap();
                for (offset, target, source) in [(2, 1500, 1501), (1, 1501, 1500)] {
                    let got = grant(&sent[hit - offset]).unwrap().prefix;
                    let expected = grant(&recorded[&(65616 - offset)]).unwrap().prefix;
                    assert_eq!((got.source, got.target), (source, target));
                    assert_eq!(
                        (got.definition, got.duration_bits),
                        (expected.definition, expected.duration_bits)
                    );
                }
                assert!(!sent.iter().any(|m| matches_def(m, Def::Stunned)));
                let (actor, before, after) = if seat == 0 {
                    (1501, 65547, 65641)
                } else {
                    (1500, 65517, 65640)
                };
                let expected = parse(&recorded[&after]);
                assert_ne!(expected.masks, parse(&recorded[&before]).masks);
                let row = sent
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyVisibility))
                    .map(parse)
                    .find(|row| row.actor == actor && usize::from(row.index) == seat + 1)
                    .unwrap_or_else(|| panic!("no sight change for {actor} on seat {seat}"));
                assert_eq!((row.state, row.masks), (expected.state, expected.masks));
            }
        });
    }
}

#[tokio::test]
async fn fish_food_interrupts_before_the_snap_and_arms_before_the_first_pulse() {
    let recorded = fixture();
    aral_with_opponent(
        EntityTemplate::Lorelai,
        Some(EntityTemplate::Karas),
        |r, rx| {
            prepare(r);
            let mut peer = watch_from(r, 1);
            point_cast(r, 0);
            for sent in both(r, rx, &mut peer, 17) {
                let marker = |def| {
                    sent.iter()
                        .position(|m| matches_def(m, def))
                        .unwrap_or_else(|| panic!("missing {def:?} in {sent:?}"))
                };
                let warning = marker(Def::LorelaiFishFoodDelay);
                let stun = marker(Def::Stunned);
                let active = marker(Def::LorelaiFishFoodDamagePerSecond);
                let hits = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| Some((i, impact(m)?)))
                    .collect::<Vec<_>>();
                assert_eq!(hits.len(), 2);
                let (snap, a) = hits[0];
                let (pulse, b) = hits[1];
                assert!(warning < stun && stun < snap && snap < active && active < pulse);
                let child = grant(&sent[warning]).unwrap().prefix.target;
                check_marker(&sent[stun], &recorded[&23923], 1501);
                check_marker(&sent[active], &recorded[&23943], child);
                assert!(sent[stun + 1].is(Opcode::MoveToCorrection));
                assert!(sent[stun + 2].is(Opcode::CancelAbility));
                let mut reveal_ids = BTreeSet::new();
                for (hit, n) in [(snap, 23942), (pulse, 23946)] {
                    for (offset, target, source) in [(2, 1500, 1501), (1, 1501, 1500)] {
                        let reveal = grant(&sent[hit - offset])
                            .expect("missing paired sight")
                            .prefix;
                        let expected = grant(&recorded[&(n - offset)]).unwrap().prefix;
                        assert_eq!((reveal.target, reveal.source), (target, source));
                        assert_eq!(
                            (reveal.definition, reveal.duration_bits),
                            (expected.definition, expected.duration_bits)
                        );
                        assert!(reveal_ids.insert(reveal.instance));
                    }
                }
                for (actual, n) in [(a, 23942), (b, 23946)] {
                    let expected = ImpactBody::read_body(&recorded[&n].body).unwrap();
                    assert_eq!((actual.source, actual.target), (1500, 1501));
                    assert_eq!(
                        (actual.word, actual.byte, actual.flag),
                        (expected.word, expected.byte, expected.flag)
                    );
                }
                // The victim's level can differ from the recording, so compare
                // both operands after eliminating that common defense factor.
                let ratio = |n| ImpactBody::read_body(&recorded[&n].body).unwrap().operand;
                assert!((b.operand / a.operand - ratio(23946) / ratio(23942)).abs() < 0.0001);
            }
            for sent in both(r, rx, &mut peer, 3) {
                assert!(sent.iter().all(|m| impact(m).is_none()));
            }
            for sent in both(r, rx, &mut peer, 1) {
                let hits = sent.iter().filter_map(impact).collect::<Vec<_>>();
                assert_eq!(hits.len(), 1);
                assert_eq!(
                    hits[0].word,
                    ImpactBody::read_body(&recorded[&23999].body).unwrap().word
                );
                assert!(!sent.iter().any(|m| matches_def(m, Def::Stunned)));
            }
        },
    );
}

#[tokio::test]
async fn splashdown_refreshes_two_compact_contacts_without_a_second_generic_slow() {
    let recorded = fixture();
    aral(EntityTemplate::Lorelai, |r, rx| {
        prepare(r);
        r.world.entities.set_position(2, POINT);
        declare_victim(r, 2, 18);
        let mut peer = watch_from(r, 1);
        point_cast(r, 1);
        let mut instances = BTreeSet::new();
        for sent in both(r, rx, &mut peer, 19) {
            assert!(sent.iter().any(|m| matches_def(m, Def::LorelaiSplashdown)));
            assert!(
                !sent
                    .iter()
                    .any(|m| matches_def(m, Def::LorelaiSplashdownSlow))
            );
        }
        for (step, index) in [(1, None), (2, Some(24814)), (3, None), (4, Some(24831))] {
            let [own, other] = both(r, rx, &mut peer, 1);
            for sent in [&own, &other] {
                let slows = sent
                    .iter()
                    .filter(|m| matches_def(m, Def::LorelaiSplashdownSlow))
                    .collect::<Vec<_>>();
                assert_eq!(slows.len(), usize::from(index.is_some()), "step {step}");
                if let Some(idx) = index {
                    check_marker(slows[0], &recorded[&idx], 1501);
                    assert_eq!(
                        sent.iter()
                            .filter_map(grant)
                            .filter(|b| b.prefix.target == 1501 && b.prefix.source == 1500)
                            .count(),
                        1
                    );
                }
            }
            if let Some(idx) = index {
                for (kind, sample, target) in [
                    (Def::LorelaiSplashdownSlow, idx, 1501),
                    (Def::LorelaiSplashdownSpeedBoost, idx + 1, 1502),
                ] {
                    let msg = own.iter().find(|m| matches_def(m, kind)).unwrap();
                    assert!(instances.insert(check_marker(msg, &recorded[&sample], target)));
                }
            }
        }
        assert_eq!(instances.len(), 4);
    });
}

#[tokio::test]
async fn water_source_references_the_declared_pool_and_brackets_each_crystal_window() {
    let recorded = fixture();
    aral(EntityTemplate::Lorelai, |r, rx| {
        prepare(r);
        r.world.entities.set_position(1, Position { x: 10., y: 4. });
        point_cast(r, 0);
        let active = advance(r, rx, 17);
        let child = active
            .iter()
            .filter_map(spawn)
            .find(|s| s.template == u32::from(Child::LorelaiFishFood.as_raw()))
            .unwrap()
            .actor;
        let mut instances = BTreeSet::new();
        let mut references = recorded
            .values()
            .filter(|m| matches_def(m, Def::LorelaiWaterSourceEmpowered));
        let changes =
            |m: &Message| AttributeChange::read(m).filter(|a| a.actor == 1500 && a.index == 5);
        for step in 1..=32 {
            if matches!(step, 1 | 21) {
                r.world.entities.set_position(0, POINT);
            } else if matches!(step, 15 | 29) {
                r.world.entities.set_position(0, Position { x: 0., y: 4. });
            }
            let out = advance(r, rx, 1);
            let marks = out
                .iter()
                .filter(|m| matches_def(m, Def::LorelaiWaterSourceEmpowered))
                .collect::<Vec<_>>();
            let expected = step % 2 == 0 && ((2..=14).contains(&step) || (22..=28).contains(&step));
            assert_eq!(marks.len(), usize::from(expected), "step {step}");
            if expected {
                let sample = references.next().unwrap();
                let mut extras = grant(sample).unwrap().extras.unwrap();
                assert_eq!(
                    extras.words[2],
                    grant(&recorded[&33451]).unwrap().prefix.target
                );
                extras.words[2] = child;
                assert!(instances.insert(check_marker(marks[0], sample, 1500)));
                assert_eq!(grant(marks[0]).unwrap().extras, Some(extras));
            }
            let delta = out.iter().filter_map(changes).collect::<Vec<_>>();
            if let Some(n) = match step {
                2 => Some(33984),
                18 => Some(34084),
                22 => Some(34129),
                32 => Some(34191),
                _ => None,
            } {
                let mut sample = AttributeChange::read(&recorded[&n]).unwrap();
                sample.actor = 1500;
                assert_eq!(delta, [sample], "step {step}");
                if expected {
                    let index = out
                        .iter()
                        .position(|m| matches_def(m, Def::LorelaiWaterSourceEmpowered))
                        .unwrap();
                    assert_eq!(changes(&out[index + 1]), Some(sample));
                }
            } else {
                assert!(delta.is_empty(), "step {step}");
            }
            if matches!(step, 15 | 18) {
                let resume = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0);
                let marks = resume
                    .iter()
                    .filter(|m| matches_def(m, Def::LorelaiWaterSourceEmpowered))
                    .collect::<Vec<_>>();
                assert_eq!(marks.len(), usize::from(step == 15));
                if let Some(mark) = marks.first() {
                    assert_eq!(grant(mark).unwrap().extras.unwrap().words[2], child);
                }
                assert!(resume.iter().all(|m| changes(m).is_none()));
            }
        }
        assert_eq!(instances.len(), 11);
        assert!(references.next().is_none());
    });
}

#[tokio::test]
async fn waterwall_has_one_barrier_then_drops_at_the_ally_before_the_expiry_debit() {
    let recorded = fixture();
    aral(EntityTemplate::Lorelai, |r, rx| {
        prepare(r);
        r.world.entities[2].type_id = EntityTemplate::Ringo.as_raw();
        r.world.entities.set_position(2, POINT);
        declare_victim(r, 2, 18);
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: 1502,
                selector: 2,
            }
            .encode_padded(),
        )
        .unwrap();
        let sent = advance(r, rx, 1);
        let marker = sent
            .iter()
            .position(|m| matches_def(m, Def::LorelaiWaterShield))
            .unwrap_or_else(|| panic!("no Waterwall in {sent:?}"));
        check_marker(&sent[marker], &recorded[&22193], 1502);
        let check_shield = |messages: &[Message], idx: usize| {
            let mut expected = ResourceChange::read(&recorded[&idx]).unwrap();
            expected.actor = 1502;
            let rows = messages
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let resource = ResourceChange::read(m)?;
                    (resource.actor == 1502 && resource.index == expected.index)
                        .then_some((i, resource))
                })
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1, "{idx}");
            assert_eq!(rows[0].1, expected);
            rows[0].0
        };
        assert!(marker < check_shield(&sent, 22194));
        let applied = sent
            .iter()
            .filter_map(grant)
            .filter(|b| b.prefix.target == 1502)
            .map(|b| b.prefix.definition)
            .collect::<Vec<_>>();
        assert_eq!(applied, [Def::LorelaiWaterShield.as_raw()]);
        let pos = Position { x: 6., y: 4. };
        r.world.entities.set_position(2, pos);
        let live = advance(r, rx, 4 * TICK_HZ - 1);
        assert!(!live.iter().any(|m| matches_def(m, Def::LorelaiSplashdown)));
        let end = advance(r, rx, 1);
        let pool = end
            .iter()
            .position(|m| matches_def(m, Def::LorelaiSplashdown))
            .unwrap();
        let born = spawn(&end[pool - 1]).unwrap();
        assert_eq!(born.template, spawn(&recorded[&22868]).unwrap().template);
        assert_eq!((born.position[0], born.position[2]), (pos.x, pos.y));
        check_marker(&end[pool], &recorded[&22869], born.actor);
        assert!(pool < check_shield(&end, 22870));
    });
}

#[tokio::test]
async fn waterwall_with_capacitor_shares_the_ally_plate_trigger() {
    // This loadout combines Waterwall with the independent Plate rule.
    // The recorded 04 caster herself had no Plate.
    use halcyon_protocol::ActorResource;
    use halcyon_sim::BasicItem;
    aral(EntityTemplate::Lorelai, |r, rx| {
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        r.world.entities.set_gold(0, 50_000);
        let hp = r.world.entities.max_hp(0);
        r.world.purchase(1, BasicItem::CapacitorPlate).unwrap();
        let health_bonus = r.world.entities.max_hp(0) - hp;
        prepare(r);
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        r.world.entities[2].type_id = EntityTemplate::Ringo.as_raw();
        r.world.entities.set_position(2, POINT);
        declare_victim(r, 2, 18);
        let mut ally = watch_from(r, 2);
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: 1502,
                selector: 2,
            }
            .encode_padded(),
        )
        .unwrap();
        for out in both(r, rx, &mut ally, 1) {
            let (i, delta) = out
                .iter()
                .enumerate()
                .find_map(|(i, m)| {
                    ResourceChange::read(m)
                        .filter(|c| c.actor == 1502 && c.resource() == ActorResource::Barrier)
                        .map(|delta| (i, delta))
                })
                .expect("ally barrier");
            assert!(
                (delta.value - (500. + 0.15 * health_bonus) * 1.15).abs() < 0.001,
                "{delta:?}, {health_bonus}"
            );
            for (offset, def) in [
                (1, Def::ItemCapacitorPlateLockout),
                (2, Def::ItemCapacitorPlateSpeedBoost),
            ] {
                let grant = grant(&out[i + offset]).unwrap().prefix;
                assert_eq!(
                    (grant.source, grant.target, grant.definition),
                    (1500, 1502, def.as_raw())
                );
            }
        }
    });
}

#[tokio::test]
async fn fish_food_stops_the_full_wave_before_damage_and_keeps_the_declared_child() {
    use halcyon_protocol::CancelAbilityBody;
    let mut original = fixture();
    original.extend(fixtures::indexed(LORELAI).map(|(_, n, m)| (n, m)));
    let pos = |n| {
        let body = PositionBody::read_body(&original[&n].body).unwrap();
        Position {
            x: body.x,
            y: body.y,
        }
    };
    aral(EntityTemplate::Lorelai, |r, rx| {
        prepare(r);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        let enemies = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| (e.kind == Kind::Minion && e.team == 1).then_some(idx))
            .collect::<Vec<_>>();
        assert_eq!(enemies.len(), 4);
        r.world.entities.set_position(0, pos(70518));
        r.receive(0, 0, original[&70515].clone()).unwrap();
        let before = advance(r, rx, 16);
        let child = before
            .iter()
            .find_map(|m| {
                grant(m)
                    .filter(|b| b.prefix.definition == Def::LorelaiFishFoodDelay.as_raw())
                    .map(|b| b.prefix.target)
            })
            .unwrap();
        let mut groups = BTreeMap::new();
        let mut leads = [70706, 70712].into_iter();
        for (index, actor) in enemies.into_iter().enumerate() {
            let n = match EntityTemplate::from_raw(r.world.entities[actor].type_id).unwrap() {
                EntityTemplate::RangedMinion => 70700,
                EntityTemplate::LeadMinion => leads.next().unwrap(),
                EntityTemplate::TankMinion => 70718,
                other => panic!("unexpected {other:?}"),
            };
            r.world.entities.set_position(actor, pos(n + 1));
            r.world.entities.set_max_hp(actor, 2000.);
            r.world.entities.set_hp(actor, 2000.);
            declare_victim(r, actor, 52 + index as u8);
            groups.insert(u32::from(wire_id(r.world.entities[actor].id)), n);
        }
        let out = advance(r, rx, 1);
        let hits = out
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((i, impact(m)?)))
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 8, "{hits:?}");
        assert!(!out.iter().filter_map(grant).any(|b| {
            b.prefix.definition == Def::RevealToBestowersTeam.as_raw()
                && (groups.contains_key(&b.prefix.target) || groups.contains_key(&b.prefix.source))
        }));
        let mut stuns = BTreeSet::new();
        for (i, message) in out.iter().take(hits[0].0).enumerate() {
            if !matches_def(message, Def::Stunned) {
                continue;
            }
            let target = grant(message).unwrap().prefix.target;
            assert!(stuns.insert(target));
            let n = groups[&target];
            check_marker(message, &original[&n], target);
            let correction = PositionBody::read_body(&out[i + 1].body).unwrap();
            assert_eq!(
                (correction.actor, correction.x, correction.y),
                (target, pos(n + 1).x, pos(n + 1).y)
            );
            for offset in 2..(if n == 70718 { 7 } else { 6 }) {
                assert!(out[i + offset].is(Opcode::CancelAbility));
                let mut expected =
                    CancelAbilityBody::read_exact_or_padded(&original[&(n + offset)].body).unwrap();
                expected.actor = target;
                assert_eq!(
                    CancelAbilityBody::read_exact_or_padded(&out[i + offset].body).unwrap(),
                    expected
                );
            }
        }
        assert_eq!(stuns.len(), 4);
        assert_eq!(hits[3].0 + 2, hits[4].0);
        check_marker(&out[hits[3].0 + 1], &original[&70729], child);
        for (step, (_, actual)) in hits.iter().enumerate() {
            let mut expected =
                ImpactBody::read_body(&original[&(70725 + step + usize::from(step >= 4))].body)
                    .unwrap();
            expected.target = actual.target;
            expected.source = 1500;
            assert_eq!(*actual, expected);
            assert_eq!(actual.target, hits[step % 4].1.target);
        }
    });
}
