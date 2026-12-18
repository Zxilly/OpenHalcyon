//! In the three Casual ARAL streams a paid cast starts with a negative
//! 041D on resource 2, before the point/target play and any launch effects.
//! The debit comes from the validated release, not the post-tick balance.
use super::super::{NativeCast, catalog, publish_visible};
use crate::replication::messages::wire_id;
use crate::{Message, Opcode, Room};
use halcyon_data::{AbilityParameter, AbilitySlot as DataSlot, EntityTemplate, GameData};
use halcyon_protocol::{ActorResource, PlayTargetAbilityBody, ResourceChange};
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event};

pub(in crate::abilities) fn payment(source: u32, cost: f32) -> Message {
    ResourceChange {
        actor: u32::from(wire_id(source)),
        value: -cost,
        index: ActorResource::Energy.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message()
}

// Windows 102405 shows a free final rank for both abilities. These two
// primary releases have no recast. Other releases without a debit may be
// follow-ups or spend an entirely different resource.
fn free_overdrive(room: &Room, index: usize, slot: AbilitySlot, target: CastTarget) -> bool {
    let Some(hero) = EntityTemplate::from_raw(room.world.entities[index].type_id) else {
        return false;
    };
    let ability = match (hero, slot, target) {
        (EntityTemplate::Inara, AbilitySlot::A, CastTarget::SelfCast) => DataSlot::A,
        (EntityTemplate::Celeste, AbilitySlot::B, CastTarget::Point(_) | CastTarget::Entity(_)) => {
            DataSlot::B
        }
        _ => return false,
    };
    let rank = room.world.entities.ability_ranks(index)[ability.ordinal()];
    let data = room.data.as_ref().unwrap_or_else(|| GameData::builtin());
    data.ability_ranks_for_slot(hero, ability, AbilityParameter::EnergyCost.as_str())
        .is_some_and(|ranks| usize::from(rank) == ranks.len() && ranks.last() == Some(&0.))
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
    // Red Mist and Shimmer Strike consume their own stored play. The
    // latter must retain the original leap height through frame routing.
    if matches!(
        EntityTemplate::from_raw(hero),
        Some(EntityTemplate::Rona | EntityTemplate::Idris)
    ) && slot == AbilitySlot::C
    {
        return;
    }
    let pending = room.seats.get_mut(i).and_then(|seat| {
        seat.native_abilities
            .catalog_cast
            .take_if(|p| (p.source, p.slot) == (source, slot))
    });
    // The channel already consumed its 0415 and up-front energy.
    if hero == EntityTemplate::Varya.as_raw() && slot == AbilitySlot::C && energy_spent.is_none() {
        return;
    }
    // Only known free primary forms or non-energy meters can play here.
    if pending.is_none()
        && energy_spent.is_none()
        && !free_overdrive(room, i, slot, target)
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
        || (hero == EntityTemplate::Reim.as_raw() && slot == AbilitySlot::B)
        || (slot == AbilitySlot::B
            && (hero == EntityTemplate::Lyra.as_raw() || hero == EntityTemplate::Gwen.as_raw()))
    {
        return;
    }
    let validated = pending.is_some();
    let Some(play) = pending.map(|p| p.reply).or_else(|| {
        room.ability_wire
            .automated_cast_message(&room.world, source, hero, slot, target)
    }) else {
        return;
    };
    if !validated
        && energy_spent.is_none()
        && catalog::reply_selector(&play) != catalog::primary_selector(hero, slot)
    {
        return;
    }
    if hero == EntityTemplate::Glaive.as_raw()
        || (hero == EntityTemplate::Rona.as_raw() && slot == AbilitySlot::A)
        || (hero == EntityTemplate::Skaarf.as_raw()
            && matches!(slot, AbilitySlot::A | AbilitySlot::B))
        || (hero == EntityTemplate::Celeste.as_raw()
            && matches!(slot, AbilitySlot::A | AbilitySlot::B))
        || (hero == EntityTemplate::Reim.as_raw()
            && matches!(slot, AbilitySlot::A | AbilitySlot::C))
    {
        if hero == EntityTemplate::Reim.as_raw()
            && slot == AbilitySlot::A
            && play.is(Opcode::PlayPointAbility)
            && let Ok(aim) = halcyon_protocol::PlayPointAbilityBody::read_body(&play.body)
        {
            room.ability_wire
                .primary_aim
                .insert(source, aim.coordinates);
        }
        let mut out: Vec<_> = energy_spent
            .map(|cost| payment(source, cost))
            .into_iter()
            .collect();
        out.push(play);
        if hero == EntityTemplate::Glaive.as_raw() && slot == AbilitySlot::A {
            super::super::hero_wire::afterburn::arm(
                source,
                room.world.entities.position(i),
                &mut room.ability_wire,
                &mut out,
            );
        } else if hero == EntityTemplate::Glaive.as_raw()
            || (hero == EntityTemplate::Skaarf.as_raw() && slot == AbilitySlot::A)
        {
            super::super::hero_wire::field::reveal(source, &mut room.ability_wire, &mut out);
        } else {
            super::super::hero_wire::field::reveal_cast(
                source,
                room.world.entities.position(i),
                &mut room.ability_wire,
                &mut out,
            );
        }
        if let CastTarget::Entity(id) = target {
            publish_visible(room, &[source, id], &out);
        } else {
            publish_visible(room, &[source], &out);
        }
        return;
    }
    if matches!(
        EntityTemplate::from_raw(hero),
        Some(EntityTemplate::Lyra | EntityTemplate::Baptiste)
    ) && slot == AbilitySlot::A
        && play.is(Opcode::PlayPointAbility)
        && let Ok(point) = halcyon_protocol::PlayPointAbilityBody::read_body(&play.body)
    {
        room.ability_wire
            .primary_aim
            .insert(source, point.coordinates);
        let mut batch = Vec::with_capacity(4);
        if let Some(cost) = energy_spent {
            batch.push(payment(source, cost));
        }
        batch.push(play);
        let position = room.world.entities.position(i);
        if hero == EntityTemplate::Lyra.as_raw() {
            batch.push(Message::position(wire_id(source), position.x, position.y));
        } else {
            super::super::hero_wire::baptiste::cast(
                source,
                position,
                &mut room.ability_wire,
                &mut batch,
            );
        }
        publish_visible(room, &[source], &batch);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::{publish as after_impacts, publish_before_impacts};
    use crate::transport::Delivery;
    use crate::{Peer, Rooms};
    use halcyon_protocol::{HeroSpawnBody, ce::KnownQueue};
    use halcyon_sim::{Command, Position, TICK_HZ};
    use halcyon_types::{MatchHost, Reservation};
    use std::sync::Arc;
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[tokio::test]
    async fn aral_overdrive_removes_only_the_payment_from_a_primary_cast() {
        for (hero, slot, target, paid_cost, opcode, selector) in [
            (
                EntityTemplate::Inara,
                AbilitySlot::A,
                CastTarget::SelfCast,
                45.,
                Opcode::PlayTargetAbility,
                0,
            ),
            (
                EntityTemplate::Celeste,
                AbilitySlot::B,
                CastTarget::Point(Position { x: 2., y: 4. }),
                100.,
                Opcode::PlayPointAbility,
                1,
            ),
        ] {
            for rank in [4, 5] {
                let data = GameData::builtin();
                let rooms = Rooms::new(
                    "127.0.0.1".parse().unwrap(),
                    "127.0.0.1".into(),
                    1,
                    Some(Arc::clone(data)),
                );
                let id = Uuid::new_v4();
                rooms
                    .reserve(Reservation {
                        match_id: id,
                        players: (0..6).map(|_| Uuid::new_v4()).collect(),
                        mode: KnownQueue::CasualAral.as_str().into(),
                        teams: vec![0, 1, 0, 1, 0, 1],
                        difficulty: None,
                        talent_levels: vec![],
                    })
                    .unwrap();
                let shared = rooms.room(id).unwrap();
                let mut room = shared.lock().unwrap();
                room.world
                    .select_hero(0, hero.hero_id().unwrap(), data)
                    .unwrap();
                room.world.use_aral_lane().unwrap();
                room.world.set_external_bot_driver(true);
                room.world.tick = 30 * TICK_HZ;
                room.world
                    .entities
                    .set_position(0, Position { x: 0., y: 4. });
                room.world.entities.set_level(0, 12);
                let mut ranks = [0; 3];
                ranks[catalog::slot_index(slot)] = rank;
                room.world.entities.set_ability_ranks(0, ranks);
                let (tx, mut rx) = mpsc::channel(32);
                room.seats[0].peers[1] = Some(Peer {
                    generation: 1,
                    tx,
                    stalled: watch::channel(false).0,
                });
                room.scene_views[0].declarations(&[HeroSpawnBody::new(
                    hero.as_raw().into(),
                    0,
                    1500,
                    1,
                    16,
                )
                .encode()]);
                room.visible[0].insert(1);
                room.world
                    .command(1, Command::Cast { slot, target })
                    .unwrap();
                let mut released = Vec::new();
                for _ in 0..TICK_HZ {
                    let events = room.world.step();
                    for event in &events {
                        if let Event::Combat(CombatEvent::CastReleased {
                            source: 1,
                            energy_spent,
                            ..
                        }) = *event
                        {
                            released.push(energy_spent);
                        }
                    }
                    publish_before_impacts(&mut room, &events);
                    after_impacts(&mut room, &events);
                    if !released.is_empty() {
                        break;
                    }
                }
                assert_eq!(released, [(rank == 4).then_some(paid_cost)]);
                let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .filter(|m| m.is(opcode) || m.is(Opcode::ModifyActorResource))
                    .collect();
                assert_eq!(batch.len(), if rank == 4 { 2 } else { 1 });
                if rank == 4 {
                    assert_eq!(batch[0], payment(1, paid_cost));
                }
                let play = batch.last().unwrap();
                assert!(play.is(opcode));
                assert_eq!(catalog::reply_selector(play), Some(selector));
                // An Inara C second press is emitted only by the recast path.
                publish(
                    &mut room,
                    &CombatEvent::CastReleased {
                        source: 1,
                        slot: AbilitySlot::C,
                        target: CastTarget::Point(Position::default()),
                        energy_spent: None,
                    }
                    .into(),
                );
                assert!(rx.try_recv().is_err());
            }
        }
    }
}
