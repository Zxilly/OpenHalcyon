//! ARAL 04 #3783..3790 and the other 76 Vanguard contacts. The samples
//! also include all the A/B grants and 518 starts to identify caster rank
//! and guard recipient independently from the cooldown operand.
use super::*;
use crate::modes::aral::fixtures;
use crate::replication::messages;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{BuffDefinition, Fields, GrantAbilityBody, ImpactBody};
use halcyon_sim::{CombatEvent, HealKind};
use std::collections::{BTreeMap, BTreeSet};

fn original() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/ardan_vanguard_hits.tsv"
    ))
    .map(|(game, n, m)| {
        assert_eq!(game, 4);
        (n, m)
    })
    .collect()
}

#[test]
fn all_78_adjustments_keep_negative_zero_and_their_distinct_one_second_effects() {
    let world = halcyon_sim::World::new(22, 6);
    let packets = original();
    let mut ranks = [0; 2];
    let mut protected = 0;
    let mut instances = BTreeSet::new();
    let mut counts = [0; 3];
    for (&n, m) in &packets {
        if m.is(Opcode::GrantAbility) {
            let grant = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
            ranks[grant.operand as usize] += 1;
        } else if m.is(Opcode::ApplyBuffCompact) {
            let Fields::BuffApplication(buff) = m.fields().unwrap() else {
                panic!("missing effect {n}")
            };
            if buff.prefix.definition == BuffDefinition::ArdanBarrier.as_raw() {
                protected = buff.prefix.target;
            }
        } else if m.is(Opcode::ModifyCooldown) {
            let pulse = &packets[&(n + 1)];
            let Fields::BuffApplication(buff) = pulse.fields().unwrap() else {
                panic!("missing 521 at {n}")
            };
            assert!(instances.insert(buff.prefix.instance));
            let (&hit_index, hit) = packets.range(n + 2..).next().unwrap();
            assert!(hit.is(Opcode::HealthImpact) && matches!(hit_index - n, 2 | 4));
            let impact = ImpactBody::read_body(&hit.body).unwrap();
            assert_eq!(impact.target, protected);
            assert!(impact.operand < 0.);
            let (group, seconds) = match (protected, ranks) {
                (1500, _) => (0, 0.),
                (1504, [2, 5]) => (1, 1.6),
                (1504, [4, 5]) => (2, 3.2),
                other => panic!("unobserved A/B ranks {other:?}"),
            };
            counts[group] += 1;
            let event = HeroAbilityEvent::VanguardHit {
                source: 1,
                seconds,
                instance: buff.prefix.instance - u32::from(wire_id(0)),
            }
            .into();
            let mut out = vec![];
            hero_progress::append(&world, &mut out, &event, |_| false);
            assert!(out.is_empty());
            hero_progress::append(&world, &mut out, &event, |actor| actor == 1);
            for message in &mut out {
                message.pad_transport_body();
            }
            assert_eq!(out, [m.clone(), pulse.clone()], "ARAL 04 #{n}");
            assert!(out.into_iter().all(is_recordable_message));
        }
    }
    assert_eq!(instances.len(), 78);
    assert_eq!(counts, [70, 4, 4]);
}

#[test]
fn julias_gift_repeats_the_attacker_reference_without_a_second_heal_or_reveal() {
    let world = halcyon_sim::World::new(57, 6);
    let mut count = 0;
    for (n, original) in original() {
        if !original.is(Opcode::HealthImpact) {
            continue;
        }
        let hit = ImpactBody::read_body(&original.body).unwrap();
        if hit.operand <= 0. {
            continue;
        }
        assert_eq!(hit.target, 1500);
        let attacker = hit.source - u32::from(wire_id(0));
        let pulse = HeroAbilityEvent::JuliasGift {
            source: 1,
            attacker,
            amount: hit.operand,
        }
        .into();
        let heal = CombatEvent::Heal {
            source: 1,
            target: 1,
            amount: hit.operand,
            hp: 900.,
            kind: HealKind::JuliasGift { attacker },
        }
        .into();
        let mut batch = Vec::new();
        messages::append_combat(&mut batch, &world, &pulse, |id| id == attacker);
        assert!(batch.is_empty());
        for event in [&pulse, &heal] {
            messages::append_combat(&mut batch, &world, event, |_| true);
        }
        assert_eq!(
            batch.as_slice(),
            std::slice::from_ref(&original),
            "ARAL 04 #{n}"
        );
        assert!(is_recordable_message(original));
        if attacker != 1 {
            batch.clear();
            messages::append_combat(&mut batch, &world, &pulse, |id| id == 1);
            assert_eq!(
                ImpactBody::read_body(&batch[0].body).unwrap().source,
                u32::MAX
            );
        }
        count += 1;
    }
    assert_eq!(count, 73);
}

#[tokio::test]
async fn a_vanguard_landing_precedes_its_own_same_tick_hit_and_heal() {
    // ARAL 04 #37363..37381. Reproduce a second impact before the
    // replication pass, with all enemies outside the self-cast's radius.
    aral(EntityTemplate::Ardan, |room, _| {
        room.world.entities.set_ability_ranks(0, [4, 5, 0]);
        let hp = room.world.entities.max_hp(0) - 100.;
        room.world.entities.set_hp(0, hp);
        room.world
            .entities
            .set_position(1, Position { x: 9., y: 4. });
        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(1),
                },
            )
            .unwrap();
        for _ in 0..8 {
            let mut events = room.world.step();
            if room.world.entities.shield_state(0).barrier == 0. {
                continue;
            }
            events.extend(room.world.apply_true_damage(1, 24.));
            let deltas = room.world.take_actor_deltas();
            let frames =
                room.build_replication_frames(&events, &deltas, &[vec![], vec![]], &[], &[]);
            let batch = &frames[0].phase4_impacts_health;
            let at = |def: BuffDefinition| {
                batch
                    .iter()
                    .position(|m| {
                        matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == def.as_raw() && b.prefix.target == 1500)
                    })
                    .unwrap()
            };
            let barrier = at(BuffDefinition::ArdanBarrier);
            let pulse = at(BuffDefinition::ArdanVanguardHit);
            assert!(
                ResourceChange::read(&batch[barrier + 1])
                    .is_some_and(|c| c.resource() == ActorResource::Barrier
                        && c.actor == 1500
                        && c.value > 0.),
                "{batch:?}"
            );
            assert!(batch[pulse - 1].is(Opcode::ModifyCooldown));
            assert!(barrier + 1 < pulse - 1, "{batch:?}");
            let impacts = batch
                .iter()
                .skip(pulse + 1)
                .filter(|m| m.is(Opcode::HealthImpact))
                .map(|m| ImpactBody::read_body(&m.body).unwrap())
                .filter(|hit| hit.target == 1500)
                .collect::<Vec<_>>();
            assert_eq!(impacts.len(), 2);
            assert_eq!((impacts[0].operand, impacts[0].source), (-24., u32::MAX));
            assert!(impacts[1].operand > 0. && impacts[1].source == u32::MAX);
            return;
        }
        panic!("self Vanguard did not land");
    });
}

#[tokio::test]
async fn a_real_absorbed_attack_delivers_the_adjustment_indicator_damage_and_gift_in_order() {
    use halcyon_protocol::{CooldownMode, ModifyCooldownBody};
    use halcyon_sim::Command;
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Ringo),
        |room, rx| {
            room.world.entities.set_ability_ranks(0, [4, 5, 0]);
            let maximum = room.world.entities.max_hp(0);
            room.world.entities.set_hp(0, maximum - 300.);
            let request = RequestTargetAbilityBody {
                target: 1500,
                selector: 0,
            }
            .encode_padded();
            assert!(room.receive(0, 0, request).unwrap().is_empty());
            for _ in 0..6 {
                room.tick();
                while rx.try_recv().is_ok() {}
                if room.world.entities.shield_state(0).barrier > 0. {
                    break;
                }
            }
            assert_eq!(room.world.entities.shield_state(0).barrier, 100.);
            room.world.command(2, Command::Attack(1)).unwrap();
            for _ in 0..30 {
                let hp = room.world.entities.hp(0);
                let before = room.world.entities.shield_state(0).barrier;
                room.tick();
                let frame: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .collect();
                let after = room.world.entities.shield_state(0).barrier;
                if before <= after {
                    continue;
                }
                assert!(after > 0. && room.world.entities.hp(0) > hp);
                let mut relevant = Vec::new();
                for msg in &frame {
                    match msg.known_opcode() {
                        Some(Opcode::ModifyCooldown) => {
                            let change =
                                ModifyCooldownBody::read_exact_or_padded(&msg.body).unwrap();
                            if change.owner == 1500
                                && change.key == halcyon_data::fnv1a_32_const("Ability__Ardan__B")
                            {
                                assert_eq!(change.value.to_bits(), (-0.0_f32).to_bits());
                                assert_eq!(change.cooldown_mode(), Some(CooldownMode::Adjust));
                                relevant.push(msg);
                            }
                        }
                        Some(Opcode::ApplyBuffCompact) => {
                            let Fields::BuffApplication(effect) = msg.fields().unwrap() else {
                                panic!()
                            };
                            if effect.prefix.definition == BuffDefinition::ArdanVanguardHit.as_raw()
                            {
                                assert_eq!(effect.prefix.target, 1500);
                                relevant.push(msg)
                            }
                        }
                        Some(Opcode::HealthImpact) => {
                            let impact = ImpactBody::read_body(&msg.body).unwrap();
                            if impact.target == 1500 {
                                relevant.push(msg)
                            }
                        }
                        _ => {}
                    }
                }
                assert_eq!(relevant.len(), 4, "{relevant:?}");
                assert!(relevant[0].is(Opcode::ModifyCooldown));
                assert!(relevant[1].is(Opcode::ApplyBuffCompact));
                let hit = ImpactBody::read_body(&relevant[2].body).unwrap();
                let gift = ImpactBody::read_body(&relevant[3].body).unwrap();
                assert_eq!((hit.source, gift.source), (1501, 1501));
                assert!((hit.operand - (after - before)).abs() < 0.001);
                assert_eq!(gift.operand, (maximum - hp) * 0.008);
                assert_eq!((gift.word, gift.byte, gift.flag), (5, 0, 0));
                assert!(
                    frame
                        .iter()
                        .filter_map(ResourceChange::read)
                        .all(|change| change.actor != 1500
                            || change.resource() != ActorResource::Barrier)
                );
                let Fields::BuffApplication(pulse) = relevant[1].fields().unwrap() else {
                    panic!()
                };
                let resume = |room: &mut Room, side: u8| {
                    let mut opening = crate::modes::aral::opening(room, side as usize, Some(side));
                    room.ability_wire
                        .append_reconnect_frames(&room.world, side, &mut opening);
                    assert!(!opening.iter().any(|m| {
                        m.is(Opcode::ModifyCooldown)
                            && ModifyCooldownBody::read_exact_or_padded(&m.body).is_ok_and(
                                |change| {
                                    change.owner == 1500
                                        && change.cooldown_mode() == Some(CooldownMode::Adjust)
                                },
                            )
                    }));
                    opening
                        .iter()
                        .filter_map(|m| {
                            let Fields::BuffApplication(b) = m.fields().ok()? else {
                                return None;
                            };
                            (b.prefix.definition == BuffDefinition::ArdanVanguardHit.as_raw())
                                .then_some((b.prefix.instance, b.prefix.duration()))
                        })
                        .collect::<Vec<_>>()
                };
                room.world.tick += TICK_HZ / 4;
                assert_eq!(resume(room, 0), [(pulse.prefix.instance, 0.75)]);
                assert_eq!(resume(room, 1), [(pulse.prefix.instance, 0.75)]);
                let home = room.world.aral_hero_pad(1).unwrap();
                room.world.entities.set_position(0, home);
                // A reciprocal reveal can outlive a relocation. The same
                // snapshot must also reject an entirely undeclared source.
                let mut absent = Vec::new();
                room.ability_wire
                    .append_reconnect_frames(&room.world, 1, &mut absent);
                assert!(!absent.iter().any(|m| matches!(m.fields(),
                Ok(Fields::BuffApplication(b)) if b.prefix.instance == pulse.prefix.instance)));
                room.world.tick += 3 * TICK_HZ / 4;
                assert!(resume(room, 0).is_empty());
                return;
            }
            panic!("Vanguard did not receive the live basic attack");
        },
    );
}
