//! ARAL 02 and 04. Manual activation, purchase with a full inventory,
//! replacement and refresh all reference the declared infusion effect.
use super::*;
use crate::modes::aral::fixtures::indexed;
use crate::transport::Delivery;
use halcyon_protocol::{AttributeChange, Fields};
use halcyon_sim::{Command, PurchaseDelivery, TICK_HZ};
use std::collections::BTreeMap;

const OWNER: usize = 3;
const ID: u32 = 4;

fn compare(
    mut local: Batch,
    samples: &str,
    range: std::ops::RangeInclusive<usize>,
    effects: &mut BTreeMap<u32, u32>,
) {
    let recorded = indexed(samples)
        .filter(|(_, n, _)| range.contains(n))
        .collect::<Vec<_>>();
    local.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(local.len(), recorded.len(), "{range:?}: {local:?}");
    for (actual, (_, n, mut expected)) in local.into_iter().zip(recorded) {
        // Only the world-allocated buff declarations vary. Every
        // subsequent stack, modifier and cancellation must use a known ID.
        if let Ok(Fields::BuffApplication(mut app)) = expected.fields() {
            let Fields::BuffApplication(current) = actual.fields().unwrap() else {
                panic!("missing declaration at #{n}");
            };
            assert!(!effects.values().any(|&id| id == current.prefix.instance));
            assert!(
                effects
                    .insert(app.prefix.instance, current.prefix.instance)
                    .is_none()
            );
            app.prefix.instance = current.prefix.instance;
            expected = app.to_message().unwrap();
        } else if let Some(mut attr) = AttributeChange::read(&expected) {
            attr.source = effects[&attr.source];
            expected = attr.message();
        } else if let Some(mut stack) = expected.buff_stack() {
            stack.instance = effects[&stack.instance];
            expected = stack.to_message().unwrap();
        } else if let Some(mut cancel) = expected.buff_mutation() {
            cancel.instance = effects[&cancel.instance];
            expected = cancel.to_message().unwrap();
        }
        assert_eq!(actual, expected, "#{n}");
    }
}

#[test]
fn aral_infusion_defenses_follow_the_declared_effect_on_lance_and_rona() {
    use halcyon_data::{EntityTemplate, GameData};
    use halcyon_sim::NativeItemStat;
    for (hero, level, packets) in [
        (EntityTemplate::Lance, 7, 25781..=25794),
        (EntityTemplate::Rona, 12, 91687..=91700),
    ] {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world
            .select_hero(1, hero.hero_id().unwrap(), GameData::builtin())
            .unwrap();
        world.use_aral_lane().unwrap();
        for current in 4..level {
            let xp = world.native_xp_required(current).unwrap();
            world.award_mode_pace(0, xp);
        }
        assert_eq!(world.entities.level(1), level);
        let manual = hero == EntityTemplate::Lance;
        if !manual {
            world.entities.set_gold(1, 10_000);
            for _ in 0..6 {
                world.purchase(2, BasicItem::WeaponBlade).unwrap();
            }
        }
        let receipt = world.purchase(2, BasicItem::WeaponInfusion).unwrap();
        if manual {
            world
                .command(
                    2,
                    Command::ConsumeInfusion {
                        instance: receipt.granted.instance,
                    },
                )
                .unwrap();
        } else {
            assert_eq!(receipt.delivery, PurchaseDelivery::UseImmediately);
        }
        let events = world.step();
        let i = events
            .iter()
            .position(|e| matches!(e, Event::Item(ItemEvent::InfusionApplied { .. })))
            .unwrap();
        let (_, batch) = transaction(&world, &events[..i], &events[i]).unwrap();
        // Lance manually consumes a held infusion. Rona gets it directly
        // on purchase. Both share the declaration and three modifier groups.
        let local: Batch = batch
            .into_iter()
            .skip_while(|m| !m.is(crate::Opcode::ApplyBuffCompact))
            .take_while(|m| !m.is(crate::Opcode::ConsumeItem))
            .collect();
        let shield: f32 = local
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| a.index == NativeItemStat::Shield.wire_index())
            .map(|a| a.value)
            .sum();
        assert_eq!(world.hero_stat_layers(1).shield_bonus, shield);
        compare(
            local,
            include_str!("fixtures/infusion_defenses.tsv"),
            packets,
            &mut BTreeMap::new(),
        );
    }
}

#[tokio::test]
async fn infusion_refresh_keeps_the_first_modifier_source_and_replaces_it_after_the_new_grant() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let team = room.world.entities[OWNER].team;
    let seat = (0..6)
        .find(|&i| i != OWNER && room.world.entities[i].team == team)
        .unwrap();
    room.visible[usize::from(team)].insert(ID);
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    room.seats[seat].peers[1] = Some(crate::Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: tokio::sync::watch::channel(false).0,
    });
    room.world.entities.set_gold(OWNER, 50_000);
    let mut next = 2002;
    let mut effects = BTreeMap::new();
    let mut late = tower_aggro::View::default();
    for (elapsed, handle, kind, level, packets) in [
        (0, 2008, BasicItem::CrystalInfusion, 10, 48402..=48418),
        (107, 2011, BasicItem::CrystalInfusion, 11, 64128..=64136),
        (164, 2014, BasicItem::WeaponInfusion, 12, 72842..=72867),
        (275, 2017, BasicItem::WeaponInfusion, 12, 90575..=90578),
    ] {
        // Reproduce the allocation history without replaying unrelated equipment.
        let manual = handle == 2008;
        let world = &mut room.world;
        world.tick = elapsed * TICK_HZ;
        world.entities.set_level(OWNER, level);
        while next < handle {
            if world.entities[OWNER].inventory.len() == 6 {
                let first = world.entities[OWNER].inventory[0].instance;
                world.sell_item(ID, first).unwrap();
            }
            world.purchase(ID, BasicItem::WeaponBlade).unwrap();
            next += 1;
        }
        if manual {
            world.sell_item(ID, 2002).unwrap();
        }
        let receipt = world.purchase(ID, kind).unwrap();
        assert_eq!(receipt.granted.instance, handle);
        next += 1;
        let mut frames = vec![SeatTickFrame::default(); 6];
        if manual {
            world
                .command(ID, Command::ConsumeInfusion { instance: handle })
                .unwrap();
        } else {
            assert_eq!(receipt.delivery, PurchaseDelivery::UseImmediately);
            messages::append_purchase(&mut frames[seat].phase1_declare_aoi, world, &receipt, true);
        }
        let mut events = world.step();
        // Discard the setup sales used solely to advance item handles.
        events.retain(|e| !matches!(e, Event::Item(ItemEvent::ItemSold(_))));
        if !manual {
            events.insert(0, Event::Item(ItemEvent::Purchase(receipt)));
        }
        if handle == 2011 || handle == 2014 {
            // A late witness sees the fresh declaration but cannot mutate
            // the original, unwitnessed crystal effect.
            for event in &events {
                if matches!(event, Event::Item(ItemEvent::InfusionApplied { .. })) {
                    assert!(witnessed(&mut late, event));
                } else if matches!(
                    event,
                    Event::Item(
                        ItemEvent::InfusionLevel { .. }
                            | ItemEvent::InfusionReplaced { .. }
                            | ItemEvent::InfusionModifiers { refund: true, .. }
                    )
                ) {
                    assert!(!witnessed(&mut late, event));
                }
            }
        }
        let pending = room.publish_aral_items(&events);
        pending.append(&mut room, &mut frames);
        let mut actual: Batch = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        actual.append(&mut frames[seat].phase1_declare_aoi);
        compare(
            actual,
            include_str!("fixtures/infusion_refresh.tsv"),
            packets,
            &mut effects,
        );
    }
    assert_eq!(effects.len(), 4);
}
