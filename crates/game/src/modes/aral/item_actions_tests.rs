use super::*;
use crate::Opcode;
use crate::host::manager::Rooms;
use crate::replication::messages;
use halcyon_sim::ItemEvent;
use halcyon_types::{MatchHost, Reservation};
use uuid::Uuid;

#[path = "item_activation_fixtures.rs"]
mod archive;

#[path = "item_flask_fixtures.rs"]
mod flask;

#[path = "item_infusion_fixtures.rs"]
mod infusion;

#[path = "item_lifespring_fixtures.rs"]
mod lifespring;

#[path = "item_rise_fixtures.rs"]
mod rise;

#[path = "item_team_fixtures.rs"]
mod team_items;

/// Replay the seven independent item ledgers through the live simulation.
/// Fund each purchase at the pad, isolating instance, stack and component
/// behavior from the unrelated timeline of gold income and movement.
#[test]
fn archived_inventory_transactions_preserve_handles_stacks_and_consumption() {
    use halcyon_protocol::{ConsumeItemBody, Fields, ItemGrantBody, ItemStacks, LiveFields};
    use halcyon_sim::{Command, ItemTarget, TICK_HZ};
    use std::collections::BTreeMap;

    let mut games = BTreeMap::<u8, Vec<Message>>::new();
    for (game, _, m) in crate::modes::aral::fixtures::indexed(include_str!("fixtures/gear.tsv")) {
        games.entry(game).or_default().push(m);
    }
    assert_eq!(games.len(), 7);
    let mut equipment = archive::Equipment::new();
    let mut counts = [0; 6];
    for (game, records) in games {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        // b98d3255 #19959..64. Lance also gains 75 stamina from 250 energy.
        if game == 2 {
            world.entities[1].type_id = halcyon_data::EntityTemplate::Lance.as_raw();
            world
                .select_hero(5, "Ringo", halcyon_data::GameData::builtin())
                .unwrap();
        }
        if game == 0 {
            world.entities[0].type_id = halcyon_data::EntityTemplate::Idris.as_raw();
        }
        let mut live = BTreeMap::<u32, ItemStacks>::new();
        let mut consumed = BTreeMap::<u32, Vec<Message>>::new();
        let mut sales = BTreeMap::new();
        let mut records = records.into_iter().peekable();
        while let Some(m) = records.next() {
            let actor = u32::from_be_bytes(m.body[..4].try_into().unwrap());
            let id = actor - u32::from(wire_id(0));
            let seat = id as usize - 1;
            let inventory = live.entry(actor).or_default();
            let pending = consumed.entry(actor).or_default();
            match m.known_opcode().unwrap() {
                Opcode::ItemGrant => {
                    let grant = ItemGrantBody::read_exact_or_padded(&m.body).unwrap();
                    let handle = grant.apply_to(inventory).unwrap();
                    if handle <= 2001 {
                        let starter = world.hero_item_wire_slots(seat)[inventory.len() - 1];
                        assert_eq!((starter.item_id, starter.handle), (grant.item, handle));
                        counts[0] += 1;
                        continue;
                    }
                    world.entities.set_gold(seat, 50_000);
                    let kind = BasicItem::from_template(grant.item).unwrap();
                    if matches!(kind, BasicItem::SerpentMask | BasicItem::EveOfHarvest) {
                        // The most recent 041C XP threshold (selector 39)
                        // fixes the buyer's level independently of the meter.
                        let level = match (game, actor) {
                            (0, 1500 | 1504) | (1, 1500) => 9,
                            (0, 1501) => 10,
                            (2, 1501) | (6, 1505) => 6,
                            (4, 1501) => 12,
                            _ => panic!("unexpected capacity purchase"),
                        };
                        world.entities.set_level(seat, level);
                    }
                    let receipt = world
                        .purchase(id, kind)
                        .unwrap_or_else(|err| panic!("{game} {grant:?} {err}"));
                    assert_eq!(receipt.granted.instance, handle, "{game} {grant:?}");
                    let mut batch = Vec::new();
                    crate::replication::messages::append_purchase(
                        &mut batch, &world, &receipt, true,
                    );
                    batch.iter_mut().for_each(Message::pad_transport_body);
                    equipment.check(game, actor, handle, &batch);
                    if kind == BasicItem::MinionsFoot {
                        archive::ringos_first_critical_hit(&mut world, &batch);
                    }
                    batch.retain(|m| {
                        m.is(Opcode::ConsumeItem)
                            || m.is(Opcode::ItemGrant)
                            || m.is(Opcode::ItemActivated)
                    });
                    pending.push(m);
                    if records.peek().is_some_and(|m| m.is(Opcode::ItemActivated)) {
                        let auto = records.next().unwrap();
                        assert_eq!(auto.self_targeted_item(), Some((actor, handle)));
                        assert!(halcyon_protocol::ItemStack::consume_self_targeted(
                            inventory, handle
                        ));
                        pending.push(auto);
                        counts[5] += 1;
                    }
                    assert_eq!(&batch, pending, "{game} {grant:?}");
                    pending.clear();
                    counts[1] += 1;
                    counts[2] +=
                        usize::from(receipt.delivery == halcyon_sim::PurchaseDelivery::Stack);
                }
                Opcode::SellItem => {
                    let Fields::Live(LiveFields::Item(ItemAction::Sell { instance, .. })) =
                        m.fields().unwrap()
                    else {
                        panic!()
                    };
                    // Opening 2,000 plus all preceding signed 041D[6]
                    // writes for the seller. This focused replay omits the
                    // kills, assists and lane awards that earned the fraction.
                    let (income, spent, parts) = match (game, actor) {
                        (0, 1502) => (11_311, 11_650, 24),
                        (4, 1503) => (11_375, 12_100, 0),
                        (4, 1501) => (15_895, 14_200, 0),
                        (8, 1500) => (3_210, 3_000, 0),
                        _ => panic!("unexpected sale"),
                    };
                    world.entities.set_gold(seat, 2000 + income - spent);
                    let sale = halcyon_sim::ItemSale {
                        balance_remainder_96ths: std::num::NonZeroU8::new(parts),
                        ..world.sell_item(id, instance).unwrap()
                    };
                    let mut batch = encode_sale(&world, &sale, actor);
                    batch.iter_mut().for_each(Message::pad_transport_body);
                    equipment.check(game, actor, instance, &batch);
                    assert_eq!(batch[0], m);
                    sales.insert(
                        actor,
                        batch
                            .into_iter()
                            .find(|m| m.is(Opcode::ConsumeItem))
                            .unwrap(),
                    );
                    counts[3] += 1;
                    continue;
                }
                Opcode::ConsumeItem => {
                    let used = ConsumeItemBody::read_exact_or_padded(&m.body).unwrap();
                    let instance = used.instance;
                    let kind = BasicItem::from_template(inventory[&instance].template).unwrap();
                    assert!(used.apply_to(inventory));
                    counts[4] += 1;
                    if let Some(sold) = sales.remove(&actor) {
                        assert_eq!(m, sold);
                    } else {
                        let cmd = match kind {
                            BasicItem::ScoutTrap => Command::DeployScoutTrap { instance },
                            BasicItem::Flare => Command::ActivateItem {
                                instance,
                                target: ItemTarget::Point(world.entities.position(seat)),
                            },
                            BasicItem::CrystalInfusion | BasicItem::WeaponInfusion => {
                                Command::ConsumeInfusion { instance }
                            }
                            _ => {
                                pending.push(m);
                                continue;
                            }
                        };
                        world.tick += 60 * TICK_HZ;
                        world.command(id, cmd).unwrap();
                        let mut removed = consume_item(id, instance);
                        removed.pad_transport_body();
                        assert_eq!(removed, m);
                    }
                }
                _ => panic!(),
            }
            let actual = world.hero_item_wire_slots(seat);
            assert_eq!(actual.len(), inventory.len());
            for slot in actual {
                let stack = inventory[&slot.handle];
                assert_eq!(
                    (slot.item_id, u32::from(slot.stacks)),
                    (stack.template, stack.count)
                );
            }
        }
        assert!(sales.is_empty() && consumed.values().all(Vec::is_empty));
    }
    assert_eq!(counts, [84, 341, 30, 4, 150, 9]);
    assert!(equipment.receipts.is_empty());
    assert!(equipment.sales.is_empty());
}
#[test]
fn infusion_replacement_and_level_require_the_original_scene_instance() {
    let mut seen = tower_aggro::View::default();
    let mut late = tower_aggro::View::default();
    let apply = |effect| {
        Event::Item(ItemEvent::InfusionApplied {
            on_purchase: false,
            actor: 1,
            item: 40000,
            effect,
            refresh_of: None,
            kind: BasicItem::WeaponInfusion,
            level: 8,
            duration_ticks: 150 * halcyon_sim::TICK_HZ,
        })
    };
    let level = |effect| {
        Event::Item(ItemEvent::InfusionLevel {
            actor: 1,
            effect,
            level: 9,
        })
    };
    assert!(witnessed(&mut seen, &apply(5)));
    assert!(!witnessed(&mut late, &level(5)));
    for view in [&mut seen, &mut late] {
        assert!(witnessed(view, &apply(6)));
    }
    let removed = Event::Item(ItemEvent::InfusionReplaced {
        actor: 1,
        effect: 5,
    });
    assert!(witnessed(&mut seen, &removed));
    assert!(!witnessed(&mut seen, &removed));
    assert!(!witnessed(&mut late, &removed));
    assert!(!witnessed(&mut seen, &level(5)));
    assert!(witnessed(&mut seen, &level(6)));
}

#[test]
fn rise_infusion_and_reflex_need_a_grant_on_each_of_the_last_four_heroes() {
    // Solo 978s: 1507 received a level 11 stack and four modifiers for
    // 11524 on a seat that had never seen its Weapon Infusion.
    let mut seen = tower_aggro::View::default();
    let mut missed = tower_aggro::View::default();
    for actor in [7, 8, 9, 10, 0, 11, u32::MAX] {
        let valid = (7..=10).contains(&actor);
        let effect = 11524 - 1499;
        let apply = Event::Item(ItemEvent::InfusionApplied {
            on_purchase: true,
            actor,
            item: 40000,
            effect,
            refresh_of: None,
            kind: BasicItem::WeaponInfusion,
            level: 10,
            duration_ticks: 150 * halcyon_sim::TICK_HZ,
        });
        let level = Event::Item(ItemEvent::InfusionLevel {
            actor,
            effect,
            level: 11,
        });
        let refund = Event::Item(ItemEvent::InfusionModifiers {
            actor,
            effect,
            kind: BasicItem::WeaponInfusion,
            refund: true,
            values: [-1.; 4],
        });
        let remove = Event::Item(ItemEvent::InfusionReplaced { actor, effect });
        let reflex = Event::Item(ItemEvent::ReflexActivated {
            actor,
            item: 40001,
            first_effect: effect,
            barrier: 509.,
        });
        let expire = Event::Item(ItemEvent::ReflexExpired {
            actor,
            effect: effect + 1,
        });
        for update in [&level, &refund, &remove, &expire] {
            assert!(!witnessed(&mut missed, update));
            assert!(!witnessed(&mut seen, update));
        }
        for event in [&apply, &level, &remove, &refund, &reflex, &expire] {
            assert_eq!(witnessed(&mut seen, event), valid);
        }
        assert!(!witnessed(&mut seen, &level));
        assert!(!witnessed(&mut seen, &expire));
    }
}

#[test]
fn reflex_vectors_match_the_item_transaction_fixture() {
    let (_, batch) = action(
        &World::new(1, 6),
        &Event::Item(ItemEvent::ReflexActivated {
            actor: 6,
            item: 2006,
            first_effect: 0x27e2 - 1499,
            barrier: 509.09,
        }),
    )
    .unwrap();
    for (frame, expected) in [
        (&batch[0], "0448000007d60000"),
        (
            &batch[1],
            "044c000005e1000007d6ffffffff00000000000000000200",
        ),
        (
            &batch[3],
            "043e000005e1000005e13e00000027e3010c000000000000",
        ),
    ] {
        let mut bytes = frame.opcode.to_be_bytes().to_vec();
        bytes.extend_from_slice(&frame.body);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let actual: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(actual, expected);
    }
}
#[test]
fn authoritative_cam_and_trap_choose_distinct_witness_prefixes() {
    use halcyon_sim::{Command, Position};
    let mut world = World::new(9, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let trap = world.purchase(1, BasicItem::ScoutTrap).unwrap().granted;
    let here = world.entities.position(0);
    for (command, expected) in [
        (
            Command::DeployVisionTotem {
                instance: 2001,
                point: Position {
                    x: here.x + 1.,
                    ..here
                },
            },
            Opcode::RequestActivateItemPoint,
        ),
        (
            Command::DeployScoutTrap {
                instance: trap.instance,
            },
            Opcode::RequestActivateItemSelf,
        ),
    ] {
        world.command(1, command).unwrap();
        let events = world.step();
        let (owner, batch) = events
            .iter()
            .find_map(|e| {
                let Event::Item(ItemEvent::VisionDeployed {
                    device,
                    instance,
                    consumed,
                }) = *e
                else {
                    return None;
                };
                let aim = [device.point.x, 0., device.point.y].map(f32::to_bits);
                deployment(&device, instance, consumed, Some(16), aim)
            })
            .unwrap();
        assert_eq!(owner, 1);
        assert_eq!(batch[0].opcode, expected as u16);
        assert_eq!(batch[1].opcode, Opcode::ItemActivated as u16);
        assert!(batch.iter().all(recordable));
    }
}

#[test]
fn flare_and_trap_deployments_keep_native_actor_instance_and_projectile_order() {
    use crate::modes::aral::fixtures;
    use halcyon_protocol::{Fields, LiveFields};
    use halcyon_sim::{Command, ItemTarget, Position};
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let key = u32::from(wire_id(0));
    let flare = fixtures::packets(include_str!("fixtures/aral_flare.tsv"));
    let Fields::Live(LiveFields::Item(ItemAction::VectorRequest {
        vector_bits,
        argument,
        ..
    })) = flare[0].fields().unwrap()
    else {
        panic!()
    };
    let [x, _, y] = vector_bits.map(f32::from_bits);
    let point = Position { x, y };
    world.entities.set_gold(0, 50_000);
    let gun = world.purchase(1, BasicItem::Flaregun).unwrap().granted;
    let single = world.purchase(1, BasicItem::Flare).unwrap().granted;
    let trap_item = world.purchase(1, BasicItem::ScoutTrap).unwrap().granted;
    for (held, consumed) in [(single, true), (gun, false)] {
        world.entities.set_position(0, point);
        world
            .command(
                1,
                Command::ActivateItem {
                    instance: held.instance,
                    target: ItemTarget::Point(point),
                },
            )
            .unwrap();
        let events = world.step();
        let (mut device, spent) = events
            .iter()
            .find_map(|event| match *event {
                Event::Item(ItemEvent::VisionDeployed {
                    device, consumed, ..
                }) => Some((device, consumed)),
                _ => None,
            })
            .unwrap();
        assert_eq!(spent, consumed);
        assert_eq!(
            world.entities[0]
                .inventory
                .iter()
                .any(|item| item.instance == held.instance),
            !consumed
        );
        device.owner = 1503 - key;
        let (_, mut batch) = deployment(&device, argument, spent, Some(19), vector_bits).unwrap();
        let Fields::Projectile(halcyon_protocol::ProjectileAction::FirePoint(mut shot)) =
            batch[2].fields().unwrap()
        else {
            panic!()
        };
        assert_eq!(
            shot.projectile,
            u32::from(wire_id(device.flare_launch().unwrap().0))
        );
        assert_ne!(shot.projectile, u32::from(wire_id(device.id)));
        shot.projectile = 3876;
        batch[2] = halcyon_protocol::ProjectileAction::FirePoint(shot)
            .message()
            .unwrap();
        batch.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(batch, flare[..if consumed { 4 } else { 3 }]);
        world.tick += halcyon_sim::TICK_HZ * 60;
    }
    let trap = fixtures::packets(include_str!("fixtures/aral_scout_trap.tsv"));
    let instance = trap_item.instance;
    world
        .command(1, Command::DeployScoutTrap { instance })
        .unwrap();
    let mut device = world
        .vision_devices()
        .find(|d| d.kind == halcyon_sim::VisionDeviceKind::ScoutTrap)
        .copied()
        .unwrap();
    device.owner = 1504 - key;
    let (_, mut prefix) = deployment(&device, 2005, true, Some(20), [0; 3]).unwrap();
    prefix.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(prefix, trap[..2]);
}

#[test]
fn recorded_item_vectors_retain_finite_ground_heights() {
    use halcyon_protocol::{Fields, LiveFields};
    let mut seen = 0;
    let mut elevated = 0;
    for (game, index, mut m) in
        crate::modes::aral::fixtures::indexed(include_str!("fixtures/placements.tsv"))
    {
        assert!(recordable(&m), "{game} #{index}");
        let Fields::Live(LiveFields::Item(a @ ItemAction::VectorRequest { vector_bits, .. })) =
            m.fields().unwrap()
        else {
            panic!()
        };
        assert_eq!(a.to_message().unwrap(), m);
        seen += 1;
        elevated += usize::from(f32::from_bits(vector_bits[1]) != 0.);
        m.body[4..8].copy_from_slice(&f32::NAN.to_be_bytes());
        assert!(!recordable(&m));
    }
    assert_eq!((seen, elevated), (66, 51));
}

#[tokio::test]
async fn placement_height_uses_native_vector_then_bot_or_terrain_fallback() {
    use halcyon_protocol::{Fields, LiveFields, ProjectileAction};
    use halcyon_sim::{AralStarter, Command, ItemTarget, Position};
    for (flare, bot, requested) in [false, true].into_iter().flat_map(|flare| {
        [
            (flare, true, false),
            (flare, false, false),
            (flare, false, true),
        ]
    }) {
        let (rooms, id) = aral_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world
            .install_map_data(halcyon_data::GameData::builtin())
            .unwrap();
        room.phase(crate::RoomPhase::Running);
        let team = room.world.entities[0].team;
        let ally = (1..6)
            .find(|&i| room.world.entities[i].team == team)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        room.seats[ally].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        let actor = room.world.entities[0].id;
        room.visible[usize::from(team)].insert(actor);
        // The lane is raised here, so a sampled height would show.
        let point = Position {
            x: 4.294,
            y: -0.273,
        };
        let ground = messages::movement_point(&room.world, point)[1];
        assert_ne!(ground, 0.);
        let command = if flare {
            room.world.entities.set_gold(0, 10_000);
            Command::ActivateItem {
                instance: room
                    .world
                    .purchase(actor, BasicItem::Flare)
                    .unwrap()
                    .granted
                    .instance,
                target: ItemTarget::Point(point),
            }
        } else {
            Command::DeployVisionTotem {
                instance: AralStarter::VisionTotem.grant().instance,
                point,
            }
        };
        room.world.entities.set_position(0, point);
        room.world.entities[0].bot = bot;
        room.world.command(actor, command).unwrap();
        let device = *room.world.vision_devices().next().unwrap();
        let native_height = ground + 1.;
        if requested {
            let vector = [point.x, native_height, point.y].map(f32::to_bits);
            room.seats[0].placement_requests.push((device.id, vector));
        }
        let height = if requested {
            native_height
        } else if bot {
            0.
        } else {
            ground
        };
        let events = room.world.step();
        room.publish_aral_items(&events);
        let batch = rx.try_recv().unwrap().into_records();
        let Fields::Live(LiveFields::Item(ItemAction::VectorRequest { vector_bits, .. })) =
            batch[0].fields().unwrap()
        else {
            panic!("{:?}", batch[0])
        };
        assert_eq!(
            vector_bits,
            [device.point.x, height, device.point.y].map(f32::to_bits)
        );
        assert!(recordable(&batch[0]));
        let shot = batch.iter().find_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FirePoint(shot))) => Some(shot.values[1]),
            _ => None,
        });
        assert_eq!(shot, flare.then_some(height));
    }
}

#[test]
fn replay_allows_only_supported_witness_payloads() {
    let world = World::new(4, 1);
    let (_, mut batch) = action(
        &world,
        &Event::Item(ItemEvent::FlaskActivated {
            actor: 1,
            instance: 2000,
        }),
    )
    .unwrap();
    assert!(batch.iter().all(recordable));
    batch[1].body[12] = 0x5a;
    assert!(!recordable(&batch[1]));
    batch[0].body.extend([0x50, 0]);
    assert!(!recordable(&batch[0]));
    let held = halcyon_sim::HeldItem {
        kind: BasicItem::Hourglass,
        instance: 2100,
    };
    let (_, sale) = action(
        &world,
        &Event::Item(ItemEvent::ItemSold(halcyon_sim::ItemSale {
            actor: 1,
            sold: held,
            refund: 125,
            balance: 1400,
            balance_remainder_96ths: None,
            removed_power_stacks: None,
            retained: None,
        })),
    )
    .unwrap();
    assert!(recordable(&sale[0]));
    let mut unexpected = sale[0].clone();
    unexpected.body[..4].copy_from_slice(&4000u32.to_be_bytes());
    assert!(!recordable(&unexpected));
}

#[test]
fn active_item_events_encode_0x0448_0x0449_0x044a_0x044c_and_cooldown_0x0428() {
    let world = World::new(7, 6);
    let (_, self_cast) = action(
        &world,
        &Event::Item(ItemEvent::ItemActivated {
            actor: 1,
            instance: 40001,
            kind: BasicItem::Crucible,
            target: halcyon_sim::ItemTarget::SelfCast,
            cooldown_ticks: 1500,
        }),
    )
    .unwrap();
    assert_eq!(self_cast[0].opcode, Opcode::RequestActivateItemSelf as u16);
    assert_eq!(self_cast[1].opcode, Opcode::ItemActivated as u16);

    let (_, target_cast) = action(
        &world,
        &Event::Item(ItemEvent::ItemActivated {
            actor: 1,
            instance: 40002,
            kind: BasicItem::TeleportBoots,
            target: halcyon_sim::ItemTarget::Entity(3),
            cooldown_ticks: 3000,
        }),
    )
    .unwrap();
    assert_eq!(
        target_cast[0].opcode,
        Opcode::RequestActivateItemTarget as u16
    );
    assert_eq!(target_cast[1].opcode, Opcode::ItemActivated as u16);

    let (_, point_cast) = action(
        &world,
        &Event::Item(ItemEvent::ItemActivated {
            actor: 1,
            instance: 40003,
            kind: BasicItem::WarTreads,
            target: halcyon_sim::ItemTarget::Point(halcyon_sim::Position { x: 10., y: 20. }),
            cooldown_ticks: 1200,
        }),
    )
    .unwrap();
    assert_eq!(
        point_cast[0].opcode,
        Opcode::RequestActivateItemPoint as u16
    );
    assert_eq!(point_cast[1].opcode, Opcode::ItemActivated as u16);

    let flask_cd = Message::cooldown_adjustment(
        u32::from(wire_id(1)),
        0x1b18_4adf,
        120.0,
        halcyon_protocol::CooldownMode::Set,
    );
    assert_eq!(flask_cd.opcode, Opcode::ModifyCooldown as u16);
    let storm_cd = Message::cooldown_adjustment(
        u32::from(wire_id(1)),
        0xdb16_1949,
        6.0,
        halcyon_protocol::CooldownMode::Set,
    );
    assert_eq!(storm_cd.opcode, Opcode::ModifyCooldown as u16);
}

#[test]
fn all_76_item_sales_encode_0x044d_modifiers_0x044b_and_gold_0x041d() {
    let mut world = World::new(9, 10);
    world.use_catalog_store(halcyon_data::items::StoreSettings::Five);
    for (idx, item) in [
        BasicItem::WeaponBlade,
        BasicItem::Sorrowblade,
        BasicItem::Aegis,
        BasicItem::Crucible,
        BasicItem::FountainOfRenewal,
        BasicItem::AtlasPauldron,
        BasicItem::TeleportBoots,
        BasicItem::BreakingPoint,
        BasicItem::DragonsEye,
        BasicItem::Clockwork,
        BasicItem::Aftershock,
        BasicItem::EveOfHarvest,
        BasicItem::SerpentMask,
        BasicItem::SlumberingHusk,
        BasicItem::SeraphicShell,
        BasicItem::Spellsword,
        BasicItem::Bonesaw,
        BasicItem::BrokenMyth,
        BasicItem::Pulseweave,
        BasicItem::TornadoTrigger,
        BasicItem::TensionBow,
        BasicItem::Shiversteel,
        BasicItem::CapacitorPlate,
        BasicItem::RooksDecree,
        BasicItem::FlareLoader,
        BasicItem::SuperScout2000,
    ]
    .into_iter()
    .enumerate()
    {
        let expected_mods = world.item_modifiers(item).count();
        let sale = halcyon_sim::ItemSale {
            actor: 1,
            sold: halcyon_sim::HeldItem {
                kind: item,
                instance: 3000 + idx as u32,
            },
            refund: 100,
            balance: 5000,
            balance_remainder_96ths: None,
            removed_power_stacks: None,
            retained: None,
        };
        let (owner, batch) = action(&world, &Event::Item(ItemEvent::ItemSold(sale))).unwrap();
        assert_eq!(owner, 1);
        assert_eq!(batch[0].opcode, Opcode::SellItem as u16);
        assert_eq!(batch.len(), 1 + expected_mods + 2);
        assert_eq!(batch[batch.len() - 2].opcode, Opcode::ConsumeItem as u16);
        assert_eq!(
            batch[batch.len() - 1].opcode,
            Opcode::ModifyActorResource as u16
        );
    }
}

fn aral_room() -> (Rooms, Uuid) {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    (rooms, id)
}

#[tokio::test]
async fn boot_upgrade_cancels_only_for_recipients_that_saw_travel_boots() {
    use halcyon_protocol::{BuffChange, BuffDefinition};
    use tokio::sync::{mpsc, watch};

    for buyer_saw_boots in [false, true] {
        let (rooms, id) = aral_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.entities.set_gold(0, 50_000);
        let actor = u32::from(messages::wire_id(1));
        let spawn =
            crate::modes::aral::spawn::roster_hero(&room, room.world.entities.view(0), false)
                .unwrap()
                .encode();
        let (tx, mut peer) = mpsc::channel(2);
        room.seats[1].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let early = usize::from(!buyer_saw_boots);
        room.scene_views[early].declarations(std::slice::from_ref(&spawn));
        let mut observer = room.test_spectator(&[0]);
        let boots = room.buy(0, actor, BasicItem::TravelBoots.template());
        assert!(!boots.is_empty());
        assert_eq!(observer.try_recv().unwrap(), boots);
        if !buyer_saw_boots {
            assert_eq!(peer.try_recv().unwrap().messages(), boots);
        }
        room.scene_views[1 - early].declarations(&[spawn]);
        let mut late_observer = room.test_spectator(&[0]);
        let buyer = room.buy(0, actor, BasicItem::JourneyBoots.template());
        let instance =
            crate::modes::scene::spawn_stage::periodic_instance(BuffDefinition::ItemTravelBoots, 1);
        for (batch, saw_boots) in [
            (buyer, buyer_saw_boots),
            (peer.try_recv().unwrap().into_records(), !buyer_saw_boots),
            (observer.try_recv().unwrap(), true),
            (late_observer.try_recv().unwrap(), false),
        ] {
            assert!(batch.iter().any(|m| m.is(Opcode::ItemGrant)));
            let cancels = batch.iter().filter_map(Message::buff_mutation).filter(|m| {
                m.target == actor && m.instance == instance && m.change == BuffChange::Cancel
            });
            assert_eq!(cancels.count(), usize::from(saw_boots));
        }
    }
}

#[tokio::test]
async fn solo_aral_boot_purchase_reapplies_the_scene_travel_controller() {
    use halcyon_protocol::{BuffDefinition, Fields};
    let (_rooms, _, shared, _rx, opening) =
        crate::protocol_invariants_tests::confirm_solo_room("battle_royale_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_gold(0, 50_000);
    let actor = u32::from(messages::wire_id(room.world.entities[0].id));
    let grants = |batch: &[Message], definition: BuffDefinition| {
        batch
            .iter()
            .filter(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(app))
                    if app.prefix.target == actor && app.prefix.definition == definition.as_raw())
            })
            .count()
    };
    let handles = |batch: &[Message]| -> Vec<u32> {
        batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(app))
                    if app.prefix.target == actor
                        && app.prefix.definition == BuffDefinition::ItemTravel.as_raw() =>
                {
                    Some(app.prefix.instance)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(grants(&opening, BuffDefinition::ItemTravel), 1);
    let boots = room.buy(0, actor, BasicItem::TravelBoots.template());
    assert_eq!(grants(&boots, BuffDefinition::ItemTravelBoots), 1);
    // ff8a37e1 #680 and #30524 share effect 2091. A new handle would leave
    // the client with two travel effects.
    assert_eq!(handles(&boots), handles(&opening));
}

#[tokio::test]
async fn full_inventory_infusion_targets_buyer_and_preserves_the_eight_native_slots() {
    use halcyon_protocol::{HeroSpawnBody, ItemGrantBody};
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world.entities.set_gold(0, 50_000);
    for _ in 0..6 {
        room.world.purchase(1, BasicItem::WeaponBlade).unwrap();
    }
    let mut seed = crate::replication::messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        room.data.as_deref(),
    );
    seed.slot = 16;
    let initial = seed.inventory_stacks().unwrap();
    assert_eq!(initial.len(), 8);
    room.scene_views[0].declarations(&[seed.encode()]);
    let balance = room.world.entities.gold(0);
    let receipt = room.buy(0, 1500, BasicItem::CrystalInfusion.template());
    let [buy, debit, item, activation] = receipt.as_slice() else {
        panic!("{receipt:?}")
    };
    assert!(buy.is(Opcode::BuyItem) && debit.is(Opcode::ModifyActorResource));
    let grant = ItemGrantBody::read_exact(&item.body).unwrap();
    assert_eq!(grant.instance, 2008);
    assert_eq!(
        activation.self_targeted_item(),
        Some((1500, grant.instance))
    );
    assert_eq!(room.world.entities.gold(0), balance - 500);
    assert_eq!(
        room.scene_views[0]
            .mirror
            .get(1)
            .unwrap()
            .inventory_instances,
        initial
    );
    let events = room.world.step();
    let pos = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::Item(ItemEvent::InfusionApplied {
                    actor: 1,
                    on_purchase: true,
                    ..
                })
            )
        })
        .unwrap();
    let (_, effect) = transaction(&room.world, &events[..pos], &events[pos]).unwrap();
    assert!(effect[0].is(Opcode::ApplyBuffCompact));
    assert!(
        !effect
            .iter()
            .any(|m| m.is(Opcode::ItemActivated) || m.is(Opcode::ConsumeItem))
    );
    let reconnect = crate::replication::messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        room.data.as_deref(),
    );
    let parsed = HeroSpawnBody::read_unpadded_or_padded(&reconnect.encode().body).unwrap();
    assert_eq!(parsed.inventory_stacks().unwrap(), initial);
    assert!(room.world.sell_item(1, grant.instance).is_err());
}

#[tokio::test]
async fn infusion_transactions_split_the_real_bonus_between_level_and_consume() {
    use halcyon_protocol::AttributeChange;
    let reim_seat = 5;
    for (seat, kind, level, indices, observed, total) in [
        // ff8a37e1 #13528 and b98d3255 #25783. The actor and effect are
        // allocated locally, the value and the last three fields are fixed.
        (
            0,
            BasicItem::CrystalInfusion,
            5,
            [5, 25, 7, 8],
            0x412e_8ba3u32,
            [40.90909, 0.10227273, 13.636364, 13.636364],
        ),
        (
            0,
            BasicItem::WeaponInfusion,
            7,
            [4, 15, 7, 8],
            0x412e_8ba3u32,
            [30.90909, 0.2590909, 15.454546, 15.454546],
        ),
        (
            reim_seat,
            BasicItem::CrystalInfusion,
            9,
            [5, 25, 7, 8],
            0x41ae_8ba3u32,
            [51.81818, 0.12954546, 17.272728, 17.272728],
        ),
    ] {
        let (rooms, id) = aral_room();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let world = &mut room.world;
        // 8033dd36 #43492..43507. Reim consumes the item from the last
        // seat. In particular the armor modifiers belong to the effect.
        if seat == reim_seat {
            world.entities[seat].type_id = halcyon_data::EntityTemplate::Reim.as_raw();
        }
        let actor = world.entities[seat].id;
        world.entities.set_level(seat, level);
        world.entities.set_gold(seat, 50_000);
        let item = world.purchase(actor, kind).unwrap().granted;
        world
            .command(
                actor,
                halcyon_sim::Command::ConsumeInfusion {
                    instance: item.instance,
                },
            )
            .unwrap();
        let events = world.step();
        let (apply, effect) = events
            .iter()
            .find_map(|e| match *e {
                Event::Item(ItemEvent::InfusionApplied { effect, .. }) => Some((e, effect)),
                _ => None,
            })
            .unwrap();
        let pos = events.iter().position(|e| e == apply).unwrap();
        let (_, batch) = transaction(world, &events[..pos], apply).unwrap();
        assert_eq!(batch.len(), 17);
        assert!(batch[0].is(Opcode::RequestActivateItemSelf));
        let batch = &batch[1..];
        assert!(batch[0].is(Opcode::ItemActivated));
        assert!(batch[1].is(Opcode::ApplyBuffCompact));
        assert!(batch[15].is(Opcode::ConsumeItem));
        if seat == reim_seat {
            let expected = [
                0x41ae_8ba3,
                0x3d5f_6b0f,
                0x40e8_ba2f,
                0x40e8_ba2f,
                0x41da_2e8c,
                0x3d8b_a2e9,
                0x4111_745d,
                0x4111_745d,
                0x402e_8ba3,
                0x3bdf_6b0f,
                0x3f68_ba2f,
                0x3f68_ba2f,
            ];
            for (message, bits) in batch[3..15].iter().zip(expected) {
                let attr = AttributeChange::read_exact_or_padded(&message.body).unwrap();
                assert_eq!(attr.actor, 1505);
                assert_eq!(attr.value.to_bits(), bits);
                assert_eq!(&message.body[4..8], &batch[1].body[10..14]);
            }
        }
        assert_eq!(
            &batch[3].body[8..15],
            &[observed.to_be_bytes().as_slice(), &[indices[0], 1, 0]].concat()
        );
        let mut sum = [0.; 4];
        let mut observe = |messages: &[Message]| {
            for (index, m) in messages.iter().enumerate() {
                assert!(m.is(Opcode::ModifyActorAttribute));
                let attr = AttributeChange::read_exact_or_padded(&m.body).unwrap();
                assert_eq!(attr.source, effect + 1499);
                assert_eq!(attr.index, indices[index % 4]);
                sum[index % 4] += attr.value;
            }
            sum
        };
        let applied = observe(&batch[3..15]);
        for (actual, want) in applied.into_iter().zip(total) {
            assert!((actual - want).abs() < 1e-4);
        }
        let mut view = tower_aggro::View::default();
        let mut late = tower_aggro::View::default();
        assert!(witnessed(&mut view, apply));
        world.tick = 150 * halcyon_sim::TICK_HZ;
        let expiry = world.step();
        let mut refund = Vec::new();
        for event in &expiry {
            if matches!(event, Event::Item(ItemEvent::InfusionModifiers { .. })) {
                assert!(witnessed(&mut view, event));
                assert!(!witnessed(&mut late, event));
                refund.extend(transaction(world, &expiry, event).unwrap().1);
            }
        }
        assert_eq!(refund.len(), 8);
        assert!(observe(&refund).into_iter().all(|n| n.abs() < 1e-4));
    }
}

#[tokio::test]
async fn hidden_infusion_removes_only_a_granted_handle_without_revealing_the_cast() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    room.seats[0].peers[1] = Some(crate::Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: tokio::sync::watch::channel(false).0,
    });
    room.phase(crate::RoomPhase::Running);
    let team = room.world.entities[0].team;
    let index = (1..6)
        .find(|&i| room.world.entities[i].team != team)
        .unwrap();
    let actor = room.world.entities[index].id;
    room.visible[usize::from(team)].remove(&actor);
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(index),
        &room.picks,
        None,
    );
    spawn.slot = 16;
    room.scene_views[0].declarations(&[spawn.encode()]);
    room.world.entities.set_gold(index, 50_000);
    let receipt = room
        .world
        .purchase(actor, BasicItem::CrystalInfusion)
        .unwrap();
    let item = receipt.granted.instance;
    let events = [
        Event::Item(ItemEvent::Purchase(receipt.clone())),
        Event::Item(ItemEvent::InfusionApplied {
            on_purchase: false,
            actor,
            item,
            effect: 91,
            refresh_of: None,
            kind: BasicItem::CrystalInfusion,
            level: 8,
            duration_ticks: 150 * halcyon_sim::TICK_HZ,
        }),
    ];
    let pending = room.publish_aral_items(&events);
    assert!(rx.try_recv().is_err());
    // A previously declared hidden actor still receives the purchase path.
    let mut frame = SeatTickFrame::default();
    let updates = &mut frame.phase1_declare_aoi;
    messages::append_purchase(updates, &room.world, &receipt, true);
    room.scene_views[0].mirror.observe_batch(updates, 0);
    pending.append(&mut room, std::slice::from_mut(&mut frame));
    let messages = frame.into_combined();
    let order: Vec<_> = messages
        .iter()
        .filter_map(|m| m.known_opcode())
        .filter(|op| {
            matches!(
                op,
                Opcode::ItemGrant | Opcode::ItemActivated | Opcode::ConsumeItem
            )
        })
        .collect();
    assert_eq!(order, [Opcode::ItemGrant, Opcode::ConsumeItem]);
    let removed = messages.iter().find(|m| m.is(Opcode::ConsumeItem)).unwrap();
    assert_eq!(&removed.body[4..8], item.to_be_bytes());
    assert_eq!(&removed.body[8..10], [0, 1]);
    assert!(room.scene_views[0].infusion_effects[index].active.is_none());
    assert!(
        !room.scene_views[0]
            .mirror
            .get(actor)
            .unwrap()
            .inventory_instances
            .contains_key(&item)
    );
    let pending = room.publish_aral_items(&events[1..]);
    let mut frame = SeatTickFrame::default();
    pending.append(&mut room, std::slice::from_mut(&mut frame));
    assert!(frame.into_combined().is_empty());
}

#[tokio::test]
async fn aral_purchase_precedes_same_tick_reflex_with_one_barrier() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    room.seats[0].peers[1] = Some(crate::Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: tokio::sync::watch::channel(false).0,
    });
    room.phase(crate::RoomPhase::Running);
    let team = room.world.entities[0].team as usize;
    room.visible[team].insert(1);
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        None,
    );
    spawn.slot = 16;
    room.scene_views[0].declarations(&[spawn.encode()]);
    room.world.entities.set_gold(0, 50_000);
    let receipt = room.world.purchase(1, BasicItem::ReflexBlock).unwrap();
    let item = receipt.granted.instance;
    let events = [
        Event::Item(ItemEvent::Purchase(receipt)),
        Event::Item(ItemEvent::ReflexActivated {
            actor: 1,
            item,
            first_effect: 91,
            barrier: 100.,
        }),
    ];
    room.world.entities.set_shield_state(
        0,
        halcyon_sim::ActorShieldState {
            barrier: 100.,
            fortified_health: 0.,
        },
    );
    let pending = room.publish_aral_items(&events);
    assert!(rx.try_recv().is_err());
    let mut delta = halcyon_sim::ActorDeltaBatch::default();
    delta.shield_changed.push(1);
    let mut frames = room.build_replication_frames(&events, &delta, &[vec![], vec![]], &[], &[]);
    pending.append(&mut room, &mut frames);
    let messages = frames.remove(0).into_combined();
    let order: Vec<_> = messages
        .iter()
        .filter_map(|m| m.known_opcode())
        .filter(|op| matches!(op, Opcode::ItemGrant | Opcode::ItemActivated))
        .collect();
    assert_eq!(order, [Opcode::ItemGrant, Opcode::ItemActivated]);
    let barriers: Vec<_> = messages
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| r.index == ActorResource::Barrier.raw())
        .map(|r| (r.set_mode, r.value))
        .collect();
    assert_eq!(barriers, [(0, 100.)]);
}

#[tokio::test]
async fn publish_aral_items_delivers_ch1_sales_reflex_infusions_and_cooldowns() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<_> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: "5v5_pvp_casual".into(),
            players,
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let mut rx0 = {
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        room.seats[0].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        rx
    };
    let mut rx1 = {
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        room.seats[1].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 2,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        rx
    };
    let mut rx6 = {
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        room.seats[6].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 3,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        rx
    };
    room.phase(crate::RoomPhase::Running);
    let ally0_id = room.world.entities[0].id;
    let ally1_id = room.world.entities[1].id;
    let seat7_id = room.world.entities[6].id;
    for visible in &mut room.visible {
        visible.insert(ally0_id);
        visible.insert(ally1_id);
        visible.insert(seat7_id);
    }
    for seat_idx in [0usize, 1, 6] {
        room.world.entities.set_gold(seat_idx, 50_000);
    }
    let inf = room
        .world
        .purchase(ally0_id, BasicItem::WeaponInfusion)
        .unwrap()
        .granted;
    let blade = room
        .world
        .purchase(ally0_id, BasicItem::WeaponBlade)
        .unwrap()
        .granted;
    let aegis_seat7 = room
        .world
        .purchase(seat7_id, BasicItem::Aegis)
        .unwrap()
        .granted;

    // Direct sell helper rejects wrong wire actor and sells cleanly for the owner.
    assert!(sell(&mut room, 0, u32::from(wire_id(ally1_id)), blade.instance).is_empty());
    let sold_batch = sell(&mut room, 0, u32::from(wire_id(ally0_id)), blade.instance);
    assert_eq!(sold_batch[0].opcode, Opcode::SellItem as u16);

    room.world
        .command(
            ally0_id,
            halcyon_sim::Command::ConsumeInfusion {
                instance: inf.instance,
            },
        )
        .unwrap();
    room.world
        .command(
            seat7_id,
            halcyon_sim::Command::ActivateItem {
                instance: aegis_seat7.instance,
                target: halcyon_sim::ItemTarget::SelfCast,
            },
        )
        .unwrap();
    let events = vec![
        Event::Item(ItemEvent::ItemCooldownUpdated {
            actor: ally0_id,
            key: 0xdb16_1949,
            remaining_seconds: 6.0,
        }),
        Event::Item(ItemEvent::ItemSold(halcyon_sim::ItemSale {
            actor: ally0_id,
            sold: blade,
            refund: 150,
            balance: 49_850,
            balance_remainder_96ths: None,
            removed_power_stacks: None,
            retained: None,
        })),
        Event::Item(ItemEvent::InfusionApplied {
            on_purchase: false,
            actor: ally0_id,
            item: inf.instance,
            effect: 90,
            refresh_of: None,
            kind: BasicItem::WeaponInfusion,
            level: 1,
            duration_ticks: 150 * halcyon_sim::TICK_HZ,
        }),
        Event::Item(ItemEvent::ReflexActivated {
            actor: seat7_id,
            item: aegis_seat7.instance,
            first_effect: 91,
            barrier: 100.0,
        }),
    ];
    room.publish_aral_items(&events);

    let drain = |rx: &mut tokio::sync::mpsc::Receiver<transport::Delivery>| -> Vec<u16> {
        let mut ops = Vec::new();
        while let Ok(delivery) = rx.try_recv() {
            ops.extend(delivery.messages().iter().map(|m| m.opcode));
        }
        ops
    };
    let ops0 = drain(&mut rx0);
    let ops1 = drain(&mut rx1);
    let ops6 = drain(&mut rx6);
    assert!(ops0.contains(&(Opcode::ModifyCooldown as u16)));
    assert!(ops0.contains(&(Opcode::ConsumeItem as u16)));
    assert!(!ops0.contains(&(Opcode::SellItem as u16)));
    assert!(ops1.contains(&(Opcode::SellItem as u16)));
    assert!(ops1.contains(&(Opcode::ApplyBuffCompact as u16)));
    assert!(ops6.contains(&(Opcode::ItemActivated as u16)));
    assert!(ops6.contains(&(Opcode::ApplyBuffCompact as u16)));
}

/// `ff8a37e1` rows 83264..83268, recorded by a teammate of the seller.
#[tokio::test]
async fn human_sale_reaches_teammate_opponent_and_observer() {
    use halcyon_protocol::AttributeChange;
    use tokio::sync::{mpsc, watch};
    const SELLER: usize = 0;
    const OPPONENT: usize = 1;
    const TEAMMATE: usize = 2;
    const COOLDOWN_SPEED: u8 = 25;
    const ENERGY_REGEN: u8 = 3;
    const GOLD: u32 = 1661;
    const HOURGLASS_REFUND: u32 = 125;

    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut observer) = mpsc::channel(64);
    room.observers.get_mut(&grant).unwrap().live = Some(tx);
    let start = crate::modes::aral::opening(&mut room, SELLER, None);
    let mut peers = [SELLER, OPPONENT, TEAMMATE].map(|seat| {
        room.scene_views[seat].declarations(&start);
        let (tx, rx) = mpsc::channel(64);
        room.seats[seat].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        rx
    });
    let seller = room.world.entities[SELLER].id;
    let actor = u32::from(wire_id(seller));
    assert!(room.scene_views[OPPONENT].knows(seller));
    room.world.entities.set_gold(SELLER, 50_000);
    let instance = room
        .world
        .purchase(seller, BasicItem::Hourglass)
        .unwrap()
        .granted
        .instance;
    room.tick();
    room.world.entities.set_gold(SELLER, GOLD);
    for rx in &mut peers {
        while rx.try_recv().is_ok() {}
    }
    while observer.try_recv().is_ok() {}

    let request = ItemAction::Sell {
        actor,
        instance,
        suffix: &[],
    };
    let reply = room
        .receive(SELLER, 1, request.to_message().unwrap())
        .unwrap();

    let opcodes: Vec<_> = reply.iter().filter_map(Message::known_opcode).collect();
    assert_eq!(
        opcodes,
        [
            Opcode::SellItem,
            Opcode::ModifyActorAttribute,
            Opcode::ModifyActorAttribute,
            Opcode::ConsumeItem,
            Opcode::ModifyActorResource,
        ]
    );
    let attributes: Vec<_> = reply
        .iter()
        .filter_map(AttributeChange::read)
        .map(|change| (change.actor, change.index, change.value))
        .collect();
    assert_eq!(
        attributes,
        [
            (actor, COOLDOWN_SPEED, -0.075),
            (actor, ENERGY_REGEN, -0.25)
        ]
    );
    let gold = ResourceChange::read(&reply[4]).unwrap();
    assert_eq!(gold.resource(), ActorResource::SpendableGold);
    assert_eq!(gold.value.trunc(), (GOLD + HOURGLASS_REFUND) as f32);

    let [own, opponent, teammate] = &mut peers;
    assert!(own.try_recv().is_err(), "the seller is answered directly");
    for rx in [opponent, teammate] {
        assert_eq!(rx.try_recv().unwrap().messages(), reply.as_slice());
        assert!(rx.try_recv().is_err(), "one sale is sent once");
    }
    assert_eq!(observer.try_recv().unwrap(), reply);
    assert!(observer.try_recv().is_err());

    // The simulation also queues this sale for the next tick.
    room.tick();
    let resold = |messages: &[Message]| messages.iter().any(|m| m.is(Opcode::SellItem));
    for rx in &mut peers {
        while let Ok(delivery) = rx.try_recv() {
            assert!(!resold(delivery.messages()), "one sale is sent once");
        }
    }
    while let Ok(messages) = observer.try_recv() {
        assert!(!resold(&messages), "one sale is observed once");
    }
}

#[tokio::test]
async fn overlapping_crucible_emits_zero_extra_barrier_delta() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let ally_a = room.world.entities[0].id;
    let team = room.world.entities[0].team;
    let ally_b_idx = (1..6)
        .find(|&idx| room.world.entities[idx].team == team)
        .unwrap();
    let ally_b = room.world.entities[ally_b_idx].id;
    let pos = room.world.entities.position(0);
    room.world.entities.set_position(ally_b_idx, pos);
    room.world.entities.set_gold(0, 50_000);
    room.world.entities.set_gold(ally_b_idx, 50_000);
    let item_a = room
        .world
        .purchase(ally_a, BasicItem::Crucible)
        .unwrap()
        .granted
        .instance;
    let item_b = room
        .world
        .purchase(ally_b, BasicItem::Crucible)
        .unwrap()
        .granted
        .instance;
    room.world.step();

    room.world
        .command(
            ally_a,
            halcyon_sim::Command::ActivateItem {
                instance: item_a,
                target: halcyon_sim::ItemTarget::SelfCast,
            },
        )
        .unwrap();
    let first_events = room.world.step();
    let first_crucible: Vec<_> = first_events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Item(ItemEvent::TeamEffect {
                    target,
                    effect: TeamItemEffect::Crucible { barrier, .. },
                    ..
                }) if *target == ally_a && *barrier > 0.0
            )
        })
        .collect();
    assert_eq!(first_crucible.len(), 1);

    // Activate teammate's Crucible on the next tick while the first barrier is still full:
    // barrier_delta must be 0.0 and transaction() must emit no 0x041D Barrier change.
    room.world
        .command(
            ally_b,
            halcyon_sim::Command::ActivateItem {
                instance: item_b,
                target: halcyon_sim::ItemTarget::SelfCast,
            },
        )
        .unwrap();
    let second_events = room.world.step();
    let second_pos = second_events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::Item(ItemEvent::TeamEffect {
                    target,
                    effect: TeamItemEffect::Crucible { .. },
                    ..
                }) if *target == ally_a
            )
        })
        .expect("overlapping Crucible emits TeamEffect for ally_a");
    let Event::Item(ItemEvent::TeamEffect {
        effect: TeamItemEffect::Crucible { barrier, .. },
        ..
    }) = second_events[second_pos]
    else {
        unreachable!();
    };
    assert_eq!(
        barrier, 0.0,
        "overlapping Crucible must report net zero barrier delta"
    );
    let (_, batch) = transaction(
        &room.world,
        &second_events[..second_pos],
        &second_events[second_pos],
    )
    .unwrap();
    assert!(
        !batch
            .iter()
            .any(|m| ResourceChange::read(m)
                .is_some_and(|r| r.index == ActorResource::Barrier.raw())),
        "overlapping Crucible must not emit a duplicate 0x041D Barrier delta: {batch:?}"
    );
}
