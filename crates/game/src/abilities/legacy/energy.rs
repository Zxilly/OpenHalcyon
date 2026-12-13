//! In the three Casual ARAL streams a paid cast starts with a negative
//! 041D on resource 2, before the point/target play and any launch effects.
//! The debit comes from the validated release, not the post-tick balance.
use super::super::{NativeCast, catalog, publish_visible};
use crate::replication::messages::wire_id;
use crate::{Message, Opcode, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{ActorResource, PlayTargetAbilityBody, ResourceChange};
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event};

fn payment(source: u32, cost: f32) -> Message {
    ResourceChange {
        actor: u32::from(wire_id(source)),
        value: -cost,
        index: ActorResource::Energy.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message()
}

/// Keep an existing hero-specific play and all its effects in one delivery.
pub(in crate::abilities) fn before_play(
    events: &[Event],
    actor: u32,
    ability: AbilitySlot,
) -> Option<Message> {
    events.iter().find_map(|event| match *event {
        Event::Combat(CombatEvent::CastReleased {
            source,
            slot,
            energy_spent: Some(amount),
            ..
        }) if (source, slot) == (actor, ability) => Some(payment(source, amount)),
        _ => None,
    })
}

pub(in crate::abilities) fn publish(room: &mut Room, event: &Event) {
    let Event::Combat(CombatEvent::CastReleased {
        source,
        slot,
        target,
        energy_spent,
    }) = *event
    else {
        return;
    };
    let Some(i) = room.world.entities.gameplay_index(source) else {
        return;
    };
    let hero = room.world.entities[i].type_id;
    // A release can be valid without resource 2. Limit that path to the
    // primary forms in 8033dd36 (Caine) and ff8a37e1 (Alpha). Recasts and
    // alternate meters need their own release and resource ordering.
    if energy_spent.is_none()
        && !matches!(
            (EntityTemplate::from_raw(hero), slot, target),
            (Some(EntityTemplate::Caine), _, CastTarget::Point(_))
                | (
                    Some(EntityTemplate::Alpha),
                    AbilitySlot::A,
                    CastTarget::Point(_)
                )
                | (
                    Some(EntityTemplate::Alpha),
                    AbilitySlot::B,
                    CastTarget::Entity(_)
                )
                | (
                    Some(EntityTemplate::Alpha),
                    AbilitySlot::C,
                    CastTarget::SelfCast
                )
        )
    {
        return;
    }
    // These releases already have private confirmations, a forced move,
    // a projectile or a dispel with its own visibility rules.
    if NativeCast::for_slot(hero, slot).is_some()
        || (hero == EntityTemplate::Reim.as_raw()
            && matches!(slot, AbilitySlot::A | AbilitySlot::B))
        || (slot == AbilitySlot::B
            && (hero == EntityTemplate::Lyra.as_raw() || hero == EntityTemplate::Gwen.as_raw()))
    {
        return;
    }
    let Some(play) =
        room.ability_wire
            .automated_cast_message(&room.world, source, hero, slot, target)
    else {
        return;
    };
    if energy_spent.is_none()
        && catalog::reply_selector(&play) != catalog::primary_selector(hero, slot)
    {
        return;
    }
    let actors;
    let mut visible: &[u32] = &[source];
    if play.is(Opcode::PlayTargetAbility) {
        let Ok(body) = PlayTargetAbilityBody::read_body(&play.body) else {
            return;
        };
        if body.target != u32::MAX {
            let Some(id) = body.target.checked_sub(u32::from(wire_id(0))) else {
                return;
            };
            actors = [source, id];
            visible = &actors;
        }
    }
    match energy_spent {
        Some(cost)
            if hero == EntityTemplate::Varya.as_raw()
                && matches!(slot, AbilitySlot::A | AbilitySlot::B) =>
        {
            super::followups::varya_cast(room, source, slot, payment(source, cost), play);
        }
        Some(cost) => publish_visible(room, visible, &[payment(source, cost), play]),
        None => publish_visible(room, visible, &[play]),
    }
}
