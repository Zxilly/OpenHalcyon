//! Start one cast at the admission boundary after installing each handler.
//! Check every owner play, energy change (including regeneration) and cooldown
//! in delivery order, as well as the active cast retained by the handler.
use super::*;
use halcyon_protocol::{CooldownMode, ModifyCooldownBody};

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

delivery_routes!(
    baron_b_limit,
    koshka_a_limit,
    adagio_b_limit,
    lyra_c_limit,
    samuel_b_limit
);
