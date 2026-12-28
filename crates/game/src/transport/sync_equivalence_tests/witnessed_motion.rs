//! ARAL releases, visibility transitions and lane movement at a delivery cut.
use super::*;
use crate::replication::{mirror::ClientActorMirror, slots::point_move};
use halcyon_protocol::{ActorDeadBody, DestroyEntityBody, PositionBody, StopActorBody};
use rank_delivery::rank_two;
use rank_transitions::{ARAL_GROUND, debit, place, self_order};

struct WalkingCast {
    trace: &'static str,
    cost: f32,
    selector: u8,
    aim: [u32; 3],
    origin: [u32; 2],
    wire: u32,
    seek_bits: u16,
    end: u64,
}

async fn moving(path: Route, case: WalkingCast) {
    // Chakram stops early on the owning seat. Its teammate sees the stop
    // in the payment batch, as in the other two retail releases.
    let (seat, witness) = crate::transport::micro_trace_tests::witnessed_cast(case.trace);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let plays: Vec<_> = witness
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::PlayPointAbility))
        .collect();
    assert_eq!(plays.len(), 1);
    let i = plays[0].0;
    let [debit_msg, stop, play, anchor, grant] = &witness[i - 2..=i + 2] else {
        unreachable!()
    };
    let idris = case.selector == 3;
    debit(
        debit_msg,
        OWNER,
        if idris {
            ActorResource::SecondaryResource
        } else {
            ActorResource::Energy
        },
        case.cost,
    );
    assert_eq!(
        witness.iter().filter(|m| m.is(Opcode::StopActor)).count(),
        1
    );
    assert!(stop.is(Opcode::StopActor));
    let stopped = StopActorBody::read_exact_or_padded(&stop.body).unwrap();
    let [x, z] = case.origin;
    assert_eq!(
        (
            stopped.actor,
            stopped.values.map(f32::to_bits),
            stopped.flag
        ),
        (OWNER, [x, ARAL_GROUND, z], 0)
    );
    point_play(play, case.selector, case.aim);
    assert_eq!(
        *anchor,
        Message::position(wire_id(d.source), f32::from_bits(x), f32::from_bits(z))
    );
    assert!(grant.is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(grant, Def::Revealed, OWNER, OWNER, 2.2),
        case.wire
    );
    let (b, m) = view(&mut d, path).await;
    if path != Live {
        assert!(
            !b.iter()
                .any(|m| m.is(Opcode::PlayPointAbility) || m.is(Opcode::StopActor))
        );
        assert!(
            !b.iter()
                .filter_map(ResourceChange::read)
                .any(|r| r.actor == OWNER && r.set_mode == 0 && r.value < 0.)
        );
    }
    let actor = &m.actors[&OWNER];
    let pos = if case.selector == 1 && path != Live {
        [0xc0a92819, ARAL_GROUND, 0x40f5a8e4]
    } else {
        [x, ARAL_GROUND, z]
    };
    assert_eq!(actor.position.map(f32::to_bits), pos);
    assert_eq!(actor.dashing, case.selector == 1 && path == Live);
    if matches!(path, Live | Seek) {
        timed(
            &m,
            path,
            OWNER,
            Def::Revealed,
            (if idris { 2084 } else { 30000 }, case.wire),
            (0x4066, case.end),
            (case.seek_bits, case.end),
        );
    } else {
        assert!(active(&m, OWNER, Def::Revealed).is_none());
    }
}

async fn winter_spire_three(path: Route) {
    moving(
        path,
        WalkingCast {
            trace: "aral_reim_walking_a_4723",
            cost: 40.,
            selector: 0,
            aim: [0xbfaa645f, 0x3c89c1da, 0x40d41a0b],
            origin: [0x408a40a8, 0x410a496f],
            wire: 7059,
            seek_bits: 0x3d32,
            end: 51,
        },
    )
    .await;
}
async fn winter_spire_four(path: Route) {
    moving(
        path,
        WalkingCast {
            trace: "aral_reim_walking_a_23061",
            cost: 45.,
            selector: 0,
            aim: [0x42028b50, 0x3c26e4ec, 0x408b2329],
            origin: [0x4215e5ce, 0x40fb4143],
            wire: 7059,
            seek_bits: 0x3d32,
            end: 52,
        },
    )
    .await;
}
async fn winter_spire_five(path: Route) {
    moving(
        path,
        WalkingCast {
            trace: "aral_reim_walking_a_38867",
            cost: 50.,
            selector: 0,
            aim: [0x42395f07, 0x3c1e6ab0, 0x40dd2960],
            origin: [0x4257db2d, 0x40c18321],
            wire: 7063,
            seek_bits: 0x3d32,
            end: 53,
        },
    )
    .await;
}
async fn chakram_stop(path: Route) {
    moving(
        path,
        WalkingCast {
            trace: "aral_idris_walking_b_7104",
            cost: 30.,
            selector: 3,
            aim: [0x40f58d83, 0x3a833ea0, 0x40b99ba4],
            origin: [0xbe7cf8f6, 0x40665a7d],
            wire: 2084,
            seek_bits: 0x3d99,
            end: 53,
        },
    )
    .await;
}
async fn kick_stop(path: Route) {
    moving(
        path,
        WalkingCast {
            trace: "aral_amael_walking_b_8987",
            cost: 50.,
            selector: 1,
            aim: [0xc0be2ee0, 0xb4bdea34, 0x40e08de7],
            origin: [0xc123a031, 0x402df151],
            wire: 7055,
            seek_bits: 0x3cff,
            end: 48,
        },
    )
    .await;
}

struct Recast {
    def: Def,
    id: u32,
    wire: u32,
    // Original, keyframe and freshly encoded durations round differently.
    clocks: [(u16, Option<u64>); 3],
}
async fn return_to_sight(
    path: Route,
    hero: &str,
    slot: AbilitySlot,
    selector: u8,
    cost: f32,
    grants: &[Recast],
) {
    let mut d = opponents(hero);
    hide(&mut d);
    assert!(batch(&d.seat, 702).contains(&Message::actor_visibility(ENEMY, 1, 1, [0, 0])));
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot,
            target: CastTarget::SelfCast,
        },
    )]);
    walk(&mut d, 2);
    let b = batch(&d.seat, 703);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayTargetAbility))
        .unwrap();
    debit(&b[i - 1], ENEMY, ActorResource::Energy, cost);
    play(&b[i], ENEMY, u32::MAX, selector);
    for g in grants {
        assert!(active(&d.seat.model, ENEMY, g.def).is_none());
    }
    place(&d, 1, -18.);
    walk(&mut d, 2);
    let b = batch(&d.seat, 706).to_vec();
    let reveal = Message::actor_visibility(ENEMY, 1, 1, [5, 0]);
    let i = b.iter().position(|m| *m == reveal).unwrap();
    let (_, m) = view(&mut d, path).await;
    for (n, g) in grants.iter().enumerate() {
        let p = &b[i + 1 + n];
        let extended = matches!(g.def, Def::VaryaBChargingFx | Def::VaryaBControl);
        let extras = extended.then_some(BuffExtras {
            stacks: 1,
            words: [(703.0f32 / TICK_HZ as f32).to_bits(), 0, 0, 0],
        });
        assert!(p.is(if extended {
            Opcode::ApplyBuffExtended
        } else {
            Opcode::ApplyBuffCompact
        }));
        let Fields::BuffApplication(grant) = p.fields().unwrap() else {
            unreachable!()
        };
        assert_eq!(grant.extras, extras);
        assert_eq!(
            application(p),
            Some(BuffPrefix {
                target: ENEMY,
                source: ENEMY,
                instance: g.id,
                definition: g.def.as_raw(),
                duration_bits: g.clocks[0].0
            })
        );
        let restored = active(&m, ENEMY, g.def).unwrap();
        assert_eq!(
            (restored.prefix.instance, restored.wire_instance),
            path.ids(g.id, g.wire)
        );
        assert_eq!((restored.prefix.source, restored.extras), (ENEMY, extras));
        assert_eq!(
            (restored.prefix.duration_bits, restored.expires),
            g.clocks[match path {
                Live => 0,
                Seek => 1,
                _ => 2,
            }]
        );
    }
}

async fn arc_recursion_recast(path: Route) {
    let window = [
        (0x41b3, Some(763)),
        (0x4199, Some(763)),
        (0x419a, Some(764)),
    ];
    let button = [(0xbc00, None); 3];
    return_to_sight(
        path,
        "Varya",
        B,
        4,
        200.,
        &[
            Recast {
                def: Def::VaryaBControl,
                id: 30002,
                wire: 7027,
                clocks: window,
            },
            Recast {
                def: Def::VaryaBComboASwapInIcon,
                id: 30005,
                wire: 7028,
                clocks: button,
            },
            Recast {
                def: Def::VaryaBChargingFx,
                id: 30003,
                wire: 7029,
                clocks: [
                    (0x3b9a, Some(726)),
                    (0x3b34, Some(726)),
                    (0x3b33, Some(725)),
                ],
            },
            Recast {
                def: Def::VaryaBComboAPressable,
                id: 30006,
                wire: 7030,
                clocks: button,
            },
            Recast {
                def: Def::VaryaBMoveAvailable,
                id: 30004,
                wire: 7031,
                clocks: window,
            },
        ],
    )
    .await;
}

async fn rally_dash_recast(path: Route) {
    return_to_sight(
        path,
        "Inara",
        C,
        2,
        100.,
        &[Recast {
            def: Def::InaraCHasDashAvailable,
            id: 30002,
            wire: 7029,
            clocks: [
                (0x48ed, Some(904)),
                (0x48e7, Some(904)),
                (0x48e6, Some(903)),
            ],
        }],
    )
    .await;
}

#[tokio::test]
async fn pack_cleanup() {
    let mut d = opponents("Fortress");
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: C,
            target: CastTarget::SelfCast,
        },
    )]);
    walk(&mut d, 2);
    let wolves: Vec<_> = batch(&d.seat, 702)
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .filter(|s| s.template == 284)
        .map(|s| (s.actor, s.slot, s.hp))
        .collect();
    assert_eq!(
        wolves,
        [(2084, 22, 1200.), (2085, 23, 1200.), (2086, 24, 1200.)]
    );
    for id in 585..=587 {
        let index = d
            .seat
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .gameplay_index(id)
            .unwrap();
        place(&d, index, 60.);
    }
    walk(&mut d, 3);
    assert!(batch(&d.seat, 705).contains(&Message::actor_visibility(2084, 1, 1, [0, 0])));
    let death = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(585, 100000.);
    publish(&mut d.seat, death);
    walk(&mut d, 82);
    let cleanup: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| {
                    m.body.starts_with(&2084u32.to_be_bytes())
                        && matches!(
                            m.known_opcode(),
                            Some(
                                Opcode::ActorDeath
                                    | Opcode::HealthImpact
                                    | Opcode::ActorDead
                                    | Opcode::DestroyEntity
                            )
                        )
                })
                .map(|m| (*t, m.clone()))
        })
        .collect();
    assert_eq!(
        cleanup,
        [
            (784, ActorDeadBody { actor: 2084 }.encode_padded()),
            (784, DestroyEntityBody { actor: 2084 }.encode_padded())
        ]
    );
    for (_, m) in openings(&mut d).await {
        assert!(!m.actors.contains_key(&2084));
    }
}

#[tokio::test]
async fn rally_pursuit() {
    let mut d = rank_two(CasualAral, "Inara");
    self_order(&mut d, C);
    walk(&mut d, 5);
    place(&d, d.enemy, 8.);
    d.order(Command::MoveTo(Position { x: 5., y: 0. }));
    walk(&mut d, 2);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 3);
    let corrections: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 708)
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::MoveToCorrection))
                .map(|m| PositionBody::read_body(&m.body).unwrap())
                .filter(|p| p.actor == OWNER)
                .map(|p| (*t, p.x.to_bits(), p.y.to_bits()))
        })
        .collect();
    assert_eq!(corrections, [(711, 0x3fb2999a, 0)]);
    grant_at(
        batch(&d.seat, 712),
        Def::InaraCSpeedBoost,
        OWNER,
        30010,
        0x4800,
    );
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            OWNER,
            Def::InaraCSpeedBoost,
            (30010, 7036),
            (0x4800, 872),
            (0x47e6, 872),
        );
        assert_eq!(
            m.actors[&OWNER].position,
            [
                if path == Live { 1.3953125 } else { 2.4429688 },
                f32::from_bits(ARAL_GROUND),
                0.
            ]
        );
    }
}
async fn lane_return(path: Route) {
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        BlitzBotsSolo.as_str(),
        Some(["Lance", "Baptiste", "Ardan", "Lance", "Lyra", "Ringo"]),
        None,
        Some(FIRST_SEED),
    );
    {
        let mut r = room.lock().unwrap();
        for i in heroes(&r).collect::<Vec<_>>() {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position::default());
        r.world.entities.set_position(1, Position { x: 2., y: 0. });
    }
    let mut d = Duel {
        seat: Client::from_room(BlitzBotsSolo, rooms, room),
        source: 1,
        victim: 2,
        enemy: 1,
    };
    walk(&mut d, 479);
    let actor = 2085;
    let from = Position {
        x: 4.763787,
        y: 4.663136,
    };
    let route = Position { x: 1.5, y: 1.5 };
    let step = Position {
        x: 4.63453,
        y: 4.5378656,
    };
    let movement = {
        let r = d.seat.room.lock().unwrap();
        let w = &r.world;
        let unit = w.entities.view(w.entities.gameplay_index(586).unwrap());
        assert_eq!(
            (
                unit.walk_origin(w.tick),
                unit.walked_goal(w.tick),
                unit.position()
            ),
            (Some(from), Some(route), step)
        );
        // A short pursuit left the latest published point between the
        // current origin and this tick's completed walk, outside the goal cell.
        let mut mirror = ClientActorMirror::default();
        let (spawn, slot) = d
            .seat
            .history
            .iter()
            .flat_map(|(_, b)| b)
            .filter(|m| m.is(Opcode::EntitySpawn))
            .find_map(|m| {
                let entity = EntitySpawnBody::read_padded(&m.body).unwrap().0;
                (entity.actor == u32::from(actor)).then_some((m, entity.slot))
            })
            .unwrap();
        mirror.observe_declaration(spawn, w.tick - 1, true);
        let previous = Position { x: 4.75, y: 4.65 };
        let mut prior = vec![
            point_move::destination(slot, previous),
            Message::position(actor, previous.x, previous.y),
        ];
        mirror.anchor_blitz_settling_steps(w, &mut prior);
        let order = point_move::destination(slot, route);
        let mut movement = vec![order.clone(), Message::position(actor, from.x, from.y)];
        mirror.anchor_blitz_settling_steps(w, &mut movement);
        assert_eq!(movement, [order, Message::position(actor, step.x, step.y)]);
        movement
    };
    let (_, mut m) = view(&mut d, path).await;
    let before = if matches!(path, Live | Observer) {
        from
    } else {
        step
    };
    let a = &m.actors[&u32::from(actor)];
    assert_eq!(
        (a.position[0], a.position[2], a.fixed_at),
        (before.x, before.y, 479)
    );
    m.ingest(&movement, 479);
    let a = &m.actors[&u32::from(actor)];
    assert_eq!(
        (a.position[0], a.position[2], a.fixed_at),
        (step.x, step.y, 479)
    );
}

delivery_routes!(
    winter_spire_three,
    winter_spire_four,
    winter_spire_five,
    chakram_stop,
    kick_stop,
    arc_recursion_recast,
    rally_dash_recast,
    lane_return
);
