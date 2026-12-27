//! Compare the release delta with the three independently generated openings.
use super::*;
use crate::host::manager::Rooms;
use crate::protocol_invariants_tests::confirm_seeded_solo_room;
use crate::transport::observer::SpectatorHistory;
use crate::transport::sync_equivalence_tests::{Client, aral_room_with_heroes};
use halcyon_protocol::ModifyAbilityChargesBody;
use halcyon_sim::{AbilitySlot, CastTarget, Command, Position};

const SEED: u64 = 0x5eed_0000;

fn duel(queue: KnownQueue, hero: &str, ultimate_rank: u8) -> (Rooms, Client) {
    let roster = [hero, "Baptiste", "Ardan", "Lance", "Lyra", "Ringo"];
    let (rooms, room) = if queue == KnownQueue::CasualAral {
        aral_room_with_heroes(SEED, roster)
    } else {
        let (rooms, _, room, _, _) =
            confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(SEED));
        (rooms, room)
    };
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 35 * TICK_HZ;
        let actors = &mut r.world.entities;
        let enemy = (1..roster.len())
            .find(|&i| actors[i].team != actors[0].team)
            .unwrap();
        for i in 0..roster.len() {
            actors[i].bot = false;
            if queue == KnownQueue::CasualAral {
                actors.set_position(i, Position { x: 9., y: 0. });
            }
        }
        actors.set_position(0, Position { x: 0., y: 0. });
        actors.set_position(enemy, Position { x: 3., y: 0. });
        actors.set_ability_ranks(0, [1, 1, ultimate_rank]);
    }
    let mut client = Client::from_room(queue, rooms.clone(), room);
    client.step(&[]);
    (rooms, client)
}

async fn openings(rooms: &Rooms, client: &Client, queue: KnownQueue, tick: u64) -> [Batch; 3] {
    let (id, seek) = {
        let mut room = client.room.lock().unwrap();
        assert_eq!(room.world.tick, tick);
        room.tutorial_paused = true;
        (
            room.id,
            Snapshot::capture(&room, 0, tick).render_timeline(&client.history),
        )
    };
    let (_socket, history) = rooms.attach_test_spectator(id).await;
    client.room.lock().unwrap().tutorial_paused = false;
    let observer = history.lock().unwrap().frames[0].batch.clone();
    let reconnect = Client::from_room(queue, rooms.clone(), client.room.clone());
    [seek, observer, reconnect.history[0].1.clone()]
}

#[tokio::test]
async fn dead_idris_keeps_one_crystal_path_and_range_before_and_after_the_upgrade() {
    use crate::replication::wire_buffs::Viewer;
    use halcyon_protocol::{BuyItemBody, ItemAction};

    let (rooms, room) = aral_room_with_heroes(
        SEED,
        ["Idris", "Alpha", "Lyra", "Lorelai", "Varya", "Lance"],
    );
    let queue = KnownQueue::CasualAral;
    let mut client = Client::from_room(queue, rooms.clone(), room);
    let request = |client: &mut Client, message| {
        let mut r = client.room.lock().unwrap();
        let batch = r.receive(0, 1, message).unwrap();
        let generation = r.seats[0].gameplay_peer().unwrap().generation;
        let delivered = r
            .wire_buff_instances
            .reserve_for(Viewer::Peer(generation), &batch);
        let wire = delivered.rewritten(&batch).unwrap().into_owned();
        client.history.push((r.world.tick, batch));
        drop(r);
        client.step(&[]);
        wire
    };
    let buy = |item| BuyItemBody { actor: 1500, item }.encode();
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_gold(0, 50_000);
    for item in [477, 459, 459, 459, 459, 494, 512] {
        request(&mut client, buy(item));
    }
    client
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 1)
        .unwrap();
    request(
        &mut client,
        ItemAction::Activate {
            instance: 2007,
            suffix: &[],
        }
        .to_message()
        .unwrap(),
    );
    let tick = {
        let mut r = client.room.lock().unwrap();
        r.world.practice_add_levels(1, 2).unwrap();
        let death = r.world.apply_true_damage(1, 100_000.);
        r.tick_with_command_events(death);
        r.world.tick
    };
    client.drain(tick);
    let check = |batch: &[Message], handle, upgraded| {
        let mut paths = Vec::new();
        let mut ranges = Vec::new();
        let mut controllers = 0;
        for (i, row) in batch.iter().enumerate() {
            if let Ok(Fields::BuffApplication(b)) = row.fields()
                && b.prefix.target == 1500
            {
                if b.prefix.definition == BuffDefinition::IdrisPerkCrystalPath.as_raw() {
                    assert_eq!((b.prefix.source, b.prefix.duration_bits), (1500, 0xbc00));
                    paths.push((i, b.prefix.instance));
                } else if b.prefix.definition == BuffDefinition::ItemCanAlternatingCurrent.as_raw()
                {
                    controllers += 1;
                }
            }
            if let Some(a) = AttributeChange::read(row)
                && a.actor == 1500
                && a.index == 16
            {
                ranges.push((i, a.source, a.layer, a.set_mode, a.value.to_bits()));
            }
        }
        assert_eq!(controllers, usize::from(upgraded));
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].1, handle);
        assert_eq!(ranges, [(paths[0].0 + 1, u32::MAX, 1, 0, 0x4073_3333)]);
    };
    {
        let r = client.room.lock().unwrap();
        let frame = Snapshot::capture(&r, 0, tick);
        assert!(!frame.visible.contains(&1500));
        check(&frame.render_timeline(&client.history), 3150647, false);
    }
    // ff8a37e1 #29593..29601 replaces the path during the receipt.
    let receipt = request(&mut client, buy(509));
    assert_eq!(receipt[3].buff_mutation().unwrap().instance, 7060);
    check(&receipt[6..], 7064, true);
    let [seek, observer, reconnect] = openings(&rooms, &client, queue, tick + 1).await;
    check(&seek, 3150647, true);
    check(&observer, 7064, true);
    check(&reconnect, 3150647, true);
}

fn kill_second_hero(client: &mut Client) {
    let tick = {
        let mut room = client.room.lock().unwrap();
        let events = room.world.apply_true_damage(2, 100_000.);
        assert_eq!(room.world.entities.hp(1), 0.);
        room.tick_with_command_events(events);
        room.world.tick
    };
    client.drain(tick);
}

#[tokio::test]
async fn aral_seek_rebuilds_bonesaw_once_and_resumes_scene_travel_after_respawn() {
    use halcyon_sim::BasicItem;
    let (rooms, room) = aral_room_with_heroes(
        SEED,
        ["Caine", "Kinetic", "Celeste", "Ylva", "Amael", "Reim"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let controllers = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|m| {
                let Fields::BuffApplication(b) = m.fields().ok()? else {
                    return None;
                };
                let p = b.prefix;
                (p.target == 1501 && matches!(p.definition, 273 | 264 | 330 | 332))
                    .then_some((p.definition, p.instance))
            })
            .collect::<Vec<_>>()
    };
    let original = controllers(&client.history[0].1);
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].0, 273);
    kill_second_hero(&mut client);
    // ff8a37e1 #67366, #69480..87, #73435: Alpha buys 482 while
    // dead. Exercise the same recipe on Kinetic in the 8033dd36 roster.
    let (tick, receipt, snapshot) = {
        let mut room = client.room.lock().unwrap();
        room.world.entities.set_gold(1, 50_000);
        let purchase = room.world.purchase(2, BasicItem::Bonesaw).unwrap();
        let mut receipt = Vec::new();
        messages::append_purchase(&mut receipt, &room.world, &purchase, true);
        let tick = room.world.tick;
        (tick, receipt, Snapshot::capture(&room, 0, tick))
    };
    assert!(!snapshot.visible.contains(&1501));
    let mut expected = controllers(&receipt);
    assert_eq!(
        expected.iter().map(|p| p.0).collect::<Vec<_>>(),
        [264, 330, 332]
    );
    client.history.push((tick, receipt));
    assert_eq!(
        controllers(&snapshot.render_timeline(&client.history)),
        expected
    );

    // 8033dd36 #837, #44203, #45338: Travel retains its opening
    // handle across death. It is independent of the equipped items.
    for _ in 0..30 * TICK_HZ {
        if client.room.lock().unwrap().world.entities.hp(1) > 0. {
            break;
        }
        client.step(&[]);
    }
    let room = client.room.lock().unwrap();
    assert!(room.world.entities.hp(1) > 0.);
    let frame = Snapshot::capture(&room, 0, room.world.tick).render_timeline(&client.history);
    expected.extend(original);
    assert_eq!(controllers(&frame), expected);
}

fn fogged_respawn() -> (Rooms, Client) {
    let (rooms, room) =
        aral_room_with_heroes(SEED, ["Lance", "Lance", "Ardan", "Gwen", "Lyra", "Ringo"]);
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 35 * TICK_HZ;
        for i in 0..aral::SEATS {
            r.world.entities[i].bot = false;
            r.world.entities.set_position(
                i,
                Position {
                    x: if i % 2 == 0 { -20. } else { -18. },
                    y: 0.,
                },
            );
        }
        r.world.entities.set_ability_ranks(1, [1, 1, 1]);
    }
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms.clone(), room);
    client.step(&[]);
    kill_second_hero(&mut client);
    leave_pad(&client);
    while client.history.last().unwrap().0 < 990 {
        client.step(&[]);
    }
    (rooms, client)
}

fn leave_pad(client: &Client) {
    client
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 40., y: 0. });
}

fn icons(batch: &[Message]) -> Vec<u32> {
    batch
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(g))
                if g.prefix.target == 1501
                    && g.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw() =>
            {
                assert!(m.is(Opcode::ApplyBuffCompact));
                assert_eq!((g.prefix.source, g.prefix.duration_bits), (1501, 0xbc00));
                Some(g.prefix.instance)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn aral_preparation_checkpoint_keeps_the_six_public_opening_icons() {
    let (rooms, room) = aral_room_with_heroes(
        SEED,
        ["Idris", "Alpha", "Lyra", "Lorelai", "Varya", "Lance"],
    );
    let mut client = Client::from_room(KnownQueue::CasualAral, rooms, room);
    let boundary = 10 * TICK_HZ;
    while client.history.last().unwrap().0 < boundary - 1 {
        client.step(&[]);
    }
    let room = client.room.lock().unwrap();
    let snapshot = Snapshot::capture(&room, 0, boundary);
    let seek = snapshot.render_timeline(&client.history);
    // ff8a37e1 #633..685. The original 043F is permanent, even though
    // the separate permissions expire and the keepers pulse repeatedly.
    let grants = |batch: &[Message]| {
        let mut icons = Vec::new();
        for (i, m) in batch.iter().enumerate() {
            if let Ok(Fields::BuffApplication(app)) = m.fields()
                && app.prefix.definition == BuffDefinition::ShopCanShopIcon.as_raw()
            {
                let p = app.prefix;
                assert_eq!(p.duration_bits, 0xbc00);
                assert_eq!(app.extras.unwrap().stacks, 1);
                if p.source != p.target {
                    assert!(batch[..i].iter().any(|row| {
                        row.is(Opcode::EntitySpawn)
                            && EntitySpawnBody::read_body(&row.body)
                                .is_ok_and(|b| b.actor == p.source)
                    }));
                }
                icons.push((p.target, p.source, p.instance));
            }
        }
        icons.sort_unstable();
        icons
    };
    let live = grants(&client.history[0].1);
    assert_eq!(live.len(), 6);
    assert_eq!(live.iter().filter(|(t, s, _)| t != s).count(), 2);
    assert_eq!(
        live.iter()
            .filter(|(t, _, _)| !snapshot.visible.contains(t))
            .count(),
        3
    );
    assert_eq!(grants(&seek), live);
}

async fn check_shop(rooms: &Rooms, client: &Client, tick: u64, present: bool) {
    // ff8a37e1 #19063..19411 retains the compact 043E through pulse seven.
    let mut live = Vec::new();
    for (at, batch) in &client.history {
        for icon in icons(batch) {
            assert_eq!((*at, icon), (950, 100010));
            live.push(icon);
        }
        for m in batch {
            if matches!(m.fields(), Ok(Fields::ActorDeath { victim: 1501, .. })) {
                live.clear();
            } else if m.is(Opcode::CancelBuff)
                && let Some(change) = m.buff_mutation()
            {
                live.retain(|&id| id != change.instance);
            }
        }
    }
    assert_eq!(live, if present { vec![100010] } else { vec![] });
    let [seek, observer, reconnect] = openings(rooms, client, KnownQueue::CasualAral, tick).await;
    assert_eq!(icons(&reconnect), live, "reconnect");
    assert_eq!(icons(&seek), live, "seek");
    assert_eq!(
        icons(&observer),
        if present { vec![7045] } else { vec![] },
        "spectator wire handle"
    );
}

#[tokio::test]
async fn aral_fogged_respawn_icon_survives_pulse_seven_in_all_openings() {
    let (rooms, client) = fogged_respawn();
    check_shop(&rooms, &client, 990, true).await;
}

async fn watch_shop(
    rooms: &Rooms,
    client: &Client,
) -> (tokio::net::TcpStream, Arc<Mutex<SpectatorHistory>>) {
    let id = {
        let mut room = client.room.lock().unwrap();
        room.tutorial_paused = true;
        room.id
    };
    let (socket, history) = rooms.attach_test_spectator(id).await;
    client.room.lock().unwrap().tutorial_paused = false;
    assert_eq!(icons(&history.lock().unwrap().frames[0].batch), [7045]);
    (socket, history)
}

fn spectator_cancels(history: &Mutex<SpectatorHistory>) -> Vec<u64> {
    history
        .lock()
        .unwrap()
        .frames
        .iter()
        .flat_map(|frame| {
            frame
                .batch
                .iter()
                .filter(|m| m.is(Opcode::CancelBuff))
                .filter_map(Message::buff_mutation)
                .filter(|m| m.target == 1501 && m.instance == 7045)
                .map(move |_| frame.tick)
        })
        .collect()
}

#[tokio::test]
async fn aral_fogged_respawn_icon_ends_at_last_permission_in_all_openings() {
    let (rooms, mut client) = fogged_respawn();
    let (_socket, history) = watch_shop(&rooms, &client).await;
    leave_pad(&client);
    for _ in 0..29 {
        client.step(&[]);
    }
    assert_eq!(client.history.last().unwrap().0, 1019);
    // The checkpoint precedes the delta stamped with the same tick.
    let before =
        Snapshot::capture(&client.room.lock().unwrap(), 0, 1020).render_timeline(&client.history);
    assert_eq!(icons(&before), [100010]);
    client.step(&[]);
    assert_eq!(spectator_cancels(&history), [1020]);
    check_shop(&rooms, &client, 1020, false).await;
}

#[tokio::test]
async fn aral_fogged_respawn_icon_ends_on_death_in_all_openings() {
    let (rooms, mut client) = fogged_respawn();
    // During 253 the platform protection also follows the hero off-pad.
    // Let it lapse while 174 still renews, then leave and take lethal damage.
    for _ in 0..halcyon_sim::ARAL_RESPAWN_SPEED_TICKS {
        client.step(&[]);
    }
    let (_socket, history) = watch_shop(&rooms, &client).await;
    leave_pad(&client);
    client.step(&[]);
    kill_second_hero(&mut client);
    assert!(
        BuffDefinition::ShopCanShopIcon
            .native_flags()
            .cleared_by_death()
    );
    assert!(history.lock().unwrap().frames.iter().any(|frame| {
        frame
            .batch
            .iter()
            .any(|m| matches!(m.fields(), Ok(Fields::ActorDeath { victim: 1501, .. })))
    }));
    assert!(spectator_cancels(&history).is_empty());
    check_shop(
        &rooms,
        &client,
        992 + halcyon_sim::ARAL_RESPAWN_SPEED_TICKS,
        false,
    )
    .await;
}

#[tokio::test]
async fn aral_wolf_bite_renews_the_same_bleed_in_all_openings() {
    // The original duel uses a three-metre gap and rank one. Also check
    // the fully ranked pack, whose wolves have different damage and HP.
    for rank in [1, 3] {
        check_wolf_bites(rank).await;
    }
}

async fn check_wolf_bites(rank: u8) {
    let queue = KnownQueue::CasualAral;
    let (rooms, mut client) = duel(queue, "Fortress", rank);
    client.step(&[(
        1,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        },
    )]);
    for _ in 0..10 {
        client.step(&[]);
    }
    let bleed = |batch: &[Message]| {
        batch
            .iter()
            .find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == 1501
                        && b.prefix.definition == BuffDefinition::FortressBleeding.as_raw() =>
                {
                    Some((b.prefix, b.extras))
                }
                _ => None,
            })
            .unwrap()
    };
    let (first, _) = bleed(&client.history.last().unwrap().1);
    assert_eq!((first.source, first.duration()), (1500, 5.));
    let mut client = Client::from_room(queue, rooms.clone(), client.room.clone());
    for _ in 0..10 {
        client.step(&[]);
    }
    let live = &client.history.last().unwrap().1;
    let stack = live.iter().find_map(Message::buff_stack).unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (1501, first.instance, 2)
    );
    let refresh = live
        .iter()
        .filter_map(Message::buff_mutation)
        .find(|m| m.target == stack.target && m.instance == stack.instance);
    let restored = openings(&rooms, &client, queue, 722).await;
    let clocks = restored.each_ref().map(|batch| {
        let (grant, extras) = bleed(batch);
        // Observer handles are mapped independently of the playing seat.
        let count = batch
            .iter()
            .filter_map(Message::buff_stack)
            .find(|s| s.target == grant.target && s.instance == grant.instance)
            .map_or_else(|| extras.map_or(1, |b| u32::from(b.stacks)), |s| s.count);
        assert_eq!((grant.source, count), (1500, 2));
        grant.duration()
    });
    assert_eq!(clocks, [5.; 3]);
    assert_eq!(refresh.map(|m| m.change), Some(BuffChange::Duration(5.)));
}

#[tokio::test]
async fn blitz_mortar_charge_matches_all_openings_on_release() {
    let queue = KnownQueue::BlitzBotsSolo;
    let (rooms, mut client) = duel(queue, "Baron", 1);
    client.step(&[(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 4., y: 0. }),
        },
    )]);
    for _ in 0..3 {
        client.step(&[]);
    }
    let ammo = |batch: &[Message]| {
        let hero = batch
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.ability_slots[0], 1);
        hero.ability_cooldown_flags[0]
    };
    assert_eq!(ammo(&client.history[0].1), 2);
    for batch in openings(&rooms, &client, queue, 705).await {
        assert_eq!(ammo(&batch), 1);
    }
    let changes: Vec<_> = client
        .history
        .iter()
        .flat_map(|(tick, batch)| {
            batch
                .iter()
                .filter(|m| m.is(Opcode::ModifyAbilityCharges))
                .map(move |m| {
                    let c = ModifyAbilityChargesBody::read_exact_or_padded(&m.body).unwrap();
                    (*tick, c.owner, c.ability_slot, c.operand, c.mode)
                })
        })
        .collect();
    assert_eq!(changes, [(705, 1500, 1, 1, 1)]);
}
