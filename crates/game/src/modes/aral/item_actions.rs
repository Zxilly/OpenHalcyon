use super::inventory::equipment;
use crate::replication::slots::tower_aggro;
use crate::replication::{Batch, SeatTickFrame, messages, messages::wire_id};
use crate::{Message, Room, transport};
use halcyon_protocol::{ActorResource, ItemAction, ItemActivationMode, ResourceChange};
use halcyon_sim::{BasicItem, Event, World};
use halcyon_sim::{ItemEvent, TeamItemEffect};

pub(crate) fn consume_item(actor: u32, instance: u32) -> Message {
    halcyon_protocol::ConsumeItemBody {
        actor: u32::from(wire_id(actor)),
        instance,
        flags: 1,
    }
    .encode()
}

fn infusion_attributes(event: &Event) -> Option<(u32, Batch)> {
    use halcyon_sim::NativeItemStat::*;
    let Event::Item(ItemEvent::InfusionModifiers {
        actor,
        effect,
        kind,
        values,
        ..
    }) = *event
    else {
        return None;
    };
    let stats = match kind {
        BasicItem::WeaponInfusion => [WeaponPower, AttackSpeed, Armor, Shield],
        BasicItem::CrystalInfusion => [CrystalPower, CooldownSpeed, Armor, Shield],
        _ => return None,
    };
    let source = effect.checked_add(u32::from(wire_id(0)))?;
    let messages = stats
        .into_iter()
        .zip(values)
        .filter(|(_, value)| value.is_finite() && *value != 0.)
        .map(|(stat, value)| {
            halcyon_protocol::AttributeChange {
                actor: u32::from(wire_id(actor)),
                source,
                value,
                index: stat.wire_index(),
                layer: stat.layer(),
                set_mode: 0,
            }
            .message()
        })
        .collect();
    Some((actor, messages))
}

// Grants and rank changes must follow the instance declaration. In particular,
// a purchase and consume in one tick must defer the entire transaction together.
fn transaction(world: &World, preceding: &[Event], event: &Event) -> Option<(u32, Batch)> {
    let (effect, tail) = match *event {
        Event::Item(ItemEvent::InfusionApplied {
            effect,
            on_purchase,
            ..
        }) => (effect, usize::from(!on_purchase)),
        Event::Item(ItemEvent::InfusionLevel { effect, .. }) => (effect, 0),
        Event::Item(ItemEvent::InfusionModifiers { refund: true, .. }) => {
            return infusion_attributes(event);
        }
        Event::Item(ItemEvent::InfusionModifiers { .. }) => return None,
        _ => return action(world, event),
    };
    let (actor, mut batch) = action(world, event)?;
    let insert = batch.len() - tail;
    let count = preceding
        .iter()
        .rev()
        .take_while(|e| {
            matches!(e,
        Event::Item(ItemEvent::InfusionModifiers {actor:a, effect:id, refund:false, ..})
        if (*a,*id)==(actor,effect))
        })
        .count();
    let grants = preceding[preceding.len() - count..]
        .iter()
        .filter_map(infusion_attributes)
        .flat_map(|(_, msgs)| msgs);
    batch.splice(insert..insert, grants);
    Some((actor, batch))
}

/// A flare is a point projectile with no tracked detonation. The projectile
/// carries the caster's slot twice. The flare actor has its own world ID.
fn flare_projectile(device: &halcyon_sim::VisionDevice, point: [f32; 3], slot: u8) -> Message {
    use halcyon_protocol::{ProjectileAction, ProjectileFire};
    const FLARE_PROFILE: u32 = 0x3e32_70a0;
    const FLARE_DEFINITION: u16 = 37;
    ProjectileAction::FirePoint(ProjectileFire {
        projectile: u32::from(wire_id(
            device.flare_launch().map_or(device.id, |(id, _)| id),
        )),
        profile_word: FLARE_PROFILE,
        values: [point[0], point[1], point[2], 0.],
        operand: FLARE_DEFINITION,
        slots: [slot; 2],
        padding: &[],
    })
    .message()
    .expect("fixed Flare projectile")
}

fn deployment(
    device: &halcyon_sim::VisionDevice,
    instance: u32,
    consumed: bool,
    slot: Option<u8>,
    aim: [u32; 3],
) -> Option<(u32, Batch)> {
    let point = [device.point.x.to_bits(), device.point.y.to_bits()];
    let (request, mode, coordinates) = match device.kind {
        halcyon_sim::VisionDeviceKind::ScoutCam | halcyon_sim::VisionDeviceKind::Flare => (
            ItemAction::VectorRequest {
                vector_bits: aim,
                argument: instance,
                suffix: &[],
            },
            ItemActivationMode::Position,
            point,
        ),
        halcyon_sim::VisionDeviceKind::ScoutTrap => (
            ItemAction::Activate {
                instance,
                suffix: &[],
            },
            ItemActivationMode::Untargeted,
            [0, 0],
        ),
    };
    let activation = ItemAction::Activation {
        actor: u32::from(wire_id(device.owner)),
        instance,
        target_word: u32::MAX,
        coordinate_bits: coordinates,
        mode,
        suffix: &[],
    };
    let mut batch = vec![request.to_message().ok()?, activation.to_message().ok()?];
    if device.kind == halcyon_sim::VisionDeviceKind::Flare {
        if let Some(slot) = slot {
            batch.push(flare_projectile(
                device,
                [device.point.x, f32::from_bits(aim[1]), device.point.y],
                slot,
            ));
        }
        if consumed {
            batch.push(consume_item(device.owner, instance));
        }
    }
    // A single-use trap is consumed immediately after its 03F2 and aura,
    // both of which are delivered by the device projector.
    Some((device.owner, batch))
}

/// An instant press and its successful activation are distinct on the
/// witness stream. The initiating player already supplied the first message.
fn instant_activation(actor: u32, instance: u32) -> Option<Batch> {
    let request = ItemAction::Activate {
        instance,
        suffix: &[],
    };
    Some(vec![
        request.to_message().ok()?,
        instant_result(actor, instance)?,
    ])
}

fn instant_result(actor: u32, instance: u32) -> Option<Message> {
    ItemAction::Activation {
        actor: u32::from(wire_id(actor)),
        instance,
        target_word: u32::MAX,
        coordinate_bits: [0, 0],
        mode: ItemActivationMode::Untargeted,
        suffix: &[],
    }
    .to_message()
    .ok()
}

fn team_effect(
    world: &World,
    source: u32,
    target: u32,
    instance: u32,
    effect: TeamItemEffect,
) -> Option<Batch> {
    use crate::replication::slots::point_move;
    use halcyon_protocol::{
        BuffApplication, BuffDefinition, BuffPrefix, ProjectileAction, ProjectileFire,
    };
    const REVEAL_DURATION_BITS: u16 = 0x4066;
    const FOUNTAIN_PROJECTILE: u16 = 36;
    let id = instance.checked_add(u32::from(wire_id(0)))?;
    let recipient = u32::from(wire_id(target));
    let timed = |definition: BuffDefinition, instance: u32, duration_ticks: u64| {
        let mut prefix = BuffPrefix::timed_self(
            recipient,
            instance,
            definition,
            duration_ticks as f32 / halcyon_sim::TICK_HZ as f32,
        );
        prefix.source = u32::from(wire_id(source));
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .ok()
    };
    Some(match effect {
        TeamItemEffect::Reveal => vec![
            BuffApplication {
                prefix: BuffPrefix {
                    target: recipient,
                    source: recipient,
                    duration_bits: REVEAL_DURATION_BITS,
                    instance: id,
                    definition: BuffDefinition::Revealed.as_raw(),
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .ok()?,
        ],
        TeamItemEffect::Fountain { duration_ticks } => vec![timed(
            BuffDefinition::ItemFountainOfRenewal,
            id,
            duration_ticks,
        )?],
        TeamItemEffect::FountainShot => {
            let slot =
                |a| point_move::aral_slot(&world.entities[world.entities.gameplay_index(a)?]);
            let caster = slot(source)?;
            vec![
                ProjectileAction::FireTracked(ProjectileFire {
                    projectile: id,
                    profile_word: halcyon_data::ability_profiles::DEFAULT_MUZZLE_LOCATOR_HASH,
                    values: [0.],
                    operand: FOUNTAIN_PROJECTILE,
                    slots: [caster, caster, slot(target)?],
                    padding: &[],
                })
                .message()?,
            ]
        }
        TeamItemEffect::Crucible {
            barrier,
            duration_ticks,
        } => {
            let mut batch = vec![timed(BuffDefinition::ItemReflexBlock, id, duration_ticks)?];
            if barrier != 0.0 {
                batch.push(
                    ResourceChange {
                        actor: recipient,
                        value: barrier,
                        index: ActorResource::Barrier.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
            batch.push(timed(
                BuffDefinition::BlockDebuffs,
                id.checked_add(1)?,
                duration_ticks,
            )?);
            batch
        }
    })
}

/// The ARAL camera recorded other actors' transactions from either team.
fn action(world: &World, event: &Event) -> Option<(u32, Batch)> {
    match *event {
        Event::Item(ItemEvent::InfusionApplied {
            actor,
            on_purchase,
            item,
            effect,
            refresh_of,
            kind,
            level,
            duration_ticks,
        }) if duration_ticks == 150 * halcyon_sim::TICK_HZ => {
            use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix};
            let definition = match kind {
                BasicItem::WeaponInfusion => BuffDefinition::WeaponInfusion,
                BasicItem::CrystalInfusion => BuffDefinition::CrystalInfusion,
                _ => return None,
            };
            let target = u32::from(wire_id(actor));
            let instance = effect.checked_add(1499)?;
            let application = BuffApplication {
                prefix: BuffPrefix::timed_self(target, instance, definition, 150.),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .ok()?;
            let mut batch = if on_purchase {
                // The 043D receipt already carries the self-targeted 044C.
                Vec::new()
            } else {
                instant_activation(actor, item)?
            };
            batch.push(application);
            if refresh_of.is_none() {
                batch.push(infusion_level(target, instance, level)?);
            }
            if !on_purchase {
                batch.push(consume_item(actor, item));
            }
            Some((actor, batch))
        }
        Event::Item(ItemEvent::InfusionLevel {
            actor,
            effect,
            level,
        }) => Some((
            actor,
            vec![infusion_level(
                u32::from(wire_id(actor)),
                effect.checked_add(1499)?,
                level,
            )?],
        )),
        Event::Item(ItemEvent::InfusionReplaced { actor, effect }) => Some((
            actor,
            vec![
                halcyon_protocol::BuffMutation {
                    target: u32::from(wire_id(actor)),
                    instance: effect.checked_add(1499)?,
                    change: halcyon_protocol::BuffChange::Cancel,
                    padding: &[0; 6],
                }
                .to_message()
                .ok()?,
            ],
        )),
        // Retail ARAL match 4 (`team_items.tsv` #96602/#96605 -> #96871/#96872)
        // emits `0x0446 TimeoutBuff` on `ItemReflexBlock (268)` at natural 1.5s
        // expiry (gated by server timeout-callback bit 7 of `[buff+0x340]` at
        // `libGameKindred.so 0xc66a74..0xc66abc`, independent of `f24=1`;
        // `8033dd36 #45410` ended 77 packets / ~1.0s later at EOF #45487 before
        // its 1.5s timer could elapse).
        Event::Item(ItemEvent::ReflexExpired { actor, effect }) => {
            let m = halcyon_protocol::BuffMutation {
                target: u32::from(wire_id(actor)),
                instance: effect.checked_add(1499)?,
                change: halcyon_protocol::BuffChange::Timeout,
                padding: &[],
            }
            .to_message()
            .ok()?;
            Some((actor, vec![m]))
        }
        // Rise c65272bb #6011 and #23984 are bot activations. The ally
        // receives 044C directly, with no player button to relay.
        Event::Item(ItemEvent::FlaskActivated { actor, instance })
            if world.is_5v5_enabled()
                && world
                    .entities
                    .gameplay_index(actor)
                    .is_some_and(|i| world.entities[i].bot) =>
        {
            Some((actor, vec![instant_result(actor, instance)?]))
        }
        Event::Item(ItemEvent::ReflexActivated {
            actor,
            item: instance,
            ..
        })
        | Event::Item(ItemEvent::FlaskActivated { actor, instance }) => {
            let mut batch = instant_activation(actor, instance)?;
            if let Event::Item(ItemEvent::ReflexActivated {
                first_effect,
                barrier,
                ..
            }) = *event
            {
                batch.extend(team_effect(
                    world,
                    actor,
                    actor,
                    first_effect,
                    TeamItemEffect::Reveal,
                )?);
                batch.extend(team_effect(
                    world,
                    actor,
                    actor,
                    first_effect.checked_add(1)?,
                    TeamItemEffect::Crucible {
                        barrier,
                        duration_ticks: 3 * halcyon_sim::TICK_HZ / 2,
                    },
                )?);
            }
            Some((actor, batch))
        }
        Event::Item(ItemEvent::TeamEffect {
            source,
            target,
            instance,
            effect,
            ..
        }) => Some((
            source,
            team_effect(world, source, target, instance, effect)?,
        )),
        Event::Item(ItemEvent::ItemActivated {
            actor,
            instance,
            kind,
            target,
            ..
        }) if !matches!(
            kind,
            BasicItem::Aegis
                | BasicItem::Flare
                | BasicItem::FlareLoader
                | BasicItem::Flaregun
                | BasicItem::ScoutPak
                | BasicItem::ScoutTuff
                | BasicItem::SuperScout2000
                | BasicItem::Contraption
        ) =>
        {
            let wire_actor = u32::from(wire_id(actor));
            let (request, mode, target_word, coordinate_bits) = match target {
                halcyon_sim::ItemTarget::SelfCast => {
                    return Some((actor, instant_activation(actor, instance)?));
                }
                halcyon_sim::ItemTarget::Entity(tgt) => {
                    let wire_tgt = u32::from(wire_id(tgt));
                    (
                        ItemAction::TargetRequest {
                            arguments: [wire_tgt, instance],
                            suffix: &[],
                        },
                        ItemActivationMode::Target,
                        wire_tgt,
                        [0, 0],
                    )
                }
                halcyon_sim::ItemTarget::Point(point) => {
                    let coords = [point.x.to_bits(), point.y.to_bits()];
                    (
                        ItemAction::VectorRequest {
                            vector_bits: [coords[0], 0, coords[1]],
                            argument: instance,
                            suffix: &[],
                        },
                        ItemActivationMode::Position,
                        u32::MAX,
                        coords,
                    )
                }
            };
            let activation = ItemAction::Activation {
                actor: wire_actor,
                instance,
                target_word,
                coordinate_bits,
                mode,
                suffix: &[],
            };
            Some((
                actor,
                vec![request.to_message().ok()?, activation.to_message().ok()?],
            ))
        }
        Event::Item(ItemEvent::ItemSold(sale)) => {
            let actor = u32::from(wire_id(sale.actor));
            Some((sale.actor, encode_sale(world, &sale, actor)))
        }
        _ => None,
    }
}

fn encode_sale(world: &World, sale: &halcyon_sim::ItemSale, wire_actor: u32) -> Batch {
    let mut batch = vec![
        ItemAction::Sell {
            actor: wire_actor,
            instance: sale.sold.instance,
            suffix: &[],
        }
        .to_message()
        .expect("native sale prefix"),
    ];
    if let Some(stacks) = sale.removed_power_stacks {
        equipment::append_stacks(
            &mut batch,
            world,
            sale.actor,
            sale.sold.kind,
            0,
            -world.item_stack_power(sale.sold.kind, stacks.get()),
        );
    }
    equipment::append(
        &mut batch,
        world,
        sale.actor,
        sale.sold.kind,
        equipment::Change::Sell {
            retained: sale.retained,
        },
    );
    batch.push(
        halcyon_protocol::ConsumeItemBody {
            actor: wire_actor,
            instance: sale.sold.instance,
            flags: 1,
        }
        .encode(),
    );
    batch.push(
        ResourceChange {
            actor: wire_actor,
            value: sale.spendable_balance(),
            index: ActorResource::SpendableGold.raw(),
            set_mode: 1,
            flags: [0, 0],
        }
        .message(),
    );
    batch
}

/// A requested sale that was broadcast before its simulation event.
pub(crate) struct AnnouncedSale {
    actor: u32,
    instance: u32,
    seats: Vec<usize>,
}

pub(crate) fn sell(room: &mut Room, seat: usize, actor: u32, instance: u32) -> Batch {
    let Some(entity) = room.world.entities.get_view(seat) else {
        return Vec::new();
    };
    let entity_id = entity.id;
    if actor != u32::from(wire_id(entity_id)) {
        return Vec::new();
    }
    let Ok(sale) = room.world.sell_item(entity_id, instance) else {
        return Vec::new();
    };
    let seats = room.shop_witnesses(seat);
    room.announced_sales.push(AnnouncedSale {
        actor: entity_id,
        instance,
        seats,
    });
    room.broadcast_shop_transaction(seat, |world, _| encode_sale(world, &sale, actor))
}

/// Raw replay bodies must have the exact supported gameplay prefix and no
/// unrelated trailing data. The player writer has already checked visibility.
pub(crate) fn recordable(message: &Message) -> bool {
    use halcyon_protocol::{Fields, LiveFields};
    let hero = |actor: u32| (1500..=1509).contains(&actor);
    match message.fields() {
        Ok(Fields::Live(LiveFields::Item(ItemAction::Activate { instance, suffix }))) => {
            instance != 0 && suffix.iter().all(|&v| v == 0)
        }
        Ok(Fields::Live(LiveFields::Item(ItemAction::TargetRequest { arguments, suffix }))) => {
            arguments[0] != 0
                && (arguments[1] == u32::MAX || (1500..65535).contains(&arguments[1]))
                && suffix.iter().all(|&v| v == 0)
        }
        Ok(Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor,
            instance,
            target_word: u32::MAX,
            coordinate_bits: [0, 0],
            mode: ItemActivationMode::Untargeted,
            suffix,
        }))) => hero(actor) && instance != 0 && suffix.iter().all(|&v| v == 0),
        Ok(Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor,
            instance,
            target_word,
            coordinate_bits: [0, 0],
            mode: ItemActivationMode::Target,
            suffix,
        }))) => {
            hero(actor)
                && instance != 0
                && (1500..65535).contains(&target_word)
                && suffix.iter().all(|&v| v == 0)
        }
        Ok(Fields::Live(LiveFields::Item(ItemAction::VectorRequest {
            vector_bits: [x, height, z],
            argument,
            suffix,
        }))) => {
            argument != 0
                && f32::from_bits(x).is_finite()
                && f32::from_bits(height).is_finite()
                && f32::from_bits(z).is_finite()
                && suffix.iter().all(|&v| v == 0)
        }
        Ok(Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor,
            instance,
            target_word: u32::MAX,
            coordinate_bits: [x, z],
            mode: ItemActivationMode::Position,
            suffix,
        }))) => {
            hero(actor)
                && instance != 0
                && f32::from_bits(x).is_finite()
                && f32::from_bits(z).is_finite()
                && suffix.iter().all(|&v| v == 0)
        }
        Ok(Fields::Live(LiveFields::Item(ItemAction::Sell {
            actor,
            instance,
            suffix,
        }))) => hero(actor) && instance != 0 && suffix.iter().all(|&v| v == 0),
        _ => false,
    }
}
fn infusion_level(target: u32, instance: u32, level: u8) -> Option<Message> {
    halcyon_protocol::BuffStack {
        target,
        instance,
        count: u32::from(level),
        suffix: &[],
    }
    .to_message()
    .ok()
}
#[derive(Default)]
pub(crate) struct InfusionWitness {
    active: Option<u32>,
    preceding: Option<u32>,
    refunding: Option<u32>,
}
fn witnessed(view: &mut tower_aggro::View, event: &Event) -> bool {
    use tower_aggro::hero_index;
    match *event {
        Event::Item(ItemEvent::TeamEffect {
            source,
            target,
            effect,
            instance,
            ..
        }) => {
            if !view.knows(source) || !view.knows(target) {
                return false;
            }
            if matches!(effect, TeamItemEffect::Crucible { .. }) {
                let Some(index) = hero_index(target) else {
                    return false;
                };
                view.reflex_effects[index] = Some(instance);
            }
            true
        }
        Event::Item(ItemEvent::InfusionApplied {
            actor,
            effect,
            refresh_of,
            ..
        }) => {
            let Some(index) = hero_index(actor) else {
                return false;
            };
            let seen = &mut view.infusion_effects[index];
            seen.refunding = None;
            // A renewal never grants knowledge of a missed initial source.
            if refresh_of.is_none() {
                seen.preceding = seen.active.replace(effect);
            }
            true
        }
        Event::Item(
            ItemEvent::InfusionLevel { actor, effect, .. }
            | ItemEvent::InfusionModifiers { actor, effect, .. },
        ) => {
            let Some(index) = hero_index(actor) else {
                return false;
            };
            let seen = &view.infusion_effects[index];
            seen.active == Some(effect)
                || (seen.refunding == Some(effect)
                    && matches!(
                        event,
                        Event::Item(ItemEvent::InfusionModifiers { refund: true, .. })
                    ))
        }
        Event::Item(ItemEvent::InfusionReplaced { actor, effect }) => {
            let Some(index) = hero_index(actor) else {
                return false;
            };
            let seen = &mut view.infusion_effects[index];
            if seen.preceding == Some(effect) {
                seen.preceding = None;
            } else if seen.active == Some(effect) {
                seen.active = None;
            } else {
                return false;
            }
            // 04 #72859..67. Cancellation precedes both refund groups.
            seen.refunding = Some(effect);
            true
        }
        Event::Item(ItemEvent::ReflexActivated {
            actor,
            first_effect,
            ..
        }) => {
            let Some(index) = hero_index(actor) else {
                return false;
            };
            view.reflex_effects[index] = Some(first_effect + 1);
            true
        }
        Event::Item(ItemEvent::ReflexExpired { actor, effect }) => {
            let Some(index) = hero_index(actor) else {
                return false;
            };
            view.reflex_effects[index]
                .take_if(|active| *active == effect)
                .is_some()
        }
        _ => true,
    }
}
fn activated_on_purchase(events: &[Event], actor: u32, index: usize) -> bool {
    let instance = match events[index] {
        Event::Item(
            ItemEvent::ItemActivated { instance, .. }
            | ItemEvent::TeamEffect { item: instance, .. }
            | ItemEvent::VisionDeployed { instance, .. }
            | ItemEvent::ReflexActivated { item: instance, .. }
            | ItemEvent::InfusionApplied { item: instance, .. },
        ) => instance,
        // A refresh or replacement can follow an automatic purchase.
        // Keep its old-source changes after the newly declared effect.
        Event::Item(
            ItemEvent::InfusionLevel { .. }
            | ItemEvent::InfusionReplaced { .. }
            | ItemEvent::InfusionModifiers { refund: true, .. },
        ) => {
            let Some(item) = events[..index].iter().rev().find_map(|prior| match prior {
                Event::Item(ItemEvent::InfusionApplied {
                    actor: id, item, ..
                }) if *id == actor => Some(*item),
                _ => None,
            }) else {
                return false;
            };
            item
        }
        _ => return false,
    };
    events.iter().any(|e| {
        matches!(e, Event::Item(ItemEvent::Purchase(receipt))
            if receipt.actor == actor && receipt.granted.instance == instance)
    })
}

/// An AI can buy and activate in the same simulation step. Phase 1 already
/// emits the purchase once. Keep the request, 044C and its effects together
/// after that 043D (ff8a37e1 #84585-84586).
#[derive(Default)]
pub(crate) struct AfterPurchases {
    seats: Vec<(usize, Batch)>,
    hidden_consumables: Vec<(usize, u32, u32)>,
    observers: Vec<(uuid::Uuid, Batch)>,
}

impl AfterPurchases {
    pub(crate) fn append(self, room: &mut Room, frames: &mut [SeatTickFrame]) {
        for (seat, batch) in self.seats {
            frames[seat].phase1_declare_aoi.extend(batch);
        }
        // Phase 1 also grants purchases in fog. Remove an actually consumed
        // item only if this seat received its grant. Never reveal the
        // hidden cast or create a witness for later effect updates.
        for (seat, actor, item) in self.hidden_consumables {
            let mirror = &mut room.scene_views[seat].mirror;
            if mirror
                .get(actor)
                .is_some_and(|owner| owner.inventory_instances.contains_key(&item))
            {
                let remove = consume_item(actor, item);
                mirror.observe_sent(&remove, room.world.tick);
                frames[seat].phase1_declare_aoi.push(remove);
            }
        }
        room.publish_deferred_items(self.observers);
    }
}

impl Room {
    pub(crate) fn publish_aral_items(&mut self, events: &[Event]) -> AfterPurchases {
        let mut pending = AfterPurchases::default();
        let mut announced = std::mem::take(&mut self.announced_sales);
        for (index, event) in events.iter().enumerate() {
            if let Event::Item(ItemEvent::ItemCooldownUpdated {
                actor,
                key,
                remaining_seconds,
            }) = *event
            {
                if self.world.is_5v5_enabled()
                    && key == halcyon_sim::STORMGUARD_COOLDOWN_KEY
                    && crate::abilities::hero_wire::has_stormguard_hit(events, actor)
                {
                    // The Rise hit projector already routes this to the owner's seat.
                    continue;
                }
                let msg = Message::cooldown_adjustment(
                    u32::from(wire_id(actor)),
                    key,
                    remaining_seconds,
                    halcyon_protocol::CooldownMode::Set,
                );
                for (seat, viewer) in self.seats.iter().zip(&self.world.entities) {
                    let ready = seat.scene_events_ready();
                    if viewer.id == actor
                        && ready
                        && let Some(peer) = seat.gameplay_peer()
                    {
                        peer.send(transport::Delivery::Private(vec![msg.clone()]));
                    }
                }
                continue;
            }
            // Every witnessed ARAL Flask starts with 044C, 043E, then
            // the barrier. Observers receive combat before hero casts,
            // so declare this timed effect in the item stream itself.
            let result = if self.legacy_aral()
                && let Event::Combat(halcyon_sim::CombatEvent::BuffApplied { buff, .. }) = event
                && buff.kind == halcyon_sim::SimBuffKind::HealingFlask
            {
                let mut batch = Vec::new();
                crate::replication::mirror::encode_active_sim_buff(buff, &mut batch);
                Some((buff.target, batch))
            } else if let Event::Item(ItemEvent::VisionDeployed {
                device,
                instance,
                consumed,
            }) = *event
            {
                let Some(owner) = self.world.entities.gameplay_index(device.owner) else {
                    continue;
                };
                let aim = self
                    .seats
                    .get(owner)
                    .and_then(|seat| {
                        seat.placement_requests
                            .iter()
                            .find(|(id, _)| *id == device.id)
                    })
                    .map_or_else(
                        || {
                            // b98d3255: bots place at height zero. Room actions from
                            // players can also supply only the horizontal coordinates.
                            let point = if self.world.entities[owner].bot {
                                [device.point.x, 0., device.point.y]
                            } else {
                                messages::movement_point(&self.world, device.point)
                            };
                            point.map(f32::to_bits)
                        },
                        |(_, aim)| *aim,
                    );
                deployment(
                    &device,
                    instance,
                    consumed,
                    self.hero_slot(&self.world.entities[owner]),
                    aim,
                )
            } else {
                transaction(&self.world, &events[..index], event)
            };
            let Some((id, batch)) = result else { continue };
            let Some(entity) = self.world.entities.iter_views().find(|e| e.id == id) else {
                continue;
            };
            if matches!(event, Event::Item(ItemEvent::ReflexExpired { .. })) && entity.hp() <= 0. {
                continue;
            }
            let is_sale = matches!(event, Event::Item(ItemEvent::ItemSold(_)));
            // A requested sale already reached these seats and every observer.
            let sent = match event {
                Event::Item(ItemEvent::ItemSold(sale)) => announced
                    .iter()
                    .position(|a| (a.actor, a.instance) == (sale.actor, sale.sold.instance))
                    .map(|pos| announced.remove(pos)),
                _ => None,
            };
            let legacy_aral = self.legacy_aral();
            let defer = legacy_aral && activated_on_purchase(events, id, index);
            for (i, (seat, viewer)) in self.seats.iter().zip(&self.world.entities).enumerate() {
                if sent.as_ref().is_some_and(|sale| sale.seats.contains(&i)) {
                    continue;
                }
                let team = viewer.team;
                let ch1 = seat.peers[1].is_some();
                let declared = self.scene_views[i].knows(id);
                let stream_ready = ch1 || (seat.control_events_ready() && declared);
                // Refund only a previously witnessed effect, even if its
                // original duration ends while the owner is out of sight.
                let visible_ok = (declared
                    && matches!(
                        event,
                        Event::Item(ItemEvent::InfusionModifiers { refund: true, .. })
                    ))
                    // A sale must remove the same handle from the scoreboard,
                    // including for opponents who cannot see the shop.
                    || (is_sale && (declared || (!legacy_aral && ch1)))
                    || (self.visible[usize::from(team)].contains(&id)
                        && self.world.visible(team, &entity));
                if let Event::Item(ItemEvent::TeamEffect { target, .. }) = *event
                    && target != id
                    && (!self.visible[usize::from(team)].contains(&target)
                        || !self
                            .world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|idx| {
                                self.world.visible(team, &self.world.entities.view(idx))
                            }))
                {
                    continue;
                }
                let hidden_placement = matches!(event, Event::Item(ItemEvent::VisionDeployed {device, ..})
                    if team != device.team && !self.world.sees_position(team, device.point));
                if legacy_aral
                    && stream_ready
                    && declared
                    && (!visible_ok || hidden_placement)
                    && seat.gameplay_peer().is_some()
                    && let Event::Item(
                        ItemEvent::InfusionApplied {
                            item,
                            on_purchase: false,
                            ..
                        }
                        | ItemEvent::VisionDeployed {
                            instance: item,
                            consumed: true,
                            ..
                        },
                    ) = *event
                {
                    pending.hidden_consumables.push((i, id, item));
                }
                let deployed_device =
                    matches!(event, Event::Item(ItemEvent::VisionDeployed { .. }));
                if hidden_placement
                    || (viewer.id == id
                        && !deployed_device
                        && !matches!(
                            event,
                            Event::Combat(halcyon_sim::CombatEvent::BuffApplied { .. })
                                | Event::Item(ItemEvent::ReflexActivated { .. })
                                | Event::Item(ItemEvent::ReflexExpired { .. })
                                | Event::Item(ItemEvent::InfusionApplied { .. })
                                | Event::Item(ItemEvent::InfusionReplaced { .. })
                                | Event::Item(ItemEvent::InfusionLevel { .. })
                                | Event::Item(ItemEvent::InfusionModifiers { .. })
                                | Event::Item(ItemEvent::TeamEffect { .. })
                                | Event::Item(ItemEvent::ItemActivated { .. })
                        ))
                    || !stream_ready
                    || !visible_ok
                {
                    continue;
                }
                if let Some(peer) = seat.gameplay_peer()
                    && witnessed(&mut self.scene_views[i], event)
                {
                    // The initiating client already sent its button press.
                    let start = usize::from(
                        viewer.id == id
                            && matches!(
                                batch.first().and_then(Message::known_opcode),
                                Some(
                                    crate::Opcode::RequestActivateItemSelf
                                        | crate::Opcode::RequestActivateItemTarget
                                        | crate::Opcode::RequestActivateItemPoint
                                )
                            ),
                    );
                    let slice = &batch[start..];
                    // Keep the original witness and mirror update before frame
                    // assembly so a Reflex barrier cannot be credited twice.
                    self.scene_views[i]
                        .mirror
                        .observe_batch(slice, self.world.tick);
                    if defer {
                        pending.seats.push((i, slice.to_vec()));
                    } else {
                        peer.send(transport::Delivery::Private(slice.to_vec()));
                    }
                }
            }
            if sent.is_some() {
                continue;
            }
            self.publish_observer_item(
                id,
                &batch,
                defer.then_some(&mut pending.observers),
                |view| witnessed(view, event),
            );
        }
        for seat in &mut self.seats {
            seat.placement_requests.clear();
        }
        pending
    }
}

#[cfg(test)]
#[path = "item_actions_tests.rs"]
mod tests;
