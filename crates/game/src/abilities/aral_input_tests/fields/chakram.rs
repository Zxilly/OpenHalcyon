//! ARAL 00 (observer), 08 (caster). The 08 shooter is remapped from
//! slot 21 to the control client's slot 16. Equipment changes are independent
//! of the sampled timer, e.g. #29314 and #24296 are 041C/15 +0.4.
use super::*;
use halcyon_protocol::{AttributeChange, BuffDefinition as Def, ImpactBody, ModifyCooldownBody};

type Records = BTreeMap<usize, Message>;
fn records(game: u8) -> Records {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/idris_chakram.tsv"
    ))
    .filter(|(n, _, _)| *n == game)
    .map(|(_, k, m)| (k, m))
    .collect()
}

fn shot(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p)) if p.operand == 125 => Some(p),
        _ => None,
    }
}

fn timer(m: &Message) -> Option<ModifyCooldownBody> {
    m.is(Opcode::ModifyCooldown)
        .then(|| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
}

fn resource(m: &Message) -> Option<ResourceChange> {
    m.is(Opcode::ModifyActorResource)
        .then(|| ResourceChange::read(m).unwrap())
        .filter(|p| p.actor == 1500 && p.index == 3)
}

fn attack_stats(game: u8, cast: usize) -> (u8, f32) {
    if game == 8 {
        return match cast {
            7515 => (4, 0.2),
            27145 => (6, 0.4),
            _ => (7, 0.4),
        };
    }
    let level = [13981, 20369, 36490, 40975, 46788, 64024, 72328, 82284]
        .into_iter()
        .filter(|&start| cast >= start)
        .count() as u8
        + 4;
    let bonus = match cast {
        ..29314 => 0.,
        29314..97083 => 0.4,
        _ => 0.8,
    };
    (level, bonus)
}

fn prepare(r: &mut Room, origin: Position) {
    r.world.entities.set_ability_ranks(0, [1, 1, 1]);
    r.world.entities.set_position(0, origin);
    for i in 1..6 {
        r.world.entities.set_position(i, Position { x: 46., y: 0. });
    }
}

fn throw(r: &mut Room, aim: [f32; 3]) {
    let request = RequestPointAbilityBody {
        coordinates: aim,
        selector: 3,
    }
    .encode_padded();
    assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request]);
}

#[tokio::test]
async fn chakram_replays_both_directions_and_attack_recovery_for_every_launch() {
    let mut count = 0;
    for game in [0, 8] {
        let f = records(game);
        for (&k, m) in f.iter().filter(|(_, m)| m.is(Opcode::PlayPointAbility)) {
            if k == 8866 {
                continue;
            } // Interrupted in the original.
            let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
            let anchor = PositionBody::read_body(&f[&(k + 1)].body).unwrap();
            let (j, original) = f
                .range(k..)
                .find_map(|(&j, m)| Some((j, shot(m)?)))
                .unwrap();
            let cooldown = f.range(j..).find_map(|(_, m)| timer(m)).unwrap();
            let (level, bonus) = attack_stats(game, k);
            aral(EntityTemplate::Idris, |r, rx| {
                prepare(
                    r,
                    Position {
                        x: anchor.x,
                        y: anchor.y,
                    },
                );
                r.world.entities.set_level(0, level);
                r.world.entities[0].item_stats.attack_speed = bonus;
                throw(r, aim.coordinates);
                let messages = advance(r, rx, 14);
                let cast = messages
                    .iter()
                    .position(|m| m.is(Opcode::PlayPointAbility))
                    .unwrap_or_else(|| panic!("no play #{k}"));
                let debit = messages[..cast]
                    .iter()
                    .filter_map(resource)
                    .filter(|p| p.value < 0.)
                    .collect::<Vec<_>>();
                assert_eq!(debit.len(), 1, "debit #{k}");
                assert_eq!(
                    (debit[0].value, debit[0].set_mode, debit[0].flags),
                    (-30., 0, [1, 0])
                );
                assert_eq!(
                    PlayPointAbilityBody::read_exact_or_padded(&messages[cast].body)
                        .unwrap()
                        .coordinates
                        .map(f32::to_bits),
                    aim.coordinates.map(f32::to_bits)
                );
                for offset in [2, 3] {
                    let actual = grant(&messages[cast + offset]).unwrap().prefix;
                    let expected = grant(&f[&(k + offset)]).unwrap().prefix;
                    assert_eq!(
                        (actual.definition, actual.duration_bits),
                        (expected.definition, expected.duration_bits)
                    );
                }
                let mut fires = messages
                    .iter()
                    .enumerate()
                    .filter_map(|(n, m)| Some((n, shot(m)?)));
                let (index, fire) = fires.next().unwrap_or_else(|| panic!("no 040F #{j}"));
                assert!(fires.next().is_none());
                assert_eq!(fire.profile_word, original.profile_word);
                assert_eq!(fire.slots, [16; 2]);
                for (value, expected) in fire.values.into_iter().zip(original.values) {
                    assert!(
                        (value - expected).abs() < 0.00001,
                        "#{j} {value} {expected}"
                    );
                }
                let post = grant(&messages[index + 1])
                    .unwrap_or_else(|| panic!("expected 825 #{j} {:?}", messages[index + 1]));
                assert_eq!(
                    post.prefix.definition,
                    Def::IdrisPostAbilityBonuses.as_raw()
                );
                assert_eq!(
                    post.prefix.duration_bits,
                    grant(&f[&(j + 1)]).unwrap().prefix.duration_bits
                );
                let attr = AttributeChange::read(&messages[index + 2]).unwrap();
                assert_eq!(
                    (attr.actor, attr.value, attr.index, attr.layer, attr.source),
                    (1500, 0.6, 16, 1, u32::MAX)
                );
                let actual = timer(&messages[index + 3]).unwrap();
                assert_eq!(
                    (actual.owner, actual.key, actual.mode),
                    (1500, cooldown.key, cooldown.mode)
                );
                assert!(
                    (actual.value - cooldown.value).abs() < 0.000001,
                    "#{j} {actual:?} {cooldown:?}"
                );
                let tail = advance(r, rx, 38);
                let ends: Vec<_> = tail
                    .iter()
                    .filter_map(|m| match m.fields().ok()? {
                        Fields::Projectile(ProjectileAction::Detonate {
                            projectile,
                            position,
                            flag,
                            ..
                        }) if projectile == fire.projectile => Some((position, flag)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(ends.len(), 1, "#{j}");
                assert_eq!((ends[0].0[1].to_bits(), ends[0].1), (0x3f86_630b, 0));
                assert_eq!(
                    tail.iter()
                        .filter_map(AttributeChange::read)
                        .filter(|a| a.actor == 1500 && a.index == 16 && a.value == -0.6)
                        .count(),
                    1
                );
            });
            count += 1;
        }
    }
    assert_eq!(count, 37);
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn compare_pass(messages: &[Message], f: &Records, k: usize, marker: usize) {
    let expected = impact(&f[&k]).unwrap();
    let at = messages
        .iter()
        .position(|m| {
            impact(m)
                .is_some_and(|v| v.target == 1501 && v.source == 1500 && v.word == expected.word)
        })
        .expect("Chakram impact");
    let hit = impact(&messages[at]).unwrap();
    assert_eq!(
        (hit.word, hit.byte, hit.flag),
        (expected.word, expected.byte, expected.flag)
    );
    assert!(
        (hit.operand - expected.operand).abs() < 0.005,
        "{hit:?} {expected:?}"
    );
    for (i, n) in [(at - 2, k - 2), (at - 1, k - 1), (at + 1, marker)] {
        let actual = grant(&messages[i])
            .unwrap_or_else(|| panic!("#{n} {:?}", messages[i]))
            .prefix;
        let reference = grant(&f[&n]).unwrap().prefix;
        let swap = |id| if id == 1504 { 1501 } else { id };
        assert_eq!(
            (
                actual.target,
                actual.source,
                actual.duration_bits,
                actual.definition
            ),
            (
                swap(reference.target),
                swap(reference.source),
                reference.duration_bits,
                reference.definition
            )
        );
    }
    assert_eq!(
        resource(&messages[at + 2]),
        ResourceChange::read(&f[&(marker + 1)])
    );
}

#[tokio::test]
async fn chakram_reveals_and_refunds_each_pass_on_both_gameplay_connections() {
    let f = records(0);
    aral_with_opponent(
        EntityTemplate::Idris,
        Some(EntityTemplate::Varya),
        |r, rx| {
            prepare(r, Position { x: 0., y: 4. });
            r.world.entities[0].item_stats.crystal = 60.;
            r.world.entities.set_ability_ranks(0, [0, 3, 1]);
            r.world.entities.set_position(1, Position { x: 5., y: 4. });
            let mut second = watch_from(r, 1);
            r.visible[1].extend([1, 2]);
            throw(r, [2., 0.001, 4.]);
            // A short tap still flies beyond the requested point.
            let own = advance(r, rx, 46);
            let mut other = vec![];
            while let Ok(batch) = second.try_recv() {
                other.extend(batch.into_records());
            }
            for messages in [&own, &other] {
                let fire = messages.iter().find_map(shot).unwrap();
                assert!(messages.iter().any(|m|matches!(m.fields(),Ok(Fields::Projectile(ProjectileAction::Detonate{projectile,..}))if projectile==fire.projectile)));
                assert_eq!(
                    messages
                        .iter()
                        .filter_map(resource)
                        .filter(|r| r.value == 10.)
                        .count(),
                    2
                );
                compare_pass(messages, &f, 7039, 7040);
                let after = messages
                    .iter()
                    .position(|m| resource(m).is_some_and(|r| r.value == 10.))
                    .unwrap()
                    + 1;
                compare_pass(&messages[after..], &f, 7150, 7159);
            }
            assert_eq!(r.world.actor_secondary_resource(1), Some((90., 100.)));
            let regen = advance(r, rx, 4);
            assert!(
                regen
                    .iter()
                    .filter_map(resource)
                    .any(|r| Some(r) == ResourceChange::read(&f[&755]))
            );
        },
    );
}

fn check_marker(message: &Message, original: &Message, remap: impl Fn(u32) -> u32) {
    let actual = grant(message).unwrap_or_else(|| panic!("expected {original:?}, got {message:?}"));
    let mut reference = grant(original).unwrap();
    reference.prefix.instance = actual.prefix.instance;
    reference.prefix.target = remap(reference.prefix.target);
    reference.prefix.source = remap(reference.prefix.source);
    assert_eq!(
        (actual.prefix, actual.extras),
        (reference.prefix, reference.extras)
    );
    assert_eq!(message.opcode, original.opcode);
}

#[tokio::test]
async fn chakram_both_legs_reveal_only_the_tower_before_it_answers_and_receives_the_mark() {
    let f = records(0);
    aral(EntityTemplate::Idris, |r, rx| {
        let tower = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == 2015)
            .unwrap();
        let target = r.world.entities[tower].id;
        let anchor = r.world.entities.position(tower);
        prepare(
            r,
            Position {
                x: anchor.x - 6.,
                y: anchor.y,
            },
        );
        r.world.entities.set_max_hp(0, 20_000.);
        r.world.entities.set_hp(0, 20_000.);
        declare_victim(r, tower, r.world.aral_structure_slot(target).unwrap());
        throw(r, [anchor.x, 0.001, anchor.y]);
        let sent = advance(r, rx, 46);
        let rows: Vec<_> = sent
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let hit = impact(m)?;
                (hit.target == 2015 && hit.source == 1500).then_some((i, hit))
            })
            .collect();
        assert_eq!(rows.len(), 2);
        for ((index, hit), original) in rows.into_iter().zip([43298, 43391]) {
            let expected = impact(&f[&original]).unwrap();
            assert_eq!(
                (hit.word, hit.byte, hit.flag),
                (expected.word, expected.byte, expected.flag)
            );
            for (i, n) in [
                (index - 1, original - 1),
                (index + 1, original + 1),
                (index + 2, original + 2),
            ] {
                check_marker(&sent[i], &f[&n], std::convert::identity);
            }
        }
        assert_eq!(
            sent.iter()
                .filter_map(grant)
                .filter(|a| {
                    a.prefix.definition == Def::RevealToBestowersTeam.as_raw()
                        && [a.prefix.target, a.prefix.source].contains(&2015)
                })
                .count(),
            2
        );
        assert!(!sent.iter().filter_map(resource).any(|r| r.value == 10.));
    });
}

#[tokio::test]
async fn chakram_eve_budget_and_vamp_precede_each_leg_marker_and_stamina_refund() {
    let f = records(0);
    aral(EntityTemplate::Idris, |r, rx| {
        r.world
            .entities
            .set_position(0, r.world.entities.position(2));
        r.world.entities.set_gold(0, 12_000);
        r.world
            .purchase(1, halcyon_sim::BasicItem::EveOfHarvest)
            .unwrap();
        prepare(r, Position { x: 0., y: 4. });
        r.world.entities.set_position(1, Position { x: 5., y: 4. });
        let mut peer = watch_from(r, 1);
        r.visible[1].extend([1, 2]);
        throw(r, [2., 0.001, 4.]);
        let own = advance(r, rx, 46);
        let mut other = Vec::new();
        while let Ok(batch) = peer.try_recv() {
            other.extend(batch.into_records());
        }
        for sent in [own, other] {
            let hits: Vec<_> = sent
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    impact(m)
                        .filter(|h| h.source == 1500 && h.target == 1501)
                        .map(|_| i)
                })
                .collect();
            assert_eq!(hits.len(), 2);
            for (at, (n, mark)) in hits.into_iter().zip([(99023, 99028), (99312, 99323)]) {
                let remap = |a| if a == 1502 { 1501 } else { a };
                for (i, original) in [(at - 2, n - 2), (at - 1, n - 1), (at + 3, mark)] {
                    check_marker(&sent[i], &f[&original], remap);
                }
                assert_eq!(sent[at + 1].opcode, f[&(n + 1)].opcode);
                let heal = impact(&sent[at + 2]).unwrap();
                let reference = impact(&f[&(n + 2)]).unwrap();
                assert!(heal.operand > 0.);
                assert_eq!(
                    (heal.source, heal.target, heal.word, heal.byte, heal.flag),
                    (
                        reference.source,
                        reference.target,
                        reference.word,
                        reference.byte,
                        reference.flag
                    )
                );
                assert_eq!(resource(&sent[at + 4]), resource(&f[&(mark + 1)]));
            }
        }
    });
}

#[tokio::test]
async fn chakram_stamina_keeps_ticking_through_death_and_tracks_eve_of_harvest() {
    use halcyon_sim::BasicItem;
    let f = records(0);
    aral(EntityTemplate::Idris, |r, rx| {
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        r.world.entities.set_gold(0, 12_000);
        let receipt = r.world.purchase(1, BasicItem::EveOfHarvest).unwrap();
        let mut changes = Vec::new();
        crate::replication::messages::append_purchase(&mut changes, &r.world, &receipt, true);
        let actual: Vec<_> = changes
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| matches!(a.index, 2 | 3 | 43))
            .collect();
        let expected: Vec<_> = (57725..=57727)
            .map(|k| AttributeChange::read(&f[&k]).unwrap())
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(r.world.actor_secondary_resource(1), Some((100., 130.)));
        r.world.entities.set_hp(0, 0.);
        r.world.entities.set_respawn(0, r.world.tick + 100);
        let values: Vec<_> = advance(r, rx, 16).iter().filter_map(resource).collect();
        assert!(
            values
                .iter()
                .all(|p| Some(*p) == ResourceChange::read(&f[&57734]))
        );
        assert_eq!(values.len(), 8);
        r.world.sell_item(1, receipt.granted.instance).unwrap();
        assert_eq!(r.world.actor_secondary_resource(1), Some((100., 100.)));
    });
}
