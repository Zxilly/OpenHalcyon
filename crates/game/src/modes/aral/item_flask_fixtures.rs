//! Game 01 #15324..15970. The barrier survives all five seconds untouched.
use super::*;
use crate::modes::aral::{fixtures::indexed, opening};
use crate::transport::{Delivery, recording};
use halcyon_protocol::{BuffDefinition, Fields, HeroSpawnBody, ImpactBody};
use halcyon_sim::{CombatEvent, Command, HealKind, TICK_HZ};
use tokio::sync::mpsc;

const OWNER: usize = 2;
const ACTOR: u32 = 1502;

fn flask_message(m: &Message) -> bool {
    match m.known_opcode() {
        Some(Opcode::ItemActivated | Opcode::RequestActivateItemSelf) => true,
        Some(Opcode::ApplyBuffCompact) => matches!(m.fields(), Ok(Fields::BuffApplication(app))
            if app.prefix.definition == BuffDefinition::ItemHealingFlask.as_raw()),
        Some(Opcode::ModifyActorResource) => ResourceChange::read(m).is_some_and(|r| {
            r.actor == ACTOR
                && matches!(r.resource(), ActorResource::Barrier | ActorResource::Energy)
        }),
        Some(Opcode::HealthImpact) => ImpactBody::read_body(&m.body)
            .is_ok_and(|hit| hit.source == ACTOR && hit.target == ACTOR),
        _ => false,
    }
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Batch {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .filter(flask_message)
        .collect()
}

fn compare(mut batch: Batch, recorded: &[Message]) {
    batch.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(batch.len(), recorded.len(), "{batch:?}");
    for (local, original) in batch.into_iter().zip(recorded) {
        let mut expected = original.clone();
        if let Ok(Fields::BuffApplication(mut app)) = original.fields() {
            let Ok(Fields::BuffApplication(current)) = local.fields() else {
                panic!("Flask effect missing before {local:?}")
            };
            app.prefix.instance = current.prefix.instance;
            expected = app.to_message().unwrap();
        }
        assert_eq!(local, expected);
        assert!(recording::is_recordable_message(local));
    }
}

#[tokio::test]
async fn full_health_flask_reaches_owner_witness_and_observer_once_and_stays_hidden_in_fog() {
    let original: Batch = indexed(include_str!("fixtures/flask_pulses.tsv"))
        .map(|r| r.2)
        .collect();
    assert_eq!(original.len(), 38);
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut observer) = mpsc::channel(64);
    room.observers.get_mut(&grant).unwrap().live = Some(tx);
    let start = opening(&mut room, 0, None);
    let mut peers = [0, OWNER, 1].map(|seat| {
        room.scene_views[seat].declarations(&start);
        room.scene_views[seat].accept_guard_links(&start);
        assert!(room.scene_views[seat].knows(3));
        let (tx, rx) = mpsc::channel(64);
        room.seats[seat].peers[1] = Some(crate::Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: tokio::sync::watch::channel(false).0,
        });
        rx
    });
    room.tick();
    for rx in &mut peers {
        while rx.try_recv().is_ok() {}
    }
    while observer.try_recv().is_ok() {}
    assert!(room.visible[0].contains(&3) && !room.visible[1].contains(&3));
    let actors = &mut room.world.entities;
    actors.set_level(OWNER, 5);
    actors.set_max_energy(OWNER, 608.);
    actors.set_energy(OWNER, 608.);
    let hp = actors.max_hp(OWNER);
    actors.set_hp(OWNER, hp);
    room.world
        .command(3, Command::ActivateHealingFlask { instance: 2000 })
        .unwrap();
    let mut streams: [Batch; 3] = Default::default();
    let mut observed = vec![];
    for age in 1..=6 * TICK_HZ {
        let events = room.tick_capturing_events();
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Heal {
                target: 3,
                kind: HealKind::FlaskPulse,
                ..
            })
        )));
        for (rx, batch) in peers.iter_mut().zip(&mut streams) {
            batch.extend(drain(rx));
        }
        observed.extend(
            std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .filter(flask_message),
        );
        if age == TICK_HZ {
            let effects = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(|m| match m.fields() {
                        Ok(Fields::BuffApplication(app))
                            if app.prefix.target == ACTOR
                                && app.prefix.definition
                                    == BuffDefinition::ItemHealingFlask.as_raw() =>
                        {
                            Some((app.prefix.instance, app.prefix.duration()))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let [(instance, 5.)] = effects(&streams[0])[..] else {
                panic!("expected one full-duration Flask declaration")
            };
            for team in [None, Some(0)] {
                let reconnect = room.spawn_view(team);
                assert_eq!(effects(&reconnect), [(instance, 4.)]);
                let barriers = reconnect
                    .iter()
                    .filter_map(ResourceChange::read)
                    .filter(|r| r.actor == ACTOR && r.resource() == ActorResource::Barrier)
                    .map(|r| (r.set_mode, r.value))
                    .collect::<Vec<_>>();
                assert_eq!(barriers, []);
                let declared = reconnect
                    .iter()
                    .filter(|m| m.is(Opcode::HeroSpawn))
                    .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
                    .find(|spawn| spawn.actor == ACTOR)
                    .unwrap();
                assert_eq!((declared.barrier, declared.max_barrier), (255., 255.));
            }
            assert!(effects(&room.spawn_view(Some(1))).is_empty());
        }
    }
    let [mut witness, owner, enemy] = streams;
    // Retail ARAL captures (ff8a37e1 #13690, 8033dd36 #14820) keep Flask
    // activation/buff hidden in fog while streaming its barrier/energy/heal
    // pulses on declared heroes so client bars stay authoritative.
    compare(enemy, &original[2..]);
    assert!(witness.remove(0).is(Opcode::RequestActivateItemSelf));
    compare(witness, &original);
    compare(owner, &original[1..]);
    // A spectator without an active native scene gets combat updates only.
    compare(observed, &original[2..]);
}
