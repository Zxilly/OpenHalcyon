//! Conditional plays witnessed in Casual ARAL ff8a37e1.
use super::super::{hero_wire, publish_visible};
use crate::replication::{attack_reveal_buff_message, messages::wire_id};
use crate::{Message, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{BuffDefinition, PlayPointAbilityBody};
use halcyon_sim::{
    AbilitySlot, ArcRecursionPhase, CastTarget, CombatEvent, Event, HeroAbilityEvent,
    LifecycleEvent,
};
use std::collections::BTreeMap;

fn reveal(room: &mut Room, source: u32, definition: BuffDefinition) -> Option<Message> {
    attack_reveal_buff_message(source, room.allocate_combat_buff_instance(), definition)
}

// The quick window can end during the windup. Choose the same form as
// the simulation at start, but send only a validated release with its debit.
fn spear_form(room: &Room, source: u32, play: &Message) -> Option<PlayPointAbilityBody> {
    let child = hero_wire::point_sub_ability(
        &room.world,
        source,
        EntityTemplate::Varya.as_raw(),
        AbilitySlot::A,
        play,
    )?;
    PlayPointAbilityBody::read_body(&child.body).ok()
}

pub(super) fn varya_cast(
    room: &mut Room,
    source: u32,
    slot: AbilitySlot,
    charge: Message,
    play: Message,
) {
    let Some(idx) = hero(room, source, EntityTemplate::Varya) else {
        return;
    };
    let mut batch = vec![charge];
    let origin = hero_wire::field::stop_for_cast(room, idx, &mut batch);
    let primary = batch.len();
    batch.push(play);
    hero_wire::field::reveal_cast(source, origin, &mut room.ability_wire, &mut batch);
    if slot == AbilitySlot::B {
        publish_visible(room, &[source], &batch);
        return;
    }
    let play = &batch[primary];
    let pending = room
        .world
        .entities
        .gameplay_index(source)
        .and_then(|idx| room.seats.get_mut(idx))
        .and_then(|seat| seat.native_abilities.pending_spear.take());
    let child = pending
        .filter(|child| {
            PlayPointAbilityBody::read_body(&play.body).is_ok_and(|primary| {
                primary.actor == child.actor && primary.coordinates == child.coordinates
            })
        })
        .or_else(|| spear_form(room, source, play));
    if let Some(child) = child {
        batch.push(child.encode());
        hero_wire::field::reveal_cast(source, origin, &mut room.ability_wire, &mut batch);
        hero_wire::varya::begin_spear(
            &mut room.ability_wire,
            source,
            room.world.tick,
            child,
            &mut batch,
        );
    }
    publish_visible(room, &[source], &batch);
}

fn hero(room: &Room, source: u32, template: EntityTemplate) -> Option<usize> {
    let idx = room.world.entities.gameplay_index(source)?;
    (room.world.entities[idx].type_id == template.as_raw()).then_some(idx)
}

pub(in crate::abilities) fn publish(room: &mut Room, event: &Event, event_index: usize) {
    match *event {
        Event::Combat(CombatEvent::CastStarted {
            source,
            slot: AbilitySlot::A,
            target,
            ..
        }) => {
            let Some(idx) = hero(room, source, EntityTemplate::Varya) else {
                return;
            };
            let child = room
                .ability_wire
                .automated_cast_message(
                    &room.world,
                    source,
                    EntityTemplate::Varya.as_raw(),
                    AbilitySlot::A,
                    target,
                )
                .and_then(|play| spear_form(room, source, &play));
            if let Some(seat) = room.seats.get_mut(idx) {
                seat.native_abilities.pending_spear = child;
            }
        }
        Event::Combat(CombatEvent::CastCancelled {
            source,
            slot: AbilitySlot::A,
        })
        | Event::Lifecycle(LifecycleEvent::Death { id: source, .. }) => {
            if let Some(idx) = hero(room, source, EntityTemplate::Varya)
                && let Some(seat) = room.seats.get_mut(idx)
            {
                seat.native_abilities.pending_spear = None;
                room.ability_wire.spear_casts.remove(&source);
            }
        }
        Event::Combat(CombatEvent::AbilityOverrideChanged {
            source,
            slot: AbilitySlot::B,
            stage: 1,
            ..
        }) => {
            if let Some(batch) =
                hero_wire::arc_recursion::start(&room.world, &mut room.ability_wire, source)
            {
                publish_visible(room, &[source], &batch);
            }
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaDash {
            source,
            point,
            origin,
            phase,
        }) => {
            let Some(index) = hero(room, source, EntityTemplate::Varya) else {
                return;
            };
            if let Some(event) = room
                .scene_views
                .get_mut(index)
                .and_then(|view| view.mirror.dash_after_portal.take())
            {
                room.ability_wire.defer_legacy_event = Some(event);
            }
            let pending = room.seats.get_mut(index).and_then(|seat| {
                seat.native_abilities
                    .catalog_cast
                    .take_if(|p| p.matches(source, AbilitySlot::B, CastTarget::Point(point)))
            });
            let mut batch = Vec::new();
            for play in
                hero_wire::varya_dash_messages(&room.world, source, point, phase, pending.as_ref())
            {
                batch.push(play);
                hero_wire::field::reveal_cast(source, origin, &mut room.ability_wire, &mut batch);
            }
            // ARAL 07 #16542..53. The plays precede movement, but the
            // early release closes the charge only after ForcedMove.
            if phase == ArcRecursionPhase::Early && room.world.is_aral_lane() {
                publish_visible(room, &[source], &batch);
                batch.clear();
                room.ability_wire.defer_legacy_event = Some(event_index);
            }
            hero_wire::arc_recursion::dash(
                &room.world,
                &mut room.ability_wire,
                source,
                phase,
                &mut batch,
            );
            if phase == ArcRecursionPhase::Redash && !room.world.is_aral_lane() {
                hero_wire::arc_recursion::finish_redash(
                    &room.world,
                    &mut room.ability_wire,
                    source,
                    &mut batch,
                );
            }
            publish_visible(room, &[source], &batch);
        }
        Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
            source,
            health_cost,
        }) => {
            if let Some(cost) = hero_wire::alpha::charge_cost(source, health_cost) {
                publish_visible(room, &[source], &[cost]);
            }
        }
        Event::HeroAbility(HeroAbilityEvent::AlphaDash { source, target })
            if hero(room, source, EntityTemplate::Alpha).is_some() =>
        {
            let dash = Message::ability_target_used(
                u32::from(wire_id(source)),
                u32::from(wire_id(target)),
                hero_wire::AlphaAction::Dash as u8,
            );
            let mut batch = vec![dash];
            let end = hero_wire::alpha::end_scan(&mut room.ability_wire, source);
            if end.is_some()
                && let Some(index) = room.world.entities.gameplay_index(source)
            {
                let origin = room.world.entities.position(index);
                batch.push(Message::position(wire_id(source), origin.x, origin.y));
            }
            batch.extend(reveal(room, source, BuffDefinition::Revealed));
            batch.extend(reveal(room, source, BuffDefinition::GloballyVisible));
            batch.extend(end);
            publish_visible(room, &[source, target], &batch);
        }
        Event::HeroAbility(HeroAbilityEvent::AlphaTerminationStarted {
            source,
            release_tick,
            ..
        }) => hero_wire::alpha::reserve(&mut room.ability_wire, source, release_tick),
        Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source })
            if hero(room, source, EntityTemplate::Alpha).is_some() =>
        {
            if hero_wire::alpha::stage_blast(&mut room.ability_wire, source, room.world.tick) {
                return;
            }
            let batch = hero_wire::alpha::detonate(&mut room.ability_wire, source, room.world.tick);
            publish_visible(room, &[source], &batch);
        }
        _ => {}
    }
}

pub(in crate::abilities) fn tick(room: &mut Room) {
    let mut updates = BTreeMap::new();
    hero_wire::arc_recursion::tick(&room.world, &mut room.ability_wire, &mut updates);
    for (source, batch) in updates {
        publish_visible(room, &[source], &batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::{catalog, publish_before_impacts};
    use crate::transport::Delivery;
    use crate::{Opcode, Peer, Rooms};
    use halcyon_protocol::{
        CancelAbilityBody, Fields, HeroSpawnBody, ModifyCooldownBody, ce::KnownQueue,
    };
    use halcyon_sim::{CastTarget, Command, Position, TICK_HZ};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn with_room(test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>)) {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let match_id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                mode: KnownQueue::CasualAral.as_str().into(),
                teams: vec![0, 0, 1, 0, 1, 1],
                difficulty: None,
                talent_levels: vec![],
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        room.world.set_external_bot_driver(true);
        room.world.enable_builtin_hero_kits();
        room.world.tick = 40 * TICK_HZ;
        for (i, template) in [273, 268, 269, 409, 413, 275].into_iter().enumerate() {
            room.world.entities[i].type_id = template;
            let spawn =
                HeroSpawnBody::new(u32::from(template), 0, 1500 + i as u32, 1, 16 + i as u8)
                    .encode();
            room.scene_views[0].declarations(&[spawn]);
        }
        room.visible[0].extend(1..=6);
        room.world.entities.set_position(4, Position::default());
        room.world.entities.set_ability_ranks(4, [1, 2, 1]);
        room.world.entities.set_max_energy(4, 3000.);
        room.world.entities.set_energy(4, 3000.);
        test(&mut room, &mut rx);
    }

    fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect()
    }

    fn applied(messages: &[Message]) -> Vec<(u16, u16, u32)> {
        messages
            .iter()
            .filter_map(|msg| match msg.fields() {
                Ok(Fields::BuffApplication(app)) => Some((
                    app.prefix.definition,
                    app.prefix.duration_bits,
                    app.prefix.instance,
                )),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn ff8a37e1_spear_impact_is_visible_once_and_does_not_invent_a_stun() {
        with_room(|room, rx| {
            let hit = Event::HeroAbility(HeroAbilityEvent::VaryaSpearHit {
                source: 5,
                target: 1,
                projectile: None,
            });
            // Another contact may precede the spear in the same tick.
            // A separate early publication would cross that contact.
            publish_before_impacts(room, std::slice::from_ref(&hit));
            assert!(drain(rx).is_empty());
            let events = [hit];
            let plan = hero_wire::contacts::Plan::prepare(room, &events);
            let project = |room: &mut Room| {
                let mut batch = Vec::new();
                for step in plan.iter() {
                    if let hero_wire::contacts::Step::Project(action) = step {
                        action.seat(
                            &room.world,
                            &mut room.scene_views[0],
                            0,
                            Some(1),
                            |actor| room.visible[0].contains(&actor),
                            &mut batch,
                        );
                    }
                }
                batch
            };
            for id in [1, 5] {
                room.visible[0].remove(&id);
                assert!(project(room).is_empty());
                room.visible[0].insert(id);
            }
            let batch = project(room);
            // #5467. Only the instance comes from this room's allocator.
            assert_eq!(batch.len(), 1);
            assert_eq!(applied(&batch).len(), 1);
            assert_eq!(
                &batch[0].body[..10],
                &[0, 0, 5, 0xdc, 0, 0, 5, 0xe0, 0x34, 0xcc]
            );
            assert!(batch[0].is(Opcode::ApplyBuffCompact));
            assert_eq!(&batch[0].body[14..16], &[3, 0xc6]);
        });
    }

    #[tokio::test]
    async fn ff8a37e1_alpha_follows_a_real_hit_and_explosion_with_visible_actors() {
        with_room(|room, rx| {
            let hit = Event::HeroAbility(HeroAbilityEvent::AlphaDash {
                source: 2,
                target: 6,
            });
            let detonation = Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source: 2 });
            room.visible[0].remove(&6);
            publish_before_impacts(room, std::slice::from_ref(&hit));
            assert!(drain(rx).is_empty());
            room.visible[0].insert(6);
            publish_before_impacts(room, &[hit.clone(), detonation.clone()]);
            let batch = drain(rx);
            // i=10500 and 88857..88861. The detonation has no victim operand.
            assert_eq!(batch.len(), 8);
            assert_eq!(&batch[0].body[..9], &[0, 0, 5, 0xdd, 0, 0, 5, 0xe1, 3]);
            assert_eq!(&batch[3].body[..9], &[0, 0, 5, 0xdd, 255, 255, 255, 255, 4]);
            assert_eq!(
                applied(&batch).iter().map(|v| v.0).collect::<Vec<_>>(),
                [61, 66, 61]
            );
            for (msg, selector) in batch[5..].iter().zip([0, 3, 1]) {
                assert!(msg.is(Opcode::CancelAbility));
                let cancel = CancelAbilityBody::read_exact_or_padded(&msg.body).unwrap();
                assert_eq!((cancel.actor, cancel.reference), (1501, selector));
            }
            room.visible[0].remove(&2);
            publish_before_impacts(room, &[hit.clone(), detonation.clone()]);
            room.visible[0].insert(2);
            room.known_queue = Some(KnownQueue::CasualFive);
            publish_before_impacts(room, &[hit, detonation]);
            assert!(drain(rx).is_empty());
        });
    }

    #[tokio::test]
    async fn ff8a37e1_spear_preserves_the_paid_point_and_never_plays_on_cancel() {
        with_room(|room, rx| {
            let target = CastTarget::Point(Position {
                x: f32::from_bits(0xc0e83716),
                y: f32::from_bits(0x40206810),
            });
            let start = Event::Combat(CombatEvent::CastStarted {
                source: 5,
                slot: AbilitySlot::A,
                target,
                selector_override: None,
                aim_height: None,
                windup_ticks: 22,
                energy_spent: None,
            });
            publish_before_impacts(
                room,
                &[
                    start.clone(),
                    CombatEvent::CastCancelled {
                        source: 5,
                        slot: AbilitySlot::A,
                    }
                    .into(),
                ],
            );
            assert!(drain(rx).is_empty());
            assert!(room.seats[4].native_abilities.pending_spear.is_none());
            publish_before_impacts(
                room,
                &[
                    start,
                    CombatEvent::CastReleased {
                        source: 5,
                        slot: AbilitySlot::A,
                        target,
                        energy_spent: Some(475.),
                    }
                    .into(),
                ],
            );
            let batch = drain(rx);
            assert_eq!(batch.len(), 8);
            // i=5282, 5284 and 5287. Both plays use exactly the same aim.
            assert_eq!(
                &batch[0].body[..12],
                &[0, 0, 5, 0xe0, 0xc3, 0xed, 0x80, 0, 2, 0, 1, 0]
            );
            for (idx, selector) in [(1, 0), (4, 1)] {
                assert!(batch[idx].is(Opcode::PlayPointAbility));
                assert_eq!(
                    &batch[idx].body[..17],
                    &[
                        0, 0, 5, 0xe0, 0xc0, 0xe8, 0x37, 0x16, 0, 0, 0, 0, 0x40, 0x20, 0x68, 0x10,
                        selector
                    ]
                );
            }
            let effects = applied(&batch);
            assert_eq!(
                effects.iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(),
                [(61, 0x4066), (61, 0x4066), (965, 0x3c66)]
            );
        });
    }

    #[tokio::test]
    async fn ff8a37e1_arc_recursion_uses_actual_move_phases_and_preserves_quick_spear() {
        with_room(|room, rx| {
            let advance = |room: &mut Room, ticks: u64| {
                for _ in 0..ticks {
                    let events = room.world.step();
                    publish_before_impacts(room, &events);
                    for (source, batch) in
                        hero_wire::arc_recursion::land(&room.world, &mut room.ability_wire)
                    {
                        publish_visible(room, &[source], &batch);
                    }
                }
            };
            room.world
                .command(
                    5,
                    Command::Cast {
                        slot: AbilitySlot::B,
                        target: CastTarget::SelfCast,
                    },
                )
                .unwrap();
            advance(room, 24);
            let charge = drain(rx);
            let selectors = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(catalog::reply_selector)
                    .collect::<Vec<_>>()
            };
            assert_eq!(selectors(&charge), [4]);
            let start = applied(&charge);
            assert_eq!(
                start.iter().map(|v| v.0).collect::<Vec<_>>(),
                [61, 969, 970, 973, 977, 971, 974]
            );
            let mut quick = 0;
            for (x, expected) in [(2., &[5, 7][..]), (4., &[6][..])] {
                room.world
                    .command(5, Command::MoveTo(Position { x, y: 0. }))
                    .unwrap();
                advance(room, 5);
                let dash = drain(rx);
                assert_eq!(selectors(&dash), expected);
                let buffs = applied(&dash);
                let ready = buffs.iter().find(|v| v.0 == 968).unwrap();
                assert_eq!(ready.1, 0x4100);
                if quick == 0 {
                    quick = ready.2;
                    continue;
                }
                assert_ne!(quick, ready.2);
                let tail = &dash[dash.len() - 5..];
                for (idx, id) in [(0, start[1].2), (2, start[2].2), (3, start[5].2)] {
                    assert_eq!(tail[idx].buff_mutation().unwrap().instance, id);
                }
                let cd = ModifyCooldownBody::read_exact_or_padded(&tail[1].body).unwrap();
                assert_eq!(cd.key, 0x1319279e);
                assert!(cd.value > 0.);
                assert!(tail[4].is(Opcode::CancelAbility));
                assert_eq!(&tail[4].body[..8], &[0, 0, 5, 224, 0, 0, 0, 3]);
            }
            room.world
                .command(
                    5,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(Position { x: 7., y: 0. }),
                    },
                )
                .unwrap();
            advance(room, TICK_HZ);
            let spear = drain(rx);
            assert_eq!(selectors(&spear), [0, 2]);
            assert!(
                spear
                    .iter()
                    .any(|m| m.buff_mutation().is_some_and(|b| b.instance == quick))
            );
            assert!(applied(&spear).iter().any(|v| (v.0, v.1) == (965, 0x3800)));
        });
    }
}
