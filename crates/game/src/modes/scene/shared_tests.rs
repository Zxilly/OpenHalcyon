use crate::{Message, Opcode, Room, RoomPhase, Rooms, transport::Delivery};
use halcyon_protocol::{
    ConfirmSceneOwnerBody, DraftAction, EntitySpawnBody, HeroSpawnBody, MatchSettingsBody,
};
use halcyon_types::{KnownQueue, MatchHost, Reservation};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn scene(room: &mut Room, i: usize) -> Vec<Message> {
    let request = Message::known(Opcode::RequestSceneSnapshot, [0; 6]);
    room.receive(i, 0, request).unwrap();
    let register = ConfirmSceneOwnerBody {
        actor: 1500 + i as u32,
        flag: 1,
    }
    .encode_padded();
    let snapshot = room.receive(i, 0, register).unwrap();
    room.seats[i].scene_written = true;
    room.seats[i].world_actor_written = true;
    snapshot
}

fn drain(receiver: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    std::iter::from_fn(|| receiver.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect()
}

fn in_shared_scene(
    queue: KnownQueue,
    check: impl FnOnce(&mut Room, &mut [mpsc::Receiver<Delivery>]),
) {
    let count = queue.hero_seats();
    let players: Vec<_> = (0..count).map(|_| Uuid::new_v4()).collect();
    let id = Uuid::new_v4();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(std::sync::Arc::clone(halcyon_data::GameData::builtin())),
    );
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: (0..count).map(|i| (i % 2) as u8).collect(),
            mode: queue.as_str().into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let mut receivers = Vec::new();
    for (seat, player) in players.iter().enumerate() {
        if seat + 1 == count
            && let Some(draft) = room.draft_5v5.as_mut()
        {
            // The native lobby's allocation poll can trail other clients
            // by more than one full pick phase.
            let first = Instant::now() - Duration::from_secs(65);
            draft.step_started = first;
            room.phase_start = first;
            room.tick();
            assert_eq!(room.phase, RoomPhase::HeroSelect);
        }
        let (tx, rx) = mpsc::channel(128);
        let (_, channel, _, _) = room.attach(*player, tx, watch::channel(false).0).unwrap();
        assert_eq!(channel, 0);
        receivers.push(rx);
    }
    if let Some(draft) = room.draft_5v5.as_mut() {
        assert!(draft.step_started.elapsed() < Duration::from_secs(2));
    }
    for seat in 0..count {
        use halcyon_data::EntityTemplate as Template;
        let hero = if count == 10 {
            [
                Template::Lance,
                Template::Caine,
                Template::Alpha,
                Template::Catherine,
                Template::Gwen,
                Template::Skaarf,
                Template::Baron,
                Template::Kestrel,
                Template::Ringo,
                Template::Hero009,
            ][seat]
        } else {
            Template::Ringo
        };
        let select = DraftAction::SelectHero {
            hero_id: u32::from(hero.as_raw()),
            flags: 0,
        }
        .encode();
        room.receive(seat, 0, select).unwrap();
        room.receive(seat, 0, DraftAction::LockHero { confirm: 1 }.encode())
            .unwrap();
    }
    assert_eq!(room.phase, RoomPhase::Loading);
    room.phase_start -= Duration::from_secs(8);
    room.tick();
    assert_eq!(room.world.tick, 0);
    let ready = Message::known(Opcode::SceneReadyConfirm, [0; 6]);
    for seat in 0..count {
        assert!(room.seats[seat].loading_roster_sent);
        let opening = scene(&mut room, seat);
        assert!(opening.iter().any(|m| m.is(Opcode::SceneSettings)));
        assert!(!opening.iter().any(|m| m.is(Opcode::SceneLoadedDismiss)));
        let heroes: Vec<_> = opening
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_body(&m.body).unwrap())
            .collect();
        assert_eq!(heroes.len(), count);
        for hero in &heroes {
            let idx = (hero.actor - 1500) as usize;
            assert_eq!(room.hero_slot(&room.world.entities[idx]), Some(hero.slot));
            assert_eq!(
                hero.visibility_required,
                EntitySpawnBody::VISIBILITY_ALL_REQUIRED
            );
            assert_eq!(
                hero.visibility_mask[hero.team as usize],
                EntitySpawnBody::VISIBILITY_ACTIVE_MASK
            );
            assert_eq!(
                hero.visibility_mask
                    .iter()
                    .filter(|&&mask| mask != 0)
                    .count(),
                1
            );
        }
        let confirmed = room.receive(seat, 0, ready.clone()).unwrap();
        assert_eq!(
            confirmed.iter().any(|m| m.is(Opcode::StartMatch)),
            seat + 1 == count
        );
    }
    assert_eq!(room.phase, RoomPhase::Running);
    for receiver in &mut receivers[..count - 1] {
        let received = drain(receiver);
        assert_eq!(
            received.iter().filter(|m| m.is(Opcode::StartMatch)).count(),
            1
        );
    }
    check(&mut room, &mut receivers);
}

#[tokio::test]
async fn fold_and_rise_wait_for_the_last_native_player_and_stream_rejoin_updates() {
    for queue in [KnownQueue::Casual, KnownQueue::PvpCasualFive] {
        in_shared_scene(queue, |room, _| {
            let ready = Message::known(Opcode::SceneReadyConfirm, [0; 6]);
            let count = room.players.len();
            // A reconnect at tick zero is still a running scene. The owner must
            // not re-enter draft, or lose actor lifetimes while loading.
            let generation = room.seats[0].peers[0].as_ref().unwrap().generation;
            room.detach(0, 0, generation);
            let (tx, mut replacement) = mpsc::channel(128);
            let (_, ch, _, header) = room
                .attach(room.players[0], tx, watch::channel(false).0)
                .unwrap();
            assert_eq!(ch, 0);
            let settings = header.iter().find(|m| m.is(Opcode::MatchSettings)).unwrap();
            assert_eq!(
                MatchSettingsBody::read_body(&settings.body)
                    .unwrap()
                    .state_input,
                0
            );
            assert_eq!(
                header
                    .iter()
                    .filter(|m| m.is(Opcode::DraftTransitionToLoading))
                    .count(),
                1
            );
            assert!(room.seats[0].gameplay_peer().is_none());
            let opening = scene(room, 0);
            assert_eq!(
                opening.iter().filter(|m| m.is(Opcode::HeroSpawn)).count(),
                count
            );
            assert!(room.seats[0].gameplay_peer().is_some());
            assert!(!room.seats[0].preamble.confirmed());
            let start = room.world.entities.view(0).position();
            room.receive(
                0,
                0,
                halcyon_protocol::MovePointRequestBody { x: 1.5, y: -2.0 }.encode(),
            )
            .unwrap();
            room.tick();
            assert_eq!(room.world.entities.view(0).position(), start);
            assert!(!drain(&mut replacement).is_empty());
            room.receive(0, 0, ready.clone()).unwrap();
            assert!(room.seats[0].preamble.confirmed());
        });
    }
}

#[tokio::test]
async fn acknowledged_move_then_taunt_stops_before_play_without_a_walk_tick() {
    use halcyon_protocol::{MovePointRequestBody, RequestTargetAbilityBody};
    in_shared_scene(KnownQueue::PvpCasualFive, |room, receivers| {
        room.tick();
        drain(&mut receivers[0]);
        let start = room.world.entities.position(0);
        let movement = MovePointRequestBody {
            x: start.x + 1.,
            y: start.y,
        }
        .encode_padded();
        let ack = room.receive(0, 0, movement).unwrap();
        assert!(ack.iter().any(|m| m.is(Opcode::MoveTo)), "{ack:?}");
        // Lance, b98d3255 #10198.
        let request = RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 7,
        }
        .encode_padded();
        room.receive(0, 0, request).unwrap();
        room.tick();
        assert_eq!(room.world.entities.position(0), start);
        let actions: Vec<_> = drain(&mut receivers[0])
            .into_iter()
            .filter(|m| m.body.starts_with(&1500u32.to_be_bytes()))
            .filter_map(|m| m.known_opcode())
            .filter(|op| matches!(op, Opcode::StopActor | Opcode::PlayTargetAbility))
            .collect();
        assert_eq!(actions, [Opcode::StopActor, Opcode::PlayTargetAbility]);
    });
}

#[tokio::test]
async fn taunt_cancel_follows_the_grant_even_after_losing_sight() {
    use halcyon_protocol::{BuffDefinition, Fields};
    use halcyon_sim::Command;
    in_shared_scene(KnownQueue::PvpCasualFive, |room, receivers| {
        let original = room.world.entities.position(1);
        let hero = room.world.entities.position(0);
        let grant = |batch: &[Message]| {
            batch.iter().find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(buff))
                    if buff.prefix.target == 1500
                        && buff.prefix.definition == BuffDefinition::EmoteTaunt.as_raw() =>
                {
                    Some(buff.prefix.instance)
                }
                _ => None,
            })
        };
        let cancels = |batch: &[Message]| {
            batch
                .iter()
                .filter(|m| m.is(Opcode::CancelBuff))
                .filter_map(Message::buff_mutation)
                .filter(|m| m.target == 1500)
                .map(|m| m.instance)
                .collect::<Vec<_>>()
        };
        room.tick();
        assert!(room.scene_views[1].knows(1));
        for seen in [false, true] {
            if seen {
                room.world.entities.set_position(1, hero);
            }
            assert_eq!(room.world.visible_index(1, 0), seen);
            room.world.command(1, Command::EmoteTaunt).unwrap();
            room.tick();
            let instance = grant(&drain(&mut receivers[0])).unwrap();
            assert_eq!(grant(&drain(&mut receivers[1])), seen.then_some(instance));
            room.world.entities.set_position(1, original);
            assert!(!room.world.visible_index(1, 0));
            room.world.command(1, Command::MoveTo(hero)).unwrap();
            room.tick();
            assert!(!room.visible[1].contains(&1));
            assert!(cancels(&drain(&mut receivers[0])).contains(&instance));
            assert_eq!(cancels(&drain(&mut receivers[1])).contains(&instance), seen);
        }
    });
}

#[tokio::test]
async fn rise_rejoin_streams_announcement_attack_and_projectile_before_ready() {
    in_shared_scene(KnownQueue::PvpCasualFive, |room, receivers| {
        let generation = room.seats[0].peers[0].as_ref().unwrap().generation;
        room.detach(0, 0, generation);
        let (tx, rx) = mpsc::channel(128);
        room.attach(room.players[0], tx, watch::channel(false).0)
            .unwrap();
        receivers[0] = rx;
        scene(room, 0);
        let watched = [
            Opcode::MakeAnnouncement,
            Opcode::PlayTargetAbility,
            Opcode::FireProjectile,
            Opcode::HealthImpact,
        ];
        let mut counts = [0; 4];
        // Loading a running Rise scene on Android took 71 seconds. Compare
        // the returning seat's events with a teammate through two waves.
        for _ in 0..71 * halcyon_sim::TICK_HZ {
            room.tick();
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            for (i, rx) in receivers.iter_mut().enumerate() {
                let frames = drain(rx);
                if i != 0 && i != 2 {
                    continue;
                }
                for m in frames {
                    let Some(index) = watched.iter().position(|&op| m.is(op)) else {
                        continue;
                    };
                    if i == 0 {
                        actual.push(m);
                    } else {
                        expected.push(m);
                        counts[index] += 1;
                    }
                }
            }
            assert_eq!(actual, expected, "rejoin at tick {}", room.world.tick);
        }
        assert!(counts.into_iter().all(|n| n > 0), "{counts:?}");
        assert!(!room.seats[0].preamble.confirmed());
        room.receive(0, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .unwrap();
        assert!(room.seats[0].preamble.confirmed());
    });
}

// Repeat the mixed-client test's mid-lane traffic. The eight other players
// keep walking back to mid without clearing waves or attacking each other.
#[tokio::test]
async fn rise_river_keeper_follows_same_tick_destroy_on_the_witnessing_seat() {
    use crate::modes::aral::death;
    use crate::replication::{SeatTickFrame, messages::wire_id};
    use halcyon_protocol::{DestroyEntityBody, SoloStructure};
    use halcyon_sim::{Event, LifecycleEvent};

    in_shared_scene(KnownQueue::PvpCasualFive, |room, _| {
        // Leave one earlier vacancy for the left shop. The right shop
        // takes the minion's slot as soon as its corpse is retired.
        let minion = 4722 - u32::from(wire_id(0));
        for id in 3000..3010 {
            room.solo_slots.alloc_dynamic(id).unwrap();
        }
        let slot = room.solo_slots.alloc_dynamic(minion).unwrap();
        assert_eq!(slot, 62);
        room.solo_slots.released(3000);
        let spawn = EntitySpawnBody::new(266, EntitySpawnBody::MINION_SKIN, 4722, slot, 1);
        room.scene_views[0].declarations(&[spawn.encode()]);
        death::schedule(
            room,
            &[Event::Lifecycle(LifecycleEvent::Death {
                id: minion,
                killer: 1,
            })],
        );
        room.world.tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
        let mut frames = vec![SeatTickFrame::default(); room.seats.len()];
        death::collect_flush_into_frames(room, room.world.tick, &mut frames);
        super::collect_shops_into_frames(room, &mut frames);
        for (seat, frame) in frames.into_iter().take(2).enumerate() {
            let batch = frame.into_combined();
            let destroy = batch.iter().position(|m| {
                m.is(Opcode::DestroyEntity)
                    && DestroyEntityBody::read_with_padding(&m.body)
                        .unwrap()
                        .0
                        .actor
                        == 4722
            });
            let keeper = batch
                .iter()
                .position(|m| {
                    if !m.is(Opcode::EntitySpawn) {
                        return false;
                    }
                    let body = EntitySpawnBody::read_body(&m.body).unwrap();
                    (body.actor, body.slot) == (SoloStructure::RIVER_SHOP_RIGHT_ACTOR, slot)
                })
                .unwrap();
            if seat == 0 {
                assert!(destroy.unwrap() < keeper);
            } else {
                assert_eq!(destroy, None);
            }
        }
    });
}

#[tokio::test]
async fn multiplayer_rise_recovers_actor_slots_without_hero_last_hits() {
    exercise_rise_lanes(360);
}

#[tokio::test]
#[ignore = "Twenty minutes of ten-player Rise replication without wave clear"]
async fn multiplayer_rise_long_match_keeps_slots_available_on_both_teams() {
    exercise_rise_lanes(1200);
}

fn exercise_rise_lanes(seconds: u64) {
    use crate::replication::slots::actor_slots::{ACTOR_SLOTS, FIRST_MINION_SLOT};
    use halcyon_protocol::{BuffDefinition, DestroyEntityBody, Fields};
    use std::collections::BTreeMap;
    const LAST_TURRET: u32 = 2121;
    const CAPTAIN_DURATION_BITS: u16 = 0x3ccc; // c65272bb, 1.2 seconds.
    in_shared_scene(KnownQueue::PvpCasualFive, |room, receivers| {
        let mut slots = [BTreeMap::new(), BTreeMap::new()];
        let mut peak = 0;
        let mut delayed = [0; 2];
        let mut leveled = [0; 2];
        let mut released = [0; 2];
        let mut buffs = [[0; 2]; 2];
        use halcyon_sim::{Command, Position, TICK_HZ};
        for tick in 0..seconds * TICK_HZ {
            for seat in 2..10 {
                let start = (17 + 2 * (seat - 2) as u64) * TICK_HZ;
                if tick >= start
                    && (tick - start).is_multiple_of(24 * TICK_HZ)
                    && room.world.entities.hp(seat) > 0.
                    // Alpha's reboot body has positive HP but cannot walk.
                    && !matches!(
                        room.world.alpha_reboot_timer(room.world.entities[seat].id),
                        Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
                    )
                {
                    let hero = &room.world.entities[seat];
                    let x = if hero.team == 1 { -1. } else { 1. };
                    let actor = hero.id;
                    room.world
                        .command(actor, Command::MoveTo(Position { x, y: 4.5 }))
                        .unwrap();
                }
            }
            room.tick();
            for (seat, receiver) in receivers.iter_mut().enumerate() {
                while let Ok(batch) = receiver.try_recv() {
                    if seat >= 2 {
                        continue;
                    }
                    let table = &mut slots[seat];
                    for m in batch.into_records() {
                        if m.is(Opcode::EntitySpawn) {
                            let body = EntitySpawnBody::read_body(&m.body).unwrap();
                            if body.slot >= FIRST_MINION_SLOT {
                                assert!(body.slot < ACTOR_SLOTS);
                                if u16::try_from(body.template)
                                    .ok()
                                    .and_then(halcyon_data::EntityTemplate::from_raw)
                                    .is_some_and(halcyon_data::EntityTemplate::is_solo_lane_minion)
                                {
                                    if body.level > 1 {
                                        leveled[seat] += 1;
                                    }
                                    if body.team_index != seat as u8 + 1 {
                                        assert_eq!(body.flag117, 0);
                                        assert!(body.hp > 0. && body.hp <= body.max_hp);
                                        delayed[seat] += 1;
                                    }
                                }
                                if let Some(old) = table.insert(body.slot, body.actor) {
                                    assert_eq!(
                                        old, body.actor,
                                        "slot {} before destroy on seat {seat} tick {}",
                                        body.slot, room.world.tick
                                    );
                                }
                                peak = peak.max(table.len());
                            }
                        } else if m.is(Opcode::DestroyEntity) {
                            let (d, _) = DestroyEntityBody::read_with_padding(&m.body).unwrap();
                            assert!(
                                table.values().any(|a| *a == d.actor),
                                "040B without spawn for {} on seat {seat}",
                                d.actor
                            );
                            table.retain(|_, a| *a != d.actor);
                            released[seat] += 1;
                        } else if let Ok(
                            Fields::ActorDeath { victim, .. }
                            | Fields::HealthImpact { target: victim, .. },
                        ) = m.fields()
                            && victim > LAST_TURRET
                            && victim < u32::from(u16::MAX)
                        {
                            assert!(
                                table.values().any(|a| *a == victim),
                                "unknown victim {victim} on seat {seat} tick {} {:?}",
                                room.world.tick,
                                m.known_opcode()
                            );
                        } else if m.is(Opcode::ApplyBuffCompact)
                            && let Ok(Fields::BuffApplication(b)) = m.fields()
                        {
                            if b.prefix.definition == BuffDefinition::MinionCaptain.as_raw() {
                                assert_eq!(b.prefix.target, b.prefix.source);
                                buffs[seat][0] += 1;
                            }
                            if b.prefix.definition == BuffDefinition::MinionCaptainBuff.as_raw() {
                                assert_ne!(b.prefix.target, b.prefix.source);
                                assert!(
                                    (1..=CAPTAIN_DURATION_BITS).contains(&b.prefix.duration_bits)
                                );
                                assert!(table.values().any(|a| *a == b.prefix.target));
                                assert!(table.values().any(|a| *a == b.prefix.source));
                                buffs[seat][1] += 1;
                            }
                        }
                    }
                }
            }
        }
        for seat in 0..2 {
            assert!(buffs[seat][0] >= 9 && buffs[seat][1] > 100);
            assert!(released[seat] > 150);
            assert!(delayed[seat] > 20);
            if seconds > 400 {
                assert!(leveled[seat] > 20);
            }
        }
        for (slot, actor) in &slots[0] {
            if let Some(other) = slots[1].get(slot) {
                assert_eq!(actor, other);
            }
        }
        // Measured on 147219 with Lance: 504/1024 effects before the
        // first wave, five per extra unit. Reserve space for interactions.
        const EFFECTS_AT_OPEN: u32 = 504;
        const EFFECTS_PER_DYNAMIC: u32 = 5;
        const EFFECT_POOL: u32 = 1024;
        assert!(
            EFFECTS_AT_OPEN + EFFECTS_PER_DYNAMIC * (peak as u32) < EFFECT_POOL,
            "dynamic actor peak {peak}"
        );
    });
}
