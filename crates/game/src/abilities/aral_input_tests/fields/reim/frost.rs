//! ARAL 01. Swap recorded Reim 1505 into control seat 1500.
use super::*;
use halcyon_protocol::{ActorResource, BuffDefinition as Def, ImpactBody};
use halcyon_sim::Command;
use std::num::NonZeroU8;

type Samples = BTreeMap<usize, Message>;

fn samples() -> Samples {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/reim_frost.tsv"
    ))
    .map(|(_, i, m)| (i, m))
    .collect()
}

fn winds() -> Samples {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/reim_winds.tsv"
    ))
    .map(|(_, i, m)| (i, m))
    .collect()
}

fn minions(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> [usize; 2] {
    r.world.tick = 15 * TICK_HZ - 1;
    advance(r, rx, 3 * TICK_HZ + 1);
    long_winter(r);
    r.world.entities.set_position(1, Position { x: 55., y: 4. });
    let enemies = r
        .world
        .entities
        .iter()
        .enumerate()
        .filter_map(|(i, e)| (e.kind == Kind::Minion && e.team == 1).then_some(i))
        .take(2)
        .collect::<Vec<_>>();
    let pair = [enemies[0], enemies[1]];
    for (n, i) in pair.into_iter().enumerate() {
        r.world.entities.set_max_hp(i, 2000.);
        r.world.entities.set_hp(i, 2000.);
        r.world.entities.set_position(
            i,
            Position {
                x: 1. + n as f32,
                y: 4.,
            },
        );
        declare_victim(r, i, 52 + n as u8);
    }
    pair
}

#[tokio::test]
async fn winter_spire_splits_minion_gains_before_every_hit_and_shatter() {
    let recorded = samples();
    aral(EntityTemplate::Reim, |r, rx| {
        let victims = minions(r, rx);
        let ids = victims.map(|i| u32::from(wire_id(r.world.entities[i].id)));
        r.world.entities.set_ability_ranks(0, [3, 1, 1]);
        r.receive(
            0,
            0,
            RequestPointAbilityBody {
                coordinates: [1.5, 0., 4.],
                selector: 0,
            }
            .encode_padded(),
        )
        .unwrap();
        for (ticks, numbers) in [(14, [12110, 12112]), (TICK_HZ, [11495, 11495])] {
            let sent = advance(r, rx, ticks);
            let hits = sent
                .iter()
                .enumerate()
                .filter_map(|(n, m)| Some((n, hit(m)?.target)))
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 2);
            assert_eq!(sent.iter().filter_map(gain).count(), 2);
            for ((pos, target), sample) in hits.into_iter().zip(numbers) {
                assert!(ids.contains(&target));
                check_gain(&sent[pos - 1], &recorded[&(sample - 1)]);
                check_hit(&sent[pos], &recorded[&sample], target, true);
            }
            assert!(sent.iter().filter_map(grant).all(|g| {
                !(g.prefix.definition == grant(&recorded[&3589]).unwrap().prefix.definition
                    && (ids.contains(&g.prefix.target) || ids.contains(&g.prefix.source)))
            }));
            // Pin the same pair for the second impact without freezing the simulation.
            for i in victims {
                r.world.entities.set_position(i, Position { x: 1.5, y: 4. });
            }
        }
    });
}

#[tokio::test]
async fn frostguard_lane_swings_grant_the_minimum_on_a_small_pulse() {
    let recorded = samples();
    aral(EntityTemplate::Reim, |r, rx| {
        let victim = minions(r, rx)[0];
        let id = r.world.entities[victim].id;
        let target = u32::from(wire_id(id));
        r.world.entities.set_level(0, 4);
        r.world.command(1, Command::Attack(id)).unwrap();
        let out = advance(r, rx, 15);
        let hits = out
            .iter()
            .enumerate()
            .filter_map(|(n, m)| hit(m).map(|_| n))
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 2);
        for (at, sample) in hits.into_iter().zip([7833, 7924]) {
            check_gain(&out[at - 1], &recorded[&(sample - 1)]);
            check_hit(&out[at], &recorded[&sample], target, true);
            if sample == 7833 {
                check_grant(&out[at + 1], &recorded[&7834], 1500, target);
                check_grant(&out[at + 2], &recorded[&7835], 1500, target);
            }
        }
    });
}

#[tokio::test]
async fn winter_spire_places_spellfire_after_sight_and_before_the_impact() {
    let recorded = samples();
    aral(EntityTemplate::Reim, |r, rx| {
        let origin = r.world.entities.position(0);
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        r.world.entities.set_gold(0, 20_000);
        r.world
            .purchase(1, halcyon_sim::BasicItem::Spellfire)
            .unwrap();
        r.world.entities.set_position(0, origin);
        long_winter(r);
        r.world.entities.set_ability_ranks(0, [5, 2, 1]);
        r.world.entities.set_level(0, 9);
        r.world.entities[0].item_stats.crystal = 130.;
        let mut peer = watch_from(r, 1);
        r.receive(
            0,
            0,
            RequestPointAbilityBody {
                coordinates: [3., 0., 4.],
                selector: 0,
            }
            .encode_padded(),
        )
        .unwrap();
        for sent in both(r, rx, &mut peer, 24) {
            let hits = sent
                .iter()
                .enumerate()
                .filter_map(|(n, m)| hit(m).map(|_| n))
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 2);
            let at = hits[0];
            check_travel(&sent[at - 8], &recorded[&43168]);
            check_gain(&sent[at - 7], &recorded[&43169]);
            check_grant(&sent[at - 6], &recorded[&43170], 1501, 1500);
            for i in 3..=5 {
                check_grant(&sent[at - i], &recorded[&(43176 - i)], 1500, 1501);
            }
            for i in [1, 2] {
                let mut sample =
                    halcyon_protocol::AttributeChange::read(&recorded[&(43176 - i)]).unwrap();
                sample.actor = 1501;
                assert_eq!(
                    halcyon_protocol::AttributeChange::read(&sent[at - i]),
                    Some(sample)
                );
            }
            check_hit(&sent[at], &recorded[&43176], 1501, false);
            check_gain(&sent[hits[1] - 1], &recorded[&43263]);
            check_hit(&sent[hits[1]], &recorded[&43264], 1501, false);
        }
    });
}

pub(super) fn long_winter(r: &mut Room) {
    r.world
        .set_named_talent(
            1,
            Some(("Talent_Reim_LongWinter", NonZeroU8::new(10).unwrap())),
            GameData::builtin(),
        )
        .unwrap();
    r.world.entities[0].item_stats.crystal = 30.;
    r.world.entities.set_energy(0, 600.);
    r.visible[1].extend([1, 2]);
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|p| p.source == 1500 && p.operand < 0.)
}

fn gain(m: &Message) -> Option<ResourceChange> {
    ResourceChange::read(m)
        .filter(|c| c.actor == 1500 && c.index == ActorResource::FortifiedHealth.raw())
}

fn check_travel(m: &Message, sample: &Message) {
    let mut expected = halcyon_protocol::AttributeChange::read(sample).unwrap();
    expected.actor = 1501;
    assert_eq!(halcyon_protocol::AttributeChange::read(m), Some(expected));
}

fn check_gain(m: &Message, expected: &Message) {
    let got = gain(m).unwrap_or_else(|| panic!("missing 041D/5 at {m:?}"));
    let mut source = ResourceChange::read(expected).unwrap();
    source.actor = 1500;
    assert!(
        (got.value - source.value).abs() < 0.0001,
        "{got:?} / {source:?}"
    );
    source.value = got.value;
    assert_eq!(got, source);
}

fn check_hit(m: &Message, expected: &Message, target: u32, compare_damage: bool) {
    let got = hit(m).expect("missing impact");
    let sample = ImpactBody::read_body(&expected.body).unwrap();
    assert_eq!(got.target, target);
    assert_eq!(
        (got.word, got.byte, got.flag),
        (sample.word, sample.byte, sample.flag)
    );
    if compare_damage {
        assert!(
            (got.operand - sample.operand).abs() < 0.001,
            "{got:?} / {sample:?}"
        );
    }
}

fn check_grant(m: &Message, expected: &Message, source: u32, target: u32) -> u32 {
    let got = grant(m).unwrap_or_else(|| panic!("missing grant at {m:?}"));
    let mut sample = grant(expected).unwrap();
    sample.prefix.source = source;
    sample.prefix.target = target;
    sample.prefix.instance = got.prefix.instance;
    assert_eq!(sample.prefix, got.prefix);
    assert_eq!(sample.extras, got.extras);
    got.prefix.instance
}

pub(super) fn expect_spell(sent: &[Message], recorded: &Samples, impact: usize) {
    let at = sent
        .iter()
        .position(|m| hit(m).is_some_and(|p| p.target == 1501))
        .expect("spell hit");
    check_travel(&sent[at - 4], &recorded[&(impact - 4)]);
    check_gain(&sent[at - 3], &recorded[&(impact - 3)]);
    let first = check_grant(&sent[at - 2], &recorded[&(impact - 2)], 1501, 1500);
    let second = check_grant(&sent[at - 1], &recorded[&(impact - 1)], 1500, 1501);
    assert_ne!(first, second);
    check_hit(&sent[at], &recorded[&impact], 1501, false);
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

#[tokio::test]
async fn frostguard_marks_the_swing_and_never_adds_instant_crystal_damage() {
    let recorded = samples();
    aral(EntityTemplate::Reim, |r, rx| {
        long_winter(r);
        r.world.entities.set_level(0, 4);
        r.world.entities.set_position(1, Position { x: 1., y: 4. });
        let mut peer = watch_from(r, 1);
        r.world.command(1, Command::Attack(2)).unwrap();
        let sent = (0..12)
            .find_map(|_| {
                let out = both(r, rx, &mut peer, 1);
                out[0].iter().any(|m| hit(m).is_some()).then_some(out)
            })
            .expect("melee contact");
        r.world.command(1, Command::Stop).unwrap();
        for out in sent {
            assert_eq!(out.iter().filter_map(gain).count(), 1);
            assert_eq!(out.iter().filter_map(hit).count(), 1);
            let at = out.iter().position(|m| hit(m).is_some()).unwrap();
            // The original victim lost travel to Chill Winds at #3586.
            // A stand-alone swing reaches the same victim at full speed.
            check_travel(&out[at - 2], &recorded[&3586]);
            check_gain(&out[at - 1], &recorded[&3654]);
            check_hit(&out[at], &recorded[&3655], 1501, false);
            let frost = check_grant(&out[at + 1], &recorded[&3656], 1500, 1501);
            let slow = check_grant(&out[at + 2], &recorded[&3657], 1500, 1501);
            assert_eq!(slow, frost + 1);
            for def in [Def::ReimFrostSlow, Def::ReimFrostDoT] {
                assert_eq!(
                    out.iter()
                        .filter_map(grant)
                        .filter(|g| g.prefix.definition == def.as_raw())
                        .count(),
                    1
                );
            }
            assert!(out.iter().filter_map(grant).all(|g| {
                g.prefix.definition != Def::ReimPerkFrost.as_raw()
                    && g.prefix.definition != Def::Slow.as_raw()
            }));
        }
        let resumed = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        for def in [Def::ReimFrostDoT, Def::ReimFrostSlow] {
            assert_eq!(
                resumed
                    .iter()
                    .filter_map(grant)
                    .filter(|g| g.prefix.definition == def.as_raw())
                    .count(),
                1
            );
        }
        for sent in both(r, rx, &mut peer, 7) {
            assert_eq!(sent.iter().filter_map(hit).count(), 0);
        }
        for sent in both(r, rx, &mut peer, 1) {
            let at = sent
                .iter()
                .position(|m| hit(m).is_some())
                .expect("first pulse");
            check_gain(&sent[at - 1], &recorded[&3707]);
            check_hit(&sent[at], &recorded[&3708], 1501, false);
            assert_eq!(sent.iter().filter_map(gain).count(), 1);
        }
    });
}

#[tokio::test]
async fn winter_spire_and_chill_winds_grant_before_mutual_sight_on_both_seats() {
    let recorded = samples();
    for (selector, sample) in [(0, 6594), (1, 3590)] {
        aral(EntityTemplate::Reim, |r, rx| {
            long_winter(r);
            r.world.entities.set_ability_ranks(0, [3, 1, 1]);
            if selector == 0 {
                // #6472..6590. Reproduce one restored stack by consuming
                // Travel Boots, then waiting for the first recovery.
                let pos = r.world.entities.position(1);
                r.world
                    .entities
                    .set_position(1, r.world.entities.position(3));
                r.world.entities.set_gold(1, 20_000);
                r.world
                    .purchase(2, halcyon_sim::BasicItem::TravelBoots)
                    .unwrap();
                let upgrade = r
                    .world
                    .purchase(2, halcyon_sim::BasicItem::JourneyBoots)
                    .unwrap();
                assert_eq!(upgrade.removed_travel_speed(), 0.5);
                r.world.entities.set_position(1, pos);
                advance(r, rx, TICK_HZ / 2 - 1);
                let gained = advance(r, rx, 1);
                let gain = gained
                    .iter()
                    .find(|m| {
                        halcyon_protocol::AttributeChange::read(m).is_some_and(|a| {
                            a.actor == 1501
                                && a.index
                                    == halcyon_sim::NativeItemStat::MoveSpeedFlat.wire_index()
                        })
                    })
                    .unwrap();
                check_travel(gain, &recorded[&6472]);
            }
            let mut peer = watch_from(r, 1);
            let input = if selector == 0 {
                RequestPointAbilityBody {
                    coordinates: [3., 0., 4.],
                    selector,
                }
                .encode_padded()
            } else {
                RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector,
                }
                .encode_padded()
            };
            r.receive(0, 0, input).unwrap();
            for sent in both(r, rx, &mut peer, 14) {
                expect_spell(&sent, &recorded, sample);
                assert_eq!(sent.iter().filter_map(gain).count(), 1);
                if selector == 1 {
                    let at = sent.iter().position(|m| hit(m).is_some()).unwrap();
                    let roots = sent
                        .iter()
                        .enumerate()
                        .filter_map(|(n, m)| {
                            grant(m)
                                .is_some_and(|g| {
                                    g.prefix.definition == Def::ReimImmobilize.as_raw()
                                })
                                .then_some(n)
                        })
                        .collect::<Vec<_>>();
                    let [root] = roots[..] else {
                        panic!("expected one root: {roots:?}")
                    };
                    assert!(root > at);
                    check_grant(&sent[root], &recorded[&3591], 1500, 1501);
                    assert_eq!(sent[root + 1], Message::position(1501, 3., 4.));
                }
            }
        });
    }
}

#[tokio::test]
async fn chill_winds_replays_all_twelve_observed_releases_with_their_cast_reveal() {
    use halcyon_protocol::PlayTargetAbilityBody;
    let recorded = winds();
    let mut casts = 0;
    let ranks = GameData::builtin()
        .ability_ranks_for_slot(
            EntityTemplate::Reim,
            Slot::B,
            AbilityParameter::EnergyCost.as_str(),
        )
        .unwrap();
    for (&n, m) in &recorded {
        if !m.is(Opcode::PlayTargetAbility) {
            continue;
        }
        let cast = PlayTargetAbilityBody::read_body(&m.body).unwrap();
        let mut cost = ResourceChange::read(&recorded[&(n - 1)]).unwrap();
        let rank = 1 + ranks.iter().position(|&x| x == -cost.value).unwrap();
        let effect = recorded
            .range(n..)
            .find_map(|(_, m)| m.play_pfx_at_location())
            .unwrap();
        assert_eq!(cost.actor, cast.actor);
        assert_eq!(effect.actor, cast.actor);
        cost.actor = 1500;
        aral(EntityTemplate::Reim, |r, rx| {
            r.world.entities.set_ability_ranks(0, [1, rank as u8, 1]);
            let heading = effect.yaw_rad();
            // Give the actor a measured heading before placing it at the
            // recorded cast center. We have the server play, not its C2S request.
            r.world
                .command(
                    1,
                    Command::MoveTo(Position {
                        x: 2. * heading.cos(),
                        y: 4. + 2. * heading.sin(),
                    }),
                )
                .unwrap();
            advance(r, rx, 2);
            r.world.entities.set_position(
                0,
                Position {
                    x: effect.position[0],
                    y: effect.position[2],
                },
            );
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: cast.target,
                    selector: cast.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let out = advance(r, rx, 2);
            let at = out
                .iter()
                .position(|m| m.is(Opcode::PlayPfxAtLocation))
                .unwrap_or_else(|| panic!("missing effect at #{n}"));
            assert_eq!(ResourceChange::read(&out[at - 3]), Some(cost), "#{n}");
            assert_eq!(
                out[at - 2],
                Message::ability_target_used(1500, cast.target, cast.selector)
            );
            check_grant(&out[at - 1], &recorded[&(n + 1)], 1500, 1500);
            let actual = out[at].play_pfx_at_location().unwrap();
            assert_eq!(
                (actual.actor, actual.effect_key, actual.position),
                (1500, effect.effect_key, effect.position)
            );
            assert!(
                (actual.yaw_rad() - heading).abs() < 0.00015,
                "#{n}: {} vs {heading}",
                actual.yaw_rad()
            );
            assert_eq!(
                out.iter()
                    .filter_map(grant)
                    .filter(|grant| {
                        grant.prefix.target == 1500
                            && grant.prefix.source == 1500
                            && grant.prefix.definition == Def::Revealed.as_raw()
                    })
                    .count(),
                1,
                "#{n}"
            );
        });
        casts += 1;
    }
    assert_eq!(casts, 12);
}

#[tokio::test]
async fn chill_winds_control_snapshot_keeps_only_the_native_root() {
    aral(EntityTemplate::Reim, |r, rx| {
        r.world.entities.set_ability_ranks(0, [5, 2, 1]);
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 1,
            }
            .encode_padded(),
        )
        .unwrap();
        let sent = advance(r, rx, 4);
        let root = sent
            .iter()
            .filter_map(grant)
            .find(|g| g.prefix.definition == Def::ReimImmobilize.as_raw())
            .unwrap()
            .prefix;
        let generation = r.seats[0].peers[0].as_ref().unwrap().generation;
        r.detach(0, 0, generation);
        let (tx, _replacement) = mpsc::channel(32);
        r.attach(r.players[0], tx, watch::channel(false).0).unwrap();
        r.receive(0, 0, Message::known(Opcode::RequestSceneSnapshot, [0; 6]))
            .unwrap();
        let opening = r
            .receive(
                0,
                0,
                Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            )
            .unwrap();
        assert!(opening.iter().any(|m| m.is(Opcode::HeroSpawn)));
        let roots = opening
            .iter()
            .filter_map(grant)
            .filter(|g| {
                g.prefix.target == root.target
                    && matches!(
                        Def::from_raw(g.prefix.definition),
                        Some(Def::Rooted | Def::ReimImmobilize)
                    )
            })
            .map(|g| g.prefix)
            .collect::<Vec<_>>();
        assert_eq!(roots.len(), 1, "{roots:?}");
        assert_eq!(roots[0].definition, root.definition);
        assert_eq!(roots[0].instance, root.instance);
        assert!(roots[0].duration() > 0. && roots[0].duration() < root.duration());
    });
}

#[tokio::test]
async fn chill_winds_overdrive_resumes_until_waterwall_clears_the_impairment() {
    aral_with_opponent(
        EntityTemplate::Reim,
        Some(EntityTemplate::Lorelai),
        |r, rx| {
            r.world.entities.set_ability_ranks(0, [4, 5, 1]);
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector: 1,
                }
                .encode_padded(),
            )
            .unwrap();
            let sent = advance(r, rx, 4);
            let root = sent
                .iter()
                .filter_map(grant)
                .find(|g| g.prefix.definition == Def::ReimImmobilize.as_raw())
                .unwrap()
                .prefix;
            // This rank is supplied by the ability table, outside the observed sample.
            assert_eq!(root.duration(), 1.5);
            cleanse_with_waterwall(r, rx, root);
        },
    );
}

#[tokio::test]
async fn chill_winds_pins_each_target_only_after_the_last_impact_and_resumes_the_root() {
    let recorded = winds();
    aral(EntityTemplate::Reim, |r, rx| {
        let [a, b] = minions(r, rx);
        let victims = [(a, 43338, 43355), (b, 43340, 43357), (1, 43350, 43363)];
        r.world.entities.set_position(1, Position { x: 3., y: 4. });
        r.world.entities.set_ability_ranks(0, [5, 2, 1]);
        r.world.entities[0].item_stats.crystal = 130.;
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 1,
            }
            .encode_padded(),
        )
        .unwrap();
        let sent = advance(r, rx, 2);
        let last_hit = sent
            .iter()
            .rposition(|m| hit(m).is_some())
            .expect("three targets");
        let roots: Vec<_> = sent
            .iter()
            .enumerate()
            .filter_map(|(n, m)| {
                let g = grant(m)?;
                (g.prefix.definition == Def::ReimImmobilize.as_raw()).then_some((n, g.prefix))
            })
            .collect();
        assert_eq!(roots.len(), victims.len());
        let resumed = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        for (i, sample_hit, sample_root) in victims {
            let target = u32::from(wire_id(r.world.entities[i].id));
            let at = sent
                .iter()
                .position(|m| hit(m).is_some_and(|p| p.target == target))
                .unwrap();
            check_hit(&sent[at], &recorded[&sample_hit], target, i != 1);
            if i != 1 {
                check_gain(&sent[at - 1], &recorded[&(sample_hit - 1)]);
            }
            let &(root, g) = roots.iter().find(|(_, g)| g.target == target).unwrap();
            assert!(root > last_hit);
            check_grant(&sent[root], &recorded[&sample_root], 1500, target);
            let sample = &recorded[&(sample_root + 1)];
            assert_eq!(sample.known_opcode(), sent[root + 1].known_opcode());
            assert_eq!(
                PositionBody::read_body(&sample.body).unwrap().actor,
                grant(&recorded[&sample_root]).unwrap().prefix.target
            );
            let p = r.world.entities.position(i);
            assert_eq!(sent[root + 1], Message::position(target as u16, p.x, p.y));
            let snapshot = resumed
                .iter()
                .filter_map(grant)
                .find(|a| a.prefix.instance == g.instance)
                .expect("root on rejoin");
            assert_eq!(
                (
                    snapshot.prefix.target,
                    snapshot.prefix.source,
                    snapshot.prefix.definition
                ),
                (target, 1500, g.definition)
            );
            assert!(snapshot.prefix.duration() > 0. && snapshot.prefix.duration() < 1.);
        }
        let after = advance(r, rx, TICK_HZ);
        assert!(!after.iter().any(|m| {
            m.buff_mutation()
                .is_some_and(|b| roots.iter().any(|(_, g)| g.instance == b.instance))
        }));
        let expired = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(
            !expired
                .iter()
                .filter_map(grant)
                .any(|g| g.prefix.definition == Def::ReimImmobilize.as_raw())
        );
    });
}
