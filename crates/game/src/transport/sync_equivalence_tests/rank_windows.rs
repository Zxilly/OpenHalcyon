//! Rank-two releases and contacts. The live handler keeps its last absolute
//! position during a slide. Fresh declarations carry the landing position.
use super::*;
use rank_delivery::rank_two;

fn position(d: &Duel, x: f32, y: f32) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x, y });
}

fn movement(m: &Message, actor: u32, mode: ForcedMoveMode, speed: u32, x: f32) {
    assert!(m.is(Opcode::AutoMoveTo));
    let f = m.forced_move().unwrap();
    assert_eq!(
        (
            f.actor,
            f.mode,
            f.speed.to_bits(),
            f.destination.map(f32::to_bits)
        ),
        (actor, mode, speed, [x.to_bits(), FLOOR, 0])
    );
}

fn hits(d: &Duel, expected: &[(u64, u32, u16, u8)]) {
    let actual: Vec<_> = impacts(&d.seat, OWNER, ENEMY)
        .into_iter()
        .map(|(t, v, w, b, f)| (t, v.to_bits(), w, b, f))
        .collect();
    let want: Vec<_> = expected
        .iter()
        .map(|&(t, v, w, b)| (t, v, w, b, 0))
        .collect();
    assert_eq!(actual, want);
}

async fn checkpoint(
    mut d: Duel,
    path: Route,
    energy: u32,
    hp: u32,
    origin: f32,
    landing: f32,
) -> WireClientModel {
    let (_, m) = view(&mut d, path).await;
    let victim = &m.actors[&ENEMY];
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
    assert_eq!(victim.hp.to_bits(), hp);
    assert_eq!(
        victim.position[0].to_bits(),
        if path == Live { origin } else { landing }.to_bits()
    );
    m
}

async fn torment(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Churnwalker");
    position(&d, 5., 0.);
    cast(&mut d, A, 8.);
    walk(&mut d, 16);
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 38);
    assert_eq!(
        grant_at(
            batch(&d.seat, 713),
            Def::ChurnwalkerChainTether,
            ENEMY,
            4194903,
            0x4800
        ),
        7
    );
    play(&batch(&d.seat, 719)[0], OWNER, u32::MAX, 1);
    let b = batch(&d.seat, 726);
    movement(&b[0], ENEMY, ForcedMoveMode::Knockback, 12f32.to_bits(), 1.);
    cooldown(&b[2], 0xe55fce33, 8.);
    hits(
        &d,
        &[
            (713, 0xc2855555, 10, 1),
            (723, 0xc0451111, 10, 1),
            (726, 0xc2e95555, 10, 1),
            (733, 0xc0451111, 10, 1),
            (743, 0xc0451111, 10, 1),
            (753, 0xc0451111, 10, 1),
        ],
    );
    checkpoint(d, path, 0x4390e148, 0x4409870a, 5., 1.).await;
}
async fn polite_company(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Phinn");
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 38);
    play(&batch(&d.seat, 702)[0], OWNER, u32::MAX, 1);
    let b = batch(&d.seat, 717);
    movement(&b[6], ENEMY, ForcedMoveMode::Knockback, 12f32.to_bits(), 0.);
    cooldown(&b[8], 0x4e702312, 9.5);
    hits(&d, &[(717, 0xc2d05555, 10, 1)]);
    checkpoint(d, path, 0x4365f0a4, 0x442065f9, 2., 0.).await;
}
async fn forced_accord(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Phinn");
    position(&d, 5., 0.);
    cast(&mut d, C, 8.);
    walk(&mut d, 38);
    point_play(&batch(&d.seat, 702)[1], 2, [8f32.to_bits(), FLOOR, 0]);
    cooldown(&batch(&d.seat, 711)[0], 0x4f7024a5, 75.);
    // The 3.5 unit return uses the 0.41 second pull, independent of outward velocity.
    movement(
        &batch(&d.seat, 722)[6],
        ENEMY,
        ForcedMoveMode::Knockback,
        0x410895db,
        1.5,
    );
    hits(&d, &[(722, 0xc37a0000, 10, 1)]);
    checkpoint(d, path, 0x4356f0a4, 0x43f630a4, 5., 1.5).await;
}
async fn badaboom(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Tony");
    cast(&mut d, C, 2.);
    walk(&mut d, 38);
    point_play(&batch(&d.seat, 702)[0], 5, [2f32.to_bits(), FLOOR, 0]);
    let b = batch(&d.seat, 711);
    movement(&b[8], OWNER, ForcedMoveMode::Dash, 16f32.to_bits(), 2.);
    movement(
        &b[9],
        ENEMY,
        ForcedMoveMode::Knockback,
        15f32.to_bits(),
        14.,
    );
    cooldown(&b[13], 0x8c6cccda, 70.);
    assert_eq!(grant_at(b, Def::Stunned, ENEMY, 4194820, 0x34cd), 15);
    hits(&d, &[(711, 0xc3c58f0f, 5, 0)]);
    checkpoint(d, path, 0x43e1a148, 0x44c15ecc, 2., 14.).await;
}
async fn near_hook(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Yates");
    cast(&mut d, A, 8.);
    walk(&mut d, 38);
    point_play(&batch(&d.seat, 702)[0], 0, [8f32.to_bits(), FLOOR, 0]);
    cooldown(&batch(&d.seat, 704)[0], 0xd2eff7a4, 17.);
    let b = batch(&d.seat, 705);
    movement(
        &b[7],
        ENEMY,
        ForcedMoveMode::Knockback,
        35f32.to_bits(),
        1.5,
    );
    assert_eq!(grant_at(b, Def::Stunned, ENEMY, 4194820, 0x3666), 9);
    hits(&d, &[(705, 0xc32b07de, 10, 1)]);
    checkpoint(d, path, 0x439e947a, 0x44dd6194, 2., 1.5).await;
}
async fn caustic_blessing(path: Route) {
    let mut d = rank_two(CasualAral, "Silvernail");
    cast(&mut d, B, 2.);
    walk(&mut d, 38);
    point_play(&batch(&d.seat, 704)[1], 3, [2f32.to_bits(), 0x3d192e1f, 0]);
    let grant = &batch(&d.seat, 716)[9];
    assert!(grant.is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(grant, Def::Revealed, ENEMY, ENEMY, 4.),
        4194832
    );
    hits(
        &d,
        &[
            (716, 0xc2897f7d, 10, 1),
            (726, 0xbff470de, 10, 1),
            (736, 0xbff470de, 10, 1),
        ],
    );
    checkpoint(d, path, 0x438abd30, 0x448a59f8, 2., 2.).await;
}
async fn grazed_by_arrow(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Kestrel");
    position(&d, 6., 0.95);
    cast(&mut d, C, 8.);
    walk(&mut d, 38);
    point_play(&batch(&d.seat, 702)[1], 2, [8f32.to_bits(), FLOOR, 0]);
    cooldown(&batch(&d.seat, 715)[0], 0x668ccb9e, 40.);
    hits(&d, &[(718, 0xc419d89e, 5, 0)]);
    checkpoint(d, path, 0x43808000, 0x43026017, 6., 6.).await;
}
async fn dance_expiry(path: Route) {
    let mut d = rank_two(CasualAral, "Inara");
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::SelfCast,
    });
    let b = batch(&d.seat, 702);
    play(&b[1], OWNER, u32::MAX, 0);
    assert_eq!(grant_at(b, Def::InaraASlow, ENEMY, 4194949, 0x3e00), 23);
    assert_eq!(
        active(&d.seat.model, ENEMY, Def::InaraASlow)
            .unwrap()
            .expires,
        Some(732)
    );
    walk(&mut d, 38);
    hits(&d, &[(702, 0xc2d5e2c2, 74, 1)]);
    let m = checkpoint(d, path, 0x4360f70a, 0x44860dfc, 2., 2.).await;
    assert!(active(&m, ENEMY, Def::InaraASlow).is_none());
}
async fn afterburn(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Glaive");
    cast(&mut d, A, 5.);
    walk(&mut d, 38);
    let b = batch(&d.seat, 702);
    movement(&b[1], OWNER, ForcedMoveMode::Dash, 30f32.to_bits(), 8.);
    point_play(&b[2], 0, [5f32.to_bits(), FLOOR, 0]);
    cooldown(&b[3], 0x1dcee1b0, 22.);
    assert_eq!(
        grant_at(
            batch(&d.seat, 708),
            Def::GlaiveAfterburnKnockbackWindUp,
            OWNER,
            4194595,
            0x4500
        ),
        2
    );
    hits(&d, &[(703, 0xc2fa0000, 10, 1)]);
    let m = checkpoint(d, path, 0x431ff0a4, 0x441b30a4, 2., 2.).await;
    assert_eq!(
        m.actors[&OWNER].position[0],
        if path == Live { 0. } else { 8. }
    );
}
async fn impale_whiff(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Lance");
    position(&d, 10., 0.);
    cast(&mut d, A, 5.);
    walk(&mut d, 38);
    let b = batch(&d.seat, 702);
    point_play(&b[2], 0, [4.5f32.to_bits(), FLOOR, 0]);
    movement(&b[8], OWNER, ForcedMoveMode::Dash, 0x40cdb6dc, 4.5);
    assert_eq!(
        grant_at(batch(&d.seat, 716), Def::LanceRecovery, OWNER, 2096, 0x3999),
        0
    );
    hits(&d, &[]);
    let m = checkpoint(d, path, 0, 0x4438c000, 10., 10.).await;
    assert!(active(&m, OWNER, Def::LanceRecovery).is_none());
    assert_eq!(
        m.actors[&OWNER].position[0],
        if path == Live { 0. } else { 4.5 }
    );
}
async fn hellfire(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Ringo");
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::Entity(d.victim),
    });
    walk(&mut d, 135);
    play(&batch(&d.seat, 702)[0], OWNER, ENEMY, 2);
    cooldown(&batch(&d.seat, 723)[0], 0xcad52059, 80.);
    hits(
        &d,
        &[
            (729, 0xc3c80000, 10, 1),
            (749, 0xc2b40000, 5, 2),
            (769, 0xc2b40000, 5, 2),
            (789, 0xc2b40000, 5, 2),
            (809, 0xc2a50a3f, 5, 2),
        ],
    );
    checkpoint(d, path, 0x426c0001, 0, 2., 2.).await;
}
async fn rocket_leap(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Joule");
    position(&d, 5., 0.);
    cast(&mut d, A, 2.);
    walk(&mut d, 38);
    let b = batch(&d.seat, 702);
    movement(&b[8], OWNER, ForcedMoveMode::Knockback, 18f32.to_bits(), 2.);
    movement(&b[9], ENEMY, ForcedMoveMode::Knockback, 8f32.to_bits(), 8.);
    point_play(&b[11], 0, [2f32.to_bits(), FLOOR, 0]);
    cooldown(&b[14], 0x0e7626a1, 14.);
    assert_eq!(grant_at(b, Def::Slow, ENEMY, 4194822, 0x3e00), 16);
    hits(&d, &[(702, 0xc286244a, 10, 1)]);
    // The target was moved after declaration. Both slides precede any new correction.
    checkpoint(d, path, 0x43ce5c28, 0x44ea604b, 2., 8.).await;
}

async fn guard_tower(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Lance");
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_position(0, Position { x: 15.06, y: 1.93 });
        e[0].item_stats.crystal = 500.;
    }
    d.seat.disconnect();
    d.seat.connect();
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::Point(Position { x: 21., y: 1.93 }),
    });
    walk(&mut d, 32);
    point_play(
        &batch(&d.seat, 702)[36],
        1,
        [21f32.to_bits(), FLOOR, 1.93f32.to_bits()],
    );
    let b = batch(&d.seat, 705);
    cooldown(&b[0], 0x1cae290e, 8.5);
    assert_eq!(grant_at(b, Def::LanceGuard, OWNER, 4194676, 0x4000), 1);
    play(&batch(&d.seat, 707)[0], 2015, OWNER, 0);
    assert_eq!(
        impacts(&d.seat, 2015, OWNER),
        [(717, f32::from_bits(0xc1b1c71d), 5, 3, 0)]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x444e2456);
    timed(
        &m,
        path,
        OWNER,
        Def::LanceGuard,
        (4194676, 7002),
        (0x4000, 745),
        (0x3866, 745),
    );
}

fn bubble() -> Duel {
    let mut d = Duel::with_setup(SoloBotsFold, "Catherine", 2., |w| {
        w.entities.set_gold(1, 20000);
        for _ in 0..4 {
            w.purchase(2, BasicItem::from_template(505).unwrap())
                .unwrap();
        }
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    d.seat.step(&[(2, Command::Attack(1))]);
    walk(&mut d, 10);
    d
}

async fn stormguard(path: Route) {
    let d = bubble();
    let b = batch(&d.seat, 702);
    play(&b[0], OWNER, u32::MAX, 2);
    cooldown(&b[2], 0x73c2bdfa, 12.5);
    assert_eq!(
        grant_at(b, Def::CatherineStormguard, OWNER, 4194641, 0x4400),
        4
    );
    play(&batch(&d.seat, 703)[6], ENEMY, OWNER, 10);
    hits(&d, &[(707, 0xc2e464f9, 10, 1), (712, 0xc1d8aaab, 10, 1)]);
    assert_eq!(
        impacts(&d.seat, ENEMY, OWNER),
        [(707, f32::from_bits(0xc2726667), 5, 0, 0)]
    );
    let m = checkpoint(d, path, 0x43160000, 0x441a6e0c, 2., 2.).await;
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x443ad99a);
    timed(
        &m,
        path,
        OWNER,
        Def::CatherineStormguard,
        (4194641, 7001),
        (0x4400, 782),
        (0x42e6, 782),
    );
}
delivery_routes!(
    torment,
    polite_company,
    forced_accord,
    badaboom,
    near_hook,
    caustic_blessing,
    grazed_by_arrow,
    dance_expiry,
    afterburn,
    impale_whiff,
    hellfire,
    rocket_leap,
    guard_tower,
    stormguard
);
