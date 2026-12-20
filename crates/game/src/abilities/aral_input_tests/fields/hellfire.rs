//! ARAL 02 and 04. Only scene-specific IDs and the three slot indices
//! change when replaying the captured target cast as seat zero.
use super::*;
use halcyon_protocol::{ActorResource, BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody};
use halcyon_sim::ProjectileDefinition;

fn samples() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/ringo_brew.tsv"))
        .map(|(_, i, m)| (i, m))
        .collect()
}

fn brew(m: &Message) -> Option<ProjectileFire<'_, 1, 3>> {
    tracked(m).filter(|shot| shot.operand == ProjectileDefinition::RingoHellfire as u16)
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn check_flight(m: &Message, sample: &Message, slots: [u8; 3]) {
    let actual = brew(m).unwrap_or_else(|| panic!("expected a Hellfire projectile, got {m:?}"));
    let expected = brew(sample).unwrap();
    assert_eq!(
        (
            actual.profile_word,
            actual.operand,
            actual.values,
            actual.slots
        ),
        (
            expected.profile_word,
            expected.operand,
            expected.values,
            slots
        )
    );
}

fn setup(r: &mut Room, spiked: bool) {
    r.world.entities.set_ability_ranks(0, [0, 0, 1]);
    r.world.entities.set_energy(0, 200.);
    if spiked {
        r.world
            .set_named_talent(
                1,
                Some(("Talent_Ringo_SpikedBrew", std::num::NonZeroU8::MIN)),
                GameData::builtin(),
            )
            .unwrap();
    }
}

fn cast(r: &mut Room) {
    let request = RequestTargetAbilityBody {
        target: 1501,
        selector: 2,
    }
    .encode_padded();
    assert!(r.receive(0, 0, request).unwrap().is_empty());
    assert!(r.seats[0].native_abilities.catalog_cast.is_some());
}

fn debit(m: &Message) -> Option<ResourceChange> {
    ResourceChange::read(m)
        .filter(|d| d.actor == 1500 && d.resource() == ActorResource::Energy && d.value < 0.)
}

#[tokio::test]
async fn hellfire_prepays_once_then_tracks_a_target_that_left_cast_range() {
    let original = samples();
    aral(EntityTemplate::Ringo, |r, rx| {
        setup(r, false);
        cast(r);
        let mut sent = advance(r, rx, 1);
        let mut expected = ResourceChange::read(&original[&18846]).unwrap();
        expected.actor = 1500;
        assert_eq!(
            sent.iter().filter_map(debit).collect::<Vec<_>>(),
            [expected]
        );
        let mut play = PlayTargetAbilityBody::read_exact_or_padded(&original[&18848].body).unwrap();
        play.actor = 1500;
        play.target = 1501;
        let index = sent
            .iter()
            .position(|m| m.is(Opcode::PlayTargetAbility))
            .unwrap();
        assert_eq!(
            PlayTargetAbilityBody::read_exact_or_padded(&sent[index].body).unwrap(),
            play
        );
        assert_eq!(debit(&sent[index - 1]), Some(expected));
        assert_eq!(sent[index + 1], Message::position(1500, 0., 4.));
        assert!(r.seats[0].native_abilities.catalog_cast.is_none());
        // 04 #95771..95999: 21.51 at release. No second range check.
        r.world
            .entities
            .set_position(1, Position { x: 21.51, y: 4. });
        sent.extend(advance(r, rx, 33));
        assert!(!sent.iter().any(|m| brew(m).is_some()));
        sent.extend(advance(r, rx, 5));
        let j = sent
            .iter()
            .position(|m| brew(m).is_some())
            .expect("locked shot at 1.8 s");
        check_flight(&sent[j], &original[&19087], [16, 16, 17]);
        let reveal = grant(&sent[j + 1]).expect("self reveal at launch").prefix;
        let recorded = grant(&original[&19088]).unwrap().prefix;
        assert_eq!(
            (
                reveal.target,
                reveal.source,
                reveal.definition,
                reveal.duration()
            ),
            (1500, 1500, recorded.definition, recorded.duration())
        );
        let id = brew(&sent[j]).unwrap().projectile;
        sent.extend(advance(r, rx, 80));
        assert_eq!(sent.iter().filter_map(debit).count(), 1);
        assert_eq!(
            sent.iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .count(),
            1
        );
        assert_eq!(sent.iter().filter_map(brew).count(), 1);
        assert!(!sent.iter().any(|m| end(m, id).is_some()));
        assert!(
            sent.iter()
                .filter_map(impact)
                .any(|h| h.source == 1500 && h.target == 1501 && h.operand == -250.)
        );
    });
}

fn compare_contact(m: &Message, original: &Message, who: (u32, u32)) {
    let mut expected = impact(original).unwrap();
    (expected.source, expected.target) = who;
    assert_eq!(impact(m), Some(expected));
}

fn compare_grant(m: &Message, original: &Message, who: (u32, u32)) {
    let recorded = grant(original).unwrap();
    let actual = grant(m).unwrap_or_else(|| panic!("expected effect, got {m:?}"));
    let mut expected = recorded.prefix;
    (expected.source, expected.target) = who;
    expected.instance = actual.prefix.instance;
    assert_eq!(actual.prefix, expected);
    assert_eq!(actual.extras, recorded.extras);
}

fn damage_to(m: &Message, target: u32) -> bool {
    impact(m).is_some_and(|h| h.target == target && h.operand < 0. && h.source == 1500)
}

#[tokio::test]
async fn continuation_uses_its_own_event_and_view_even_between_identical_hits() {
    use crate::abilities::hero_wire::contacts;
    use crate::replication::slots::tower_aggro::View;
    use halcyon_sim::{CombatEvent, ImpactEffect, ProjectileId, ProjectileLaunchKind};

    let original = samples();
    aral(EntityTemplate::Ringo, |r, _| {
        let hit = Event::Combat(CombatEvent::Damage {
            source: 1,
            target: 2,
            amount: 75.,
            hp: 300.,
            projectile: None,
            presentation: None,
            effect: ImpactEffect::Standard,
        });
        let follow = |id| {
            Event::Combat(CombatEvent::ProjectileSpawned {
                projectile: ProjectileId::Hero(id),
                source: 1,
                slot: None,
                kind: ProjectileLaunchKind::Tracked { target: 4 },
                origin_actor: Some(2),
                def_override: Some(ProjectileDefinition::RingoHellfire),
            })
        };
        let events = [hit.clone(), follow(1), hit.clone(), follow(2), hit];
        let plan = contacts::Plan::prepare(r, &events);
        let mut actions = Vec::new();
        let mut common = Vec::new();
        for step in plan.iter() {
            match step {
                contacts::Step::Project(action) => actions.push((common.len(), action)),
                contacts::Step::Event(_, event) => crate::replication::messages::append_combat(
                    &mut common,
                    &r.world,
                    event,
                    |_| true,
                ),
            }
        }
        assert_eq!(common.len(), 3);
        let first = |actor, slot| {
            let entity = &r.world.entities[(actor - 1) as usize];
            HeroSpawnBody::new(
                entity.type_id.into(),
                0,
                wire_id(actor).into(),
                entity.team.into(),
                slot,
            )
            .encode()
        };
        let mut view = View::default();
        view.declarations(&[first(1, 21), first(4, 16)]);
        let observe = |v: &mut View, scene| {
            contacts::interleave(&common, &actions, |action, out| {
                action.observer(v, scene, out)
            })
        };
        assert_eq!(observe(&mut view, true), common);
        view.declarations(&[first(2, 18)]);
        assert_eq!(observe(&mut view, false), common);
        let spectator = observe(&mut view, true);
        assert_eq!(spectator.len(), 5);
        declare_victim(r, 3, 19);
        let seat = contacts::interleave(&common, &actions, |action, out| {
            action.seat(&r.world, &mut r.scene_views[0], 0, Some(1), |_| true, out);
        });
        assert_eq!(seat.len(), 5);
        for i in [1, 3] {
            check_flight(&seat[i], &original[&38319], [16, 17, 19]);
            check_flight(&spectator[i], &original[&38319], [21, 18, 16]);
            assert_eq!(
                brew(&seat[i]).unwrap().projectile,
                brew(&spectator[i]).unwrap().projectile
            );
        }
        assert_ne!(
            brew(&seat[1]).unwrap().projectile,
            brew(&seat[3]).unwrap().projectile
        );
        for i in [0, 2, 4] {
            assert_eq!(seat[i], common[i / 2]);
            assert_eq!(spectator[i], common[i / 2]);
        }
    });
}

fn until_damage(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    target: u32,
    limit: u64,
) -> Vec<Message> {
    let mut sent = vec![];
    for _ in 0..limit {
        let frame = advance(r, rx, 1);
        let found = frame.iter().any(|m| damage_to(m, target));
        sent.extend(frame);
        if found {
            return sent;
        }
    }
    panic!(
        "no hit on {target}: {:?}",
        sent.iter().filter_map(impact).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn spiked_brew_second_leg_preserves_impact_then_returns_unscaled_splash_to_ardan() {
    let original = samples();
    aral_with_opponent(
        EntityTemplate::Ringo,
        Some(EntityTemplate::Ardan),
        |r, rx| {
            setup(r, true);
            r.world.entities[0].item_stats.crystal = 30.;
            r.world
                .entities
                .set_position(1, Position { x: 5.75, y: 4. });
            r.world.entities.set_position(3, Position { x: 11., y: 4. });
            declare_victim(r, 3, 19);
            // Independent inputs from the #38316 and #38451 health ledger.
            r.world.entities.set_max_hp(1, f32::from_bits(0x4508_77ae));
            r.world.entities.set_hp(1, f32::from_bits(0x444d_f8a8));
            r.world.entities.set_max_hp(3, 4000.);
            r.world.entities.set_hp(3, 4000.);
            cast(r);
            // Set the pre-hit health after the last scheduled regen.
            let mut sent = advance(r, rx, 2 * TICK_HZ);
            r.world.entities.set_hp(1, f32::from_bits(0x444d_f8a8));
            sent.extend(until_damage(r, rx, 1501, 12));
            let i = sent.iter().position(|m| damage_to(m, 1501)).unwrap();
            // The original Ardan is already in combat. In this controlled
            // opening both victims still have the three starting stacks.
            check_opening_travel(&sent[i - 3..i - 2], &[1501]);
            compare_grant(&sent[i - 2], &original[&38314], (1501, 1500));
            compare_grant(&sent[i - 1], &original[&38315], (1500, 1501));
            compare_contact(&sent[i], &original[&38316], (1500, 1501));
            compare_contact(&sent[i + 1], &original[&38317], (1500, 1501));
            compare_grant(&sent[i + 2], &original[&38318], (1500, 1501));
            check_flight(&sent[i + 3], &original[&38319], [16, 17, 19]);
            assert_eq!(r.world.entities.hp(1).to_bits(), 0x4421_00c5);
            r.world.entities.set_position(1, Position { x: 9., y: 4. });
            r.world.entities.set_hp(1, f32::from_bits(0x4417_63fe));
            let returned = until_damage(r, rx, 1503, 18);
            let i = returned.iter().position(|m| damage_to(m, 1503)).unwrap();
            let mut travel = halcyon_protocol::AttributeChange::read(&original[&38445]).unwrap();
            travel.actor = 1503;
            assert_eq!(
                halcyon_protocol::AttributeChange::read(&returned[i - 3]),
                Some(travel)
            );
            compare_grant(&returned[i - 2], &original[&38446], (1503, 1500));
            compare_grant(&returned[i - 1], &original[&38447], (1500, 1503));
            compare_contact(&returned[i], &original[&38448], (1500, 1503));
            for offset in 1..=2 {
                compare_grant(
                    &returned[i + offset],
                    &original[&(38448 + offset)],
                    (1501, 1501),
                );
            }
            for offset in 3..=5 {
                compare_contact(
                    &returned[i + offset],
                    &original[&(38448 + offset)],
                    (1501, 1501),
                );
            }
            compare_grant(&returned[i + 6], &original[&38454], (1500, 1503));
            let gift = impact(&original[&38452]).unwrap().operand;
            assert_eq!(
                r.world.entities.hp(1),
                f32::from_bits(0x4417_63fe) - 272.5 + gift + gift
            );
            sent.extend(returned);
            // The two travelling burns continue independently after separation.
            r.world.entities.set_position(1, Position { x: 4.5, y: 4. });
            r.world.entities.set_hp(1, 1700.);
            sent.extend(advance(r, rx, 4 * TICK_HZ + 1));
            let sample = impact(&original[&14711]).unwrap();
            for target in [1501, 1503] {
                let hits = sent
                    .iter()
                    .filter_map(impact)
                    .filter(|h| {
                        h.source == 1500
                            && h.target == target
                            && h.word == sample.word
                            && h.operand < 0.
                    })
                    .collect::<Vec<_>>();
                assert_eq!(hits.len(), 4, "{hits:?}");
                for h in hits {
                    assert_eq!(
                        (h.operand, h.byte, h.flag),
                        (sample.operand, sample.byte, sample.flag)
                    );
                }
            }
            let ids = sent
                .iter()
                .filter_map(brew)
                .map(|s| s.projectile)
                .collect::<Vec<_>>();
            assert_eq!(ids.len(), 2);
            for id in ids {
                assert!(!sent.iter().any(|m| end(m, id).is_some()));
            }
            assert_eq!(
                sent.iter()
                    .filter_map(grant)
                    .filter(|b| b.prefix.definition == Def::RingoHellfireBrewBurn.as_raw())
                    .count(),
                2
            );
        },
    );
}

#[tokio::test]
async fn hellfire_reflex_blocks_both_applications_without_stopping_the_impact() {
    use halcyon_sim::{BasicItem, Command};
    let original = samples();
    aral(EntityTemplate::Ringo, |r, rx| {
        let item = equip_at_base(r, 1, BasicItem::ReflexBlock);
        setup(r, true);
        r.world.entities.set_ability_ranks(0, [0, 0, 3]);
        r.world.entities[0].item_stats.crystal = 340.;
        r.world.entities.set_max_hp(1, 4000.);
        r.world.entities.set_hp(1, 4000.);
        cast(r);
        advance(r, rx, 34);
        r.world
            .command(2, Command::ActivateReflexBlock { instance: item })
            .unwrap();
        let sent = advance(r, rx, 5 * TICK_HZ);
        let i = sent.iter().position(|m| damage_to(m, 1501)).unwrap();
        compare_contact(&sent[i], &original[&96683], (1500, 1501));
        let mut blocked = original[&96682].clone();
        blocked.body[..4].copy_from_slice(&1501u32.to_be_bytes());
        let blocks = sent
            .iter()
            .enumerate()
            .filter_map(|(j, m)| {
                if m.opcode != blocked.opcode || m.body[..4] != blocked.body[..4] {
                    return None;
                }
                let mut m = m.clone();
                m.pad_transport_body();
                assert_eq!(m, blocked);
                Some(j)
            })
            .collect::<Vec<_>>();
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0] < i && blocks[1] > i);
        assert_eq!(sent.iter().filter(|m| damage_to(m, 1501)).count(), 1);
        assert!(
            !sent
                .iter()
                .filter_map(grant)
                .any(|g| g.prefix.definition == Def::RingoHellfireBrewBurn.as_raw())
        );
    });
}

#[tokio::test]
async fn hellfire_resamples_burn_radius_and_restores_only_a_visible_carrier() {
    let original = samples();
    aral(EntityTemplate::Ringo, |r, rx| {
        setup(r, false);
        r.world.entities.set_position(3, Position { x: 6.3, y: 4. });
        declare_victim(r, 3, 19);
        for victim in [1, 3] {
            r.world.entities.set_max_hp(victim, 4000.);
            r.world.entities.set_hp(victim, 4000.);
        }
        cast(r);
        let first = until_damage(r, rx, 1501, 45);
        let apps = |sent: &[Message]| {
            sent.iter()
                .filter_map(grant)
                .filter(|b| b.prefix.definition == Def::RingoHellfireBrewBurn.as_raw())
                .map(|b| b.prefix)
                .collect::<Vec<_>>()
        };
        let applied = apps(&first);
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].target, 1501);
        assert!(first.iter().any(|m| damage_to(m, 1503)));
        assert_eq!(first.iter().filter_map(brew).count(), 1);
        let tick = r.world.tick;
        let word = impact(&original[&14711]).unwrap().word;
        for (n, x, expected) in [
            (1, 6.3, false),
            (2, 5.8, true),
            (3, 6.3, false),
            (4, 5.8, true),
        ] {
            r.world.entities.set_position(3, Position { x, y: 4. });
            let sent = advance(r, rx, TICK_HZ);
            assert_eq!(r.world.tick, tick + n * TICK_HZ);
            let hits = sent
                .iter()
                .filter_map(impact)
                .filter(|h| h.source == 1500 && h.word == word && h.operand == -55.)
                .map(|h| h.target)
                .collect::<Vec<_>>();
            assert_eq!(
                hits,
                if expected {
                    vec![1503, 1501]
                } else {
                    vec![1501]
                }
            );
            let frames = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            let resumed = apps(&frames);
            assert_eq!(resumed.len(), usize::from(n < 4));
            if let Some(buff) = resumed.first() {
                assert_eq!(
                    (buff.instance, buff.source, buff.target, buff.duration()),
                    (applied[0].instance, 1500, 1501, (4 - n) as f32)
                );
            }
            assert!(
                !frames
                    .iter()
                    .any(|m| debit(m).is_some() || brew(m).is_some() || damage_to(m, 1501))
            );
            if n == 2 {
                let mut partial = crate::replication::slots::tower_aggro::View::default();
                partial.declarations(&[HeroSpawnBody::new(
                    r.world.entities[1].type_id.into(),
                    0,
                    1501,
                    1,
                    17,
                )
                .encode()]);
                assert!(apps(&r.ability_wire.reconnect_frames(&r.world, &partial, 1)).is_empty());
            }
        }
    });
}

#[tokio::test]
async fn hellfire_only_starts_one_spellfire_burn_for_four_area_pulses() {
    let original = samples();
    aral(EntityTemplate::Ringo, |r, rx| {
        equip_at_base(r, 0, halcyon_sim::BasicItem::Spellfire);
        setup(r, true);
        r.world.entities.set_ability_ranks(0, [0, 0, 3]);
        r.world.entities[0].item_stats.crystal = 340.;
        r.world.entities.set_max_hp(1, 8000.);
        r.world.entities.set_hp(1, 8000.);
        cast(r);
        let sent = advance(r, rx, 10 * TICK_HZ);
        let hit = impact(&original[&76934]).unwrap();
        let burn = impact(&original[&77107]).unwrap();
        let hits = sent
            .iter()
            .filter_map(impact)
            .filter(|h| h.source == 1500 && h.target == 1501 && h.operand < 0.)
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 11, "{hits:?}");
        assert_eq!(hits[0].operand, hit.operand);
        assert_eq!(
            hits.iter()
                .filter(|h| h.word == burn.word && h.operand == burn.operand)
                .count(),
            4
        );
        assert_eq!(
            hits.iter()
                .filter(|h| h.word == burn.word && h.operand > burn.operand)
                .count(),
            6
        );
        for sample in [76930, 76931, 76940] {
            let def = grant(&original[&sample]).unwrap().prefix.definition;
            assert_eq!(
                sent.iter()
                    .filter_map(grant)
                    .filter(|b| b.prefix.definition == def && b.prefix.target == 1501)
                    .count(),
                1,
                "definition {def}"
            );
        }
    });
}
