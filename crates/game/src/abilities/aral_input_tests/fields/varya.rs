//! Follow each Varya hop on both sides of the ARAL control room.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ImpactBody, ModifyCooldownBody};
use halcyon_sim::{AbilitySlot, CastTarget, Command};

mod storm;
mod vamp;

fn fixture(rows: &str) -> BTreeMap<usize, Message> {
    fixtures::indexed(rows).map(|(_, i, m)| (i, m)).collect()
}

fn watch(r: &mut Room, additional: &[(usize, f32)]) -> mpsc::Receiver<Delivery> {
    let receiver = watch_from(r, 1);
    r.visible[1].extend([1, 2]);
    for &(i, x) in additional {
        let slot = 16 + i as u8;
        r.world.entities.set_position(i, Position { x, y: 4. });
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
    receiver
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut frames = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        frames.extend(batch.into_records());
    }
    frames
}

fn compare_marker(m: &Message, sample: &Message, target: u32, source: u32, previous: Option<u32>) {
    let actual = grant(m).unwrap_or_else(|| panic!("expected {sample:?}, received {m:?}"));
    let mut expected = grant(sample).unwrap();
    expected.prefix.target = target;
    expected.prefix.source = source;
    expected.prefix.instance = actual.prefix.instance;
    if let Some(actor) = previous {
        expected.extras.as_mut().unwrap().words[2] = actor;
    }
    assert_eq!(actual.prefix, expected.prefix);
    assert_eq!(actual.extras, expected.extras);
    assert_eq!(m.opcode, sample.opcode);
}

fn compare_hit(m: &Message, sample: &Message, target: u32) {
    assert!(m.is(Opcode::HealthImpact), "{m:?}");
    let actual = ImpactBody::read_body(&m.body).unwrap();
    let expected = ImpactBody::read_body(&sample.body).unwrap();
    assert_eq!((actual.source, actual.target), (1500, target));
    assert_eq!(
        (actual.word, actual.byte, actual.flag),
        (expected.word, expected.byte, expected.flag)
    );
    assert!(actual.operand < 0.);
}

fn at(frames: &[Message], def: Def) -> usize {
    frames
        .iter()
        .position(|m| {
            grant(m).is_some_and(|g| g.prefix.definition == def.as_raw() && g.prefix.source == 1500)
        })
        .unwrap_or_else(|| panic!("missing {def:?}"))
}

fn strike_on(frames: &[Message], def: Def, target: u32) -> Option<usize> {
    frames.iter().position(|m| {
        grant(m).is_some_and(|g| {
            (g.prefix.source, g.prefix.target, g.prefix.definition) == (1500, target, def.as_raw())
        })
    })
}

fn compare_debit(m: &Message, sample: &Message, target: u32) {
    use halcyon_protocol::AttributeChange;
    let mut expected = AttributeChange::read(sample).unwrap();
    expected.actor = target;
    assert_eq!(AttributeChange::read(m), Some(expected), "{m:?}");
}

fn equip_current(r: &mut Room) {
    let home = r.world.entities.position(2);
    r.world.entities.set_position(0, home);
    r.world.entities.set_gold(0, 12_000);
    r.world
        .purchase(1, halcyon_sim::BasicItem::AlternatingCurrent)
        .unwrap();
    r.world.entities.set_energy(0, 1100.);
}

#[tokio::test]
async fn varya_keeps_the_fallen_structure_contact_without_a_second_health_delta() {
    let orig = fixture(include_str!(
        "../../../modes/aral/fixtures/varya_fallen.tsv"
    ));
    for fallen_on_arrival in [true, false] {
        aral(EntityTemplate::Varya, |r, rx| {
            equip_current(r);
            // Mirror the recorded attacks on the opposite side of the map.
            let structure = spawn(&orig[&if fallen_on_arrival { 619 } else { 613 }]).unwrap();
            let index = r
                .world
                .entities
                .iter()
                .position(|e| u32::from(wire_id(e.id)) == structure.actor)
                .unwrap();
            let victim = r.world.entities[index].id;
            let slot = r.world.aral_structure_slot(victim).unwrap();
            let [x, _, y] = structure.position;
            r.world.entities.set_position(index, Position { x, y });
            if fallen_on_arrival {
                for i in 0..r.world.entities.len() {
                    let e = &r.world.entities[i];
                    if e.team == 1 && e.kind == Kind::Tower {
                        r.world.entities.set_hp(i, 0.);
                    }
                }
            }
            r.world.entities.set_hp(index, 1.);
            r.world.entities.set_position(0, Position { x: x - 2., y });
            r.world.entities.set_position(1, Position { x: x - 6., y });
            let mut observer = watch(r, &[]);
            declare_victim(r, index, slot);
            r.scene_views[1].declarations(&[structure.encode()]);
            r.visible[1].insert(victim);
            r.world.command(1, Command::Attack(victim)).unwrap();
            if fallen_on_arrival {
                // ARAL 00 #98489 attack order followed by #98495, before
                // either observer receives Varya's first beam.
                advance(r, rx, 1);
                drain(&mut observer);
                r.world.entities.set_hp(index, 0.);
                let death = halcyon_protocol::DeathBody::read_body(&orig[&98495].body).unwrap();
                for view in &mut r.scene_views[..2] {
                    view.mirror.observe_flush(
                        &[Message::actor_death(structure.actor, death.source)],
                        r.world.tick,
                    );
                    assert!(view.mirror.can_emit_respawn(victim));
                }
            }
            let own = advance(r, rx, 14);
            let other = drain(&mut observer);
            for sent in [&own, &other] {
                let basic = at(sent, Def::VaryaBeamDamage);
                let primary = at(sent, Def::VaryaChainBeamPrimary);
                if fallen_on_arrival {
                    compare_marker(&sent[basic], &orig[&98498], structure.actor, 1500, None);
                    compare_marker(&sent[basic + 1], &orig[&98499], 1500, 1500, None);
                    compare_marker(&sent[basic + 2], &orig[&98500], structure.actor, 1500, None);
                    compare_marker(
                        &sent[basic + 3],
                        &orig[&98501],
                        structure.actor,
                        1500,
                        Some(1500),
                    );
                }
                let refresh = basic + 4 + at(&sent[basic + 4..], Def::VaryaBeamFx);
                assert!(refresh < primary);
                let packet = if fallen_on_arrival { 98577 } else { 96117 };
                compare_marker(
                    &sent[primary],
                    &orig[&packet],
                    structure.actor,
                    1500,
                    Some(1500),
                );
                compare_marker(
                    &sent[primary + 1],
                    &orig[&(packet + 1)],
                    structure.actor,
                    1500,
                    None,
                );
                let armed = grant(&sent[at(sent, Def::ItemAlternatingCurrent)])
                    .unwrap()
                    .prefix
                    .instance;
                assert_eq!(sent[primary + 2].opcode, orig[&(packet + 2)].opcode);
                assert_eq!(sent[primary + 2].buff_mutation().unwrap().instance, armed);
                compare_marker(
                    &sent[primary + 3],
                    &orig[&(packet + 3)],
                    structure.actor,
                    1500,
                    None,
                );
                let damage = sent
                    .iter()
                    .filter(|m| {
                        m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body).is_ok_and(|hit| {
                                (hit.source, hit.target) == (1500, structure.actor)
                            })
                    })
                    .count();
                assert_eq!(damage, usize::from(!fallen_on_arrival));
            }
        });
    }
}

#[tokio::test]
async fn varya_chain_bounces_from_a_fallen_primary_even_when_an_ally_gets_the_kill() {
    let orig = fixture(include_str!(
        "../../../modes/aral/fixtures/varya_fallen.tsv"
    ));
    for teammate_kill in [true, false] {
        aral(EntityTemplate::Varya, |r, rx| {
            let origin = r.world.entities.position(0);
            equip_current(r);
            r.world.entities.set_position(0, origin);
            if teammate_kill {
                // Arm the item on a prior basic without enough energy
                // for a discharge. The next basic spends it before #90781.
                r.world.entities.set_energy(0, 0.);
                r.world.entities.set_max_hp(1, 5000.);
                r.world.entities.set_hp(1, 5000.);
            } else {
                r.world.entities.set_hp(1, 1.);
            }
            let mut observer = watch(r, &[(3, 4.), (5, 5.)]);
            r.world.command(1, Command::Attack(2)).unwrap();
            advance(r, rx, 3);
            drain(&mut observer);
            if teammate_kill {
                r.world.entities.set_energy(0, 1100.);
                assert!((0..2 * TICK_HZ).any(|_| advance(r, rx, 1).iter().any(|m| {
                    grant(m).is_some_and(|g| {
                        g.prefix.definition == Def::ItemShowAltCurrentHitEffect.as_raw()
                    })
                })));
                drain(&mut observer);
                r.world.entities.set_hp(1, 0.);
                r.world.entities.set_respawn(1, r.world.tick + TICK_HZ);
                for view in &mut r.scene_views[..2] {
                    view.mirror
                        .observe_flush(&[orig[&90781].clone()], r.world.tick);
                }
            }
            let own = advance(r, rx, 10);
            let other = drain(&mut observer);
            for sent in [&own, &other] {
                let sent = &check_opening_travel(
                    &sent[at(sent, Def::VaryaChainBeamPrimary)..],
                    &[1503, 1505],
                );
                let primary = at(sent, Def::VaryaChainBeamPrimary);
                if teammate_kill {
                    compare_marker(&sent[primary], &orig[&90802], 1501, 1500, Some(1500));
                    compare_marker(&sent[primary + 1], &orig[&90804], 1500, 1500, None);
                    compare_marker(&sent[primary + 2], &orig[&90805], 1501, 1500, None);
                } else {
                    compare_marker(&sent[primary], &orig[&94716], 1501, 1500, Some(1500));
                    compare_marker(&sent[primary + 1], &orig[&94717], 1501, 1500, None);
                    assert_eq!(sent[primary + 2].opcode, orig[&94718].opcode);
                    compare_marker(&sent[primary + 3], &orig[&94719], 1501, 1500, None);
                }
                let hop = at(sent, Def::VaryaChainBeamSecondary);
                assert_eq!(hop, primary + if teammate_kill { 3 } else { 4 });
                for (i, packet, target, previous) in
                    [(hop, 94720, 1503, 1501), (hop + 3, 94724, 1505, 1503)]
                {
                    compare_marker(&sent[i], &orig[&packet], target, 1500, Some(previous));
                    compare_hit(&sent[i + 1], &orig[&(packet + 1)], target);
                    compare_marker(&sent[i + 2], &orig[&(packet + 3)], target, 1500, None);
                }
            }
        });
    }
}

fn prepared_spear(r: &mut Room, level: u8) {
    r.world.entities.set_ability_ranks(0, [3, 0, 0]);
    r.world.entities.set_energy(0, 475.);
    r.world
        .set_named_talent(
            1,
            Some((
                "Talent_Varya_TalentA",
                std::num::NonZeroU8::new(level).unwrap(),
            )),
            GameData::builtin(),
        )
        .unwrap();
    r.world
        .entities
        .set_position(1, Position { x: -4.8, y: 3. });
}

fn stun_fixture() -> BTreeMap<usize, Message> {
    fixture(include_str!("../../../modes/aral/fixtures/varya_stuns.tsv"))
}

fn stun_grants(records: &[Message]) -> Vec<halcyon_protocol::BuffPrefix> {
    records
        .iter()
        .filter_map(grant)
        .map(|b| b.prefix)
        .filter(|p| p.definition == Def::Stunned.as_raw())
        .collect()
}

#[tokio::test]
async fn varya_rejoin_restores_only_witnessed_sources_after_all_roster_declarations() {
    let f = stun_fixture();
    aral_with_lineup(
        EntityTemplate::Varya,
        Some(EntityTemplate::Idris),
        Some(EntityTemplate::Varya),
        |r, rx| {
            let home = r.world.entities.position(2);
            prepared_spear(r, 20);
            r.world
                .entities
                .set_position(2, r.world.entities.position(0));
            r.world.entities.set_level(2, 12);
            r.world.entities.set_ability_ranks(2, [3, 0, 0]);
            r.world.entities.set_energy(2, 475.);
            r.world
                .set_named_talent(
                    3,
                    Some(("Talent_Varya_TalentA", std::num::NonZeroU8::new(1).unwrap())),
                    GameData::builtin(),
                )
                .unwrap();
            let aim = r.world.entities.position(1);
            r.receive(0, 0, f[&5279].clone()).unwrap();
            r.world
                .command(
                    3,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(aim),
                    },
                )
                .unwrap();
            let active = |r: &Room| {
                r.world
                    .active_actor_buffs(2)
                    .into_iter()
                    .filter(|b| b.kind == halcyon_sim::SimBuffKind::Stun)
                    .collect::<Vec<_>>()
            };
            for _ in 0..TICK_HZ + 9 {
                advance(r, rx, 1);
                if active(r).len() == 2 {
                    break;
                }
            }
            let first = active(r);
            assert_eq!(first.len(), 2, "{first:?}");
            advance(r, rx, 1);
            let live = active(r);
            assert_eq!(live.len(), 2);
            assert_ne!(live[0].remaining_seconds, live[1].remaining_seconds);
            let (visible, _connection) = take_scene(r, 1);
            let restored = stun_grants(&visible);
            assert_eq!(restored.len(), 2);
            let last_decl = visible
                .iter()
                .rposition(|m| m.is(Opcode::HeroSpawn))
                .unwrap();
            for b in &live {
                assert!(r.scene_views[1].aral_stuns.contains(2, b.instance));
                let entry = restored.iter().find(|p| p.instance == b.instance).unwrap();
                assert_eq!(
                    (entry.target, entry.source),
                    (1501, u32::from(wire_id(b.source)))
                );
                assert_eq!(
                    (entry.duration() * TICK_HZ as f32).round(),
                    (b.remaining_seconds * TICK_HZ as f32).round()
                );
                let i = visible
                    .iter()
                    .position(|m| grant(m).is_some_and(|g| g.prefix == *entry))
                    .unwrap();
                assert!(
                    i > last_decl,
                    "stun {entry:?} at {i}, last declaration at {last_decl}"
                );
            }
            assert!(!visible.iter().any(|m| m.is(Opcode::CancelAbility)));
            r.world.entities.set_position(2, home);
            r.world.clear_attack_reveal(3);
            assert!(!r.world.visible_index(1, 2));
            let (masked, mut connection) = take_scene(r, 1);
            assert!(r.scene_views[1].knows(3));
            let permitted = stun_grants(&masked);
            assert_eq!(
                permitted,
                restored
                    .into_iter()
                    .filter(|p| p.source == 1500)
                    .collect::<Vec<_>>()
            );
            assert_eq!(stun_grants(&r.spawn_view(Some(1))), permitted);
            assert_eq!(stun_grants(&r.spawn_view(None)).len(), 2);
            for b in &live {
                assert_eq!(
                    r.scene_views[1].aral_stuns.contains(2, b.instance),
                    b.source == 1
                );
            }
            // Observers can see both teams. Rejecting one declaration still
            // removes its cross-actor grant from the actual observer snapshot.
            for omit in [None, Some(2), Some(3)] {
                use crate::replication::slots::tower_aggro::{ObserverScene, View};
                let mut observer = ObserverScene::new(r).unwrap();
                let mut view = View::default();
                let (mut batch, statuses) = r.spawn_declarations(None);
                if let Some(actor) = omit {
                    batch.retain(|message| {
                        !message.is(Opcode::HeroSpawn)
                            || HeroSpawnBody::read_unpadded_or_padded(&message.body)
                                .is_ok_and(|b| b.actor != u32::from(wire_id(actor)))
                    });
                }
                observer.prepare(
                    &r.world,
                    &r.picks,
                    r.data.as_deref(),
                    &mut view,
                    &mut batch,
                    false,
                );
                statuses.append_registered(&r.world, &r.ability_wire, &mut view, &mut batch);
                let seen = stun_grants(&batch);
                for b in &live {
                    let eligible = omit != Some(b.source) && omit != Some(b.target);
                    assert_eq!(seen.iter().any(|p| p.instance == b.instance), eligible);
                    assert_eq!(view.aral_stuns.contains(b.target, b.instance), eligible);
                }
            }
            let deltas = advance(r, &mut connection, TICK_HZ);
            assert!(active(r).is_empty());
            for b in &live {
                assert!(!r.scene_views[1].aral_stuns.contains(2, b.instance));
                assert!(!deltas.iter().any(|m| {
                    m.buff_mutation().is_some_and(|change| {
                        change.target == 1501 && change.instance == b.instance
                    })
                }));
            }
            assert!(stun_grants(&deltas).is_empty());
            assert!(stun_grants(&take_scene(r, 1).0).is_empty());
        },
    );
}

#[tokio::test]
async fn varya_spear_opens_shroud_before_sight_and_reveals_without_a_health_packet() {
    let f = stun_fixture();
    aral(EntityTemplate::Varya, |r, rx| {
        equip_at_base(r, 1, halcyon_sim::BasicItem::SeraphicShell);
        prepared_spear(r, 20);
        let mut defender = watch(r, &[]);
        r.receive(0, 0, f[&5279].clone()).unwrap();
        let caster = advance(r, rx, TICK_HZ + 10);
        let victim = drain(&mut defender);
        for sent in [&caster, &victim] {
            let flash = at(sent, Def::VaryaSpearImpact);
            let shot = sent.iter().find_map(shots).unwrap();
            let stop = sent
                .iter()
                .position(|m| end(m, shot.projectile).is_some())
                .unwrap();
            let contact = &sent[flash..=stop];
            let shell = contact
                .iter()
                .position(|m| {
                    grant(m).is_some_and(|b| {
                        b.prefix.definition == Def::ItemSeraphicShellIsActive.as_raw()
                    })
                })
                .unwrap_or_else(|| panic!("missing shroud: {contact:?}"));
            assert_eq!(
                shell, 3,
                "expected impact, travel, cooldown, shield: {contact:?}"
            );
            compare_marker(&contact[0], &f[&35921], 1501, 1500, None);
            let mut travel = contact[1].clone();
            travel.pad_transport_body();
            assert_eq!(travel, f[&35922]);
            assert_eq!(contact[shell - 1], f[&35923]);
            for (offset, packet, target, source) in [
                (0, 35924, 1501, 1501),
                (1, 35925, 1500, 1501),
                (2, 35926, 1501, 1500),
                (4, 35928, 1501, 1500),
            ] {
                compare_marker(&contact[shell + offset], &f[&packet], target, source, None);
            }
            let mut blocked = contact[shell + 3].clone();
            blocked.pad_transport_body();
            assert_eq!(blocked, f[&35927]);
            assert_eq!(shell + 5, contact.len() - 1);
            assert!(!contact.iter().any(|m| m.is(Opcode::HealthImpact)
                || grant(m).is_some_and(|b| b.prefix.definition == Def::Stunned.as_raw())));
        }
    });
}

#[tokio::test]
async fn varya_spear_lethal_hops_finish_with_vamp_and_sight_for_both_teams() {
    let f = stun_fixture();
    aral(EntityTemplate::Varya, |r, rx| {
        equip_at_base(r, 0, halcyon_sim::BasicItem::EveOfHarvest);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        prepared_spear(r, 20);
        r.world.entities.set_hp(0, 100.);
        r.world.entities.set_ability_ranks(0, [5, 0, 0]);
        r.world.entities[0].item_stats.crystal = 265.;
        let mut defender = watch(r, &[]);
        r.receive(0, 0, f[&5279].clone()).unwrap();
        let start = advance(r, rx, TICK_HZ);
        let projectile = start.iter().find_map(shots).unwrap().projectile;
        drain(&mut defender);
        let mut lane = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Minion && e.team == 1)
            .map(|(i, _)| i);
        let pair = [lane.next().unwrap(), lane.next().unwrap()];
        let ids = pair.map(|i| u32::from(wire_id(r.world.entities[i].id)));
        for (n, i) in pair.into_iter().enumerate() {
            r.world.entities.set_position(
                i,
                Position {
                    x: -5.5 - n as f32,
                    y: 3.,
                },
            );
            r.world.entities.set_order(i, Command::Stop);
            r.world.entities.set_hp(i, 37.5);
            let slot = 52 + n as u8;
            declare_victim(r, i, slot);
            let e = &r.world.entities[i];
            r.scene_views[1].declarations(&[EntitySpawnBody::new(
                e.type_id.into(),
                0,
                ids[n],
                slot,
                2,
            )
            .encode()]);
            r.visible[1].insert(e.id);
        }
        let caster = advance(r, rx, 10);
        let victim = drain(&mut defender);
        for sent in [&caster, &victim] {
            let first = at(sent, Def::VaryaSpearBeam);
            let primary_end = sent
                .iter()
                .position(|m| {
                    grant(m).is_some_and(|b| {
                        b.prefix.definition == Def::RevealToBestowersTeamTrueSight.as_raw()
                            && b.prefix.target == 1501
                            && b.prefix.source == 1500
                    })
                })
                .expect("missing primary close");
            let stop = sent
                .iter()
                .enumerate()
                .skip(first)
                .find_map(|(i, m)| end(m, projectile).is_some().then_some(i))
                .expect("missing spear end");
            compare_marker(&sent[primary_end], &f[&66670], 1501, 1500, None);
            assert_eq!(
                stop,
                primary_end + 1,
                "spear stop must immediately follow its primary close"
            );
            assert_eq!(sent[stop].opcode, f[&66671].opcode);
            for (i, packet, previous) in [(0, 66637, 1501), (1, 66641, ids[0])] {
                let hop = first + 4 * i;
                compare_marker(&sent[hop], &f[&packet], ids[i], 1500, Some(previous));
                compare_hit(&sent[hop + 1], &f[&(packet + 1)], ids[i]);
                let amount = |m: &Message| ImpactBody::read_body(&m.body).unwrap().operand;
                assert!(
                    (amount(&sent[hop + 1]) - amount(&f[&(packet + 1)])).abs() < 0.001,
                    "hop damage {}",
                    amount(&sent[hop + 1])
                );
                let heal = ImpactBody::read_body(&sent[hop + 2].body).unwrap();
                let mut expected = ImpactBody::read_body(&f[&(packet + 2)].body).unwrap();
                expected.target = 1500;
                assert_eq!(heal, expected);
                compare_marker(&sent[hop + 3], &f[&(packet + 3)], ids[i], 1500, None);
                let deaths = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(j, m)| {
                        matches!(m.fields(),
                    Ok(Fields::ActorDeath{victim,source:1500,..}) if victim==ids[i])
                        .then_some(j)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(deaths.len(), 1);
                assert!(
                    hop + 3 < primary_end && stop < deaths[0],
                    "hop {hop}, close {primary_end}, stop {stop}, death {deaths:?}"
                );
            }
        }
    });
}

#[tokio::test]
async fn spear_talent_interrupts_after_the_last_hop_and_before_original_damage() {
    let orig = stun_fixture();
    for (level, sample) in [(1, 44066), (20, 49248)] {
        aral_with_opponent(
            EntityTemplate::Varya,
            Some(EntityTemplate::Idris),
            |r, rx| {
                prepared_spear(r, level);
                let mut defender = watch(r, &[(3, -6.)]);
                r.receive(0, 0, orig[&5279].clone()).unwrap();
                let owner = advance(r, rx, TICK_HZ + 10);
                let other = drain(&mut defender);
                let mut instance = None;
                for sent in [&owner, &other] {
                    let sent = &check_opening_travel(
                        &sent[at(sent, Def::VaryaSpearImpact)..],
                        &[1503, 1501],
                    );
                    let hop = at(sent, Def::VaryaSpearBeam);
                    compare_marker(&sent[hop + 4], &orig[&49245], 1503, 1500, None);
                    compare_marker(&sent[hop + 5], &orig[&49246], 1500, 1501, None);
                    compare_marker(&sent[hop + 6], &orig[&49247], 1501, 1500, None);
                    let stun = at(sent, Def::Stunned);
                    assert_eq!(stun, hop + 7);
                    compare_marker(&sent[stun], &orig[&sample], 1501, 1500, None);
                    let id = grant(&sent[stun]).unwrap().prefix.instance;
                    assert_eq!(id, *instance.get_or_insert(id));
                    assert!(sent[stun + 1].is(Opcode::MoveToCorrection));
                    assert_eq!(
                        PositionBody::read_body(&sent[stun + 1].body).unwrap().actor,
                        1501
                    );
                    let cancels = sent[stun + 2..]
                        .iter()
                        .take_while(|m| m.is(Opcode::CancelAbility))
                        .count();
                    // ARAL 00 #49250..66. The inventory follows the selectors.
                    for i in 0..17 {
                        let read = |m: &Message| {
                            halcyon_protocol::CancelAbilityBody::read_exact_or_padded(&m.body)
                                .unwrap()
                        };
                        let mut recorded = read(&orig[&(49250 + i)]);
                        recorded.actor = 1501;
                        assert_eq!(read(&sent[stun + 2 + i]), recorded);
                    }
                    let damage = stun + 2 + cancels;
                    compare_hit(&sent[damage], &orig[&49270], 1501);
                    compare_marker(&sent[damage + 1], &orig[&49272], 1501, 1500, None);
                    assert_eq!(
                        sent.iter()
                            .filter_map(grant)
                            .filter(|b| b.prefix.definition == Def::Stunned.as_raw())
                            .count(),
                        1
                    );
                }
            },
        );
    }
}

#[tokio::test]
async fn spear_talent_marks_structures_without_controller_actions_or_stopping_attacks() {
    let orig = stun_fixture();
    for (kind, first) in [(Kind::Tower, 15553), (Kind::Crystal, 52286)] {
        aral(EntityTemplate::Varya, |r, rx| {
            prepared_spear(r, 1);
            let idx = r
                .world
                .entities
                .iter()
                .position(|unit| {
                    unit.team == 1
                        && unit.kind == kind
                        && (kind == Kind::Crystal || u32::from(wire_id(unit.id)) == 2015)
                })
                .unwrap();
            let victim = r.world.entities[idx].id;
            let actor = u32::from(wire_id(victim));
            let anchor = r.world.entities.position(idx);
            if kind == Kind::Crystal {
                for i in 0..r.world.entities.len() {
                    let e = &r.world.entities[i];
                    if e.team == 1 && e.kind == Kind::Tower {
                        r.world.entities.set_hp(i, 0.);
                    }
                }
            }
            r.world.entities.set_position(
                0,
                Position {
                    x: anchor.x - 6.,
                    y: anchor.y,
                },
            );
            r.world.entities.set_max_hp(0, 20_000.);
            r.world.entities.set_hp(0, 20_000.);
            let mut defender = watch(r, &[]);
            let slot = r.world.aral_structure_slot(victim).unwrap();
            declare_victim(r, idx, slot);
            let declaration =
                EntitySpawnBody::new(r.world.entities[idx].type_id.into(), 0, actor, slot, 2)
                    .encode();
            r.scene_views[1].declarations(&[declaration]);
            r.visible[1].insert(victim);
            let cast = RequestPointAbilityBody {
                selector: 0,
                coordinates: [anchor.x, 0., anchor.y],
            }
            .encode_padded();
            r.receive(0, 0, cast).unwrap();
            let mut all = Vec::new();
            let mut other = Vec::new();
            for _ in 0..TICK_HZ * 2 {
                all.extend(advance(r, rx, 1));
                other.extend(drain(&mut defender));
                assert!(
                    !r.world
                        .active_actor_buffs(victim)
                        .iter()
                        .any(|b| b.kind == halcyon_sim::SimBuffKind::Stun)
                );
            }
            for sent in [&all, &other] {
                let impact = at(sent, Def::VaryaSpearImpact);
                for j in 0..3 {
                    compare_marker(&sent[impact + j], &orig[&(first + j)], actor, 1500, None);
                }
                compare_hit(&sent[impact + 3], &orig[&(first + 3)], actor);
                let end = if kind == Kind::Tower {
                    compare_marker(&sent[impact + 4], &orig[&(first + 4)], 1500, actor, None);
                    5
                } else {
                    4
                };
                compare_marker(
                    &sent[impact + end],
                    &orig[&(first + end)],
                    actor,
                    1500,
                    None,
                );
                assert_eq!(
                    sent.iter()
                        .filter_map(grant)
                        .filter(|b| b.prefix.target == actor
                            && b.prefix.definition == Def::Stunned.as_raw())
                        .count(),
                    1
                );
                assert!(
                    !sent
                        .iter()
                        .filter(|m| m.is(Opcode::CancelAbility))
                        .any(|m| {
                            halcyon_protocol::CancelAbilityBody::read_exact_or_padded(&m.body)
                                .unwrap()
                                .actor
                                == actor
                        })
                );
            }
        });
    }
}

#[tokio::test]
async fn varya_spear_may_reveal_and_kill_a_declared_hop_between_visibility_samples() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_spear.tsv"));
    // Measure the primary impact without a secondary target. Introduce
    // the second hero on that tick, after the last real visibility pass.
    let mut flight = None;
    for scenario in [None, Some(false), Some(true)] {
        aral(EntityTemplate::Varya, |r, rx| {
            r.world.entities.set_ability_ranks(0, [3, 0, 0]);
            r.world.entities.set_energy(0, 475.);
            r.world
                .entities
                .set_position(1, Position { x: -4.8, y: 3. });
            let mut defender = watch(r, &[(3, 29.)]);
            r.receive(0, 0, orig[&5279].clone()).unwrap();
            assert!((0..2 * TICK_HZ).any(|_| advance(r, rx, 1).iter().any(|m| shots(m).is_some())));
            let Some(declared) = scenario else {
                flight = Some(
                    (1..=TICK_HZ)
                        .find(|_| {
                            advance(r, rx, 1)
                                .iter()
                                .filter_map(grant)
                                .any(|b| b.prefix.definition == Def::VaryaSpearImpact.as_raw())
                        })
                        .expect("primary impact"),
                );
                return;
            };
            advance(r, rx, flight.unwrap() - 1);
            assert!(!r.visible[0].contains(&4));
            drain(&mut defender);
            if !declared {
                r.scene_views[0].release_effect(4);
            }
            assert_eq!(r.scene_views[0].knows(4), declared);
            // The victim enters chain range in the impact tick, so the
            // previous and current visibility snapshots both omit them.
            r.world.entities.set_position(3, Position { x: -6., y: 4. });
            r.world.entities.set_hp(3, 1.);
            let cast = advance(r, rx, 1);
            let defense = drain(&mut defender);
            assert_eq!(r.world.entities.hp(3), 0.);
            assert!(!r.visible[0].contains(&4));
            for (sent, eligible) in [(&cast, declared), (&defense, true)] {
                let hits = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(n, m)| {
                        (m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body)
                                .is_ok_and(|b| (b.source, b.target) == (1500, 1503)))
                        .then_some(n)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(hits.len(), usize::from(eligible), "{declared} {sent:?}");
                let marks = sent
                    .iter()
                    .filter_map(grant)
                    .filter(|b| {
                        let p = b.prefix;
                        [(1500, 1503), (1503, 1500)].contains(&(p.source, p.target))
                    })
                    .map(|b| b.prefix.definition)
                    .collect::<Vec<_>>();
                if let Some(&i) = hits.first() {
                    compare_marker(&sent[i - 2], &orig[&49242], 1500, 1503, None);
                    compare_marker(&sent[i - 1], &orig[&49243], 1503, 1500, None);
                    compare_hit(&sent[i], &orig[&49244], 1503);
                    compare_marker(&sent[i + 1], &orig[&49245], 1503, 1500, None);
                    let beam = at(sent, Def::VaryaSpearBeam);
                    assert!(beam < i - 2);
                    compare_marker(&sent[beam], &orig[&49241], 1503, 1500, Some(1501));
                    assert!(
                        sent[i + 2..].iter().any(|m| m.is(Opcode::ActorDeath)
                            && m.body.starts_with(&1503u32.to_be_bytes()))
                    );
                } else {
                    assert!(marks.is_empty(), "{marks:?}");
                }
            }
        });
    }
}

#[tokio::test]
async fn varya_spear_debits_at_windup_then_bounces_before_the_original_impact() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_spear.tsv"));
    aral(EntityTemplate::Varya, |r, rx| {
        r.world.entities.set_ability_ranks(0, [3, 0, 0]);
        r.world.entities.set_energy(0, 475.);
        r.world
            .entities
            .set_position(1, Position { x: -4.8, y: 3. });
        let mut observer = watch(r, &[(3, -6.)]);
        let request = orig[&5279].clone();
        assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request]);
        let start = advance(r, rx, 1);
        let other_start = drain(&mut observer);
        let expected = shots(&orig[&5388]).unwrap();
        let mut cost = ResourceChange::read(&orig[&5282]).unwrap();
        cost.actor = 1500;
        for sent in [&start, &other_start] {
            let i = sent
                .iter()
                .position(|m| ResourceChange::read(m) == Some(cost))
                .expect("475 before the windup");
            for (step, idx) in [(1, 5284), (4, 5287)] {
                let play = PlayPointAbilityBody::read_body(&orig[&idx].body).unwrap();
                assert_eq!(
                    sent[i + step],
                    Message::ability_point_used(1500, play.coordinates, play.selector)
                );
                assert_eq!(sent[i + step + 1], Message::position(1500, 0., 4.));
                compare_marker(&sent[i + step + 2], &orig[&(idx + 2)], 1500, 1500, None);
            }
            compare_marker(&sent[i + 7], &orig[&5290], 1500, 1500, None);
        }
        let windup = advance(r, rx, TICK_HZ - 2);
        assert!(!windup.iter().any(|m| shots(m).is_some()));
        let launch = advance(r, rx, 2);
        let other_launch = drain(&mut observer);
        let impact = advance(r, rx, 10);
        let other_impact = drain(&mut observer);
        for (sent, after) in [(&launch, &impact), (&other_launch, &other_impact)] {
            let shot = sent.iter().find_map(shots).expect("launch after windup");
            assert_eq!(shot.values, expected.values);
            assert_eq!(shot.profile_word, expected.profile_word);
            assert_eq!(shot.operand, expected.operand);
            assert!(
                !sent
                    .iter()
                    .chain(after)
                    .any(|m| ResourceChange::read(m) == Some(cost))
            );
            let speed = at(after, Def::SpeedDecayingUsingBuffVar);
            compare_marker(&after[speed], &orig[&5398], 1500, 1500, None);
            let after =
                &check_opening_travel(&after[at(after, Def::VaryaSpearImpact)..], &[1503, 1501]);
            let original = at(after, Def::VaryaSpearImpact);
            let hop = at(after, Def::VaryaSpearBeam);
            assert!(original < hop);
            compare_marker(&after[original], &orig[&49240], 1501, 1500, None);
            compare_marker(&after[hop], &orig[&49241], 1503, 1500, Some(1501));
            compare_marker(&after[hop + 1], &orig[&49242], 1500, 1503, None);
            compare_marker(&after[hop + 2], &orig[&49243], 1503, 1500, None);
            compare_hit(&after[hop + 3], &orig[&49244], 1503);
            compare_marker(&after[hop + 4], &orig[&49245], 1503, 1500, None);
            compare_marker(&after[hop + 5], &orig[&49246], 1500, 1501, None);
            compare_marker(&after[hop + 6], &orig[&49247], 1501, 1500, None);
            compare_hit(&after[hop + 7], &orig[&49270], 1501);
            compare_marker(&after[hop + 8], &orig[&49272], 1501, 1500, None);
            assert_eq!(
                after[hop + 9..]
                    .iter()
                    .filter_map(|m| end(m, shot.projectile))
                    .count(),
                1
            );
        }
    });
}

#[tokio::test]
async fn varya_storm_grants_passive_once_per_rank_for_caster_and_witnesses() {
    let orig = fixture(include_str!(
        "../../../modes/aral/fixtures/varya_passive.tsv"
    ));
    aral(EntityTemplate::Varya, |r, _| {
        let mut observer = watch(r, &[]);
        let mut instances = Vec::new();
        for (request, first) in [(21928, 21930), (63703, 63705), (92744, 92746)] {
            r.world.tick += 1;
            let reply = r.receive(0, 0, orig[&request].clone()).unwrap();
            let other = drain(&mut observer);
            assert_eq!(other[0], orig[&18112]);
            assert_eq!(reply, other);
            assert!(r.receive(0, 0, orig[&request].clone()).unwrap().is_empty());
            assert!(drain(&mut observer).is_empty());
            for (sent, row) in [(&reply[1..], first), (&other[1..], 18121)] {
                assert_eq!(sent.len(), 3);
                assert_eq!(sent[0], Message::ability_learned(1500, 8));
                compare_marker(&sent[1], &orig[&(row + 1)], 1500, 1500, None);
                let mut change =
                    halcyon_protocol::AttributeChange::read(&orig[&(row + 2)]).unwrap();
                change.actor = 1500;
                assert_eq!(
                    halcyon_protocol::AttributeChange::read(&sent[2]),
                    Some(change)
                );
            }
            instances.push(grant(&other[2]).unwrap().prefix.instance);
        }
        let snapshot = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        let restored: Vec<_> = snapshot
            .iter()
            .filter_map(grant)
            .filter(|g| g.prefix.definition == Def::VaryaPassiveAttackSpeed.as_raw())
            .map(|g| g.prefix.instance)
            .collect();
        assert_eq!(instances, restored);
    });
}

#[tokio::test]
async fn varya_storm_contacts_precede_each_strike_with_reciprocal_sight() {
    let orig = fixture(include_str!(
        "../../../modes/aral/fixtures/varya_passive.tsv"
    ));
    aral(EntityTemplate::Varya, |r, rx| {
        r.world.entities.set_ability_ranks(0, [0, 0, 1]);
        r.world.entities.set_energy(0, 300.);
        let mut observer = watch(r, &[]);
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let owner = advance(r, rx, 7 * TICK_HZ);
        let other = drain(&mut observer);
        for sent in [&owner, &other] {
            for def in [
                Def::VaryaStrikeHitA,
                Def::VaryaStrikeHitB,
                Def::VaryaStrikeHitC,
            ] {
                let i =
                    strike_on(sent, def, 1501).unwrap_or_else(|| panic!("missing {def:?} on 1501"));
                let sight = if def == Def::VaryaStrikeHitA {
                    compare_marker(&sent[i], &orig[&35208], 1501, 1500, None);
                    compare_debit(&sent[i + 1], &orig[&35209], 1501);
                    i + 2
                } else {
                    i + 1
                };
                compare_marker(&sent[sight], &orig[&35210], 1500, 1501, None);
                compare_marker(&sent[sight + 1], &orig[&35211], 1501, 1500, None);
                compare_hit(&sent[sight + 2], &orig[&35212], 1501);
            }
        }
    });
}

#[tokio::test]
async fn varya_storm_spends_travel_on_a_shrouded_target_without_sight_or_damage() {
    let f = fixture(include_str!(
        "../../../modes/aral/fixtures/varya_passive.tsv"
    ));
    aral(EntityTemplate::Varya, |r, rx| {
        equip_at_base(r, 1, halcyon_sim::BasicItem::SeraphicShell);
        r.world.entities.set_ability_ranks(0, [0, 0, 1]);
        r.world.entities.set_energy(0, 300.);
        let mut defender = watch(r, &[]);
        let hp = r.world.entities.hp(1);
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let first = (0..7 * TICK_HZ)
            .map(|_| advance(r, rx, 1))
            .find(|batch| strike_on(batch, Def::VaryaStrikeHitA, 1501).is_some())
            .unwrap();
        assert_eq!(r.world.entities.hp(1), hp);
        for sent in [first, drain(&mut defender)] {
            let i = strike_on(&sent, Def::VaryaStrikeHitA, 1501).unwrap();
            compare_marker(&sent[i], &f[&65446], 1501, 1500, None);
            let mut debit = sent[i + 1].clone();
            debit.pad_transport_body();
            assert_eq!(debit, f[&65447]);
            assert_eq!(sent[i + 2], f[&65448]);
            compare_marker(&sent[i + 3], &f[&65449], 1501, 1501, None);
            // #65451..53. Storm also strikes other heroes in this update.
            assert!(!sent[i..].iter().any(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body)
                        .is_ok_and(|h| (h.source, h.target) == (1500, 1501))
                    || grant(m).is_some_and(|g| {
                        g.prefix.definition == Def::RevealToBestowersTeam.as_raw()
                            && matches!(
                                (g.prefix.source, g.prefix.target),
                                (1500, 1501) | (1501, 1500)
                            )
                    })
            }));
        }
    });
}

#[tokio::test]
async fn varya_arc_keeps_sight_ahead_of_the_respawn_speed_cancellation_on_each_connection() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_arc.tsv"));
    let contacts = fixture(include_str!(
        "../../../modes/aral/fixtures/respawn_speed_contacts.tsv"
    ));
    aral(EntityTemplate::Varya, |r, _| {
        r.world.entities.set_ability_ranks(0, [3, 2, 0]);
        r.world.entities.set_energy(0, 650.);
        r.world.entities.set_respawn(1, r.world.tick - 2 * TICK_HZ);
        let (own, mut caster) = take_scene(r, 0);
        let (other, mut defender) = take_scene(r, 1);
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        advance(r, &mut caster, 24);
        drain(&mut defender);
        r.world
            .command(1, Command::MoveTo(Position { x: 4.5, y: 4. }))
            .unwrap();
        let sent = advance(r, &mut caster, 7);
        let received = drain(&mut defender);
        for (snapshot, frames) in [(own, sent), (other, received)] {
            let speed = snapshot
                .iter()
                .filter_map(grant)
                .find(|g| {
                    g.prefix.target == 1501
                        && g.prefix.definition == Def::SpawnStageMidMatchSpeedBoost.as_raw()
                })
                .unwrap();
            assert!(speed.extras.is_some());
            let i = at(&frames, Def::VaryaBDamageBeam);
            compare_marker(&frames[i], &orig[&52819], 1501, 1500, Some(1500));
            compare_debit(&frames[i + 1], &orig[&52820], 1501);
            compare_marker(&frames[i + 2], &orig[&52821], 1500, 1501, None);
            compare_marker(&frames[i + 3], &orig[&52822], 1501, 1500, None);
            let mut cancel = contacts[&61530].buff_mutation().unwrap();
            cancel.target = 1501;
            cancel.instance = speed.prefix.instance;
            let mut wire = frames[i + 4].clone();
            wire.pad_transport_body();
            assert_eq!(wire, cancel.to_message().unwrap());
            compare_hit(&frames[i + 5], &orig[&52823], 1501);
        }
        assert_eq!(r.world.aral_respawn_speed_remaining_ticks(2), 0);
    });
}

#[tokio::test]
async fn varya_charged_arc_grants_energy_and_two_shields_on_contact_for_both_teams() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_arc.tsv"));
    aral(EntityTemplate::Varya, |r, rx| {
        r.world.entities.set_level(0, 6);
        r.world.entities.set_ability_ranks(0, [3, 2, 0]);
        r.world.entities[0].item_stats.crystal = 60.;
        r.world.entities.set_max_hp(0, 1317.);
        r.world.entities.set_max_energy(0, 1300.);
        r.world.entities.set_energy(0, 650.);
        let mut observer = watch(r, &[]);
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let begin = advance(r, rx, 24);
        let other_start = drain(&mut observer);
        for sent in [&begin, &other_start] {
            let at = at(sent, Def::VaryaBControl);
            compare_marker(&sent[at + 1], &orig[&26526], 1500, 1500, None);
            compare_marker(&sent[at + 3], &orig[&26528], 1500, 1500, None);
            let double = sent
                .iter()
                .find(|m| {
                    grant(m).is_some_and(|g| g.prefix.definition == Def::VaryaBDoubleDash.as_raw())
                })
                .unwrap();
            compare_marker(double, &orig[&26729], 1500, 1500, None);
        }
        r.world
            .command(1, Command::MoveTo(Position { x: 4.5, y: 4. }))
            .unwrap();
        let moving = advance(r, rx, 3);
        let other = drain(&mut observer);
        for sent in [&moving, &other] {
            assert!(!sent.iter().any(|m| {
                grant(m).is_some_and(|g| g.prefix.definition == Def::VaryaBDamageBeam.as_raw())
            }));
            let quick = at(sent, Def::VaryaQuickSpearAvailable);
            compare_marker(&sent[quick], &orig[&26962], 1500, 1500, None);
            compare_marker(&sent[quick + 1], &orig[&26963], 1500, 1500, None);
            for offset in [1, 2] {
                assert!(sent[quick - offset].is(Opcode::CancelBuff));
            }
        }
        let arrival = advance(r, rx, 4);
        let other = drain(&mut observer);
        for sent in [&arrival, &other] {
            let i = at(sent, Def::VaryaBDamageBeam);
            compare_marker(&sent[i], &orig[&52819], 1501, 1500, Some(1500));
            compare_debit(&sent[i + 1], &orig[&52820], 1501);
            compare_marker(&sent[i + 2], &orig[&52821], 1500, 1501, None);
            compare_marker(&sent[i + 3], &orig[&52822], 1501, 1500, None);
            compare_hit(&sent[i + 4], &orig[&52823], 1501);
            for (offset, row) in [(5, 27026), (7, 27028), (8, 27029), (10, 27031)] {
                let mut expected = ResourceChange::read(&orig[&row]).unwrap();
                expected.actor = 1500;
                let actual = ResourceChange::read(&sent[i + offset])
                    .unwrap_or_else(|| panic!("missing {row}: {:?}", &sent[i..]));
                assert!(
                    (actual.value - expected.value).abs() < 0.001,
                    "{actual:?} vs {expected:?}"
                );
                assert_eq!(
                    ResourceChange {
                        value: expected.value,
                        ..actual
                    },
                    expected
                );
            }
            for offset in [6, 9] {
                compare_marker(&sent[i + offset], &orig[&27027], 1500, 1500, None);
            }
            let gained: f32 = sent
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|v| {
                    v.actor == 1500 && v.resource() == halcyon_protocol::ActorResource::Barrier
                })
                .map(|v| v.value)
                .sum();
            assert!((gained - 118.53).abs() < 0.001, "shield delta {gained}");
            let next = at(sent, Def::VaryaBMoveDefaultAvailable);
            assert!(next > i + 10);
            compare_marker(&sent[next], &orig[&27047], 1500, 1500, None);
        }
        r.world
            .command(1, Command::MoveTo(Position { x: 1., y: 4. }))
            .unwrap();
        let second = advance(r, rx, 7);
        let other = drain(&mut observer);
        for sent in [&second, &other] {
            let quick = at(sent, Def::VaryaQuickSpearAvailable);
            let hit = at(sent, Def::VaryaBDamageBeam);
            let reset = sent
                .iter()
                .position(|m| m.is(Opcode::ModifyCooldown))
                .unwrap();
            let finish = at(sent, Def::SpeedDecayingUsingBuffVar);
            assert!(quick < reset && reset < hit && hit < finish, "{sent:?}");
            let gained: f32 = sent
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|v| {
                    v.actor == 1500 && v.resource() == halcyon_protocol::ActorResource::Barrier
                })
                .map(|v| v.value)
                .sum();
            assert!((gained - 79.02).abs() < 0.001, "redash gain {gained}");
            compare_marker(&sent[finish], &orig[&27291], 1500, 1500, None);
            assert!(
                sent[finish + 1].is(Opcode::CancelBuff),
                "{:?}",
                &sent[finish..]
            );
            assert!(sent[finish + 2].is(Opcode::ModifyCooldown));
        }
    });
}

#[tokio::test]
async fn varya_early_move_ends_charge_and_reconciles_unspent_barrier_after_two_seconds() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_arc.tsv"));
    aral(EntityTemplate::Varya, |r, rx| {
        r.world.entities.set_ability_ranks(0, [3, 2, 0]);
        r.world.entities.set_max_hp(0, 1452.);
        r.world.entities.set_max_energy(0, 1350.);
        r.world.entities.set_energy(0, 600.);
        let mut observer = watch(r, &[]);
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let opening = advance(r, rx, 4);
        let remote_opening = drain(&mut observer);
        r.world
            .command(1, Command::MoveTo(Position { x: 4.5, y: 4. }))
            .unwrap();
        let first = advance(r, rx, 7);
        let other = drain(&mut observer);
        for (begin, sent) in [(&opening, &first), (&remote_opening, &other)] {
            // 2becf48d #16548..53. Movement precedes both cancellations
            // and each cancellation must refer to the original handle.
            let dash = sent
                .iter()
                .position(|m| {
                    m.forced_move().is_some_and(|d| {
                        d.actor == 1500 && d.mode == halcyon_protocol::ForcedMoveMode::Dash
                    })
                })
                .unwrap();
            let quick = at(sent, Def::VaryaQuickSpearAvailable);
            let mut previous = dash;
            for def in [Def::VaryaBChargingFx, Def::VaryaBMoveAvailable] {
                let id = grant(&begin[at(begin, def)]).unwrap().prefix.instance;
                let end = sent
                    .iter()
                    .position(|m| {
                        m.is(Opcode::CancelBuff)
                            && m.buff_mutation()
                                .is_some_and(|mutation| mutation.instance == id)
                    })
                    .unwrap();
                assert!(previous < end && end < quick);
                previous = end;
            }
            compare_marker(&sent[quick], &orig[&6999], 1500, 1500, None);
            compare_marker(&sent[quick + 1], &orig[&7000], 1500, 1500, None);
            let mut cooldown = ModifyCooldownBody::read_body(&orig[&7037].body).unwrap();
            cooldown.owner = 1500;
            let reset = sent.iter().find(|m| m.is(Opcode::ModifyCooldown)).unwrap();
            assert_eq!(
                ModifyCooldownBody::read_body(&reset.body).unwrap(),
                cooldown
            );
            let end = at(sent, Def::SpeedDecayingUsingBuffVar);
            compare_marker(&sent[end], &orig[&7054], 1500, 1500, None);
            for offset in 1..=5 {
                assert_eq!(sent[end + offset].opcode, orig[&(7054 + offset)].opcode);
            }
        }
        assert_eq!(r.world.actor_ability_recast_stage(1, AbilitySlot::B), None);
        let late = advance(r, rx, 2 * TICK_HZ);
        let other = drain(&mut observer);
        for sent in [&late, &other] {
            let changes: Vec<_> = sent
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|change| {
                    change.actor == 1500
                        && change.resource() == halcyon_protocol::ActorResource::Barrier
                })
                .collect();
            assert_eq!(changes.len(), 2, "{changes:?}");
            for (change, row) in changes.iter().zip([36820, 36821]) {
                let expected = ResourceChange::read(&orig[&row]).unwrap();
                assert!((change.value - expected.value).abs() < 0.001, "{change:?}");
                assert_eq!(
                    (change.set_mode, change.flags),
                    (expected.set_mode, expected.flags)
                );
            }
        }
    });
}

#[tokio::test]
async fn varya_basic_beam_refreshes_before_chain_and_only_pays_for_secondary_hops() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/varya_chain.tsv"));
    for hops in [false, true] {
        aral(EntityTemplate::Varya, |r, rx| {
            r.world.entities.set_level(0, 4);
            r.world.entities[0].item_stats.crystal = 60.;
            r.world.entities.set_energy(0, 1100.);
            let extra: &[(usize, f32)] = if hops { &[(3, 4.), (5, 5.)] } else { &[] };
            let mut observer = watch(r, extra);
            r.world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
            let own = advance(r, rx, 22);
            let other = drain(&mut observer);
            for sent in [&own, &other] {
                let basic = at(sent, Def::VaryaBeamDamage);
                compare_marker(&sent[basic], &orig[&9805], 1501, 1500, None);
                compare_debit(&sent[basic + 1], &orig[&9806], 1501);
                compare_hit(&sent[basic + 2], &orig[&9807], 1501);
                compare_marker(&sent[basic + 3], &orig[&9811], 1501, 1500, None);
                compare_marker(&sent[basic + 4], &orig[&9812], 1501, 1500, Some(1500));
                let second = basic + 5 + at(&sent[basic + 5..], Def::VaryaBeamFx);
                let primary = at(sent, Def::VaryaChainBeamPrimary);
                assert!(second < primary - 2);
                compare_marker(&sent[second], &orig[&7855], 1501, 1500, Some(1500));
                compare_marker(&sent[primary - 2], &orig[&7872], 1500, 1500, None);
                assert!(sent[primary - 1].is(Opcode::ModifyCooldown));
                let mut cd = ModifyCooldownBody::read_body(&orig[&7873].body).unwrap();
                cd.owner = 1500;
                assert_eq!(
                    ModifyCooldownBody::read_body(&sent[primary - 1].body).unwrap(),
                    cd
                );
                compare_marker(&sent[primary], &orig[&7874], 1501, 1500, Some(1500));
                compare_hit(&sent[primary + 1], &orig[&7875], 1501);
                compare_hit(&sent[primary + 2], &orig[&7876], 1501);
                compare_marker(&sent[primary + 3], &orig[&7877], 1501, 1500, None);
                let mut previous = 1501;
                for (n, &(seat, _)) in extra.iter().enumerate() {
                    let pos = primary + 4 + 4 * n;
                    let target = 1500 + seat as u32;
                    compare_marker(&sent[pos], &orig[&15738], target, 1500, Some(previous));
                    compare_debit(&sent[pos + 1], &orig[&15739], target);
                    compare_hit(&sent[pos + 2], &orig[&15740], target);
                    compare_marker(&sent[pos + 3], &orig[&15743], target, 1500, None);
                    previous = target;
                }
                let mut debit = ResourceChange::read(&orig[&11312]).unwrap();
                debit.actor = 1500;
                let costs = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| (ResourceChange::read(m) == Some(debit)).then_some(i))
                    .collect::<Vec<_>>();
                assert_eq!(costs.len(), usize::from(hops));
                if hops {
                    assert!(costs[0] >= primary + 4 + 4 * extra.len());
                }
            }
        });
    }
}

// 2becf48d #7907..7915, enemy view. The old sight snapshot hides
// the walker, but the opposing hero is within range of both reveals.
#[tokio::test]
async fn walking_spear_reveals_both_plays_across_the_brush_edge() {
    aral(EntityTemplate::Varya, |r, rx| {
        let mut enemy = watch_from(r, 5);
        prepared_spear(r, 1);
        r.world.entities.set_level(0, 4);
        let origin = Position {
            x: f32::from_bits(0xc0400064),
            y: f32::from_bits(0x4116528a),
        };
        let aim = [0xc15b3fb4, 0x3d192e1f, 0x4121c34b].map(f32::from_bits);
        r.world.entities.set_position(0, origin);
        r.world.entities.set_position(
            1,
            Position {
                x: origin.x + 2.,
                ..origin
            },
        );
        r.world
            .command(
                1,
                Command::MoveTo(Position {
                    x: origin.x + 10.,
                    ..origin
                }),
            )
            .unwrap();
        advance(r, rx, 2);
        drain(&mut enemy);
        r.world.entities.set_position(0, origin);
        r.visible[1].remove(&1);
        let request = RequestPointAbilityBody {
            coordinates: aim,
            selector: 0,
        }
        .encode_padded();
        r.receive(0, 0, request).unwrap();
        advance(r, rx, 1);
        let sent = drain(&mut enemy);
        let start = sent
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|c| c.actor == 1500 && c.value == -475.)
            })
            .unwrap();
        let cast = &sent[start..start + 9];
        let stop = halcyon_protocol::StopActorBody::read_exact_or_padded(&cast[1].body).unwrap();
        assert_eq!(
            stop.values.map(f32::to_bits),
            [0xc0400064, 0x3d192e1f, 0x4116528a]
        );
        for (index, selector) in [(2, 0), (5, 1)] {
            assert_eq!(
                cast[index],
                Message::ability_point_used(1500, aim, selector)
            );
            assert_eq!(cast[index + 1], Message::position(1500, origin.x, origin.y));
            let sight = grant(&cast[index + 2]).unwrap().prefix;
            assert_eq!(
                (sight.definition, sight.duration_bits),
                (Def::Revealed.as_raw(), 0x4066)
            );
        }
        let watch = grant(&cast[8]).unwrap().prefix;
        assert_eq!(
            (watch.definition, watch.duration_bits),
            (Def::VaryaSpearWatchForStun.as_raw(), 0x3c66)
        );
        let mut extra = cast.to_vec();
        extra.push(cast[4].clone());
        assert_eq!(
            crate::abilities::fog_energy_cast_messages(r, 1, &extra),
            cast
        );
        extra[6] = Message::position(1501, origin.x, origin.y);
        assert_eq!(
            crate::abilities::fog_energy_cast_messages(r, 1, &extra),
            cast[..5]
        );
    });
}

// The server echoes the same point on both plays and at launch, even
// where the combat order must use the shorter legal target.
#[tokio::test]
async fn moving_spears_keep_the_requested_aim_beyond_projectile_reach() {
    for (level, rank, talent, origin, requested, projected) in [
        // 2becf48d #15279, #15285, #15288, #15447.
        (
            5,
            3,
            1,
            [0xc099bd4c, 0x41145ce6],
            [0xc1805836, 0x3b800648, 0x403b696a],
            [0xc17dd257, 0x4041e300],
        ),
        // ff8a37e1 #81233, #81238, #81241, #81373.
        (
            10,
            5,
            20,
            [0x4037b74b, 0x4105f27b],
            [0xc18ad95d, 0x3b77eee0, 0x408cddd8],
            [0xc1892e37, 0x408e2d2a],
        ),
    ] {
        aral(EntityTemplate::Varya, |r, rx| {
            prepared_spear(r, talent);
            r.world.entities.set_level(0, level);
            r.world.entities.set_ability_ranks(0, [rank, 1, 1]);
            let [x, y] = origin.map(f32::from_bits);
            r.world.entities.set_position(0, Position { x, y });
            let coordinates = requested.map(f32::from_bits);
            let input = RequestPointAbilityBody {
                coordinates,
                selector: 0,
            }
            .encode_padded();
            assert_eq!(r.receive(0, 0, input.clone()).unwrap(), [input]);
            let order = r.seats[0].native_abilities.catalog_cast.as_ref().unwrap();
            let [x, y] = projected.map(f32::from_bits);
            assert_eq!(order.target, CastTarget::Point(Position { x, y }));
            let frames = advance(r, rx, TICK_HZ + 2);
            let plays: Vec<_> = frames
                .iter()
                .filter(|m| m.is(Opcode::PlayPointAbility))
                .map(|m| PlayPointAbilityBody::read_body(&m.body).unwrap())
                .filter(|play| play.actor == 1500)
                .map(|play| (play.selector, play.coordinates.map(f32::to_bits)))
                .collect();
            assert_eq!(plays, [(0, requested), (1, requested)]);
            let launch = frames.iter().find_map(shots).unwrap();
            assert_eq!(launch.values[..3], coordinates);
            assert_eq!(launch.values[3], f32::from(rank == 5));
        });
    }
}
