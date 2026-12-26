//! Compare the release delta with the three independently generated openings.
use super::*;
use crate::host::manager::Rooms;
use crate::protocol_invariants_tests::confirm_seeded_solo_room;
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
