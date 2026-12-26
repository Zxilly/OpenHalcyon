//! ARAL 04. Reissue Karas's original 51 control requests on seat zero.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody, TalentSelection};
use halcyon_sim::ProjectileDefinition as Shot;

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/karas_casts.tsv"))
        .map(|(_, index, message)| (index, message))
        .collect()
}

fn directed(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p))
            if p.operand == Shot::KarasGust as u16
                || p.operand == Shot::KarasDustBurst as u16
                || p.operand == Shot::KarasDustBlade as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn marker(m: &Message, sample: &Message, target: u32, source: u32) {
    let got = grant(m).unwrap_or_else(|| panic!("expected {sample:?} at {m:?}"));
    let mut expected = grant(sample).unwrap();
    expected.prefix.target = target;
    expected.prefix.source = source;
    expected.prefix.instance = got.prefix.instance;
    assert_eq!((got.prefix, got.extras), (expected.prefix, expected.extras));
    assert_eq!(m.opcode, sample.opcode);
}

fn observer(r: &mut Room) -> mpsc::Receiver<Delivery> {
    let other = watch_from(r, 1);
    r.visible[1].extend([1, 2]);
    for i in 0..2 {
        r.world.entities.set_max_hp(i, 20000.);
        r.world.entities.set_hp(i, 20000.);
    }
    other
}

fn drain(other: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut remote = Vec::new();
    while let Ok(batch) = other.try_recv() {
        remote.extend(batch.into_records());
    }
    remote
}

fn typhoon(r: &mut Room, orig: &BTreeMap<usize, Message>) {
    r.talent_levels = vec![Default::default(); 6];
    r.talent_levels[0].insert(EntityTemplate::Karas.as_raw(), std::num::NonZeroU8::MIN);
    let equipped = r.receive(0, 0, TalentSelection::Slot2.request()).unwrap();
    let talent = equipped
        .iter()
        .find(|m| grant(m).is_some_and(|g| g.prefix.definition == Def::KarasTyphoon.as_raw()))
        .unwrap();
    marker(talent, &orig[&3217], 1500, 1500);
}

#[tokio::test]
async fn karas_gust_slows_before_revealing_the_hit_and_never_detonates() {
    let orig = fixture();
    aral_with_opponent(
        EntityTemplate::Karas,
        Some(EntityTemplate::Lorelai),
        |r, rx| {
            let p = PositionBody::read_body(&orig[&5471].body).unwrap();
            let heading = directed(&orig[&5521]).unwrap();
            r.world
                .entities
                .set_position(0, Position { x: p.x, y: p.y });
            r.world.entities.set_position(
                1,
                Position {
                    x: p.x + 4. * heading.values[5],
                    y: p.y + 4. * heading.values[6],
                },
            );
            r.world.entities.set_ability_ranks(0, [2, 2, 1]);
            r.world.entities.set_energy(0, 500.);
            r.world.entities[0].item_stats.crystal = 15.;
            let mut remote = observer(r);
            r.receive(0, 0, orig[&5467].clone()).unwrap();
            let sent = [advance(r, rx, TICK_HZ), drain(&mut remote)];
            for sent in &sent {
                let (hit, actual) = sent
                    .iter()
                    .enumerate()
                    .find_map(|(i, m)| {
                        if !m.is(Opcode::HealthImpact) {
                            return None;
                        }
                        let d = ImpactBody::read_body(&m.body).ok()?;
                        (d.source == 1500 && d.target == 1501).then_some((i, d))
                    })
                    .unwrap();
                let expected = ImpactBody::read_body(&orig[&5556].body).unwrap();
                assert_eq!(
                    (actual.word, actual.byte, actual.flag),
                    (expected.word, expected.byte, expected.flag)
                );
                marker(&sent[hit - 1], &orig[&5555], 1501, 1500);
                marker(&sent[hit - 2], &orig[&5554], 1500, 1501);
                let mut expected_travel =
                    halcyon_protocol::AttributeChange::read(&orig[&5553]).unwrap();
                expected_travel.actor = 1501;
                assert_eq!(
                    halcyon_protocol::AttributeChange::read(&sent[hit - 3]),
                    Some(expected_travel)
                );
                marker(&sent[hit - 4], &orig[&5552], 1501, 1500);
                assert_eq!(
                    grant(&sent[hit - 4]).unwrap().suffix,
                    grant(&orig[&5552]).unwrap().suffix
                );
                // The 14 native slow applications all have definition 1352.
                // No generic 35 appears anywhere in this recording.
                assert!(
                    !sent.iter().filter_map(grant).any(|g| {
                        g.prefix.target == 1501 && g.prefix.definition == Def::Slow.as_raw()
                    }),
                    "duplicate generic Gust slow"
                );
                assert!(!sent.iter().any(|m| m.is(Opcode::DetonateProjectile)));
            }
            let slow = sent[0]
                .iter()
                .filter_map(grant)
                .find(|g| g.prefix.definition == Def::KarasGustSlow.as_raw())
                .unwrap()
                .prefix;
            cleanse_with_waterwall(r, rx, slow);
        },
    );
}

#[tokio::test]
async fn karas_typhoon_hits_once_per_victim_and_detonates_after_the_splash() {
    let orig = fixture();
    aral(EntityTemplate::Karas, |r, rx| {
        typhoon(r, &orig);
        let p = PositionBody::read_body(&orig[&18215].body).unwrap();
        let sample = directed(&orig[&18244]).unwrap();
        let expected = end(&orig[&18303], sample.projectile).unwrap();
        r.world
            .entities
            .set_position(0, Position { x: p.x, y: p.y });
        r.world.entities.set_ability_ranks(0, [2, 2, 1]);
        r.world.entities.set_energy(0, 500.);
        r.world.entities[0].item_stats.crystal = 45.;
        let mut remote = observer(r);
        for (i, offset) in [(1, 0.), (3, 2.)] {
            let position = Position {
                x: expected.0[0] - offset * sample.values[6],
                y: expected.0[2] + offset * sample.values[5],
            };
            r.world.entities.set_position(i, position);
            if i == 3 {
                declare_victim(r, i, 19);
                let e = &r.world.entities[i];
                r.scene_views[1].declarations(&[HeroSpawnBody::new(
                    e.type_id.into(),
                    0,
                    1503,
                    1,
                    19,
                )
                .encode()]);
                r.visible[1].insert(e.id);
            }
        }
        r.receive(0, 0, orig[&18209].clone()).unwrap();
        let own = advance(r, rx, 9);
        for sent in [own, drain(&mut remote)] {
            let shot = sent.iter().find_map(directed).unwrap();
            let (stop, (position, flag)) = sent
                .iter()
                .enumerate()
                .find_map(|(i, m)| end(m, shot.projectile).map(|v| (i, v)))
                .unwrap();
            assert_eq!(flag, expected.1);
            assert!((position[1] - expected.0[1]).abs() < 1e-5);
            assert!((position[0] - expected.0[0]).hypot(position[2] - expected.0[2]) < 0.25);
            let hits = sent[..stop]
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    if !m.is(Opcode::HealthImpact) {
                        return None;
                    }
                    let hit = ImpactBody::read_body(&m.body).ok()?;
                    (hit.source == 1500 && hit.operand < 0.).then_some((i, hit))
                })
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 2);
            for ((i, hit), packet) in hits.iter().zip([18298, 18302]) {
                let sample = ImpactBody::read_body(&orig[&packet].body).unwrap();
                assert_eq!(
                    (hit.word, hit.byte, hit.flag),
                    (sample.word, sample.byte, sample.flag)
                );
                let shield = r.world.entities[(hit.target - 1500) as usize].shield();
                let raw = -hit.operand * (1. + shield / 100.);
                // #33081..84 are four unmitigated 198s at 45 crystal power.
                let expected = -ImpactBody::read_body(&orig[&33081].body).unwrap().operand;
                assert!((raw - expected).abs() < 0.01, "{hit:?} {raw}");
                marker(&sent[i - 2], &orig[&(packet - 2)], 1500, hit.target);
                marker(&sent[i - 1], &orig[&(packet - 1)], hit.target, 1500);
            }
            assert_ne!(hits[0].1.target, hits[1].1.target);
        }
    });
}

#[tokio::test]
async fn karas_alternate_swings_switch_both_the_muzzle_and_the_factory() {
    let orig = fixture();
    aral(EntityTemplate::Karas, |r, rx| {
        let mut observer = observer(r);
        r.world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
        for sent in [advance(r, rx, 2 * TICK_HZ), drain(&mut observer)] {
            let plays: Vec<_> = sent
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .filter_map(|m| PlayTargetAbilityBody::read_body(&m.body).ok())
                .filter(|p| p.actor == 1500 && p.target == 1501)
                .collect();
            let shots: Vec<_> = sent
                .iter()
                .filter_map(tracked)
                .filter(|p| p.slots[0] == 16)
                .collect();
            assert!(plays.len() >= 2 && shots.len() >= 2);
            for (index, (play, fire)) in [(6323, 6384), (7131, 7147)].into_iter().enumerate() {
                let expected = tracked(&orig[&fire]).unwrap();
                let actual = &shots[index];
                assert_eq!(
                    plays[index].selector,
                    PlayTargetAbilityBody::read_body(&orig[&play].body)
                        .unwrap()
                        .selector
                );
                assert_eq!(
                    (actual.profile_word, actual.operand, actual.slots),
                    (expected.profile_word, expected.operand, [16, 16, 17])
                );
                assert!(halcyon_data::is_valid_hero_basic_projectile(
                    actual.profile_word,
                    actual.operand
                ));
            }
        }
    });
}

#[tokio::test]
async fn karas_replays_every_cast_speed_grant_and_moving_volley_for_both_teams() {
    let orig = fixture();
    let mut count = [0; 3];
    let mut launches = 0;
    for (&index, play) in &orig {
        if !play.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
        let request = orig
            .range(..index)
            .rev()
            .find(|(_, m)| m.is(Opcode::RequestPointAbility))
            .unwrap()
            .1;
        let mut cost = orig
            .range(..index)
            .rev()
            .find_map(|(_, m)| ResourceChange::read(m))
            .unwrap();
        cost.actor = 1500;
        let group: Vec<_> = orig
            .range(index..)
            .take_while(|(_, m)| !m.is(Opcode::RequestPointAbility))
            .collect();
        let expected = group
            .iter()
            .filter_map(|(i, m)| directed(m).map(|p| (**i, p)))
            .collect::<Vec<_>>();
        let slot = usize::from(aim.selector);
        let mut ranks = [1; 3];
        ranks[slot] = match slot {
            0 => ((-cost.value - 60.) / 5.) as u8 + 1,
            1 => ((-cost.value - 60.) / 10.) as u8 + 1,
            _ => ((-cost.value - 120.) / 20.) as u8 + 1,
        };
        count[slot] += 1;
        launches += expected.len();
        aral(EntityTemplate::Karas, |r, rx| {
            let p = PositionBody::read_body(&orig[&(index + 1)].body).unwrap();
            let center = Position { x: p.x, y: p.y };
            r.world.entities.set_position(0, center);
            r.world.entities.set_position(
                1,
                Position {
                    x: center.x - 1.,
                    y: center.y,
                },
            );
            r.world.entities.set_ability_ranks(0, ranks);
            r.world.entities.set_energy(0, 500.);
            if slot == 2 {
                typhoon(r, &orig);
            }
            let mut observer = observer(r);
            r.receive(0, 0, request.clone()).unwrap();
            let mut own = Vec::new();
            let mut fired = 0;
            for _ in 0..if slot == 2 { 52 } else { 10 } {
                let step = advance(r, rx, 1);
                let offset = step.iter().filter_map(directed).count();
                own.extend(step);
                if slot != 2 || offset == 0 {
                    continue;
                }
                fired += offset;
                if let Some((_, next)) = expected.get(fired) {
                    let x = next.values[0];
                    let y = next.values[2];
                    r.world.entities.set_position(0, Position { x, y });
                    r.world.entities.set_position(1, Position { x: x - 1., y });
                } else if index == 65897 {
                    // #66066 cuts the third rank volley after four blades.
                    r.world.entities.set_hp(0, 0.);
                    r.world.entities.set_respawn(0, r.world.tick + 5 * TICK_HZ);
                }
            }
            for (seat, sent) in [own, drain(&mut observer)].into_iter().enumerate() {
                let debit = sent
                    .iter()
                    .position(|m| ResourceChange::read(m) == Some(cost))
                    .unwrap_or_else(|| panic!("energy #{index} seat {seat}"));
                let i = sent
                    .iter()
                    .position(|m| m.is(Opcode::PlayPointAbility))
                    .unwrap();
                assert!(debit < i);
                let actual = PlayPointAbilityBody::read_body(&sent[i].body).unwrap();
                assert_eq!((actual.actor, actual.selector), (1500, aim.selector));
                near(actual.coordinates, aim.coordinates);
                assert_eq!(sent[i + 1], Message::position(1500, center.x, center.y));
                for j in 2..=if slot == 2 { 4 } else { 3 } {
                    marker(&sent[i + j], &orig[&(index + j)], 1500, 1500);
                }
                let flights = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| directed(m).map(|p| (i, p)))
                    .collect::<Vec<_>>();
                assert_eq!(flights.len(), expected.len(), "#{index} seat {seat}");
                for ((pos, actual), (packet, sample)) in flights.iter().zip(&expected) {
                    assert_eq!(
                        (actual.profile_word, actual.operand, actual.slots),
                        (sample.profile_word, sample.operand, [16, 16])
                    );
                    for (a, b) in actual.values.iter().zip(sample.values) {
                        assert!((a - b).abs() < 0.0002, "#{packet} {actual:?} vs {sample:?}");
                    }
                    if let Some(m) = orig.get(&(packet + 1)).filter(|m| {
                        grant(m)
                            .is_some_and(|g| g.prefix.definition == Def::KarasDevilsDust.as_raw())
                    }) {
                        marker(&sent[pos + 1], m, 1500, 1500);
                    }
                }
                if slot == 1 {
                    let (packet, sample) = group
                        .iter()
                        .find_map(|(i, m)| {
                            tracked(m)
                                .filter(|p| {
                                    p.operand == halcyon_sim::DashProjectile::Twister as u16
                                })
                                .map(|p| (**i, p))
                        })
                        .unwrap();
                    let (pos, shot) = sent
                        .iter()
                        .enumerate()
                        .find_map(|(i, m)| {
                            tracked(m)
                                .filter(|p| p.operand == sample.operand)
                                .map(|p| (i, p))
                        })
                        .unwrap();
                    marker(&sent[pos - 1], &orig[&(packet - 1)], 1500, 1500);
                    assert_eq!(
                        (shot.profile_word, shot.slots),
                        (sample.profile_word, [16; 3])
                    );
                }
                assert!(!sent.iter().any(|m| {
                    grant(m).is_some_and(|b| b.prefix.definition == Def::KarasWindBlur.as_raw())
                }));
            }
        });
    }
    assert_eq!((count, launches), ([28, 16, 7], 92));
}
