//! Visibility transitions at the cast, field refresh and pursuit boundaries.
use super::*;
use crate::transport::micro_trace_tests::Observer as Peer;
use halcyon_protocol::{RequestPointAbilityBody, ServerMoveBody, StopActorBody};
use rank_delivery::rank_two;
use rank_transitions::{ARAL_GROUND, debit, self_order};

fn self_grant(def: Def, instance: u32, duration_bits: u16) -> BuffPrefix {
    BuffPrefix {
        source: ENEMY,
        target: ENEMY,
        definition: def.as_raw(),
        instance,
        duration_bits,
    }
}

fn enemy_effect(m: &WireClientModel, path: Route, grant: BuffPrefix, wire: u32, end: u64) {
    let (instance, handle) = path.ids(grant.instance, wire);
    let effect = &m.actors[&ENEMY].buffs[&instance];
    assert_eq!(
        (effect.prefix, effect.wire_instance, effect.expires),
        (BuffPrefix { instance, ..grant }, handle, Some(end))
    );
}

// The request comes from 0412, before either 0416 play. Keep the requested
// point even when the legal combat ray ends closer to the caster.
async fn twin(path: Route, level: u8, origin: [u32; 2], aim: [u32; 3]) {
    let mut d = opponents("Varya");
    let _caster = Peer::join_wire(&d.seat, d.enemy);
    let [x, y] = origin.map(f32::from_bits);
    let origin = Position { x, y };
    let coordinates = aim.map(f32::from_bits);
    let (rank, talent, cost) = if level == 10 {
        (5, 20, 375.)
    } else {
        (3, 1, 475.)
    };
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world
            .set_named_talent(
                d.victim,
                Some((
                    "Talent_Varya_TalentA",
                    std::num::NonZeroU8::new(talent).unwrap(),
                )),
                halcyon_data::GameData::builtin(),
            )
            .unwrap();
        let e = &mut r.world.entities;
        e.set_level(d.enemy, level);
        e.set_ability_ranks(d.enemy, [rank, 0, 0]);
        e.set_energy(d.enemy, 475.);
        e.set_position(d.enemy, origin);
        e.set_position(0, Position { x: x + 2., y });
        r.world
            .command(d.victim, Command::MoveTo(Position { x: x + 10., y }))
            .unwrap();
    }
    walk(&mut d, 2);
    {
        let mut r = d.seat.room.lock().unwrap();
        assert_ne!(r.world.entities.position(d.enemy), origin);
        r.world.entities.set_position(d.enemy, origin);
        let team = usize::from(r.world.entities[0].team);
        assert!(r.world.any_ally_within_sight(team as u8, origin));
        r.visible[team].remove(&d.victim);
        let request = RequestPointAbilityBody {
            coordinates,
            selector: 0,
        }
        .encode_padded();
        assert_eq!(r.receive(d.enemy, 0, request.clone()).unwrap(), [request]);
    }
    walk(&mut d, 1);
    let b = batch(&d.seat, 704);
    debit(&b[0], ENEMY, ActorResource::Energy, cost);
    let position = [x, f32::from_bits(ARAL_GROUND), y];
    assert_eq!(
        b[1],
        StopActorBody {
            actor: ENEMY,
            values: position,
            flag: 0
        }
        .encode_padded()
    );
    for (i, selector) in [(2, 0), (5, 1)] {
        assert_eq!(
            b[i],
            Message::ability_point_used(ENEMY, coordinates, selector)
        );
        assert_eq!(b[i + 1], Message::position(wire_id(d.victim), x, y));
    }
    let first = self_grant(Def::Revealed, 30001, 0x4066);
    let watch = self_grant(Def::VaryaSpearWatchForStun, 30003, 0x3c66);
    let grants: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let g = application(m)?;
            if g.target != ENEMY {
                return None;
            }
            assert!(m.is(Opcode::ApplyBuffCompact));
            Some((i, g))
        })
        .collect();
    assert_eq!(
        grants,
        [
            (4, first),
            (7, self_grant(Def::Revealed, 30002, 0x4066)),
            (8, watch)
        ]
    );
    let (_, m) = view(&mut d, path).await;
    // At the brush edge a new seat gets the masked declaration. The existing
    // witness received both reveals before that next visibility sample.
    let brush = level == 4;
    let pos = if brush && path == Reconnect {
        [0x429f51ec, 0x3fe381c2, 0xbf68f5c3]
    } else {
        position.map(f32::to_bits)
    };
    assert_eq!(m.actors[&ENEMY].position.map(f32::to_bits), pos);
    if path == Live || (path == Seek && !brush) {
        enemy_effect(&m, path, first, 7026, 748);
    } else {
        assert!(active(&m, ENEMY, Def::Revealed).is_none());
    }
    if brush && matches!(path, Seek | Reconnect) {
        assert!(active(&m, ENEMY, Def::VaryaSpearWatchForStun).is_none());
    } else {
        enemy_effect(&m, path, watch, 7028, 726);
    }
}

// 2becf48d #7906..7915 and #15279..15291, ff8a37e1 #81233..81244.
async fn brush_edge_spear(path: Route) {
    twin(
        path,
        4,
        [0xc0400064, 0x4116528a],
        [0xc15b3fb4, 0x3d192e1f, 0x4121c34b],
    )
    .await;
}
async fn spear_beyond_reach(path: Route) {
    twin(
        path,
        5,
        [0xc099bd4c, 0x41145ce6],
        [0xc1805836, 0x3b800648, 0x403b696a],
    )
    .await;
}
async fn overdrive_spear(path: Route) {
    twin(
        path,
        10,
        [0x4037b74b, 0x4105f27b],
        [0xc18ad95d, 0x3b77eee0, 0x408cddd8],
    )
    .await;
}

async fn pool_refresh(path: Route) {
    let (mut d, ()) = Duel::with_setup(BlitzBotsSolo, "Catherine", 2., |w| {
        w.select_hero(1, "Lorelai", halcyon_data::GameData::builtin())
            .unwrap();
    });
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(d.enemy, [2; 3]);
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: B,
            target: CastTarget::Point(Position { x: 2., y: 0. }),
        },
    )]);
    walk(&mut d, 30);
    let at = d.tick();
    {
        let mut r = d.seat.room.lock().unwrap();
        let team = usize::from(r.world.entities[0].team);
        assert!(r.visible[team].remove(&d.victim));
        r.visibility_rows[team].remove(&(d.victim, team as u8));
        r.scene_views[0].mirror.set_visible(d.victim, false, at);
    }
    d.seat.step(&[]);
    let water = self_grant(Def::LorelaiWaterSourceEmpowered, 4194878, 0x30cd);
    let power = self_grant(Def::TalentBonusDamageAttackSpeed, 4194840, 0x30cd);
    let speed = self_grant(Def::FlatSpeedBoost, 4194835, 0x30cd);
    let slow = BuffPrefix {
        target: OWNER,
        ..self_grant(Def::Slow, 4194566, 0x30cd)
    };
    // The speed catch-up survives. Only water and power lose their
    // shortened copies when the same tick also delivers the full pulse.
    let grants: Vec<_> = batch(&d.seat, 733)
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let g = application(m)?;
            if g.source != ENEMY {
                return None;
            }
            assert!(m.is(Opcode::ApplyBuffCompact));
            Some((i, g))
        })
        .collect();
    assert_eq!(
        grants,
        [
            (
                0,
                BuffPrefix {
                    duration_bits: 0x2e66,
                    ..speed
                }
            ),
            (3, water),
            (4, slow),
            (5, speed),
            (6, power)
        ]
    );
    let (_, m) = view(&mut d, path).await;
    for (g, wire) in [(speed, 7101), (water, 7102), (power, 7104)] {
        enemy_effect(&m, path, g, wire, 737);
    }
    let (instance, handle) = path.ids(slow.instance, 7103);
    let effect = &m.actors[&OWNER].buffs[&instance];
    assert_eq!(
        (effect.prefix, effect.wire_instance, effect.expires),
        (BuffPrefix { instance, ..slow }, handle, Some(737))
    );
}

async fn corrected_waypoint(path: Route) {
    let mut d = rank_two(CasualAral, "Catherine");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world
            .entities
            .set_position(d.enemy, Position { x: 9., y: 0. });
        // Reconstruct the earlier point leg and its mid-walk correction.
        // By 702 the receiver has reached x=1, while pursuit starts at x=0.
        let m = &mut r.scene_views[0].mirror;
        m.record_move_issued(d.source, Position { x: 1., y: 0. }, None, 4.9, 681);
        m.observe_sent(&Message::position(wire_id(d.source), 0., 0.), 690);
    }
    d.order(Command::Attack(d.victim));
    walk(&mut d, 1);
    let b = batch(&d.seat, 702);
    assert_eq!(
        b[0],
        ServerMoveBody {
            selector: 16,
            values: [9., f32::from_bits(ARAL_GROUND), 0.],
            flag: 1
        }
        .encode_padded()
    );
    let corrections: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 702)
        .flat_map(|(t, b)| {
            b.iter().enumerate().filter_map(move |(i, m)| {
                (m.is(Opcode::MoveToCorrection) && m.body.starts_with(&OWNER.to_be_bytes()))
                    .then_some((*t, i, m.clone()))
            })
        })
        .collect();
    assert_eq!(
        corrections,
        [(
            702,
            1,
            Message::position(wire_id(d.source), f32::from_bits(0x3e6b851e), 0.)
        )]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(
        m.actors[&OWNER].position.map(f32::to_bits),
        [
            if path == Live { 0x3e6b851e } else { 0x3eeb851e },
            ARAL_GROUND,
            0
        ]
    );
}

// Inside 4.2 the visual and simulation overlap. At 4.44 only the native
// contact can publish the burn. Both paths must leave one ranked grant.
async fn fire(path: Route, x: f32, rank: u8) {
    let mut d = rank_two(CasualAral, "Adagio");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world
            .entities
            .set_position(d.enemy, Position { x, y: 0. });
        r.world.entities.set_ability_ranks(0, [rank, 1, 1]);
    }
    self_order(&mut d, A);
    let (after, cost, energy, duration, end, restored) = match rank {
        2 => (14, 135., 0x43b90000, 0x4580, 815, (0x44f3, 815)),
        5 => (17, 180., 0x43a28000, 0x4700, 845, (0x464d, 846)),
        _ => unreachable!(),
    };
    walk(&mut d, after);
    let b = batch(&d.seat, 705);
    debit(&b[0], OWNER, ActorResource::Energy, cost);
    play(&b[1], OWNER, u32::MAX, 0);
    assert_eq!(
        grant_at(b, Def::AdagioArcaneFireSlow, ENEMY, 4194822, 0x3b33),
        4
    );
    let fire = Def::AdagioArcaneFire;
    let grants: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let g = application(m)?;
            (g.definition == fire.as_raw() && g.target == ENEMY).then_some((i, g.instance))
        })
        .collect();
    assert_eq!(grants, [(5, 30003)]);
    assert_eq!(grant_at(b, fire, ENEMY, 30003, duration), 5);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        fire,
        (30003, 7026),
        (duration, end),
        restored,
    );
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}
async fn inner_fire(path: Route) {
    fire(path, 2., 5).await;
}
async fn outer_fire(path: Route) {
    fire(path, 4.44, 2).await;
}
async fn overdrive_outer_fire(path: Route) {
    fire(path, 4.44, 5).await;
}

delivery_routes!(
    brush_edge_spear,
    spear_beyond_reach,
    overdrive_spear,
    pool_refresh,
    corrected_waypoint,
    inner_fire,
    outer_fire,
    overdrive_outer_fire
);
