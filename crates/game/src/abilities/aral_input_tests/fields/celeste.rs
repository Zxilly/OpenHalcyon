//! ARAL 01. The local control room uses actor 1500 in place of 1502.
use super::*;
use halcyon_protocol::{ImpactBody, StopActorBody};

mod julias_light;

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/celeste_stars.tsv"
    ))
    .chain(fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/celeste_blasts.tsv"
    )))
    .map(|(_, i, m)| (i, m))
    .collect()
}

fn directed(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(shot)) => Some(shot),
        _ => None,
    }
}

fn position(m: &Message) -> Position {
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn approach(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, from: Position, point: Position) {
    r.world.entities.set_position(0, from);
    r.world
        .command(1, halcyon_sim::Command::MoveTo(point))
        .unwrap();
    advance(r, rx, 2);
    assert!(r.world.entities.movement_step(0, r.world.tick).is_some());
}

#[tokio::test]
async fn celeste_replays_all_54_field_requests_including_out_of_range_aim() {
    // #35051 accepts the first request (#35046) from a rapid double tap.
    let rows = fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/celeste_casts.tsv"
    ))
    .collect::<Vec<_>>();
    assert_eq!(rows.len(), 54 * 5);
    for [
        (_, packet, request),
        (_, _, cost),
        (_, _, play),
        (_, _, anchor),
        (_, _, born),
    ] in rows.as_chunks::<5>().0
    {
        let mut debit = ResourceChange::read(cost).unwrap();
        debit.actor = 1500;
        let rank = match debit.value {
            -40. | -100. => 3,
            -45. => 4,
            -50. => 5,
            value => panic!("unexpected cost at #{packet}: {value}"),
        };
        aral(EntityTemplate::Celeste, |r, rx| {
            r.world.entities.set_ability_ranks(0, [rank, 1, 1]);
            r.world.entities.set_position(0, position(anchor));
            r.receive(0, 0, request.clone()).unwrap();
            let sent = advance(r, rx, 2);
            assert!(
                sent.iter()
                    .filter_map(ResourceChange::read)
                    .any(|cost| cost == debit),
                "#{packet}"
            );
            let expected = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
            let mut plays = sent.iter().filter(|m| m.is(Opcode::PlayPointAbility));
            let actual = plays
                .next()
                .unwrap_or_else(|| panic!("missing play for #{packet}"));
            assert!(plays.next().is_none(), "duplicate play for #{packet}");
            let actual = PlayPointAbilityBody::read_exact_or_padded(&actual.body).unwrap();
            assert_eq!((actual.actor, actual.selector), (1500, expected.selector));
            for (a, b) in actual.coordinates.into_iter().zip(expected.coordinates) {
                assert!((a - b).abs() < 0.00002, "#{packet} {a} vs {b}");
            }
            let sample = spawn(born).unwrap();
            let child = sent
                .iter()
                .filter_map(spawn)
                .find(|b| b.template == sample.template)
                .unwrap_or_else(|| panic!("no field for #{packet}"));
            near(child.position, sample.position);
        });
    }
}

#[tokio::test]
async fn celeste_solar_storm_replays_both_waves_and_each_independent_contact() {
    let orig: BTreeMap<_, _> = fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/celeste_solar_storm.tsv"
    ))
    .map(|(_, i, m)| (i, m))
    .collect();
    for (moving, request, launch, hit) in
        [(17282, 17322, 17420, true), (35265, 35385, 35525, false)]
    {
        aral_with_opponent(
            EntityTemplate::Celeste,
            Some(EntityTemplate::Reim),
            |r, rx| {
                r.world.entities.set_ability_ranks(0, [3, 1, 1]);
                for i in 1..r.world.entities.len() {
                    // Keep both teams out of the flight path and outside
                    // one another's attack range during the approach.
                    let x = if r.world.entities[i].team == 0 {
                        -48.
                    } else {
                        -15.
                    };
                    r.world.entities.set_position(i, Position { x, y: 4. });
                }
                let actor = position(&orig[&(request + 4)]);
                approach(r, rx, position(&orig[&moving]), actor);
                r.world.entities.set_position(0, actor);
                if hit {
                    r.world.entities.set_position(1, position(&orig[&17497]));
                    declare_victim(r, 3, 19);
                    r.world.entities.set_position(3, position(&orig[&17619]));
                }
                r.receive(0, 0, orig[&request].clone()).unwrap();
                let mut sent = advance(r, rx, 2);
                let play = sent
                    .iter()
                    .position(|m| m.is(Opcode::PlayPointAbility))
                    .unwrap();
                let mut debit = ResourceChange::read(&orig[&(request + 1)]).unwrap();
                debit.actor = 1500;
                assert_eq!(ResourceChange::read(&sent[play - 2]), Some(debit));
                let mut stop =
                    StopActorBody::read_exact_or_padded(&orig[&(request + 2)].body).unwrap();
                stop.actor = 1500;
                assert!(sent[play - 1].is(Opcode::StopActor));
                assert_eq!(
                    StopActorBody::read_exact_or_padded(&sent[play - 1].body).unwrap(),
                    stop
                );
                let aim =
                    PlayPointAbilityBody::read_exact_or_padded(&orig[&(request + 3)].body).unwrap();
                assert_eq!(
                    sent[play],
                    Message::ability_point_used(1500, aim.coordinates, aim.selector)
                );
                assert_eq!(sent[play + 1], Message::position(1500, actor.x, actor.y));
                check_marker(&sent[play + 2], &orig[&(request + 5)], 1500, 1500);
                sent.extend(advance(r, rx, 14));
                assert!(sent.iter().all(|m| directed(m).is_none()));
                let fired = advance(r, rx, 2);
                let wave: Vec<_> = fired.iter().filter_map(directed).collect();
                assert_eq!(wave.len(), 3);
                for (i, shot) in wave.iter().enumerate() {
                    let reference = directed(&orig[&(launch + i)]).unwrap();
                    assert_eq!(shot.profile_word, reference.profile_word);
                    assert_eq!(shot.operand, reference.operand);
                    assert_eq!(shot.slots, [16, 16]);
                    assert_eq!(shot.values[7], reference.values[7]);
                    for (x, y) in shot.values.into_iter().zip(reference.values) {
                        assert!((x - y).abs() < 0.0001, "#{launch} {x} vs {y}");
                    }
                }
                for m in fired.iter().filter(|m| directed(m).is_some()) {
                    assert!(crate::transport::recording::is_recordable_message(
                        m.clone()
                    ));
                }
                let contact = advance(r, rx, TICK_HZ);
                assert!(
                    sent[play + 1..]
                        .iter()
                        .chain(&fired)
                        .chain(&contact)
                        .all(|m| !m.is(Opcode::PlayPointAbility)),
                    "duplicate play for #{request}"
                );
                let extra_reveals = sent
                    .iter()
                    .chain(&fired)
                    .chain(&contact)
                    .filter_map(grant)
                    .filter(|g| {
                        matches!(g.prefix.target, 1500 | 1501)
                            && g.prefix.definition
                                == halcyon_protocol::BuffDefinition::Revealed.as_raw()
                    })
                    .collect::<Vec<_>>();
                assert!(
                    extra_reveals.is_empty(),
                    "#{request} duplicate 61: {extra_reveals:?}"
                );
                if hit {
                    let hits: Vec<_> = contact
                        .iter()
                        .enumerate()
                        .filter_map(|(i, m)| {
                            let body = m
                                .is(Opcode::HealthImpact)
                                .then(|| ImpactBody::read_body(&m.body).unwrap())?;
                            (body.source == 1500 && body.target == 1501).then_some((i, body))
                        })
                        .collect();
                    assert_eq!(hits.len(), 3, "{hits:?}");
                    assert!(hits[0].1.operand < hits[1].1.operand);
                    assert_eq!(hits[1].1.operand, hits[2].1.operand);
                    for (lane, ((at, actual), line)) in
                        hits.into_iter().zip([17512, 17516, 17521]).enumerate()
                    {
                        let expected = ImpactBody::read_body(&orig[&line].body).unwrap();
                        assert_eq!(actual.word, expected.word);
                        assert_eq!((actual.byte, actual.flag), (expected.byte, expected.flag));
                        check_marker(&contact[at - 2], &orig[&(line - 2)], 1500, 1501);
                        check_marker(&contact[at - 1], &orig[&(line - 1)], 1501, 1500);
                        check_marker(&contact[at + 1], &orig[&(line + 1)], 1501, 1500);
                        if lane != 0 {
                            let shot = directed(&orig[&(launch + lane)]).unwrap();
                            let (p, flag) = end(&contact[at + 2], wave[lane].projectile)
                                .expect("matching comet stop");
                            assert!(crate::transport::recording::is_recordable_message(
                                contact[at + 2].clone()
                            ));
                            let (sample, expected) =
                                end(&orig[&(line + 2)], shot.projectile).unwrap();
                            assert_eq!(flag, expected);
                            assert_eq!(p[1], sample[1]);
                            for k in [0, 2] {
                                assert!(
                                    (p[k] - sample[k]).abs() < 0.01,
                                    "#{line} {p:?} vs {sample:?}"
                                );
                            }
                        }
                    }
                }
                let finish = advance(r, rx, 8 * TICK_HZ);
                if hit {
                    let expected = ImpactBody::read_body(&orig[&17623].body).unwrap();
                    let followup: Vec<_> = finish
                        .iter()
                        .enumerate()
                        .filter_map(|(i, m)| {
                            let b = m
                                .is(Opcode::HealthImpact)
                                .then(|| ImpactBody::read_body(&m.body).unwrap())?;
                            (b.source == 1500 && b.target == 1503 && b.word == expected.word)
                                .then_some(i)
                        })
                        .collect();
                    assert_eq!(
                        followup.len(),
                        1,
                        "only the lead star reaches the second hero"
                    );
                    check_marker(&finish[followup[0] + 1], &orig[&17624], 1503, 1500);
                }
                for (lane, shot) in wave.iter().enumerate() {
                    assert_eq!(
                        contact
                            .iter()
                            .chain(&finish)
                            .filter_map(|m| end(m, shot.projectile))
                            .count(),
                        usize::from(hit && lane != 0)
                    );
                }
            },
        );
    }
}

fn cast(r: &mut Room, orig: &BTreeMap<usize, Message>, index: usize) {
    let anchor = PositionBody::read_body(&orig[&(index + 1)].body).unwrap();
    let play = PlayPointAbilityBody::read_exact_or_padded(&orig[&index].body).unwrap();
    r.world.entities.set_position(
        0,
        Position {
            x: anchor.x,
            y: anchor.y,
        },
    );
    r.world.entities.set_position(
        1,
        Position {
            x: play.coordinates[0],
            y: play.coordinates[2],
        },
    );
    let request = RequestPointAbilityBody {
        coordinates: play.coordinates,
        selector: play.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
}

fn check_marker(m: &Message, sample: &Message, target: u32, source: u32) {
    let actual = grant(m).unwrap();
    let mut expected = grant(sample).unwrap();
    expected.prefix.target = target;
    expected.prefix.source = source;
    expected.prefix.instance = actual.prefix.instance;
    assert_eq!(actual.prefix, expected.prefix);
    assert!(actual.extras.is_none());
    assert_eq!(m.opcode, sample.opcode);
}

fn check_field_damage(
    sent: &[Message],
    orig: &BTreeMap<usize, Message>,
    packet: usize,
    target: u32,
) -> usize {
    let at = sent
        .iter()
        .position(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body)
                    .is_ok_and(|h| h.source == 1500 && h.target == target)
        })
        .unwrap_or_else(|| panic!("missing impact #{packet} on {target}"));
    let hit = ImpactBody::read_body(&sent[at].body).unwrap();
    let expected = ImpactBody::read_body(&orig[&packet].body).unwrap();
    assert_eq!(
        (hit.word, hit.byte, hit.flag),
        (expected.word, expected.byte, expected.flag)
    );
    check_marker(&sent[at - 1], &orig[&(packet - 1)], target, 1500);
    if target == 1501 {
        check_marker(&sent[at - 2], &orig[&(packet - 2)], 1500, target);
    }
    at
}

fn check_nova(sent: &[Message], sample: &Message, target: u32) {
    let original = grant(sample).unwrap();
    let mut expected = original.prefix;
    let marker = sent
        .iter()
        .filter_map(grant)
        .find(|b| b.prefix.definition == expected.definition && b.prefix.target == target)
        .expect("supernova impact");
    expected.source = 1500;
    expected.target = target;
    expected.instance = marker.prefix.instance;
    assert_eq!(marker.prefix, expected);
    let (extra, reference) = (marker.extras.unwrap(), original.extras.unwrap());
    assert_eq!(extra.stacks, reference.stacks);
    assert_eq!(extra.words[1..], reference.words[1..]);
    let (angle, sample) = (
        f32::from_bits(extra.words[0]),
        f32::from_bits(reference.words[0]),
    );
    assert!((angle - sample).abs() < 0.0001, "{angle} vs {sample}");
}

#[tokio::test]
async fn celeste_supernova_points_each_victim_back_at_the_consumed_star() {
    let orig = fixture();
    aral(EntityTemplate::Celeste, |r, rx| {
        r.world.entities.set_ability_ranks(0, [3, 1, 0]);
        cast(r, &orig, 4882);
        advance(r, rx, 4 * TICK_HZ);
        cast(r, &orig, 5733);
        // Use two declared opponents at the recorded minion coordinates.
        declare_victim(r, 3, 19);
        for (seat, line) in [(1, 5872), (3, 5874)] {
            r.world.entities.set_position(seat, position(&orig[&line]));
        }
        let cast = advance(r, rx, 6);
        assert!(
            !cast
                .iter()
                .filter_map(grant)
                .any(|g| g.prefix.definition == grant(&orig[&5864]).unwrap().prefix.definition)
        );
        let sent = advance(r, rx, 2);
        check_nova(&sent, &orig[&5864], 1501);
        check_nova(&sent, &orig[&5866], 1503);
        let resumed = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        for id in [1501, 1503] {
            let angle = |messages: &[Message]| {
                messages
                    .iter()
                    .filter_map(grant)
                    .find(|b| {
                        b.prefix.target == id
                            && b.prefix.definition == grant(&orig[&5864]).unwrap().prefix.definition
                    })
                    .and_then(|m| m.extras)
            };
            assert_eq!(angle(&sent), angle(&resumed));
        }
    });
}

#[tokio::test]
async fn celeste_stars_and_novas_damage_the_same_outer_turret() {
    let orig = fixture();
    aral(EntityTemplate::Celeste, |r, rx| {
        let sample = spawn(&orig[&615]).unwrap();
        let idx = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && u32::from(wire_id(e.id)) == sample.actor)
            .unwrap();
        let slot = r
            .world
            .aral_structure_slot(r.world.entities[idx].id)
            .unwrap();
        declare_victim(r, idx, slot);
        r.world.entities.set_ability_ranks(0, [3, 1, 0]);
        r.world.entities.set_max_hp(0, 20_000.);
        r.world.entities.set_hp(0, 20_000.);
        let [x, _, y] = sample.position;
        r.world.entities.set_position(idx, Position { x, y });
        for (play, packet, marker, ticks) in [(11379, 11475, 11477, 10), (12150, 12231, 12233, 6)] {
            cast(r, &orig, play);
            r.world
                .entities
                .set_position(1, Position { x: -48., y: 4. });
            let first = advance(r, rx, ticks);
            assert!(!first.iter().any(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body)
                        .is_ok_and(|b| b.source == 1500 && b.target == sample.actor)
            }));
            let sent = advance(r, rx, 2);
            check_field_damage(&sent, &orig, packet, sample.actor);
            if play == 11379 {
                let def = grant(&orig[&marker]).unwrap().prefix.definition;
                let mark = sent
                    .iter()
                    .find(|m| {
                        grant(m).is_some_and(|g| {
                            g.prefix.definition == def && g.prefix.target == sample.actor
                        })
                    })
                    .unwrap();
                check_marker(mark, &orig[&marker], sample.actor, 1500);
                advance(r, rx, 3 * TICK_HZ);
            } else {
                check_nova(&sent, &orig[&marker], sample.actor);
            }
        }
    });
}

#[tokio::test]
async fn celeste_star_and_collapse_have_separate_forming_impact_and_death_timers() {
    let orig = fixture();
    for (play, born, impact, end, duration) in [
        (3489, 3493, 4163, [5121, 5124, 5125, 5522, 5531], 200),
        (3682, 3685, 3835, [3865, 3885, 3886, 4175, 4180], 18),
    ] {
        aral(EntityTemplate::Celeste, |r, rx| {
            r.world.entities.set_ability_ranks(0, [3, 1, 0]);
            if play == 3489 {
                let goal = halcyon_protocol::MoveToBody::read_body(&orig[&3443].body).unwrap();
                approach(
                    r,
                    rx,
                    position(&orig[&3467]),
                    Position {
                        x: goal.x,
                        y: goal.y,
                    },
                );
            } else {
                // Core Collapse copies the last movement (#3490..3580).
                let p = |index| {
                    let b = PositionBody::read_body(&orig[&index].body).unwrap();
                    Position { x: b.x, y: b.y }
                };
                r.world.entities.set_position(0, p(3490));
                r.world
                    .command(1, halcyon_sim::Command::MoveTo(p(3683)))
                    .unwrap();
                advance(r, rx, TICK_HZ);
            }
            cast(r, &orig, play);
            let mut sent = advance(r, rx, 2);
            let animation = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .expect("immediate cast");
            if play == 3489 {
                let mut expected = StopActorBody::read_exact_or_padded(&orig[&3488].body).unwrap();
                expected.actor = 1500;
                assert!(sent[animation - 1].is(Opcode::StopActor));
                assert_eq!(
                    StopActorBody::read_exact_or_padded(&sent[animation - 1].body).unwrap(),
                    expected
                );
            } else {
                assert!(!sent[animation - 1].is(Opcode::StopActor));
            }
            assert_eq!(
                sent.iter()
                    .filter(|m| m.is(Opcode::StopActor)
                        && StopActorBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|b| b.actor == 1500))
                    .count(),
                usize::from(play == 3489)
            );
            let expected = PlayPointAbilityBody::read_exact_or_padded(&orig[&play].body).unwrap();
            assert_eq!(
                sent[animation],
                Message::ability_point_used(1500, expected.coordinates, expected.selector)
            );
            let anchor = PositionBody::read_body(&orig[&(play + 1)].body).unwrap();
            assert_eq!(
                sent[animation + 1],
                Message::position(1500, anchor.x, anchor.y)
            );
            check_marker(&sent[animation + 2], &orig[&(play + 2)], 1500, 1500);
            let at = sent
                .iter()
                .position(|m| {
                    spawn(m).is_some_and(|b| b.template == spawn(&orig[&born]).unwrap().template)
                })
                .expect("same frame field");
            let field = spawn(&sent[at]).unwrap();
            assert!(crate::transport::recording::is_recordable_message(
                sent[at].clone()
            ));
            let sample = spawn(&orig[&born]).unwrap();
            assert_eq!(field.position, sample.position);
            for (a, b) in field.forward.into_iter().zip(sample.forward) {
                assert!((a - b).abs() < 0.001, "#{born}: {a} vs {b}");
            }
            for offset in 1..=if play == 3489 { 4 } else { 2 } {
                check_marker(
                    &sent[at + offset],
                    &orig[&(born + offset)],
                    field.actor,
                    if offset == 4 { field.actor } else { 1500 },
                );
            }
            let hit = grant(&orig[&impact]).unwrap().prefix.definition;
            let is_hit = |m: &Message| {
                grant(m).is_some_and(|g| g.prefix.definition == hit && g.prefix.target == 1501)
            };
            assert!(!sent.iter().any(is_hit));
            let ticks = if play == 3489 { 10 } else { 14 };
            sent.extend(advance(r, rx, ticks - 2));
            assert!(!sent.iter().any(is_hit));
            let hit_frame = advance(r, rx, 2);
            let at = check_field_damage(
                &hit_frame,
                &orig,
                if play == 3489 { 4162 } else { 3819 },
                1501,
            );
            assert!(hit_frame[at + 1..].iter().any(is_hit));
            if play == 3682 {
                let def = grant(&orig[&3820]).unwrap().prefix.definition;
                let stun = hit_frame
                    .iter()
                    .find(|m| {
                        grant(m)
                            .is_some_and(|g| g.prefix.definition == def && g.prefix.target == 1501)
                    })
                    .unwrap();
                check_marker(stun, &orig[&3820], 1501, 1500);
            }
            sent.extend(hit_frame);
            sent.extend(advance(r, rx, duration + 2 - ticks));
            check_marker(
                sent.iter().find(|m| is_hit(m)).expect("impact"),
                &orig[&impact],
                1501,
                1500,
            );
            assert!(sent.iter().any(
                |m| m.is(Opcode::ActorDeath) && m.body.starts_with(&field.actor.to_be_bytes())
            ));
            assert!(
                !sent.iter().any(|m| m.is(Opcode::DestroyEntity)
                    && m.body.starts_with(&field.actor.to_be_bytes()))
            );
            sent.extend(advance(r, rx, 36));
            let mut lifecycle = Vec::new();
            if play == 3682 {
                lifecycle.push(3687); // DelayedKill belongs to the birth batch.
            }
            lifecycle.extend(end);
            verify_cleanup(&orig, &lifecycle, field.actor, &sent);
        });
    }
}

#[tokio::test]
async fn celeste_supernova_declares_the_second_actor_and_detonates_only_the_first() {
    let orig = fixture();
    aral(EntityTemplate::Celeste, |r, rx| {
        r.world.entities.set_ability_ranks(0, [3, 1, 0]);
        cast(r, &orig, 4882);
        let first = advance(r, rx, 4 * TICK_HZ);
        let old = first
            .iter()
            .filter_map(spawn)
            .find(|s| s.template == u32::from(Child::CelesteStar.as_raw()))
            .unwrap()
            .actor;
        cast(r, &orig, 5733);
        let mut sent = advance(r, rx, 2);
        let at = sent
            .iter()
            .position(|m| {
                spawn(m).is_some_and(|b| b.template == u32::from(Child::CelesteStar.as_raw()))
            })
            .unwrap();
        let short = spawn(&sent[at]).unwrap().actor;
        assert_ne!(old, short);
        for (offset, (target, source)) in [
            (short, 1500),
            (short, 1500),
            (old, 1500),
            (old, 1500),
            (short, short),
        ]
        .into_iter()
        .enumerate()
        {
            check_marker(
                &sent[at + 1 + offset],
                &orig[&(5737 + offset)],
                target,
                source,
            );
        }
        assert!(
            sent.iter()
                .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&short.to_be_bytes()))
        );
        let snapshot = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(!snapshot.iter().filter_map(spawn).any(|b| b.actor == short));
        assert!(snapshot.iter().filter_map(spawn).any(|b| b.actor == old));
        sent.extend(advance(r, rx, 50));
        verify_cleanup(
            &orig,
            &[5740, 5928, 5957, 5960, 5961, 6335, 6344],
            old,
            &sent,
        );
    });
}
