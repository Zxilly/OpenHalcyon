//! ARAL 06, actor 1502. Reissue the original local point requests on
//! seat zero, with independently allocated passive, projectile and mark IDs.
use super::*;
use halcyon_protocol::{
    BuffDefinition as Def, ImpactBody, ModifyCooldownBody, PlayTargetAbilityBody, TalentSelection,
};
use halcyon_sim::ProjectileDefinition as Shot;

fn fixture() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/magnus_casts.tsv"
    ))
    .chain(fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/magnus_attacks.tsv"
    )))
    .chain(fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/magnus_hits.tsv"
    )))
    .map(|(_, i, m)| (i, m))
    .collect()
}

fn directed(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p))
            if p.operand == Shot::MagnusMysticMissile as u16
                || p.operand == Shot::MagnusBinding as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|b| b.source == 1500 && b.operand < 0.)
}

fn matches_def(m: &Message, def: Def) -> bool {
    grant(m).is_some_and(|g| g.prefix.source == 1500 && g.prefix.definition == def.as_raw())
}

fn marker(m: &Message, sample: &Message, target: u32) {
    let actual = grant(m).unwrap_or_else(|| panic!("expected {sample:?} at {m:?}"));
    let mut expected = grant(sample).unwrap();
    expected.prefix.source = 1500;
    expected.prefix.target = target;
    expected.prefix.instance = actual.prefix.instance;
    assert_eq!(
        (actual.prefix, actual.extras),
        (expected.prefix, expected.extras)
    );
    assert_eq!(m.opcode, sample.opcode);
}

fn both(
    r: &mut Room,
    own: &mut mpsc::Receiver<Delivery>,
    other: &mut mpsc::Receiver<Delivery>,
    ticks: u64,
) -> [Vec<Message>; 2] {
    let sent = advance(r, own, ticks);
    let mut remote = Vec::new();
    while let Ok(batch) = other.try_recv() {
        remote.extend(batch.into_records());
    }
    [sent, remote]
}

fn start(r: &mut Room, origin: &Message, ranks: [u8; 3]) -> Position {
    let p = PositionBody::read_body(&origin.body).unwrap();
    let pos = Position { x: p.x, y: p.y };
    r.world.entities.set_position(0, pos);
    r.world.entities.set_ability_ranks(0, ranks);
    r.world.entities.set_energy(0, 400.);
    r.world.entities[0].item_stats.crystal = 75.;
    for i in 0..2 {
        r.world.entities.set_max_hp(i, 20000.);
        r.world.entities.set_hp(i, 20000.);
    }
    r.visible[1].extend([1, 2]);
    pos
}

fn talent(r: &mut Room, orig: &BTreeMap<usize, Message>) {
    r.talent_levels = vec![Default::default(); 6];
    r.talent_levels[0].insert(EntityTemplate::Magnus.as_raw(), std::num::NonZeroU8::MIN);
    let equipped = r.receive(0, 0, TalentSelection::Slot2.request()).unwrap();
    let apply = equipped
        .iter()
        .find(|m| matches_def(m, Def::MagnusTalentC))
        .expect("legendary");
    marker(apply, &orig[&2902], 1500);
}

fn reductions(prefix: &[Message], orig: &BTreeMap<usize, Message>, first: usize) {
    for (offset, m) in prefix[prefix.len() - 6..].iter().enumerate() {
        let mut reference = ModifyCooldownBody::read_body(&orig[&(first + offset)].body).unwrap();
        reference.owner = 1500;
        assert_eq!(m, &reference.encode_padded(), "#{}", first + offset);
    }
}

#[tokio::test]
async fn magnus_ordinary_swings_alternate_factories_at_one_muzzle() {
    let orig = fixture();
    aral(EntityTemplate::Magnus, |r, rx| {
        let mut observer = watch_from(r, 1);
        r.visible[1].extend([1, 2]);
        r.world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
        for sent in both(r, rx, &mut observer, 2 * TICK_HZ) {
            let plays: Vec<_> = sent
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .filter_map(|m| PlayTargetAbilityBody::read_body(&m.body).ok())
                .filter(|p| p.actor == 1500 && p.target == 1501)
                .collect();
            let shots: Vec<_> = sent
                .iter()
                .filter_map(tracked)
                .filter(|f| f.slots[0] == 16)
                .collect();
            assert!(plays.len() >= 2 && shots.len() >= 2);
            for (i, (p, q)) in [(6620, 6665), (6765, 6784)].into_iter().enumerate() {
                let sample = tracked(&orig[&q]).unwrap();
                let got = &shots[i];
                assert_eq!(
                    plays[i].selector,
                    PlayTargetAbilityBody::read_body(&orig[&p].body)
                        .unwrap()
                        .selector
                );
                assert_eq!(
                    (got.profile_word, got.operand, got.slots),
                    (sample.profile_word, sample.operand, [16, 16, 17])
                );
                assert!(halcyon_data::is_valid_hero_basic_projectile(
                    got.profile_word,
                    got.operand
                ));
            }
        }
    });
}

#[tokio::test]
async fn magnus_marked_missile_scatters_between_check_and_refresh_then_attack_consumes_it() {
    let orig = fixture();
    aral(EntityTemplate::Magnus, |r, rx| {
        let center = start(r, &orig[&4572], [2, 2, 1]);
        talent(r, &orig);
        let mut observer = watch_from(r, 1);
        let disc = directed(&orig[&4610]).unwrap();
        r.world.entities.set_position(
            1,
            Position {
                x: center.x + 4. * disc.values[5],
                y: center.y + 4. * disc.values[6],
            },
        );
        r.receive(0, 0, orig[&4565].clone()).unwrap();
        both(r, rx, &mut observer, 2 * TICK_HZ);
        let center = start(r, &orig[&5067], [2, 2, 1]);
        let missile = directed(&orig[&5080]).unwrap();
        let x = center.x + 4. * missile.values[5];
        let y = center.y + 4. * missile.values[6];
        r.world.entities.set_position(1, Position { x, y });
        for (i, dy) in [(3, 2.5), (5, -3.)] {
            r.world.entities.set_position(i, Position { x, y: y + dy });
            let slot = 16 + i as u8;
            declare_victim(r, i, slot);
            let e = &r.world.entities[i];
            r.scene_views[1].declarations(&[HeroSpawnBody::new(
                e.type_id.into(),
                0,
                wire_id(e.id).into(),
                1,
                slot,
            )
            .encode()]);
            r.visible[1].insert(e.id);
        }
        r.receive(0, 0, orig[&5062].clone()).unwrap();
        let streams = both(r, rx, &mut observer, TICK_HZ);
        let mut marked_instance = None;
        for sent in streams {
            let hit = sent
                .iter()
                .position(|m| impact(m).is_some_and(|b| b.target == 1501))
                .unwrap();
            reductions(&sent[..hit], &orig, 5174);
            let i = hit + 1;
            marker(&sent[i], &orig[&5183], 1501);
            for (offset, slot) in [(1, 19), (2, 21)] {
                let shot = tracked(&sent[i + offset]).unwrap();
                let sample = tracked(&orig[&(5183 + offset)]).unwrap();
                assert_eq!(
                    (shot.profile_word, shot.operand, shot.values, shot.slots),
                    (
                        sample.profile_word,
                        sample.operand,
                        sample.values,
                        [16, 17, slot]
                    )
                );
                assert!(!sent.iter().any(|m| end(m, shot.projectile).is_some()));
            }
            marker(&sent[i + 3], &orig[&5186], 1501);
            let instance = grant(&sent[i + 3]).unwrap().prefix.instance;
            assert_eq!(*marked_instance.get_or_insert(instance), instance);
            let shot = sent.iter().find_map(directed).unwrap();
            let (point, flag) = sent.iter().find_map(|m| end(m, shot.projectile)).unwrap();
            assert_eq!(flag, 1);
            assert_eq!(
                point[1],
                end(&orig[&5187], missile.projectile).unwrap().0[1]
            );
            for victim in [1503, 1505] {
                let j = sent
                    .iter()
                    .position(|m| impact(m).is_some_and(|b| b.target == victim))
                    .unwrap();
                assert_eq!(
                    impact(&sent[j]).unwrap().word,
                    ImpactBody::read_body(&orig[&5245].body).unwrap().word
                );
                marker(&sent[j + 1], &orig[&5246], victim);
            }
        }
        r.world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
        for sent in both(r, rx, &mut observer, TICK_HZ) {
            let play = sent
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .filter_map(|m| PlayTargetAbilityBody::read_body(&m.body).ok())
                .find(|p| p.actor == 1500 && p.target == 1501)
                .unwrap();
            assert_eq!(
                play.selector,
                PlayTargetAbilityBody::read_body(&orig[&5644].body)
                    .unwrap()
                    .selector
            );
            let i = sent
                .iter()
                .position(|m| matches_def(m, Def::MagnusPerkProcDamagePfx))
                .unwrap();
            marker(&sent[i], &orig[&5688], 1501);
            let m = &sent[i + 1];
            assert_eq!(m.opcode, orig[&5689].opcode);
            let b = m.buff_mutation().expect("missing mark consumption");
            assert_eq!((b.target, b.instance), (1501, marked_instance.unwrap()));
            assert!(
                !sent
                    .iter()
                    .filter_map(tracked)
                    .any(|p| p.operand == Shot::MagnusSecondaryMissile as u16)
            );
        }
    });
}

#[tokio::test]
async fn magnus_tower_sequence_hits_both_legs_and_batches_oblivion_hero_and_structure_effects() {
    let orig = fixture();
    aral(EntityTemplate::Magnus, |r, rx| {
        let center = start(r, &orig[&14203], [3, 2, 1]);
        talent(r, &orig);
        // Keep this witness clear of both casts until Oblivion.
        r.world.entities.set_position(
            1,
            Position {
                x: center.x - 3.,
                y: center.y,
            },
        );
        let mut observer = watch_from(r, 1);
        let tower = spawn(&orig[&678]).unwrap();
        for n in [676, 677, 678] {
            let actor = spawn(&orig[&n]).unwrap();
            let target = r
                .world
                .entities
                .iter()
                .position(|e| u32::from(wire_id(e.id)) == actor.actor)
                .unwrap();
            if actor.actor != tower.actor {
                r.world.entities.set_hp(target, 0.);
                continue;
            }
            let [x, _, y] = actor.position;
            r.world.entities.set_position(target, Position { x, y });
            let id = r.world.entities[target].id;
            let slot = r.world.aral_structure_slot(id).unwrap();
            declare_victim(r, target, slot);
            r.scene_views[1].declarations(&[actor.encode()]);
            r.visible[1].insert(id);
        }
        for (request, time, refs) in [
            (14199, TICK_HZ, &[14327][..]),
            (14659, 2 * TICK_HZ, &[14751, 14798][..]),
            (14857, TICK_HZ + 4, &[14961][..]),
        ] {
            if request == 14659 {
                start(r, &orig[&14662], [3, 2, 1]);
            } else if request == 14857 {
                let p = PositionBody::read_body(&orig[&14863].body).unwrap();
                r.world.entities.set_position(
                    1,
                    Position {
                        x: p.x + 5.,
                        y: p.y - 1.6,
                    },
                );
            }
            r.receive(0, 0, orig[&request].clone()).unwrap();
            for (seat, sent) in both(r, rx, &mut observer, time).into_iter().enumerate() {
                let damage = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        impact(m)
                            .filter(|b| b.target == tower.actor)
                            .map(|b| (i, b))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    damage.len(),
                    refs.len(),
                    "#{request} seat {seat} {damage:?}"
                );
                for ((i, b), n) in damage.iter().zip(refs) {
                    let expected = ImpactBody::read_body(&orig[n].body).unwrap();
                    marker(&sent[i - 1], &orig[&(n - 1)], tower.actor);
                    assert_eq!((b.word, b.byte), (expected.word, expected.byte));
                    assert!((b.operand - expected.operand).abs() < 0.01, "#{n} {b:?}");
                    let mut actual = grant(&sent[i + 1]).expect("tower response").prefix;
                    let expected = grant(&orig[&(n + 1)]).unwrap().prefix;
                    assert_eq!((actual.source, actual.target), (tower.actor, 1500));
                    actual.target = expected.target;
                    actual.instance = expected.instance;
                    assert_eq!(actual, expected);
                    if request != 14857 {
                        marker(&sent[i + 2], &orig[&(n + 2)], tower.actor);
                        marker(&sent[i + 3], &orig[&(n + 3)], tower.actor);
                    }
                }
                if request == 14857 {
                    let hero = sent
                        .iter()
                        .position(|m| impact(m).is_some_and(|b| b.target == 1501))
                        .expect("hero damage");
                    reductions(&sent[..hero], &orig, 14950);
                    let bundle = sent
                        .iter()
                        .position(|m| matches_def(m, Def::MagnusPerkSpellMark))
                        .unwrap();
                    assert!(bundle > damage[0].0);
                    for (i, target) in [1501, tower.actor, 1501, tower.actor, 1501]
                        .into_iter()
                        .enumerate()
                    {
                        marker(&sent[bundle + i], &orig[&(14963 + i)], target);
                    }
                }
            }
        }
    });
}

#[tokio::test]
async fn magnus_replays_every_point_request_and_orients_nineteen_launches() {
    let orig = fixture();
    let mut count = [0; 3];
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
        let expected = (aim.selector != 2)
            .then(|| orig.range(index..).find_map(|(_, m)| directed(m)).unwrap());
        count[usize::from(aim.selector)] += 1;
        aral(EntityTemplate::Magnus, |r, rx| {
            let center = start(
                r,
                &orig[&(index + 1)],
                [if cost.value == -45. { 2 } else { 3 }, 2, 1],
            );
            r.world.entities.set_position(
                1,
                Position {
                    x: center.x - 0.5,
                    y: center.y,
                },
            );
            let mut observer = watch_from(r, 1);
            r.receive(0, 0, request.clone()).unwrap();
            for (seat, sent) in both(r, rx, &mut observer, 8).into_iter().enumerate() {
                let i = sent
                    .iter()
                    .position(|m| ResourceChange::read(m) == Some(cost))
                    .unwrap_or_else(|| panic!("energy #{index} seat {seat}"));
                let p = sent
                    .iter()
                    .position(|m| m.is(Opcode::PlayPointAbility))
                    .unwrap();
                assert!(p > i, "debit #{index}");
                let got = PlayPointAbilityBody::read_body(&sent[p].body).unwrap();
                assert_eq!((got.actor, got.selector), (1500, aim.selector));
                near(got.coordinates, aim.coordinates);
                assert_eq!(sent[p + 1], Message::position(1500, center.x, center.y));
                let flights = sent.iter().filter_map(directed).collect::<Vec<_>>();
                assert_eq!(
                    flights.len(),
                    usize::from(expected.is_some()),
                    "#{index} seat {seat}"
                );
                if let Some(expected) = &expected {
                    marker(&sent[p + 2], &orig[&(index + 2)], 1500);
                    let fire = &flights[0];
                    assert_eq!(
                        (fire.operand, fire.profile_word, fire.slots),
                        (expected.operand, expected.profile_word, [16; 2])
                    );
                    for (actual, reference) in fire.values.iter().zip(expected.values) {
                        assert!(
                            (actual - reference).abs() < 0.0001,
                            "#{index} {fire:?} vs {expected:?}"
                        );
                    }
                }
            }
        });
    }
    assert_eq!(count, [12, 7, 1]);
}

#[tokio::test]
async fn magnus_binding_checks_the_old_mark_and_reduces_cooldowns_before_each_hit() {
    let orig = fixture();
    aral(EntityTemplate::Magnus, |r, rx| {
        let center = start(r, &orig[&4572], [2, 2, 1]);
        let mut initial = Vec::new();
        crate::modes::scene::hero_passives::aral(&r.world, r.world.entities.view(0), &mut initial);
        marker(
            initial
                .iter()
                .find(|m| matches_def(m, Def::MagnusPassiveBehaviors))
                .unwrap(),
            &orig[&720],
            1500,
        );
        talent(r, &orig);
        let shot = directed(&orig[&4610]).unwrap();
        r.world.entities.set_position(
            1,
            Position {
                x: center.x + 4. * shot.values[5],
                y: center.y + 4. * shot.values[6],
            },
        );
        let mut observer = watch_from(r, 1);
        r.receive(0, 0, orig[&4565].clone()).unwrap();
        for sent in both(r, rx, &mut observer, 2 * TICK_HZ) {
            let hits = sent
                .iter()
                .enumerate()
                .filter_map(|(i, m)| impact(m).filter(|b| b.target == 1501).map(|b| (i, b)))
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 2, "{hits:?}");
            for ((i, h), n) in hits.iter().zip([4758, 4833]) {
                reductions(&sent[..*i], &orig, n);
                marker(&sent[i - 7], &orig[&4757], 1501);
                let sample = ImpactBody::read_body(&orig[&(n + 6)].body).unwrap();
                assert_eq!((h.word, h.byte), (sample.word, sample.byte));
                marker(&sent[i + 1], &orig[&4769], 1501);
            }
            marker(&sent[hits[0].0 + 2], &orig[&4770], 1501);
            let stun = sent
                .iter()
                .position(|m| matches_def(m, Def::Stunned))
                .expect("stun on the return leg");
            assert!(stun > hits[1].0);
            marker(&sent[stun], &orig[&4845], 1501);
            let last_cancel = sent
                .iter()
                .rposition(|m| m.is(Opcode::CancelAbility))
                .unwrap();
            marker(&sent[last_cancel + 1], &orig[&4861], 1501);
            let disc = sent.iter().find_map(directed).unwrap();
            let (at, flag) = sent
                .iter()
                .find_map(|m| end(m, disc.projectile))
                .expect("disc return");
            near(
                at,
                [
                    center.x,
                    end(&orig[&5023], shot.projectile).unwrap().0[1],
                    center.y,
                ],
            );
            assert_eq!(flag, 0);
        }
        let resume = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert_eq!(
            resume
                .iter()
                .filter(|m| matches_def(m, Def::MagnusPerkSpellMark))
                .count(),
            1
        );
        advance(r, rx, 4 * TICK_HZ);
        let expired = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(
            !expired
                .iter()
                .any(|m| matches_def(m, Def::MagnusPerkSpellMark))
        );
    });
}
