//! Live projection and the scene a new handler receives after the same tick.
use super::*;
use rank_delivery::rank_two;

fn taka_reveal() -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Ringo", "Sayoc", "Ardan", "Lance", "Lyra", "Baptiste"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        let e = &mut r.world.entities;
        for i in 0..6 {
            e[i].bot = false;
            e.set_position(
                i,
                Position {
                    x: [0., 32., -20., 1., -22., 21.][i],
                    y: 0.,
                },
            );
        }
        e.set_ability_ranks(1, [2; 3]);
    }
    let mut d = Duel {
        seat: Client::from_room(CasualAral, rooms, room),
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let _peer = crate::transport::micro_trace_tests::Observer::join_wire(&d.seat, 1);
    d.seat.step(&[]);
    let origin = Position { x: 6., y: 0. };
    let destination = Position { x: 0., y: 0. };
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, destination);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: 2,
                source: 2,
                origin,
                destination,
                kind: halcyon_sim::ForcedMoveKind::Dash,
                speed: 80.,
                height: 0.,
                duration_seconds: 6. / 80.,
                lock: None,
            }
            .into(),
        ],
    );
    walk(&mut d, 4);
    d
}

fn homeguard() -> Duel {
    let (rooms, _, room, _, _) = crate::protocol_invariants_tests::confirm_solo_roster(
        SoloBots.as_str(),
        Some(&["Tony", "Alpha", "Lance", "Skye", "Varya", "Reza"]),
        None,
        None,
    );
    let mut d = Duel {
        seat: Client::from_room(SoloBots, rooms, room),
        source: 1,
        victim: 6,
        enemy: 5,
    };
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.tick = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS
            + halcyon_sim::map_5v5::HOMEGUARD_MATCH_START_TICKS;
    }
    d.seat.step(&[]);
    {
        let mut r = d.seat.room.lock().unwrap();
        let t = r.world.tick;
        assert_eq!(
            (
                r.world.entities[5].type_id,
                r.world.homeguard_remaining_ticks_5v5(6)
            ),
            (403, 100)
        );
        let v = &mut r.scene_views[0].mirror;
        let a = v.get_mut(6).unwrap();
        a.visible = true;
        a.rise_homeguard = None;
        let s = a.effective_speed();
        let start = a.predicted_pos;
        assert_eq!((start.x, start.y, s), (101., -3., 3.9));
        v.record_move_issued(
            6,
            Position {
                x: start.x - 30.,
                ..start
            },
            None,
            s + 2.,
            t,
        );
        r.world.tick += 19;
    }
    d.seat.step(&[]);
    {
        let r = d.seat.room.lock().unwrap();
        let a = r.scene_views[0].mirror.get(6).unwrap();
        let route = a.active_move.as_ref().unwrap();
        assert_eq!(
            (
                route.destination.x,
                route.destination.y,
                route.speed.to_bits(),
                route.tick
            ),
            (71., -3., 3.9f32.to_bits(), 601)
        );
        assert_eq!(
            (a.predicted_pos.x.to_bits(), a.predicted_pos.y),
            (97.1f32.to_bits(), -3.)
        );
    }
    d
}
fn immunity() -> Duel {
    let mut d = rank_two(BlitzBotsSolo, "Blackfeather");
    let grant = crate::abilities::hero_wire::packets::apply_buff(
        OWNER,
        OWNER,
        4194586,
        Def::BlockDebuffs,
        0.35,
    )
    .unwrap();
    d.seat.room.lock().unwrap().scene_views[0]
        .mirror
        .observe_sent(&grant, 696);
    d.seat.model.ingest(std::slice::from_ref(&grant), 696);
    d.seat.history.insert(0, (696, vec![grant]));
    cast(&mut d, C, 8.);
    walk(&mut d, 3);
    d
}

#[tokio::test]
async fn x_retsu() {
    let mut d = taka_reveal();
    let b = batch(&d.seat, 702);
    let anchors: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.is(Opcode::MoveToCorrection)
                && PositionBody::read_body(&m.body).unwrap().actor == ENEMY
        })
        .collect();
    assert_eq!(anchors, [(0, &Message::position(1501, 6., 0.))]);
    assert!(b[2].is(Opcode::AutoMoveTo));
    let slide = b[2].forced_move().unwrap();
    assert_eq!(
        (
            slide.actor,
            slide.mode,
            slide.speed.to_bits(),
            slide.destination.map(f32::to_bits)
        ),
        (
            ENEMY,
            ForcedMoveMode::Dash,
            80f32.to_bits(),
            [0, 0x3d192e1f, 0]
        )
    );
    for (path, model) in openings(&mut d).await {
        let hero = &model.actors[&ENEMY];
        assert_eq!(hero.position[0], if path == Live { 6. } else { 0. });
        assert_eq!(
            (hero.hp.to_bits(), hero.energy.to_bits()),
            (0x448fa999, 0x43760000)
        );
    }
}

#[tokio::test]
async fn reza_departure() {
    let mut d = homeguard();
    for (_, m) in openings(&mut d).await {
        let a = &m.actors[&RISE_ENEMY];
        assert_eq!(a.template, u32::from(EntityTemplate::Reza.as_raw()));
        assert_eq!(a.move_speed[0].to_bits(), 3.9f32.to_bits());
        assert_eq!((a.position[0], a.position[2]), (101., -3.));
        assert_eq!(a.hp.to_bits(), 0x44590000);
    }
}

#[tokio::test]
async fn rose_replacement() {
    let mut d = immunity();
    let b = batch(&d.seat, 702);
    let slot = 4194586;
    let updates: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            m.buff_mutation()
                .filter(|u| u.instance == slot)
                .map(|u| (i, u.target, u.change))
        })
        .collect();
    assert_eq!(updates, [(13, OWNER, BuffChange::Cancel)]);
    assert!(b[13].is(Opcode::CancelBuff));
    assert_eq!(grant_at(b, Def::BlockDebuffs, OWNER, slot, 0x3b33), 14);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(703, f32::from_bits(0xc349e969), 5, 0, 0)]
    );
    for (path, m) in openings(&mut d).await {
        let restored = if path == Seek {
            (0x3a00, 720)
        } else {
            (0x3933, 718)
        };
        timed(
            &m,
            path,
            OWNER,
            Def::BlockDebuffs,
            (slot, if path == Live { 7089 } else { 7088 }),
            (0x3b33, 720),
            restored,
        );
        assert_eq!(active(&m, OWNER, Def::BlockDebuffs).unwrap().stacks, 1);
    }
}

// Project the same posthumous contact for all six gameplay generations.
// Only peers that witnessed the launch are eligible for the missing hit.
async fn caine_crystal(path: Route) {
    use crate::modes::aral::{finish_structure_shots, spawn};
    use crate::replication::SeatTickFrame;
    use crate::transport::micro_trace_tests::Observer as Peer;
    use halcyon_sim::{DamageOrigin, DamagePresentation, DamageSchool, ImpactEffect, ProjectileId};
    let (mut d, index) = Duel::with_setup(CasualAral, "Caine", 2., |w| {
        let i = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        w.entities.set_hp(i, 1399.);
        i
    });
    let mut peers: Vec<_> = (1..6)
        .map(|seat| Peer::join_with_opening(&d.seat, seat))
        .collect();
    let (observer_opening, owner) = view(&mut d, path).await;
    let mut viewers = vec![owner];
    for (offset, peer) in peers.iter_mut().enumerate() {
        let seat = offset + 1;
        if path == Reconnect {
            {
                let mut room = d.seat.room.lock().unwrap();
                let generation = room.seats[seat].gameplay_peer().unwrap().generation;
                room.detach(seat, 0, generation);
            }
            *peer = Peer::join_with_opening(&d.seat, seat);
        }
        let opening = match path {
            Live | Reconnect => &peer.1,
            Seek => &keyframe::Snapshot::capture(&d.seat.room.lock().unwrap(), seat, d.tick())
                .render_timeline(&[(d.tick(), peer.1.clone())]),
            // The public spectator opening is shared across the six projections.
            Observer => &observer_opening,
        };
        let mut viewer = WireClientModel::default();
        viewer.ingest(opening, d.tick());
        viewers.push(viewer);
    }
    let mut room = d.seat.room.lock().unwrap();
    let crystal = room.world.entities.view(index);
    let target = crystal.id;
    let actor = u32::from(wire_id(target));
    let declaration = spawn::structure(&room.world, crystal).unwrap();
    let shot = ProjectileId::Hero(73);
    let tick = room.world.tick;
    let event = CombatEvent::Damage {
        source: 1,
        target,
        amount: 399.,
        hp: 1000.,
        projectile: Some(shot),
        effect: ImpactEffect::Standard,
        presentation: Some(DamagePresentation {
            origin: DamageOrigin::BasicAttack,
            school: DamageSchool::Weapon,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: Some(tick - 10),
            critical: false,
            unclamped_hp_damage: 399.,
            absorbed: 0.,
            shield_before: Default::default(),
            shield_after: Default::default(),
        }),
    }
    .into();
    room.world.entities.set_hp(0, 0.);
    for team in &mut room.visible {
        team.clear();
    }
    for seat in 0..6 {
        let generation = room.seats[seat].gameplay_peer().unwrap().generation;
        let scene = &mut room.scene_views[seat];
        scene.declarations(std::slice::from_ref(&declaration));
        scene.remember_projectile(shot, generation - 1);
    }
    let mut frames: [SeatTickFrame; 6] = std::array::from_fn(|_| SeatTickFrame::default());
    finish_structure_shots(&room, std::slice::from_ref(&event), &mut frames);
    assert!(frames.iter().all(|f| f.phase4_impacts_health.is_empty()));
    for seat in 0..6 {
        let generation = room.seats[seat].gameplay_peer().unwrap().generation;
        room.scene_views[seat].remember_projectile(shot, generation);
    }
    for _ in 0..2 {
        finish_structure_shots(&room, std::slice::from_ref(&event), &mut frames);
    }
    for (seat, frame) in frames.iter().enumerate() {
        let b = &frame.phase4_impacts_health;
        assert_eq!(b.len(), 1, "seat {seat}");
        let h = hit(&b[0]).unwrap();
        assert_eq!(
            (
                h.source,
                h.target,
                h.operand.to_bits(),
                h.word,
                h.byte,
                h.flag
            ),
            (OWNER, actor, (-399f32).to_bits(), 5, 0, 0)
        );
        let viewer = &mut viewers[seat];
        assert_eq!(
            viewer.actors[&actor].hp.to_bits(),
            1399f32.to_bits(),
            "{path:?} seat {seat}"
        );
        viewer.ingest(b, tick + 1);
        assert_eq!(viewer.actors[&actor].hp.to_bits(), 1000f32.to_bits());
    }
}
delivery_routes!(caine_crystal);
