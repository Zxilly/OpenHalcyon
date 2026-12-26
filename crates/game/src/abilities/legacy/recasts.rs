//! Free second presses in Casual ARAL. Never infer a release just from
//! a recast window closing (timeout, death and interruption can close it).
use super::super::catalog;
use super::presentation::Cast;
use crate::{Message, Room, Seat};
use halcyon_data::EntityTemplate;
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event, HeroAbilityEvent, World};

enum Recast {
    Direct { cast: Cast, play: Message },
    ArcRecursion,
}

fn play(world: &World, seats: &mut [Seat], events: &[Event]) -> Option<Recast> {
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
    let index = world.entities.gameplay_index(*source)?;
    let hero = world.entities[index].type_id;
    let mut effects = rest
        .iter()
        .take_while(|e| !matches!(e, Event::Combat(CombatEvent::CastReleased { .. })));
    match (EntityTemplate::from_raw(hero)?, *slot, *target) {
        (EntityTemplate::Lyra, AbilitySlot::A, CastTarget::SelfCast) => {}
        (EntityTemplate::Amael, AbilitySlot::A, CastTarget::Point(_))
        | (EntityTemplate::Inara, AbilitySlot::C, CastTarget::Point(_))
        | (EntityTemplate::Rona, AbilitySlot::B, CastTarget::Entity(_)) => {
            let cleared = effects.any(|e| {
                matches!(e, Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source: caster, slot: ability, stage: 0, ..
                }) if (caster, ability) == (source, slot))
            });
            if !cleared {
                return None;
            }
        }
        // 0412/5 and 0412/6 can each be a free dash. Its VaryaDash
        // event owns the full batch, including the charged sub-ability.
        (EntityTemplate::Varya, AbilitySlot::B, CastTarget::Point(point)) => {
            let moved = effects.any(|e| {
                matches!(e, Event::HeroAbility(HeroAbilityEvent::VaryaDash {
                    source: caster, point: aim, ..
                }) if caster == source && *aim == point)
            });
            return moved.then_some(Recast::ArcRecursion);
        }
        _ => return None,
    }
    let selector = catalog::unique_recast_selector(hero, *slot)?;
    let play = seats
        .get_mut(index)
        .and_then(|seat| {
            seat.native_abilities
                .catalog_cast
                .take_if(|p| p.matches(*source, *slot, *target))
        })
        .filter(|p| catalog::reply_selector(&p.reply) == Some(selector))
        .map(|p| p.reply)
        .or_else(|| {
            catalog::cast_message_with_selector(
                world,
                *source,
                hero,
                *slot,
                Some(selector),
                *target,
            )
        })?;
    Some(Recast::Direct {
        cast: Cast {
            index,
            slot: *slot,
            target: *target,
            cost: None,
        },
        play,
    })
}

pub(in crate::abilities) fn publish(room: &mut Room, events: &[Event]) -> bool {
    // This is the last point before the legacy payment and play where
    // the rest of the simulation step is still available. A later enemy
    // knockback must not move the earlier cast to its destination.
    if let [
        event @ Event::Combat(CombatEvent::CastStarted { source, .. }),
        tail @ ..,
    ] = events
        && room.world.is_aral_lane()
        && let Some(origin) = tail.iter().find_map(|e| match e {
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: halcyon_sim::ForcedMoveKind::Knockback,
                origin,
                ..
            }) if actor == source => Some(*origin),
            _ => None,
        })
    {
        super::energy::publish_from(room, event, Some(origin));
        return true;
    }
    match play(&room.world, &mut room.seats, events) {
        Some(Recast::Direct { cast, play }) => cast.publish(room, play, None),
        Some(Recast::ArcRecursion) => {}
        None => return false,
    }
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
            assert!(play(&world, &mut [], &events[..1]).is_none());
            if point.is_some() {
                assert!(play(&world, &mut [], &events).is_none());
                events.push(Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source,
                    slot,
                    stage: 0,
                    remaining_seconds: 0.,
                }));
            }
            assert!(play(&world, &mut [], &events[1..]).is_none());
            let Some(Recast::Direct { cast, play: msg }) = play(&world, &mut [], &events) else {
                panic!("missing direct recast for {hero:?}");
            };
            assert_eq!(world.entities[cast.index].id, source);
            assert_eq!(cast.target, target);
            assert_eq!(cast.slot, slot);
            assert_eq!(cast.cost, None);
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
            assert!(play(&world, &mut [], &events).is_none());
        }
    }
}
