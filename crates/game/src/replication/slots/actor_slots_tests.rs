use super::*;
use halcyon_sim::LifecycleEvent;

#[test]
fn declaration_preserves_hero_and_live_minion_indices_across_scenes() {
    let mut world = halcyon_sim::World::new(7, 1);
    let mut slots = ActorSlots::from_roster(&world.entities);
    for entity in world.entities.iter_views().take(10) {
        let hero = slots.declaration(&world, entity, &[], None).unwrap();
        assert_eq!(hero.opcode, crate::wire_opcode::HeroSpawn);
        let expected = [14, 19, 15, 20, 16, 21, 17, 22, 18, 23];
        assert_eq!(hero.body[745], expected[(entity.id - 1) as usize]);
    }
    while world.tick < 900 {
        world.step();
    }
    let indices: Vec<_> = world
        .entities
        .iter_views()
        .filter(|entity| entity.kind == Kind::Minion)
        .map(|entity| {
            let spawn = slots.declaration(&world, entity, &[], None).unwrap();
            assert_eq!(
                (spawn.opcode, spawn.body.len()),
                (crate::wire_opcode::EntitySpawn, 122)
            );
            assert_eq!(spawn.body[117], 0);
            assert_eq!(spawn.body[120], [1, 4][entity.team as usize]);
            assert_eq!(spawn.body[121], entity.team + 1);
            assert_eq!(spawn.body[36..40], entity.hp().to_be_bytes());
            assert_eq!(spawn.body[40..44], entity.max_hp().to_be_bytes());
            (entity.id, spawn.body[116])
        })
        .collect();
    assert_eq!(indices.len(), 8);
    let [(dead, released), (living, stable), ..] = indices.as_slice() else {
        panic!()
    };
    world
        .entities
        .set_hp(world.entities.gameplay_index(*dead).unwrap(), 0.0);
    let index = world.entities.iter().position(|e| e.id == *living).unwrap();
    world
        .entities
        .set_hp(index, world.entities.hp(index) - 25.0);
    let living = world.entities.view(index);
    slots.retain_living(&world.entities);
    let snapshot = slots.declaration(&world, living, &[], None).unwrap();
    assert_eq!(snapshot.body[116], *stable);
    assert_eq!(snapshot.body[36..40], living.hp().to_be_bytes());
    assert_eq!(snapshot.body[40..44], living.max_hp().to_be_bytes());
    assert_eq!(slots.minion(4000), Some(*released));
}

#[test]
fn solo_birth_uses_route_defaults_and_rejoin_keeps_slot_with_current_health() {
    let mut world = World::new(7, 10);
    world.use_solo_mid_lane().unwrap();
    let mut slots = ActorSlots::from_roster(&world.entities);
    for _ in 0..19 * halcyon_sim::TICK_HZ {
        world.step();
    }
    for index in 0..world.entities.len() {
        let e = world.entities.view(index);
        if e.kind != Kind::Minion {
            continue;
        }
        let birth = slots.declaration_at(&world, e, &[], None, true).unwrap();
        let b = &birth.body;
        assert!(compact::recordable_minion_birth(b));
        assert_eq!(
            b[12..16],
            ((if e.solo_side() == 0 { 70f32 } else { 75f32 })
                * (if e.team == 0 { -1. } else { 1. }))
            .to_be_bytes()
        );
        assert_eq!(b[16..20], 0x3d75_be29u32.to_be_bytes());
        assert_eq!(b[24..36], [0, 0, 0, 0, 0, 0, 0, 0, 0x3f, 0x80, 0, 0]);
        assert_eq!(b[36..88], [0; 52]);
        assert_eq!(
            [b[117], b[119], b[120], b[121]],
            [
                1,
                1,
                (3 * e.team as i8 + 1 + e.solo_side()) as u8,
                e.team + 1
            ]
        );
        world.entities.set_hp(index, e.hp() - 17.);
        let live = world.entities.view(index);
        for fresh in [false, true] {
            let snapshot = slots
                .declaration_at(&world, live, &[], None, fresh)
                .unwrap();
            assert_eq!(snapshot.body[116], b[116]);
            assert_eq!(snapshot.body[117], 0);
            assert_eq!(snapshot.body[36..40], 558f32.to_be_bytes());
            assert_eq!(snapshot.body[40..44], 575f32.to_be_bytes());
            assert!(!compact::recordable_minion_birth(&snapshot.body));
        }
        let hp = live.max_hp() + 100.;
        world.entities.set_hp(index, hp);
        world.entities.set_max_hp(index, hp);
        let live = world.entities.view(index);
        assert_eq!(
            slots
                .declaration_at(&world, live, &[], None, true)
                .unwrap()
                .body[117],
            0
        );
    }
}

#[test]
fn captured_blackclaw_uses_the_same_mid_lane_entity_on_birth_and_rejoin() {
    use crate::transport::recording::is_recordable_message;
    use halcyon_data::EntityTemplate;

    let mut world = World::new(7, 10);
    world.use_solo_mid_lane().unwrap();
    let mut slots = ActorSlots::from_roster(&world.entities);
    for _ in 0..19 * halcyon_sim::TICK_HZ {
        world.step();
    }
    for team in [0, 1] {
        let index = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == team)
            .unwrap();
        world.entities[index].type_id = EntityTemplate::BlackclawCaptured.as_raw();
        world.entities.set_max_hp(index, 16000.);
        world.entities.set_hp(index, 16000.);
        let actor = world.entities.view(index);
        let birth = slots
            .declaration_at(&world, actor, &[], None, true)
            .unwrap();
        assert!(birth.is(crate::Opcode::EntitySpawn));
        let mut body = EntitySpawnBody::read_body(&birth.body).unwrap();
        assert_eq!(body.template, 333);
        assert_eq!(body.skin, 0x4dd5_b7d0);
        let mut wrong_skin = body.clone();
        wrong_skin.skin = 0xeb39_ce55;
        assert!(!is_recordable_message(wrong_skin.encode()));
        assert_eq!(body.actor, u32::from(messages::wire_id(actor.id)));
        assert_eq!((body.lane_index, body.team_index), (1 + 3 * team, team + 1));
        assert_eq!((body.hp, body.max_hp), (16000., 16000.));
        assert!(is_recordable_message(birth));
        let rejoin = slots.declaration(&world, actor, &[], None).unwrap();
        assert_eq!(body.encode(), rejoin);
        body.lane_index += 1;
        assert!(!is_recordable_message(body.encode()));
    }
}

#[test]
fn solo_hero_declarations_keep_identity_separate_from_initial_team_flags() {
    let world = halcyon_sim::World::new(7, 1);
    let mut slots = ActorSlots::from_roster(&world.entities);
    for actor in world.entities.iter_views().filter(|e| e.kind == Kind::Hero) {
        let first = slots.declaration(&world, actor, &[], None).unwrap();
        let mut later = World::new(0, 1);
        later.tick = 90;
        let late = slots.declaration(&later, actor, &[], None).unwrap();
        for m in [&first, &late] {
            let selector = u32::from_be_bytes(m.body[709..713].try_into().unwrap());
            assert_eq!(
                selector,
                if actor.id == 1 {
                    u32::MAX
                } else {
                    u32::from(actor.team)
                }
            );
            assert_eq!(&m.body[741..745], &[255; 4]);
            assert_eq!(m.body[745], first.body[745]);
        }
        assert_eq!(&first.body[713..721], &[1; 8]);
        let mut flags = [0; 8];
        flags[1 + actor.team as usize] = 15;
        assert_eq!(&first.body[721..729], &flags);
        assert_eq!(&late.body[713..729], &[0; 16]);
    }
}

#[tokio::test]
async fn replication_defers_unregistered_actors_until_a_slot_is_free() {
    use crate::{Peer, host::manager::Rooms, replication::messages::wire_id};
    use halcyon_sim::Event;
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    // The room derives its simulation seed from the match ID.
    let match_id = Uuid::from_u128(7);
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id,
            players: vec![Uuid::new_v4()],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let room = rooms.room(match_id).unwrap();
    let mut room = room.lock().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    room.seats[0].control_world = true;
    room.seats[0].peers[1] = Some(Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 0,
        tx,
        stalled: watch::channel(false).0,
    });
    while room.world.tick < 900 {
        room.world.step();
    }
    let minion = room
        .world
        .entities
        .iter_views()
        .find(|e| e.team == 0 && e.kind == Kind::Minion)
        .unwrap();
    let id = minion.id;
    let pos = minion.position();
    let position = halcyon_sim::Position {
        x: pos.x + 0.01,
        y: pos.y,
    };
    let minion_idx = room.world.entities.gameplay_index(id).unwrap();
    room.world.entities.set_position(minion_idx, position);
    let move_event = Event::Lifecycle(LifecycleEvent::Move { id, position });
    for slot in FIRST_MINION_SLOT..FIRST_CHILD_SLOT {
        assert_eq!(room.solo_slots.minion(1000 + u32::from(slot)), Some(slot));
    }
    room.replicate(std::slice::from_ref(&move_event));
    let batch = rx.try_recv().unwrap().into_records();
    assert!(
        batch
            .iter()
            .all(|m| !m.is(crate::Opcode::EntitySpawn) || m.body[116] < FIRST_MINION_SLOT)
    );
    assert!(batch.iter().all(|m| !m.is(crate::Opcode::MoveToCorrection)));
    assert!(!room.visible[0].contains(&id));
    assert!(
        room.world
            .entities
            .iter_views()
            .any(|e| e.id == id && e.hp() > 0.0)
    );

    room.solo_slots.released(1052);
    room.replicate(&[move_event]);
    let batch = rx.try_recv().unwrap().into_records();
    let birth = &batch[0];
    assert!(birth.is(crate::Opcode::EntitySpawn));
    assert_eq!(birth.body[116], FIRST_MINION_SLOT);
    assert_eq!(birth.body[8..12], u32::from(wire_id(id)).to_be_bytes());
    let movement = batch[1..]
        .iter()
        .find(|m| m.is(crate::Opcode::MoveToCorrection))
        .expect("expected a correction for the released slot");
    assert_eq!(movement.body[..4], u32::from(wire_id(id)).to_be_bytes());
    // Single-tick flush may also include the newly declared minion's visibility,
    // authoritative move-speed sync, unified movement orders, and attack reveal.
    assert!(batch[1..].iter().all(|message| {
        message.is(crate::Opcode::MoveToCorrection)
            || message.is(crate::Opcode::MoveTo)
            || message.is(crate::Opcode::MoveToServerAuthoritative)
            || message.is(crate::Opcode::ModifyVisibility)
            || message.is(crate::Opcode::ModifyActorAttribute)
            || matches!(
                message.fields(),
                Ok(halcyon_protocol::Fields::BuffApplication(buff))
                    if message.is(crate::Opcode::ApplyBuffCompact)
                        && buff.prefix.definition == halcyon_protocol::BuffDefinition::Revealed.as_raw()
                        && buff.prefix.source == buff.prefix.target
                        && buff.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
            )
    }));
}

#[test]
fn stable_indices_and_explicit_exhaustion() {
    let mut slots = ActorSlots::from_roster(&halcyon_sim::Actors::default());
    for slot in FIRST_MINION_SLOT..FIRST_CHILD_SLOT {
        assert_eq!(slots.minion(u32::from(slot) + 1000), Some(slot));
    }
    assert_eq!(slots.minion(9999), None);
    assert_eq!(slots.minion(1052), Some(52));
    slots.released(1052);
    assert_eq!(slots.minion(9999), Some(52));
    assert_eq!(slots.minion(1053), Some(53));
}

#[tokio::test]
async fn fog_and_disconnected_solo_deaths_recycle_minion_slots_without_exhaustion() {
    use crate::{Peer, host::manager::Rooms};
    use halcyon_sim::{Event, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id,
            players: vec![Uuid::new_v4()],
            teams: vec![0],
            mode: "5v5_bots_solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let mut room = shared.lock().unwrap();
    room.world.use_solo_mid_lane().unwrap();
    room.seats[0].control_world = true;
    room.seats[0].world_actor_written = true;
    room.seats[0].preamble.observe(
        &Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        1500,
    );
    room.seats[0].preamble.observe(
        &Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
        1500,
    );
    room.seats[0].preamble.observe(
        &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        1500,
    );
    let (tx, mut rx) = mpsc::channel(32);
    room.seats[0].peers[0] = Some(Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: watch::channel(false).0,
    });
    while room.world.tick < 900 {
        room.world.step();
    }
    let minion = room
        .world
        .entities
        .iter_views()
        .find(|e| e.kind == Kind::Minion && e.team == 1)
        .unwrap()
        .id;
    let home_pos = room.world.entities.position(0);
    // Move enemy minion into vision so `replicate` allocates a slot for it, then saturate
    // every remaining free slot in `solo_slots`.
    let index = room.world.entities.gameplay_index(minion).unwrap();
    room.world.entities.set_position(index, home_pos);
    room.replicate(&[]);
    let _ = rx.try_recv().unwrap();
    let mut dummy = 50_000_u32;
    while room.solo_slots.minion(dummy).is_some() {
        dummy += 1;
    }
    assert!(dummy > 50_000);
    assert_eq!(room.solo_slots.minion(90_001), None);

    // Move the enemy minion into fog and kill it there: official full-map broadcast delivers
    // 0x0430 to declared seats and still releases the minion slot cleanly.
    let index = room.world.entities.gameplay_index(minion).unwrap();
    room.world
        .entities
        .set_position(index, Position { x: 80.0, y: 80.0 });
    room.world.clear_attack_reveal(minion);
    room.replicate(&[]);
    while rx.try_recv().is_ok() {}
    let index = room.world.entities.gameplay_index(minion).unwrap();
    room.world.entities.set_hp(index, 0.0);
    room.replicate(&[Event::Lifecycle(LifecycleEvent::Death {
        id: minion,
        killer: 2,
    })]);
    let batch = rx.try_recv().unwrap().into_records();
    assert!(
        batch.iter().any(|m| m.is(crate::Opcode::ActorDeath)),
        "full-map broadcast delivers 0x0430 for fogged minion death"
    );
    let recycled = room
        .solo_slots
        .minion(90_001)
        .expect("fog death must release minion slot");
    room.solo_slots.released(90_001);

    // Allocate the same remaining slot and verify death releases it even with no gameplay peer
    // (disconnected or between solo_opening and SceneConfirmed).
    assert_eq!(room.solo_slots.minion(90_002), Some(recycled));
    room.seats[0].peers[0] = None;
    room.replicate(&[Event::Lifecycle(LifecycleEvent::Death {
        id: 90_002,
        killer: 1,
    })]);
    assert_eq!(room.solo_slots.minion(90_003), Some(recycled));
}

#[test]
fn every_roster_leaves_the_child_slots_free() {
    let rise = halcyon_sim::World::new(7, 1);
    let mut blitz = halcyon_sim::World::new(7, 6);
    blitz.use_six_human_roster().unwrap();
    blitz.assign_teams(&[]).unwrap();
    for mut slots in [
        ActorSlots::from_roster(&rise.entities),
        ActorSlots::from_roster(&blitz.entities),
        ActorSlots::from_aral_roster(&blitz.entities),
    ] {
        assert!(
            slots
                .heroes
                .iter()
                .flatten()
                .all(|s| *s < FIRST_MINION_SLOT)
        );
        let issued: Vec<_> = (0..u32::from(u8::MAX))
            .map_while(|id| slots.minion(10_000 + id))
            .collect();
        assert_eq!(issued.len(), 98);
        assert!(issued.iter().all(|slot| !CHILD_SLOT_RANGE.contains(slot)));
    }
}
