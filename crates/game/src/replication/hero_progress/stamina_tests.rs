use super::*;
use crate::{Opcode, Room, RoomPhase, Rooms, transport::Delivery};
use halcyon_sim::{AbilitySlot, CastTarget, Command, Position, TICK_HZ};
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn stamina(id: u32, current: f32, delta: f32) -> Event {
    ProgressionEvent::SecondaryResource {
        origin: halcyon_sim::SecondaryOrigin::Effect,
        id,
        current,
        max: 100.0,
        delta,
    }
    .into()
}

#[test]
fn aral_stamina_spend_and_regen_match_original_041d_bodies() {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(7, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.select_hero(0, "Idris", data).unwrap();
    world.select_hero(5, "Lance", data).unwrap();
    world.enable_builtin_hero_kits();
    // ff8a37e1, actors 1500 and 1505. Preserve the original padded bodies
    // independently of ResourceChange and the simulation's own regen rate.
    for (event, expected) in [
        (
            stamina(1, 70.0, -30.0),
            [0, 0, 5, 0xdc, 0xc1, 0xf0, 0, 0, 3, 0, 1, 0, 0, 0],
        ),
        (
            stamina(1, 70.75, 0.75),
            [0, 0, 5, 0xdc, 0x3f, 0x40, 0, 0, 3, 0, 1, 0, 0, 0],
        ),
        (
            stamina(6, 70.0, -30.0),
            [0, 0, 5, 0xe1, 0xc1, 0xf0, 0, 0, 3, 0, 1, 0, 0, 0],
        ),
        (
            stamina(6, 72.5, 2.5),
            [0, 0, 5, 0xe1, 0x40, 0x20, 0, 0, 3, 0, 1, 0, 0, 0],
        ),
    ] {
        let (_, message) = secondary_update(&world, Some(KnownQueue::CasualAral), &event).unwrap();
        assert!(message.is(crate::Opcode::ModifyActorResource));
        assert_eq!(message.body[..], expected);
    }
}

#[test]
fn secondary_deltas_are_limited_to_observed_queues_and_kits() {
    let mut world = World::new(7, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    world.enable_builtin_hero_kits();
    use halcyon_data::EntityTemplate;
    for (template, queue, mode) in [
        (EntityTemplate::Idris, KnownQueue::SoloBots, 0),
        (EntityTemplate::Lance, KnownQueue::SoloBots, 0),
        (EntityTemplate::Idris, KnownQueue::BattleRoyaleBotsSolo, 1),
        (EntityTemplate::Lance, KnownQueue::BlitzBotsSolo, 1),
        (EntityTemplate::Ardan, KnownQueue::SoloBots, 1),
        (EntityTemplate::Blackfeather, KnownQueue::CasualAral, 0),
        (EntityTemplate::Blackfeather, KnownQueue::SoloBots, 1),
        (EntityTemplate::Alpha, KnownQueue::SoloBots, 1),
    ] {
        world.entities[0].type_id = template.as_raw();
        let (_, message) = secondary_update(&world, Some(queue), &stamina(1, 82., 0.125)).unwrap();
        let change = ResourceChange::read(&message).unwrap();
        assert_eq!(change.set_mode, mode, "{template:?} {queue:?}");
        assert_eq!(change.value, if mode == 0 { 0.125 } else { 82. });
    }
}

fn attach(room: &mut Room, player: Uuid) -> (u64, mpsc::Receiver<Delivery>) {
    let (tx, rx) = mpsc::channel(32);
    let (seat, channel, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
    assert_eq!((seat, channel), (0, 0));
    for frame in [
        Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
        Message::known(Opcode::SceneReadyConfirm, [0; 6]),
    ] {
        room.seats[seat].preamble.observe(&frame, 1500);
    }
    room.seats[seat].world_actor_written = true;
    (generation, rx)
}

fn receive(rx: &mut mpsc::Receiver<Delivery>) -> (Vec<f32>, Vec<ResourceChange>) {
    let mut declarations = Vec::new();
    let mut changes = Vec::new();
    for message in std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records) {
        if message.is(Opcode::HeroSpawn) {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
            if spawn.actor == 1500 {
                declarations.push(spawn.alt_energy);
            }
        } else if let Some(change) = ResourceChange::read(&message)
            && change.actor == 1500
            && change.resource() == ActorResource::SecondaryResource
        {
            changes.push(change);
        }
    }
    (declarations, changes)
}

fn casual_aral() -> (Rooms, Uuid, Uuid) {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(std::sync::Arc::clone(halcyon_data::GameData::builtin())),
    );
    let match_id = Uuid::new_v4();
    let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
    let player = players[0];
    rooms
        .reserve(Reservation {
            match_id,
            players,
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    (rooms, match_id, player)
}

#[tokio::test]
async fn aral_stamina_replays_each_step_and_rebases_only_on_reconnect() {
    let data = halcyon_data::GameData::builtin();
    let (rooms, match_id, player) = casual_aral();
    let shared = rooms.room(match_id).unwrap();
    let mut room = shared.lock().unwrap();
    let (generation, mut rx) = attach(&mut room, player);
    room.phase(RoomPhase::Running);
    room.world.select_hero(0, "Lance", data).unwrap();
    room.picks[0].name = "Lance".into();
    room.world.enable_builtin_hero_kits();
    room.world.tick = 40 * TICK_HZ;
    room.world
        .entities
        .set_position(0, Position { x: 0., y: 0. });
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let source = room.world.entities[0].id;
    let team = usize::from(room.world.entities[0].team);
    let initial = room.world.kit_resource(source);
    room.replicate(&[]);
    assert_eq!(receive(&mut rx), (vec![initial], Vec::new()));

    room.world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 4., y: 0. }),
            },
        )
        .unwrap();
    // Impale pauses resource 3 for 2.1 s. Advance and replicate each
    // tick separately to keep cast, landing and the first pulse distinct.
    let mut balance = initial;
    let mut updates = Vec::new();
    for _ in 0..47 {
        let events = room.world.step();
        room.replicate(&events);
        let (declarations, changes) = receive(&mut rx);
        assert!(declarations.is_empty());
        for change in changes {
            assert_eq!((change.set_mode, change.flags), (0, [1, 0]));
            updates.push((room.world.tick, change.value));
            balance = (balance + change.value).min(initial);
        }
        assert_eq!(balance, room.world.kit_resource(source));
    }
    let (spent, delta) = updates[0];
    assert_eq!(delta, -30.);
    assert!((42..=43).contains(&(updates[1].0 - spent)), "{updates:?}");
    assert_eq!(&updates[1..], &[(844, 2.5), (846, 2.5)]);

    // Sight entry sends no absolute total. Only a declaration carries one.
    room.visible[team].remove(&source);
    let events = room.world.step();
    room.replicate(&events);
    let (declarations, changes) = receive(&mut rx);
    assert!(room.visible[team].contains(&source));
    assert!(declarations.is_empty());
    assert!(
        changes.iter().all(|change| change.set_mode == 0),
        "{changes:?}"
    );

    room.detach(0, 0, generation);
    let (_, mut rx) = attach(&mut room, player);
    let events = room.world.step();
    room.replicate(&events);
    assert_eq!(
        receive(&mut rx),
        (vec![room.world.kit_resource(source)], Vec::new())
    );
    let events = room.world.step();
    room.replicate(&events);
    let (declarations, changes) = receive(&mut rx);
    assert!(declarations.is_empty());
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].set_mode, 0);
}

/// Allies and enemies re-enter sight on separate paths. Kits without live
/// deltas still need the absolute balance there.
#[tokio::test]
async fn sight_entry_sends_absolute_secondary_balances_only_to_kits_without_deltas() {
    let data = halcyon_data::GameData::builtin();
    const VIEWER_TEAM: usize = 0;
    // Unassigned seats alternate teams.
    const ALLY: usize = 2;
    const ENEMY: usize = 5;
    for (name, index, absolute) in [
        ("Lance", ALLY, false),
        ("Lance", ENEMY, false),
        ("Alpha", ALLY, true),
        ("Alpha", ENEMY, true),
    ] {
        let (rooms, match_id, player) = casual_aral();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        assert_eq!(usize::from(room.world.entities[0].team), VIEWER_TEAM);
        assert_eq!(
            usize::from(room.world.entities[index].team) == VIEWER_TEAM,
            index == ALLY
        );
        let (_, mut rx) = attach(&mut room, player);
        room.phase(RoomPhase::Running);
        room.world.select_hero(index, name, data).unwrap();
        room.picks[index].name = name.into();
        room.world.enable_builtin_hero_kits();
        room.world.tick = 40 * TICK_HZ;
        for hero in [0, index] {
            room.world
                .entities
                .set_position(hero, Position { x: 0., y: 0. });
        }
        let hero = room.world.entities[index].id;
        let mut entries = |room: &mut Room| {
            room.replicate(&[]);
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .filter_map(|m| ResourceChange::read(&m))
                .filter(|change| {
                    change.actor == u32::from(crate::replication::messages::wire_id(hero))
                        && change.resource() == ActorResource::SecondaryResource
                })
                .map(|change| (change.set_mode, change.value))
                .collect::<Vec<_>>()
        };
        entries(&mut room);
        assert!(room.scene_views[0].knows(hero), "{name} {index}");
        assert!(room.visible[VIEWER_TEAM].contains(&hero), "{name} {index}");

        room.visible[VIEWER_TEAM].remove(&hero);
        let rows = entries(&mut room);
        assert!(room.visible[VIEWER_TEAM].contains(&hero));
        let (balance, _) = room.world.actor_secondary_resource(hero).unwrap();
        let expected: Vec<(u8, f32)> = absolute.then_some((1, balance)).into_iter().collect();
        assert_eq!(rows, expected, "{name} {index}");
    }
}
