//! ARAL 00. Use the recorded 0415 selectors and replay the 17 moving
//! anchors, including their actual terrain and cancellation points.
use super::*;
use halcyon_protocol::{
    BuffDefinition as Def, ImpactBody, OrbitAction, PlayTargetAbilityBody, ZoneAction,
};
type Original = BTreeMap<usize, Message>;
fn fixture() -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/lyra_bulwark.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}

fn prepare(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    expected: &EntitySpawnBody,
    rank: u8,
    ult: u8,
) {
    r.scene_views[0].declarations(&[HeroSpawnBody::new(
        EntityTemplate::Lyra.as_raw().into(),
        expected.skin,
        1500,
        0,
        16,
    )
    .encode()]);
    for i in 1..6 {
        let x = if r.world.entities[i].team == 0 {
            -50.
        } else {
            50.
        };
        r.world.entities.set_position(i, Position { x, y: 4. });
    }
    r.world
        .set_named_talent(
            1,
            Some((
                "Talent_Lyra_MobileBulwark",
                std::num::NonZeroU8::new(10).unwrap(),
            )),
            GameData::builtin(),
        )
        .unwrap();
    r.world.entities.set_ability_ranks(0, [1, rank, ult]);
    r.world
        .command(
            1,
            halcyon_sim::Command::MoveTo(Position {
                x: expected.forward[0],
                y: 4. + expected.forward[2],
            }),
        )
        .unwrap();
    advance(r, rx, 2);
    r.world.command(1, halcyon_sim::Command::Stop).unwrap();
    r.world.entities.set_position(
        0,
        Position {
            x: expected.position[0],
            y: expected.position[2],
        },
    );
    r.world.entities.set_energy(0, 400.);
}

fn cast(r: &mut Room, original: &Message) {
    let p = PlayTargetAbilityBody::read_exact_or_padded(&original.body).unwrap();
    let request = RequestTargetAbilityBody {
        target: p.target,
        selector: p.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
}

fn child(m: &Message) -> Option<EntitySpawnBody> {
    spawn(m).filter(|x| x.template == u32::from(Child::LyraBulwark.as_raw()))
}

fn open(sent: &[Message], f: &Original, n: usize, pos: Position) -> (u32, u32) {
    let mut children = sent
        .iter()
        .enumerate()
        .filter_map(|(i, m)| child(m).map(|c| (i, c)));
    let (index, b) = children
        .next()
        .unwrap_or_else(|| panic!("missing wall at #{n}"));
    assert!(children.next().is_none());
    let expected = child(&f[&n]).unwrap();
    assert_eq!(b.owner_actor(), Some(1500));
    assert_eq!(b.skin, expected.skin);
    assert_eq!(b.position, [pos.x, expected.position[1], pos.y], "#{n}");
    assert_eq!(b.visibility_required, expected.visibility_required);
    assert_eq!(b.visibility_mask[1], expected.visibility_mask[2]);
    assert_eq!(b.forward[1].to_bits(), expected.forward[1].to_bits());
    for (observed, want) in b.forward.into_iter().zip(expected.forward) {
        assert!((observed - want).abs() < 0.00001, "#{n}: {observed} {want}");
    }
    let batch = &sent[index..index + 6];
    for (i, record) in batch.iter().enumerate() {
        assert_eq!(record.opcode, f[&(n + i)].opcode, "#{}", n + i);
        assert!(
            crate::transport::recording::is_recordable_message(record.clone()),
            "record #{n}+{i}"
        );
    }
    for i in [1, 2] {
        let mark = grant(&batch[i]).unwrap().prefix;
        let want = grant(&f[&(n + i)]).unwrap().prefix;
        assert_eq!((mark.source, mark.target), (1500, b.actor));
        assert_eq!(
            (mark.duration_bits, mark.definition),
            (want.duration_bits, want.definition)
        );
    }
    let Some(OrbitAction::Start {
        actor,
        center,
        parameter,
        position,
        ..
    }) = batch[3].orbit_action()
    else {
        panic!()
    };
    let Some(OrbitAction::Start {
        parameter: want, ..
    }) = f[&(n + 3)].orbit_action()
    else {
        panic!()
    };
    assert_eq!((actor, center, parameter), (b.actor, 1500, want));
    assert_eq!(
        [position.x_bits, position.y_bits, position.z_bits],
        b.position.map(f32::to_bits)
    );
    assert_eq!(batch[4], Message::position(b.actor as u16, pos.x, pos.y));
    let Some(ZoneAction::Create {
        id,
        source,
        anchor,
        parameters,
        flag,
        ..
    }) = batch[5].zone_action()
    else {
        panic!()
    };
    let Some(ZoneAction::Create {
        parameters: want,
        flag: w,
        ..
    }) = f[&(n + 5)].zone_action()
    else {
        panic!()
    };
    assert_eq!((source, anchor, flag), (1500, b.actor, w));
    assert_eq!(&parameters[..2], &want[..2]);
    assert!((f32::from_bits(parameters[2]) - f32::from_bits(want[2])).abs() < 0.00001);
    (b.actor, id)
}

#[tokio::test]
async fn bulwark_replays_all_seventeen_mobile_orbits_and_reconnects() {
    let f = fixture();
    let mut count = 0;
    for (&n, b) in f.iter().filter_map(|(n, m)| child(m).map(|b| (n, b))) {
        let (&j, play) = f
            .range(..n)
            .rev()
            .find(|(_, m)| m.is(Opcode::PlayTargetAbility))
            .unwrap();
        let (end, cancel) = f
            .range(n..)
            .find_map(|(&k, m)| match m.orbit_action() {
                Some(OrbitAction::Cancel {
                    actor, position, ..
                }) if actor == b.actor => Some((k, position)),
                _ => None,
            })
            .unwrap();
        let start = Position {
            x: b.position[0],
            y: b.position[2],
        };
        let p = Position {
            x: f32::from_bits(cancel.x_bits),
            y: f32::from_bits(cancel.z_bits),
        };
        let cost = f
            .range(..j)
            .rev()
            .find_map(|(_, m)| ResourceChange::read(m))
            .unwrap();
        let rank = GameData::builtin()
            .ability_ranks_for_slot(
                EntityTemplate::Lyra,
                Slot::B,
                AbilityParameter::EnergyCost.as_str(),
            )
            .unwrap()
            .iter()
            .position(|v| *v == -cost.value)
            .unwrap()
            + 1;
        aral(EntityTemplate::Lyra, |r, rx| {
            for (_, death) in f.range(..n).filter(|(_, m)| m.is(Opcode::ActorDeath)) {
                let victim = halcyon_protocol::DeathBody::read_body(&death.body)
                    .unwrap()
                    .victim;
                if let Some(idx) = r
                    .world
                    .entities
                    .iter()
                    .position(|e| e.kind == Kind::Tower && u32::from(wire_id(e.id)) == victim)
                {
                    r.world.entities.set_hp(idx, 0.);
                }
            }
            // The control session maps Lyra onto the opposite team and
            // holds each start point for 7.75 s. Isolate the orbit clock
            // from unrelated turret fire. Replay her actual death below.
            r.world.entities.set_max_hp(0, 20_000.);
            r.world.entities.set_hp(0, 20_000.);
            prepare(r, rx, &b, rank as u8, u8::from(n > 21829));
            cast(r, play);
            let mut sent = advance(r, rx, 12);
            assert!(sent.iter().all(|m| child(m).is_none()), "early #{n}");
            sent.extend(advance(r, rx, 1));
            let (actor, zone) = open(&sent, &f, n, start);
            assert_eq!(
                sent.iter()
                    .filter(|m| m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&m.body).is_ok_and(|x| x
                            .actor
                            == 1500
                            && x.selector == 2
                            && x.target == u32::MAX))
                    .count(),
                1,
                "#{j}"
            );
            let at = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::PlayTargetAbility) && m.body.starts_with(&1500u32.to_be_bytes())
                })
                .unwrap();
            assert_eq!(sent[at + 1], Message::position(1500, start.x, start.y));
            let reveal = grant(&sent[at + 2]).unwrap().prefix;
            let expected = grant(&f[&(j + 2)]).unwrap().prefix;
            assert_eq!(
                (reveal.definition, reveal.duration_bits),
                (expected.definition, expected.duration_bits)
            );
            assert_eq!(
                sent[..at]
                    .iter()
                    .filter_map(ResourceChange::read)
                    .filter(|b| b.actor == 1500 && b.index == cost.index && b.value == cost.value)
                    .count(),
                1
            );
            let mut active = advance(r, rx, 155);
            r.world.entities.set_position(0, p);
            if n == 53113 {
                let death = halcyon_protocol::DeathBody::read_body(&f[&55185].body).unwrap();
                assert_eq!(death.victim, b.owner_actor().unwrap());
                r.world.entities.set_position(1, p);
                declare_victim(r, 1, 17);
                assert!(r.world.entities.hp(2) > 0.);
                r.world.entities.set_position(2, p);
                r.world.entities.set_hp(0, 0.);
            }
            let trailing = advance(r, rx, 4);
            if n == 53113 {
                let expected = grant(&f[&55207]).unwrap().prefix;
                assert!(r.world.visible_index(0, 1));
                assert!(
                    marks(&trailing, 1501).contains(&(expected.definition, expected.duration_bits))
                );
            }
            active.extend(trailing);
            for m in &active {
                assert!(
                    child(m).is_none()
                        && m.orbit_action().is_none()
                        && !(m.is(Opcode::TeleportTo) && m.body.starts_with(&actor.to_be_bytes())),
                    "#{n} {:?} hp={} tick={}",
                    m.known_opcode(),
                    r.world.entities.hp(0),
                    r.world.tick
                );
            }
            let mut back = vec![];
            r.ability_wire
                .resume_children(&r.world, &r.scene_views[0], Some(0), &mut back);
            assert_eq!(open(&back, &f, n, p), (actor, zone));
            let exit = advance(r, rx, 1);
            let relevant = exit
                .iter()
                .filter(|m| match m.known_opcode() {
                    Some(Opcode::CancelAutoOrbit | Opcode::DestroyEntity) => {
                        m.body.starts_with(&actor.to_be_bytes())
                    }
                    Some(Opcode::DestroyZoneOfControl) => m.body.starts_with(&zone.to_be_bytes()),
                    _ => false,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                relevant.iter().map(|m| m.opcode).collect::<Vec<_>>(),
                [
                    f[&end].opcode,
                    f[&(end + 1)].opcode,
                    Opcode::DestroyEntity.raw()
                ],
                "#{end}"
            );
            let Some(OrbitAction::Cancel { position, .. }) = relevant[0].orbit_action() else {
                panic!()
            };
            assert_eq!(position, cancel);
            assert!(
                relevant
                    .into_iter()
                    .all(|m| crate::transport::recording::is_recordable_message(m.clone()))
            );
            back.clear();
            r.ability_wire
                .resume_children(&r.world, &r.scene_views[0], Some(0), &mut back);
            assert!(back.iter().all(|m| child(m).is_none()));
        });
        count += 1;
    }
    assert_eq!(count, 17);
}

fn marks(sent: &[Message], target: u32) -> Vec<(u16, u16)> {
    sent.iter()
        .filter_map(grant)
        .filter_map(|m| {
            let b = m.prefix;
            (b.source == 1500
                && b.target == target
                && matches!(
                    Def::from_raw(b.definition),
                    Some(
                        Def::LyraBulwarkSlow
                            | Def::LyraBulwarkImmunity
                            | Def::LyraPortalRecentlyUsed
                    )
                ))
            .then_some((b.definition, b.duration_bits))
        })
        .collect()
}

#[tokio::test]
async fn bulwark_pulse_wall_contacts_and_portal_lock_match_three_ranks() {
    let f = fixture();
    for (play, n, rank, indices) in [
        (6468, 6555, 3, vec![6538, 6543, 6565]),
        (33776, 33866, 4, vec![33861, 33862, 33872, 33873]),
        (66235, 66333, 5, vec![66312, 66321, 33872, 33873]),
    ] {
        let expected: Vec<_> = indices
            .iter()
            .map(|j| {
                let b = grant(&f[j]).unwrap().prefix;
                (b.definition, b.duration_bits)
            })
            .collect();
        aral(EntityTemplate::Lyra, |r, rx| {
            let sample = child(&f[&n]).unwrap();
            let ult = u8::from(n > 21829);
            prepare(r, rx, &sample, rank, ult);
            let p = Position { x: 0., y: 4. };
            r.world.entities.set_position(0, p);
            r.world.entities.set_position(1, Position { x: 5.1, y: 4. });
            cast(r, &f[&play]);
            let sent = advance(r, rx, 13);
            assert_eq!(marks(&sent, 1501), expected, "#{n}");
            let damage = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body)
                            .is_ok_and(|b| b.source == 1500 && b.target == 1501 && b.operand < 0.)
                })
                .unwrap();
            let hit = ImpactBody::read_body(&sent[damage].body).unwrap();
            let obs = ImpactBody::read_body(&f[&6546].body).unwrap();
            assert_eq!(
                (hit.word, hit.byte, hit.flag),
                (obs.word, obs.byte, obs.flag)
            );
            let immunity = sent
                .iter()
                .position(|m| {
                    grant(m).is_some_and(|b| {
                        b.prefix.target == 1501
                            && b.prefix.definition == Def::LyraBulwarkImmunity.as_raw()
                    })
                })
                .unwrap();
            let birth = sent.iter().position(|m| child(m).is_some()).unwrap();
            assert!(
                immunity < damage && damage < birth,
                "immunity {immunity}, damage {damage}, birth {birth}"
            );
            assert!(marks(&advance(r, rx, 1), 1501).is_empty());
            assert_eq!(marks(&advance(r, rx, 1), 1501), expected[2..]);
            r.world.entities.set_position(1, Position { x: 2., y: 4. });
            assert_eq!(marks(&advance(r, rx, 2), 1501), expected[3..]);
            r.world.entities.set_position(1, Position { x: 6.2, y: 4. });
            assert_eq!(marks(&advance(r, rx, 2), 1501), expected[2..]);
        });
    }
}

#[tokio::test]
async fn bulwark_pulses_every_minion_and_hero_before_the_first_immunity() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        prepare(r, rx, &child(&f[&6555]).unwrap(), 3, 0);
        r.world.entities[0].item_stats.crystal = 39.;
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        r.world.entities.set_position(1, Position { x: 3., y: 4. });
        cast(r, &f[&6468]);
        advance(r, rx, 12);
        let mut minions = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.team == 1 && e.kind == Kind::Minion).then_some(i));
        let indices = [minions.next().unwrap(), minions.next().unwrap()];
        let ids = indices.map(|i| u32::from(wire_id(r.world.entities[i].id)));
        for (n, i) in indices.into_iter().enumerate() {
            r.world.entities.set_position(
                i,
                Position {
                    x: 1. + n as f32,
                    y: 4.,
                },
            );
            r.world.entities.set_hp(i, 600.);
            declare_victim(r, i, 52 + n as u8);
        }
        let sent = advance(r, rx, 1);
        let start = sent
            .iter()
            .position(|m| {
                grant(m).is_some_and(|g| g.prefix.definition == Def::LyraBulwarkSlow.as_raw())
            })
            .unwrap();
        let birth = sent.iter().position(|m| child(m).is_some()).unwrap();
        // #6536..46 is already in combat. The new room has a full
        // Travel grant, as in #23716..20, on its hero only.
        let group = &sent[start..birth];
        let mut debit = group[8].clone();
        debit.pad_transport_body();
        assert_eq!(debit, f[&23717]);
        let group = check_opening_travel(group, &[1501]);
        let victims = [0, 1].map(|i| grant(&group[i]).unwrap().prefix.target);
        assert!(victims == ids || victims == [ids[1], ids[0]], "{victims:?}");
        let remap = |id| match id {
            1502 => 1500,
            4621 => victims[0],
            4589 => victims[1],
            _ => id,
        };
        for (i, n) in (6536..=6546).enumerate() {
            let msg = &group[i];
            assert_eq!(msg.opcode, f[&n].opcode, "#{n}");
            if let Some(mut expected) = grant(&f[&n]) {
                let actual = grant(msg).unwrap();
                expected.prefix.source = remap(expected.prefix.source);
                expected.prefix.target = remap(expected.prefix.target);
                expected.prefix.instance = actual.prefix.instance;
                assert_eq!(actual.prefix, expected.prefix, "#{n}");
                assert_eq!(actual.extras, expected.extras);
            } else {
                let actual = ImpactBody::read_body(&msg.body).unwrap();
                let mut expected = ImpactBody::read_body(&f[&n].body).unwrap();
                expected.source = remap(expected.source);
                expected.target = remap(expected.target);
                if n == 6546 {
                    // Blackfeather has different defenses in this room.
                    assert!(actual.operand < 0.);
                    expected.operand = actual.operand;
                }
                assert_eq!(actual, expected, "#{n}");
            }
        }
        assert_eq!(group.len(), 11);
    });
}

#[tokio::test]
async fn bulwark_finishes_both_lethal_contacts_and_the_mobile_anchor_before_deaths() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        prepare(r, rx, &child(&f[&92240]).unwrap(), 5, 1);
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        cast(r, &f[&92156]);
        advance(r, rx, 12);
        let mut minions = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.team == 1 && e.kind == Kind::Minion).then_some(i));
        let indices = [minions.next().unwrap(), minions.next().unwrap()];
        let ids = indices.map(|i| u32::from(wire_id(r.world.entities[i].id)));
        for (n, i) in indices.into_iter().enumerate() {
            r.world.entities.set_position(
                i,
                Position {
                    x: [1., 5.1][n],
                    y: 4.,
                },
            );
            r.world.entities.set_hp(i, 8.);
            declare_victim(r, i, 52 + n as u8);
        }
        let sent = advance(r, rx, 1);
        let start = sent
            .iter()
            .position(|m| {
                grant(m).is_some_and(|g| g.prefix.definition == Def::LyraBulwarkSlow.as_raw())
            })
            .expect("missing lethal pulse");
        let group = &sent[start..];
        let birth = group
            .iter()
            .position(|m| child(m).is_some())
            .expect("missing anchor");
        assert_eq!(birth, 6, "{group:?}");
        let remap = |id| match id {
            1502 => 1500,
            15111 => ids[0],
            15152 => ids[1],
            _ => id,
        };
        let marker = |msg: &Message, n: usize| {
            let actual = grant(msg).unwrap_or_else(|| panic!("#{n}: {msg:?}"));
            let mut expected = grant(&f[&n]).unwrap();
            expected.prefix.source = remap(expected.prefix.source);
            expected.prefix.target = remap(expected.prefix.target);
            expected.prefix.instance = actual.prefix.instance;
            assert_eq!(actual.prefix, expected.prefix, "#{n}");
            assert_eq!(actual.extras, expected.extras);
        };
        for (i, n) in (92234..=92239).enumerate() {
            assert_eq!(group[i].opcode, f[&n].opcode);
            if f[&n].is(Opcode::HealthImpact) {
                let actual = ImpactBody::read_body(&group[i].body).unwrap();
                let expected = ImpactBody::read_body(&f[&n].body).unwrap();
                assert_eq!(
                    (actual.source, actual.target),
                    (1500, remap(expected.target))
                );
                assert_eq!(
                    (actual.word, actual.byte, actual.flag),
                    (expected.word, expected.byte, expected.flag)
                );
                assert!(actual.operand < -8.);
            } else {
                marker(&group[i], n);
            }
        }
        for j in 0..6 {
            assert_eq!(group[birth + j].opcode, f[&(92240 + j)].opcode);
        }
        let grants: Vec<_> = group
            .iter()
            .enumerate()
            .skip(birth + 6)
            .filter(|(_, m)| {
                grant(m).is_some_and(|b| ids.contains(&b.prefix.target) && b.prefix.source == 1500)
            })
            .collect();
        assert_eq!(grants.len(), 3, "{group:?}");
        for (i, (_, msg)) in grants.iter().enumerate() {
            marker(msg, 92246 + i);
        }
        let deaths: Vec<_> = group
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is(Opcode::ActorDeath))
            .map(|(i, m)| (i, halcyon_protocol::DeathBody::read_body(&m.body).unwrap()))
            .filter(|(_, d)| ids.contains(&d.victim))
            .collect();
        assert_eq!(deaths.len(), 2);
        for ((i, death), n) in deaths.into_iter().zip([92276, 92289]) {
            let sample = halcyon_protocol::DeathBody::read_body(&f[&n].body).unwrap();
            assert!(i > grants[2].0);
            assert_eq!(
                (death.source, death.victim),
                (remap(sample.source), remap(sample.victim))
            );
        }
        let back = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(
            !back
                .iter()
                .filter_map(grant)
                .any(|g| ids.contains(&g.prefix.target))
        );
    });
}

#[tokio::test]
async fn bulwark_restores_one_live_anchor_on_a_fresh_connection() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, _| {
        let (_, mut original) = take_scene(r, 0);
        let sample = child(&f[&6555]).unwrap();
        prepare(r, &mut original, &sample, 3, 0);
        let origin = Position { x: 0., y: 4. };
        r.world.entities.set_position(0, origin);
        cast(r, &f[&6468]);
        let sent = advance(r, &mut original, 13);
        let (actor, zone) = open(&sent, &f, 6555, origin);
        let before = r.seats[0].peers[0].as_ref().unwrap().generation;
        let (scene, mut resumed) = take_scene(r, 0);
        let after = r.seats[0].peers[0].as_ref().unwrap().generation;
        assert_ne!(before, after);
        assert_eq!(
            scene
                .iter()
                .filter_map(child)
                .map(|c| c.actor)
                .collect::<Vec<_>>(),
            [actor]
        );
        assert_eq!(
            scene
                .iter()
                .filter(|m| matches!(m.orbit_action(),
            Some(OrbitAction::Start { actor: id, center: 1500, .. }) if id == actor))
                .count(),
            1
        );
        assert_eq!(
            scene
                .iter()
                .filter(|m| matches!(m.zone_action(),
            Some(ZoneAction::Create { id, anchor, .. }) if id == zone && anchor == actor))
                .count(),
            1
        );
        let rest = advance(r, &mut resumed, 160);
        assert!(rest.iter().all(|m| child(m).is_none()));
        assert_eq!(
            rest.iter()
                .filter(|m| matches!(m.orbit_action(),
            Some(OrbitAction::Cancel { actor: id, .. }) if id == actor))
                .count(),
            1
        );
        assert_eq!(
            rest.iter()
                .filter(|m| m.is(Opcode::DestroyZoneOfControl)
                    && m.body.starts_with(&zone.to_be_bytes()))
                .count(),
            1
        );
    });
}

#[tokio::test]
async fn bulwark_opens_before_travel_and_grants_sight_even_when_shroud_blocks_the_hit() {
    let f = fixture();
    for blocked in [false, true] {
        aral(EntityTemplate::Lyra, |r, rx| {
            if blocked {
                equip_at_base(r, 1, halcyon_sim::BasicItem::SeraphicShell);
            }
            prepare(r, rx, &child(&f[&6555]).unwrap(), 3, 0);
            r.world.entities.set_position(0, Position { x: 0., y: 4. });
            r.world.entities.set_position(1, Position { x: 3., y: 4. });
            let hp = r.world.entities.hp(1);
            let mut defender = watch_from(r, 1);
            cast(r, &f[&6468]);
            let owner = advance(r, rx, 13);
            let other = std::iter::from_fn(|| defender.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>();
            assert_eq!(r.world.entities.hp(1) == hp, blocked);
            for sent in [&owner, &other] {
                let at = sent
                    .iter()
                    .position(|m| {
                        grant(m).is_some_and(|g| {
                            g.prefix.definition == Def::LyraBulwarkImmunity.as_raw()
                                && g.prefix.target == 1501
                        })
                    })
                    .unwrap();
                let marker = |i: usize, n: usize| {
                    let got = grant(&sent[i]).unwrap_or_else(|| panic!("#{n}: {:?}", &sent[at..]));
                    let mut want = grant(&f[&n]).unwrap();
                    for actor in [&mut want.prefix.target, &mut want.prefix.source] {
                        if *actor == 1502 {
                            *actor = 1500;
                        }
                    }
                    want.prefix.instance = got.prefix.instance;
                    assert_eq!(got.prefix, want.prefix, "#{n}");
                    assert_eq!(got.extras, want.extras);
                };
                let first = if blocked { 53397 } else { 23716 };
                marker(at, first);
                let mut debit = sent[at + 1].clone();
                debit.pad_transport_body();
                assert_eq!(debit, f[&(first + 1)]);
                if blocked {
                    assert_eq!(sent[at + 2], f[&53399]);
                    marker(at + 3, 53400);
                    marker(at + 4, 53401);
                    marker(at + 5, 53402);
                    assert!(!sent[at..].iter().any(|m| m.is(Opcode::HealthImpact)));
                } else {
                    marker(at + 2, 23718);
                    marker(at + 3, 23719);
                    let hit = ImpactBody::read_body(&sent[at + 4].body).unwrap();
                    let observed = ImpactBody::read_body(&f[&23720].body).unwrap();
                    assert_eq!((hit.target, hit.source), (1501, 1500));
                    assert_eq!(
                        (hit.word, hit.byte, hit.flag),
                        (observed.word, observed.byte, observed.flag)
                    );
                    assert!(hit.operand < 0.);
                }
            }
        });
    }
}

#[tokio::test]
async fn bulwark_on_a_returning_hero_cancels_the_first_speed_grant_after_sight() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        prepare(r, rx, &child(&f[&6555]).unwrap(), 3, 0);
        let home = r.world.aral_hero_pad(2).unwrap();
        r.world.entities.set_position(1, home);
        let returned = r.world.tick;
        r.world.entities.set_respawn(1, returned);
        let (_, mut defender) = take_scene(r, 1);
        let active = |m: &Message| {
            grant(m).and_then(|g| {
                (g.prefix.target == 1501
                    && g.prefix.definition == Def::SpawnStageMidMatchSpeedBoost.as_raw())
                .then_some(g.prefix.instance)
            })
        };
        advance(r, rx, 18);
        assert_eq!(
            r.world.aral_platform_remaining_ticks(2),
            halcyon_sim::ARAL_PLATFORM_TICKS
        );
        let at = halcyon_protocol::PositionBody::read_body(&f[&73684].body).unwrap();
        let outside = Position { x: -at.x, y: at.y };
        r.world.entities.set_position(1, outside);
        assert!(!r.world.in_spawn_stage(1, outside));
        advance(r, rx, 13);
        r.world.entities.set_position(
            0,
            Position {
                x: outside.x - 5.1,
                y: outside.y,
            },
        );
        let hp = r.world.entities.hp(1);
        cast(r, &f[&6468]);
        advance(r, rx, 13);
        assert_eq!(r.world.entities.hp(1), hp);
        assert_eq!(r.world.aral_platform_remaining_ticks(2), 4);
        let mut sent: Vec<_> = std::iter::from_fn(|| defender.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let pulses = sent.iter().filter_map(active).collect::<Vec<_>>();
        assert_eq!(pulses.len(), 7);
        let first = sent
            .iter()
            .position(|m| {
                grant(m).is_some_and(|g| {
                    g.prefix.definition == Def::LyraBulwarkImmunity.as_raw()
                        && g.prefix.target == 1501
                })
            })
            .unwrap();
        let expected = f[&73696].buff_mutation().unwrap();
        assert_eq!(
            expected.instance,
            grant(&f[&73213]).unwrap().prefix.instance
        );
        assert_ne!(
            expected.instance,
            grant(&f[&73638]).unwrap().prefix.instance
        );
        for (i, n) in (73692..=73696).enumerate() {
            let m = &mut sent[first + i];
            assert_eq!(m.opcode, f[&n].opcode, "#{n}");
            if let Some(mut want) = grant(&f[&n]) {
                let actual = grant(m).unwrap();
                if want.prefix.source == 1502 {
                    want.prefix.source = 1500;
                }
                if want.prefix.target == 1502 {
                    want.prefix.target = 1500;
                }
                want.prefix.instance = actual.prefix.instance;
                assert_eq!(actual.prefix, want.prefix, "#{n}");
            } else if n == 73693 {
                m.pad_transport_body();
                assert_eq!(*m, f[&n]);
            } else {
                let got = m.buff_mutation().unwrap();
                assert_eq!(
                    (got.target, got.instance, got.change),
                    (expected.target, pulses[0], expected.change)
                );
            }
        }
        assert!(sent.iter().all(|m| !m.is(Opcode::HealthImpact)
            || ImpactBody::read_body(&m.body).unwrap().target != 1501));
        assert_eq!(r.world.aral_respawn_speed_remaining_ticks(2), 0);
        let (scene, _) = take_scene(r, 1);
        assert!(scene.iter().all(|m| active(m).is_none()));
    });
}

#[tokio::test]
async fn bulwark_repeats_the_three_original_turret_impacts_on_wall_contact() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        let b = child(&f[&14504]).unwrap();
        prepare(r, rx, &b, 3, 0);
        // Swap team zero's 2007 for the corresponding enemy outer turret.
        let idx = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && u32::from(wire_id(e.id)) == 2015)
            .unwrap();
        let turret = r.world.entities[idx].id;
        declare_victim(r, idx, r.world.aral_structure_slot(turret).unwrap());
        let anchor = r.world.entities.position(idx);
        let at = |d| Position {
            x: anchor.x - d,
            y: anchor.y,
        };
        r.world.entities.set_position(0, at(7.71));
        // #6540 is 251.7 before armor. Rank three = 240 + 30% CP.
        r.world.entities[0].item_stats.crystal = 39.;
        r.world.entities.set_max_hp(0, 20_000.);
        r.world.entities.set_hp(0, 20_000.);
        cast(r, &f[&14460]);
        let start = advance(r, rx, 13);
        assert!(marks(&start, 2015).is_empty());
        let mut hits = vec![];
        let mut contacts = Vec::new();
        for tick in 1..=152 {
            let distance = match tick {
                1..=13 => 7.71,
                14..=66 => 5.12,
                67..=99 => 4.31,
                100..=134 => 6.20,
                _ => 7.03,
            };
            r.world.entities.set_position(0, at(distance));
            let sent = advance(r, rx, 1);
            contacts.extend(marks(&sent, 2015));
            for (i, m) in sent
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is(Opcode::HealthImpact))
            {
                let hit = ImpactBody::read_body(&m.body).unwrap();
                if hit.target == 2015 && hit.source == 1500 && hit.operand < 0. {
                    let sight = grant(&sent[i - 1]).unwrap().prefix;
                    let sample = grant(&f[&14642]).unwrap().prefix;
                    assert_eq!((sight.target, sight.source), (2015, 1500));
                    assert_eq!(
                        (sight.definition, sight.duration_bits),
                        (sample.definition, sample.duration_bits)
                    );
                    assert_eq!(
                        grant(&sent[i - 2]).unwrap().prefix.definition,
                        Def::LyraBulwarkImmunity.as_raw()
                    );
                    assert!(marks(&sent[..i], 2015).contains(&(
                        Def::LyraBulwarkImmunity.as_raw(),
                        grant(&f[&14641]).unwrap().prefix.duration_bits
                    )));
                    hits.push((tick, hit));
                }
            }
        }
        assert_eq!(
            hits.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
            [14, 66, 118]
        );
        let original = f
            .values()
            .filter_map(grant)
            .filter(|b| {
                b.prefix.target == 2007
                    && matches!(
                        Def::from_raw(b.prefix.definition),
                        Some(Def::LyraBulwarkSlow | Def::LyraBulwarkImmunity)
                    )
            })
            .map(|b| (b.prefix.definition, b.prefix.duration_bits))
            .collect::<Vec<_>>();
        assert_eq!(contacts, original);
        assert_eq!(contacts.len(), 45 + 3);
        for ((_, hit), n) in hits.iter().zip([14643, 15182, 15826]) {
            let expected = ImpactBody::read_body(&f[&n].body).unwrap();
            assert_eq!(
                (hit.word, hit.byte, hit.flag),
                (expected.word, expected.byte, expected.flag)
            );
            assert!(
                (hit.operand - expected.operand).abs() < 0.001,
                "#{n} {hit:?}, {expected:?}"
            );
        }
    });
}

#[tokio::test]
async fn bulwark_after_lyras_death_locks_only_for_witnesses_of_the_active_wall() {
    let f = fixture();
    let lock = grant(&f[&55207]).unwrap().prefix;
    aral(EntityTemplate::Lyra, |r, rx| {
        prepare(r, rx, &child(&f[&53113]).unwrap(), 5, 1);
        let origin = Position { x: 0., y: 4. };
        r.world.entities.set_position(0, origin);
        r.world.entities.set_position(1, Position { x: 1., y: 4. });
        r.world.entities.set_position(2, Position { x: 3., y: 4. });
        let mut enemy = watch_from(r, 1);
        cast(r, &f[&53034]);
        let sent = advance(r, rx, 13);
        let actor = sent.iter().find_map(child).unwrap().actor;
        let drain = |rx: &mut mpsc::Receiver<Delivery>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            drain(&mut enemy).iter().find_map(child).unwrap().actor,
            actor
        );
        r.world.entities.set_hp(0, 1.);
        r.world.command(2, Command::Attack(1)).unwrap();
        let death =
            |m: &Message| m.is(Opcode::ActorDeath) && m.body.starts_with(&1500u32.to_be_bytes());
        assert!((0..TICK_HZ).any(|_| advance(r, rx, 1).iter().any(death)));
        assert!(drain(&mut enemy).iter().any(death));
        assert!(!r.world.visible_index(1, 0));
        assert!(r.world.visible_index(0, 1));
        let mut late = watch_from(r, 3);
        r.scene_views[3].declarations(&[HeroSpawnBody::new(
            r.world.entities[1].type_id.into(),
            0,
            1501,
            1,
            17,
        )
        .encode()]);
        let own = advance(r, rx, 4);
        for (who, sent) in [("owner", own), ("victim", drain(&mut enemy))] {
            assert_eq!(
                marks(&sent, 1501),
                [(lock.definition, lock.duration_bits); 2],
                "{who}"
            );
        }
        let unwitnessed = drain(&mut late);
        assert!(unwitnessed.iter().all(|m| child(m).is_none()));
        assert!(marks(&unwitnessed, 1501).is_empty());

        // A new connection has the dead roster slot, but cannot inherit
        // the wall declaration from the victim's previous connection.
        for team in [0, 1] {
            let mut opening = r.spawn_view(Some(team));
            r.ability_wire
                .append_reconnect_frames(&r.world, team, &mut opening);
            assert_eq!(
                opening.iter().find_map(child).map(|wall| wall.actor),
                (team == 0).then_some(actor)
            );
            assert_eq!(
                marks(&opening, 1501).iter().any(|m| m.0 == lock.definition),
                team == 0,
                "reconnecting team {team}"
            );
        }
    });
}

#[tokio::test]
async fn bulwark_late_enemy_gets_one_orbit_and_no_hidden_end_position() {
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        let sample = child(&f[&6555]).unwrap();
        prepare(r, rx, &sample, 3, 0);
        let mut opponent = watch_from(r, 1);
        let mut ally = watch_from(r, 2);
        let origin = Position { x: 0., y: 4. };
        r.world.entities.set_position(0, origin);
        cast(r, &f[&6468]);
        let sent = advance(r, rx, 13);
        let key = open(&sent, &f, 6555, origin);
        let drain = |rx: &mut mpsc::Receiver<Delivery>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        let team = drain(&mut ally);
        assert_eq!(key, open(&team, &f, 6555, origin));
        assert!(!r.world.visible_index(1, 0));
        let hidden = drain(&mut opponent);
        assert!(
            hidden
                .iter()
                .all(|m| child(m).is_none() && m.orbit_action().is_none())
        );
        let mut back = vec![];
        r.ability_wire
            .resume_children(&r.world, &r.scene_views[1], Some(1), &mut back);
        assert!(!back.iter().any(|m| child(m).is_some()));
        r.world.entities.set_position(1, Position { x: 3., y: 4. });
        let seen = advance(r, &mut opponent, 10);
        assert!(r.world.visible_index(1, 0));
        assert_eq!(key, open(&seen, &f, 6555, origin));
        r.world.entities.set_position(1, Position { x: 50., y: 4. });
        let rest = advance(r, &mut opponent, 151);
        assert!(!r.world.visible_index(1, 0));
        assert!(
            rest.iter()
                .all(|m| m.orbit_action().is_none() && child(m).is_none())
        );
        let ends = rest
            .iter()
            .filter_map(|m| match m.known_opcode() {
                Some(Opcode::DestroyZoneOfControl) if m.body.starts_with(&key.1.to_be_bytes()) => {
                    Some(Opcode::DestroyZoneOfControl)
                }
                Some(Opcode::DestroyEntity) if m.body.starts_with(&key.0.to_be_bytes()) => {
                    Some(Opcode::DestroyEntity)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ends, [Opcode::DestroyZoneOfControl, Opcode::DestroyEntity]);
    });
}

#[tokio::test]
async fn bulwark_updates_the_same_eight_visibility_rows_on_brush_changes() {
    use halcyon_protocol::VisibilityBody;
    let f = fixture();
    aral(EntityTemplate::Lyra, |r, rx| {
        let sample = child(&f[&6555]).unwrap();
        prepare(r, rx, &sample, 3, 0);
        cast(r, &f[&6468]);
        let mut sent = advance(r, rx, 14);
        let b = sent.iter().find_map(child).unwrap();
        for n in [7086, 7208] {
            let body = PositionBody::read_body(&f[&n].body).unwrap();
            let p = Position {
                x: body.x,
                y: body.y,
            };
            assert_eq!(r.world.in_brush(p), n == 7086, "#{n}");
            r.world.entities.set_position(0, p);
            sent.extend(advance(r, rx, 2));
        }
        let rows = |s: &[Message], actor| {
            s.iter()
                .filter(|m| m.is(Opcode::ModifyVisibility))
                .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
                .filter(|v| v.actor == actor)
                .map(|v| (v.index, v.state, v.masks))
                .collect::<Vec<_>>()
        };
        let mut expected = rows(&f.values().cloned().collect::<Vec<_>>(), sample.actor);
        // Swap the two teams while keeping the index iteration order.
        expected[8].0 = 1;
        expected.swap(10, 11);
        expected[10].0 = 1;
        expected[11].0 = 2;
        expected.swap(18, 19);
        expected[18].0 = 1;
        expected[19].0 = 2;
        assert_eq!(rows(&sent, b.actor), expected);
    });
}
