//! Original S->C receipts and instant activations. Only the dynamically
//! allocated buff handles depend on unrelated actions outside the excerpts.
use super::*;
use crate::modes::aral::fixtures::indexed;
use halcyon_protocol::{AttributeChange, BuffDefinition, Fields, LiveFields};
use halcyon_sim::{CombatEvent, Command, ItemTarget, TICK_HZ};
use std::collections::{BTreeMap, VecDeque};

#[tokio::test]
async fn single_use_flare_keeps_the_requested_zero_or_fractional_height() {
    use halcyon_protocol::ProjectileAction;
    let rows = indexed(include_str!("fixtures/flare_heights.tsv")).collect::<Vec<_>>();
    for group in rows.chunk_by(|a, b| a.0 == b.0) {
        let [
            (_, _, request),
            (_, _, activation),
            (_, _, fire),
            (_, _, consume),
        ] = group
        else {
            panic!("incomplete flare trace")
        };
        let Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor, instance, ..
        })) = activation.fields().unwrap()
        else {
            panic!()
        };
        let Fields::Live(LiveFields::Item(ItemAction::VectorRequest { vector_bits, .. })) =
            request.fields().unwrap()
        else {
            panic!()
        };
        let [x, _, y] = vector_bits.map(f32::from_bits);
        let id = actor - u32::from(wire_id(0));
        let seat = (id - 1) as usize;
        let (rooms, key) = aral_room();
        let shared = rooms.room(key).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        let team = room.world.entities[seat].team;
        let ally = (0..6)
            .find(|&i| i != seat && room.world.entities[i].team == team)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        room.seats[ally].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        room.visible[usize::from(team)].insert(id);
        room.world.entities.set_gold(seat, 10_000);
        for _ in 0..2 {
            room.world.purchase(id, BasicItem::WeaponBlade).unwrap();
        }
        assert_eq!(
            room.world
                .purchase(id, BasicItem::Flare)
                .unwrap()
                .granted
                .instance,
            instance
        );
        room.world
            .entities
            .set_position(seat, halcyon_sim::Position { x, y });
        room.receive(seat, 1, request.clone()).unwrap();
        let events = room.world.step();
        room.publish_aral_items(&events);
        let mut batch = rx.try_recv().unwrap().into_records();
        batch.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(batch.len(), 4);
        assert_eq!(
            (&batch[0], &batch[1], &batch[3]),
            (request, activation, consume)
        );
        let Fields::Projectile(ProjectileAction::FirePoint(mut shot)) = batch[2].fields().unwrap()
        else {
            panic!()
        };
        let Fields::Projectile(ProjectileAction::FirePoint(expected)) = fire.fields().unwrap()
        else {
            panic!()
        };
        assert_eq!(shot.values[1].to_bits(), vector_bits[1]);
        shot.projectile = expected.projectile;
        assert_eq!(shot, expected);
        assert!(room.seats[seat].placement_requests.is_empty());
    }
}

#[tokio::test]
async fn native_vectors_relay_aim_but_activate_and_fire_at_the_clamped_point() {
    use halcyon_protocol::ProjectileAction;
    use halcyon_sim::Position;

    let rows: Vec<_> = indexed(include_str!("fixtures/clamped_placements.tsv")).collect();
    for group in rows.chunk_by(|a, b| a.0 == b.0) {
        let sample = |op| &group.iter().find(|r| r.2.is(op)).unwrap().2;
        let Fields::Position { entity, x, y } = sample(Opcode::MoveToCorrection).fields().unwrap()
        else {
            panic!()
        };
        let request = sample(Opcode::RequestActivateItemPoint);
        let Fields::Live(LiveFields::Item(ItemAction::VectorRequest {
            argument: instance,
            vector_bits,
            ..
        })) = request.fields().unwrap()
        else {
            panic!()
        };
        let id = u32::from(entity - wire_id(0));
        let seat = (id - 1) as usize;
        let (rooms, key) = aral_room();
        let shared = rooms.room(key).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        room.seats[0].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        let team = room.world.entities[seat].team;
        assert_eq!(room.world.entities[0].team, team);
        room.visible[usize::from(team)].insert(id);
        let gun = group[0].0 == 1;
        if gun {
            room.world.entities.set_gold(seat, 10_000);
            room.world.purchase(id, BasicItem::WeaponBlade).unwrap();
            assert_eq!(
                room.world
                    .purchase(id, BasicItem::Flaregun)
                    .unwrap()
                    .granted
                    .instance,
                instance
            );
        }
        room.world.entities.set_position(seat, Position { x, y });
        let [x, _, y] = vector_bits.map(f32::from_bits);
        let point = Position { x, y };
        let direct = if gun {
            Command::ActivateItem {
                instance,
                target: ItemTarget::Point(point),
            }
        } else {
            Command::DeployVisionTotem { instance, point }
        };
        assert!(room.world.command(id, direct).is_err());
        room.receive(seat, 1, request.clone()).unwrap();
        assert_eq!(room.world.vision_devices().len(), 1);
        let events = room.world.step();
        room.publish_aral_items(&events);
        let mut batch = rx.try_recv().unwrap().into_records();
        batch.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(&batch[0], request);
        let activation = sample(Opcode::ItemActivated);
        if gun {
            assert_eq!(&batch[1], activation);
            let Fields::Projectile(ProjectileAction::FirePoint(mut shot)) =
                batch[2].fields().unwrap()
            else {
                panic!()
            };
            let Fields::Projectile(ProjectileAction::FirePoint(original)) =
                sample(Opcode::FirePointProjectile).fields().unwrap()
            else {
                panic!()
            };
            shot.projectile = original.projectile;
            assert_eq!(shot, original);
        } else {
            // #67427 predates the actual use by 138 ms. Its rounded origin
            // reproduces the 7.5-unit clip within 0.0001 world units.
            let coords = |m: &Message| {
                let Fields::Live(LiveFields::Item(ItemAction::Activation {
                    coordinate_bits, ..
                })) = m.fields().unwrap()
                else {
                    panic!()
                };
                coordinate_bits.map(f32::from_bits)
            };
            for (actual, expected) in coords(&batch[1]).into_iter().zip(coords(activation)) {
                assert!((actual - expected).abs() < 0.0001);
            }
        }
        assert!(room.seats[seat].placement_requests.is_empty());
        assert!(rx.try_recv().is_err());
    }
}

pub(super) struct Equipment {
    pub(super) receipts: VecDeque<(u8, Batch)>,
    pub(super) sales: BTreeMap<(u8, u32, u32), Batch>,
    effects: BTreeMap<(u8, u32, u32), u32>,
    travel: std::collections::BTreeSet<(u8, u32, u32)>,
}

impl Equipment {
    pub(super) fn new() -> Self {
        let rows: Vec<_> = indexed(include_str!("fixtures/equipment.tsv")).collect();
        let receipts: VecDeque<_> = rows
            .chunk_by(|_, next| !next.2.is(Opcode::ModifyActorResource))
            .map(|group| (group[0].0, group.iter().map(|r| r.2.clone()).collect()))
            .collect();
        assert_eq!(receipts.len(), 341);
        let mut sales = BTreeMap::new();
        let rows: Vec<_> = indexed(include_str!("fixtures/equipment_sales.tsv")).collect();
        for group in rows.chunk_by(|_, next| !next.2.is(Opcode::SellItem)) {
            let (game, _, m) = &group[0];
            let Fields::Live(LiveFields::Item(ItemAction::Sell {
                actor, instance, ..
            })) = m.fields().unwrap()
            else {
                panic!()
            };
            sales.insert(
                (*game, actor, instance),
                group.iter().map(|r| r.2.clone()).collect(),
            );
        }
        assert_eq!(sales.len(), 4);
        Self {
            receipts,
            sales,
            effects: BTreeMap::new(),
            travel: Default::default(),
        }
    }

    pub(super) fn check(&mut self, game: u8, actor: u32, handle: u32, batch: &[Message]) {
        let key = (game, actor, handle);
        let mut expected = if batch[0].is(Opcode::SellItem) {
            self.sales.remove(&key).unwrap()
        } else {
            let (expected_game, receipt) = self.receipts.pop_front().unwrap();
            assert_eq!(expected_game, game);
            receipt
        };
        // These archived purchases include their own ItemTravel lifecycle.
        // Our scene owns that controller. Keep every boot-specific row exact.
        expected.retain(|m| {
            if let Ok(Fields::BuffApplication(app)) = m.fields()
                && app.prefix.definition == BuffDefinition::ItemTravel.as_raw()
            {
                self.travel.insert((game, actor, app.prefix.instance));
                return false;
            }
            !m.buff_mutation().is_some_and(|b| {
                b.change == halcyon_protocol::BuffChange::Cancel
                    && self.travel.remove(&(game, actor, b.instance))
            })
        });
        assert_eq!(batch.len(), expected.len(), "{key:?}");
        for (actual, recorded) in batch.iter().zip(&expected) {
            let normalized = match recorded.fields().unwrap() {
                Fields::BuffApplication(mut app) => {
                    let Fields::BuffApplication(local) = actual.fields().unwrap() else {
                        panic!("{key:?} expected equipment effect")
                    };
                    let reference = (game, actor, app.prefix.instance);
                    app.prefix.instance = *self
                        .effects
                        .entry(reference)
                        .or_insert(local.prefix.instance);
                    app.to_message().unwrap()
                }
                _ if recorded.is(Opcode::CancelBuff) => {
                    let mut cancel = recorded.buff_mutation().unwrap();
                    cancel.instance = self.effects[&(game, actor, cancel.instance)];
                    cancel.to_message().unwrap()
                }
                _ if recorded.is(Opcode::ModifyBuffStack) => {
                    let mut stack = recorded.buff_stack().unwrap();
                    stack.instance = self.effects[&(game, actor, stack.instance)];
                    stack.to_message().unwrap()
                }
                _ => recorded.clone(),
            };
            assert_eq!(actual, &normalized, "{key:?}");
        }
    }
}

pub(super) fn ringos_first_critical_hit(world: &mut World, purchase: &[Message]) {
    let rows: Vec<_> = indexed(include_str!("fixtures/minions_foot.tsv")).collect();
    let Fields::BuffApplication(original) = rows[0].2.fields().unwrap() else {
        panic!()
    };
    let Fields::BuffApplication(grant) = purchase.last().unwrap().fields().unwrap() else {
        panic!()
    };
    let mut cancel = rows[1].2.buff_mutation().unwrap();
    assert_eq!(cancel.instance, original.prefix.instance);
    cancel.instance = grant.prefix.instance;
    let impact = halcyon_protocol::ImpactBody::read_body(&rows[2].2.body).unwrap();
    let actor = impact.source - u32::from(wire_id(0));
    let target = impact.target - u32::from(wire_id(0));
    let source = (actor - 1) as usize;
    let victim = (target - 1) as usize;
    let home = world.entities.position(source);
    let original_point = world.entities.position(victim);
    world.entities.set_position(
        victim,
        halcyon_sim::Position {
            x: home.x - 1.,
            y: home.y,
        },
    );
    world.tick = 40 * TICK_HZ;
    world.command(actor, Command::Attack(target)).unwrap();
    let mut projectile = None;
    let mut consumed = false;
    for _ in 0..3 * TICK_HZ {
        let events = world.step();
        for (k, ev) in events.iter().enumerate() {
            match ev {
                Event::Combat(CombatEvent::Attack {
                    source,
                    projectile: shot,
                    ..
                }) if *source == actor => {
                    projectile = *shot;
                    assert!(world.minions_foot_active(actor));
                }
                Event::Item(item @ ItemEvent::MinionsFootConsumed { .. }) => {
                    let (_, mut frames) = equipment::progress(world, item).unwrap();
                    frames.iter_mut().for_each(Message::pad_transport_body);
                    assert_eq!(frames, [cancel.to_message().unwrap()]);
                    assert!(matches!(events[k+1], Event::Combat(CombatEvent::Damage {
                        source, target: victim, projectile: shot, presentation: Some(p), ..
                    }) if actor == source && target == victim && shot == projectile && p.critical));
                    assert!(projectile.is_some());
                    assert!(!world.minions_foot_active(actor));
                    consumed = true;
                }
                _ => {}
            }
        }
        if consumed {
            break;
        }
    }
    assert!(consumed);
    world.command(actor, Command::Stop).unwrap();
    world.entities.set_position(victim, original_point);
    let mut restored = vec![];
    messages::append_inventory(&mut restored, world, world.entities.view(source));
    assert!(
        !restored
            .iter()
            .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(a))
        if a.prefix.definition == BuffDefinition::ItemMinionsFoot.as_raw()))
    );
}

#[test]
fn losing_a_target_keeps_the_first_critical_hit_until_sale_or_upgrade() {
    use halcyon_sim::{Position, ProjectileEnd};

    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world
        .select_hero(5, "Ringo", halcyon_data::GameData::builtin())
        .unwrap();
    world.entities.set_gold(5, 50_000);
    let foot = world.purchase(6, BasicItem::MinionsFoot).unwrap();
    let effect = |world: &World| {
        let mut restored = vec![];
        messages::append_inventory(&mut restored, world, world.entities.view(5));
        restored
            .iter()
            .find_map(|message| match message.fields().unwrap() {
                Fields::BuffApplication(app)
                    if app.prefix.definition == BuffDefinition::ItemMinionsFoot.as_raw() =>
                {
                    Some(app.prefix.instance)
                }
                _ => None,
            })
    };
    let instance = effect(&world).unwrap();
    let home = world.entities.position(5);
    world.entities.set_position(
        2,
        Position {
            x: home.x - 2.,
            y: home.y,
        },
    );
    world.tick = 40 * TICK_HZ;
    world.command(6, Command::Attack(3)).unwrap();
    let launched = (0..3 * TICK_HZ)
        .find_map(|_| {
            world.step().into_iter().find_map(|e| match e {
                Event::Combat(CombatEvent::Attack {
                    source: 6,
                    target: 3,
                    projectile,
                }) => projectile,
                _ => None,
            })
        })
        .unwrap();
    assert_eq!(effect(&world), Some(instance));
    world.apply_true_damage(3, 1_000_000.);
    let missed = (0..3*TICK_HZ).any(|_| {
        let events = world.step();
        assert!(!events.iter().any(|event| matches!(event, Event::Item(ItemEvent::MinionsFootConsumed { actor: 6 }))));
        events.into_iter().any(|event| matches!(event, Event::Combat(CombatEvent::ProjectileEnded { projectile, reason: ProjectileEnd::TargetLost, .. }) if projectile == launched))
    });
    assert!(missed);
    assert_eq!(effect(&world), Some(instance));
    let sale = world.sell_item(6, foot.granted.instance).unwrap();
    assert_eq!(effect(&world), None);
    let cancellation_count = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| m.buff_mutation().is_some_and(|b| b.instance == instance))
            .count()
    };
    let second = world.purchase(6, BasicItem::MinionsFoot).unwrap();
    assert_eq!(
        cancellation_count(&encode_sale(&world, &sale, u32::from(wire_id(6)))),
        1
    );
    let upgrade = world.purchase(6, BasicItem::LuckyStrike).unwrap();
    assert_eq!(upgrade.consumed, [second.granted]);
    let mut batch = vec![];
    messages::append_purchase(&mut batch, &world, &upgrade, true);
    assert_eq!(cancellation_count(&batch), 1);
    assert_eq!(effect(&world), None);
}

#[test]
fn archived_power_stacks_set_absolute_counts_and_add_the_difference_from_the_same_effect() {
    let rows: Vec<_> = indexed(include_str!("fixtures/power_stacks.tsv")).collect();
    assert_eq!(rows.len(), 217 * 2);
    let mut world = World::from_data(19, 6, halcyon_data::GameData::builtin()).unwrap();
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let mut previous = BTreeMap::new();
    let mut counts = [0; 2];
    for pair in rows.as_chunks::<2>().0 {
        let (game, index, row) = &pair[0];
        let mut stack = row.buff_stack().unwrap();
        let mut attribute = AttributeChange::read(&pair[1].2).unwrap();
        assert_eq!(stack.instance, attribute.source);
        let id = stack.target - u32::from(wire_id(0));
        let (kind, buff) = match attribute.index {
            4 => {
                counts[0] += 1;
                (BasicItem::BreakingPoint, BuffDefinition::ItemBreakingPoint)
            }
            5 => {
                counts[1] += 1;
                (
                    BasicItem::DragonsEye,
                    BuffDefinition::ItemDragonsEyeCrystalBonus,
                )
            }
            _ => panic!(),
        };
        let count = u8::try_from(stack.count).unwrap();
        let old = previous
            .insert((*game, id, stack.instance), count)
            .unwrap_or(0);
        let delta = world.item_stack_power(kind, count) - world.item_stack_power(kind, old);
        let mut batch = vec![];
        equipment::append_stacks(&mut batch, &world, id, kind, count, delta);
        batch.iter_mut().for_each(Message::pad_transport_body);
        stack.instance = crate::modes::scene::spawn_stage::periodic_instance(buff, id);
        attribute.source = stack.instance;
        assert_eq!(
            batch,
            [stack.to_message().unwrap(), attribute.message()],
            "{game} #{index}"
        );
    }
    assert_eq!(counts, [102, 115]);
}

#[test]
fn capacity_rejoin_restores_the_maximum_and_the_last_absolute_count_only_once() {
    use crate::transport::recording::is_recordable_message;
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_gold(0, 50_000);
    world.entities.set_level(0, 9);
    let first = world.purchase(1, BasicItem::EveOfHarvest).unwrap();
    let second = world.purchase(1, BasicItem::EveOfHarvest).unwrap();
    assert_eq!(first.initial_vamp_capacity, Some(690));
    world.entities.set_level(0, 10);
    let live = (0..=TICK_HZ)
        .find_map(|_| {
            world.step().into_iter().find_map(|event| {
                let Event::Item(item @ ItemEvent::EquipmentCapacity { .. }) = event else {
                    return None;
                };
                let (actor, mut batch) = equipment::progress(&world, &item).unwrap();
                assert_eq!((actor, batch.len()), (1, 1));
                batch.pop()
            })
        })
        .unwrap();
    assert_eq!(live.buff_stack().unwrap().count, 696);
    let mut grant = vec![];
    messages::append_purchase(&mut grant, &world, &first, true);
    assert_eq!(grant.last().unwrap().buff_stack().unwrap().count, 690);
    let mut restored = vec![];
    messages::append_inventory(&mut restored, &world, world.entities.view(0));
    let meters: Vec<_> = restored
        .iter()
        .filter(|m| m.is(Opcode::ApplyBuffExtended))
        .collect();
    assert_eq!(meters.len(), 1);
    let Fields::BuffApplication(effect) = meters[0].fields().unwrap() else {
        panic!()
    };
    assert_eq!(
        effect.prefix.definition,
        BuffDefinition::ItemEveOfHarvest.as_raw()
    );
    assert_eq!(effect.extras.unwrap().stacks, 800);
    assert_eq!(effect.prefix.instance, live.buff_stack().unwrap().instance);
    assert_eq!(
        restored
            .iter()
            .filter(|m| m.is(Opcode::ModifyBuffStack))
            .collect::<Vec<_>>(),
        [&live]
    );
    assert!(restored.iter().cloned().all(is_recordable_message));
    let keep = world.sell_item(1, first.granted.instance).unwrap();
    let remove = world.sell_item(1, second.granted.instance).unwrap();
    let actor = u32::from(wire_id(1));
    let cancelled = |sale| {
        encode_sale(&world, sale, actor).iter().any(|m| {
            m.buff_mutation()
                .is_some_and(|b| b.instance == effect.prefix.instance)
        })
    };
    assert!(cancelled(&remove));
    assert!(!cancelled(&keep));
    restored.clear();
    messages::append_inventory(&mut restored, &world, world.entities.view(0));
    assert!(restored.is_empty());
}

#[test]
fn stacked_power_persists_through_death_and_rejoin_until_the_last_copy_sells() {
    use halcyon_sim::Position;
    for (kind, index, per_stack) in [
        (BasicItem::BreakingPoint, 4, 5.),
        (BasicItem::DragonsEye, 5, 10.),
    ] {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 50_000);
        let actor = u32::from(wire_id(1));
        let first = world.purchase(1, kind).unwrap().granted;
        let last = world.purchase(1, kind).unwrap().granted;
        let target = (1..6)
            .find(|&i| world.entities[i].team != world.entities[0].team)
            .unwrap();
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world
            .entities
            .set_position(target, Position { x: 1., y: 0. });
        let power = |w: &World| {
            let body = messages::hero_spawn_body(Some(w), w.entities.view(0), &[], None);
            if kind == BasicItem::BreakingPoint {
                body.weapon_power_bonus
            } else {
                body.crystal_power_bonus
            }
        };
        let base = power(&world);
        world
            .command(1, Command::Attack(world.entities[target].id))
            .unwrap();
        let count = (0..5 * TICK_HZ)
            .find_map(|_| {
                world.step().into_iter().find_map(|ev| match ev {
                    Event::Item(ItemEvent::EquipmentStacks {
                        actor: 1,
                        kind: item,
                        count,
                        ..
                    }) if item == kind => Some(count),
                    _ => None,
                })
            })
            .unwrap();
        let bonus = f32::from(count) * per_stack;
        assert_eq!(power(&world), base + bonus);
        world.apply_true_damage(1, 1_000_000.);
        assert_eq!(world.entities.hp(0), 0.);
        assert_eq!(world.item_power_stacks(1, kind), count);
        let mut restored = vec![];
        messages::append_inventory(&mut restored, &world, world.entities.view(0));
        assert_eq!(restored.len(), 3);
        assert!(
            restored
                .iter()
                .cloned()
                .all(crate::transport::recording::is_recordable_message)
        );
        for m in &restored[..2] {
            let Fields::BuffApplication(effect) = m.fields().unwrap() else {
                panic!()
            };
            assert!(crate::modes::scene::hero_passives::persists_through_death(
                effect.prefix
            ));
        }
        let stack = restored[2].buff_stack().unwrap();
        assert_eq!(stack.count, u32::from(count));
        let first_sale = world.sell_item(1, first.instance).unwrap();
        let sale = encode_sale(&world, &first_sale, actor);
        assert!(
            !sale
                .iter()
                .any(|m| m.is(Opcode::CancelBuff) || m.is(Opcode::ModifyBuffStack))
        );
        let last_sale = world.sell_item(1, last.instance).unwrap();
        let sale = encode_sale(&world, &last_sale, actor);
        let cleared = sale[1].buff_stack().unwrap();
        assert_eq!((cleared.instance, cleared.count), (stack.instance, 0));
        let removed = AttributeChange::read(&sale[2]).unwrap();
        assert_eq!(
            (removed.index, removed.source, removed.value),
            (index, stack.instance, -bonus)
        );
        assert_eq!(sale.iter().filter(|m| m.is(Opcode::CancelBuff)).count(), 2);
        assert_eq!(power(&world), 0.);
    }
}

#[test]
fn aral_energy_equipment_adjusts_stamina_regen_and_restores_each_layer_once() {
    use halcyon_sim::ProgressionEvent;
    // ff8a37e1 #57725..34 and b98d3255 #19962..69.
    for (seat, hero, kind, energy, stamina, pulse) in [
        (0, "Idris", BasicItem::EveOfHarvest, 300., 30., 0x3f82_8f5c),
        (
            1,
            "Lance",
            BasicItem::HalcyonChargers,
            250.,
            75.,
            0x402f_1eb8,
        ),
    ] {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(19, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(seat, hero, data).unwrap();
        world.enable_builtin_hero_kits();
        let id = world.entities[seat].id;
        let actor = u32::from(wire_id(id));
        world.entities.set_gold(seat, 50_000);
        assert_eq!(world.actor_secondary_resource(id), Some((100., 100.)));
        let item = world.purchase(id, kind).unwrap().granted;
        assert_eq!(
            world.actor_secondary_resource(id),
            Some((100., 100. + stamina))
        );
        let first = (0..TICK_HZ)
            .find_map(|_| {
                world.step().into_iter().find_map(|e| match e {
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: source,
                        delta,
                        ..
                    }) if id == source => Some(delta),
                    _ => None,
                })
            })
            .unwrap();
        assert_eq!(first.to_bits(), pulse, "{hero}");
        let snapshot =
            messages::hero_spawn_body(Some(&world), world.entities.view(seat), &[], Some(data));
        assert_eq!(
            (snapshot.max_energy, snapshot.max_energy_bonus),
            (0., energy)
        );
        assert_eq!(
            (snapshot.max_alt_energy, snapshot.max_alt_energy_bonus),
            (100., stamina)
        );
        assert_eq!(snapshot.alt_energy, 100. + first);
        let mut restored = vec![];
        messages::append_inventory(&mut restored, &world, world.entities.view(seat));
        assert!(!restored.iter().any(|m| m.is(Opcode::ItemGrant)));
        let stats: Vec<_> = restored
            .iter()
            .filter_map(AttributeChange::read)
            .map(|a| a.index)
            .collect();
        assert_eq!(stats, [3]);
        let sale = world.sell_item(id, item.instance).unwrap();
        assert_eq!(world.actor_secondary_resource(id), Some((100., 100.)));
        let sale = encode_sale(&world, &sale, actor);
        let stats: Vec<_> = sale
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| matches!(a.index, 2 | 43))
            .map(|a| (a.index, a.value))
            .collect();
        assert_eq!(stats, [(2, -energy), (43, -stamina)]);
        restored.clear();
        messages::append_inventory(&mut restored, &world, world.entities.view(seat));
        assert!(restored.is_empty());
    }
}

#[test]
fn archived_instant_items_press_activate_and_start_the_exact_effect_once() {
    let rows: Vec<_> = indexed(include_str!("fixtures/instant_items.tsv")).collect();
    assert_eq!(rows.len(), 37 * 3);
    for group in rows.as_chunks::<3>().0 {
        let (game, index, request) = &group[0];
        let Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor, instance, ..
        })) = group[1].2.fields().unwrap()
        else {
            panic!()
        };
        let Fields::BuffApplication(effect) = group[2].2.fields().unwrap() else {
            panic!()
        };
        let definition = BuffDefinition::from_raw(effect.prefix.definition).unwrap();
        let (kind, seconds) = match definition {
            BuffDefinition::ItemSprintBootsSprint => (BasicItem::SprintBoots, 150),
            BuffDefinition::ItemTravelBootsSprint => (BasicItem::TravelBoots, 90),
            BuffDefinition::ItemHalcyonChargersSprint => (BasicItem::HalcyonChargers, 45),
            BuffDefinition::CrystalInfusion => (BasicItem::CrystalInfusion, 0),
            BuffDefinition::WeaponInfusion => (BasicItem::WeaponInfusion, 0),
            _ => panic!(),
        };
        let id = actor - u32::from(wire_id(0));
        let seat = (id - 1) as usize;
        let mut world = World::from_data(19, 6, halcyon_data::GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(seat, 50_000);
        // Advance the real handle allocator without retaining earlier equipment.
        for _ in 2002..instance {
            let prior = world.purchase(id, BasicItem::WeaponBlade).unwrap();
            world.sell_item(id, prior.granted.instance).unwrap();
        }
        let item = world.purchase(id, kind).unwrap().granted;
        assert_eq!(item.instance, instance);
        let command = match kind {
            BasicItem::SprintBoots => Command::ActivateSprintBoots { instance },
            BasicItem::WeaponInfusion | BasicItem::CrystalInfusion => {
                Command::ConsumeInfusion { instance }
            }
            _ => Command::ActivateItem {
                instance,
                target: ItemTarget::SelfCast,
            },
        };
        world.command(id, command).unwrap();
        assert!(world.command(id, command).is_err());
        let events = world.step();
        let mut actions = events.iter().enumerate().filter_map(|(i, event)| {
            if !matches!(
                event,
                Event::Item(ItemEvent::ItemActivated { .. } | ItemEvent::InfusionApplied { .. })
            ) {
                return None;
            }
            transaction(&world, &events[..i], event)
        });
        let (owner, mut batch) = actions.next().unwrap();
        assert!(actions.next().is_none());
        assert_eq!(owner, id);
        batch.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(&batch[0], request, "{game} #{index}");
        assert_eq!(&batch[1], &group[1].2, "{game} #{index}");
        if seconds == 0 {
            let Fields::BuffApplication(applied) = batch[2].fields().unwrap() else {
                panic!()
            };
            let mut original = effect;
            original.prefix.instance = applied.prefix.instance;
            assert_eq!(applied, original);
            assert!(batch.last().unwrap().is(Opcode::ConsumeItem));
        } else {
            let buffs: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if crate::abilities::hero_wire::sim_buff_to_wire(buff.kind)
                            == Some(definition) =>
                    {
                        Some(buff)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(buffs.len(), 1, "{game} #{index}");
            assert_eq!(
                (buffs[0].target, buffs[0].source, buffs[0].remaining_seconds),
                (id, id, effect.prefix.duration())
            );
            let slots = world.hero_item_wire_slots(seat);
            let slot = slots.iter().find(|s| s.handle == instance).unwrap();
            assert_eq!(
                slot.cooldown_remaining,
                (seconds * TICK_HZ - world.tick) as f32 / TICK_HZ as f32
            );
        }
    }
}
