use crate::replication::slots::tower_aggro;
use crate::replication::{Batch, SeatTickFrame, messages, messages::wire_id};
use crate::{Message, Room, transport};
use halcyon_protocol::{ActorResource, ItemAction, ItemActivationMode, ResourceChange};
use halcyon_sim::ItemEvent;
use halcyon_sim::{BasicItem, Event, World};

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
        projectile: u32::from(wire_id(device.id)),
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
    height: f32,
) -> Option<(u32, Batch)> {
    let point = [device.point.x.to_bits(), device.point.y.to_bits()];
    let (request, mode, coordinates) = match device.kind {
        halcyon_sim::VisionDeviceKind::ScoutCam | halcyon_sim::VisionDeviceKind::Flare => (
            ItemAction::VectorRequest {
                vector_bits: [point[0], height.to_bits(), point[1]],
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
                [device.point.x, height, device.point.y],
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

/// The ARAL camera recorded other actors' transactions from either team.
fn action(world: &World, event: &Event) -> Option<(u32, Batch)> {
    match *event {
        Event::Item(ItemEvent::InfusionApplied {
            actor,
            on_purchase,
            item,
            effect,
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
            let level = infusion_level(target, instance, level)?;
            if on_purchase {
                // The 043D receipt already carries the self-targeted 044C.
                return Some((actor, vec![application, level]));
            }
            let active = ItemAction::Activation {
                actor: target,
                instance: item,
                target_word: u32::MAX,
                coordinate_bits: [0, 0],
                mode: ItemActivationMode::Untargeted,
                suffix: &[],
            }
            .to_message()
            .ok()?;
            Some((
                actor,
                vec![active, application, level, consume_item(actor, item)],
            ))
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
        Event::Item(ItemEvent::ReflexActivated {
            actor,
            item: instance,
            ..
        })
        | Event::Item(ItemEvent::FlaskActivated { actor, instance }) => {
            let active = ItemAction::Activation {
                actor: u32::from(wire_id(actor)),
                instance,
                target_word: u32::MAX,
                coordinate_bits: [0, 0],
                mode: ItemActivationMode::Untargeted,
                suffix: &[],
            };
            let mut batch = vec![
                ItemAction::Activate {
                    instance,
                    suffix: &[],
                }
                .to_message()
                .ok()?,
                active.to_message().ok()?,
            ];
            if let Event::Item(ItemEvent::ReflexActivated {
                first_effect,
                barrier,
                ..
            }) = *event
            {
                let actor = u32::from(wire_id(actor));
                let first = first_effect.checked_add(1499)?;
                for (offset, definition, duration_bits) in
                    [(0, 61, 0x4066), (1, 268, 0x3e00), (2, 18, 0x3e00)]
                {
                    if offset == 2 {
                        batch.push(
                            ResourceChange {
                                actor,
                                value: barrier,
                                index: ActorResource::Barrier.raw(),
                                set_mode: 0,
                                flags: [1, 0],
                            }
                            .message(),
                        );
                    }
                    batch.push(
                        halcyon_protocol::BuffApplication {
                            prefix: halcyon_protocol::BuffPrefix {
                                target: actor,
                                source: actor,
                                duration_bits,
                                instance: first.checked_add(offset)?,
                                definition,
                            },
                            extras: None,
                            suffix: &[],
                        }
                        .to_message()
                        .ok()?,
                    );
                }
            }
            Some((actor, batch))
        }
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
                | BasicItem::ScoutTuff
                | BasicItem::SuperScout2000
                | BasicItem::Contraption
        ) =>
        {
            let wire_actor = u32::from(wire_id(actor));
            let (request, mode, target_word, coordinate_bits) = match target {
                halcyon_sim::ItemTarget::SelfCast => (
                    ItemAction::Activate {
                        instance,
                        suffix: &[],
                    },
                    ItemActivationMode::Untargeted,
                    u32::MAX,
                    [0, 0],
                ),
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
    let skip_blitz_boot_ms = world.uses_standard_blitz_basic_attack_phases();
    for (stat, value) in world.item_modifiers(sale.sold.kind) {
        if !(skip_blitz_boot_ms && stat == halcyon_sim::NativeItemStat::MoveSpeedFlat) {
            messages::append_item_modifier(&mut batch, world, sale.actor, stat, -value);
        }
    }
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
            value: sale.balance as f32,
            index: ActorResource::SpendableGold.raw(),
            set_mode: 1,
            flags: [0, 0],
        }
        .message(),
    );
    batch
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
    let batch = encode_sale(&room.world, &sale, actor);
    let tick = room.world.tick;
    if let Some(view) = room.scene_views.get_mut(seat) {
        view.mirror.observe_batch(&batch, tick);
    }
    batch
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
}
fn witnessed(view: &mut tower_aggro::View, event: &Event) -> bool {
    let slot_idx = |actor: u32| actor.checked_sub(1).map(|n| n as usize);
    match *event {
        Event::Item(ItemEvent::InfusionApplied { actor, effect, .. }) => {
            let Some(seen) = slot_idx(actor).and_then(|idx| view.infusion_effects.get_mut(idx))
            else {
                return actor != 0;
            };
            seen.preceding = seen.active.replace(effect);
            true
        }
        Event::Item(
            ItemEvent::InfusionLevel { actor, effect, .. }
            | ItemEvent::InfusionModifiers { actor, effect, .. },
        ) => {
            let Some(seen) = slot_idx(actor).and_then(|idx| view.infusion_effects.get(idx)) else {
                return actor != 0;
            };
            seen.active == Some(effect)
        }
        Event::Item(ItemEvent::InfusionReplaced { actor, effect }) => {
            let Some(seen) = slot_idx(actor).and_then(|idx| view.infusion_effects.get_mut(idx))
            else {
                return actor != 0;
            };
            if seen.preceding == Some(effect) {
                seen.preceding = None;
                true
            } else if seen.active == Some(effect) {
                seen.active = None;
                true
            } else {
                false
            }
        }
        Event::Item(ItemEvent::ReflexActivated {
            actor,
            first_effect,
            ..
        }) => {
            if let Some(slot) = slot_idx(actor).and_then(|idx| view.reflex_effects.get_mut(idx)) {
                *slot = Some(first_effect + 1);
            }
            actor != 0
        }
        Event::Item(ItemEvent::ReflexExpired { actor, effect }) => {
            let Some(slot) = slot_idx(actor).and_then(|idx| view.reflex_effects.get_mut(idx))
            else {
                return actor != 0;
            };
            slot.take() == Some(effect)
        }
        _ => true,
    }
}
fn activated_on_purchase(events: &[Event], actor: u32, event: &Event) -> bool {
    let instance = match *event {
        Event::Item(
            ItemEvent::ItemActivated { instance, .. }
            | ItemEvent::VisionDeployed { instance, .. }
            | ItemEvent::ReflexActivated { item: instance, .. }
            | ItemEvent::InfusionApplied { item: instance, .. },
        ) => instance,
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
pub(crate) struct AfterPurchases<'a> {
    seats: Vec<(usize, Batch)>,
    hidden_consumables: Vec<(usize, u32, u32)>,
    observers: Vec<(u32, Batch, &'a Event)>,
}

impl AfterPurchases<'_> {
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
        for (actor, batch, event) in self.observers {
            room.publish_observer_actor_if(actor, &batch, |view| witnessed(view, event));
        }
    }
}

impl Room {
    pub(crate) fn publish_aral_items<'a>(&mut self, events: &'a [Event]) -> AfterPurchases<'a> {
        let mut pending = AfterPurchases::default();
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
            let result = if let Event::Item(ItemEvent::VisionDeployed {
                device,
                instance,
                consumed,
            }) = *event
            {
                let Some(owner) = self.world.entities.gameplay_index(device.owner) else {
                    continue;
                };
                let height = self
                    .seats
                    .get(owner)
                    .and_then(|seat| {
                        seat.placement_heights
                            .iter()
                            .find(|(id, _)| *id == device.id)
                    })
                    .map_or_else(
                        || messages::movement_point(&self.world, device.point)[1],
                        |(_, height)| *height,
                    );
                deployment(
                    &device,
                    instance,
                    consumed,
                    self.hero_slot(&self.world.entities[owner]),
                    height,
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
            let legacy_aral = self.legacy_aral();
            let defer = legacy_aral && activated_on_purchase(events, id, event);
            for (i, (seat, viewer)) in self.seats.iter().zip(&self.world.entities).enumerate() {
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
                    || (!legacy_aral && is_sale && (declared || ch1))
                    || (self.visible[usize::from(team)].contains(&id)
                        && self.world.visible(team, &entity));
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
                            Event::Item(ItemEvent::ReflexActivated { .. })
                                | Event::Item(ItemEvent::ReflexExpired { .. })
                                | Event::Item(ItemEvent::InfusionApplied { .. })
                                | Event::Item(ItemEvent::InfusionReplaced { .. })
                                | Event::Item(ItemEvent::InfusionLevel { .. })
                                | Event::Item(ItemEvent::InfusionModifiers { .. })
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
                            && (deployed_device
                                || matches!(
                                    event,
                                    Event::Item(ItemEvent::ReflexActivated { .. })
                                        | Event::Item(ItemEvent::ItemActivated { .. })
                                )),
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
            if defer {
                pending.observers.push((id, batch, event));
            } else {
                self.publish_observer_actor_if(id, &batch, |view| witnessed(view, event));
            }
        }
        for seat in &mut self.seats {
            seat.placement_heights.clear();
        }
        pending
    }
}

#[cfg(test)]
#[path = "item_actions_tests.rs"]
mod tests;
