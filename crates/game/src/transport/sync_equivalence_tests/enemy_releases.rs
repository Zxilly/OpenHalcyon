//! Enemy seat at the end of the approach, immediately before the cast request.
//! Use the original coordinates for the witness and repeat outside team sight.
use super::*;
use crate::transport::micro_trace_tests::Observer as Peer;
use halcyon_protocol::{RequestPointAbilityBody, StopActorBody};
use rank_transitions::{ARAL_GROUND, debit};

struct Release {
    hero: &'static str,
    level: u8,
    rank: u8,
    selector: u8,
    origin: [u32; 2],
    aim: [u32; 3],
    cost: f32,
    energy: u32,
    // Live and seek share the original allocator. Attaching a spectator
    // or rejoining the room can reserve more compact handles.
    handles: [u32; 3],
}

async fn walking(path: Route, case: Release) {
    for distant in [false, true] {
        let mut d = opponents(case.hero);
        let _caster = Peer::join_wire(&d.seat, d.enemy);
        let [x, z] = case.origin.map(f32::from_bits);
        let mut aim = case.aim.map(f32::from_bits);
        // Several capture origins are beside allied structures. Translate
        // the entire cast to the same unobserved patch for the fog control.
        let origin = if distant {
            aim[0] = aim[0] - x - 3.4;
            aim[2] = aim[2] - z + 9.4;
            Position { x: -3.4, y: 9.4 }
        } else {
            Position { x, y: z }
        };
        {
            let mut r = d.seat.room.lock().unwrap();
            let e = &mut r.world.entities;
            e.set_level(d.enemy, case.level);
            let mut ranks = [0; 3];
            ranks[usize::from(case.selector)] = case.rank;
            e.set_ability_ranks(d.enemy, ranks);
            for i in [0, 2, 4] {
                e.set_position(
                    i,
                    if distant {
                        Position { x: 80., y: 4. }
                    } else {
                        Position {
                            x: x + 2.,
                            ..origin
                        }
                    },
                );
            }
            e.set_position(d.enemy, origin);
            r.world
                .command(
                    d.victim,
                    Command::MoveTo(Position {
                        x: origin.x + 10.,
                        ..origin
                    }),
                )
                .unwrap();
        }
        walk(&mut d, 2);
        let (_, mut model) = view(&mut d, path).await;
        let previous = model.actors[&ENEMY].position;
        let start = d.seat.history.len();
        {
            let mut r = d.seat.room.lock().unwrap();
            assert_ne!(r.world.entities.position(d.enemy), origin);
            r.world.entities.set_position(d.enemy, origin);
            let team = r.world.entities[0].team;
            assert_eq!(r.world.any_ally_within_sight(team, origin), !distant);
            if distant || case.hero == "Celeste" {
                assert!(!r.world.visible_index(team, d.enemy));
            }
            r.receive(
                d.enemy,
                0,
                RequestPointAbilityBody {
                    coordinates: aim,
                    selector: case.selector,
                }
                .encode_padded(),
            )
            .unwrap();
        }
        let delay = if case.hero == "Karas" { 5 } else { 1 };
        walk(&mut d, delay);
        let release = 703 + delay as u64;
        let mut chain = vec![];
        for (tick, batch) in &d.seat.history[start..] {
            model.ingest(batch, *tick);
            for (i, m) in batch.iter().enumerate() {
                if m.body.starts_with(&ENEMY.to_be_bytes())
                    && (matches!(
                        m.known_opcode(),
                        Some(
                            Opcode::PlayPointAbility | Opcode::StopActor | Opcode::MoveToCorrection
                        )
                    ) || ResourceChange::read(m)
                        .is_some_and(|r| r.resource() == ActorResource::Energy)
                        || application(m).is_some_and(|g| g.definition == Def::Revealed.as_raw()))
                {
                    assert_eq!(*tick, release);
                    chain.push((i, m));
                }
            }
        }
        assert!(chain.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1));
        let messages: Vec<_> = chain.into_iter().map(|(_, m)| m).collect();
        let actor = &model.actors[&ENEMY];
        assert_eq!(actor.energy.to_bits(), case.energy);
        assert_eq!(
            actor.active_cast,
            Some(WireActiveCast {
                selector: case.selector,
                target: None,
                started_at: release
            })
        );
        let play = Message::ability_point_used(ENEMY, aim, case.selector);
        debit(messages[0], ENEMY, ActorResource::Energy, case.cost);
        if distant {
            assert_eq!(&messages[1..], [&play]);
            assert_eq!(actor.position, previous);
            assert!(active(&model, ENEMY, Def::Revealed).is_none());
            assert!(active(&d.seat.model, ENEMY, Def::Revealed).is_none());
            continue;
        }
        let [_, stop, played, anchor, reveal] = messages.as_slice() else {
            panic!("{messages:?}")
        };
        let position = [x, f32::from_bits(ARAL_GROUND), z];
        assert_eq!(
            **stop,
            StopActorBody {
                actor: ENEMY,
                values: position,
                flag: 0
            }
            .encode_padded()
        );
        assert_eq!(**played, play);
        assert_eq!(**anchor, Message::position(wire_id(d.victim), x, z));
        assert_eq!(actor.position.map(f32::to_bits), position.map(f32::to_bits));
        assert!(reveal.is(Opcode::ApplyBuffCompact));
        let grant = BuffPrefix {
            target: ENEMY,
            source: ENEMY,
            instance: 30001,
            definition: 61,
            duration_bits: 0x4066,
        };
        assert_eq!(application(reveal), Some(grant));
        for client in [&model, &d.seat.model] {
            let seen = active(client, ENEMY, Def::Revealed).unwrap();
            assert_eq!((seen.prefix, seen.expires), (grant, Some(release + 44)));
        }
        let handle = case.handles[match path {
            Live | Seek => 0,
            Observer => 1,
            Reconnect => 2,
        }];
        assert_eq!(
            active(&d.seat.model, ENEMY, Def::Revealed)
                .unwrap()
                .wire_instance,
            handle
        );
    }
}

async fn baptiste_a_5389(path: Route) {
    walking(
        path,
        Release {
            hero: "Baptiste",
            level: 4,
            rank: 2,
            selector: 0,
            origin: [0xbf2aeac2, 0x4084feed],
            aim: [0x40b025e6, 0x3b2963d0, 0x4095dcca],
            cost: 45.0,
            energy: 0x43a38000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn baptiste_a_14475(path: Route) {
    walking(
        path,
        Release {
            hero: "Baptiste",
            level: 6,
            rank: 3,
            selector: 0,
            origin: [0x423f105b, 0x4089509b],
            aim: [0x4258b17e, 0xb4986220, 0x404d215e],
            cost: 50.0,
            energy: 0x43a10000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn celeste_a_5038(path: Route) {
    walking(
        path,
        Release {
            hero: "Celeste",
            level: 4,
            rank: 3,
            selector: 0,
            origin: [0xc0586495, 0x4116f763],
            aim: [0x402b17c6, 0x3c2237e4, 0x40bd827f],
            cost: 40.0,
            energy: 0x43da0000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn karas_b_22313(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 6,
            rank: 3,
            selector: 1,
            origin: [0xc06a0d18, 0x41029781],
            aim: [0xbfc51622, 0x3b01bc30, 0x3fe3ab7c],
            cost: 80.0,
            energy: 0x439d8000,
            handles: [7027, 7028, 7028],
        },
    )
    .await;
}

async fn karas_b_25240(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 7,
            rank: 3,
            selector: 1,
            origin: [0xc09e8c31, 0x3ff9611b],
            aim: [0xc12fd21d, 0xb4cd99e8, 0x40131a3f],
            cost: 80.0,
            energy: 0x439d8000,
            handles: [7027, 7028, 7028],
        },
    )
    .await;
}

async fn karas_b_40737(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 8,
            rank: 5,
            selector: 1,
            origin: [0xc15f4ab2, 0xbf36a001],
            aim: [0xc1130c95, 0xb505fc28, 0x4051c73d],
            cost: 100.0,
            energy: 0x43938000,
            handles: [7027, 7028, 7028],
        },
    )
    .await;
}

async fn karas_b_49519(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 10,
            rank: 5,
            selector: 1,
            origin: [0xc1228434, 0x408830af],
            aim: [0xc16a8695, 0xb4521160, 0x408f2d5c],
            cost: 100.0,
            energy: 0x43938000,
            handles: [7027, 7028, 7028],
        },
    )
    .await;
}

async fn karas_b_59955(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 11,
            rank: 5,
            selector: 1,
            origin: [0xc1f1eb46, 0x40441b8d],
            aim: [0xc20e8911, 0x34c7ad20, 0x408c8f9c],
            cost: 100.0,
            energy: 0x43938000,
            handles: [7029, 7030, 7031],
        },
    )
    .await;
}

async fn karas_b_76777(path: Route) {
    walking(
        path,
        Release {
            hero: "Karas",
            level: 12,
            rank: 5,
            selector: 1,
            origin: [0xc2401370, 0x409daf82],
            aim: [0xc25a03b0, 0x3c45c79a, 0x4084dbd2],
            cost: 100.0,
            energy: 0x43938000,
            handles: [7029, 7030, 7030],
        },
    )
    .await;
}

async fn magnus_a_6350(path: Route) {
    walking(
        path,
        Release {
            hero: "Magnus",
            level: 4,
            rank: 2,
            selector: 0,
            origin: [0x411c5351, 0x411d45b7],
            aim: [0x41975b96, 0x3b43cdc0, 0x40bd570a],
            cost: 45.0,
            energy: 0x43d78000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn magnus_a_9529(path: Route) {
    walking(
        path,
        Release {
            hero: "Magnus",
            level: 5,
            rank: 3,
            selector: 0,
            origin: [0x3fb083aa, 0x411cf23c],
            aim: [0x4130688d, 0x3ba55c30, 0x40e59190],
            cost: 50.0,
            energy: 0x43d50000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn magnus_b_4569(path: Route) {
    walking(
        path,
        Release {
            hero: "Magnus",
            level: 4,
            rank: 2,
            selector: 1,
            origin: [0x40739be6, 0x3fa1636b],
            aim: [0x4124a334, 0x34c5c7e0, 0x40cbf00d],
            cost: 70.0,
            energy: 0x43cb0000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

async fn magnus_b_10095(path: Route) {
    walking(
        path,
        Release {
            hero: "Magnus",
            level: 5,
            rank: 2,
            selector: 1,
            origin: [0x41237178, 0x4104414f],
            aim: [0x41883ac8, 0x3b6602e0, 0x3fb42338],
            cost: 70.0,
            energy: 0x43cb0000,
            handles: [7026, 7027, 7026],
        },
    )
    .await;
}

delivery_routes!(
    baptiste_a_5389,
    baptiste_a_14475,
    celeste_a_5038,
    karas_b_22313,
    karas_b_25240,
    karas_b_40737,
    karas_b_49519,
    karas_b_59955,
    karas_b_76777,
    magnus_a_6350,
    magnus_a_9529,
    magnus_b_4569,
    magnus_b_10095
);
