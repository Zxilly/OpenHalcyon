use super::*;
use crate::host::manager::Rooms;
use crate::{Message, Opcode, RoomPhase, transport::Delivery};
use halcyon_protocol::{CampVisibilityState, Fields};
use halcyon_sim::ObjectiveEvent;
use halcyon_sim::{BasicItem, Command, Event, map_5v5};
use halcyon_types::{MatchHost, Reservation};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn arm_hero_for_fast_clear(world: &mut World) {
    for seat in 0..2 {
        let id = world.entities[seat].id;
        world.entities.set_gold(seat, 50_000);
        for _ in 0..4 {
            world.purchase(id, BasicItem::Sorrowblade).unwrap();
        }
        for _ in 0..2 {
            world.purchase(id, BasicItem::TyrantsMonocle).unwrap();
        }
        world.entities.set_max_hp(seat, 50_000.);
        world.entities.set_hp(seat, 50_000.);
    }
}

fn test_data() -> Option<Arc<GameData>> {
    Some(Arc::clone(GameData::builtin()))
}

fn drain_delivery(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(d) = rx.try_recv() {
        out.extend(d.into_records());
    }
    out
}

fn drain_observer(rx: &mut mpsc::Receiver<Vec<Message>>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(b) = rx.try_recv() {
        out.extend(b);
    }
    out
}

#[tokio::test]
async fn casual_5v5_ten_human_lifecycle_and_live_042c_camp_visibility() {
    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        data.clone(),
    );
    let room_id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    let teams = vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: room_id,
            players: players.clone(),
            teams,
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(room_id).unwrap();

    // Attach all 10 draft connections cleanly.
    let mut draft_rxs = Vec::with_capacity(10);
    for &pid in &players {
        let mut r = shared.lock().unwrap();
        assert!(r.world.is_5v5_enabled());
        let (tx, rx) = mpsc::channel(32);
        let (_, ch, _, initial) = r.attach(pid, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 0);
        assert!(initial.iter().any(|m| m.is(Opcode::DraftRosterFull)));
        draft_rxs.push(rx);
    }

    // Both inline skin words and opaque padding must survive a Windows-width echo.
    // Only advertised skins may change the authoritative roster.
    {
        let data = data.as_deref().unwrap();
        let hero = data
            .cosmetics()
            .unwrap()
            .heroes
            .iter()
            .find(|h| h.hero_id == "Ringo")
            .unwrap();
        let custom = hero
            .skins
            .iter()
            .map(|skin| skin.skin_hash_u32)
            .find(|&id| {
                id != hero.default_skin_hash_u32 && data.indexed_skin("Ringo", Some(id)) == Some(id)
            })
            .unwrap();
        let mut room = shared.lock().unwrap();
        for (requested, expected) in [
            (custom, custom),
            (u32::MAX, hero.default_skin_hash_u32),
            (0, hero.default_skin_hash_u32),
        ] {
            let mut body = vec![0, 0, 0, 0xf3];
            body.extend(requested.to_be_bytes());
            body.extend([0, 2, 3, 4, 5, 6]);
            let select = Message::known(Opcode::DraftSelectHero, body);
            let reply = room.receive(0, 0, select.clone()).unwrap();
            assert!(reply.contains(&select));
            assert_eq!(room.picks[0].name, "Ringo");
            assert_eq!(room.picks[0].skin, expected);
        }
    }

    // Hover & lock Ringo across all 10 casual seats -> transitions HeroSelect -> Loading + 0x046C.
    let ringo_tpl = u32::from(EntityTemplate::Ringo.as_raw());
    for (seat, _) in players.iter().enumerate() {
        let mut r = shared.lock().unwrap();
        let select = DraftAction::SelectHero {
            hero_id: ringo_tpl,
            flags: 0,
        }
        .encode();
        let _ = r.receive(seat, 0, select).unwrap();
        let lock = DraftAction::LockHero { confirm: 1 }.encode();
        let reply = r.receive(seat, 0, lock).unwrap();
        if seat == 9 {
            assert_eq!(r.phase, RoomPhase::Loading);
            assert!(reply.iter().any(|m| m.is(Opcode::DraftTransitionToLoading)));
        }
    }
    // Other seats receive 0x046C broadcast upon final lock.
    let peer0_msgs = drain_delivery(&mut draft_rxs[0]);
    assert!(
        peer0_msgs
            .iter()
            .any(|m| m.is(Opcode::DraftTransitionToLoading))
    );

    // Attach 10 game connections -> transitions to Running and emits 0x03F2 camp markers.
    let mut game_rxs = Vec::with_capacity(10);
    for (seat, &pid) in players.iter().enumerate() {
        let mut r = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(4096);
        let (_, ch, _, initial) = r.attach(pid, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 1);
        let spawned_markers: Vec<u32> = initial
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| u32::from_be_bytes(m.body[8..12].try_into().unwrap()))
            .collect();
        for actor in 6580..=6591 {
            assert!(
                spawned_markers.contains(&actor),
                "seat {seat} missing 0x03F2 camp marker {actor}"
            );
        }
        assert!(spawned_markers.contains(&6566));
        assert!(spawned_markers.contains(&6567));
        game_rxs.push(rx);
    }
    assert_eq!(shared.lock().unwrap().phase, RoomPhase::Running);

    // Connect live observer (index 0) & drain initial setup frames.
    let (_, grant) = rooms.observe(room_id, Uuid::new_v4()).unwrap();
    let (obs_tx, mut obs_rx) = mpsc::channel(4096);
    {
        let mut r = shared.lock().unwrap();
        r.observers.get_mut(&grant).unwrap().live = Some(obs_tx);
    }

    // Advance past camp spawn and confirm 0x042C emissions reach observer (0), team 0 (1), team 1 (2).
    let mut team0_spawn_msgs = Vec::new();
    let mut team1_spawn_msgs = Vec::new();
    let mut obs_spawn_msgs = Vec::new();
    for _ in 0..map_5v5::CAMP_MARKER_ACTIVE_TICK + 2 {
        shared.lock().unwrap().tick();
        team0_spawn_msgs.extend(drain_delivery(&mut game_rxs[0]));
        team1_spawn_msgs.extend(drain_delivery(&mut game_rxs[5]));
        obs_spawn_msgs.extend(drain_observer(&mut obs_rx));
    }
    let extract_042c = |msgs: &[Message]| -> Vec<(u32, u8, CampVisibilityState)> {
        msgs.iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::CampVisibility {
                    actor,
                    index,
                    state,
                } => Some((actor, index, state)),
                _ => None,
            })
            .collect()
    };
    let t0_camps = extract_042c(&team0_spawn_msgs);
    let t1_camps = extract_042c(&team1_spawn_msgs);
    let obs_camps = extract_042c(&obs_spawn_msgs);
    assert!(
        obs_camps
            .iter()
            .any(|&(_, idx, st)| idx == 0 && st == CampVisibilityState::PopulatedVisible)
    );
    assert!(
        t0_camps
            .iter()
            .any(|&(_, idx, st)| idx == 1 && st == CampVisibilityState::PopulatedHidden)
    );
    assert!(
        t1_camps
            .iter()
            .any(|&(_, idx, st)| idx == 2 && st == CampVisibilityState::PopulatedHidden)
    );

    // Move Team 0 Hero 1 to Weapon Treant on Team 0 side & clear it -> team 0 (idx=1) and
    // observer (idx=0) get EmptyVisible (1), while unvisited team 1 (idx=2) does NOT.
    let (wp_id, wp_pos, marker_actor) = {
        let r = shared.lock().unwrap();
        let u = r
            .world
            .entities
            .iter_views()
            .find(|e| {
                e.kind == halcyon_sim::Kind::Neutral
                    && e.hp() > 0.
                    && e.type_id == EntityTemplate::WeaponTreant.as_raw()
                    && e.position().x < 0.
            })
            .unwrap();
        let actor = r
            .world
            .camp_5v5_markers()
            .into_iter()
            .find(|(_, k, p, _)| {
                *k == halcyon_sim::CampKind5v5::WeaponTreant
                    && ((p.x - u.position().x).powi(2) + (p.y - u.position().y).powi(2)).sqrt()
                        < 5.0
            })
            .unwrap()
            .0;
        (u.id, u.position(), actor)
    };
    {
        let mut r = shared.lock().unwrap();
        arm_hero_for_fast_clear(&mut r.world);
        r.world.entities.set_position(0, wp_pos);
        r.world.command(1, Command::Attack(wp_id)).unwrap();
    }
    for _ in 0..100 {
        shared.lock().unwrap().tick();
    }
    let t0_clear = extract_042c(&drain_delivery(&mut game_rxs[0]));
    let t1_clear = extract_042c(&drain_delivery(&mut game_rxs[5]));
    let obs_clear = extract_042c(&drain_observer(&mut obs_rx));
    assert!(
        t0_clear.contains(&(marker_actor, 1, CampVisibilityState::EmptyVisible)),
        "clearing team viewer 1 must emit EmptyVisible for {marker_actor}"
    );
    assert!(
        obs_clear.contains(&(marker_actor, 0, CampVisibilityState::EmptyVisible)),
        "observer viewer 0 must emit EmptyVisible for {marker_actor}"
    );
    assert!(
        !t1_clear.contains(&(marker_actor, 2, CampVisibilityState::EmptyVisible)),
        "unvisited enemy viewer 2 must retain fog instead of prematurely learning EmptyVisible"
    );
}

#[tokio::test]
async fn ranked_5v5_bp_swap_draft_lifecycle_045d_to_046a_and_045b() {
    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        data.clone(),
    );
    let room_id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    let teams = vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: room_id,
            players: players.clone(),
            teams,
            mode: "5v5_pvp_ranked".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(room_id).unwrap();

    let mut draft_rxs = Vec::with_capacity(10);
    for (seat, &pid) in players.iter().enumerate() {
        let mut r = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(512);
        let (_, ch, _, initial) = r.attach(pid, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 0);
        let pkt_msg = initial
            .iter()
            .find(|m| m.opcode == crate::wire_opcode::DraftRosterRanked)
            .expect("ranked attach must include 0x045B packet");
        let pkt = RankedDraftStatePacket::decode(&pkt_msg.body).unwrap();
        assert_eq!(pkt.phase, RankedDraftPhase::Ban);
        assert!(pkt.seats[seat].present);
        // Native ban UI reads ban_teams[active_turn - 1] (0xacc96c): first ban is turn 1.
        assert_eq!(pkt.active_turn, 1);
        assert_eq!(pkt.ban_teams, [1, 2, 1, 2]);
        assert_eq!(pkt.ban_locked, [false; 4]);
        assert_eq!(
            pkt_msg.body[RankedDraftStatePacket::PHASE_OFFSET],
            RankedDraftPhase::Ban.to_wire()
        );
        // IsLocalPlayer reads the actor wire id at row +11 (0xacce70).
        let actor = RankedDraftStatePacket::seat_field_offset(
            seat,
            halcyon_protocol::draft::RankedDraftSeat::ACTOR_WIRE_ID_OFFSET,
        );
        assert_eq!(
            pkt_msg.body[actor..actor + 2],
            pkt.seats[seat].actor_wire_id.to_be_bytes()
        );
        draft_rxs.push(rx);
    }

    let catalog_ids: Vec<u32> = if let Some(ref d) = data {
        d.hero_names
            .iter()
            .filter_map(|name| d.type_id(name).map(u32::from))
            .take(14)
            .collect()
    } else {
        vec![u32::from(EntityTemplate::Ringo.as_raw())]
    };
    let ban_a = catalog_ids[0];
    // A Windows-width 045E must be processed by the ranked draft. The generic
    // scene selection path would mutate the seat and echo the request during bans.
    {
        let mut room = shared.lock().unwrap();
        let pick = &room.picks[0];
        let before = (pick.selected, pick.name.clone(), pick.skin);
        let select = Message::known(
            Opcode::DraftSelectHero,
            [0, 0, 0, 0xf3, 0x83, 0x99, 0x71, 0x54, 0, 0, 0, 0, 0, 0],
        );
        assert!(room.receive(0, 0, select).unwrap().is_empty());
        let after = &room.picks[0];
        assert_eq!(
            (after.selected, &after.name, after.skin),
            (before.0, &before.1, before.2)
        );
    }
    let ban_b = *catalog_ids.get(1).unwrap_or(&ban_a);
    let ban_c = *catalog_ids.get(2).unwrap_or(&ban_a);
    let unique_heroes = catalog_ids.len() >= 14;

    // 1. Out-of-turn player (seat 1) cannot ban; Blue captain (seat 0) -> Red captain (seat 5) -> etc.
    {
        let mut r = shared.lock().unwrap();
        let bad_ban = r
            .receive(1, 0, DraftAction::SelectBan { hero_id: ban_a }.encode())
            .unwrap();
        assert!(
            bad_ban.is_empty(),
            "out-of-turn ban must not mutate or echo draft state"
        );
        // Turn 0: seat 0 hovers then confirms ban_a.
        r.receive(0, 0, DraftAction::SelectBan { hero_id: ban_a }.encode())
            .unwrap();
        {
            let hovered_pkt = r
                .draft_5v5
                .as_ref()
                .unwrap()
                .ranked_packet(&r.world, &r.picks);
            assert_eq!(hovered_pkt.phase, RankedDraftPhase::Ban);
            assert_eq!(hovered_pkt.active_turn, 1);
            assert_eq!(hovered_pkt.bans[0], ban_a);
            assert!(!hovered_pkt.ban_locked[0]);
        }
        r.receive(0, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
            .unwrap();
        // Turn 1: seat 5 skips ban.
        r.receive(5, 0, DraftAction::SkipBan { flags: 1 }.encode())
            .unwrap();
        // Turn 2: seat 0 bans ban_b (or skips if fallback Ringo-only data).
        if unique_heroes {
            r.receive(0, 0, DraftAction::SelectBan { hero_id: ban_b }.encode())
                .unwrap();
            r.receive(0, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
                .unwrap();
            // Turn 3: seat 5 bans ban_c.
            r.receive(5, 0, DraftAction::SelectBan { hero_id: ban_c }.encode())
                .unwrap();
            r.receive(5, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
                .unwrap();
        } else {
            r.receive(0, 0, DraftAction::SkipBan { flags: 1 }.encode())
                .unwrap();
            r.receive(5, 0, DraftAction::SkipBan { flags: 1 }.encode())
                .unwrap();
        }
        let draft = r.draft_5v5.as_ref().unwrap();
        assert_eq!(draft.phase, Draft5v5Phase::Pick { turn: 0 });
        if unique_heroes {
            assert_eq!(draft.bans, [ban_a, 0, ban_b, ban_c]);
            let packet = draft.ranked_packet(&r.world, &r.picks);
            assert_eq!(packet.bans, [ban_a, 0, ban_b, ban_c]);
            assert_eq!(packet.ban_locked, [true, false, true, true]);
            assert_eq!(packet.phase, RankedDraftPhase::Pick);
            assert_eq!(packet.active_turn, 0);
        }
    }

    // 2. Enforce banned hero & out-of-turn rejections during 1-2-2-2-2-1 snake picks.
    let pick_pool: Vec<u32> = if unique_heroes {
        catalog_ids[3..13].to_vec()
    } else {
        vec![catalog_ids[0]; 10]
    };
    {
        let mut r = shared.lock().unwrap();
        if unique_heroes {
            // Team 1 seat 5 trying to pick during Team 0 turn 0 must fail.
            let wrong_turn = r
                .receive(
                    5,
                    0,
                    DraftAction::SelectHero {
                        hero_id: pick_pool[0],
                        flags: 0,
                    }
                    .encode(),
                )
                .unwrap();
            assert!(wrong_turn.is_empty());
            // Picking banned hero ban_a must fail cleanly.
            let banned_pick = r
                .receive(
                    0,
                    0,
                    DraftAction::SelectHero {
                        hero_id: ban_a,
                        flags: 0,
                    }
                    .encode(),
                )
                .unwrap();
            assert!(banned_pick.is_empty());
            assert!(!r.picks[0].selected);
        }
        // Walk exact 1-2-2-2-2-1 snake seats: [0], [5, 6], [1, 2], [7, 8], [3, 4], [9].
        let snake = [0, 5, 6, 1, 2, 7, 8, 3, 4, 9];
        for (step, &seat) in snake.iter().enumerate() {
            let hero_id = pick_pool[step];
            if unique_heroes && step > 0 {
                // Already locked hero pick_pool[0] must be rejected on another seat.
                let dup = r
                    .receive(
                        seat,
                        0,
                        DraftAction::SelectHero {
                            hero_id: pick_pool[0],
                            flags: 0,
                        }
                        .encode(),
                    )
                    .unwrap();
                assert!(dup.is_empty(), "duplicate hero selection must fail");
            }
            let sel = r
                .receive(
                    seat,
                    0,
                    DraftAction::SelectHero { hero_id, flags: 0 }.encode(),
                )
                .unwrap();
            assert!(
                sel.iter()
                    .any(|m| m.opcode == crate::wire_opcode::DraftRosterRanked)
            );
            let lock = r
                .receive(seat, 0, DraftAction::LockHero { confirm: 1 }.encode())
                .unwrap();
            assert!(lock.iter().any(|m| m.is(Opcode::DraftLockHero)));
        }
        assert_eq!(r.draft_5v5.as_ref().unwrap().phase, Draft5v5Phase::Swap);
    }

    // 3. Swap phase: cross-team rejected, decline clears, accept swaps heroes keeping seats/teams.
    {
        let mut r = shared.lock().unwrap();
        let before_0 = r.picks[0].name.clone();
        let before_1 = r.picks[1].name.clone();
        // Cross-team swap request (0 -> 5) rejected.
        let cross = r
            .receive(
                0,
                0,
                DraftAction::SwapRequest {
                    first: 0,
                    second: 5,
                }
                .encode(),
            )
            .unwrap();
        assert!(cross.is_empty());
        // Same-team request (0 -> 1) + decline (0x046A) keeps heroes intact.
        r.receive(
            0,
            0,
            DraftAction::SwapRequest {
                first: 0,
                second: 1,
            }
            .encode(),
        )
        .unwrap();
        assert_eq!(
            r.draft_5v5.as_ref().unwrap().pending_swap,
            Some(PendingSwap {
                requester: 0,
                target: 1
            })
        );
        r.receive(
            1,
            0,
            DraftAction::SwapDecline {
                first: 1,
                second: 0,
            }
            .encode(),
        )
        .unwrap();
        assert!(r.draft_5v5.as_ref().unwrap().pending_swap.is_none());
        assert_eq!(r.picks[0].name, before_0);
        assert_eq!(r.picks[1].name, before_1);

        // Request (0 -> 1) + accept ([responder, requester] = [1, 0]) swaps picks cleanly.
        r.receive(
            0,
            0,
            DraftAction::SwapRequest {
                first: 0,
                second: 1,
            }
            .encode(),
        )
        .unwrap();
        r.receive(
            1,
            0,
            DraftAction::SwapResponse {
                first: 1,
                second: 0,
            }
            .encode(),
        )
        .unwrap();
        assert_eq!(r.picks[0].name, before_1);
        assert_eq!(r.picks[1].name, before_0);
        assert_eq!(r.world.entities[0].team, 0);
        assert_eq!(r.world.entities[1].team, 0);

        // Position & build preferences sync into 0x045B.
        r.receive(
            0,
            0,
            DraftAction::SelectPosition {
                position: Some(halcyon_protocol::draft::DraftPosition::Mid),
            }
            .encode(),
        )
        .unwrap();
        let pref_reply = r
            .receive(
                0,
                0,
                DraftAction::SelectBuildPath {
                    build_path: Some(halcyon_protocol::draft::DraftBuildPath::Crystal),
                }
                .encode(),
            )
            .unwrap();
        let pkt_msg = pref_reply
            .iter()
            .find(|m| m.opcode == crate::wire_opcode::DraftRosterRanked)
            .unwrap();
        let decoded = RankedDraftStatePacket::decode(&pkt_msg.body).unwrap();
        assert_eq!(decoded.seats[0].position, 2);
        assert_eq!(decoded.seats[0].build_path, 1);

        // All 10 humans ready up (0x046B) -> transitions into Loading + 0x046C.
        for seat in 0..10 {
            let reply = r
                .receive(seat, 0, DraftAction::ReadyControl { control: 1 }.encode())
                .unwrap();
            if seat == 9 {
                assert_eq!(r.phase, RoomPhase::Loading);
                assert!(reply.iter().any(|m| m.is(Opcode::DraftTransitionToLoading)));
            }
        }
    }
    let seat0_msgs = drain_delivery(&mut draft_rxs[0]);
    assert!(
        seat0_msgs
            .iter()
            .any(|m| m.is(Opcode::DraftTransitionToLoading))
    );
}

#[test]
#[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
fn postgame_statistics_048d_populates_blackclaw_and_ghostwing_captures() {
    let data = test_data();
    let mut world = World::new(7, 10);
    world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
    world.use_sovereigns_rise_5v5(data.as_deref()).unwrap();
    arm_hero_for_fast_clear(&mut world);

    // Advance to Ghostwing (9:00) and kill it as Team 0 Hero 1.
    while world.tick < map_5v5::GHOSTWING_SPAWN_TICK {
        world.step();
    }
    let gw_id = world.ghostwing_status().unwrap().0.unwrap();
    let gw_pos = world
        .entities
        .iter_views()
        .find(|e| e.id == gw_id)
        .unwrap()
        .position();
    world.entities.set_position(0, gw_pos);
    world.entities.set_position(1, gw_pos);
    world.entities.set_hp(0, 50_000.);
    world.entities.set_hp(1, 50_000.);
    world.command(1, Command::Attack(gw_id)).unwrap();
    world.command(2, Command::Attack(gw_id)).unwrap();
    let mut captured_gw = false;
    for _ in 0..600 {
        if world.step().iter().any(|e| {
            matches!(
                e,
                Event::Objective(ObjectiveEvent::GhostwingCaptured { team: 0 })
            )
        }) {
            captured_gw = true;
            break;
        }
    }
    assert!(captured_gw);

    // Advance to Blackclaw (15:00) and kill it as Team 0 Heroes 1 & 2.
    while world.tick < map_5v5::BLACKCLAW_SPAWN_TICK {
        world.step();
    }
    let bc_id = world.blackclaw_status().unwrap().0.unwrap();
    let bc_pos = world
        .entities
        .iter_views()
        .find(|e| e.id == bc_id)
        .unwrap()
        .position();
    world.entities.set_position(0, bc_pos);
    world.entities.set_position(1, bc_pos);
    world.entities.set_hp(0, 50_000.);
    world.entities.set_hp(1, 50_000.);
    world.command(1, Command::Attack(bc_id)).unwrap();
    world.command(2, Command::Attack(bc_id)).unwrap();
    let mut captured_bc = false;
    for _ in 0..1200 {
        if world.step().iter().any(|e| {
            matches!(
                e,
                Event::Objective(ObjectiveEvent::BlackclawCaptured { team: 0 })
            )
        }) {
            captured_bc = true;
            break;
        }
    }
    assert!(captured_bc);

    let msg = crate::replication::result_frames::statistics::snapshot(&world).unwrap();
    let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
        panic!("expected MatchStatistics frame");
    };
    let team0 = report.team(0).unwrap();
    let team1 = report.team(1).unwrap();
    assert_eq!(team0.ghostwing_captures, 1);
    assert_eq!(team0.blackclaw_captures, 1);
    assert!(team0.first_ghostwing_capture_time >= 540.0);
    assert!(team0.first_blackclaw_capture_time >= 900.0);
    assert_eq!(team1.ghostwing_captures, 0);
    assert_eq!(team1.blackclaw_captures, 0);
}

#[test]
fn draft_selection_resolves_client_lookup2_default_skins_for_all_playable_heroes() {
    let Some(data) = test_data() else {
        return;
    };
    let mut world = World::new(7, 10);
    let mut picks: Vec<Pick> = (0..10)
        .map(|_| Pick {
            handle: "Guest".into(),
            preferences: Default::default(),
            name: "Ringo".into(),
            skin: halcyon_data::skins::default_skin_hash("Ringo"),
            selected: false,
            locked: false,
        })
        .collect();
    for hero in &data.hero_names {
        let tid = u32::from(data.type_id(hero).expect("manifest entry"));
        apply_hero_selection(
            0,
            hero,
            tid,
            DraftHeroChoice::Flags(0),
            &mut world,
            &mut picks,
            Some(&data),
        )
        .unwrap();
        assert_eq!(
            picks[0].skin,
            halcyon_data::skins::default_skin_hash(hero),
            "default skin hash mismatch for {hero}"
        );
    }
    // Regression check for `2fff17f3` (`Churnwalker Bot` + `Catherine`/`Silvernail` tail 9..11).
    for (hero, expected) in [
        ("Catherine", 0x62db_dc96),
        ("Silvernail", 0xf4ec_ac3f),
        ("Churnwalker", 0xc73e_ab15),
        ("Amael", 0x2fd7_245d),
        ("Hero016", 0x7bd2_186c),
    ] {
        let tid = u32::from(data.type_id(hero).expect("manifest entry"));
        apply_hero_selection(
            0,
            hero,
            tid,
            DraftHeroChoice::Flags(0),
            &mut world,
            &mut picks,
            Some(&data),
        )
        .unwrap();
        assert_eq!(picks[0].skin, expected, "{hero}");
    }
}

fn static_1word(opcode: Opcode, word: u32) -> Message {
    Message::known(opcode, word.to_be_bytes())
}

fn static_2words(opcode: Opcode, a: u32, b: u32) -> Message {
    let mut body = [0u8; 8];
    body[0..4].copy_from_slice(&a.to_be_bytes());
    body[4..8].copy_from_slice(&b.to_be_bytes());
    Message::known(opcode, body)
}

#[tokio::test]
async fn ranked_3v3_fold_draft_2_bans_and_1_2_2_1_snake_picks_swap_and_loading() {
    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        data.clone(),
    );
    let room_id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: room_id,
            players: players.clone(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: "3v3_pvp_ranked".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(room_id).unwrap();

    let mut draft_rxs = Vec::with_capacity(6);
    for (seat, &pid) in players.iter().enumerate() {
        let mut r = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(256);
        let (_, ch, _, initial) = r.attach(pid, tx, watch::channel(false).0).unwrap();
        assert_eq!(ch, 0);
        let pkt_msg = initial
            .iter()
            .find(|m| m.opcode == crate::wire_opcode::DraftRosterRanked)
            .expect("3v3 ranked attach must emit 0x045B");
        let pkt = RankedDraftStatePacket::decode(&pkt_msg.body).unwrap();
        assert_eq!(pkt.phase, RankedDraftPhase::Ban);
        assert!(pkt.seats[seat].present);
        assert!(!pkt.seats[6].present);
        assert_eq!(pkt.active_turn, 1);
        assert_eq!(pkt.ban_teams, [1, 2, 0, 0]);
        draft_rxs.push(rx);
    }

    let catalog_ids: Vec<u32> = if let Some(ref d) = data {
        d.hero_names
            .iter()
            .filter_map(|name| d.type_id(name).map(u32::from))
            .take(8)
            .collect()
    } else {
        vec![u32::from(EntityTemplate::Ringo.as_raw())]
    };
    let ban_a = catalog_ids[0];
    let ban_b = *catalog_ids.get(1).unwrap_or(&ban_a);
    let unique = catalog_ids.len() >= 8;

    {
        let mut r = shared.lock().unwrap();
        let draft = r.draft_5v5.as_ref().unwrap();
        assert_eq!(draft.ban_order, vec![0, 3]);
        assert_eq!(
            draft.pick_blocks,
            vec![vec![0], vec![3, 4], vec![1, 2], vec![5]]
        );
        // Seat 0 bans, seat 3 bans (or skips without full data) -> transitions directly to Pick turn 0.
        r.receive(0, 0, DraftAction::SelectBan { hero_id: ban_a }.encode())
            .unwrap();
        r.receive(0, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
            .unwrap();
        if unique {
            r.receive(3, 0, DraftAction::SelectBan { hero_id: ban_b }.encode())
                .unwrap();
            r.receive(3, 0, DraftAction::ConfirmBan { confirm: 1 }.encode())
                .unwrap();
        } else {
            r.receive(3, 0, DraftAction::SkipBan { flags: 1 }.encode())
                .unwrap();
        }
        assert_eq!(
            r.draft_5v5.as_ref().unwrap().phase,
            Draft5v5Phase::Pick { turn: 0 }
        );

        let pool: Vec<u32> = if unique {
            catalog_ids[2..8].to_vec()
        } else {
            vec![ban_a; 6]
        };
        let snake = [0, 3, 4, 1, 2, 5];
        for (step, &seat) in snake.iter().enumerate() {
            r.receive(
                seat,
                0,
                DraftAction::SelectHero {
                    hero_id: pool[step],
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
            r.receive(seat, 0, DraftAction::LockHero { confirm: 1 }.encode())
                .unwrap();
        }
        assert_eq!(r.draft_5v5.as_ref().unwrap().phase, Draft5v5Phase::Swap);

        // Same-team swap in 3v3 Ranked (0 <-> 1) works cleanly, then all 6 ready up -> Loading.
        let before_0 = r.picks[0].name.clone();
        let before_1 = r.picks[1].name.clone();
        r.receive(
            0,
            0,
            DraftAction::SwapRequest {
                first: 0,
                second: 1,
            }
            .encode(),
        )
        .unwrap();
        r.receive(
            1,
            0,
            DraftAction::SwapResponse {
                first: 1,
                second: 0,
            }
            .encode(),
        )
        .unwrap();
        assert_eq!(r.picks[0].name, before_1);
        assert_eq!(r.picks[1].name, before_0);
        for seat in 0..6 {
            r.receive(seat, 0, DraftAction::ReadyControl { control: 1 }.encode())
                .unwrap();
        }
        assert_eq!(r.phase, RoomPhase::Loading);
        assert!(r.world.halcyon_fold_state().is_some());
    }
    assert!(
        drain_delivery(&mut draft_rxs[0])
            .iter()
            .any(|m| m.is(Opcode::DraftTransitionToLoading))
    );
}

#[tokio::test]
async fn draft_timeout_auto_pass_hover_lock_dodge_and_casual_private_fallback() {
    use crate::host::admin_views::{RoomEndReason, value as report_value};
    use std::time::Duration;

    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        data.clone(),
    );

    // 1. Ranked 3v3 ("ranked"): Ban timeout -> auto-pass; hovered Pick -> auto-lock; missing Pick -> Dodged.
    let id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: "ranked".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut rxs = Vec::new();
    for &pid in &players {
        let mut r = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(256);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        rxs.push(rx);
    }

    // Expire both bans via tick timeout.
    for expected_turn in [1u8, 2u8] {
        let mut r = shared.lock().unwrap();
        r.draft_5v5.as_mut().unwrap().step_started = Instant::now() - Duration::from_secs(31);
        r.tick();
        if expected_turn == 1 {
            assert_eq!(
                r.draft_5v5.as_ref().unwrap().phase,
                Draft5v5Phase::Ban { turn: 1 }
            );
        } else {
            assert_eq!(
                r.draft_5v5.as_ref().unwrap().phase,
                Draft5v5Phase::Pick { turn: 0 }
            );
        }
        assert_eq!(r.draft_5v5.as_ref().unwrap().bans, [0; 4]);
    }
    assert!(
        drain_delivery(&mut rxs[0])
            .iter()
            .any(|m| m.is(Opcode::DraftRosterRanked))
    );

    // Seat 0 hovers Ringo without locking -> Pick turn 0 timeout auto-locks Seat 0 and advances to Pick turn 1.
    let ringo = u32::from(EntityTemplate::Ringo.as_raw());
    {
        let mut r = shared.lock().unwrap();
        r.receive(
            0,
            0,
            DraftAction::SelectHero {
                hero_id: ringo,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
        r.draft_5v5.as_mut().unwrap().step_started = Instant::now() - Duration::from_secs(31);
        r.tick();
        assert!(r.seats[0].locked);
        assert_eq!(
            r.draft_5v5.as_ref().unwrap().phase,
            Draft5v5Phase::Pick { turn: 1 }
        );
    }

    // Block [3, 4]: nobody hovered -> Ranked timeout dodges both [3, 4] and ends room with reason "dodged".
    {
        let mut r = shared.lock().unwrap();
        r.draft_5v5.as_mut().unwrap().step_started = Instant::now() - Duration::from_secs(31);
        r.tick();
        assert_eq!(r.phase, RoomPhase::Ending);
        assert_eq!(r.reason, Some(RoomEndReason::Dodged));
        assert_eq!(r.dodgers, vec![players[3], players[4]]);
        let json = report_value(r.result_report(RoomEndReason::Dodged));
        assert_eq!(json["reason"], "dodged");
        let dodger_arr = json["dodgers"].as_array().unwrap();
        assert_eq!(dodger_arr.len(), 2);
        assert_eq!(json["players"][players[3].to_string()]["dodged"], true);
        assert_eq!(json["players"][players[0].to_string()]["dodged"], false);
    }
    assert!(
        drain_delivery(&mut rxs[0])
            .iter()
            .any(|m| m.is(Opcode::EndMatch))
    );

    // 2. Ranked 3v3 Swap timeout -> clears pending swap, marks Complete, transitions to Loading.
    let swap_id = Uuid::new_v4();
    let swap_players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: swap_id,
            players: swap_players.clone(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: "ranked_3v3".into(),
            difficulty: None,
        })
        .unwrap();
    let swap_room = rooms.room(swap_id).unwrap();
    for &pid in &swap_players {
        let mut r = swap_room.lock().unwrap();
        let (tx, _) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
    }
    {
        let mut r = swap_room.lock().unwrap();
        for seat in 0..6 {
            r.seats[seat].locked = true;
            r.picks[seat].selected = true;
            r.picks[seat].locked = true;
        }
        let d = r.draft_5v5.as_mut().unwrap();
        d.phase = Draft5v5Phase::Swap;
        d.pending_swap = Some(PendingSwap {
            requester: 0,
            target: 1,
        });
        d.step_started = Instant::now() - Duration::from_secs(31);
        r.tick();
        assert_eq!(r.phase, RoomPhase::Loading);
        assert_eq!(r.draft_5v5.as_ref().unwrap().phase, Draft5v5Phase::Complete);
        assert!(r.draft_5v5.as_ref().unwrap().pending_swap.is_none());
    }

    // 3. Casual 5v5 & PrivateDraft Pick timeouts -> auto-assign first available valid hero, never dodge.
    for mode in ["5v5_pvp_casual", "5v5_private_draft"] {
        let cid = Uuid::new_v4();
        let cplayers: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: cid,
                players: cplayers.clone(),
                teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
                mode: mode.into(),
                difficulty: None,
            })
            .unwrap();
        let croom = rooms.room(cid).unwrap();
        for &pid in &cplayers {
            let mut r = croom.lock().unwrap();
            let (tx, _) = mpsc::channel(64);
            r.attach(pid, tx, watch::channel(false).0).unwrap();
        }
        let mut r = croom.lock().unwrap();
        if mode == "5v5_private_draft" {
            let d = r.draft_5v5.as_mut().unwrap();
            d.phase = Draft5v5Phase::Pick { turn: 0 };
        }
        r.draft_5v5.as_mut().unwrap().step_started = Instant::now() - Duration::from_secs(31);
        r.tick();
        if mode == "5v5_pvp_casual" {
            assert_eq!(r.phase, RoomPhase::HeroSelect);
            let roster = r.roster_update(None);
            let (remaining, allotted) =
                halcyon_protocol::DraftRosterBody::read_timers_prefix(&roster.body).unwrap();
            assert_eq!(allotted, 60.0);
            assert!((27.0..=29.0).contains(&remaining));
            assert!(r.seats.iter().all(|s| !s.locked));
            r.draft_5v5.as_mut().unwrap().step_started = Instant::now() - Duration::from_secs(61);
            r.tick();
        }
        assert!(r.dodgers.is_empty(), "{mode} must not dodge on timeout");
        if mode == "5v5_pvp_casual" {
            assert_eq!(r.phase, RoomPhase::Loading);
            assert!(r.seats.iter().all(|s| s.locked));
        } else {
            assert!(r.seats[0].locked);
            assert_eq!(
                r.draft_5v5.as_ref().unwrap().phase,
                Draft5v5Phase::Pick { turn: 1 }
            );
        }
    }
}

#[tokio::test]
async fn private_custom_room_team_slot_swap_and_role_select_045d_0460() {
    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        data.clone(),
    );

    // PrivateBots (2 humans + 8 bots): swap human 0 from team 0 -> team 1, update role, verify Sovereign's Rise places team 1 on Red side.
    let id = Uuid::new_v4();
    let humans = vec![Uuid::new_v4(), Uuid::new_v4()];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: humans.clone(),
            teams: vec![0, 0],
            mode: "5v5_private_bots".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut rxs = Vec::new();
    for &pid in &humans {
        let mut r = shared.lock().unwrap();
        let (tx, rx) = mpsc::channel(128);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        rxs.push(rx);
    }
    let _ = drain_delivery(&mut rxs[1]);

    {
        let mut r = shared.lock().unwrap();
        assert_eq!(r.world.entities[0].team, 0);
        // 0x045D SelectSlotOrTeam cycle (0): swaps seat 0 (team 0) with a bot on team 1 while preserving player UUID index 0.
        let reply = r
            .receive(0, 0, DraftAction::SelectSlotOrTeam { slot: 0 }.encode())
            .unwrap();
        assert!(reply.iter().any(|m| m.is(Opcode::DraftRosterFull)));
        assert_eq!(r.world.entities[0].team, 1);
        assert_eq!(r.players[0], humans[0]);
        assert!(
            drain_delivery(&mut rxs[1])
                .iter()
                .any(|m| m.is(Opcode::DraftRosterFull))
        );

        // 0x0460 SelectRole (Mid = 2): updates role selector + preference & broadcasts.
        let role_reply = r
            .receive(0, 0, DraftAction::SelectRole { selector: 2 }.encode())
            .unwrap();
        assert!(role_reply.iter().any(|m| m.is(Opcode::DraftSelectRole)));
        assert_eq!(r.draft_5v5.as_ref().unwrap().role_selectors[0], Some(2));
        assert_eq!(r.picks[0].preferences.position_raw(), 2);

        // Lock both humans -> enters Loading & initializes Sovereign's Rise with swapped team!
        for seat in 0..2 {
            r.receive(seat, 0, DraftAction::LockHero { confirm: 1 }.encode())
                .unwrap();
        }
        assert_eq!(r.phase, RoomPhase::Loading);
        assert!(r.world.is_5v5_enabled());
        assert_eq!(r.world.entities[0].team, 1);
        // Locked seat in PrivateDraft / Private rejects late SelectSlotOrTeam.
        let room = &mut *r;
        let mut locked_draft = room.draft_5v5.take().unwrap();
        let locked_err = locked_draft.handle_action(
            0,
            DraftAction::SelectSlotOrTeam { slot: 1 },
            &mut room.world,
            &mut room.seats,
            &mut room.picks,
            room.data.as_deref(),
        );
        room.draft_5v5 = Some(locked_draft);
        assert!(locked_err.is_err());
    }

    // 10-human PrivateDraft (`5v5_private_draft`) swap before bans, then rejected after first ban!
    let pd_id = Uuid::new_v4();
    let pd_players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: pd_id,
            players: pd_players.clone(),
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            mode: "5v5_private_draft".into(),
            difficulty: None,
        })
        .unwrap();
    let pd = rooms.room(pd_id).unwrap();
    for &pid in &pd_players {
        let mut r = pd.lock().unwrap();
        let (tx, _) = mpsc::channel(64);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
    }
    let mut r = pd.lock().unwrap();
    // Swap seat 0 (team 0) into Red slot 6 (`slot = 6` -> idx 5 on team 1), rebuild schedule!
    let swap = r
        .receive(0, 0, DraftAction::SelectSlotOrTeam { slot: 6 }.encode())
        .unwrap();
    assert!(
        swap.iter()
            .any(|m| m.opcode == crate::wire_opcode::DraftRosterRanked)
    );
    assert_eq!(r.world.entities[0].team, 1);
    assert_eq!(r.world.entities[5].team, 0);
    // New Blue captain is idx 1 (`teams[0][0] == 1`). Seat 1 skips ban 0, after which slot swaps are rejected.
    r.receive(1, 0, DraftAction::SkipBan { flags: 1 }.encode())
        .unwrap();
    assert!(
        r.receive(0, 0, DraftAction::SelectSlotOrTeam { slot: 1 }.encode())
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn five_v_five_afk_promotes_to_deserter_and_populates_result_report() {
    use crate::host::admin_views::{RoomEndReason, value as report_value};

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            mode: "5v5_pvp_ranked".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    r.phase = RoomPhase::Running;
    r.world_connected(2, 1);
    r.world_disconnected(2, 1);
    r.world.tick = 5 * 60 * halcyon_sim::TICK_HZ - 1;
    r.tick();
    assert!(r.seats[2].presence.is_deserter());
    // Rejoin later still records the player as having deserted in result_report.
    r.world_connected(2, 1);
    let report = report_value(r.result_report(RoomEndReason::Completed));
    assert_eq!(report["deserters"].as_array().unwrap().len(), 1);
    assert_eq!(report["deserters"][0], players[2].to_string());
    assert_eq!(report["players"][players[2].to_string()]["afk"], true);
    assert_eq!(report["players"][players[0].to_string()]["afk"], false);
}

#[tokio::test]
async fn wire_quick_buy_downgrade_ability_play_vo_and_pause_tutorial() {
    let data = test_data();
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        data.clone(),
    );

    // 1. Practice room: PauseTutorial, DowngradeAbility, QuickBuyItem.
    let id = Uuid::new_v4();
    let p0 = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![p0],
            teams: vec![],
            mode: "5v5_practice".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx, _) = mpsc::channel(64);
    {
        let mut r = shared.lock().unwrap();
        r.attach(p0, tx, watch::channel(false).0).unwrap();
        r.phase = RoomPhase::Running;
    }

    // PauseTutorial (0x0475): 1 pauses (world tick freezes), 0 resumes (world tick advances).
    {
        let mut r = shared.lock().unwrap();
        let before = r.world.tick;
        let pause_msg = static_1word(Opcode::PauseTutorial, 1);
        let ack = r.receive(0, 1, pause_msg).unwrap();
        assert_eq!(ack.len(), 1);
        assert!(r.tutorial_paused);
        r.tick();
        assert_eq!(r.world.tick, before);
        // The client treats the word as a state: a repeated pause keeps its time scale at 0.
        let repeated = static_1word(Opcode::PauseTutorial, 1);
        r.receive(0, 1, repeated).unwrap();
        assert!(r.tutorial_paused);
        r.tick();
        assert_eq!(r.world.tick, before);
        let unknown = static_1word(Opcode::PauseTutorial, 2);
        assert!(r.receive(0, 1, unknown).unwrap().is_empty());
        assert!(r.tutorial_paused);
        let resume = static_1word(Opcode::PauseTutorial, 0);
        r.receive(0, 1, resume).unwrap();
        assert!(!r.tutorial_paused);
        r.tick();
        assert_eq!(r.world.tick, before + 1);
    }

    // DowngradeAbility (0x043B): refund 1 rank in Practice.
    {
        let mut r = shared.lock().unwrap();
        {
            let mut ranks = r.world.entities.ability_ranks(0);
            ranks[0] = 2;
            r.world.entities.set_ability_ranks(0, ranks);
        }
        r.world.entities.set_skill_points(0, 0);
        let wire_actor = u32::from(crate::replication::messages::wire_id(
            r.world.entities[0].id,
        ));
        let dg = static_2words(Opcode::DowngradeAbility, wire_actor, 0);
        let ack = r.receive(0, 1, dg.clone()).unwrap();
        // One downgrade plus its server-owned `stat[29]` refund.
        assert_eq!(ack.len(), 2);
        assert!(ack[0].is(Opcode::DowngradeAbility));
        assert!(ack[1].is(Opcode::ModifyActorAttribute));
        assert_eq!(r.world.entities.ability_ranks(0)[0], 1);
        assert_eq!(r.world.entities.skill_points(0), 1);
        r.receive(0, 1, dg.clone()).unwrap();
        assert_eq!(r.world.entities.ability_ranks(0)[0], 0);
        assert_eq!(r.world.entities.skill_points(0), 2);
        // Reject when already rank 0.
        assert!(r.receive(0, 1, dg).unwrap().is_empty());
        assert_eq!(r.world.entities.skill_points(0), 2);
    }

    // QuickBuyItem (0x0437): with 400g requesting Sorrowblade (3100g total), buys affordable WeaponBlade (300g).
    {
        let mut r = shared.lock().unwrap();
        r.world.entities.set_gold(0, 400);
        r.world.entities[0].inventory.clear();
        let qb = static_1word(Opcode::QuickBuyItem, BasicItem::Sorrowblade.template());
        let ack = r.receive(0, 1, qb).unwrap();
        assert!(ack.iter().any(|m| m.is(Opcode::BuyItem)));
        assert_eq!(r.world.entities[0].inventory.len(), 1);
        assert_eq!(
            r.world.entities[0].inventory[0].kind,
            BasicItem::WeaponBlade
        );
        assert_eq!(r.world.entities.gold(0), 100);
    }

    // 2. Casual 5v5 room: DowngradeAbility & PauseTutorial rejected; PlayVoiceOver rebroadcasts to ally + observer.
    let pvp_id = Uuid::new_v4();
    let pvp_players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: pvp_id,
            players: pvp_players.clone(),
            teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let pvp = rooms.room(pvp_id).unwrap();
    let mut game_rxs = Vec::new();
    for (seat, &pid) in pvp_players.iter().enumerate() {
        let mut r = pvp.lock().unwrap();
        let (tx, rx) = mpsc::channel(128);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        r.seats[seat].locked = true;
        game_rxs.push(rx);
    }
    let mut ally_rxs = Vec::new();
    for &pid in &pvp_players {
        let mut r = pvp.lock().unwrap();
        let (tx, rx) = mpsc::channel(128);
        r.attach(pid, tx, watch::channel(false).0).unwrap();
        ally_rxs.push(rx);
    }
    let _ = drain_delivery(&mut ally_rxs[1]);
    let (_, pvp_obs) = rooms.observe(pvp_id, Uuid::new_v4()).unwrap();
    let (pvp_obs_tx, mut pvp_obs_rx) = mpsc::channel(64);
    {
        let mut r = pvp.lock().unwrap();
        r.observers.get_mut(&pvp_obs).unwrap().live = Some(pvp_obs_tx);
        {
            let mut ranks = r.world.entities.ability_ranks(0);
            ranks[0] = 2;
            r.world.entities.set_ability_ranks(0, ranks);
        }
        let wire_actor = u32::from(crate::replication::messages::wire_id(
            r.world.entities[0].id,
        ));
        assert!(
            r.receive(0, 1, static_2words(Opcode::DowngradeAbility, wire_actor, 0))
                .unwrap()
                .is_empty()
        );
        assert_eq!(r.world.entities.ability_ranks(0)[0], 2);
        assert!(
            r.receive(0, 1, static_1word(Opcode::PauseTutorial, 1))
                .unwrap()
                .is_empty()
        );
        assert!(!r.tutorial_paused);

        // Wrong actor or zero VO rejected cleanly.
        assert!(
            r.receive(
                0,
                1,
                static_2words(Opcode::PlayVoiceOver, wire_actor + 1, 7)
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            r.receive(0, 1, static_2words(Opcode::PlayVoiceOver, wire_actor, 0))
                .unwrap()
                .is_empty()
        );
        let vo = static_2words(Opcode::PlayVoiceOver, wire_actor, 42);
        let out = r.receive(0, 1, vo.clone()).unwrap();
        assert_eq!(out, vec![vo.clone()]);
        assert!(drain_delivery(&mut ally_rxs[1]).contains(&vo));
        assert!(drain_observer(&mut pvp_obs_rx).contains(&vo));

        // A repeat inside the interval reaches nobody.
        assert!(r.receive(0, 1, vo.clone()).unwrap().is_empty());
        assert!(!drain_delivery(&mut ally_rxs[1]).contains(&vo));
        assert!(!drain_observer(&mut pvp_obs_rx).contains(&vo));
        // HUD messages do not use up the voice line allowance.
        r.seats[0].last_voice_line = None;
        r.seats[0].last_hud = Some(std::time::Instant::now());
        assert_eq!(r.receive(0, 1, vo.clone()).unwrap(), [vo]);
    }
}

#[tokio::test]
async fn practice_downgrade_names_the_actor_and_refunds_only_the_owner() {
    use halcyon_protocol::{AttributeChange, DowngradeAbilityBody};
    const SKILL_POINTS_INDEX: u8 = 29;

    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        8,
        test_data(),
    );
    let id = Uuid::new_v4();
    let players = vec![Uuid::new_v4(), Uuid::new_v4()];
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: players.clone(),
            teams: vec![],
            mode: "5v5_practice".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    let (tx0, _rx0) = mpsc::channel(256);
    let (tx1, mut rx1) = mpsc::channel(256);
    r.attach(players[0], tx0, watch::channel(false).0).unwrap();
    r.attach(players[1], tx1, watch::channel(false).0).unwrap();
    // `gameplay_peer` ignores channel 0 until the preamble is confirmed.
    r.seats[1].peers[1] = r.seats[1].peers[0].take();
    assert!(r.seats[1].gameplay_peer().is_some());
    r.phase = RoomPhase::Running;
    let actor_id = r.world.entities[0].id;
    let actor = u32::from(crate::replication::messages::wire_id(actor_id));
    assert_ne!(actor, 0);
    let mut ranks = r.world.entities.ability_ranks(0);
    ranks[0] = 2;
    r.world.entities.set_ability_ranks(0, ranks);
    r.world.entities.set_skill_points(0, 0);
    drain_delivery(&mut rx1);

    // The stock request form is `(slot, 0)`. Echoing it would name actor `slot`.
    let request = static_2words(Opcode::DowngradeAbility, 0, 0);

    // Seat 1 has not declared the hero, so the frame would crash its client.
    r.scene_views[1].mirror.remove(actor_id);
    r.receive(0, 1, request.clone()).unwrap();
    assert!(
        drain_delivery(&mut rx1)
            .iter()
            .all(|m| !m.is(Opcode::DowngradeAbility))
    );

    let mut spawn = crate::replication::messages::hero_spawn_body(
        Some(&r.world),
        r.world.entities.view(0),
        &[],
        None,
    );
    // The mirror ignores slot 0 declarations.
    spawn.slot = 1;
    let spawn = spawn.encode();
    r.scene_views[1].declarations(std::slice::from_ref(&spawn));
    assert!(r.scene_views[1].knows(actor_id));
    let ack = r.receive(0, 1, request).unwrap();
    let downgrade = DowngradeAbilityBody::read_exact(&ack[0].body).unwrap();
    assert_eq!(downgrade.actor, actor);
    assert_eq!(ack[0].body[..4], actor.to_be_bytes());
    assert_eq!(ack[0].body[4..], downgrade.ability_slot.to_be_bytes());
    assert_eq!(
        AttributeChange::read_exact(&ack[1].body).unwrap(),
        AttributeChange {
            actor,
            source: u32::MAX,
            value: 1.0,
            index: SKILL_POINTS_INDEX,
            layer: 0,
            set_mode: 0,
        }
    );
    assert_eq!(ack.len(), 2);
    assert_eq!(r.world.entities.ability_ranks(0)[0], 0);
    assert_eq!(r.world.entities.skill_points(0), 2);

    let seen = drain_delivery(&mut rx1);
    let frames: Vec<_> = seen
        .iter()
        .filter(|m| m.is(Opcode::DowngradeAbility))
        .map(|m| DowngradeAbilityBody::read_exact_or_padded(&m.body).unwrap())
        .collect();
    assert_eq!(frames, [downgrade]);
    assert!(seen.iter().all(|m| !m.is(Opcode::ModifyActorAttribute)));
}
