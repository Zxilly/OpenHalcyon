use super::*;
use crate::host::manager::Shared;
use crate::transport::Delivery;
use crate::{Opcode, Peer, Rooms};
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub(super) fn room_with_six_seats() -> Shared {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: KnownQueue::CasualAral.as_str().into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            difficulty: None,
            talent_levels: vec![],
        })
        .unwrap();
    rooms.room(id).unwrap()
}

pub(super) fn connect(room: &mut Room, seat: usize) -> mpsc::Receiver<Delivery> {
    let (tx, rx) = mpsc::channel(64);
    let actor = u32::from(messages::wire_id(room.world.entities[seat].id));
    for request in [
        crate::Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        halcyon_protocol::ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
        crate::Message::known(Opcode::SceneReadyConfirm, [0; 6]),
    ] {
        room.seats[seat].preamble.observe(&request, actor);
    }
    assert!(room.seats[seat].preamble.confirmed());
    room.seats[seat].world_actor_written = true;
    room.seats[seat].peers[0] = Some(Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 1,
        tx,
        stalled: watch::channel(false).0,
    });
    rx
}

fn spend_boomstick_in_fog(room: &mut Room, source: u32, target: u32, team: u8) {
    use halcyon_sim::{Command, TICK_HZ};

    assert!(room.world.gwen_boomstick_ready(source));
    room.world.command(source, Command::Attack(target)).unwrap();
    for _ in 0..2 * TICK_HZ {
        let events = room.world.step();
        room.replicate(&events);
        assert!(!room.visible[usize::from(team)].contains(&source));
        if !room.world.gwen_boomstick_ready(source) {
            room.world.command(source, Command::Stop).unwrap();
            return;
        }
    }
    panic!("Gwen did not spend Boomstick");
}

fn attack_overrides(batch: &[Message], actor: u32) -> Vec<(u32, Option<u32>)> {
    batch
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(halcyon_protocol::Fields::AbilityOverride {
                actor: owner,
                key,
                replacement,
                ..
            }) if owner == actor => Some((key, replacement)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn boomstick_reconciles_masked_sight_and_hidden_attacks_once_per_grant() {
    use halcyon_protocol::{BuffChange, BuffDefinition, Fields};
    use halcyon_sim::TICK_HZ;

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .select_hero(3, "Gwen", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.enable_builtin_hero_kits();
    let source = room.world.entities[3].id;
    let actor = u32::from(wire_id(source));
    let team = room.world.entities[0].team;
    let far = room.world.entities.position(0);
    let near = room.world.entities.position(3);
    let target = room.world.practice_spawn_dummy(near);
    let mut rx = connect(&mut room, 0);
    let mut opening = aral::opening(&mut room, 0, Some(team));
    room.ability_wire
        .append_reconnect_frames(&room.world, team, &mut opening);
    room.scene_views[0].declarations(&opening);
    room.scene_views[0].mirror.mask_aral_roster(team);
    let mirrored = |room: &Room| {
        room.scene_views[0]
            .mirror
            .get(source)
            .unwrap()
            .gwen_boomstick
    };
    let mut drain = || {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Batch>()
    };
    let grants = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == actor
                        && b.prefix.definition == BuffDefinition::GwenPerkReady.as_raw() =>
                {
                    assert!(m.is(Opcode::ApplyBuffCompact));
                    Some(b.prefix.instance)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let overrides = |batch: &[Message]| attack_overrides(batch, actor);
    let applied = [8, 9, 10].map(|key| (key, Some(0)));
    let cancelled = |batch: &[Message], instance| {
        batch
            .iter()
            .filter_map(Message::buff_mutation)
            .any(|b| b.target == actor && b.instance == instance && b.change == BuffChange::Cancel)
    };
    let spend = |room: &mut Room| spend_boomstick_in_fog(room, source, target, team);
    room.world.tick = 30 * TICK_HZ;
    room.replicate(&[]);
    assert!(
        room.scene_views[0]
            .mirror
            .get(source)
            .unwrap()
            .last_visible_tick
            .is_none()
    );
    assert_eq!(mirrored(&room), None);
    assert!(grants(&drain()).is_empty());
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    let first = drain();
    let initial = mirrored(&room).unwrap();
    assert_eq!(grants(&first), [initial]);
    assert_eq!(overrides(&first), applied);

    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    spend(&mut room);
    assert_eq!(mirrored(&room), Some(initial));
    assert!(overrides(&drain()).is_empty());
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    let spent = drain();
    assert!(cancelled(&spent, initial));
    assert_eq!(overrides(&spent), [0, 8, 9, 10].map(|key| (key, None)));
    assert_eq!(mirrored(&room), None);

    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    room.world.tick += 2 * TICK_HZ;
    room.replicate(&[]);
    assert!(grants(&drain()).is_empty());
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    let recharged = drain();
    let current = mirrored(&room).unwrap();
    assert_ne!(initial, current);
    assert_eq!(grants(&recharged), [current]);
    assert_eq!(overrides(&recharged), applied);

    // Both transitions can happen in one trip through fog.
    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    spend(&mut room);
    room.world.tick += 2 * TICK_HZ;
    room.replicate(&[]);
    assert_eq!(mirrored(&room), Some(current));
    assert!(grants(&drain()).is_empty());
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    let replaced = drain();
    let next = mirrored(&room).unwrap();
    assert_ne!(current, next);
    assert!(cancelled(&replaced, current));
    assert_eq!(grants(&replaced), [next]);
    assert_eq!(overrides(&replaced), applied);

    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    let unchanged = drain();
    assert!(grants(&unchanged).is_empty());
    assert!(overrides(&unchanged).is_empty());
}

#[tokio::test]
async fn boomstick_clears_witnessed_overrides_on_fog_death_before_an_unready_reveal() {
    use halcyon_sim::TICK_HZ;

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .select_hero(3, "Gwen", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.enable_builtin_hero_kits();
    let id = room.world.entities[3].id;
    let actor = u32::from(wire_id(id));
    let team = room.world.entities[0].team;
    let far = room.world.entities.position(0);
    let pad = room.world.aral_hero_pad(id).unwrap();
    let mut rx = connect(&mut room, 0);
    let opening = aral::opening(&mut room, 0, Some(team));
    room.scene_views[0].declarations(&opening);
    let mut drain = || {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Batch>()
    };
    room.world.tick = 30 * TICK_HZ;
    room.world.entities.set_position(0, pad);
    room.replicate(&[]);
    assert_eq!(
        attack_overrides(&drain(), actor),
        [8, 9, 10].map(|key| (key, Some(0)))
    );
    assert!(
        room.scene_views[0]
            .mirror
            .get(id)
            .unwrap()
            .gwen_boomstick
            .is_some()
    );

    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    assert!(!room.visible[usize::from(team)].contains(&id));
    let killer = room.world.entities[0].id;
    let respawn = room.world.tick + 2 * TICK_HZ;
    room.world.entities.set_hp(3, 0.);
    room.world.entities.set_respawn(3, respawn);
    room.replicate(&[LifecycleEvent::Death { id, killer }.into()]);
    let death = drain();
    assert!(death.iter().any(|m| m.is(Opcode::ActorDeath)));
    assert_eq!(
        attack_overrides(&death, actor),
        [0, 8, 9, 10].map(|key| (key, None))
    );

    room.world.tick = respawn - 1;
    let events = room.world.step();
    assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Respawn {
        id,
        position: pad
    })));
    room.replicate(&events);
    let target = room.world.practice_spawn_dummy(pad);
    spend_boomstick_in_fog(&mut room, id, target, team);
    assert!(attack_overrides(&drain(), actor).is_empty());
    room.world.entities.set_position(0, pad);
    room.replicate(&[]);
    assert!(room.visible[usize::from(team)].contains(&id));
    assert!(attack_overrides(&drain(), actor).is_empty());
}

#[tokio::test]
async fn enemy_bars_are_restored_only_on_masked_first_sight() {
    use halcyon_protocol::{ActorResource, ResourceChange};
    use halcyon_sim::TICK_HZ;
    const ENEMY: usize = 3;
    const MASKED_HP: f32 = 432.;
    const MASKED_ENERGY: f32 = 111.;
    const HIDDEN_HP: f32 = 321.;
    const HIDDEN_ENERGY: f32 = 123.;

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .select_hero(ENEMY, "Gwen", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.enable_builtin_hero_kits();
    let enemy = room.world.entities[ENEMY].id;
    let actor = u32::from(wire_id(enemy));
    let team = room.world.entities[0].team;
    let far = room.world.entities.position(0);
    let near = room.world.entities.position(ENEMY);
    assert!(room.world.entities.max_energy(ENEMY) > HIDDEN_ENERGY);
    let mut rx = connect(&mut room, 0);
    let opening = aral::opening(&mut room, 0, Some(team));
    room.scene_views[0].declarations(&opening);
    room.scene_views[0].mirror.mask_aral_roster(team);
    let mut bars = || {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter_map(|m| ResourceChange::read(&m))
            .filter(|c| c.actor == actor)
            .map(|c| (c.index, c.set_mode, c.value))
            .collect::<Vec<_>>()
    };
    let mirrored = |room: &Room| {
        let sent = room.scene_views[0].mirror.get(enemy).unwrap();
        (sent.last_visible_tick.is_some(), sent.last_known_hp)
    };
    room.world.tick = 30 * TICK_HZ;
    room.world.entities.set_hp(ENEMY, MASKED_HP);
    room.world.entities.set_energy(ENEMY, MASKED_ENERGY);
    assert!(
        !mirrored(&room).0,
        "the rejoined seat has not seen this hero"
    );
    bars();
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    assert!(room.visible[usize::from(team)].contains(&enemy));
    assert_eq!(
        bars(),
        [
            (ActorResource::Hp.raw(), 1, MASKED_HP),
            (ActorResource::Energy.raw(), 1, MASKED_ENERGY),
        ]
    );
    assert_eq!(mirrored(&room), (true, MASKED_HP));

    room.world.entities.set_position(0, far);
    room.replicate(&[]);
    assert!(!room.visible[usize::from(team)].contains(&enemy));
    room.world.entities.set_hp(ENEMY, HIDDEN_HP);
    room.world.entities.set_energy(ENEMY, HIDDEN_ENERGY);
    room.replicate(&[]);
    assert!(bars().is_empty());
    assert!(mirrored(&room).0);

    // Official ARAL never sends an absolute bar for an ordinary fog reveal.
    room.world.entities.set_position(0, near);
    room.replicate(&[]);
    assert!(room.visible[usize::from(team)].contains(&enemy));
    assert!(bars().is_empty());
}

#[tokio::test]
async fn skedaddle_in_fog_restores_only_remaining_speed_once_on_reveal() {
    use halcyon_protocol::{BuffDefinition, BuffPrefix, Fields, FlyoutText};
    use halcyon_sim::{AbilitySlot, CastTarget, Command, TICK_HZ};

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .select_hero(0, "Gwen", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.enable_builtin_hero_kits();
    let source = room.world.entities[0].id;
    let seat = 3;
    let team = room.world.entities[seat].team;
    let far = room.world.entities.position(seat);
    let near = room.world.entities.position(0);
    let mut rx = connect(&mut room, seat);
    let opening = aral::opening(&mut room, seat, Some(team));
    room.scene_views[seat].declarations(&opening);
    let mut drain = || {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>()
    };
    let grants = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|m| {
                assert!(
                    !m.flyout()
                        .is_some_and(|f| f.text() == Some(FlyoutText::Cleansed))
                );
                let Fields::BuffApplication(buff) = m.fields().ok()? else {
                    return None;
                };
                assert_ne!(
                    buff.prefix.definition,
                    BuffDefinition::GwenSelfCleanse.as_raw()
                );
                (buff.prefix.definition == BuffDefinition::GwenBActiveSpeed.as_raw())
                    .then_some(buff.prefix)
            })
            .collect::<Vec<_>>()
    };
    room.replicate(&[]);
    assert!(!room.visible[usize::from(team)].contains(&source));
    room.world
        .command(source, Command::Learn(AbilitySlot::B))
        .unwrap();
    room.world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    let events = room.world.step();
    let instance = events
        .iter()
        .find_map(|event| match event {
            Event::HeroAbility(HeroAbilityEvent::Skedaddle { speed_instance, .. }) => {
                Some(*speed_instance)
            }
            _ => None,
        })
        .expect("Skedaddle released in fog");
    crate::abilities::publish_before_impacts(&mut room, &events);
    room.replicate(&events);
    assert!(grants(&drain()).is_empty());

    room.world.tick += TICK_HZ;
    room.world.entities.set_position(seat, near);
    room.replicate(&[]);
    let expected = BuffPrefix::timed_self(
        wire_id(source).into(),
        instance + u32::from(wire_id(0)),
        BuffDefinition::GwenBActiveSpeed,
        1.2,
    );
    assert_eq!(grants(&drain()), [expected]);
    assert_eq!(
        grants(
            &room
                .ability_wire
                .reconnect_frames(&room.world, &room.scene_views[seat], team)
        ),
        [expected]
    );
    room.world.entities.set_position(seat, far);
    room.replicate(&[]);
    assert!(!room.visible[usize::from(team)].contains(&source));
    room.world.entities.set_position(seat, near);
    room.replicate(&[]);
    assert!(room.visible[usize::from(team)].contains(&source));
    assert!(grants(&drain()).is_empty());
}

#[tokio::test]
async fn aral_rejoin_streams_the_pad_before_respawn_while_scene_confirmation_is_pending() {
    use halcyon_protocol::{ActorRespawnBody, ConfirmSceneOwnerBody};
    for (index, height) in [(0, 1.3), (3, 1.5)] {
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world.tick = 100 * halcyon_sim::TICK_HZ;
        let request = Message::known(Opcode::RequestSceneSnapshot, [0; 6]);
        let confirm = ConfirmSceneOwnerBody {
            actor: 1500,
            flag: 1,
        }
        .encode_padded();
        let player = room.players[0];
        let (tx, mut prior) = mpsc::channel(64);
        let (_, _, first, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        for m in [
            request.clone(),
            confirm.clone(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.receive(0, 0, m).unwrap();
        }
        room.seats[0].world_actor_written = true;
        room.world_connected(0, 0);
        assert!(room.seats[0].preamble.confirmed());
        room.detach(0, 0, first);
        assert!(room.seats[0].presence.is_absent());
        while prior.try_recv().is_ok() {}

        let start = room.world.tick;
        let id = room.world.entities[index].id;
        let wire = messages::wire_id(id);
        let actor = u32::from(wire);
        let home = room.world.aral_hero_pad(id).unwrap();
        room.world.entities.set_hp(index, 0.);
        room.world.entities.set_respawn(index, start + 7);
        // A second control stream has sent 046E without 0471. It has
        // no roster subscription and must receive neither action.
        let other = room.players[1];
        let (tx, mut waiting) = mpsc::channel(64);
        room.attach(other, tx, watch::channel(false).0).unwrap();
        room.receive(1, 0, request.clone()).unwrap();
        assert!(!room.seats[1].control_events_ready());
        let (tx, mut rx) = mpsc::channel(64);
        let (_, _, current, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        assert_ne!(first, current);
        room.receive(0, 0, request).unwrap();
        assert!(!room.seats[0].control_events_ready());
        room.receive(0, 0, confirm).unwrap();
        assert!(room.seats[0].control_events_ready());
        assert!(!room.seats[0].preamble.confirmed());
        assert!(room.scene_views[0].mirror.can_emit_respawn(id));
        room.detach(0, 0, first);
        assert_eq!(room.seats[0].gameplay_peer().unwrap().generation, current);
        let mut lifecycle = Vec::new();
        for age in 1..=7 {
            room.tick();
            if age == 1 {
                // The approach queued behind the scene while the writer
                // was still busy. Completing the scene clears AFK.
                room.seats[0].world_actor_written = true;
                room.world_connected(0, 0);
                assert!(!room.seats[0].presence.is_absent());
            }
            if index == 3 {
                assert!(!room.scene_views[0].mirror.get(id).unwrap().visible);
            }
            for m in std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records) {
                if matches!(
                    m.known_opcode(),
                    Some(Opcode::TeleportTo | Opcode::MoveToCorrection | Opcode::ActorRespawn)
                ) && m.body.starts_with(&actor.to_be_bytes())
                {
                    lifecycle.push((age, m));
                }
            }
        }
        assert!(prior.try_recv().is_err());
        assert!(
            std::iter::from_fn(|| waiting.try_recv().ok())
                .flat_map(Delivery::into_records)
                .all(|m| !matches!(
                    m.known_opcode(),
                    Some(Opcode::TeleportTo | Opcode::MoveToCorrection | Opcode::ActorRespawn)
                ))
        );
        let position = [home.x, height, home.y];
        assert_eq!(
            lifecycle,
            [
                (1, Message::actor_relocation(actor, position, 1)),
                (1, Message::position(wire, home.x, home.y)),
                (7, ActorRespawnBody { actor, position }.encode_padded()),
            ]
        );
    }
}

#[tokio::test]
async fn aral_crystal_and_surrender_keep_different_credit_rules_until_the_final_result() {
    use halcyon_protocol::{
        AttributeChange, EndMatchBody, EndMatchReason, ResourceChange, SurrenderVote,
    };
    use halcyon_sim::{Command, Kind, Position, TICK_HZ};

    for surrender in [false, true] {
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        let mut clients: Vec<_> = (0..6).map(|seat| connect(&mut room, seat)).collect();
        let mut received: [Vec<Message>; 6] = Default::default();
        let mut drain = |received: &mut [Vec<Message>; 6]| {
            for (rx, records) in clients.iter_mut().zip(received) {
                records.extend(
                    std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records),
                );
            }
        };
        room.world.tick = 308 * TICK_HZ;
        // Team 1's crystal is vulnerable, but a projectile after the vote
        // must not turn a passed surrender into a shatter.
        let mut crystal = None;
        for i in 6..room.world.entities.len() {
            let e = &room.world.entities[i];
            if e.team == 1 {
                match e.kind {
                    Kind::Tower => {
                        room.world.entities.set_hp(i, 0.);
                    }
                    Kind::Crystal => {
                        crystal = Some(i);
                    }
                    _ => {}
                }
            }
        }
        let crystal = crystal.unwrap();
        let target = room.world.entities[crystal].id;
        let position = room.world.entities.position(crystal);
        room.world.entities.set_hp(crystal, 0.1);
        room.world.entities.set_position(0, position);
        room.world.command(1, Command::Attack(target)).unwrap();
        room.world.entities.set_position(1, Position::default());
        room.world
            .entities
            .set_position(3, Position { x: 1., y: 0. });
        if surrender {
            for seat in 3..6 {
                room.vote_surrender(seat, SurrenderVote::Yes.raw());
            }
        } else {
            for _ in 0..TICK_HZ {
                room.tick();
                drain(&mut received);
                if room.phase == crate::RoomPhase::Ending {
                    break;
                }
            }
        }
        assert_eq!(room.phase, crate::RoomPhase::Ending);
        assert_eq!(room.world.pending_aral_winner(), Some(0));
        assert!(!room.accepts_gameplay_input());
        let start = room.world.tick;
        // ARAL 06/07 and 01/02: attacks still resolve. 0430, 0433
        // and 041D/8 survive both paths. Only the vote pays a bounty.
        room.world.entities.set_hp(3, 0.1);
        room.world.command(2, Command::Attack(4)).unwrap();
        let delay = if surrender { 15 } else { 6 } * TICK_HZ;
        for tick in 1..=delay {
            assert!(!*room.stop.borrow());
            room.tick();
            assert_eq!(room.world.tick, start + tick);
            drain(&mut received);
        }
        assert!(*room.stop.borrow());
        assert_eq!(room.world.winner, Some(0));
        assert_eq!(room.world.entities.hp(crystal) > 0., surrender);
        let scored = u32::from(surrender);
        assert_eq!(
            room.world
                .player_score(2)
                .unwrap()
                .combat_counters
                .kill_streak,
            scored
        );
        assert_eq!(
            room.world
                .player_score(4)
                .unwrap()
                .combat_counters
                .death_streak,
            scored
        );
        assert_eq!(
            room.world
                .player_score(2)
                .unwrap()
                .gold_income
                .last_hit_bounties
                > 0,
            surrender
        );
        room.tick();
        drain(&mut received);
        for (seat, stream) in received.iter().enumerate() {
            let results: Vec<_> = stream
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is(Opcode::EndMatch))
                .collect();
            assert_eq!(results.len(), 1, "seat {seat}");
            let (at, msg) = results[0];
            assert!(stream[at - 1].is(Opcode::PostMatchStats));
            let result = EndMatchBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!(result.team_word, 1);
            assert_eq!(
                result.reason,
                if surrender {
                    EndMatchReason::Surrender
                } else {
                    EndMatchReason::CrystalShattered
                }
            );
            assert_eq!(
                stream
                    .iter()
                    .filter(|m| m.is(Opcode::CrystalShattered))
                    .count(),
                usize::from(!surrender)
            );
            assert!(
                stream.iter().all(|m| !m.is(Opcode::SetSimulationSpeed)),
                "ARAL seat {seat} changed speed during settlement"
            );
        }
        let stream = &received[1];
        for opcode in [
            Opcode::ActorDeath,
            Opcode::ActorRespawnTimer,
            Opcode::ActorDead,
        ] {
            assert!(
                stream
                    .iter()
                    .any(|m| m.is(opcode) && m.body.starts_with(&1503u32.to_be_bytes())),
                "{opcode:?}"
            );
        }
        let counters: Vec<_> = stream
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|a| {
                matches!(
                    a.index,
                    AttributeChange::HERO_DEATHS_INDEX | AttributeChange::HERO_KILLS_INDEX
                )
            })
            .map(|a| (a.actor, a.index))
            .collect();
        assert_eq!(
            counters,
            if surrender {
                vec![(1503, 42), (1501, 41)]
            } else {
                Vec::new()
            }
        );
        assert!(
            stream
                .iter()
                .filter_map(ResourceChange::read)
                .any(|r| r.actor == 1501 && r.index == 8 && r.value > 2.)
        );
    }
}

#[tokio::test]
async fn aral_large_jump_snaps_to_the_ground_height() {
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .install_map_data(halcyon_data::GameData::builtin())
        .unwrap();
    room.world.set_external_bot_driver(true);
    room.world.tick = 100 * halcyon_sim::TICK_HZ;
    let mut rx = connect(&mut room, 0);
    let actor = u32::from(messages::wire_id(room.world.entities[0].id));
    room.world
        .entities
        .set_position(0, halcyon_sim::Position { x: -10., y: 4. });
    for _ in 0..3 {
        room.tick();
    }
    while rx.try_recv().is_ok() {}
    let landed = halcyon_sim::Position { x: 0., y: 4. };
    let ground = messages::movement_point(&room.world, landed);
    assert_ne!(ground[1], 0.);
    room.world.entities.set_position(0, landed);
    room.tick();
    let snaps: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .filter(|m| m.is(Opcode::TeleportTo) && m.body.starts_with(&actor.to_be_bytes()))
        .collect();
    assert_eq!(snaps, [Message::actor_relocation(actor, ground, 0)]);
}

#[tokio::test]
async fn solo_aral_emits_level_up_for_dead_and_fogged_declared_enemies() {
    use halcyon_protocol::LevelUpBody;
    use halcyon_sim::{Event, Position, ProgressionEvent, TICK_HZ};

    for control_world in [true, false] {
        let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            KnownQueue::BattleRoyaleBotsSolo.as_str(),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        room.seats[0].control_world = control_world;
        room.world.tick = 40 * TICK_HZ;
        let enemy_idx = 3;
        let enemy_id = room.world.entities[enemy_idx].id;
        let enemy_wire = u32::from(messages::wire_id(enemy_id));
        assert!(room.scene_views[0].knows(enemy_id));
        while rx.try_recv().is_ok() {}

        // Move enemy into fog far from seat 0 and test both dead (full_broadcast)
        // and fogged-alive (non-full-broadcast) enemy level-ups.
        room.world
            .entities
            .set_position(0, Position { x: -40.0, y: 0.0 });
        room.world
            .entities
            .set_position(enemy_idx, Position { x: 40.0, y: 0.0 });
        if control_world {
            room.world.entities.set_hp(enemy_idx, 0.0);
        }
        room.world.entities.set_level(enemy_idx, 6);
        room.world.tick += 1;

        let events = [Event::Progression(ProgressionEvent::Level {
            id: enemy_id,
            level: 6,
        })];
        room.replicate(&events);

        let sent: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let levels: Vec<LevelUpBody> = sent
            .iter()
            .filter(|m| m.is(Opcode::LevelUp))
            .map(|m| LevelUpBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|b| b.actor == enemy_wire)
            .collect();
        assert_eq!(
            levels,
            [LevelUpBody {
                actor: enemy_wire,
                operand: 1,
            }],
            "control_world={control_world}: solo ARAL must emit 0x0434 LevelUp for declared enemy"
        );
    }
}

#[tokio::test]
async fn amael_c_lunge_after_walk_does_not_emit_premature_stop_actor_on_following_tick() {
    use halcyon_protocol::StopActorBody;
    use halcyon_sim::{AbilitySlot, CastTarget, Command, Position, TICK_HZ};

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world
        .select_hero(0, "Amael", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.enable_builtin_hero_kits();
    room.world.set_external_bot_driver(true);
    // Viewer is seat 1 (ally), watching remote Amael (seat 0, wire 1500) lunge at enemy seat 3.
    let mut rx = connect(&mut room, 1);
    let team = room.world.entities[1].team;
    let opening = aral::opening(&mut room, 1, Some(team));
    room.scene_views[1].declarations(&opening);
    room.world.tick = 40 * TICK_HZ;
    room.world.entities.set_level(0, 6);
    room.world.entities.set_skill_points(0, 1);
    let mut vitals = room.world.entities.vitals(0);
    vitals.max_energy = 500.0;
    vitals.energy = 500.0;
    room.world.entities.set_vitals(0, vitals);
    room.world
        .entities
        .set_position(0, Position { x: 0.0, y: 4.0 });
    room.world
        .entities
        .set_position(1, Position { x: 0.0, y: 4.0 });
    room.world
        .entities
        .set_position(3, Position { x: 5.5, y: 4.0 });
    let amael_id = room.world.entities[0].id;
    let amael_wire = u32::from(messages::wire_id(amael_id));
    let victim_id = room.world.entities[3].id;
    room.world
        .command(amael_id, Command::Learn(AbilitySlot::C))
        .unwrap();
    // Have Amael walk for 2 ticks so seat 1's movement tracker records an active walk path.
    room.world
        .command(amael_id, Command::MoveTo(Position { x: 10.0, y: 4.0 }))
        .unwrap();
    room.tick();
    room.tick();
    while rx.try_recv().is_ok() {}

    // Cast Amael C while walking: viewer must receive 0x0403 AutoMoveTo and must NOT
    // receive a premature 0x03FB StopActor on the following ticks of the 6-tick lunge.
    room.world
        .command(
            amael_id,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(victim_id),
            },
        )
        .unwrap();
    room.tick();
    let cast_tick: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    assert!(
        cast_tick
            .iter()
            .any(|m| m.forced_move().is_some_and(|f| f.actor == amael_wire)),
        "expected 0x0403 AutoMoveTo on Amael C cast tick"
    );

    for follow_tick in 1..=3 {
        room.tick();
        let next_msgs: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let premature_stop = next_msgs.iter().any(|m| {
            m.is(Opcode::StopActor)
                && StopActorBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|stop| stop.actor == amael_wire)
        });
        assert!(
            !premature_stop,
            "tick +{follow_tick} after Amael C 0x0403 must not emit premature 0x03FB StopActor"
        );
    }
}

#[tokio::test]
async fn aral_fogged_enemy_streams_regen_and_open_ground_trap_does_not_leak_aux() {
    use halcyon_protocol::{ActorResource, MASK_HIDDEN, ResourceChange};
    use halcyon_sim::{BasicItem, Command, Event, ItemTarget, Position, ProgressionEvent};

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let mut rx = connect(&mut room, 0);
    let team = room.world.entities[0].team;
    let opening = aral::opening(&mut room, 0, Some(team));
    room.scene_views[0].declarations(&opening);

    let enemy_idx = (1..6)
        .find(|&i| room.world.entities[i].team != team)
        .unwrap();
    let enemy_id = room.world.entities[enemy_idx].id;
    let enemy_wire = u32::from(messages::wire_id(enemy_id));
    assert!(room.scene_views[0].knows(enemy_id));

    // Place viewer far away and enemy on open ground out of sight.
    let base_pos = room.world.entities.position(0);
    let open_pos = Position { x: 24.0, y: 0.0 };
    assert!(!room.world.in_brush(open_pos));
    room.world
        .entities
        .set_position(0, Position { x: -40.0, y: 0.0 });
    room.world.entities.set_position(enemy_idx, open_pos);
    room.visible[usize::from(team)].remove(&enemy_id);

    // 1. Living fogged enemy hero must still receive HealthRegenerated & EnergyRestored deltas.
    let regen_events = [
        Event::Progression(ProgressionEvent::HealthRegenerated {
            id: enemy_id,
            delta: 4.5,
        }),
        Event::Progression(ProgressionEvent::EnergyRestored {
            id: enemy_id,
            amount: 3.25,
            energy: 250.0,
        }),
    ];
    room.replicate(&regen_events);
    let sent: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    let deltas: Vec<_> = sent
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| r.actor == enemy_wire)
        .map(|r| (r.resource(), r.value, r.set_mode))
        .collect();
    assert!(
        deltas.contains(&(ActorResource::Hp, 4.5, 0)),
        "ARAL must stream HealthRegenerated for declared fogged enemy: {deltas:?}"
    );
    assert!(
        deltas.contains(&(ActorResource::Energy, 3.25, 0)),
        "ARAL must stream EnergyRestored for declared fogged enemy: {deltas:?}"
    );

    // 2. Open-ground hidden enemy (`!team_sees`) near a ScoutTrap must keep aux == MASK_HIDDEN.
    let viewer_id = room.world.entities[0].id;
    room.world.entities.set_position(0, base_pos);
    room.world.entities.set_gold(0, 50_000);
    let trap = room
        .world
        .purchase(viewer_id, BasicItem::ScoutTrap)
        .unwrap()
        .granted
        .instance;
    room.world.entities.set_position(0, open_pos);
    room.world
        .command(
            viewer_id,
            Command::ActivateItem {
                instance: trap,
                target: ItemTarget::SelfCast,
            },
        )
        .unwrap();
    room.world.step();
    room.world
        .entities
        .set_position(0, Position { x: -40.0, y: 0.0 });
    let (row, _) = super::actor_visibility_rows(
        &room.world,
        enemy_idx,
        room.world.entities.view(enemy_idx),
        team,
        false,
    );
    assert_eq!(
        row.aux, MASK_HIDDEN,
        "hidden open-ground enemy near a ScoutTrap must not leak aux = MASK_NORMAL"
    );
}

#[tokio::test]
async fn aral_fogged_enemy_streams_lifespring_heals_npc_damage_and_paid_casts() {
    use halcyon_protocol::{ActorResource, ImpactBody, ResourceChange};
    use halcyon_sim::{
        CastTarget, CombatEvent, EquipmentHeal, Event, HealKind, HeroAbilityEvent, ImpactEffect,
        ItemEvent, Kind, Position,
    };

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let mut rx = connect(&mut room, 0);
    let team = room.world.entities[0].team;
    let opening = aral::opening(&mut room, 0, Some(team));
    room.scene_views[0].declarations(&opening);

    let enemy_idx = (1..6)
        .find(|&i| room.world.entities[i].team != team)
        .unwrap();
    let enemy_id = room.world.entities[enemy_idx].id;
    let enemy_wire = u32::from(messages::wire_id(enemy_id));
    let ally_id = room.world.entities[0].id;
    let ally_wire = u32::from(messages::wire_id(ally_id));
    let other_enemy_id = (1..6)
        .find(|&i| i != enemy_idx && room.world.entities[i].team != team)
        .map(|i| room.world.entities[i].id)
        .unwrap();
    let turret_id = room
        .world
        .entities
        .iter()
        .find(|e| e.kind == Kind::Tower && e.team == team)
        .unwrap()
        .id;
    let turret_wire = u32::from(messages::wire_id(turret_id));

    // Place viewer far away and hide enemy hero in fog.
    room.world
        .entities
        .set_position(0, Position { x: -40.0, y: 0.0 });
    room.world
        .entities
        .set_position(enemy_idx, Position { x: 24.0, y: 0.0 });
    room.visible[usize::from(team)].remove(&enemy_id);

    let events = [
        Event::Item(ItemEvent::LifespringPulse {
            actor: enemy_id,
            amount: 12.5,
            during_respawn: false,
        }),
        Event::Item(ItemEvent::EquipmentHeal {
            actor: enemy_id,
            kind: EquipmentHeal::Vampirism,
            amount: 18.25,
        }),
        Event::Combat(CombatEvent::Heal {
            source: enemy_id,
            target: enemy_id,
            amount: 42.0,
            hp: 1000.0,
            kind: HealKind::Ability,
        }),
        Event::Combat(CombatEvent::Damage {
            source: turret_id,
            target: enemy_id,
            amount: 150.0,
            hp: 850.0,
            effect: ImpactEffect::Standard,
            projectile: None,
            presentation: None,
        }),
        // Friendly-team hero damage on a fogged declared enemy (e.g. Reim Frostbite DoT
        // in retail 8033dd36 #43991/#44021) streams 0x041E through fog so client HP stays
        // authoritative, while enemy-vs-enemy brush damage remains hidden.
        Event::Combat(CombatEvent::Damage {
            source: ally_id,
            target: enemy_id,
            amount: 50.63,
            hp: 799.37,
            effect: ImpactEffect::Standard,
            projectile: None,
            presentation: None,
        }),
        Event::Combat(CombatEvent::Damage {
            source: other_enemy_id,
            target: enemy_id,
            amount: 77.0,
            hp: 722.37,
            effect: ImpactEffect::Standard,
            projectile: None,
            presentation: None,
        }),
    ];
    room.replicate(&events);
    let sent: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();

    let hp_deltas: Vec<_> = sent
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| r.actor == enemy_wire && r.resource() == ActorResource::Hp)
        .map(|r| (r.value, r.set_mode))
        .collect();
    assert!(
        hp_deltas.contains(&(12.5, 0)),
        "ARAL must stream living LifespringPulse for declared fogged enemy: {hp_deltas:?}"
    );

    let impacts: Vec<_> = sent
        .iter()
        .filter(|m| m.is(Opcode::HealthImpact))
        .filter_map(|m| ImpactBody::read_body(&m.body).ok())
        .filter(|i| i.target == enemy_wire)
        .map(|i| (i.source, i.operand))
        .collect();
    assert!(
        impacts.contains(&(u32::MAX, 18.25)),
        "ARAL must stream fogged EquipmentHeal(Vampirism): {impacts:?}"
    );
    assert!(
        impacts.contains(&(enemy_wire, 42.0)),
        "ARAL must stream fogged CombatEvent::Heal: {impacts:?}"
    );
    assert!(
        impacts.contains(&(turret_wire, -150.0)),
        "ARAL must stream fogged turret 0x041E damage on declared enemy hero: {impacts:?}"
    );
    assert!(
        impacts
            .iter()
            .any(|&(src, amt)| src == ally_wire && (amt + 50.63).abs() < 1e-2),
        "ARAL must stream friendly-team hero damage on fogged declared enemy (retail 8033dd36 #43991): {impacts:?}"
    );
    assert!(
        !impacts.iter().any(|&(_, amt)| (amt + 77.0).abs() < 1e-3),
        "ARAL must keep enemy-vs-enemy fog damage private: {impacts:?}"
    );

    // Paid ARAL cast in fog (e.g. Varya Spear) must stream its 0x041D energy debit + 0x0416 play.
    let data = halcyon_data::GameData::builtin();
    room.world.select_hero(enemy_idx, "Varya", data).unwrap();
    let spear_event = Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted {
        source: enemy_id,
        target: CastTarget::Point(Position { x: 10.0, y: 0.0 }),
        cost: 475.0,
    });
    crate::abilities::publish_before_impacts(&mut room, &[spear_event]);
    let cast_sent: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    assert!(
        cast_sent.iter().any(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == enemy_wire
                    && r.resource() == ActorResource::Energy
                    && r.set_mode == 0
                    && (r.value + 475.0).abs() < 1e-3
            })
        }),
        "ARAL must stream paid fogged Varya A energy debit: {cast_sent:?}"
    );
    assert!(
        cast_sent.iter().any(|m| m.is(Opcode::PlayPointAbility)),
        "ARAL paid fogged cast must pair its 0x041D debit with 0x0416 play: {cast_sent:?}"
    );
}

#[test]
fn lyra_portal_supersedes_active_fixed_dash() {
    use halcyon_sim::{
        AbilitySlot, CastTarget, CombatEvent, Command, ForcedMoveKind, Position, TICK_HZ, World,
    };

    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(901, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.set_external_bot_driver(true);
    world.select_hero(0, "Lyra", data).unwrap();
    world.select_hero(1, "Lance", data).unwrap();
    world.entities.set_level(0, 6);
    world.entities.set_level(1, 6);
    world.entities.set_ability_ranks(0, [2, 2, 1]);
    world.entities.set_ability_ranks(1, [2, 2, 1]);
    world.entities.set_energy(0, 1000.0);
    world.entities.set_energy(1, 1000.0);

    // Place Lyra and Lance on the same team near lane center.
    let gate_a = Position { x: -18.0, y: 4.0 };
    let gate_b = Position { x: -10.0, y: 4.0 };
    world.entities[0].team = 1;
    world.entities[1].team = 1;
    world.entities.set_position(0, gate_a);
    world
        .entities
        .set_position(1, Position { x: -15.0, y: 4.0 });
    world.tick = 40 * TICK_HZ;

    // Lyra opens Arcane Passage from gate_a -> gate_b.
    let lyra_id = world.entities[0].id;
    let lance_id = world.entities[1].id;
    world
        .command(
            lyra_id,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(gate_b),
            },
        )
        .unwrap();
    for _ in 0..12 {
        world.step();
    }

    // Lance dashes west through gate_a toward (-23.0, 4.0).
    world
        .command(
            lance_id,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: -23.0, y: 4.0 }),
            },
        )
        .unwrap();
    let mut portal_dest = None;
    for _ in 0..20 {
        let evs = world.step();
        for ev in &evs {
            if let halcyon_sim::Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Portal,
                destination,
                ..
            }) = *ev
                && actor == lance_id
            {
                portal_dest = Some(destination);
            }
        }
        if let Some(dest) = portal_dest {
            // Once portalled, Lance's superseded FixedDash must NOT pull him back west.
            let pos = world.entities.position(1);
            assert!(
                (pos.x - dest.x).hypot(pos.y - dest.y) < 0.5,
                "superseded FixedDash must not pull Lance back from LyraPortal exit {dest:?}; got {pos:?}"
            );
        }
    }
    assert!(
        portal_dest.is_some(),
        "expected Lance to transit LyraPortal during dash"
    );
}

#[tokio::test]
async fn aral_same_tick_flask_pulse_precedes_legacy_cast_energy_debit() {
    use halcyon_protocol::{ActorResource, ResourceChange};
    use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event, ItemEvent, Position};

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let data = halcyon_data::GameData::builtin();
    room.world.select_hero(0, "Phinn", data).unwrap();
    room.world.entities.set_max_energy(0, 420.0);
    room.world.entities.set_energy(0, 375.0);
    let phinn_id = room.world.entities[0].id;
    let phinn_wire = u32::from(messages::wire_id(phinn_id));
    let mut rx = connect(&mut room, 0);
    let team = room.world.entities[0].team;
    let opening = aral::opening(&mut room, 0, Some(team));
    room.scene_views[0].declarations(&opening);

    let events = vec![
        Event::Item(ItemEvent::FlaskPulse {
            actor: phinn_id,
            energy: 7.56,
            heal: 21.0,
            shields: None,
        }),
        Event::Combat(CombatEvent::CastStarted {
            source: phinn_id,
            slot: AbilitySlot::B,
            target: CastTarget::Point(Position::default()),
            windup_ticks: 0,
            energy_spent: Some(45.0),
            selector_override: None,
            aim_height: None,
        }),
    ];
    crate::abilities::publish_before_impacts_for_tick(&mut room, &events);
    let early: Vec<Message> = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    assert!(
        !early.iter().any(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == phinn_wire && r.resource() == ActorResource::Energy && r.value < 0.0
            })
        }),
        "legacy cast debit must defer behind same-tick FlaskPulse energy instead of flushing early: {early:?}"
    );
    assert!(
        !room.ability_wire.deferred_legacy_casts.is_empty(),
        "expected legacy cast debit to be deferred for causal Phase 4 replay"
    );
}
