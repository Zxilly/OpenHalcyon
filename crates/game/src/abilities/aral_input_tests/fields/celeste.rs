//! ARAL 01 #3487..6344. Reconstruct the point inputs from the
//! authoritative plays. The recording is from a different seat.
use super::*;

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/celeste_stars.tsv"
    ))
    .map(|(_, i, m)| (i, m))
    .collect()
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

#[tokio::test]
async fn celeste_star_and_collapse_have_separate_forming_impact_and_death_timers() {
    let orig = fixture();
    for (play, born, impact, end, duration) in [
        (3489, 3493, 4163, [5121, 5124, 5125, 5522, 5531], 200),
        (3682, 3685, 3835, [3865, 3885, 3886, 4175, 4180], 18),
    ] {
        aral(EntityTemplate::Celeste, |r, rx| {
            r.world.entities.set_ability_ranks(0, [3, 1, 0]);
            if play == 3682 {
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
            sent.extend(advance(r, rx, duration + 2));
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
