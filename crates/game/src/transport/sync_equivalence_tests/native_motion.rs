//! Rank-two releases. The 0403 presentation can run at a different speed
//! from the ability's order lock. Check both contact timing and client state.
use super::*;
use rank_delivery::rank_two;

const RISE_GROUND: u32 = 0x3d75be29;
const ARAL_GROUND: u32 = 0x3d192e1f;

fn elevation(q: KnownQueue) -> u32 {
    match q {
        SoloBots => RISE_GROUND,
        CasualAral => ARAL_GROUND,
        _ => FLOOR,
    }
}

fn energy(bits: u32, mode: u8) -> Message {
    ResourceChange {
        actor: OWNER,
        index: ActorResource::Energy.raw(),
        value: f32::from_bits(bits),
        set_mode: mode,
        flags: [1, 0],
    }
    .message()
}

fn contacts(d: &Duel, expected: &[(u64, u32, u16, u8)]) {
    let target = u32::from(wire_id(d.victim));
    let hits: Vec<_> = impacts(&d.seat, OWNER, target)
        .into_iter()
        .map(|(t, v, w, b, f)| (t, v.to_bits(), w, b, f))
        .collect();
    let want: Vec<_> = expected
        .iter()
        .map(|&(t, v, w, b)| (t, v, w, b, 0))
        .collect();
    assert_eq!(hits, want);
}

fn target_at(d: &Duel, x: f32) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x, y: 0. });
}

struct Slide {
    hero: &'static str,
    slot: AbilitySlot,
    queue: KnownQueue,
    // The play and slide may be separated by the cast startup.
    play: (usize, u8),
    movement: (u64, usize),
    payment: (u64, usize, u32, u8),
    timer: Option<(u64, usize, u32, f32)>,
    hits: &'static [(u64, u32, u16, u8)],
    final_energy: u32,
    victim_hp: u32,
}

async fn slide(path: Route, case: Slide) {
    let mut d = rank_two(case.queue, case.hero);
    let tether = case.hero == "Churnwalker";
    // Lion's Might uses its dash branch only with no nearby target.
    target_at(
        &d,
        if case.hero == "Leo" && case.slot == C {
            12.
        } else {
            2.5
        },
    );
    if tether {
        cast(&mut d, A, 8.);
        walk(&mut d, 14);
        point_play(&batch(&d.seat, 702)[0], 0, [8f32.to_bits(), FLOOR, 0]);
        assert_eq!(
            grant_at(
                batch(&d.seat, 710),
                Def::ChurnwalkerChainTether,
                ENEMY,
                0x400257,
                0x4800
            ),
            15
        );
    }
    let targeted = matches!(
        (case.hero, case.slot),
        ("Grumpjaw", B) | ("Koshka" | "Hero009" | "Ylva", _)
    );
    let at = d.tick() + 1;
    if targeted {
        d.order(Command::Cast {
            slot: case.slot,
            target: CastTarget::Entity(d.victim),
        });
    } else {
        cast(&mut d, case.slot, 3.);
    }
    walk(&mut d, if tether { 24 } else { 29 });
    let ground = elevation(case.queue);
    let (i, selector) = case.play;
    let message = &batch(&d.seat, at)[i];
    if targeted {
        play(message, OWNER, ENEMY, selector);
    } else {
        point_play(
            message,
            selector,
            [
                3f32.to_bits(),
                if case.queue == SoloBots { 0 } else { ground },
                0,
            ],
        );
    }
    let (tick, i) = case.movement;
    let release = batch(&d.seat, tick);
    let (x, speed) = match case.hero {
        "Ylva" => (f32::from_bits(0x3f4ccccc), f32::from_bits(0x402ada60)),
        _ if targeted => (2.5, 16.),
        _ => (3., 16.),
    };
    assert!(release[i].is(Opcode::AutoMoveTo));
    assert_eq!(
        release[i].forced_move().unwrap(),
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Dash,
            speed,
            destination: [x, f32::from_bits(ground), 0.]
        }
    );
    let (t, i, bits, mode) = case.payment;
    assert_eq!(batch(&d.seat, t)[i], energy(bits, mode));
    if let Some((t, i, key, seconds)) = case.timer {
        cooldown(&batch(&d.seat, t)[i], key, seconds);
    }
    if tether {
        assert_eq!(
            release[8].forced_move().unwrap(),
            ForcedMove {
                actor: ENEMY,
                mode: ForcedMoveMode::Knockback,
                speed: 15.,
                destination: [3., f32::from_bits(FLOOR), 0.]
            }
        );
        assert_eq!(grant_at(release, Def::Stunned, ENEMY, 0x400204, 0x3d9a), 12);
    }
    if case.hero == "Hero009" {
        assert_eq!(
            grant_at(
                release,
                Def::KrulDeadMansRushBarrier,
                OWNER,
                0x400114,
                0x4000
            ),
            11
        );
        assert_eq!(
            release[15],
            ResourceChange {
                actor: OWNER,
                index: ActorResource::Barrier.raw(),
                value: 200.,
                set_mode: 0,
                flags: [1, 0]
            }
            .message()
        );
    }
    contacts(&d, case.hits);
    let target = u32::from(wire_id(d.victim));
    let (_, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(owner.energy.to_bits(), case.final_energy);
    assert_eq!(m.actors[&target].hp.to_bits(), case.victim_hp);
    // A live slide leaves the last absolute origin in the handler. Fresh
    // scene declarations carry the endpoint.
    assert_eq!(
        owner.position.map(f32::to_bits),
        [if path == Live { 0 } else { x.to_bits() }, ground, 0]
    );
    if tether {
        assert_eq!(
            m.actors[&target].position[0],
            if path == Live { 2. } else { 3. }
        );
    }
}

async fn grumpy(path: Route) {
    slide(
        path,
        Slide {
            hero: "Grumpjaw",
            slot: A,
            queue: SoloBotsFold,
            play: (0, 1),
            movement: (711, 6),
            payment: (711, 9, 0x432e0000, 1),
            timer: Some((711, 8, 0x0e5f6713, 11.)),
            hits: &[(711, 0xc2d05555, 10, 1)],
            final_energy: 0x4330828f,
            victim_hp: 0x441f8da7,
        },
    )
    .await;
}

async fn hangry(path: Route) {
    slide(
        path,
        Slide {
            hero: "Grumpjaw",
            slot: B,
            queue: BlitzBotsSolo,
            play: (1, 2),
            movement: (702, 0),
            payment: (702, 4, 0x43b50000, 1),
            timer: Some((702, 3, 0x0f5f68a6, 7.)),
            hits: &[],
            final_energy: 0x43b6d0a4,
            victim_hp: 0x44ec6000,
        },
    )
    .await;
}

async fn pouncy_fun(path: Route) {
    slide(
        path,
        Slide {
            hero: "Koshka",
            slot: A,
            queue: SoloBotsFold,
            play: (9, 0),
            movement: (702, 7),
            payment: (702, 11, 0x43750000, 1),
            timer: Some((702, 10, 0x68862e1f, 6.)),
            hits: &[(702, 0xc2c65555, 10, 1)],
            final_energy: 0x4377deb8,
            victim_hp: 0x4420cda7,
        },
    )
    .await;
}

async fn dead_mans_rush(path: Route) {
    slide(
        path,
        Slide {
            hero: "Hero009",
            slot: A,
            queue: CasualAral,
            play: (1, 0),
            movement: (702, 9),
            payment: (702, 0, 0xc2480000, 0),
            timer: None,
            hits: &[(702, 0xc2afb961, 5, 0)],
            final_energy: 0x437bcb23,
            victim_hp: 0x4487ea7e,
        },
    )
    .await;
}

async fn jet_cyclone(path: Route) {
    slide(
        path,
        Slide {
            hero: "Leo",
            slot: B,
            queue: BlitzBotsSolo,
            play: (0, 1),
            movement: (713, 8),
            payment: (713, 11, 0x43fc1eb8, 1),
            timer: Some((713, 10, 0x578d4647, 9.5)),
            hits: &[(713, 0xc37f4b4b, 5, 0)],
            final_energy: 0x43fe0e14,
            victim_hp: 0x44cfa7df,
        },
    )
    .await;
}

async fn lions_might(path: Route) {
    slide(
        path,
        Slide {
            hero: "Leo",
            slot: C,
            queue: SoloBotsFold,
            play: (2, 2),
            movement: (709, 1),
            payment: (709, 3, 0x434b0000, 1),
            timer: Some((709, 2, 0x568d44b4, 65.)),
            hits: &[],
            final_energy: 0x434d6e14,
            victim_hp: 0x4438c000,
        },
    )
    .await;
}

async fn lotus_strike(path: Route) {
    slide(
        path,
        Slide {
            hero: "Kensei",
            slot: A,
            queue: SoloBots,
            play: (10, 0),
            movement: (702, 7),
            payment: (702, 9, 0xc1c80000, 0),
            timer: Some((702, 11, 0x73495d6f, 11.)),
            hits: &[(702, 0xc2911eb8, 5, 0)],
            final_energy: 0x43806f5c,
            victim_hp: 0x4424a5c3,
        },
    )
    .await;
}

async fn path_of_the_ronin(path: Route) {
    slide(
        path,
        Slide {
            hero: "Kensei",
            slot: C,
            queue: SoloBots,
            play: (1, 2),
            movement: (715, 7),
            payment: (702, 0, 0xc2f00000, 0),
            timer: Some((715, 9, 0x75496095, 55.)),
            hits: &[(715, 0xc3973333, 5, 0)],
            final_energy: 0x4321deb8,
            victim_hp: 0x43d66000,
        },
    )
    .await;
}

async fn trespass(path: Route) {
    slide(
        path,
        Slide {
            hero: "Churnwalker",
            slot: C,
            queue: BlitzBotsSolo,
            play: (0, 2),
            movement: (730, 7),
            payment: (730, 11, 0x440843d7, 1),
            timer: Some((730, 10, 0xe45fcca0, 70.)),
            hits: &[
                (710, 0xc256a076, 10, 1),
                (720, 0xc0caedfd, 10, 1),
                (730, 0xc0caedfd, 10, 1),
                (730, 0xc386244a, 10, 1),
            ],
            final_energy: 0x440947ae,
            victim_hp: 0x44c8ee9e,
        },
    )
    .await;
}

async fn crimson_fang(path: Route) {
    slide(
        path,
        Slide {
            hero: "Ylva",
            slot: B,
            queue: CasualAral,
            play: (1, 2),
            movement: (702, 5),
            payment: (702, 0, 0xc1f00000, 0),
            timer: Some((708, 14, 0xd60c580b, f32::from_bits(0x3ea30ead))),
            hits: &[(708, 0xc3112304, 10, 1)],
            final_energy: 0x43901e98,
            victim_hp: 0x4480c1b4,
        },
    )
    .await;
}

async fn hook(path: Route, yates: bool) {
    let (mut d, launch, profile, speed, operand, key, cd, cost, final_energy, hp) = if yates {
        (
            rank_two(BlitzBotsSolo, "Yates"),
            704,
            0xe0f71090,
            28f32,
            185,
            0xd2eff7a4,
            17.,
            0x439b0000,
            0x439cca3d,
            0x44da304c,
        )
    } else {
        (
            rank_two(SoloBotsFold, "Churnwalker"),
            709,
            0x3e3270a0,
            22f32,
            20,
            0xe65fcfc6,
            4.5,
            0x43b40000,
            0x43b530a4,
            0x44282896,
        )
    };
    target_at(&d, 8.);
    cast(&mut d, A, 9.);
    walk(&mut d, 29);
    point_play(&batch(&d.seat, 702)[2], 0, [9f32.to_bits(), FLOOR, 0]);
    let b = batch(&d.seat, launch);
    cooldown(&b[0], key, cd);
    assert_eq!(b[1], energy(cost, 1));
    let Fields::Projectile(ProjectileAction::FireDirected(p)) = b[2].fields().unwrap() else {
        panic!("missing directed hook")
    };
    assert_eq!(
        (p.projectile, p.profile_word, p.operand, p.slots),
        (2200, profile, operand, [17; 2])
    );
    assert_eq!(
        p.values.map(f32::to_bits),
        [0., 0., 0., 1., 0., 1., 0., speed].map(f32::to_bits)
    );
    if yates {
        let b = batch(&d.seat, 709);
        assert_eq!(
            b[7].forced_move().unwrap(),
            ForcedMove {
                actor: ENEMY,
                mode: ForcedMoveMode::Knockback,
                speed: f32::from_bits(0x41a7bdef),
                destination: [1.5, f32::from_bits(FLOOR), 0.]
            }
        );
        assert_eq!(grant_at(b, Def::Stunned, ENEMY, 0x400204, 0x3666), 9);
        contacts(&d, &[(709, 0xc32b07de, 10, 1)]);
    } else {
        assert_eq!(
            grant_at(
                batch(&d.seat, 715),
                Def::ChurnwalkerChainTether,
                ENEMY,
                0x400257,
                0x4800
            ),
            7
        );
        contacts(&d, &[(715, 0xc2855555, 10, 1), (725, 0xc0451111, 10, 1)]);
    }
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].energy.to_bits(), final_energy);
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), hp);
    assert_eq!(
        m.actors[&ENEMY].position,
        [
            if yates && path != Live { 1.5 } else { 8. },
            f32::from_bits(FLOOR),
            0.
        ]
    );
}
async fn hook_and_chain(path: Route) {
    hook(path, false).await;
}
async fn wolfs_maw(path: Route) {
    hook(path, true).await;
}

// The hit at 726 arms the first possible detonation. At rank two with
// zero crystal the ready window is exactly 100 ticks, ending before 826.
async fn camouflage(path: Route, at: u64, detonates: bool) {
    let mut d = rank_two(SoloBotsFold, "Kestrel");
    target_at(&d, 2.5);
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    let b = batch(&d.seat, 702);
    play(&b[9], OWNER, u32::MAX, 1);
    cooldown(&b[13], 0x678ccd31, 10.);
    assert_eq!(b[14], energy(0x43930000, 1));
    assert_eq!(
        grant_at(b, Def::KestrelStealth, OWNER, 0x400120, 0x3ccd),
        15
    );
    while d.tick() < at - 10 {
        d.seat.step(&[]);
    }
    d.order(Command::Attack(d.victim));
    walk(&mut d, 14);
    let mut hits = vec![(at, 0xc2576276, 5, 0)];
    if detonates {
        hits.push((at, 0xc33faaab, 10, 1));
        assert_eq!(
            grant_at(batch(&d.seat, at), Def::Stunned, ENEMY, 0x400204, 0x3a66),
            2
        );
    }
    contacts(&d, &hits);
    let (_, m) = view(&mut d, path).await;
    assert_eq!(
        m.actors[&ENEMY].hp.to_bits(),
        if detonates { 0x43f6be5c } else { 0x442b49d9 }
    );
    assert_eq!(
        m.actors[&OWNER].energy.to_bits(),
        if at < 800 { 0x43950000 } else { 0x439f0000 }
    );
    assert!(active(&m, OWNER, Def::KestrelStealth).is_none());
}
async fn camo_before_arming(path: Route) {
    camouflage(path, 725, false).await;
}
async fn camo_armed(path: Route) {
    camouflage(path, 726, true).await;
}
async fn camo_last_tick(path: Route) {
    camouflage(path, 825, true).await;
}
async fn camo_expired(path: Route) {
    camouflage(path, 826, false).await;
}

delivery_routes!(
    grumpy,
    hangry,
    pouncy_fun,
    dead_mans_rush,
    jet_cyclone,
    lions_might,
    lotus_strike,
    path_of_the_ronin,
    trespass,
    crimson_fang,
    hook_and_chain,
    wolfs_maw,
    camo_before_arming,
    camo_armed,
    camo_last_tick,
    camo_expired
);

#[path = "rise_and_jump.rs"]
mod rise_and_jump;
