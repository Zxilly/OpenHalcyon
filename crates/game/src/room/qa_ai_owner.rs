use super::Room;
use crate::host::admin_views::{EventDetail, EventKind};
use halcyon_protocol::ce::KnownQueue;
use std::sync::OnceLock;
use uuid::Uuid;

static OWNER: OnceLock<Option<Uuid>> = OnceLock::new();
static CLAIMED_MATCH: OnceLock<Uuid> = OnceLock::new();

pub(crate) fn owns_match(room: Uuid) -> bool {
    CLAIMED_MATCH.get() == Some(&room)
}

/// The opt-in is only consumed by the selected player entering a regular Blitz solo world.
pub(crate) fn activate(room: &mut Room) -> bool {
    let owner = OWNER.get_or_init(|| {
        std::env::var("HALCYON_QA_AI_OWNER")
            .ok()
            .and_then(|value| value.parse().ok())
    });
    let Some(owner) = owner else {
        return false;
    };
    if room.players.as_slice() != [*owner] || room.known_queue != Some(KnownQueue::BlitzBotsSolo) {
        return false;
    }
    if owns_match(room.id) {
        return true;
    }
    let seat = &room.seats[0];
    if !seat.control_world || !seat.world_actor_written || CLAIMED_MATCH.set(room.id).is_err() {
        return false;
    }
    room.event(
        EventKind::AdminAction,
        "QA AI controls authenticated owner",
        EventDetail::Admin {
            actor: "local QA instance".into(),
        },
    );
    tracing::info!(room=%room.id, "QA AI controls authenticated owner");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opcode;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use halcyon_protocol::{HeroSpawnBody, MoveToBody};
    use halcyon_sim::{CombatEvent, Event, TICK_HZ};
    use halcyon_types::BotDifficulty;

    #[tokio::test]
    async fn qa_ai_controls_one_opted_in_owner_without_replacing_the_player() {
        let (_rooms, id, shared, mut deliveries, _) = confirm_solo_room(
            "blitz_bots_solo",
            Some(["Ringo", "Gwen", "Koshka", "Reza", "Hero016", "Kestrel"]),
            Some(BotDifficulty::Medium),
        );
        let mut room = shared.lock().unwrap();
        let player = room.players[0];
        let actor_id = room.world.entities[0].id;
        let actor_wire = u32::from(crate::replication::messages::wire_id(actor_id));
        OWNER.set(Some(player)).unwrap();

        room.players[0] = Uuid::from_u128(2);
        assert!(
            !activate(&mut room),
            "another player's match cannot be claimed"
        );
        assert!(!owns_match(id));
        room.players[0] = player;
        room.seats[0].world_actor_written = false;
        assert!(
            !activate(&mut room),
            "wait until the owner scene is written"
        );
        room.seats[0].world_actor_written = true;

        let mut owner_attack = false;
        let mut owner_position = false;
        let mut owner_destination = false;
        let mut hero_slot = None;
        let mut ready_at_end = false;
        for _ in 0..400 * TICK_HZ {
            let events = room.tick_capturing_events();
            owner_attack |= events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::Attack { source, .. }) if *source == actor_id)
            });
            assert!(!room.world.entities[0].bot);
            assert_eq!(room.players[0], player);
            for message in std::iter::from_fn(|| deliveries.try_recv().ok())
                .flat_map(crate::transport::Delivery::into_records)
            {
                if message.is(Opcode::HeroSpawn)
                    && let Ok(body) = HeroSpawnBody::read_unpadded_or_padded(&message.body)
                    && body.actor == actor_wire
                {
                    hero_slot = Some(body.slot);
                }
                if let Some(slot) = hero_slot.or(room.scene_views[0].slot(actor_id))
                    && message.is(Opcode::MoveTo)
                    && MoveToBody::read_body(&message.body).is_ok_and(|body| body.selector == slot)
                {
                    owner_destination = true;
                }
                owner_position |= message.is(Opcode::MoveToCorrection)
                    && message.body.starts_with(&actor_wire.to_be_bytes());
                ready_at_end |= message.is(Opcode::EndMatch);
            }
            if room.world.winner.is_some() && ready_at_end {
                break;
            }
        }
        assert!(owns_match(id));
        assert!(owner_attack && owner_position && owner_destination);
        assert!(room.world.tick > room.world.blitz_state().unwrap().variant.prep_ticks());
        assert!(room.world.winner.is_some() && ready_at_end);
        room.id = Uuid::from_u128(3);
        assert!(!activate(&mut room), "the process is limited to one match");
    }
}
