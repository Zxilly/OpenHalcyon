//! At five units, the rank-two contact tick distinguishes flight time from
//! cast startup. Legacy ARAL and Fold shots can carry zero speed on the wire.
use super::*;
use rank_delivery::rank_two;
use retail_boundaries::resource;

struct Flight {
    queue: KnownQueue,
    hero: &'static str,
    slot: AbilitySlot,
    play: Option<(u64, usize, u8)>,
    payment: (u64, usize, u32, u8),
    cooldown: Option<(u64, usize, u32, f32)>,
    launch: (u64, usize, u32, u16, f32),
    contact: (u64, usize, u32, u16, u8),
    grant: Option<(usize, Def, u32, u16)>,
    detonation: Option<(u64, usize, u32, u32)>,
    energy: u32,
    hp: u32,
}

async fn flight(path: Route, case: Flight) {
    let q = case.queue;
    let mut d = rank_two(q, case.hero);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: 5., y: 0. });
    let target = u32::from(wire_id(d.victim));
    let tracked = case.hero == "Kinetic";
    if tracked {
        d.order(Command::Cast {
            slot: case.slot,
            target: CastTarget::Entity(d.victim),
        });
    } else {
        cast(&mut d, case.slot, 7.);
    }
    walk(&mut d, 35);
    let (height, slot) = match q {
        CasualAral => (0x3d192e1f, 16),
        SoloBots => (0, 14),
        _ => (FLOOR, 17),
    };
    if let Some((t, i, selector)) = case.play {
        let m = &batch(&d.seat, t)[i];
        if tracked {
            play(m, OWNER, target, selector);
        } else {
            point_play(m, selector, [7f32.to_bits(), height, 0]);
        }
    } else {
        assert!(
            !d.seat
                .history
                .iter()
                .any(|(_, b)| b.iter().any(|m| m.is(Opcode::PlayPointAbility)))
        );
    }
    if let Some((t, i, key, seconds)) = case.cooldown {
        cooldown(&batch(&d.seat, t)[i], key, seconds);
    }
    let (t, i, bits, mode) = case.payment;
    let pool = if case.hero == "Miho" {
        ActorResource::SecondaryResource
    } else {
        ActorResource::Energy
    };
    assert_eq!(batch(&d.seat, t)[i], resource(pool, bits, mode));
    let (t, i, profile, operand, speed) = case.launch;
    let launch = &batch(&d.seat, t)[i];
    let id = if tracked && q == CasualAral {
        2201
    } else {
        2200
    };
    if tracked {
        let Fields::Projectile(ProjectileAction::FireTracked(p)) = launch.fields().unwrap() else {
            panic!("missing homing shot")
        };
        assert_eq!(
            (
                p.projectile,
                p.profile_word,
                p.operand,
                p.slots,
                p.values.map(f32::to_bits)
            ),
            (
                id,
                profile,
                operand,
                [slot, slot, if q == SoloBots { 21 } else { slot + 1 }],
                [0]
            )
        );
    } else {
        let Fields::Projectile(ProjectileAction::FireDirected(p)) = launch.fields().unwrap() else {
            panic!("missing directed shot")
        };
        assert_eq!(
            (p.projectile, p.profile_word, p.operand, p.slots),
            (id, profile, operand, [slot; 2])
        );
        let origin = if speed == 0. { height } else { 0 };
        assert_eq!(
            p.values.map(f32::to_bits),
            [
                0,
                origin,
                0,
                1f32.to_bits(),
                0,
                1f32.to_bits(),
                0,
                speed.to_bits()
            ]
        );
    }
    let (t, i, amount, word, byte) = case.contact;
    let b = batch(&d.seat, t);
    assert_eq!(hit(&b[i]).unwrap().operand.to_bits(), amount);
    assert_eq!(
        impacts(&d.seat, OWNER, target),
        [(t, f32::from_bits(amount), word, byte, 0)]
    );
    if let Some((index, def, instance, duration)) = case.grant {
        assert_eq!(grant_at(b, def, target, instance, duration), index);
    }
    let detonations: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().enumerate().filter_map(move |(i, m)| {
                if !m.is(Opcode::DetonateProjectile) {
                    return None;
                }
                let Fields::Projectile(ProjectileAction::Detonate {
                    projectile,
                    position,
                    flag,
                    ..
                }) = m.fields().unwrap()
                else {
                    unreachable!()
                };
                (projectile == id).then_some((*t, i, position.map(f32::to_bits), flag))
            })
        })
        .collect();
    assert_eq!(
        detonations,
        case.detonation
            .map(|(t, i, x, y)| (t, i, [x, y, 0], 1))
            .into_iter()
            .collect::<Vec<_>>()
    );
    let (_, model) = view(&mut d, path).await;
    assert_eq!(model.actors[&OWNER].energy.to_bits(), case.energy);
    assert_eq!(model.actors[&target].hp.to_bits(), case.hp);
}

async fn charged_blast_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Kinetic",
            slot: C,
            play: Some((702, 1, 2)),
            payment: (721, 1, 0x428a0000, 1),
            cooldown: Some((721, 0, 0x22c55a5d, 70.0)),
            launch: (721, 2, 0x3e3270a0, 147, 0.0),
            contact: (724, 7, 0xc3c6aaab, 10, 1),
            grant: None,
            detonation: Some((724, 10, 0x40a00000, 0x3f000000)),
            energy: 0x428a0000,
            hp: 0x43aad555,
        },
    )
    .await;
}

async fn charged_blast_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Kinetic",
            slot: C,
            play: Some((702, 1, 2)),
            payment: (721, 1, 0x43650000, 1),
            cooldown: Some((721, 0, 0x22c55a5d, 70.0)),
            launch: (721, 2, 0x3e3270a0, 147, 0.0),
            contact: (724, 8, 0xc3a98e20, 10, 1),
            grant: None,
            detonation: Some((724, 11, 0x40a00000, 0x3f000000)),
            energy: 0x43650000,
            hp: 0x44c1fc78,
        },
    )
    .await;
}

async fn charged_blast_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Kinetic",
            slot: C,
            play: Some((721, 1, 2)),
            payment: (721, 0, 0xc2c80000, 0),
            cooldown: None,
            launch: (721, 2, 0x3e3270a0, 147, 0.0),
            contact: (724, 10, 0xc3ba3bc0, 10, 1),
            grant: None,
            detonation: Some((724, 11, 0x40a00000, 0x3f000000)),
            energy: 0x43010000,
            hp: 0x4447a220,
        },
    )
    .await;
}

async fn charged_blast_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Kinetic",
            slot: C,
            play: Some((702, 2, 2)),
            payment: (702, 1, 0xc2c80000, 0),
            cooldown: Some((721, 0, 0x22c55a5d, 70.0)),
            launch: (721, 1, 0x3e3270a0, 147, 0.0),
            contact: (724, 9, 0xc3c6aaab, 10, 1),
            grant: None,
            detonation: Some((724, 10, 0x40a00000, 0x3f000000)),
            energy: 0x4291051f,
            hp: 0x43a55555,
        },
    )
    .await;
}

async fn tsukuyomi_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Miho",
            slot: C,
            play: Some((702, 1, 2)),
            payment: (706, 6, 0x42820000, 1),
            cooldown: Some((706, 2, 0x6c3e83af, 80.0)),
            launch: (706, 3, 0x3e3270a0, 211, 18.0),
            contact: (709, 7, 0xc3bb8000, 10, 1),
            grant: Some((10, Def::MihoPerkExpose, 0x40022d, 0x4500)),
            detonation: Some((734, 3, 0x41c80000, 0x3f000000)),
            energy: 0x0,
            hp: 0x43b7b0a4,
        },
    )
    .await;
}

async fn tsukuyomi_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Miho",
            slot: C,
            play: Some((702, 1, 2)),
            payment: (706, 6, 0x42820000, 1),
            cooldown: Some((706, 2, 0x6c3e83af, 80.0)),
            launch: (706, 3, 0x3e3270a0, 211, 18.0),
            contact: (709, 8, 0xc396e8d3, 10, 1),
            grant: Some((12, Def::MihoPerkExpose, 0x40022d, 0x4500)),
            detonation: Some((734, 3, 0x41c80000, 0x3f000000)),
            energy: 0x0,
            hp: 0x44c9d713,
        },
    )
    .await;
}

async fn tsukuyomi_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Miho",
            slot: C,
            play: None,
            payment: (706, 4, 0x42820000, 1),
            cooldown: None,
            launch: (706, 2, 0x3e3270a0, 211, 18.0),
            contact: (709, 9, 0xc3abdf5c, 10, 1),
            grant: Some((11, Def::MihoPerkExpose, 0x40022d, 0x4500)),
            detonation: Some((734, 2, 0x41c80000, 0x3f000000)),
            energy: 0x0,
            hp: 0x444fdc7b,
        },
    )
    .await;
}

async fn tsukuyomi_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Miho",
            slot: C,
            play: Some((702, 1, 2)),
            payment: (706, 4, 0x42820000, 1),
            cooldown: Some((706, 2, 0x6c3e83af, 80.0)),
            launch: (706, 3, 0x3e3270a0, 211, 18.0),
            contact: (709, 9, 0xc3bb8000, 10, 1),
            grant: Some((11, Def::MihoPerkExpose, 0x40062d, 0x4500)),
            detonation: Some((734, 1, 0x41c80000, 0x3f000000)),
            energy: 0x0,
            hp: 0x43b21333,
        },
    )
    .await;
}

async fn aces_high_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Gwen",
            slot: C,
            play: Some((702, 1, 3)),
            payment: (713, 1, 0x42b40000, 1),
            cooldown: Some((713, 0, 0x37422281, 75.0)),
            launch: (713, 2, 0x3e3270a0, 28, 18.0),
            contact: (717, 8, 0xc3b40000, 5, 0),
            grant: Some((7, Def::Stunned, 0x400204, 0x3ccd)),
            detonation: Some((729, 1, 0x41600000, 0x3f000000)),
            energy: 0x42b86666,
            hp: 0x43bf30a4,
        },
    )
    .await;
}

async fn aces_high_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Gwen",
            slot: C,
            play: Some((702, 1, 3)),
            payment: (713, 1, 0x437a0000, 1),
            cooldown: Some((713, 0, 0x37422281, 75.0)),
            launch: (713, 2, 0x3e3270a0, 28, 18.0),
            contact: (717, 9, 0xc3978788, 5, 0),
            grant: Some((8, Def::Stunned, 0x400204, 0x3ccd)),
            detonation: Some((729, 1, 0x41600000, 0x3f000000)),
            energy: 0x437d6666,
            hp: 0x44c9af66,
        },
    )
    .await;
}

async fn aces_high_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Gwen",
            slot: C,
            play: Some((702, 1, 3)),
            payment: (702, 0, 0xc2aa0000, 0),
            cooldown: None,
            launch: (711, 0, 0xc60bf9f2, 28, 0.0),
            contact: (715, 17, 0xc389ee58, 74, 0),
            grant: Some((18, Def::Stunned, 0x24a, 0x3ccc)),
            detonation: Some((715, 35, 0x40666666, 0x3ff6b4f6)),
            energy: 0x431993d7,
            hp: 0x4460d4fd,
        },
    )
    .await;
}

async fn aces_high_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Gwen",
            slot: C,
            play: Some((702, 2, 3)),
            payment: (702, 1, 0xc2aa0000, 0),
            cooldown: Some((713, 0, 0x37422281, 75.0)),
            launch: (713, 1, 0x3e3270a0, 28, 18.0),
            contact: (717, 10, 0xc3bb3333, 5, 0),
            grant: Some((8, Def::Stunned, 0x400604, 0x3ccd)),
            detonation: Some((729, 0, 0x41600000, 0x3f000000)),
            energy: 0x42b86666,
            hp: 0x43b26000,
        },
    )
    .await;
}

async fn gust_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Karas",
            slot: A,
            play: Some((702, 2, 0)),
            payment: (702, 4, 0x437f0000, 1),
            cooldown: Some((702, 3, 0x6caed088, 11.0)),
            launch: (708, 0, 0xb3858017, 226, 0.0),
            contact: (712, 7, 0xc2e95555, 10, 1),
            grant: Some((6, Def::Slow, 0x400206, 0x3f00)),
            detonation: None,
            energy: 0x4380d852,
            hp: 0x441c6da7,
        },
    )
    .await;
}

async fn gust_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Karas",
            slot: A,
            play: Some((702, 2, 0)),
            payment: (702, 4, 0x43e38000, 1),
            cooldown: Some((702, 3, 0x6caed088, 11.0)),
            launch: (702, 5, 0xb3858017, 226, 22.0),
            contact: (705, 9, 0xc2bbcc68, 10, 1),
            grant: Some((8, Def::Slow, 0x400206, 0x3f00)),
            detonation: Some((709, 1, 0x40f00000, 0x3f000000)),
            energy: 0x43e60b85,
            hp: 0x44e3d482,
        },
    )
    .await;
}

async fn gust_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Karas",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (702, 0, 0xc2820000, 0),
            cooldown: None,
            launch: (708, 0, 0xb3858017, 226, 0.0),
            contact: (712, 11, 0xc2d5e2c2, 10, 1),
            grant: Some((7, Def::KarasGustSlow, 0x7532, 0x3f00)),
            detonation: None,
            energy: 0x43a76c5a,
            hp: 0x448587e8,
        },
    )
    .await;
}

async fn gust_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Karas",
            slot: A,
            play: Some((702, 3, 0)),
            payment: (702, 2, 0xc2820000, 0),
            cooldown: Some((702, 4, 0x6caed088, 11.0)),
            launch: (702, 5, 0xb3858017, 226, 22.0),
            contact: (705, 10, 0xc2e95555, 10, 1),
            grant: Some((8, Def::Slow, 0x400606, 0x3f00)),
            detonation: Some((709, 0, 0x40f00000, 0x3f000000)),
            energy: 0x4380d852,
            hp: 0x44199eef,
        },
    )
    .await;
}

async fn mystic_missile_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Magnus",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (707, 1, 0x43a78000, 1),
            cooldown: Some((707, 0, 0x8ac40c19, 6.0)),
            launch: (707, 2, 0x84e975e6, 138, 20.0),
            contact: (711, 7, 0xc2e95555, 10, 1),
            grant: Some((10, Def::MagnusPerkSpellMark, 0x400239, 0x4400)),
            detonation: Some((711, 9, 0x40800000, 0x3f000000)),
            energy: 0x43a943d7,
            hp: 0x441c6da7,
        },
    )
    .await;
}

async fn mystic_missile_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Magnus",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (707, 1, 0x4413c000, 1),
            cooldown: Some((707, 0, 0x8ac40c19, 6.0)),
            launch: (707, 2, 0x84e975e6, 138, 20.0),
            contact: (711, 8, 0xc2bbcc68, 10, 1),
            grant: Some((12, Def::MagnusPerkSpellMark, 0x400239, 0x4400)),
            detonation: Some((711, 10, 0x40800000, 0x3f000000)),
            energy: 0x44150d71,
            hp: 0x44e3d482,
        },
    )
    .await;
}

async fn mystic_missile_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Magnus",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (702, 0, 0xc2340000, 0),
            cooldown: None,
            launch: (705, 0, 0x84e975e6, 138, 0.0),
            contact: (709, 10, 0xc2d5e2c2, 10, 1),
            grant: Some((12, Def::MagnusPerkSpellMark, 0x7534, 0x4400)),
            detonation: Some((709, 13, 0x40800000, 0x4003fe52)),
            energy: 0x43da4ed9,
            hp: 0x448587e8,
        },
    )
    .await;
}

async fn mystic_missile_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Magnus",
            slot: A,
            play: Some((702, 2, 0)),
            payment: (702, 1, 0xc2340000, 0),
            cooldown: Some((707, 0, 0x8ac40c19, 6.0)),
            launch: (707, 1, 0x84e975e6, 138, 20.0),
            contact: (711, 9, 0xc2e95555, 10, 1),
            grant: Some((11, Def::MagnusPerkSpellMark, 0x400639, 0x4400)),
            detonation: Some((711, 10, 0x40800000, 0x3f000000)),
            energy: 0x43a943d7,
            hp: 0x44199eef,
        },
    )
    .await;
}

async fn light_ribbon_fold(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBotsFold,
            hero: "Malene",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (707, 1, 0x437a0000, 1),
            cooldown: Some((707, 0, 0xb66b221b, 15.0)),
            launch: (707, 2, 0x3e3270a0, 76, 12.0),
            contact: (713, 8, 0xc2af0000, 10, 1),
            grant: Some((7, Def::Rooted, 0x400205, 0x3c00)),
            detonation: Some((713, 10, 0x40666666, 0x3f000000)),
            energy: 0x437d3333,
            hp: 0x4423b852,
        },
    )
    .await;
}

async fn light_ribbon_blitz(path: Route) {
    flight(
        path,
        Flight {
            queue: BlitzBotsSolo,
            hero: "Malene",
            slot: A,
            play: Some((702, 1, 0)),
            payment: (707, 1, 0x44048000, 1),
            cooldown: Some((707, 0, 0xb66b221b, 15.0)),
            launch: (707, 2, 0x3e3270a0, 76, 12.0),
            contact: (713, 9, 0xc28cd94e, 10, 1),
            grant: Some((8, Def::Rooted, 0x400205, 0x3c00)),
            detonation: Some((713, 11, 0x40666666, 0x3f000000)),
            energy: 0x4405b333,
            hp: 0x44e6c3b3,
        },
    )
    .await;
}

async fn light_ribbon_aral(path: Route) {
    flight(
        path,
        Flight {
            queue: CasualAral,
            hero: "Malene",
            slot: A,
            play: Some((707, 1, 0)),
            payment: (707, 0, 0xc2480000, 0),
            cooldown: None,
            launch: (707, 11, 0x3e3270a0, 76, 12.0),
            contact: (713, 11, 0xc2a06a11, 10, 1),
            grant: Some((8, Def::Rooted, 0x400205, 0x3c00)),
            detonation: Some((713, 12, 0x40666666, 0x3f000000)),
            energy: 0x43b410a4,
            hp: 0x4488df73,
        },
    )
    .await;
}

async fn light_ribbon_rise(path: Route) {
    flight(
        path,
        Flight {
            queue: SoloBots,
            hero: "Malene",
            slot: A,
            play: Some((702, 2, 0)),
            payment: (702, 1, 0xc2480000, 0),
            cooldown: Some((707, 0, 0xb66b221b, 15.0)),
            launch: (707, 1, 0x3e3270a0, 76, 12.0),
            contact: (713, 10, 0xc2af0000, 10, 1),
            grant: Some((8, Def::Rooted, 0x400605, 0x3c00)),
            detonation: Some((713, 11, 0x40666666, 0x3f000000)),
            energy: 0x437d3333,
            hp: 0x4420e99a,
        },
    )
    .await;
}

async fn charge(path: Route, q: KnownQueue, paid: u32, energy: u32, observer: u32) {
    let mut d = rank_two(q, "Ylva");
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 34);
    assert!(active(&d.seat.model, OWNER, Def::YlvaACharged).is_none());
    d.seat.step(&[]);
    assert_eq!(d.tick(), 737);
    let legacy = matches!(q, CasualAral | SoloBots);
    let play_tick = if q == CasualAral { 705 } else { 702 };
    play(
        &batch(&d.seat, play_tick)[usize::from(legacy)],
        OWNER,
        u32::MAX,
        0,
    );
    let debit = if q == SoloBots { 702 } else { 705 };
    assert_eq!(
        batch(&d.seat, debit)[usize::from(!legacy)],
        resource(ActorResource::Energy, paid, u8::from(!legacy))
    );
    let start = batch(&d.seat, 705);
    let base = if q == SoloBots { 1 } else { 3 };
    assert_eq!(
        grant_at(start, Def::YlvaAChargeControl, OWNER, 0x40015d, 0x4600),
        base
    );
    assert_eq!(
        grant_at(start, Def::YlvaACharging, OWNER, 0x400133, 0x3e66),
        base + 1
    );
    assert_eq!(
        grant_at(
            batch(&d.seat, 737),
            Def::YlvaACharged,
            OWNER,
            0x40015e,
            0xbc00
        ),
        usize::from(!legacy)
    );
    walk(&mut d, 5);
    let (b, m) = view(&mut d, path).await;
    let id = if path == Observer { observer } else { 0x40015e };
    assert_eq!(
        retail_boundaries::grants(&b, Def::YlvaACharged),
        [(id, 0xbc00)]
    );
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}
async fn charge_fold(path: Route) {
    charge(path, SoloBotsFold, 0x432d0000, 0x4331b852, 7027).await;
}
async fn charge_blitz(path: Route) {
    charge(path, BlitzBotsSolo, 0x43ea8000, 0x43eef0a4, 7093).await;
}
async fn charge_aral(path: Route) {
    charge(path, CasualAral, 0xc1f00000, 0x43923d30, 7027).await;
}
async fn charge_rise(path: Route) {
    charge(path, SoloBots, 0xc1f00000, 0x4331b852, 7064).await;
}

delivery_routes!(
    charged_blast_fold,
    charged_blast_blitz,
    charged_blast_aral,
    charged_blast_rise,
    tsukuyomi_fold,
    tsukuyomi_blitz,
    tsukuyomi_aral,
    tsukuyomi_rise,
    aces_high_fold,
    aces_high_blitz,
    aces_high_aral,
    aces_high_rise,
    gust_fold,
    gust_blitz,
    gust_aral,
    gust_rise,
    mystic_missile_fold,
    mystic_missile_blitz,
    mystic_missile_aral,
    mystic_missile_rise,
    light_ribbon_fold,
    light_ribbon_blitz,
    light_ribbon_aral,
    light_ribbon_rise,
    charge_fold,
    charge_blitz,
    charge_aral,
    charge_rise
);
