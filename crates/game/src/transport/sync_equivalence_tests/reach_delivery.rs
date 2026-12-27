//! Start one cast at the admission boundary after installing each handler.
//! Check every owner play, energy change (including regeneration) and cooldown
//! in delivery order, as well as the active cast retained by the handler.
use super::*;
use halcyon_protocol::{CooldownMode, ModifyCooldownBody};
use rank_transitions::ARAL_GROUND;

#[derive(Clone, Copy)]
enum Aim {
    Point,
    Enemy,
    Ally,
}

struct Boundary {
    hero: &'static str,
    queue: KnownQueue,
    slot: AbilitySlot,
    aim: Aim,
    range: f32,
    cost: f32,
    release: u64,
    energy: u32,
}

fn energy(bits: u32, set_mode: u8) -> Message {
    ResourceChange {
        actor: OWNER,
        index: ActorResource::Energy.raw(),
        value: f32::from_bits(bits),
        set_mode,
        flags: [1, 0],
    }
    .message()
}

fn timer(key: u32, bits: u32) -> Message {
    ModifyCooldownBody::from_mode(OWNER, key, f32::from_bits(bits), CooldownMode::Set)
        .encode_padded()
}

fn point_at(x: f32, height: u32, selector: u8) -> Message {
    Message::ability_point_used(OWNER, [x, f32::from_bits(height), 0.], selector)
}

async fn boundary(path: Route, case: Boundary, expected: &[(u64, Message)]) {
    let mut d = rank_delivery::rank_two(case.queue, case.hero);
    let (_, mut handler) = view(&mut d, path).await;
    let start = d.seat.history.len();
    {
        let mut room = d.seat.room.lock().unwrap();
        let world = &mut room.world;
        let slot = case.slot;
        assert_eq!(world.effective_cast_range(d.source, slot), Some(case.range));
        // Check the rank-one side of the two increasing rank-two curves.
        if let Some(shorter) = match (case.hero, slot) {
            ("Lyra", C) => Some(10.),
            ("Samuel", B) => Some(14.),
            _ => None,
        } {
            world.entities.set_ability_ranks(0, [1; 3]);
            assert_eq!(world.effective_cast_range(d.source, slot), Some(shorter));
            assert_eq!(
                world.preview_cast(
                    d.source,
                    slot,
                    CastTarget::Point(Position {
                        x: case.range,
                        y: 0.
                    })
                ),
                Err("cast out of range")
            );
            world.entities.set_ability_ranks(0, [2; 3]);
        }
        // Center targets have a 0.75 allowance. The legacy Winter Spire
        // policy takes the point itself as its endpoint.
        let limit = case.range + if case.hero == "Reim" { 0. } else { 0.75 };
        let index = if matches!(case.aim, Aim::Ally) {
            2
        } else {
            d.enemy
        };
        for distance in [case.range + 1., limit] {
            let p = Position { x: distance, y: 0. };
            world.entities.set_position(index, p);
            let target = match case.aim {
                Aim::Point => CastTarget::Point(p),
                Aim::Ally | Aim::Enemy => CastTarget::Entity(world.entities[index].id),
            };
            let order = Command::Cast { slot, target };
            let preview = world.preview_cast(d.source, slot, target);
            if distance > limit {
                assert_eq!(preview, Err("cast out of range"));
                assert_eq!(world.command(d.source, order), Err("cast out of range"));
            } else {
                let plan = preview.unwrap();
                assert_eq!(
                    (
                        plan.slot,
                        plan.target,
                        plan.rank,
                        plan.cost.to_bits(),
                        plan.release_tick
                    ),
                    (slot, target, 2, case.cost.to_bits(), case.release)
                );
                world.command(d.source, order).unwrap();
            }
        }
    }
    walk(&mut d, 25);
    let mut actual = vec![];
    for (tick, batch) in &d.seat.history[start..] {
        handler.ingest(batch, *tick);
        for m in batch {
            if m.body.starts_with(&OWNER.to_be_bytes())
                && (matches!(
                    m.known_opcode(),
                    Some(
                        Opcode::PlayPointAbility
                            | Opcode::PlayTargetAbility
                            | Opcode::ModifyCooldown
                    )
                ) || ResourceChange::read(m)
                    .is_some_and(|r| r.resource() == ActorResource::Energy))
            {
                actual.push((*tick, m.clone()));
            }
        }
    }
    assert_eq!(actual, expected);
    let (tick, play) = expected
        .iter()
        .find(|(_, m)| m.is(Opcode::PlayTargetAbility) || m.is(Opcode::PlayPointAbility))
        .unwrap();
    let (selector, target) = if play.is(Opcode::PlayTargetAbility) {
        let body = halcyon_protocol::PlayTargetAbilityBody::read_body(&play.body).unwrap();
        (body.selector, Some(body.target))
    } else {
        (
            halcyon_protocol::PlayPointAbilityBody::read_body(&play.body)
                .unwrap()
                .selector,
            None,
        )
    };
    for model in [&handler, &d.seat.model] {
        let actor = &model.actors[&OWNER];
        assert_eq!(
            actor.active_cast,
            Some(WireActiveCast {
                selector,
                target,
                started_at: *tick
            })
        );
        assert_eq!(actor.energy.to_bits(), case.energy);
    }
}

async fn baron_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Baron",
            queue: SoloBots,
            slot: B,
            aim: Aim::Point,
            range: 10.0,
            cost: 140.0,
            release: 713,
            energy: 0x433bab85,
        },
        &[
            (702, energy(0xc30c0000, 0)),
            (702, point_at(10.75, 0, 2)),
            (713, timer(0x855ebf2f, 0x41980000)),
            (720, energy(0x40f570a4, 0)),
        ],
    )
    .await;
}

async fn koshka_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Koshka",
            queue: CasualAral,
            slot: A,
            aim: Aim::Enemy,
            range: 8.0,
            cost: 35.0,
            release: 701,
            energy: 0x43ae61fc,
        },
        &[
            (702, energy(0xc20c0000, 0)),
            (702, Message::ability_target_used(OWNER, 1501, 0)),
            (720, energy(0x40987efa, 0)),
        ],
    )
    .await;
}

async fn koshka_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Koshka",
            queue: BlitzBotsSolo,
            slot: C,
            aim: Aim::Enemy,
            range: 6.0,
            cost: 150.0,
            release: 701,
            energy: 0x43c750a4,
        },
        &[
            (702, Message::ability_target_used(OWNER, 1501, 2)),
            (702, timer(0x6a863145, 0x42820000)),
            (702, energy(0x43c50000, 1)),
            (720, energy(0x40942900, 0)),
        ],
    )
    .await;
}

async fn ringo_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Ringo",
            queue: SoloBots,
            slot: A,
            aim: Aim::Enemy,
            range: 8.0,
            cost: 45.0,
            release: 705,
            energy: 0x42f06666,
        },
        &[
            (702, energy(0xc2340000, 0)),
            (702, Message::ability_target_used(OWNER, 1505, 0)),
            (705, timer(0xc8d51d33, 0x41080000)),
            (720, energy(0x400ccccd, 0)),
        ],
    )
    .await;
}

async fn ringo_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Ringo",
            queue: SoloBotsFold,
            slot: C,
            aim: Aim::Enemy,
            range: 13.0,
            cost: 115.0,
            release: 723,
            energy: 0x42400000,
        },
        &[
            (702, Message::ability_target_used(OWNER, 1501, 2)),
            (723, timer(0xcad52059, 0x42a00000)),
            (723, energy(0x42400000, 1)),
        ],
    )
    .await;
}

async fn silvernail_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Silvernail",
            queue: CasualAral,
            slot: A,
            aim: Aim::Point,
            range: 8.5,
            cost: 35.0,
            release: 701,
            energy: 0x438d9e98,
        },
        &[
            (702, energy(0xc20c0000, 0)),
            (702, point_at(9.25, ARAL_GROUND, 2)),
            (720, energy(0x4087a5e3, 0)),
        ],
    )
    .await;
}

async fn silvernail_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Silvernail",
            queue: BlitzBotsSolo,
            slot: B,
            aim: Aim::Point,
            range: 9.0,
            cost: 45.0,
            release: 704,
            energy: 0x43e53852,
        },
        &[
            (702, point_at(9.75, FLOOR, 3)),
            (704, timer(0x6070e652, 0x40f00000)),
            (704, energy(0x43e30000, 1)),
            (720, energy(0x408e1480, 0)),
        ],
    )
    .await;
}

async fn adagio_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Adagio",
            queue: SoloBots,
            slot: A,
            aim: Aim::Ally,
            range: 7.5,
            cost: 135.0,
            release: 701,
            energy: 0x4386547b,
        },
        &[
            (702, energy(0xc3070000, 0)),
            (702, Message::ability_target_used(OWNER, 1502, 0)),
            (702, timer(0xdd767e13, 0x41300000)),
            (720, energy(0x406a3d71, 0)),
        ],
    )
    .await;
}

async fn adagio_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Adagio",
            queue: SoloBotsFold,
            slot: B,
            aim: Aim::Ally,
            range: 7.5,
            cost: 130.0,
            release: 701,
            energy: 0x4388d47b,
        },
        &[
            (702, Message::ability_target_used(OWNER, 1502, 1)),
            (702, timer(0xde767fa6, 0x41100000)),
            (702, energy(0x43870000, 1)),
            (720, energy(0x406a3d80, 0)),
        ],
    )
    .await;
}

async fn ardan_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Ardan",
            queue: CasualAral,
            slot: A,
            aim: Aim::Ally,
            range: 7.0,
            cost: 0.0,
            release: 701,
            energy: 0x0,
        },
        &[(702, Message::ability_target_used(OWNER, 1502, 0))],
    )
    .await;
}

async fn ardan_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Ardan",
            queue: SoloBots,
            slot: C,
            aim: Aim::Point,
            range: 8.0,
            cost: 0.0,
            release: 701,
            energy: 0x0,
        },
        &[
            (702, point_at(8.75, 0, 2)),
            (702, timer(0xd775fc96, 0x42d20000)),
            (724, timer(0xd875fe29, 0x00000000)),
        ],
    )
    .await;
}

async fn flicker_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Flicker",
            queue: SoloBots,
            slot: A,
            aim: Aim::Point,
            range: 8.0,
            cost: 40.0,
            release: 707,
            energy: 0x4380f852,
        },
        &[
            (702, energy(0xc2200000, 0)),
            (702, point_at(8.75, 0, 0)),
            (707, timer(0x2c5dd12e, 0x40b00000)),
            (720, energy(0x403c28f6, 0)),
        ],
    )
    .await;
}

async fn fortress_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Fortress",
            queue: SoloBotsFold,
            slot: A,
            aim: Aim::Enemy,
            range: 7.0,
            cost: 45.0,
            release: 701,
            energy: 0x4380c7ae,
        },
        &[
            (702, Message::ability_target_used(OWNER, 1501, 0)),
            (702, timer(0xd800987e, 0x41180000)),
            (702, energy(0x437f0000, 1)),
            (720, energy(0x4023d700, 0)),
        ],
    )
    .await;
}

async fn grace_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Grace",
            queue: CasualAral,
            slot: A,
            aim: Aim::Enemy,
            range: 7.0,
            cost: 60.0,
            release: 701,
            energy: 0x439ee571,
        },
        &[
            (702, energy(0xc2700000, 0)),
            (702, Message::ability_target_used(OWNER, 1501, 0)),
            (720, energy(0x40995c29, 0)),
        ],
    )
    .await;
}

async fn lorelai_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Lorelai",
            queue: BlitzBotsSolo,
            slot: A,
            aim: Aim::Point,
            range: 8.0,
            cost: 70.0,
            release: 709,
            energy: 0x4405d3d7,
        },
        &[
            (709, point_at(8.75, FLOOR, 0)),
            (709, timer(0x70760f00, 0x41380000)),
            (709, energy(0x44048000, 1)),
            (720, energy(0x40a9eb80, 0)),
        ],
    )
    .await;
}

async fn lyra_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Lyra",
            queue: SoloBots,
            slot: A,
            aim: Aim::Point,
            range: 10.0,
            cost: 100.0,
            release: 705,
            energy: 0x43172666,
        },
        &[
            (705, energy(0xc2c80000, 0)),
            (705, point_at(10.75, 0, 0)),
            (720, energy(0x4049999a, 0)),
        ],
    )
    .await;
}

async fn lyra_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Lyra",
            queue: SoloBots,
            slot: C,
            aim: Aim::Point,
            range: 20.0,
            cost: 175.0,
            release: 707,
            energy: 0x42984ccd,
        },
        &[
            (707, energy(0xc32f0000, 0)),
            (707, point_at(20.75, 0, 3)),
            (707, timer(0x569c2b10, 0x42a00000)),
            (720, energy(0x4049999a, 0)),
        ],
    )
    .await;
}

async fn celeste_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Celeste",
            queue: BlitzBotsSolo,
            slot: A,
            aim: Aim::Point,
            range: 7.0,
            cost: 35.0,
            release: 701,
            energy: 0x44178d71,
        },
        &[
            (702, point_at(7.75, FLOOR, 0)),
            (702, timer(0x5bfabeaf, 0x40266666)),
            (702, energy(0x44164000, 1)),
            (702, timer(0xd60c580b, 0x3e97a8a5)),
            (720, energy(0x40a6b880, 0)),
        ],
    )
    .await;
}

async fn samuel_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Samuel",
            queue: SoloBots,
            slot: B,
            aim: Aim::Point,
            range: 18.0,
            cost: 160.0,
            release: 709,
            energy: 0x4305f333,
        },
        &[
            (702, energy(0xc3200000, 0)),
            (702, point_at(18.75, 0, 3)),
            (709, timer(0x7e077a24, 0x41d00000)),
            (720, energy(0x407ccccd, 0)),
        ],
    )
    .await;
}

async fn warhawk_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Warhawk",
            queue: SoloBotsFold,
            slot: B,
            aim: Aim::Point,
            range: 9.0,
            cost: 45.0,
            release: 701,
            energy: 0x433c828f,
        },
        &[
            (702, point_at(9.75, FLOOR, 1)),
            (702, timer(0xd5b6dade, 0x41980000)),
            (702, energy(0x43390000, 1)),
            (720, energy(0x4060a3c0, 0)),
        ],
    )
    .await;
}

async fn warhawk_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Warhawk",
            queue: CasualAral,
            slot: C,
            aim: Aim::Point,
            range: 18.0,
            cost: 125.0,
            release: 706,
            energy: 0x432aab85,
        },
        &[
            (706, energy(0xc2fa0000, 0)),
            (706, point_at(18.75, ARAL_GROUND, 2)),
            (720, energy(0x40b570a3, 0)),
        ],
    )
    .await;
}

async fn reim_a_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Reim",
            queue: CasualAral,
            slot: A,
            aim: Aim::Point,
            range: 6.0,
            cost: 35.0,
            release: 703,
            energy: 0x43800800,
        },
        &[
            (703, energy(0xc20c0000, 0)),
            (703, point_at(6.0, ARAL_GROUND, 0)),
            (720, energy(0x40a20000, 0)),
        ],
    )
    .await;
}

async fn shin_b_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Shin",
            queue: BlitzBotsSolo,
            slot: B,
            aim: Aim::Point,
            range: 6.0,
            cost: 65.0,
            release: 701,
            energy: 0x43da8666,
        },
        &[
            (702, point_at(6.75, FLOOR, 1)),
            (702, timer(0x37787ec1, 0x40f00000)),
            (702, energy(0x43d78000, 1)),
            (720, energy(0x40c19980, 0)),
        ],
    )
    .await;
}

async fn shin_c_limit(path: Route) {
    boundary(
        path,
        Boundary {
            hero: "Shin",
            queue: SoloBots,
            slot: C,
            aim: Aim::Point,
            range: 7.0,
            cost: 120.0,
            release: 701,
            energy: 0x434bf852,
        },
        &[
            (702, energy(0xc2f00000, 0)),
            (702, point_at(7.75, 0, 2)),
            (702, timer(0x36787d2e, 0x42480000)),
            (720, energy(0x407e147b, 0)),
        ],
    )
    .await;
}

delivery_routes!(
    baron_b_limit,
    koshka_a_limit,
    koshka_c_limit,
    ringo_a_limit,
    ringo_c_limit,
    silvernail_a_limit,
    silvernail_b_limit,
    adagio_a_limit,
    adagio_b_limit,
    ardan_a_limit,
    ardan_c_limit,
    flicker_a_limit,
    fortress_a_limit,
    grace_a_limit,
    lorelai_a_limit,
    lyra_a_limit,
    lyra_c_limit,
    celeste_a_limit,
    samuel_b_limit,
    warhawk_b_limit,
    warhawk_c_limit,
    reim_a_limit,
    shin_b_limit,
    shin_c_limit
);
