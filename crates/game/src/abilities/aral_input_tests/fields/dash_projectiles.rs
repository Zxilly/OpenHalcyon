//! Captured ARAL launches. A local cast remaps its sender to seat 0.
use super::*;
use halcyon_protocol::{ActorResource, BuffDefinition as Def};
use halcyon_sim::DashProjectile as Kind;

type Original = BTreeMap<usize, Message>;

fn fixture(game: u8) -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/dash_projectiles.tsv"
    ))
    .chain(fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/amael.tsv"
    )))
    .filter_map(|(g, n, m)| (g == game).then_some((n, m)))
    .collect()
}

fn launch(r: &mut Room, f: &Original, n: usize, ranks: [u8; 3]) {
    launch_from(r, f, n, n + 2, ranks);
}

fn launch_from(r: &mut Room, f: &Original, n: usize, from: usize, ranks: [u8; 3]) {
    let play = f
        .range(..n)
        .rev()
        .find_map(|(_, m)| {
            m.is(Opcode::PlayPointAbility)
                .then(|| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
        })
        .unwrap();
    let origin = PositionBody::read_body(&f[&from].body).unwrap();
    assert_eq!(origin.actor, play.actor);
    r.world.entities.set_position(
        0,
        Position {
            x: origin.x,
            y: origin.y,
        },
    );
    r.world.entities.set_ability_ranks(0, ranks);
    r.world.entities.set_energy(0, 400.);
    r.receive(
        0,
        0,
        RequestPointAbilityBody {
            coordinates: play.coordinates,
            selector: play.selector,
        }
        .encode_padded(),
    )
    .unwrap();
}

fn marker(m: &Message, orig: &Message) {
    let actual = grant(m).unwrap();
    let expected = grant(orig).unwrap();
    assert_eq!(m.known_opcode(), orig.known_opcode());
    assert_eq!(actual.prefix.target, 1500);
    assert_eq!(actual.prefix.source, 1500);
    assert_eq!(actual.prefix.definition, expected.prefix.definition);
    assert_eq!(actual.prefix.duration_bits, expected.prefix.duration_bits);
    assert_eq!(actual.extras, expected.extras);
}

fn trace(sent: &[Message]) -> Vec<(Option<Opcode>, Option<u16>)> {
    sent.iter()
        .filter(|m| {
            m.forced_move().is_some()
                || tracked(m).is_some()
                || m.is(Opcode::PlayPointAbility)
                || m.is(Opcode::ModifyCooldown)
                || m.is(Opcode::CancelBuff)
                || m.is(Opcode::AutoActorBounce)
                || m.is(Opcode::HealthImpact)
                || grant(m).is_some_and(|g| g.prefix.target == 1500)
                || ResourceChange::read(m).is_some_and(|d| {
                    d.actor == 1500 && d.index == ActorResource::FortifiedHealth.raw()
                })
        })
        .map(|m| (m.known_opcode(), grant(m).map(|g| g.prefix.definition)))
        .collect()
}

fn verify(sent: &[Message], f: &Original, n: usize) -> usize {
    let orig = tracked(&f[&n]).unwrap();
    let mut fires = sent.iter().enumerate().filter_map(|(i, m)| {
        tracked(m)
            .filter(|p| p.operand == orig.operand)
            .map(|p| (i, p))
    });
    let (k, active) = fires
        .next()
        .unwrap_or_else(|| panic!("missing #{n} {:?}", trace(sent)));
    assert!(fires.next().is_none());
    assert_eq!(
        (active.profile_word, active.values, active.slots),
        (orig.profile_word, orig.values, [16; 3])
    );
    marker(&sent[k - 1], &f[&(n - 1)]);
    let dash = sent[k + 1]
        .forced_move()
        .unwrap_or_else(|| panic!("missing move #{n} {:?}", trace(sent)));
    let sample = f[&(n + 1)].forced_move().unwrap();
    assert_eq!((dash.actor, dash.mode), (1500, sample.mode));
    let anchor = PositionBody::read_body(&f[&(n + 2)].body).unwrap();
    if orig.operand == Kind::AmaelForward as u16 {
        // The backstep and forward dash share a computed origin.
        let actual = PositionBody::read_body(&sent[k + 2].body).unwrap();
        assert_eq!(actual.actor, 1500);
        assert!((actual.x - anchor.x).hypot(actual.y - anchor.y) < 0.00001);
    } else {
        assert_eq!(sent[k + 2], Message::position(1500, anchor.x, anchor.y));
    }
    let sample_end = f.values().find_map(|m| end(m, orig.projectile)).unwrap();
    let ends: Vec<_> = sent[k + 3..]
        .iter()
        .filter_map(|m| end(m, active.projectile))
        .collect();
    assert_eq!(ends.len(), 1, "#{n}");
    assert_eq!(ends[0].1, sample_end.1);
    near(dash.destination, sample.destination);
    assert!(
        (dash.speed - sample.speed).abs() < 0.001,
        "#{n}: {dash:?} vs {sample:?}"
    );
    if orig.operand == Kind::Twister as u16 {
        // The 100 ms capture cadence catches 229 at 0.3 or 0.4s.
        // The server integrates the 0.32s dash at 20 Hz.
        for (a, b) in ends[0].0.into_iter().zip(sample_end.0) {
            assert!((a - b).abs() < 0.28, "#{n} {:?} vs {sample_end:?}", ends[0]);
        }
    } else if orig.operand == Kind::AmaelClothesline as u16 {
        // No later walk was submitted in this test. The original
        // 4098 has two movement requests at +0.2, covered separately.
        near(ends[0].0, sample.destination);
    } else {
        near(ends[0].0, sample_end.0);
    }
    k
}

#[tokio::test]
async fn blackfeather_rose_offensive_shield_focus_and_tracked_landing() {
    for (game, n) in [(4, 17566), (8, 22258), (8, 34014), (8, 40912), (8, 41282)] {
        let f = fixture(game);
        aral(EntityTemplate::Blackfeather, |r, rx| {
            if game == 4 {
                r.world
                    .set_named_talent(
                        1,
                        Some(("Talent_Blackfeather_Elusiveness", std::num::NonZeroU8::MIN)),
                        GameData::builtin(),
                    )
                    .unwrap();
            }
            let rank = if n == 41282 { 2 } else { 1 };
            launch(r, &f, n, [3, 3, rank]);
            let sent = advance(r, rx, 21);
            let k = verify(&sent, &f, n);
            let change = |i| ResourceChange::read(&f[&i]).unwrap();
            let deltas = |res: ActorResource| {
                sent.iter()
                    .filter_map(ResourceChange::read)
                    .filter(|d| d.actor == 1500 && d.index == res.raw())
                    .map(|d| (d.value, d.set_mode, d.flags))
                    .collect::<Vec<_>>()
            };
            let hp = change(n - 3);
            // The shield expires within this window and emits a signed negative
            // `0x041D res=5` Fortified Health expiry delta (binary-verified in f03e4b54).
            assert_eq!(r.world.entities.view(0).shield_state().fortified_health, 0.);
            assert_eq!(
                deltas(ActorResource::FortifiedHealth),
                [
                    (hp.value, hp.set_mode, hp.flags),
                    (-hp.value, hp.set_mode, hp.flags),
                ],
                "{:?}",
                trace(&sent)
            );
            let focus = deltas(ActorResource::SecondaryResource);
            let cost = change(n - 8);
            assert!(
                focus.contains(&(cost.value, cost.set_mode, cost.flags)),
                "#{n}: {focus:?}"
            );
            assert!(focus.iter().filter(|d| d.0 == 1.).count() >= 10);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap();
            assert!(k >= play + 7, "#{n}: {:?}", trace(&sent));
            assert_eq!(sent[k - 6], sent[k + 2]);
            for offset in [2, 4, 5] {
                marker(&sent[k - offset], &f[&(n - offset)]);
            }
            assert_eq!(ResourceChange::read(&sent[k - 3]).unwrap().value, hp.value);
            assert!(
                sent.iter()
                    .filter_map(grant)
                    .any(|g| g.prefix.definition == Def::BlackfeatherMoveSpeedAfterUlt.as_raw())
            );
        });
    }
}

#[tokio::test]
async fn lance_rollout_tracks_the_rolling_actor() {
    let f = fixture(2);
    for (&n, m) in &f {
        if !tracked(m).is_some_and(|p| p.operand == Kind::Rollout as u16) {
            continue;
        }
        aral(EntityTemplate::Lance, |r, rx| {
            r.world
                .set_named_talent(
                    1,
                    Some(("Talent_Lance_Rollout", std::num::NonZeroU8::MIN)),
                    GameData::builtin(),
                )
                .unwrap();
            launch(r, &f, n, [3, 3, 1]);
            let sent = advance(r, rx, 20);
            let k = verify(&sent, &f, n);
            marker(&sent[k - 2], &f[&(n - 2)]);
        });
    }
}

#[tokio::test]
async fn karas_twister_tracks_the_moving_caster() {
    let f = fixture(4);
    for (&n, m) in &f {
        if !tracked(m).is_some_and(|p| p.operand == Kind::Twister as u16) {
            continue;
        }
        aral(EntityTemplate::Karas, |r, rx| {
            launch(r, &f, n, [3, 3, 1]);
            let sent = advance(r, rx, 22);
            verify(&sent, &f, n);
        });
    }
}

#[tokio::test]
async fn inara_rally_rush_consumes_the_second_button() {
    let f = fixture(2);
    aral(EntityTemplate::Inara, |r, rx| {
        r.world.entities.set_ability_ranks(0, [3, 3, 1]);
        r.world.entities.set_energy(0, 400.);
        r.receive(
            0,
            0,
            halcyon_protocol::RequestTargetAbilityBody {
                target: 1500,
                selector: 2,
            }
            .encode_padded(),
        )
        .unwrap();
        advance(r, rx, 15);
        launch(r, &f, 17614, [3, 3, 1]);
        let sent = advance(r, rx, 18);
        verify(&sent, &f, 17614);
    });
}

mod amael;
mod lance;
