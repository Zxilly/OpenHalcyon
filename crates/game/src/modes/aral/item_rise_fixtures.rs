//! c65272bb. Receipts, bot activations and native inventory timers on Rise.
use super::*;
use crate::modes::aral::fixtures::indexed;
use crate::protocol_invariants_tests::confirm_solo_room;
use crate::transport::Delivery;
use halcyon_protocol::{BuffDefinition, Fields, ImpactBody, InitCooldownBody, ItemGrantBody};
use halcyon_sim::{ActorDeltaBatch, CombatEvent, SimBuffKind, TICK_HZ};

fn rows(range: std::ops::RangeInclusive<usize>) -> Batch {
    indexed(include_str!("fixtures/rise_items.tsv"))
        .filter_map(|(_, n, msg)| range.contains(&n).then_some(msg))
        .collect()
}

fn compare(mut local: Batch, expected: Batch, original: u32, actor: u32) {
    const OWNER_WORD: std::ops::Range<usize> = 0..4;
    const HEAL_SOURCE: std::ops::Range<usize> = 4..8;
    local.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(local.len(), expected.len(), "{original}: {local:?}");
    for (actual, mut recorded) in local.into_iter().zip(expected) {
        // Bot allocation differs between the isolated world and the archive.
        assert_eq!(recorded.body[OWNER_WORD], original.to_be_bytes());
        recorded.body[OWNER_WORD].copy_from_slice(&actor.to_be_bytes());
        if recorded.is(Opcode::HealthImpact) {
            assert_eq!(recorded.body[HEAL_SOURCE], original.to_be_bytes());
            recorded.body[HEAL_SOURCE].copy_from_slice(&actor.to_be_bytes());
        }
        if let Ok(Fields::BuffApplication(mut app)) = recorded.fields() {
            let Ok(Fields::BuffApplication(current)) = actual.fields() else {
                panic!("missing {app:?} before {actual:?}");
            };
            assert_eq!(app.prefix.source, original);
            app.prefix.source = actor;
            app.prefix.instance = current.prefix.instance;
            recorded = app.to_message().unwrap();
        }
        assert_eq!(actual, recorded, "actor {original}");
    }
}

#[test]
fn rise_item_receipts_keep_duplicate_instances_and_consume_only_the_recipe_component() {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(19, 10, data).unwrap();
    world.use_sovereigns_rise_5v5(Some(data)).unwrap();
    world.set_external_bot_driver(true);
    let starters = rows(3410..=3429);
    assert_eq!(starters.len(), 20);
    for (seat, pair) in starters.rchunks_exact(2).enumerate() {
        let actor = u32::from(wire_id(world.entities[seat].id));
        let original = ItemGrantBody::read_exact_or_padded(&pair[0].body)
            .unwrap()
            .actor;
        let grants = world
            .hero_item_wire_slots(seat)
            .into_iter()
            .map(|s| messages::item_grant(actor, s.item_id, s.handle))
            .collect();
        compare(grants, pair.to_vec(), original, actor);
    }
    for range in [
        5912..=5914,
        5916..=5919,
        5921..=5923,
        5925..=5928,
        5971..=5973,
        5975..=5977,
        38034..=38036,
        38124..=38126,
        38470..=38474,
    ] {
        let expected = rows(range);
        let original = ResourceChange::read(&expected[0]).unwrap().actor;
        const FIRST_BOT: u32 = 1515;
        let seat = 1 + (original - FIRST_BOT) as usize;
        let id = world.entities[seat].id;
        let grant = expected.iter().find(|m| m.is(Opcode::ItemGrant)).unwrap();
        let grant = ItemGrantBody::read_exact_or_padded(&grant.body).unwrap();
        let item = BasicItem::from_template(grant.item).unwrap();
        // Independent purchases omit intervening income and travel.
        world.entities.set_gold(seat, 2000);
        let receipt = world.purchase(id, item).unwrap();
        let mut actual = Batch::new();
        messages::append_purchase(&mut actual, &world, &receipt, true);
        for event in world.step() {
            if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                && buff.target == id
                && matches!(
                    buff.kind,
                    SimBuffKind::SprintBootsEquipped | SimBuffKind::StormguardBannerEquipped
                )
            {
                crate::replication::mirror::encode_active_sim_buff(&buff, &mut actual);
            }
        }
        compare(actual, expected, original, u32::from(wire_id(id)));
    }
}

#[tokio::test]
async fn rise_flask_bot_pulses_and_remaining_inventory_timers_match_the_witness() {
    for (original, range, timers, max_energy) in [
        (1516, 6011..=6836, 6469..=6471, 0.),
        (1518, 23984..=25632, 41107..=41109, 950.),
    ] {
        let (_rooms, _, shared, mut rx, _) = confirm_solo_room(
            "5v5_bots_solo",
            Some(["Ringo", "Varya", "Gwen", "Vox", "Kestrel", "Celeste"]),
            None,
        );
        let mut room = shared.lock().unwrap();
        let seat = (1..10)
            .find(|&i| room.world.entities[i].team == room.world.entities[0].team)
            .unwrap();
        let id = room.world.entities[seat].id;
        let actor = u32::from(wire_id(id));
        assert!(room.world.entities[seat].bot);
        room.tick();
        while rx.try_recv().is_ok() {}
        assert!(room.visible[0].contains(&id));
        room.world.entities.set_level(seat, 1);
        room.world.entities.set_max_energy(seat, max_energy);
        room.world.entities.set_energy(seat, max_energy);
        let start = room.world.tick;
        let mut presets = rows(timers);
        let mut cooldown = InitCooldownBody::read_body(&presets[2].body).unwrap();
        let checkpoint =
            start + ((cooldown.config_value - cooldown.value) * TICK_HZ as f32).round() as u64;
        let mut inventory = Batch::new();
        let boots = |world: &mut World| {
            world.entities.set_gold(seat, 600);
            world.purchase(id, BasicItem::SprintBoots).unwrap();
        };
        if original == 1516 {
            boots(&mut room.world);
        }
        assert!(room.world.activate_healing_flask(id, 2001).is_err());
        room.world.activate_healing_flask(id, 2000).unwrap();
        let mut actual = Batch::new();
        let mut flask = None;
        for age in 1..=6 * TICK_HZ {
            if age == 60 && original == 1518 {
                // #24032..24872 exhaust the barrier in combat. Inject a
                // single equivalent hit to isolate the Flask expiry path.
                let hits = room.world.apply_true_damage(id, 115.);
                let mut delta = ActorDeltaBatch::default();
                delta.shield_changed.push(id);
                room.replicate_with_camps(&hits, &delta, &[vec![], vec![]]);
                assert_eq!(room.world.entities.shield_state(seat).barrier, 0.);
            }
            if age == 85 && original == 1518 {
                // #25361 follows pulse 14. Only health scales with the new level.
                room.world.entities.set_level(seat, 2);
                room.world.entities.set_max_energy(seat, 1000.);
                room.world.entities.set_energy(seat, 1000.);
            }
            room.tick();
            if age == 5 {
                assert!(room.world.activate_healing_flask(id, 2000).is_err());
            }
            if room.world.tick == checkpoint {
                crate::abilities::cooldowns::rise_inventory(&room.world, seat, &mut inventory);
            }
            for m in std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records) {
                if let Some(end) = m.buff_mutation() {
                    assert_ne!(Some(end.instance), flask, "{m:?}");
                }
                let related = match m.known_opcode() {
                    Some(Opcode::RequestActivateItemSelf | Opcode::ItemActivated) => true,
                    Some(Opcode::ApplyBuffCompact) => {
                        if let Ok(Fields::BuffApplication(app)) = m.fields()
                            && app.prefix.target == actor
                            && app.prefix.definition == BuffDefinition::ItemHealingFlask.as_raw()
                        {
                            flask = Some(app.prefix.instance);
                            true
                        } else {
                            false
                        }
                    }
                    Some(Opcode::ModifyActorResource) => {
                        ResourceChange::read(&m).is_some_and(|r| {
                            r.actor == actor
                                && matches!(
                                    r.resource(),
                                    ActorResource::Energy | ActorResource::Barrier
                                )
                        })
                    }
                    Some(Opcode::HealthImpact) => ImpactBody::read_body(&m.body)
                        .is_ok_and(|hit| hit.target == actor && hit.source == actor),
                    Some(Opcode::ModifyCooldown) => {
                        halcyon_protocol::ModifyCooldownBody::read_exact_or_padded(&m.body)
                            .unwrap()
                            .owner
                            == actor
                    }
                    _ => false,
                };
                if related {
                    actual.push(m);
                }
            }
        }
        let expected = rows(range)
            .into_iter()
            .filter(|m| !m.is(Opcode::InitCooldown))
            .collect();
        compare(actual, expected, original, actor);
        if original == 1518 {
            // This buyer only acquires boots after the Flask has expired.
            boots(&mut room.world);
            assert!(room.world.tick < checkpoint);
            room.world.tick = checkpoint;
            crate::abilities::cooldowns::rise_inventory(&room.world, seat, &mut inventory);
        }
        let remaining = InitCooldownBody::read_body(&inventory[2].body)
            .unwrap()
            .value;
        assert!((remaining - cooldown.value).abs() <= 0.5 / TICK_HZ as f32);
        cooldown.value = remaining;
        presets[2] = cooldown.encode();
        compare(inventory, presets, original, actor);
    }
}
