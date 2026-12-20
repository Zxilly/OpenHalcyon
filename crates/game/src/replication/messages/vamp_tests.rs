use super::*;
use crate::modes::aral::fixtures::indexed;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{ImpactBody, Opcode};
use halcyon_sim::{EquipmentHeal, Event, HealKind, ItemEvent};
use std::collections::BTreeMap;

const SAMPLE: &str = include_str!("../../modes/aral/fixtures/vamp_cap.tsv");
const BARRIERS: &str = include_str!("../../modes/aral/fixtures/vamp_barriers.tsv");
const AMAEL: u32 = 1500;
const LANCE: u32 = 1501;

fn samples(recording: u8) -> BTreeMap<usize, Message> {
    indexed(SAMPLE)
        .filter_map(|(game, i, p)| (game == recording).then_some((i, p)))
        .collect()
}

#[test]
fn recorded_barriers_leave_the_base_hp_limit_and_full_meter_operand_independent() {
    use halcyon_protocol::{BuffDefinition, Fields};
    let packets = indexed(BARRIERS)
        .map(|(game, i, p)| ((game, i), p))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(packets.len(), 61);
    let hit = |game, i| ImpactBody::read_body(&packets[&(game, i)].body).unwrap();
    let stack = |game, i| packets[&(game, i)].buff_stack().unwrap();
    let buff = |game, i| {
        let Ok(Fields::BuffApplication(app)) = packets[&(game, i)].fields() else {
            panic!("missing buff in {game} at {i}");
        };
        app.prefix
    };
    for (game, grant, resource, effect, indices) in [
        (
            0,
            71571,
            71572,
            BuffDefinition::LanceReinforcedWallsBarrier,
            &[71636, 71645, 71651][..],
        ),
        (
            0,
            88293,
            88296,
            BuffDefinition::AlphaSelfDestruct,
            &[88336, 88372, 88385, 88390, 88393, 88398],
        ),
        (2, 28367, 28368, BuffDefinition::ItemHealingFlask, &[28434]),
        (
            4,
            93521,
            93522,
            BuffDefinition::ArdanBarrier,
            &[93589, 93598],
        ),
        (
            7,
            52586,
            52587,
            BuffDefinition::ItemHealingFlask,
            &[52667, 52773],
        ),
    ] {
        let row = ResourceChange::read(&packets[&(game, resource)]).unwrap();
        assert_eq!((row.resource(), row.set_mode), (ActorResource::Barrier, 0));
        let applied = buff(game, grant);
        assert_eq!(
            (applied.target, applied.definition),
            (row.actor, effect.as_raw())
        );
        let mut shield = row.value;
        for &i in indices {
            let impact = hit(game, i);
            assert_eq!(impact.target, row.actor);
            assert!(shield > 0. && impact.operand < 0.);
            shield += impact.operand;
            // Caine's second hit is the only one to break through.
            assert_eq!(shield < 0., (game, i) == (7, 52773));
        }
    }
    let alpha = ResourceChange::read(&packets[&(0, 88295)]).unwrap();
    assert_eq!(
        (alpha.actor, alpha.resource(), alpha.set_mode, alpha.value),
        (1501, ActorResource::Hp, 1, 1.)
    );
    let needle = ItemGrantBody::read_exact_or_padded(&packets[&(2, 3911)].body).unwrap();
    assert_eq!(
        (needle.actor, needle.item),
        (1504, halcyon_sim::BasicItem::BarbedNeedle.template())
    );
    for n in [28046, 28246, 28344, 28435] {
        let p = buff(2, n);
        assert_eq!(
            (p.target, p.source, p.definition),
            (
                1504,
                1504,
                BuffDefinition::GlaiveAbilityPerkBloodsong.as_raw()
            )
        );
    }

    // Independent inputs from the grants, opening counts and negative
    // impacts. Compare the complete positive packet after serialization.
    let mut w = World::new(29, 6);
    w.use_six_human_roster().unwrap();
    w.use_aral_lane().unwrap();
    for (game, n, heal, rate, meter) in [
        (0, 71636, 71638, 0.15, Some((71609, 71637))),
        (0, 71645, 71646, 0.15, None),
        (0, 71651, 71653, 0.15, Some((71609, 71652))),
        (0, 88336, 88338, 0.15, Some((88200, 88337))),
        (0, 88390, 88392, 0.15, Some((88337, 88391))),
        (0, 88393, 88395, 0.15, Some((88337, 88394))),
        (0, 88398, 88399, 0.15, None),
        (2, 28343, 28347, 0.10 + 2. * 0.012, None),
        (2, 28434, 28438, 0.10 + 3. * 0.012, None),
        (4, 93589, 93595, 0.15, Some((93554, 93590))),
        (4, 93598, 93599, 0.15, None),
        (7, 52667, 52670, 0.10, None),
        (7, 52773, 52776, 0.10, None),
    ] {
        let damage = hit(game, n);
        let incoming = -damage.operand;
        let base = if game == 0 && damage.target == alpha.actor {
            incoming.min(alpha.value)
        } else {
            incoming
        };
        let spent = meter.map_or(0., |(start, end)| {
            let opening = stack(game, start);
            let update = stack(game, end);
            assert_eq!(
                (opening.target, update.target),
                (damage.source, damage.source)
            );
            assert_eq!(opening.instance, update.instance);
            let drain = incoming.min(opening.count as f32);
            assert_eq!(opening.count - update.count, drain.floor() as u32);
            drain
        });
        let actor = damage.source - u32::from(wire_id(0));
        let event = Event::Item(ItemEvent::EquipmentHeal {
            actor,
            kind: EquipmentHeal::Vampirism,
            amount: base * rate + spent * 0.25,
        });
        let mut delivered = vec![];
        append_combat(&mut delivered, &w, &event, |id| id == actor);
        assert_eq!(delivered.len(), 1);
        delivered[0].pad_transport_body();
        assert_eq!(delivered[0], packets[&(game, heal)], "{game} #{heal}");
    }
}

#[test]
fn full_health_last_hit_orders_real_book_and_vamp_displays_around_damage() {
    use halcyon_sim::{ARAL_PREP_TICKS, BasicItem, Command, Position};

    let mut w = World::new(29, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(1, "Lance", halcyon_data::GameData::builtin())
        .unwrap();
    w.use_aral_lane().unwrap();
    w.purchase(2, BasicItem::BarbedNeedle).unwrap();
    w.tick = ARAL_PREP_TICKS - 1;
    w.step();
    let victim = w
        .entities
        .iter_views()
        .find(|e| e.kind == Kind::Minion && e.team == 0)
        .expect("first lane wave")
        .id;
    let target = w.entities.gameplay_index(victim).unwrap();
    w.entities.set_position(1, Position { x: 0., y: 4. });
    w.entities.set_position(target, Position { x: 2.5, y: 4. });
    // #4444 implies 42.744446 remaining HP at the 10% rate. Local
    // minion ID and weapon power can differ from the original fight.
    w.entities.set_hp(target, 42.744446);
    assert_eq!(w.entities.hp(1), w.entities.max_hp(1));
    w.command(2, Command::Attack(victim)).unwrap();
    let mut impacts = Vec::new();
    for _ in 0..TICK_HZ {
        let events = w.step();
        let mut out = Vec::new();
        for event in &events {
            assert!(!matches!(
                event,
                Event::Combat(CombatEvent::Heal {
                    target: 2,
                    kind: HealKind::Equipment(_),
                    ..
                })
            ));
            append_combat(&mut out, &w, event, |id| id == 2 || id == victim);
        }
        impacts.extend(out.into_iter().filter(|p| p.is(Opcode::HealthImpact)));
        if !impacts.is_empty() {
            break;
        }
    }
    impacts.iter_mut().for_each(Message::pad_transport_body);
    let packets = samples(2);
    let [book, weapon, vamp] = impacts.as_slice() else {
        panic!("expected a last-hit sequence {impacts:?}");
    };
    assert_eq!(book, &packets[&4442]);
    let hit = ImpactBody::read_body(&weapon.body).unwrap();
    assert_eq!(
        (hit.source, hit.target),
        (LANCE, u32::from(wire_id(victim)))
    );
    assert!(hit.operand <= -42.744446);
    assert_eq!(vamp, &packets[&4444]);
}

#[test]
fn serpent_debits_only_the_extra_heal_before_the_health_cap() {
    // These are zero-based packet indices. The 2% map pulse at #26304
    // fixes Amael's starting deficit. All subsequent HP changes on these
    // two actors are independently recorded through the lethal attack.
    let packets = samples(2);
    let data = halcyon_data::GameData::builtin();
    let amael = data.unit("Amael").unwrap();
    let lance = data.unit("Lance").unwrap();
    let max_amael = amael.hp + 6. * amael.hp_per_level + 200.;
    let max_lance = lance.hp + 7. * lance.hp_per_level;
    let opening = ResourceChange::read(&packets[&26304]).unwrap().value;
    let mut target = max_amael - opening / 0.02;
    let mut source = max_lance;
    let mut count = None;
    let mut checked = 0;
    for (&index, msg) in packets.range(26304..) {
        if let Some(update) = msg.buff_stack() {
            assert_eq!(update.target, LANCE);
            count = Some(update.count);
            continue;
        }
        let (actor, delta) = if let Some(row) = ResourceChange::read(msg) {
            assert_eq!((row.resource(), row.set_mode), (ActorResource::Hp, 0));
            (row.actor, row.value)
        } else if msg.is(Opcode::HealthImpact) {
            let hit = ImpactBody::read_body(&msg.body).unwrap();
            (hit.target, hit.operand)
        } else {
            assert!(msg.is(Opcode::ActorDeath));
            continue;
        };
        if matches!(index, 26615 | 27600) {
            assert_eq!(actor, AMAEL);
            let actual_loss = (-delta).min(target);
            let missing = max_lance - source;
            let extra = (actual_loss * 0.25).min(missing);
            let before = count.unwrap();
            let update = packets[&(index + 1)].buff_stack().unwrap();
            assert_eq!(before - update.count, (extra / 0.25).floor() as u32);
            let display = actual_loss * 0.15 + extra;
            let shown = ImpactBody::read_body(&packets[&(index + 2)].body).unwrap();
            assert_eq!((shown.target, shown.source), (LANCE, u32::MAX));
            assert_eq!(shown.operand.to_bits(), display.to_bits());
            assert!(display > missing);
            assert_eq!(
                (target, missing, before, update.count),
                if index == 26615 {
                    (1287.5869, 3.5107422, 599, 585)
                } else {
                    (133.83624, 8.959961, 91, 56)
                }
            );
            checked += 1;
        }
        match actor {
            AMAEL => target = (target + delta).clamp(0., max_amael),
            LANCE => source = (source + delta).clamp(0., max_lance),
            _ => panic!("unexpected actor {actor}"),
        }
    }
    assert_eq!((checked, target, source), (2, 0., max_lance));
}

#[test]
fn eves_second_hit_uses_the_same_deficit_after_the_first_fills_varyas_hp() {
    let packets = samples(0);
    let varya = halcyon_data::GameData::builtin().unit("Varya").unwrap();
    let max = varya.hp + 9. * varya.hp_per_level;
    let mut hp = max - ResourceChange::read(&packets[&76212]).unwrap().value / 0.02;
    for (_, msg) in packets.range(..76627) {
        if let Some(row) = ResourceChange::read(msg) {
            assert_eq!(
                (row.actor, row.resource(), row.set_mode),
                (1504, ActorResource::Hp, 0)
            );
            hp += row.value;
        } else if msg.is(Opcode::HealthImpact) {
            let hit = ImpactBody::read_body(&msg.body).unwrap();
            assert_eq!((hit.target, hit.source), (1504, u32::MAX));
            hp += hit.operand;
        }
    }
    let missing = max - hp;
    assert_eq!(missing, 13.224731);
    let before = packets[&76477].buff_stack().unwrap().count;
    assert_eq!(before, 202);
    for (index, remaining) in [(76627, 159), (76632, 150)] {
        let hit = ImpactBody::read_body(&packets[&index].body).unwrap();
        assert_eq!((hit.source, hit.target), (1504, 1501));
        let loss = -hit.operand;
        let extra = (loss * 0.25).min(missing);
        let update = packets[&(index + 1)].buff_stack().unwrap();
        assert_eq!(update.count, remaining);
        assert_eq!(before - remaining, (extra / 0.25).floor() as u32);
        let shown = ImpactBody::read_body(&packets[&(index + 2)].body).unwrap();
        assert_eq!(shown.operand.to_bits(), (loss * 0.15 + extra).to_bits());
        hp = (hp + shown.operand).min(max);
        assert_eq!(hp, max);
    }
}

#[test]
fn equipment_heal_has_one_recordable_impact_even_at_full_health() {
    let mut w = World::new(29, 6);
    w.use_six_human_roster().unwrap();
    w.use_aral_lane().unwrap();
    let mut checked = 0;
    for (game, index, msg) in indexed(SAMPLE) {
        let actual = match (game, index) {
            (2, 4307 | 4442 | 4444 | 4749 | 5255 | 26357) | (0, 76634) => 0.,
            (2, 26617) => 3.5107422,
            (2, 27602) => 8.959961,
            (0, 76629) => 13.224731,
            _ => continue,
        };
        let sample = ImpactBody::read_body(&msg.body).unwrap();
        let actor = sample.target - u32::from(wire_id(0));
        let kind = if sample.source == sample.target {
            assert_eq!(sample.operand, 30.);
            EquipmentHeal::LastHit
        } else {
            assert_eq!(sample.source, u32::MAX);
            EquipmentHeal::Vampirism
        };
        let mut events = vec![Event::Item(ItemEvent::EquipmentHeal {
            actor,
            kind,
            amount: sample.operand,
        })];
        if actual > 0. {
            events.push(
                CombatEvent::Heal {
                    source: actor,
                    target: actor,
                    amount: actual,
                    hp: w.entities.max_hp(w.entities.gameplay_index(actor).unwrap()),
                    kind: HealKind::Equipment(kind),
                }
                .into(),
            );
        }
        let mut delivered = vec![];
        let mut hidden = vec![];
        for event in &events {
            append_combat(&mut delivered, &w, event, |id| id == actor);
            append_combat(&mut hidden, &w, event, |id| id != actor);
        }
        assert!(hidden.is_empty());
        assert_eq!(delivered.len(), 1);
        let mut sent = delivered.pop().unwrap();
        sent.pad_transport_body();
        assert_eq!(sent, msg);
        assert!(is_recordable_message(sent));
        checked += 1;
    }
    assert_eq!(checked, 10);
}
