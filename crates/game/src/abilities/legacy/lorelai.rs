//! ARAL 04: pay, play, anchor and reveal before the pool or its projectile.
//! Only an acknowledged Waterwall on another hero has the private 954 marker.
use crate::abilities::{LORELAI, NativeCast, hero_wire, witness_batch};
use crate::replication::messages::{surface_point, wire_id};
use crate::transport::Delivery;
use crate::{Message, Room};
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix, PlayPointAbilityBody};
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event, HeroAbilityEvent};

pub(in crate::abilities) fn publish(room: &mut Room, event: &Event, events: &[Event]) {
    let Event::Combat(CombatEvent::Cast {
        source,
        slot,
        target,
        ..
    }) = *event
    else {
        return;
    };
    let Some(i) = room
        .world
        .entities
        .gameplay_index(source)
        .filter(|&i| i < room.seats.len() && room.world.entities[i].type_id == LORELAI)
    else {
        return;
    };
    let Some(cast) = NativeCast::for_slot(LORELAI, slot) else {
        return;
    };
    let wire = u32::from(wire_id(source));
    let pending = room.seats[i]
        .native_abilities
        .cast
        .take_if(|p| p.slot == slot && p.target == target);
    let (play, target_id) = match (cast, target) {
        (NativeCast::LorelaiA | NativeCast::LorelaiB, CastTarget::Point(point)) => {
            let play = pending.as_ref().map_or_else(
                || {
                    Message::ability_point_used(
                        wire,
                        surface_point(&room.world, point),
                        cast.selector(),
                    )
                },
                |cast| cast.reply.clone(),
            );
            if slot == AbilitySlot::B
                && let Ok(point) = PlayPointAbilityBody::read_body(&play.body)
            {
                room.ability_wire
                    .primary_aim
                    .insert(source, point.coordinates);
            }
            (play, None)
        }
        (NativeCast::LorelaiC, CastTarget::Entity(id)) => (
            Message::ability_target_used(wire, u32::from(wire_id(id)), cast.selector()),
            Some(id),
        ),
        _ => return,
    };
    let mut batch = Vec::with_capacity(5);
    batch.extend(super::energy::before_play(events, source, slot));
    batch.push(play);
    hero_wire::field::reveal_cast(
        source,
        room.world.entities.position(i),
        &mut room.ability_wire,
        &mut batch,
    );
    witness_batch(room, source, target_id, &batch, None);

    let seat = &room.seats[i];
    let Some(peer) = seat.peers[0].as_ref().filter(|peer| {
        seat.world_actor_written
            && pending
                .as_ref()
                .is_none_or(|p| peer.generation == p.generation)
    }) else {
        return;
    };
    if let Some(target) = target_id
        && let Some(instance) = events.iter().find_map(|event| match *event {
            Event::HeroAbility(HeroAbilityEvent::WaterwallApplied {
                source: caster,
                target: ally,
                id,
            }) if caster == source && ally == target => id.checked_add(u32::from(wire_id(0))),
            _ => None,
        })
    {
        batch.push(
            BuffApplication {
                prefix: BuffPrefix {
                    target: u32::from(wire_id(target)),
                    source: wire,
                    duration_bits: BuffPrefix::truncated_duration_bits(4.),
                    instance,
                    definition: BuffDefinition::LorelaiWaterShield.as_raw(),
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .expect("Waterwall"),
        );
    }
    peer.send(Delivery::Private(batch));
}
