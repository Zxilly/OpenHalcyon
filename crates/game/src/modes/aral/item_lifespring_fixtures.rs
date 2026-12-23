//! Untimed Lifespring controller 300. Only additive HP writes are replayed.
use super::*;
use crate::modes::aral::{fixtures::indexed, opening};
use crate::replication::{hero_progress, messages};
use crate::transport::recording;
use halcyon_protocol::{ActorDeadBody, HeroDeathState, HeroSpawnBody};
use halcyon_sim::{BasicItem, CombatEvent, HealKind, TICK_HZ};

const OWNER: usize = 1;
const ID: u32 = 2;
const ACTOR: u32 = 1501;

fn sample(game: u8, packet: usize) -> Message {
    indexed(include_str!("fixtures/lifespring_pulses.tsv"))
        .find_map(|(g, i, m)| (g == game && i == packet).then_some(m))
        .unwrap()
}

fn pulses(world: &World, events: &[Event]) -> Batch {
    let mut out = Vec::new();
    for event in events {
        messages::append_combat(&mut out, world, event, |id| id == ID);
    }
    out.retain(|m| {
        ResourceChange::read(m)
            .is_some_and(|r| r.actor == ACTOR && r.resource() == ActorResource::Hp)
    });
    out.iter_mut().for_each(Message::pad_transport_body);
    out
}

#[test]
fn lifespring_dead_actor_pulses_track_maximum_without_triggering_recovery_or_respawn() {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_gold(OWNER, 50_000);
    world.entities.set_hp(OWNER, 0.);
    world.entities.set_respawn(OWNER, 5 * TICK_HZ);
    world.purchase(ID, BasicItem::Pulseweave).unwrap();
    world.entities.set_max_hp(OWNER, 3463.08);
    let mut seen = Vec::new();
    for age in 1..5 * TICK_HZ {
        if age == TICK_HZ / 2 {
            world.entities.set_max_hp(OWNER, 3613.08);
        }
        let events = world.step();
        let messages = pulses(&world, &events);
        assert_eq!(world.entities.hp(OWNER), 0.);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::Heal { target: ID, .. })))
        );
        if (age - 1).is_multiple_of(TICK_HZ / 2) {
            assert_eq!(messages.len(), 1);
            assert!(recording::is_recordable_message(messages[0].clone()));
            seen.extend(messages);
        } else {
            assert!(messages.is_empty());
        }
    }
    assert_eq!(seen.len(), 10);
    for (pulse, index) in seen.iter().zip([62200, 62261, 62303, 62396, 62538]) {
        assert_eq!(*pulse, sample(4, index));
    }
    world.step();
    assert_eq!(world.entities.hp(OWNER), world.entities.max_hp(OWNER));
    let after = world.step();
    assert!(pulses(&world, &after).is_empty());
}

#[test]
fn lifespring_and_aral_regen_share_the_starting_deficit_on_each_coincident_pulse() {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world
        .select_hero(OWNER, "Hero016", halcyon_data::GameData::builtin())
        .unwrap();
    world.entities.set_level(OWNER, 12);
    world.entities.set_gold(OWNER, 50_000);
    // Match 04, Rona. Synchronize 300's initial pulse with 123, then
    // sample three consecutive pairs around her 9.95 HP base update.
    world.tick = 7;
    world.purchase(ID, BasicItem::Pulseweave).unwrap();
    world
        .entities
        .set_position(OWNER, halcyon_sim::Position::default());
    world.entities.set_max_hp(OWNER, 3613.08);
    let expected = [75343, 75351, 75461, 75465, 75495, 75530, 75534].map(|i| sample(4, i));
    let missing = ResourceChange::read(&expected[0]).unwrap().value / 0.0075;
    let mut hp = world.entities.max_hp(OWNER) - missing;
    world.entities.set_hp(OWNER, hp);
    let mut sent = Vec::new();
    for age in 0..=TICK_HZ {
        let start = sent.len();
        for event in world.step() {
            if !hero_progress::append(&world, &mut sent, &event, |id| id == ID) {
                messages::append_combat(&mut sent, &world, &event, |id| id == ID);
            }
        }
        sent.retain(|message| {
            ResourceChange::read(message)
                .is_some_and(|r| r.actor == ACTOR && r.resource() == ActorResource::Hp)
        });
        match age {
            0 | 10 | 20 => assert_eq!(sent.len() - start, 2),
            12 => assert_eq!(sent.len() - start, 1),
            _ => assert_eq!(sent.len(), start),
        }
        for message in &expected[start..sent.len()] {
            hp += ResourceChange::read(message).unwrap().value;
        }
        assert_eq!(world.entities.hp(OWNER), hp, "age {age}");
    }
    sent.iter_mut().for_each(Message::pad_transport_body);
    assert_eq!(sent, expected);
}

#[test]
fn lifespring_recomputes_missing_hp_and_sends_the_operand_once() {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_gold(OWNER, 50_000);
    let held = world.purchase(ID, BasicItem::Lifespring).unwrap().granted;
    world.entities.set_max_hp(OWNER, 3898.4);
    let first = ResourceChange::read(&sample(0, 79465)).unwrap();
    let second = ResourceChange::read(&sample(0, 79576)).unwrap();
    let baseline = ResourceChange::read(&sample(0, 79503)).unwrap();
    let hp = 3898.4 - first.value / 0.0075;
    world.entities.set_hp(OWNER, hp);
    let events = world.step();
    let first_local = pulses(&world, &events);
    assert_eq!(first_local.len(), 1);
    let read = ResourceChange::read(&first_local[0]).unwrap();
    assert_eq!(read.actor, ACTOR);
    assert!((read.value - first.value).abs() < 0.00001);
    assert_eq!(read.flags, first.flags);
    assert_eq!(read.set_mode, first.set_mode);
    let restored = world.entities.hp(OWNER) - hp;
    assert!((restored - first.value).abs() < 0.0002);
    assert!(events.iter().any(|e| matches!(e,
        Event::Combat(CombatEvent::Heal { target: ID, kind: HealKind::LifespringPulse, amount, .. })
            if *amount == restored
    )));
    // #79503 is the separate 2% map pulse between the two item updates.
    let current = world.entities.hp(OWNER);
    assert!(((3898.4 - current) * 0.02 - baseline.value).abs() < 0.00001);
    world.entities.set_hp(OWNER, current + baseline.value);
    world.tick += TICK_HZ / 2 - 1;
    let events = world.step();
    let next = pulses(&world, &events);
    assert_eq!(next.len(), 1);
    assert!((ResourceChange::read(&next[0]).unwrap().value - second.value).abs() < 0.00001);
    world.entities.set_hp(OWNER, 3798.4);
    world.tick += TICK_HZ / 2 - 1;
    let events = world.step();
    assert!(pulses(&world, &events).is_empty());
    assert_eq!(world.entities.hp(OWNER), 3798.4);
    world.sell_item(ID, held.instance).unwrap();
    world.entities.set_hp(OWNER, 100.);
    world.tick += TICK_HZ / 2 - 1;
    let events = world.step();
    assert!(pulses(&world, &events).is_empty());
}

#[tokio::test]
async fn lifespring_reversed_pairs_preserve_the_same_deficit_in_the_client_mirror() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let start = opening(&mut room, 0, None);
    room.scene_views[0].declarations(&start);
    room.world.entities.set_max_hp(OWNER, 3613.08);
    let maximum = room.world.entities.max_hp(OWNER);
    let mut hp = maximum - ResourceChange::read(&sample(4, 80703)).unwrap().value / 0.02;
    let room = &mut *room;
    let mirror = &mut room.scene_views[0].mirror;
    mirror.get_mut(ID).unwrap().last_known_hp = hp;
    // These four Rona pairs follow the map-wide descending pass. Check
    // their recorded order without imposing it on the normal host path.
    for (tick, map, item) in [
        (8, 80703, 80705),
        (18, 80743, 80745),
        (28, 80844, 80846),
        (38, 80891, 80893),
    ] {
        let pair = [sample(4, map), sample(4, item)];
        let missing = maximum - hp;
        let nominal_map = missing * 0.02;
        let nominal_item = missing * 0.0075;
        assert_eq!(ResourceChange::read(&pair[0]).unwrap().value, nominal_map);
        assert_eq!(ResourceChange::read(&pair[1]).unwrap().value, nominal_item);
        mirror.observe_frame(&pair, tick, 0, Some(&room.world));
        hp += nominal_item;
        hp += nominal_map;
        assert_eq!(mirror.get(ID).unwrap().last_known_hp, hp);
        if tick == 18 {
            mirror.observe_frame(&[sample(4, 80774)], 20, 0, Some(&room.world));
            hp += 9.95;
        }
    }
}

#[tokio::test]
async fn lifespring_mirror_preserves_dead_hp_across_nominal_writes_until_actor_undead() {
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let start = opening(&mut room, 0, None);
    room.scene_views[0].declarations(&start);
    let mirror = &mut room.scene_views[0].mirror;
    let pulse = sample(4, 62200);
    let barrier = ResourceChange {
        actor: ACTOR,
        value: 17.,
        index: ActorResource::Barrier.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message();
    mirror.observe_flush(&[sample(4, 61742), pulse.clone()], 10);
    // Phase four applies shields before the final flush, which skips them.
    mirror.observe_sent(&barrier, 10);
    let dead = mirror.get(ID).unwrap();
    assert!(dead.dead);
    assert_eq!(dead.last_known_hp, 0.);
    assert_eq!(dead.shields.barrier, 17.);
    mirror.observe_flush(
        &[
            ActorDeadBody { actor: ACTOR }.encode_padded(),
            sample(4, 67222),
        ],
        11,
    );
    assert_eq!(mirror.get(ID).unwrap().last_known_hp, 0.);
    let respawn = sample(4, 67267);
    let (body, _) = halcyon_protocol::ActorRespawnBody::read_with_padding(&respawn.body).unwrap();
    let position = halcyon_sim::Position {
        x: body.position[0],
        y: body.position[2],
    };
    mirror.mark_respawn_emitted(ID, position, 12, Some(1000.));
    mirror.observe_flush(&[respawn, pulse.clone()], 12);
    let live = mirror.get(ID).unwrap();
    assert!(!live.dead);
    assert_eq!(
        live.last_known_hp,
        1000. + ResourceChange::read(&pulse).unwrap().value
    );

    room.world.entities.set_hp(OWNER, 0.);
    room.world.entities.set_respawn(OWNER, 4 * TICK_HZ);
    room.world.entities.set_gold(OWNER, 50_000);
    room.world.purchase(ID, BasicItem::Pulseweave).unwrap();
    room.world.step();
    let tick = room.world.tick;
    let corpse = [sample(4, 61742), sample(4, 62200)];
    room.scene_views[0].mirror.observe_flush(&corpse, tick);
    let checkpoint =
        recording::keyframe::Snapshot::capture(&room, 0, tick).render_observed(&corpse);
    for snapshot in [room.spawn_view(None), room.spawn_view(Some(1)), checkpoint] {
        let hero = snapshot
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .filter_map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
            .find(|h| h.actor == ACTOR)
            .unwrap();
        assert_eq!(hero.hp, 0.);
        assert_ne!(hero.death_state, HeroDeathState::Alive);
        assert!(
            !snapshot
                .iter()
                .filter_map(ResourceChange::read)
                .any(|r| r.actor == ACTOR
                    && r.resource() == ActorResource::Hp
                    && r.set_mode == 0
                    && r.value > 0.)
        );
    }
}

#[tokio::test]
async fn lifespring_and_aral_regen_reach_declared_seats_and_observer_once_while_dead() {
    use crate::transport::Delivery;
    use tokio::sync::mpsc;
    let (rooms, id) = aral_room();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut observer) = mpsc::channel(64);
    room.observers.get_mut(&grant).unwrap().live = Some(tx);
    room.world
        .select_hero(3, "Ringo", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.set_aral_income_phase(0);
    let start = opening(&mut room, 0, None);
    let mut peers = [0, OWNER].map(|seat| {
        room.scene_views[seat].declarations(&start);
        room.scene_views[seat].accept_guard_links(&start);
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
    let tick = room.world.tick;
    for seat in [0, OWNER] {
        assert!(room.scene_views[seat].knows(ID));
        room.scene_views[seat]
            .mirror
            .observe_flush(&[sample(4, 61742)], tick);
    }
    room.world.entities.set_hp(OWNER, 0.);
    room.world.entities.set_respawn(OWNER, tick + 5 * TICK_HZ);
    room.world.entities.set_gold(OWNER, 50_000);
    room.world.purchase(ID, BasicItem::Pulseweave).unwrap();
    room.world.entities.set_max_hp(OWNER, 3463.08);
    let _ = room.world.take_actor_deltas();
    let events = room.tick_capturing_events();
    assert_eq!(pulses(&room.world, &events), [sample(4, 62200)]);
    // 04 #62251 changes maximum HP before controller 123 fires at #62438.
    room.world.entities.set_max_hp(OWNER, 3613.08);
    while room.world.tick < TICK_HZ / 2 {
        room.tick();
    }
    let expected = [sample(4, 62200), sample(4, 62438)];
    let verify = |batch: Batch| {
        let mut hits = batch
            .into_iter()
            .filter(|m| {
                ResourceChange::read(m).is_some_and(|r| {
                    r.actor == ACTOR && r.resource() == ActorResource::Hp && r.set_mode == 0
                })
            })
            .collect::<Batch>();
        hits.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(hits, expected);
    };
    for (seat, rx) in [0, OWNER].into_iter().zip(&mut peers) {
        verify(
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect(),
        );
        let actor = room.scene_views[seat].mirror.get(ID).unwrap();
        assert!(actor.dead);
        assert_eq!(actor.last_known_hp, 0.);
    }
    verify(
        std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect(),
    );

    // 04 #43941 and #43999..44001. A fallen Ringo still receives the
    // energy operand immediately after XP on every declared stream.
    let sample = |index| {
        indexed(include_str!("fixtures/hero_energy.tsv"))
            .find_map(|(g, i, m)| (g == 4 && i == index).then_some(m))
            .unwrap()
    };
    let tick = 40 * TICK_HZ - 1;
    room.world.tick = tick;
    room.world.entities.set_level(3, 9);
    room.world.entities.set_gold(3, 50_000);
    room.world.entities.set_hp(3, 0.);
    room.world.entities.set_respawn(3, tick + 5 * TICK_HZ);
    room.world.purchase(4, BasicItem::HalcyonChargers).unwrap();
    room.world.entities.set_energy(3, 100.);
    for seat in [0, OWNER] {
        room.scene_views[seat]
            .mirror
            .observe_flush(&[sample(43941)], tick);
    }
    let _ = room.world.take_actor_deltas();
    room.tick();
    let expected = [43999, 44000, 44001].map(sample);
    let verify = |batch: Batch| {
        let mut hits = batch
            .into_iter()
            .filter(|m| {
                ResourceChange::read(m).is_some_and(|r| {
                    r.actor == 1503
                        && matches!(
                            r.resource(),
                            ActorResource::SpendableGold
                                | ActorResource::Experience
                                | ActorResource::Energy
                        )
                })
            })
            .collect::<Batch>();
        hits.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(hits, expected);
    };
    for rx in &mut peers {
        verify(
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect(),
        );
    }
    verify(
        std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect(),
    );
    assert_eq!(room.world.entities.energy(3), 100.);
    assert_eq!(room.world.entities.hp(3), 0.);
}
