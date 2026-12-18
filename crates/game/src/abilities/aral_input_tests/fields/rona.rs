//! ARAL 04. The cast at #6248 has an unobstructed landing. The earlier
//! one (#3181) was displaced, but shows a complete two-hit lifecycle.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ImpactBody};

fn contacts(sent: &[Message], def: Def) -> Vec<&Message> {
    sent.iter()
        .filter(|m| grant(m).is_some_and(|b| b.prefix.definition == def.as_raw()))
        .collect()
}

fn hits(sent: &[Message], victim: u32) -> Vec<ImpactBody> {
    sent.iter()
        .filter(|m| m.is(Opcode::HealthImpact))
        .filter_map(|m| ImpactBody::read_body(&m.body).ok())
        .filter(|b| b.source == 1500 && b.target == victim && b.operand < 0.)
        .collect()
}

fn check_contact(actual: &Message, expected: &Message, target: u32) {
    assert_eq!(actual.opcode, expected.opcode);
    let a = grant(actual).unwrap();
    let e = grant(expected).unwrap();
    assert_eq!((a.prefix.target, a.prefix.source), (target, 1500));
    assert_eq!(
        (a.prefix.definition, a.prefix.duration_bits, a.extras),
        (e.prefix.definition, e.prefix.duration_bits, e.extras)
    );
}

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/rona_ground.tsv"))
        .map(|(_, i, m)| (i, m))
        .collect()
}

#[tokio::test]
async fn into_the_fray_lands_before_rupture_counts_hits_and_only_refreshes_slow() {
    let orig = fixture();
    let aim = PlayPointAbilityBody::read_exact_or_padded(&orig[&6248].body).unwrap();
    let pos = PositionBody::read_body(&orig[&6249].body).unwrap();
    let flight = orig[&6251].forced_move().unwrap();
    let first = ImpactBody::read_body(&orig[&3240].body).unwrap();
    let second = ImpactBody::read_body(&orig[&3355].body).unwrap();
    for (count, n) in [(1, 3357), (2, 6466), (3, 9240)] {
        aral(EntityTemplate::Rona, |r, rx| {
            r.world
                .entities
                .set_position(0, Position { x: pos.x, y: pos.y });
            r.world.entities.set_ability_ranks(0, [2, 0, 0]);
            for k in 0..count {
                let idx = k * 2 + 1;
                r.world.entities.set_position(
                    idx,
                    Position {
                        x: aim.coordinates[0] + 0.7 * k as f32,
                        y: aim.coordinates[2],
                    },
                );
                if k > 0 {
                    declare_victim(r, idx, 16 + idx as u8);
                }
            }
            let request = RequestPointAbilityBody {
                coordinates: aim.coordinates,
                selector: aim.selector,
            }
            .encode_padded();
            assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request]);
            let mut sent = advance(r, rx, 5);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .expect("cast");
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, aim.selector)
            );
            assert_eq!(sent[play + 1], Message::position(1500, pos.x, pos.y));
            check_contact(&sent[play + 2], &orig[&6250], 1500);
            let leap = sent[play + 3].forced_move().expect("jump after play");
            assert_eq!(leap.actor, 1500);
            assert!(
                (leap.speed - flight.speed).abs() < 0.001,
                "{leap:?} vs {flight:?}"
            );
            assert_eq!(leap.destination, flight.destination);
            let midway = r.world.entities.position(0).x;
            assert!(midway < pos.x && midway > aim.coordinates[0]);
            assert!(hits(&sent, 1501).is_empty());
            assert!(
                !sent
                    .iter()
                    .filter_map(spawn)
                    .any(|b| b.template == spawn(&orig[&6351]).unwrap().template)
            );
            sent.extend(advance(r, rx, 8));
            let impact = hits(&sent, 1501);
            assert_eq!(impact.len(), 1);
            assert_eq!((impact[0].word, impact[0].byte), (first.word, first.byte));
            let sample = spawn(&orig[&6351]).unwrap();
            let field = sent
                .iter()
                .filter_map(spawn)
                .find(|b| b.template == sample.template)
                .expect("rupture warning");
            assert_eq!(field.position, sample.position);
            assert_eq!(field.skin, sample.skin);
            check_contact(
                contacts(&sent, Def::RonaRuptureWarning)[0],
                &orig[&3243],
                field.actor,
            );
            assert!(contacts(&sent, Def::RonaRupturedGround).is_empty());
            for _ in 0..20 {
                sent.extend(advance(r, rx, 1));
                if !contacts(&sent, Def::RonaRupturedGround).is_empty() {
                    break;
                }
            }
            check_contact(
                contacts(&sent, Def::RonaRupturedGround)[0],
                &orig[&3352],
                field.actor,
            );
            let impact = hits(&sent, 1501);
            assert_eq!(impact.len(), 2);
            assert_eq!((impact[1].word, impact[1].byte), (second.word, second.byte));
            let fort = contacts(&sent, Def::RonaRupturedGroundFortifiedHealth);
            assert_eq!(fort.len(), 1);
            assert!(
                !r.world
                    .active_actor_buffs(1)
                    .iter()
                    .any(|b| b.kind == halcyon_sim::SimBuffKind::PhinnPoliteCompanyFortify)
            );
            check_contact(fort[0], &orig[&n], 1500);
            let at = sent.iter().position(|m| m == fort[0]).unwrap();
            let mut expected = ResourceChange::read(&orig[&(n + 1)]).unwrap();
            expected.actor = 1500;
            assert_eq!(ResourceChange::read(&sent[at + 1]), Some(expected));
            let slow = Def::RonaStandingOnRupturedGround;
            assert!(contacts(&sent, slow).is_empty());
            // Use the in-combat speed. The first hit has already removed
            // the 0.5 travel bonus on the starting boots.
            let unaffected = r.world.actor_move_speed_snapshot(1).effective;
            let pulses = advance(r, rx, 4);
            assert!(contacts(&pulses, Def::Slow).is_empty());
            let marks = contacts(&pulses, slow);
            assert_eq!(marks.len(), count * 2);
            let mut active = marks
                .iter()
                .filter(|m| grant(m).unwrap().prefix.target == 1501);
            let a = active.next().unwrap();
            let b = active.next().unwrap();
            check_contact(a, &orig[&3381], 1501);
            assert_ne!(
                grant(a).unwrap().prefix.instance,
                grant(b).unwrap().prefix.instance
            );
            assert!(r.world.actor_move_speed_snapshot(1).effective < unaffected);
            r.world
                .entities
                .set_position(1, Position { x: pos.x, y: pos.y });
            sent.extend(pulses);
            sent.extend(advance(r, rx, 5));
            assert_eq!(r.world.actor_move_speed_snapshot(1).effective, unaffected);
            let snapshot = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(
                !contacts(&snapshot, slow)
                    .iter()
                    .any(|m| grant(m).unwrap().prefix.target == 1501)
            );
            assert_eq!(
                contacts(&snapshot, Def::RonaRupturedGroundFortifiedHealth).len(),
                1
            );
            sent.extend(advance(r, rx, 7 * TICK_HZ));
            for i in 0..count {
                assert_eq!(hits(&sent, 1501 + i as u32 * 2).len(), 2);
            }
            verify_cleanup(&orig, &[3808, 3813, 3814, 4247, 4253], field.actor, &sent);
        });
    }
}

#[tokio::test]
async fn into_the_fray_replays_all_29_aims_and_projects_the_five_off_mesh_landings() {
    let orig = fixture();
    let mut totals = (0, 0, 0);
    for (&n, m) in &orig {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let mut follow = orig.range(n + 1..).map(|(_, m)| m);
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        let start = PositionBody::read_body(&follow.next().unwrap().body).unwrap();
        let expected = follow.find_map(Message::forced_move).unwrap();
        let sample = follow.find_map(spawn).unwrap();
        aral(EntityTemplate::Rona, |r, rx| {
            r.world.entities.set_ability_ranks(0, [5, 0, 0]);
            r.world.entities.set_position(
                0,
                Position {
                    x: start.x,
                    y: start.y,
                },
            );
            let request = RequestPointAbilityBody {
                coordinates: aim.coordinates,
                selector: aim.selector,
            }
            .encode_padded();
            assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request], "#{n}");
            let sent = advance(r, rx, 14);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("#{n}"));
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, aim.selector),
                "#{n}"
            );
            let actual = sent[play + 3].forced_move().unwrap();
            let field = sent
                .iter()
                .filter_map(spawn)
                .find(|b| b.template == sample.template)
                .unwrap();
            assert_eq!(actual.destination, field.position, "#{n}");
            let [x, h, y] = actual.destination;
            let [ex, eh, ey] = expected.destination;
            let delta = (x - ex).hypot(y - ey);
            assert!((h - eh).abs() < 1e-5, "#{n} {h} vs {eh}");
            let tolerance = if ex == aim.coordinates[0] && ey == aim.coordinates[2] {
                totals.0 += 1;
                assert_eq!(actual.destination, expected.destination, "#{n}");
                0.00001
            } else if (ex - aim.coordinates[0]).hypot(ey - aim.coordinates[2]) < 0.2 {
                totals.1 += 1;
                0.01
            } else {
                totals.2 += 1;
                0.05
            };
            assert!(delta <= tolerance, "#{n} {delta} {actual:?} {expected:?}");
            assert!(
                (actual.speed - expected.speed).abs() < tolerance * 2. + 0.0001,
                "#{n} {actual:?} {expected:?}"
            );
        });
    }
    assert_eq!(totals, (24, 3, 2));
}
