use crate::abilities::{catalog, legacy::ringo};
use crate::host::manager::Rooms;
use crate::modes::scene::mode_variables::{
    COUNTDOWN_DURATION_KEY, COUNTDOWN_PAUSED_KEY, COUNTDOWN_START_KEY,
};
use crate::replication::messages::wire_id;
use crate::replication::npc_projectile;
use crate::transport::{Delivery, recording};
use crate::{Message, Opcode, Room, RoomPhase, wire_opcode};
use halcyon_data::{
    EntityTemplate, GameData, hero_basic_attack_profile_by_raw, is_valid_hero_basic_projectile,
    lookup_hero_ability_slots_by_raw,
};
use halcyon_protocol::{
    BuffDefinition, Fields, HeroSpawnBody, ModifyBasicAttackTargetBody, PlayTargetAbilityBody,
    RequestModifyBasicAttackTargetBody, draft::DraftAction,
};
use halcyon_sim::{AbilitySlot, CastTarget, Command, Event, Kind, Position, map_blitz};
use halcyon_sim::{CombatEvent, ObjectiveEvent};
use halcyon_types::{BotDifficulty, MatchHost, Reservation};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn dist_2d(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(b.y - a.y)
}

#[tokio::test]
async fn blitz_alpha_owner_turn_attack_and_cast_match_world_and_wire_timing() {
    use halcyon_protocol::{
        ImpactBody, MovePointRequestBody, MoveToBody, RequestTargetAbilityBody,
        RequestUpgradeAbilityBody,
    };

    let (_rooms, _, shared, mut rx, _) = confirm_seeded_solo_room(
        "blitz_bots_solo",
        Some(["Alpha", "Gwen", "Grace", "Petal", "Ozo", "Lyra"]),
        None,
        Some(83),
    );
    let mut room = shared.lock().unwrap();
    for seat in 1..6 {
        room.world.entities[seat].bot = false;
    }
    while room.world.tick < map_blitz::BLITZ_CAMP_START {
        room.tick();
        drain(&mut rx);
    }
    let camp_anchor = Position {
        x: -43.42,
        y: 31.11,
    };
    let neutral = room
        .world
        .entities
        .iter_views()
        .find(|actor| actor.kind == Kind::Neutral && dist_2d(actor.position(), camp_anchor) < 0.02)
        .expect("western Blitz camp member");
    let (target, center) = (neutral.id, neutral.position());
    let target_index = room
        .world
        .entities
        .iter_views()
        .position(|actor| actor.id == target)
        .unwrap();
    let owner = room.world.entities[0].id;
    let owner_wire = u32::from(wire_id(owner));
    let target_wire = u32::from(wire_id(target));
    let origin = Position {
        x: center.x + 2.10,
        y: center.y - 2.02,
    };
    // Start within the camp's approach corridor. Every later position is simulated.
    room.world.entities.set_position(0, origin);
    room.receive(
        0,
        0,
        RequestUpgradeAbilityBody { ability_slot: 1 }.encode_padded(),
    )
    .unwrap();
    let mut previous = origin;
    for y_offset in [-0.5, 0.5] {
        let tick = room.world.tick;
        let destination = MovePointRequestBody {
            x: origin.x,
            y: origin.y + y_offset,
        };
        let reply = room.receive(0, 0, destination.encode_padded()).unwrap();
        let ack = reply
            .iter()
            .filter(|msg| msg.is(Opcode::MoveTo))
            .find_map(|msg| MoveToBody::read_exact_or_padded(&msg.body).ok())
            .expect("MoveTo reply on the request tick");
        assert_eq!(room.world.tick, tick);
        assert_eq!((ack.x, ack.y), (destination.x, destination.y));
        room.tick();
        drain(&mut rx);
        let moved = room.world.entities.position(0);
        assert_eq!(room.world.tick, tick + 1);
        let goal = Position {
            x: destination.x,
            y: destination.y,
        };
        assert!(dist_2d(moved, goal) < dist_2d(previous, goal));
        assert!(
            (moved.y - previous.y) * y_offset > 0.0,
            "{previous:?} -> {moved:?}"
        );
        previous = moved;
    }

    let attack_input_tick = room.world.tick;
    let reply = room
        .receive(
            0,
            0,
            RequestModifyBasicAttackTargetBody {
                target: target_wire,
                flag: 0,
            }
            .encode_padded(),
        )
        .unwrap();
    assert!(reply.iter().any(|msg| {
        msg.is(Opcode::ModifyBasicAttackTarget)
            && ModifyBasicAttackTargetBody::read_exact(&msg.body)
                .is_ok_and(|body| body.target == Some(target_wire))
    }));
    let mut world_releases = Vec::new();
    let mut wire_releases = Vec::new();
    let mut swing_windups = Vec::new();
    let mut world_hits = Vec::new();
    let mut wire_hits = Vec::new();
    let mut steps = 0;
    while world_hits.is_empty() && steps < 10 {
        steps += 1;
        let events = room.tick_capturing_events();
        let tick = room.world.tick;
        world_releases.extend(events.iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::Attack { source, target, .. }) if *source == owner => {
                Some((tick, *target))
            }
            _ => None,
        }));
        swing_windups.extend(events.iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::AttackSwingStarted {
                source,
                target,
                windup_ticks,
            }) if *source == owner => Some((tick, *target, *windup_ticks)),
            _ => None,
        }));
        world_hits.extend(events.iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::Damage {
                source,
                target,
                amount,
                ..
            }) if *source == owner => Some((tick, u32::from(wire_id(*target)), -*amount)),
            _ => None,
        }));
        let messages = drain(&mut rx);
        wire_releases.extend(
            messages
                .iter()
                .filter(|msg| msg.is(Opcode::PlayTargetAbility))
                .filter_map(|msg| PlayTargetAbilityBody::read_exact_or_padded(&msg.body).ok())
                .filter(|body| body.actor == owner_wire && (9..=11).contains(&body.selector))
                .map(|body| (tick, body.target)),
        );
        wire_hits.extend(
            messages
                .iter()
                .filter(|msg| msg.is(Opcode::HealthImpact))
                .filter_map(|msg| ImpactBody::read_body(&msg.body).ok())
                .filter(|body| body.source == owner_wire && body.operand < 0.0)
                .map(|body| (tick, body.target, body.operand)),
        );
    }
    let matches_attack = |tick, target| {
        world_releases == [(tick, target)] && wire_releases == [(tick, u32::from(wire_id(target)))]
    };
    assert!(
        matches_attack(attack_input_tick + 1, target),
        "World {world_releases:?}, wire {wire_releases:?}"
    );
    assert!(!matches_attack(attack_input_tick + 1, owner));
    assert!(!matches_attack(attack_input_tick, target));
    assert_eq!(swing_windups.len(), 1);
    let windup_ticks = swing_windups[0].2;
    assert!(
        windup_ticks >= 3,
        "melee swing must defer impact past release tick, got windup_ticks={windup_ticks}"
    );
    assert_eq!(world_hits.len(), 1);
    assert_eq!(
        (world_hits[0].0, world_hits[0].1),
        (attack_input_tick + 1 + windup_ticks, target_wire)
    );
    assert_eq!(wire_hits, world_hits);

    let cast_input_tick = room.world.tick;
    let cast_reply = room
        .receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: target_wire,
                selector: 1,
            }
            .encode_padded(),
        )
        .unwrap();
    assert!(
        cast_reply
            .iter()
            .all(|msg| !msg.is(Opcode::PlayTargetAbility))
    );
    let mut world_cast_starts = Vec::new();
    let mut world_casts = Vec::new();
    let mut wire_casts = Vec::new();
    let mut wire_dashes = Vec::new();
    let mut charge_hits = Vec::new();
    for _ in 0..8 {
        let events = room.tick_capturing_events();
        let tick = room.world.tick;
        // The camp unit takes its last approach step before the cast resolves.
        let target_position = room.world.entities.position(target_index);
        world_cast_starts.extend(events.iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::CastStarted {
                source,
                slot: AbilitySlot::B,
                target,
                ..
            }) if *source == owner => Some((tick, *target)),
            _ => None,
        }));
        world_casts.extend(events.iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::Cast {
                source,
                slot: AbilitySlot::B,
                target,
                ..
            }) if *source == owner => Some((tick, *target, target_position)),
            _ => None,
        }));
        for msg in drain(&mut rx) {
            if msg.is(Opcode::HealthImpact) {
                let hit = ImpactBody::read_body(&msg.body).unwrap();
                if (hit.source, hit.target) == (owner_wire, target_wire) && hit.operand < 0. {
                    charge_hits.push((tick, room.world.entities.position(0)));
                }
            }
            if msg.is(Opcode::PlayTargetAbility)
                && let Ok(body) = PlayTargetAbilityBody::read_exact_or_padded(&msg.body)
                && body.actor == owner_wire
                && body.selector == 1
            {
                wire_casts.push((tick, body.target));
            }
            if let Some(dash) = msg.forced_move().filter(|dash| dash.actor == owner_wire) {
                wire_dashes.push((
                    tick,
                    dash.speed,
                    Position {
                        x: dash.destination[0],
                        y: dash.destination[2],
                    },
                ));
            }
        }
    }
    let cast_tick = cast_input_tick + 1;
    assert_eq!(world_cast_starts, [(cast_tick, CastTarget::Entity(target))]);
    let [(world_tick, world_target, dash_target)] = world_casts.as_slice() else {
        panic!("expected one World B: {world_casts:?}");
    };
    assert_eq!(
        (*world_tick, *world_target),
        (cast_tick, CastTarget::Entity(target))
    );
    // Core Charge has no windup: 0x0415 and the 0x0403 dash share the cast tick.
    assert_eq!(wire_casts, [(cast_tick, target_wire)]);
    let [(dash_tick, speed, endpoint)] = wire_dashes.as_slice() else {
        panic!("expected one Core Charge dash: {wire_dashes:?}");
    };
    assert_eq!((*dash_tick, *speed), (cast_tick, 16.0));
    assert!(
        (dist_2d(*endpoint, *dash_target) - 1.9).abs() < 0.001,
        "endpoint {endpoint:?}, target {dash_target:?}"
    );
    let [(landing, _), _] = charge_hits.as_slice() else {
        panic!("expected both Core Charge hits: {charge_hits:?}");
    };
    assert!(*landing > cast_tick);
    assert_eq!(charge_hits, [(*landing, *endpoint); 2]);
}

fn test_data() -> Option<Arc<GameData>> {
    Some(Arc::clone(GameData::builtin()))
}

pub(crate) fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(d) = rx.try_recv() {
        out.extend(d.into_records());
    }
    out
}

type LockedRoom = (Rooms, Uuid, Arc<Mutex<Room>>, mpsc::Receiver<Delivery>);
type ConfirmedRoom = (
    Rooms,
    Uuid,
    Arc<Mutex<Room>>,
    mpsc::Receiver<Delivery>,
    Vec<Message>,
);

/// Lock on the control stream and receive the opening on a separate data stream.
pub(crate) fn attach_solo_data(mode: &str, heroes: &[&str]) -> ConfirmedRoom {
    let (rooms, id, shared, _control_rx) =
        lock_solo_roster(mode, Some(heroes), None, None, vec![0]);
    let (data, rx) = mpsc::channel(32);
    let opening = {
        let mut room = shared.lock().unwrap();
        let player = room.players[0];
        let (_, channel, _, batch) = room.attach(player, data, watch::channel(false).0).unwrap();
        assert_eq!(channel, 1);
        assert_eq!(room.phase, RoomPhase::Running);
        batch
    };
    (rooms, id, shared, rx, opening)
}

pub(crate) fn confirm_solo_room(
    mode: &str,
    team_heroes: Option<[&str; 6]>,
    difficulty: Option<BotDifficulty>,
) -> ConfirmedRoom {
    confirm_seeded_solo_room(mode, team_heroes, difficulty, None)
}

pub(crate) fn confirm_seeded_solo_room(
    mode: &str,
    team_heroes: Option<[&str; 6]>,
    difficulty: Option<BotDifficulty>,
    seed_offset: Option<u64>,
) -> ConfirmedRoom {
    confirm_solo_roster(
        mode,
        team_heroes.as_ref().map(<[_; 6]>::as_slice),
        difficulty,
        seed_offset,
    )
}

/// Everything one seat is sent while `room` runs for `ticks`.
pub(crate) fn run_match(
    room: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    ticks: u64,
) -> Vec<Message> {
    let mut messages = Vec::new();
    for _ in 0..ticks {
        room.tick_capturing_events();
        while let Ok(delivery) = rx.try_recv() {
            messages.extend(delivery.into_records());
        }
    }
    messages
}

pub(crate) fn confirm_solo_roster(
    mode: &str,
    team_heroes: Option<&[&str]>,
    difficulty: Option<BotDifficulty>,
    seed_offset: Option<u64>,
) -> ConfirmedRoom {
    confirm_solo_roster_with_teams(mode, team_heroes, difficulty, seed_offset, Vec::new())
}

fn lock_solo_roster(
    mode: &str,
    team_heroes: Option<&[&str]>,
    difficulty: Option<BotDifficulty>,
    seed_offset: Option<u64>,
    teams: Vec<u8>,
) -> LockedRoom {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        test_data(),
    );
    let mut seed = u128::from(halcyon_data::fnv1a_32_const(mode));
    if let Some(heroes) = team_heroes {
        for h in heroes {
            seed = seed
                .wrapping_mul(0x100_0000_01b3)
                .wrapping_add(u128::from(halcyon_data::fnv1a_32_const(h)));
        }
    }
    let id = Uuid::from_u128(
        (0x5072_6f74_6f49_6e76_0000_0000_0000_0000 | seed)
            ^ u128::from(seed_offset.unwrap_or_default()),
    );
    let player = Uuid::from_u128(0x506c_6179_6572_3030_0000_0000_0000_0001 ^ seed);
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams,
            mode: mode.into(),
            difficulty,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx, rx) = mpsc::channel(4096);
    {
        let mut room = shared.lock().unwrap();
        room.admitted = true;
        room.attach(player, tx, watch::channel(false).0).unwrap();
        if let Some(heroes) = team_heroes.filter(|_| seed_offset.is_some()) {
            let data = room.data.clone().unwrap();
            // The fixture supplies bot picks before the owner's ordinary selection and lock.
            // Updating afterward can leave the original random owner pick blocked by an ally.
            for (seat, &hero) in heroes.iter().enumerate().skip(1) {
                room.world.select_hero(seat, hero, &data).unwrap();
                room.picks[seat].name = hero.into();
                room.picks[seat].skin = data
                    .indexed_skin(hero, None)
                    .unwrap_or_else(|| halcyon_data::skins::default_skin_hash(hero));
            }
            let hero = halcyon_data::hero_ability_profile_by_id(heroes[0]).unwrap();
            room.receive(
                0,
                0,
                DraftAction::SelectHero {
                    hero_id: u32::from(hero.template.as_raw()),
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
            assert_eq!(room.picks[0].name, heroes[0]);
        }
        let lock_msg = if room.world.is_5v5_enabled() {
            DraftAction::LockHero { confirm: 1 }.encode()
        } else {
            Message::known(Opcode::DraftLockHero, [])
        };
        let _ = room.receive(0, 0, lock_msg);
        if let Some(heroes) = team_heroes.filter(|_| seed_offset.is_none()) {
            if room.world.entities.len() < 6 {
                let _ = crate::modes::fun_modes::prepare_world(&mut room);
            }
            for (seat, hero_name) in heroes.iter().enumerate() {
                if let Some(data) = room.data.clone() {
                    room.world
                        .select_hero(seat, hero_name, &data)
                        .unwrap_or_else(|err| panic!("select_hero {hero_name} failed: {err}"));
                }
                room.picks[seat].name = (*hero_name).into();
            }
        }
    }
    (rooms, id, shared, rx)
}

fn confirm_solo_roster_with_teams(
    mode: &str,
    team_heroes: Option<&[&str]>,
    difficulty: Option<BotDifficulty>,
    seed_offset: Option<u64>,
    teams: Vec<u8>,
) -> ConfirmedRoom {
    let (rooms, id, shared, mut rx) =
        lock_solo_roster(mode, team_heroes, difficulty, seed_offset, teams);
    let opening = {
        let mut room = shared.lock().unwrap();
        room.seats[0].loading_roster_sent = true;
        let _ = room.receive(0, 0, Message::known(Opcode::RequestSceneSnapshot, [0; 6]));
        let wire_hero = u32::from(wire_id(room.world.entities[0].id));
        let mut confirm = [0u8; 6];
        confirm[..4].copy_from_slice(&wire_hero.to_be_bytes());
        confirm[4..].copy_from_slice(&[1, 0]);
        let mut opening = room
            .receive(0, 0, Message::known(Opcode::ConfirmSceneOwner, confirm))
            .unwrap();
        // The socket writer sends both deliveries. StartMatch and the first
        // meter updates are part of the seat's recording as well.
        opening.extend(
            room.receive(0, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
                .unwrap(),
        );
        room.seats[0].world_actor_written = true;
        room.seats[0].control_world = true;
        if seed_offset.is_some() {
            assert_eq!(
                room.phase,
                RoomPhase::Running,
                "native scene did not start for {id}"
            );
            assert!(
                room.seats[0].preamble.confirmed(),
                "native scene not confirmed for {id}"
            );
        } else if room.phase != RoomPhase::Running {
            room.phase(RoomPhase::Running);
        }
        opening
    };
    let _ = drain(&mut rx);
    (rooms, id, shared, rx, opening)
}

#[tokio::test]
async fn red_solo_rise_owner_receives_all_camp_viewers() {
    let (_rooms, _, shared, mut rx, _) =
        confirm_solo_roster_with_teams("5v5_bots_solo", None, None, None, vec![1]);
    let mut room = shared.lock().unwrap();
    assert_eq!(room.world.entities[0].team, 1);
    room.world.tick = 389;
    let rows = run_match(&mut room, &mut rx, 1);
    let camp_rows: Vec<_> = rows
        .into_iter()
        .filter(|row| row.is(Opcode::SetMinimapSpawnPhase) || row.is(Opcode::CampVisibility))
        .collect();
    assert_eq!(camp_rows.len(), 108);
    let (groups, remainder) = camp_rows.as_chunks::<9>();
    assert!(remainder.is_empty());
    for (group, actor) in groups.iter().zip(6580..6592) {
        assert_eq!(
            group[0],
            Message::minimap_spawn_phase(
                actor,
                20.,
                halcyon_protocol::MinimapSpawnPhase::Countdown
            )
        );
        for (viewer, row) in (0..8).zip(&group[1..]) {
            assert_eq!(
                *row,
                Message::camp_visibility(
                    actor,
                    viewer,
                    halcyon_protocol::CampVisibilityState::EmptyHidden
                )
            );
        }
    }
}

#[tokio::test]
async fn virtual_player_checks_energy_at_the_rank_learned_this_tick() {
    // In the seeded Blitz run Adagio had 174 energy. B costs 155 at rank
    // three and 180 at rank four. No other skill is affordable at 174.
    for (energy, casts) in [(174.0, 0), (185.0, 1)] {
        let (_rooms, _, shared, _rx, _) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Adagio", "Leo", "Caine", "Ringo", "Shin", "Ardan"]),
            Some(BotDifficulty::Medium),
            Some(20261131),
        );
        let mut room = shared.lock().unwrap();
        room.world.tick = 1784;
        let actors = &mut room.world.entities;
        actors[0].bot = true;
        actors.set_level(0, 11);
        actors.set_skill_points(0, 1);
        actors.set_ability_ranks(0, [5, 3, 2]);
        actors.set_energy(0, energy);
        actors.set_position(0, Position { x: -2., y: 4.5 });
        actors.set_position(3, Position { x: 2., y: 4.5 });
        let mut stats = halcyon_sim::BotDiagnostics::new(&room.world);
        room.tick_with_bot_diagnostics(&mut stats);
        assert_eq!(room.world.entities.ability_ranks(0), [5, 4, 2]);
        let d = &stats.heroes()[&1];
        assert_eq!(d.decisions, 1);
        assert_eq!(d.cast_attempts[AbilitySlot::B as usize], casts);
        assert_eq!(d.cast_attempts, d.cast_accepted);
    }
}

#[tokio::test]
async fn very_easy_solo_rise_adds_the_owner_team_weapon_layer_once_and_restores_it_in_spawn() {
    use halcyon_protocol::{AttributeChange, HeroSpawnBody};

    // c65272bb is a single assisted game without the lobby request. The
    // difficulty matrix checks the server policy, not five client captures.
    for difficulty in BotDifficulty::ALL.into_iter().map(Some).chain([None]) {
        let (_rooms, _, shared, mut rx, opening) =
            confirm_solo_room("5v5_bots_solo", None, difficulty);
        let mut room = shared.lock().unwrap();
        assert_eq!(room.difficulty, difficulty);
        let assisted = difficulty == Some(BotDifficulty::VeryEasy);
        let owner_team = room.world.entities[0].team;
        let weapon_change = |message: &Message| {
            AttributeChange::read(message).filter(|change| (change.index, change.layer) == (4, 2))
        };
        let spawns = opening
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .collect::<Vec<_>>();
        assert_eq!(spawns.len(), 10);
        assert!(spawns.iter().all(|m| m.body[222..226] == [0; 4]));
        assert!(opening.iter().all(|m| weapon_change(m).is_none()));

        let mut actual = Vec::new();
        for _ in 0..30 {
            room.tick();
            for message in drain(&mut rx) {
                if let Some(change) = weapon_change(&message) {
                    assert_eq!(room.world.tick, 25);
                    // c65272bb 6.372s, 0x041C for the opening player (1500).
                    let mut fixture = [
                        0x00, 0x00, 0x05, 0xdc, 0xff, 0xff, 0xff, 0xff, 0x3d, 0xcc, 0xcc, 0xcd, 4,
                        2, 0, 0, 0, 0, 0, 0, 0, 0,
                    ];
                    fixture[..4].copy_from_slice(&change.actor.to_be_bytes());
                    assert_eq!(message.body.as_slice(), fixture);
                    actual.push(change.actor);
                }
            }
        }
        // A rejoining client gets the absolute layer in its scene snapshot,
        // without a second additive 041C.
        let snapshot = crate::modes::scene::solo_opening(&mut room, 0).unwrap();
        assert!(snapshot.iter().all(|m| weapon_change(m).is_none()));
        let mut restored = snapshot
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| {
                let spawn = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                (spawn.actor, &m.body[222..226])
            })
            .collect::<HashMap<_, _>>();
        assert_eq!(restored.len(), 10);
        let mut expected = Vec::new();
        for actor in room.world.entities.iter_views().take(10) {
            let receives = assisted && actor.team == owner_team;
            let wire = u32::from(wire_id(actor.id));
            let percentage = if receives {
                expected.push(wire);
                [0x3d, 0xcc, 0xcc, 0xcd]
            } else {
                [0; 4]
            };
            assert_eq!(
                restored.remove(&wire).unwrap(),
                percentage,
                "{difficulty:?} actor {wire}"
            );
        }
        assert_eq!(expected.len(), if assisted { 5 } else { 0 });
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }
}

#[tokio::test]
async fn solo_bots_wait_for_the_countdown_then_reach_combat_on_all_three_lanes() {
    use halcyon_protocol::{GrantAbilityBody, MoveToBody, PositionBody};
    use halcyon_sim::TICK_HZ;
    let (_rooms, _, shared, mut rx, _) =
        confirm_solo_room("5v5_bots_solo", None, Some(BotDifficulty::Medium));
    let mut room = shared.lock().unwrap();
    room.world.entities[0].bot = true;
    let prep = room.world.match_prep_ticks().unwrap();
    assert_eq!(prep, 10 * TICK_HZ);
    let mut learned = HashMap::new();
    let mut moved = HashMap::new();
    let mut attacked = std::collections::BTreeSet::new();
    for tick in 1..=120 * TICK_HZ {
        for event in room.tick_capturing_events() {
            if let Event::Combat(CombatEvent::Attack { source, .. }) = event
                && (1..=10).contains(&source)
            {
                attacked.insert(source);
            }
        }
        let batch = drain(&mut rx);
        for pair in batch.windows(2) {
            if pair[0].is(Opcode::PlayTargetAbility) && pair[1].is(Opcode::MoveToCorrection) {
                let play = PlayTargetAbilityBody::read_exact_or_padded(&pair[0].body).unwrap();
                let correction = PositionBody::read_body(&pair[1].body).unwrap();
                if learned.contains_key(&play.actor) {
                    assert_ne!(
                        play.actor, correction.actor,
                        "routine release echo at {tick}"
                    );
                }
            }
        }
        for msg in batch {
            if msg.is(Opcode::GrantAbility) {
                let grant = GrantAbilityBody::read_exact(&msg.body).unwrap();
                learned.entry(grant.actor).or_insert(tick);
            }
            if msg.is(Opcode::MoveTo) {
                let path = MoveToBody::read_exact_or_padded(&msg.body).unwrap();
                if let Some(actor) = room
                    .world
                    .entities
                    .iter()
                    .take(10)
                    .find(|hero| room.scene_views[0].slot(hero.id) == Some(path.selector))
                {
                    moved.entry(actor.id).or_insert(tick);
                }
            }
        }
        if attacked.len() == 10 {
            break;
        }
    }
    assert_eq!(learned.len(), 10, "{learned:?}");
    assert!(
        learned.values().all(|tick| *tick == prep + 1),
        "{learned:?}"
    );
    assert_eq!(moved.len(), 10, "{moved:?}");
    assert!(
        moved
            .values()
            .all(|tick| (prep..=prep + TICK_HZ).contains(tick)),
        "{moved:?}"
    );
    assert_eq!(attacked.len(), 10, "{attacked:?}");
}

#[derive(Default)]
pub(crate) struct AuditCounters {
    pub hero_03f3_checked: usize,
    pub play_0415_total: usize,
    pub hero_basic_0415: usize,
    pub npc_0415: usize,
    pub tower_or_crystal_040d: usize,
    pub minion_040d: usize,
    pub hero_040d: usize,
    pub bot_casts_checked: usize,
    pub attack_reveal_buffs_043e: usize,
    pub visibility_toggles: HashMap<u32, VecDeque<u64>>,
    pub visibility_last_mask: HashMap<u32, u8>,
}

pub(crate) fn verify_03f3_slots(mode: &str, msgs: &[Message], counters: &mut AuditCounters) {
    for m in msgs {
        if !m.is(Opcode::HeroSpawn) {
            continue;
        }
        let body = HeroSpawnBody::read_body(&m.body)
            .unwrap_or_else(|e| panic!("[{mode}] invalid 0x03F3 HeroSpawn body: {e}"));
        let raw_tpl = u16::try_from(body.template)
            .unwrap_or_else(|_| panic!("[{mode}] 0x03F3 template overflow: {}", body.template));
        let tpl = EntityTemplate::from_raw(raw_tpl)
            .unwrap_or_else(|| panic!("[{mode}] non-hero/unknown 0x03F3 template {raw_tpl}"));
        assert!(
            tpl.is_hero(),
            "[{mode}] non-hero template in 0x03F3: {tpl:?}"
        );
        let slots = lookup_hero_ability_slots_by_raw(raw_tpl)
            .unwrap_or_else(|| panic!("[{mode}] missing ability_slots for {tpl:?} ({raw_tpl})"));
        assert_eq!(
            body.ability_slots,
            [u32::from(slots.a), u32::from(slots.b), u32::from(slots.c)],
            "[{mode}] wrong 0x03F3 ability_slots for {tpl:?}"
        );
        if tpl == EntityTemplate::Baron {
            assert_eq!(
                body.ability_slots,
                [1, 2, 3],
                "[{mode}] Baron 0x03F3 ability_slots must be [1, 2, 3]"
            );
        }
        counters.hero_03f3_checked += 1;
    }
}

pub(crate) fn step_and_audit(
    mode: &str,
    room: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    legacy_aral: bool,
    enforce_visibility_stability: bool,
    counters: &mut AuditCounters,
) -> (Vec<Event>, Vec<Message>) {
    let pre_pos: HashMap<u32, Position> = room
        .world
        .entities
        .iter_views()
        .filter(|e| e.hp() > 0.0 || e.kind == Kind::Hero)
        .map(|e| (e.id, e.position()))
        .collect();
    // A release may consume a recast (e.g. Inara B's 15-unit leap turns
    // back into the 5-unit kick). Snapshot its reach alongside the actors.
    let pre_bot_ranges: HashMap<u32, _> = room
        .world
        .entities
        .iter_views()
        .filter(|e| e.kind == Kind::Hero && e.bot)
        .map(|e| {
            let ranges = [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
                .map(|slot| room.world.effective_cast_range(e.id, slot));
            (e.id, ranges)
        })
        .collect();

    let events = room.tick_capturing_events();
    let tick = room.world.tick;
    let msgs = drain(rx);

    // 1. Verify bot AI cast distances using pre-step positions so dashes do not skew distance.
    for ev in &events {
        let Event::Combat(CombatEvent::Cast {
            source,
            slot,
            target,
            ..
        }) = *ev
        else {
            continue;
        };
        let Some(ranges) = pre_bot_ranges.get(&source) else {
            continue;
        };
        counters.bot_casts_checked += 1;
        let Some(src_pos) = pre_pos.get(&source).copied() else {
            continue;
        };
        let eff_range = ranges[slot as usize].unwrap_or_else(|| {
            panic!("[{mode}] tick={tick} bot {source} {slot:?} released without a known range")
        });
        if eff_range >= 180.0 {
            continue;
        }
        let type_id = room
            .world
            .entities
            .iter_views()
            .find(|e| e.id == source)
            .map_or(0, |e| e.type_id);
        match target {
            CastTarget::Entity(tid) if tid != source => {
                if let Some(&tpos) = pre_pos.get(&tid) {
                    let dist = dist_2d(src_pos, tpos);
                    assert!(
                        dist <= eff_range + 1.5,
                        "[{mode}] tick={tick} bot {source} (tid={type_id}) {slot:?} target cast \
                         dist={dist:.2} exceeded range={eff_range:.2}"
                    );
                }
            }
            CastTarget::Point(p) => {
                let dist = dist_2d(src_pos, p);
                assert!(
                    dist <= eff_range + 6.0,
                    "[{mode}] tick={tick} bot {source} (tid={type_id}) {slot:?} point cast \
                     dist={dist:.2} exceeded range={eff_range:.2} + lead leeway"
                );
            }
            CastTarget::Entity(_) | CastTarget::SelfCast => {}
        }
    }

    // 2. Verify S->C wire packet decoding, 0x03F3, 0x0415, 0x040D, and 0x042B invariants.
    verify_03f3_slots(mode, &msgs, counters);
    for m in &msgs {
        assert!(
            m.fields().is_ok(),
            "[{mode}] tick={tick} undecodable packet opcode=0x{:04x}",
            m.opcode
        );
        if m.is(Opcode::PlayTargetAbility) {
            let (body, _) = PlayTargetAbilityBody::read_with_padding(&m.body)
                .unwrap_or_else(|e| panic!("[{mode}] invalid 0x0415 body: {e}"));
            assert!(
                (1500..65535).contains(&body.actor),
                "[{mode}] 0x0415 invalid actor {}",
                body.actor
            );
            assert!(
                body.target == u32::MAX || (1500..65535).contains(&body.target),
                "[{mode}] 0x0415 invalid target {}",
                body.target
            );
            let actor_id = body.actor - 1499;
            if let Some(actor) = room.world.entities.iter_views().find(|e| e.id == actor_id) {
                if actor.kind == Kind::Hero {
                    let gwen_boomstick_basic = actor.type_id == EntityTemplate::Gwen.as_raw()
                        && body.selector == 0
                        && body.target != u32::MAX
                        && events.iter().any(|ev| {
                            matches!(
                                *ev,
                                Event::HeroAbility(halcyon_sim::HeroAbilityEvent::GwenBoomstick {
                                    source,
                                    target,
                                }) if source == actor_id && target == body.target - 1499
                            )
                        });
                    let empowered_override_basic =
                        room.ability_wire.active_aa_override_selector(actor_id)
                            == Some(body.selector)
                            || matches!(
                                (EntityTemplate::from_raw(actor.type_id), body.selector),
                                (
                                    Some(
                                        EntityTemplate::Baron
                                            | EntityTemplate::Gwen
                                            | EntityTemplate::Catherine
                                            | EntityTemplate::Grumpjaw
                                            | EntityTemplate::Samuel
                                            | EntityTemplate::Silvernail
                                    ),
                                    0
                                ) | (
                                    Some(
                                        EntityTemplate::Glaive
                                            | EntityTemplate::Silvernail
                                            | EntityTemplate::Tony
                                    ),
                                    1
                                ) | (Some(EntityTemplate::Tony), 2)
                                    | (
                                        Some(
                                            EntityTemplate::Ringo
                                                | EntityTemplate::Tony
                                                | EntityTemplate::Koshka
                                                | EntityTemplate::Lance
                                                | EntityTemplate::Reza
                                                | EntityTemplate::Rona
                                                | EntityTemplate::Magnus
                                                | EntityTemplate::Baptiste
                                        ),
                                        3
                                    )
                                    | (
                                        Some(
                                            EntityTemplate::Anka
                                                | EntityTemplate::Warhawk
                                                | EntityTemplate::Baptiste
                                        ),
                                        4
                                    )
                                    | (Some(EntityTemplate::Baptiste), 5)
                                    | (Some(EntityTemplate::Malene), 6..=10)
                            );
                    let ylva_basic = actor.type_id == EntityTemplate::Ylva.as_raw()
                        && body.target != u32::MAX
                        && events.iter().any(|event| {
                            matches!(*event, Event::Combat(CombatEvent::Attack { source, target, projectile })
                                if source == actor_id && u32::from(wire_id(target)) == body.target
                                && body.selector == crate::replication::npc_attack::ylva_attack(projectile, false, &events) as u8)
                        });
                    let valid_basic = ylva_basic
                        || gwen_boomstick_basic
                        || empowered_override_basic
                        || hero_basic_attack_profile_by_raw(actor.type_id).is_some_and(|p| {
                            body.selector == p.selector_for_swing(false)
                                || body.selector == p.selector_for_swing(true)
                                || body.selector == p.crit_selector
                        });
                    let valid_ability =
                        catalog::is_valid_catalog_selector(actor.type_id, body.selector)
                            || (legacy_aral && ringo::references(m).is_some());
                    // ARAL 08/09 server plays have no corresponding player input.
                    // Require the matching launch or talent mine in the simulation.
                    const SONIC_ZOOM_VOLLEY: u8 = 5;
                    const SHATTERED_FANG: u8 = 4;
                    let hero = EntityTemplate::from_raw(actor.type_id);
                    let valid_auxiliary = match (hero, body.selector) {
                        (Some(EntityTemplate::Caine), selector) if selector == halcyon_data::CaineBasicAttack::NoAmmo as u8 =>
                            events.iter().any(|event| matches!(*event, Event::Combat(CombatEvent::CaineDryFire {source,target})
                                if source==actor_id && u32::from(wire_id(target))==body.target)),
                        (Some(EntityTemplate::Idris), 10..=13) => events.iter().any(|ev| {
                            matches!(ev, Event::Combat(CombatEvent::Attack {source, target, projectile})
                                if *source == actor_id && u32::from(wire_id(*target)) == body.target
                                    && projectile.is_some() == (body.selector != 13))
                        }),
                        (Some(EntityTemplate::Vox), SONIC_ZOOM_VOLLEY) => events.iter().any(|ev| {
                            matches!(ev, Event::Combat(CombatEvent::ProjectileSpawned {
                                source,
                                kind: halcyon_sim::ProjectileLaunchKind::Tracked { target },
                                def_override: Some(halcyon_sim::ProjectileDefinition::VoxSonicZoom),
                                ..
                            }) if *source == actor_id && u32::from(wire_id(*target)) == body.target)
                        }),
                        (Some(EntityTemplate::Ylva), SHATTERED_FANG) => {
                            use halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap;
                            body.target == u32::MAX
                                && room.world.active_combat_children().any(|child| {
                                    child.owner == actor_id
                                        && child.template == YlvaShatteredFangTrap
                                })
                        }
                        _ => false,
                    };
                    let valid_recall = body.target == u32::MAX
                        && crate::replication::mirror::withdraw_selector(actor.type_id)
                            == Some(body.selector)
                        && events.iter().any(|ev| {
                            matches!(
                                *ev,
                                Event::Lifecycle(halcyon_sim::LifecycleEvent::RecallStarted {
                                    id,
                                    ..
                                }) if id == actor_id
                            )
                        });
                    assert!(
                        valid_basic || valid_ability || valid_auxiliary || valid_recall,
                        "[{mode}] hero {actor_id} (tid={}) emitted invalid 0x0415 selector={}",
                        actor.type_id,
                        body.selector
                    );
                    if valid_basic {
                        counters.hero_basic_0415 += 1;
                    }
                } else {
                    let max_selector = if actor.kind == Kind::Tower {
                        crate::replication::slots::tower_aggro::TurretAbilitySelector::Idle as u8
                    } else if actor.kind == Kind::Minion {
                        match EntityTemplate::from_raw(actor.type_id).map(|t| t.role()) {
                            Some(
                                halcyon_data::TemplateRole::MinionTank3v3
                                | halcyon_data::TemplateRole::MinionMelee5v5,
                            ) => 2,
                            Some(
                                halcyon_data::TemplateRole::MinionRanged3v3
                                | halcyon_data::TemplateRole::MinionLead3v3
                                | halcyon_data::TemplateRole::MinionRange5v5
                                | halcyon_data::TemplateRole::MinionSiege5v5
                                | halcyon_data::TemplateRole::MinionCaptain5v5,
                            ) => 1,
                            _ => 0,
                        }
                    } else if actor.kind == Kind::Neutral {
                        1
                    } else {
                        0
                    };
                    assert!(
                        body.selector <= max_selector,
                        "[{mode}] {:?} ({actor_id}) emitted invalid selector {}",
                        actor.kind,
                        body.selector
                    );
                    counters.npc_0415 += 1;
                }
            }
            counters.play_0415_total += 1;
        } else if m.is(Opcode::FireProjectile) {
            if let Ok(Fields::Projectile(halcyon_protocol::ProjectileAction::FireTracked(f))) =
                m.fields()
            {
                if f.padding.is_empty() {
                    assert!(
                        f.operand <= halcyon_protocol::MAX_PROJECTILE_DEF_IDX
                            && (f.slots[0] == f.slots[1]
                                || ([
                                    halcyon_sim::ProjectileDefinition::RingoHellfire as u16,
                                    halcyon_sim::ProjectileDefinition::VoxResonance as u16,
                                    halcyon_sim::ProjectileDefinition::VoxResonanceSilent as u16,
                                    halcyon_sim::ProjectileDefinition::MagnusSecondaryMissile
                                        as u16,
                                    halcyon_sim::ProjectileDefinition::BaptisteSoulFragment as u16,
                                    halcyon_sim::ProjectileDefinition::YatesWolfHandsReturn as u16,
                                ]
                                .contains(&f.operand)
                                    && f.profile_word == 0x3e32_70a0))
                            && f.values[0].is_finite()
                            && f.values[0] >= 0.0,
                        "[{mode}] tick={tick} invalid hero-ability 0x040D FireTracked: {f:?}"
                    );
                } else {
                    assert!(
                        npc_projectile::recordable(m),
                        "[{mode}] tick={tick} non-recordable 0x040D FireTracked emitted: {f:?}"
                    );
                    match f.operand {
                        112..=114 => counters.tower_or_crystal_040d += 1,
                        79 => counters.minion_040d += 1,
                        op if is_valid_hero_basic_projectile(f.profile_word, op) => {
                            counters.hero_040d += 1;
                        }
                        _ => {}
                    }
                }
            } else {
                panic!("[{mode}] tick={tick} expected 0x040D FireTracked payload");
            }
        } else if enforce_visibility_stability
            && m.is(Opcode::ModifyVisibility)
            && let Ok(Fields::ActorVisibility {
                actor,
                index: 1,
                state: 1,
                masks:
                    [
                        mask @ (halcyon_protocol::MASK_HIDDEN | halcyon_protocol::MASK_NORMAL),
                        0,
                    ],
                ..
            }) = m.fields()
        {
            let prev = counters.visibility_last_mask.insert(actor, mask);
            if prev != Some(mask) {
                let actor_id = actor.saturating_sub(1499);
                let is_stealthed_or_brush = room
                    .world
                    .entities
                    .binary_search_by_key(&actor_id, |e| e.id)
                    .ok()
                    .is_some_and(|idx| {
                        room.world.is_stealthed(idx)
                            || room.world.in_brush(room.world.entities.position(idx))
                    });
                if !is_stealthed_or_brush {
                    let q = counters.visibility_toggles.entry(actor).or_default();
                    q.push_back(tick);
                    while q.front().is_some_and(|&t| tick.saturating_sub(t) > 40) {
                        q.pop_front();
                    }
                    let rapid_flips = q.iter().filter(|&&t| tick.saturating_sub(t) <= 10).count();
                    assert!(
                        rapid_flips <= 2 && q.len() <= 3,
                        "[{mode}] tick={tick} actor wire={actor} flickered (rapid_10t={rapid_flips}, window_40t={}) via 0x042B: ticks={:?}, mask={mask}",
                        q.len(),
                        q
                    );
                }
            }
        } else if m.is(Opcode::ApplyBuffCompact)
            && let Ok(Fields::BuffApplication(buff)) = m.fields()
            && buff.prefix.definition == BuffDefinition::Revealed.as_raw()
            && buff.prefix.target == buff.prefix.source
            && buff.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
            && buff.suffix == [0; 6]
        {
            assert!(
                recording::is_recordable_message(m.clone()),
                "[{mode}] tick={tick} Buff_Revealed 0x043E must be recordable: {buff:?}"
            );
            counters.attack_reveal_buffs_043e += 1;
        }
    }
    (events, msgs)
}

#[tokio::test]
async fn layer1_blitz_prep_lock_041f_flicker_range_baron_slots_and_0425_target_lock() {
    let (_rooms, _id, shared, mut rx, opening) = confirm_solo_room(
        "blitz_bots_solo",
        Some(["Baron", "Flicker", "Ringo", "Gwen", "Vox", "Catherine"]),
        Some(BotDifficulty::Medium),
    );
    let mut counters = AuditCounters::default();
    verify_03f3_slots("blitz_opening", &opening, &mut counters);
    assert!(counters.hero_03f3_checked >= 6);

    // Verify Blitz opening 0x041F prep countdown values (15s start, 300 ticks, paused = 1).
    let open_vars: HashMap<u32, u32> = opening
        .iter()
        .filter(|m| m.opcode == wire_opcode::ModifyGameModeVar)
        .map(|m| {
            (
                u32::from_be_bytes(m.body[..4].try_into().unwrap()),
                u32::from_be_bytes(m.body[4..8].try_into().unwrap()),
            )
        })
        .collect();
    assert_eq!(open_vars.get(&COUNTDOWN_START_KEY), Some(&15));
    assert_eq!(open_vars.get(&COUNTDOWN_DURATION_KEY), Some(&300));
    assert_eq!(open_vars.get(&COUNTDOWN_PAUSED_KEY), Some(&1));

    let (hero_spawns, flicker_id, enemy_hero_id, enemy_wire) = {
        let room = shared.lock().unwrap();
        let spawns: Vec<Position> = room
            .world
            .entities
            .iter_views()
            .take(6)
            .map(|e| e.position())
            .collect();
        (
            spawns,
            room.world.entities[1].id,
            room.world.entities[3].id,
            u32::from(wire_id(room.world.entities[3].id)),
        )
    };

    // During ticks < 300: commands blocked and all 6 heroes stay at spawn.
    {
        let mut room = shared.lock().unwrap();
        // Make seat 1 (Flicker) an active bot right away so we confirm prep freezes bots too.
        room.world.entities[1].bot = true;
        assert!(
            room.world
                .command(
                    1,
                    Command::MoveTo(Position {
                        x: hero_spawns[0].x + 4.0,
                        y: hero_spawns[0].y
                    })
                )
                .is_err()
        );
        assert!(
            room.world
                .command(1, Command::Attack(enemy_hero_id))
                .is_err()
        );
        assert!(
            room.world
                .command(
                    1,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(Position { x: 0.0, y: 0.0 })
                    }
                )
                .is_err()
        );
        // Rejects 0x0424 target lock during prep.
        let req = RequestModifyBasicAttackTargetBody {
            target: enemy_wire,
            flag: 0,
        }
        .encode_padded();
        let pre_reply = room.receive(0, 0, req).unwrap();
        assert_eq!(
            pre_reply,
            [crate::abilities::modify_basic_attack_target_message(None)],
            "rejecting 0x0424 during Blitz prep must clear the client's target lock"
        );
        let move_request = halcyon_protocol::MovePointRequestBody {
            x: hero_spawns[0].x + 4.,
            y: hero_spawns[0].y,
        }
        .encode_padded();
        let move_reply = room.receive(0, 0, move_request).unwrap();
        assert_eq!(
            move_reply,
            [crate::replication::slots::point_move::stop(
                &room.world,
                1,
                hero_spawns[0]
            )],
            "rejecting movement during Blitz prep must stop client prediction"
        );
    }

    for _ in 0..40 {
        let mut room = shared.lock().unwrap();
        let (ev, _) = step_and_audit("blitz_prep", &mut room, &mut rx, false, true, &mut counters);
        assert!(
            ev.iter().all(|e| !matches!(
                e,
                Event::Combat(CombatEvent::Cast { source, .. }) if *source == flicker_id
            )),
            "Flicker bot must never cast cross-map or during Blitz prep"
        );
    }
    {
        let room = shared.lock().unwrap();
        for (idx, spawn) in hero_spawns.iter().enumerate() {
            assert!(
                dist_2d(room.world.entities.position(idx), *spawn) <= 0.01,
                "hero {idx} moved during Blitz prep lock"
            );
        }
    }

    // Advance to tick 299 then step tick 300 -> Event::BlitzPrepEnded + 0x041F paused=0.
    let (saw_prep_ended_event, saw_unpaused_041f) = {
        let mut room = shared.lock().unwrap();
        room.world.tick = map_blitz::BLITZ_PREP_TICKS - 1;
        let (ev, msgs) = step_and_audit(
            "blitz_unlock",
            &mut room,
            &mut rx,
            false,
            true,
            &mut counters,
        );
        (
            ev.iter()
                .any(|e| matches!(e, Event::Objective(ObjectiveEvent::BlitzPrepEnded))),
            msgs.iter().any(|m| {
                m.opcode == wire_opcode::ModifyGameModeVar
                    && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == COUNTDOWN_PAUSED_KEY
                    && u32::from_be_bytes(m.body[4..8].try_into().unwrap()) == 0
            }),
        )
    };
    assert!(
        saw_prep_ended_event,
        "tick 300 must emit Event::BlitzPrepEnded"
    );
    assert!(saw_unpaused_041f, "tick 300 must unpause 0x041F countdown");

    // Verify 0x0424 RequestModifyBasicAttackTarget -> recordable 0x0425 on a visible enemy after prep ends.
    {
        let mut room = shared.lock().unwrap();
        let saved_enemy_pos = room.world.entities.position(3);
        let home = room.world.entities.position(0);
        room.world.entities.set_position(
            3,
            Position {
                x: home.x + 3.0,
                y: home.y,
            },
        );
        let req = RequestModifyBasicAttackTargetBody {
            target: enemy_wire,
            flag: 0,
        }
        .encode_padded();
        let reply = room.receive(0, 0, req).unwrap();
        let lock_msg = reply
            .iter()
            .find(|m| m.is(Opcode::ModifyBasicAttackTarget))
            .expect("0x0424 attack lock after prep must emit 0x0425");
        let parsed = ModifyBasicAttackTargetBody::read_exact(&lock_msg.body).unwrap();
        assert_eq!(parsed.target, Some(enemy_wire));
        assert!(
            recording::is_recordable_message(lock_msg.clone()),
            "emitted 0x0425 must pass replay recorder validation"
        );
        room.world.entities.set_position(3, saved_enemy_pos);
        let _ = room.world.command(1, Command::Stop);
    }

    // Set all 6 Blitz heroes to active AI bots past wave spawn and verify combat closure + Flicker B.
    {
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        room.world.tick = map_blitz::BLITZ_WAVE_START + map_blitz::BLITZ_WAVE_INTERVAL - 10;
    }
    for _ in 0..550 {
        let mut room = shared.lock().unwrap();
        let _ = step_and_audit("blitz_live", &mut room, &mut rx, false, true, &mut counters);
    }
    assert!(
        counters.hero_basic_0415 > 0,
        "expected Baron/Ringo/etc. hero 0x0415 basic attacks in Blitz (npc={}, minion_040d={}, casts={}, spawn={:?})",
        counters.npc_0415,
        counters.minion_040d,
        counters.bot_casts_checked,
        hero_spawns[0],
    );
    assert!(
        counters.npc_0415 > 0 && counters.minion_040d > 0,
        "expected minion/turret 0x0415 and ranged 0x040D in Blitz"
    );
    assert!(
        counters.hero_040d > 0,
        "expected ranged hero 0x040D FireTracked (Baron/Ringo/Vox) in Blitz"
    );
    assert!(
        counters.attack_reveal_buffs_043e > 0,
        "expected official 0x043E Buff_Revealed (id=61, 0x4066) during Blitz combat"
    );
}

#[tokio::test]
async fn layer1_pvp_3v3_fold_dual_channel_visuals_and_anti_flicker() {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        6,
        test_data(),
    );
    let id = Uuid::from_u128(0x3376_335f_7076_705f_6361_7375_616c_0001);
    let players: Vec<Uuid> = (1..=6u128)
        .map(|s| Uuid::from_u128(0x3376_335f_7365_6174_0000_0000_0000_0000 | s))
        .collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "3v3_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    for (seat, &p) in players.iter().enumerate() {
        let mut room = shared.lock().unwrap();
        let (tx, _) = mpsc::channel(16);
        room.attach(p, tx, watch::channel(false).0).unwrap();
        room.receive(seat, 0, Message::known(Opcode::DraftLockHero, []))
            .unwrap();
    }
    let mut rxs = Vec::new();
    let mut counters = AuditCounters::default();
    for &p in &players {
        let mut room = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(2048);
        let (_, ch, _, open) = room.attach(p, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        verify_03f3_slots("3v3_opening", &open, &mut counters);
        rxs.push(rx);
    }
    assert!(counters.hero_03f3_checked >= 6);

    {
        let mut room = shared.lock().unwrap();
        for seat in 0..6 {
            room.world.entities[seat].bot = true;
        }
    }
    for _ in 0..900 {
        let mut room = shared.lock().unwrap();
        let _ = step_and_audit(
            "3v3_pvp_casual",
            &mut room,
            &mut rxs[0],
            false,
            true,
            &mut counters,
        );
        for other_rx in rxs.iter_mut().skip(1) {
            let _ = drain(other_rx);
        }
    }
    assert!(
        counters.hero_basic_0415 > 0 && counters.npc_0415 > 0,
        "expected hero & NPC 0x0415 basic attacks in 3v3 PvP Fold ch=1"
    );
    assert!(
        counters.minion_040d > 0,
        "expected ranged minion 0x040D FireTracked in 3v3 PvP Fold ch=1"
    );
}

#[tokio::test]
async fn layer1_aral_and_5v5_solo_damage_visual_closure_and_attack_reveal() {
    for mode in ["battle_royale_bots_solo", "5v5_bots_solo"] {
        let (_rooms, _id, shared, mut rx, opening) = confirm_solo_room(
            mode,
            Some(["Gwen", "Vox", "Skye", "Ringo", "Kestrel", "Lance"]),
            Some(BotDifficulty::Medium),
        );
        let legacy_aral = mode == "battle_royale_bots_solo";
        let mut counters = AuditCounters::default();
        verify_03f3_slots(mode, &opening, &mut counters);
        {
            let mut room = shared.lock().unwrap();
            for seat in 0..6 {
                room.world.entities[seat].bot = true;
            }
            if mode == "5v5_bots_solo" {
                let _ = room.world.use_solo_mid_lane();
                room.world
                    .entities
                    .set_position(0, Position { x: 0.0, y: 0.0 });
                room.world.entities.set_hp(0, 50_000.0);
                room.world.entities.set_max_hp(0, 50_000.0);
            }
        }
        let ticks = if mode == "5v5_bots_solo" { 1300 } else { 1050 };
        for _ in 0..ticks {
            let mut room = shared.lock().unwrap();
            let _ = step_and_audit(mode, &mut room, &mut rx, legacy_aral, true, &mut counters);
        }
        assert!(
            counters.npc_0415 > 0,
            "[{mode}] expected minion/tower 0x0415 basic attacks"
        );
        assert!(
            counters.minion_040d > 0 || counters.tower_or_crystal_040d > 0,
            "[{mode}] expected minion/tower 0x040D FireTracked projectiles"
        );
    }

    // Attack reveal in live World + 0x042B hysteresis:
    // attacking from Taka stealth breaks stealth and exposes Taka on viewer row index=1.
    let (_rooms, _id, shared, mut rx, _opening) = confirm_solo_room(
        "blitz_bots_solo",
        Some(["Ringo", "Ardan", "Joule", "Sayoc", "Celeste", "Vox"]),
        Some(BotDifficulty::Medium),
    );
    let mut reveal_counters = AuditCounters::default();
    let (victim_id, taka_idx, attacker_id, taka_wire) = {
        let mut room = shared.lock().unwrap();
        room.world.tick = map_blitz::BLITZ_PREP_TICKS;
        let taka_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.type_id == EntityTemplate::Sayoc.as_raw())
            .expect("Taka hero present");
        assert_ne!(room.world.entities[taka_idx].team, 0);
        let home_pos = room.world.entities.position(0);
        for seat in 0..6 {
            room.world.entities[seat].bot = false;
            if seat != 0 && seat != taka_idx {
                room.world
                    .entities
                    .set_position(seat, Position { x: -80.0, y: -80.0 });
            }
        }
        room.world.entities.set_position(
            taka_idx,
            Position {
                x: home_pos.x + 1.5,
                y: home_pos.y,
            },
        );
        let vid = room.world.entities[0].id;
        let aid = room.world.entities[taka_idx].id;
        if room.world.entities.ability_ranks(taka_idx)[1] == 0 {
            room.world
                .command(aid, Command::Learn(halcyon_sim::AbilitySlot::B))
                .unwrap();
        }
        room.world
            .command(
                aid,
                Command::Cast {
                    slot: halcyon_sim::AbilitySlot::B,
                    target: halcyon_sim::CastTarget::SelfCast,
                },
            )
            .unwrap();
        let awire = u32::from(wire_id(aid));
        (vid, taka_idx, aid, awire)
    };
    for _ in 0..30 {
        let mut room = shared.lock().unwrap();
        let _ = step_and_audit(
            "attack_reveal_stealth",
            &mut room,
            &mut rx,
            false,
            false,
            &mut reveal_counters,
        );
    }
    {
        let mut room = shared.lock().unwrap();
        assert!(
            room.world.is_stealthed(taka_idx),
            "Taka should be stealthed after Smoke Bomb cast"
        );
        assert!(
            !room.world.visible_index(0, taka_idx),
            "stealthed Taka must be hidden before attacking"
        );
        room.world
            .command(attacker_id, Command::Attack(victim_id))
            .unwrap();
    }
    let mut saw_attack = false;
    let mut saw_reveal_042b = false;
    let mut saw_reveal_043e = false;
    for _ in 0..15 {
        let mut room = shared.lock().unwrap();
        let (ev, msgs) = step_and_audit(
            "attack_reveal_fire",
            &mut room,
            &mut rx,
            false,
            false,
            &mut reveal_counters,
        );
        if msgs.iter().any(|m| {
            matches!(
                m.fields(),
                Ok(Fields::ActorVisibility {
                    actor,
                    index: 1,
                    state: 1,
                    masks: [mask, 0],
                    ..
                }) if actor == taka_wire && mask & halcyon_protocol::MASK_NORMAL != 0
            )
        }) {
            saw_reveal_042b = true;
        }
        if msgs.iter().any(|m| {
            m.is(Opcode::ApplyBuffCompact)
                && matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.target == taka_wire
                            && b.prefix.source == taka_wire
                            && b.prefix.definition == BuffDefinition::Revealed.as_raw()
                            && b.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
                            && b.suffix == [0; 6]
                )
        }) {
            saw_reveal_043e = true;
        }
        if ev
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::Attack { source, .. }) if *source == attacker_id))
        {
            saw_attack = true;
            assert!(
                room.world.visible_index(0, taka_idx),
                "Taka must become visible to team 0 on basic attack"
            );
            break;
        }
    }
    assert!(saw_attack, "Taka melee basic attack must release");
    assert!(
        saw_reveal_042b,
        "stealth break + attack reveal must publish 0x042B (index=1, normal mask) for Taka"
    );
    assert!(
        saw_reveal_043e,
        "stealth break + attack reveal must publish 0x043E Buff_Revealed (id=61, 0x4066) for Taka"
    );
}

#[tokio::test]
async fn melee_swing_mid_cancel_emits_matching_043c_and_zero_041e() {
    let (_rooms, _id, shared, mut rx, _opening) = confirm_solo_room(
        "blitz_bots_solo",
        Some(["Lance", "Catherine", "Ringo", "Gwen", "Baron", "Kestrel"]),
        None,
    );
    let mut room = shared.lock().unwrap();
    room.world.tick = 20 * halcyon_sim::TICK_HZ;
    for _ in 0..4 {
        room.tick();
        drain(&mut rx);
    }
    let owner = room.world.entities[0].id;
    let owner_wire = u32::from(wire_id(owner));
    let target_idx = (1..room.world.entities.len())
        .find(|&idx| {
            let e = room.world.entities.view(idx);
            e.kind == Kind::Hero && e.team != room.world.entities[0].team && e.hp() > 0.0
        })
        .expect("living enemy hero");
    let target = room.world.entities[target_idx].id;
    let target_wire = u32::from(wire_id(target));
    let duel_pos = Position { x: 0.0, y: 0.0 };
    room.world.entities.set_position(0, duel_pos);
    room.world
        .entities
        .set_position(target_idx, Position { x: 2.0, y: 0.0 });
    room.world
        .command(owner, halcyon_sim::Command::Stop)
        .unwrap();
    room.tick();
    drain(&mut rx);

    room.world
        .command(owner, halcyon_sim::Command::Attack(target))
        .unwrap();
    let mut started_selector = None;
    for _ in 0..6 {
        let events = room.tick_capturing_events();
        let msgs = drain(&mut rx);
        if let Some(body) = msgs
            .iter()
            .filter(|m| m.is(Opcode::PlayTargetAbility))
            .filter_map(|m| PlayTargetAbilityBody::read_exact_or_padded(&m.body).ok())
            .find(|b| b.actor == owner_wire && b.target == target_wire)
        {
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::AttackSwingStarted { source, target: t, windup_ticks })
                        if *source == owner && *t == target && *windup_ticks >= 3
                )),
                "Lance melee attack must start with a real swing windup"
            );
            started_selector = Some(body.selector);
            break;
        }
    }
    let started_selector = started_selector.expect("Lance 0x0415 basic attack start");

    // Cancel mid-swing via Stop / Move command on the very next tick before windup lands.
    room.world
        .command(owner, halcyon_sim::Command::Stop)
        .unwrap();
    let mut cancel_match = None;
    let mut saw_damage = false;
    for _ in 0..8 {
        let _ = room.tick_capturing_events();
        let msgs = drain(&mut rx);
        for msg in msgs {
            if msg.is(Opcode::CancelAbility)
                && let Ok((cancel, pad)) =
                    halcyon_protocol::CancelAbilityBody::read_with_padding(&msg.body)
                && cancel.actor == owner_wire
            {
                assert!(pad.iter().all(|&b| b == 0));
                assert_eq!(cancel.is_item, 0);
                assert_eq!(cancel.cancel_shared, 0);
                cancel_match = Some(cancel.reference);
            }
            if msg.is(Opcode::HealthImpact)
                && let Ok(impact) = halcyon_protocol::ImpactBody::read_body(&msg.body)
                && impact.source == owner_wire
                && impact.target == target_wire
                && impact.operand < 0.0
            {
                saw_damage = true;
            }
        }
    }
    assert_eq!(
        cancel_match,
        Some(u32::from(started_selector)),
        "0x043C CancelAbility must echo the exact 0-based basic-attack selector from 0x0415"
    );
    assert!(
        !saw_damage,
        "cancelled melee swing must never emit 0x041E weapon damage"
    );
}
