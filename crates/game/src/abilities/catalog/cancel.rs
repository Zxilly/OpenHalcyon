//! A single 0414 can close the matching windup or a registered controller.
//! The 48 recorded shared requests form blocks ending in 0424. They provide
//! no evidence of a single-button cancellation or a 043C response.
use super::{
    CatalogSlotRole, Message, Room, cancel_message, finish_slot_cancel, hero_profile,
    learn_operand, native_abilities, reply_selector, wire_id,
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::RequestCancelAbilityBody;

pub(super) fn settle(
    room: &mut Room,
    actor: u32,
    cancelled: halcyon_sim::CancelledWindup,
    replies: &mut Vec<Message>,
) {
    if let Some(spent) = cancelled.unpublished_energy_spent {
        let debit = native_abilities::legacy::energy::payment(actor, spent);
        native_abilities::witness(room, actor, None, &debit, None);
        replies.push(debit);
    }
}

pub(super) fn single(room: &mut Room, seat: usize, message: Message) -> Option<Vec<Message>> {
    let request = RequestCancelAbilityBody::read_padded_zero(&message.body).ok()?;
    if request.cancel_flag != 0 {
        return None;
    }
    let actor = room.world.entities[seat].id;
    let hero = room.world.entities[seat].type_id;
    let profile = hero_profile(hero)?;
    let button = profile
        .selectors
        .iter()
        .find(|s| s.selector == request.ability_slot)?;
    let slot = button.role.slot();
    let dedicated = profile
        .selectors
        .iter()
        .any(|s| s.role == CatalogSlotRole::Cancel(slot));
    let mut replies = Vec::with_capacity(2);
    let selector =
        if dedicated && let Some(cancelled) = room.world.cancel_native_ability(actor, slot) {
            settle(room, actor, cancelled, &mut replies);
            finish_slot_cancel(room, seat, slot);
            learn_operand(hero, slot)?
        } else if !dedicated
            && let Some(pending) = room.seats[seat].native_abilities.catalog_cast.as_ref()
            && pending.source == actor
            && pending.slot == slot
            && reply_selector(&pending.reply) == Some(request.ability_slot)
        {
            let cancelled = room
                .world
                .cancel_requested_windup(actor, slot, pending.target)?;
            settle(room, actor, cancelled, &mut replies);
            finish_slot_cancel(room, seat, slot);
            request.ability_slot
        } else if matches!(
            EntityTemplate::from_raw(hero),
            Some(EntityTemplate::Skye | EntityTemplate::Ylva)
        ) {
            // These clients also dismiss an unrelated targeting reticle.
            // Acknowledge its own selector without stopping the live channel.
            learn_operand(hero, slot)?
        } else {
            return None;
        };
    let cancel = cancel_message(u32::from(wire_id(actor)), selector, false);
    native_abilities::witness(room, actor, None, &cancel, None);
    replies.extend([message, cancel]);
    Some(replies)
}
