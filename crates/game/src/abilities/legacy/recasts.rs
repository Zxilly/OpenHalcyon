//! Free second presses in Casual ARAL. Never infer a release just from
//! a recast window closing (timeout, death and interruption can close it).
use super::super::{catalog, publish_visible};
use crate::{Message, Room};
use halcyon_data::EntityTemplate;
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event, World};

fn play(world: &World, events: &[Event]) -> Option<(u32, Message)> {
    // A native sigil can expire between validation and detonation. The
    // committed Cast is present only when there was still a field to remove.
    let [
        Event::Combat(CombatEvent::CastReleased {
            source,
            slot,
            target,
            energy_spent: None,
        }),
        Event::Combat(CombatEvent::Cast {
            source: actor,
            slot: committed,
            target: aim,
            ..
        }),
        rest @ ..,
    ] = events
    else {
        return None;
    };
    if (source, slot, target) != (actor, committed, aim) {
        return None;
    }
    let hero = world.entities[world.entities.gameplay_index(*source)?].type_id;
    match (EntityTemplate::from_raw(hero)?, *slot, *target) {
        (EntityTemplate::Lyra, AbilitySlot::A, CastTarget::SelfCast) => {}
        (EntityTemplate::Amael, AbilitySlot::A, CastTarget::Point(_))
        | (EntityTemplate::Inara, AbilitySlot::C, CastTarget::Point(_)) => {
            let cleared = rest
                .iter()
                .take_while(|e| !matches!(e, Event::Combat(CombatEvent::CastReleased { .. })))
                .any(|e| {
                    matches!(e, Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source: caster, slot: ability, stage: 0, ..
                }) if (caster, ability) == (source, slot))
                });
            if !cleared {
                return None;
            }
        }
        _ => return None,
    }
    let selector = catalog::unique_recast_selector(hero, *slot)?;
    let msg =
        catalog::cast_message_with_selector(world, *source, hero, *slot, Some(selector), *target)?;
    Some((*source, msg))
}

pub(in crate::abilities) fn publish(room: &mut Room, events: &[Event]) -> bool {
    let Some((actor, msg)) = play(&room.world, events) else {
        return false;
    };
    if let Some(seat) = room
        .world
        .entities
        .gameplay_index(actor)
        .and_then(|i| room.seats.get_mut(i))
        && let Some(Event::Combat(CombatEvent::CastReleased { slot, .. })) = events.first()
    {
        seat.native_abilities
            .catalog_cast
            .take_if(|p| p.slot == *slot);
    }
    publish_visible(room, &[actor], &[msg]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_sim::Position;

    #[test]
    fn committed_recasts_match_aral_play_forms_without_a_second_payment() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        // 8033dd36 #4093, b98d3255 #17608 and ff8a37e1 #6304 respectively.
        for (hero, source, slot, point, expected) in [
            (
                EntityTemplate::Amael,
                5,
                AbilitySlot::A,
                Some((0x40b5_e61f, 0x4019_c434)),
                3,
            ),
            (
                EntityTemplate::Inara,
                4,
                AbilitySlot::C,
                Some((0xc242_8bb1, 0xc123_c83f)),
                3,
            ),
            (EntityTemplate::Lyra, 3, AbilitySlot::A, None, 1),
        ] {
            world.entities[source as usize - 1].type_id = hero.as_raw();
            let target = point.map_or(CastTarget::SelfCast, |(x, y)| {
                CastTarget::Point(Position {
                    x: f32::from_bits(x),
                    y: f32::from_bits(y),
                })
            });
            let mut events = vec![
                Event::Combat(CombatEvent::CastReleased {
                    source,
                    slot,
                    target,
                    energy_spent: None,
                }),
                Event::Combat(CombatEvent::Cast {
                    source,
                    slot,
                    target,
                    projectiles: vec![],
                }),
            ];
            assert!(play(&world, &events[..1]).is_none());
            if point.is_some() {
                assert!(play(&world, &events).is_none());
                events.push(Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source,
                    slot,
                    stage: 0,
                    remaining_seconds: 0.,
                }));
            }
            assert!(play(&world, &events[1..]).is_none());
            let (actor, msg) = play(&world, &events).unwrap();
            assert_eq!(actor, source);
            assert_eq!(catalog::reply_selector(&msg), Some(expected));
            if let Some((x, y)) = point {
                assert!(msg.is(crate::Opcode::PlayPointAbility));
                assert_eq!(&msg.body[4..8], &x.to_be_bytes());
                assert_eq!(&msg.body[12..16], &y.to_be_bytes());
            } else {
                assert!(msg.is(crate::Opcode::PlayTargetAbility));
                assert_eq!(&msg.body[..9], &[0, 0, 5, 0xde, 0xff, 0xff, 0xff, 0xff, 1]);
            }
            events[0] = Event::Combat(CombatEvent::CastReleased {
                source,
                slot,
                target,
                energy_spent: Some(10.),
            });
            assert!(play(&world, &events).is_none());
        }
    }
}
