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
                speed: f32::from_bits(0x420c0000),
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
    hook_and_chain,
    wolfs_maw,
    camo_before_arming,
    camo_armed,
    camo_last_tick,
    camo_expired
);
#[path = "rise_and_jump.rs"]
mod rise_and_jump;
