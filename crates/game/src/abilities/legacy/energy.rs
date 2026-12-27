//! In the three Casual ARAL streams a paid cast starts with a negative
//! 041D on resource 2, before the point/target play and any launch effects.
//! Debit at the validated start or release, independent of the post-tick balance.
use super::super::{NativeCast, catalog};
use super::presentation::{Cast, FreeTiming};
use crate::replication::messages::wire_id;
use crate::{Message, Room};
use halcyon_data::{AbilityParameter, AbilitySlot as DataSlot, EntityTemplate, GameData};
use halcyon_protocol::{ActorResource, ResourceChange};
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

/// ARAL announces the full nominal regen even when it would overfill the
/// pool. In that case paying first gives the client extra energy. Keep the
/// original operand and route the payment and play at their simulation index.
pub(super) fn plan_cast_order(room: &mut Room, events: &[Event]) {
    use halcyon_sim::{ForcedMoveKind, HeroAbilityEvent, ProgressionEvent};
    for view in &mut room.scene_views {
        view.mirror.after_energy_cap = None;
        view.mirror.dash_after_portal = None;
    }
    for (index, event) in events.iter().enumerate() {
        let tail = &events[index + 1..];
        match *event {
            Event::Progression(ProgressionEvent::EnergyRestored { id, energy, .. }) => {
                let Some(seat) = room.world.entities.gameplay_index(id) else {
                    continue;
                };
                if energy >= room.world.entities.max_energy(seat)
                    && let Some(view) = room.scene_views.get_mut(seat)
                {
                    view.mirror.after_energy_cap = tail
                        .iter()
                        .position(|e| match e {
                            Event::Combat(
                                CombatEvent::CastStarted {
                                    source,
                                    energy_spent: Some(_),
                                    ..
                                }
                                | CombatEvent::CastReleased {
                                    source,
                                    energy_spent: Some(_),
                                    ..
                                },
                            ) => *source == id,
                            _ => false,
                        })
                        .map(|offset| index + 1 + offset);
                }
            }
            // A dash started on the far side of Lyra's portal carries the exit
            // as its origin. Publish that anchor only after the relocation.
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Portal,
                destination,
                ..
            }) => {
                if let Some(view) = room
                    .world
                    .entities
                    .gameplay_index(actor)
                    .and_then(|seat| room.scene_views.get_mut(seat))
                {
                    view.mirror.dash_after_portal = tail.iter().position(|e| matches!(e,
                        Event::HeroAbility(HeroAbilityEvent::VaryaDash { source, origin, .. })
                        if *source == actor && *origin == destination
                    )).map(|offset| index + 1 + offset);
                }
            }
            _ => {}
        }
    }
}

pub(in crate::abilities) fn publish(room: &mut Room, event: &Event) {
    publish_from(room, event, None);
}

pub(super) fn publish_from(room: &mut Room, event: &Event, origin: Option<halcyon_sim::Position>) {
    let (source, slot, target, energy_spent) = match *event {
        Event::Combat(
            CombatEvent::CastStarted {
                source,
                slot,
                target,
                energy_spent,
                ..
            }
            | CombatEvent::CastReleased {
                source,
                slot,
                target,
                energy_spent,
            },
        ) => (source, slot, target, energy_spent),
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::HellfireStarted {
            source,
            target,
            cost,
        }) => (source, AbilitySlot::C, target, Some(cost)),
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaSpearStarted {
            source,
            target,
            cost,
        }) => (source, AbilitySlot::A, target, Some(cost)),
        _ => return,
    };
    let Some(i) = room.world.entities.gameplay_index(source) else {
        return;
    };
    let hero = room.world.entities[i].type_id;
    if energy_spent.is_some()
        && let Some(index) = room
            .scene_views
            .get_mut(i)
            .and_then(|v| v.mirror.after_energy_cap.take())
    {
        room.ability_wire.defer_legacy_event = Some(index);
    }
    let cast = Cast {
        index: i,
        slot,
        target,
        cost: energy_spent,
    };
    let free = cast.free_timing(room);
    if energy_spent.is_none() {
        let timing = if matches!(event, Event::Combat(CombatEvent::CastStarted { .. })) {
            FreeTiming::Start
        } else {
            FreeTiming::Release
        };
        // Leave pending input intact until its play is actually due.
        if timing != free.unwrap_or(FreeTiming::Release) {
            if free.is_none()
                && matches!(
                    event,
                    Event::Combat(CombatEvent::CastStarted {
                        windup_ticks: 1..,
                        ..
                    })
                )
            {
                cast.reserve_stop(room);
            }
            return;
        }
    }
    // Stamina and Focus point plays travel with the resource-3 debit.
    if super::stamina::plays_after_debit(hero, slot) {
        return;
    }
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
            .take_if(|p| p.matches(source, slot, target))
    });
    // The channel already consumed its play and up-front energy.
    if hero == EntityTemplate::Varya.as_raw()
        && matches!(slot, AbilitySlot::A | AbilitySlot::C)
        && energy_spent.is_none()
    {
        return;
    }
    // Only known free primary forms or non-energy meters can play here.
    if pending.is_none()
        && energy_spent.is_none()
        && free.is_none()
        && !free_overdrive(room, i, slot, target)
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
    cast.publish(room, play, origin);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::{publish as after_impacts, publish_before_impacts};
    use crate::transport::Delivery;
    use crate::{Opcode, Peer, Rooms};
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
                    wire_buffs: room.wire_buff_instances.clone(),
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
                    // A free overdrive still waits for its normal release.
                    assert!(
                        !std::iter::from_fn(|| rx.try_recv().ok())
                            .flat_map(Delivery::into_records)
                            .any(|m| m.is(opcode) || m.is(Opcode::ModifyActorResource))
                    );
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

    #[tokio::test]
    async fn aral_hellfire_before_a_knockback_uses_the_departure_point() {
        use halcyon_sim::ForcedMoveKind;
        crate::abilities::aral_input_tests::aral(EntityTemplate::Ringo, |room, rx| {
            let origin = Position {
                x: -66.93779,
                y: 8.051166,
            };
            let destination = Position {
                x: -64.951195,
                y: 14.350498,
            };
            room.world.entities.set_position(0, destination);
            room.world.entities.set_ability_ranks(0, [2, 2, 1]);
            for (actor, expected) in [(2, destination), (1, origin)] {
                publish_before_impacts(
                    room,
                    &[
                        CombatEvent::CastStarted {
                            source: 1,
                            slot: AbilitySlot::C,
                            selector_override: None,
                            target: CastTarget::Entity(2),
                            windup_ticks: 20,
                            aim_height: None,
                            energy_spent: Some(115.),
                        }
                        .into(),
                        CombatEvent::ForcedMove {
                            actor,
                            source: 2,
                            kind: ForcedMoveKind::Knockback,
                            origin,
                            destination,
                            speed: 24.,
                            height: 10.,
                            duration_seconds: 0.275,
                            lock: None,
                        }
                        .into(),
                    ],
                );
                let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .collect();
                let play = batch
                    .iter()
                    .position(|m| m.is(Opcode::PlayTargetAbility))
                    .unwrap();
                assert_eq!(
                    batch[play + 1],
                    Message::position(1500, expected.x, expected.y)
                );
            }
        });
    }

    #[tokio::test]
    async fn solo_aral_ringo_hellfire_debits_energy_at_cast_start() {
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
                players: vec![Uuid::new_v4()],
                mode: KnownQueue::BattleRoyaleBotsSolo.as_str().into(),
                teams: vec![0],
                difficulty: None,
                talent_levels: vec![],
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world
            .select_hero(0, EntityTemplate::Ringo.hero_id().unwrap(), data)
            .unwrap();
        room.world.use_aral_lane().unwrap();
        room.world.set_external_bot_driver(true);
        room.world.tick = 30 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(1, Position { x: 4., y: 4. });
        room.world.entities.set_level(0, 6);
        room.world.entities.set_ability_ranks(0, [2, 2, 1]);
        let (tx, mut rx) = mpsc::channel(64);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let enemy_type = room.world.entities[1].type_id;
        room.scene_views[0].declarations(&[
            HeroSpawnBody::new(EntityTemplate::Ringo.as_raw().into(), 0, 1500, 1, 16).encode(),
            HeroSpawnBody::new(enemy_type.into(), 1, 1501, 1, 17).encode(),
        ]);
        room.visible[0].insert(1);
        room.visible[0].insert(2);
        let target = room.world.entities[1].id;
        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Entity(target),
                },
            )
            .unwrap();
        room.tick();
        let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let debit_idx = batch
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|rc| {
                    rc.actor == 1500
                        && rc.resource() == ActorResource::Energy
                        && rc.set_mode == 0
                        && rc.value < 0.0
                })
            })
            .expect("Ringo Hellfire Brew in BattleRoyaleBotsSolo must emit 0x041D energy debit at CastStarted");
        let play_idx = batch
            .iter()
            .position(|m| m.is(Opcode::PlayTargetAbility))
            .expect("Ringo Hellfire Brew must emit 0x0415 at CastStarted");
        assert!(
            debit_idx < play_idx,
            "0x041D debit ({debit_idx}) must precede 0x0415 play ({play_idx})"
        );
    }

    #[tokio::test]
    async fn aral_capped_energy_pulse_precedes_paid_cast() {
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(Arc::clone(GameData::builtin())),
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
        let cap = room.world.entities.max_energy(0);
        let pulse = |energy| {
            Event::Progression(halcyon_sim::ProgressionEvent::EnergyRestored {
                id: 1,
                amount: 3.7935,
                energy,
            })
        };
        let cast = Event::Combat(CombatEvent::CastReleased {
            source: 1,
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
            energy_spent: Some(50.),
        });
        plan_cast_order(&mut room, &[pulse(cap), cast.clone()]);
        assert_eq!(room.scene_views[0].mirror.after_energy_cap, Some(1));
        plan_cast_order(&mut room, &[pulse(cap - 1.), cast.clone()]);
        assert_eq!(room.scene_views[0].mirror.after_energy_cap, None);
        plan_cast_order(&mut room, &[cast, pulse(cap)]);
        assert_eq!(room.scene_views[0].mirror.after_energy_cap, None);

        let exit = Position { x: 6., y: 4. };
        let portal = Event::Combat(CombatEvent::ForcedMove {
            actor: 1,
            source: 3,
            kind: halcyon_sim::ForcedMoveKind::Portal,
            origin: Position::default(),
            destination: exit,
            speed: 0.,
            height: 0.,
            duration_seconds: 0.,
            lock: None,
        });
        let dash = |origin| {
            Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaDash {
                source: 1,
                point: Position::default(),
                origin,
                phase: halcyon_sim::ArcRecursionPhase::Charged,
            })
        };
        plan_cast_order(&mut room, &[portal.clone(), dash(exit)]);
        assert_eq!(room.scene_views[0].mirror.dash_after_portal, Some(1));
        plan_cast_order(&mut room, &[portal, dash(Position::default())]);
        assert_eq!(room.scene_views[0].mirror.dash_after_portal, None);
    }

    #[tokio::test]
    async fn aral_same_tick_level_up_precedes_cast_energy_debit() {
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
        room.phase(crate::RoomPhase::Running);
        room.world
            .select_hero(0, EntityTemplate::Magnus.hero_id().unwrap(), data)
            .unwrap();
        room.world.use_aral_lane().unwrap();
        room.world.set_external_bot_driver(true);
        // Magnus A has 0-tick windup and DebitAt::Release in ARAL, so queueing
        // the cast right before a 1 Hz PeriodicIncome boundary runs `LevelUp`
        // (SpawnersAndEconomy) and `CastReleased` (ActorTurns) in the same tick.
        room.world.tick = 73 * TICK_HZ - 1;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(1, Position { x: 4., y: 4. });
        room.world.entities.set_level(0, 4);
        room.world.entities.set_ability_ranks(0, [2, 1, 0]);
        let need = room
            .world
            .native_xp_required(4)
            .expect("ARAL XP requirement for level 4");
        room.world.entities.set_xp(0, need);
        let mut vitals = room.world.entities.vitals(0);
        vitals.energy = (vitals.max_energy * 0.5).max(100.0);
        room.world.entities.set_vitals(0, vitals);
        let (tx, mut rx) = mpsc::channel(64);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let enemy_type = room.world.entities[1].type_id;
        room.scene_views[0].declarations(&[
            HeroSpawnBody::new(EntityTemplate::Magnus.as_raw().into(), 0, 1500, 4, 16).encode(),
            HeroSpawnBody::new(enemy_type.into(), 1, 1501, 4, 17).encode(),
        ]);
        room.visible[0].insert(1);
        room.visible[0].insert(2);
        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 4., y: 4. }),
                },
            )
            .unwrap();
        room.tick();
        let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let level_idx = batch
            .iter()
            .position(|m| m.is(Opcode::LevelUp))
            .expect("hero 0 should emit 0x0434 LevelUp on periodic income tick");
        let debit_idx = batch
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|rc| {
                    rc.actor == 1500
                        && rc.resource() == ActorResource::Energy
                        && rc.set_mode == 0
                        && rc.value < 0.0
                })
            })
            .expect("hero 0 cast must emit 0x041D energy debit");
        assert!(
            level_idx < debit_idx,
            "0x0434 LevelUp ({level_idx}) must precede same-tick cast 0x041D debit ({debit_idx})"
        );
    }

    #[tokio::test]
    async fn aral_amael_b_same_tick_level_up_keeps_level_debit_play_reveal_dash_order() {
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
        room.phase(crate::RoomPhase::Running);
        room.world
            .select_hero(0, EntityTemplate::Amael.hero_id().unwrap(), data)
            .unwrap();
        room.world.use_aral_lane().unwrap();
        room.world.set_external_bot_driver(true);
        room.world.tick = 73 * TICK_HZ - 1;
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(1, Position { x: 4., y: 4. });
        room.world.entities.set_level(0, 4);
        room.world.entities.set_ability_ranks(0, [2, 1, 0]);
        let need = room
            .world
            .native_xp_required(4)
            .expect("ARAL XP requirement for level 4");
        room.world.entities.set_xp(0, need);
        let mut vitals = room.world.entities.vitals(0);
        vitals.energy = (vitals.max_energy * 0.5).max(100.0);
        room.world.entities.set_vitals(0, vitals);
        let (tx, mut rx) = mpsc::channel(64);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let enemy_type = room.world.entities[1].type_id;
        room.scene_views[0].declarations(&[
            HeroSpawnBody::new(EntityTemplate::Amael.as_raw().into(), 0, 1500, 4, 16).encode(),
            HeroSpawnBody::new(enemy_type.into(), 1, 1501, 4, 17).encode(),
        ]);
        room.visible[0].insert(1);
        room.visible[0].insert(2);
        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 4., y: 4. }),
                },
            )
            .unwrap();
        // Step until Amael B releases; ensure the level-up lands on the release tick.
        let mut batch = Vec::new();
        for step in 0..TICK_HZ {
            if step > 0 {
                room.world.tick = 73 * TICK_HZ - 1;
                room.world.entities.set_xp(0, need);
            }
            room.tick();
            batch = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            if batch.iter().any(|m| m.is(Opcode::PlayPointAbility)) {
                break;
            }
        }
        let level_idx = batch
            .iter()
            .position(|m| m.is(Opcode::LevelUp))
            .expect("Amael should emit 0x0434 LevelUp on the release tick");
        let debit_idx = batch
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|rc| {
                    rc.actor == 1500
                        && rc.resource() == ActorResource::Energy
                        && rc.set_mode == 0
                        && rc.value < 0.0
                })
            })
            .expect("Amael B must emit 0x041D energy debit");
        let play_idx = batch
            .iter()
            .position(|m| m.is(Opcode::PlayPointAbility))
            .expect("Amael B must emit 0x0416 Point/1");
        let dash_idx = batch
            .iter()
            .position(|m| m.is(Opcode::AutoMoveTo))
            .expect("Amael B must emit 0x0403 Dash");
        assert!(
            level_idx < debit_idx && debit_idx + 1 == play_idx && play_idx < dash_idx,
            "expected LevelUp ({level_idx}) < debit ({debit_idx}) immediately before play ({play_idx}) < dash ({dash_idx})"
        );
    }
}
