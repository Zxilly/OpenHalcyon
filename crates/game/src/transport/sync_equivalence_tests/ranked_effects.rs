//! Rank-two releases. The observed target, cast selector and payment mode
//! differ between the four queues even when the simulation uses the same kit.
use super::*;
use rank_delivery::rank_two;
use rank_transitions::{place, self_order};

const ARAL_Y: u32 = 0x3d19_2e1f;
const RISE_Y: u32 = 0x3d75_be29;

fn aimed(q: KnownQueue, hero: &str, slot: AbilitySlot, selector: u8, x: f32, height: u32) -> Duel {
    let mut d = rank_two(q, hero);
    cast(&mut d, slot, x);
    point(batch(&d.seat, 702), selector, x, height);
    d
}

fn instant(q: KnownQueue, hero: &str, slot: AbilitySlot, selector: u8) -> Duel {
    let mut d = rank_two(q, hero);
    self_order(&mut d, slot);
    let b = batch(&d.seat, 702);
    play(
        b.iter().find(|m| m.is(Opcode::PlayTargetAbility)).unwrap(),
        OWNER,
        u32::MAX,
        selector,
    );
    d
}

// In ARAL and Rise a debit precedes the play. Fold and Blitz publish
// the absolute remaining energy after the cooldown at release.
fn debit(d: &Duel, amount: f32) {
    let b = batch(&d.seat, 702);
    let at = b
        .iter()
        .position(|m| m.is(Opcode::PlayTargetAbility) || m.is(Opcode::PlayPointAbility))
        .unwrap();
    let pool = if d.seat.room.lock().unwrap().world.entities[0].type_id
        == halcyon_data::EntityTemplate::Lance.as_raw()
    {
        ActorResource::SecondaryResource
    } else {
        ActorResource::Energy
    };
    let i = b
        .iter()
        .position(|m| {
            ResourceChange::read(m).is_some_and(|r| r.actor == OWNER && r.resource() == pool)
        })
        .unwrap();
    assert!(i < at);
    rank_transitions::debit(&b[i], OWNER, pool, amount);
}

fn released(d: &Duel, tick: u64, key: u32, seconds: f32, remaining: Option<f32>) {
    let b = batch(&d.seat, tick);
    let i = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    cooldown(&b[i], key, seconds);
    if let Some(value) = remaining {
        let payment = ResourceChange {
            actor: OWNER,
            index: ActorResource::Energy.raw(),
            value,
            set_mode: 1,
            flags: [1, 0],
        }
        .message();
        assert_eq!(b[i + 1..].iter().filter(|m| **m == payment).count(), 1);
    }
}

async fn checkpoint(
    d: &mut Duel,
    path: Route,
    energy: u32,
    hp: u32,
    contacts: &[(u64, u32, u16, u8)],
) -> WireClientModel {
    let victim = u32::from(wire_id(d.victim));
    let hits: Vec<_> = impacts(&d.seat, OWNER, victim)
        .into_iter()
        .map(|(t, a, w, b, f)| (t, a.to_bits(), w, b, f))
        .collect();
    assert_eq!(
        hits,
        contacts
            .iter()
            .map(|&(t, a, w, b)| (t, a, w, b, 0))
            .collect::<Vec<_>>()
    );
    let (_, m) = view(d, path).await;
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
    assert_eq!(m.actors[&victim].hp.to_bits(), hp);
    m
}

async fn porcupine_mortar(path: Route) {
    let mut d = aimed(SoloBots, "Baron", A, 1, 2., 0);
    debit(&d, 30.);
    walk(&mut d, 65);
    released(&d, 705, 0x865ec0c2, 4.5, None);
    let b = batch(&d.seat, 729);
    let slow = b
        .iter()
        .position(|m| {
            application(m)
                == Some(BuffPrefix {
                    source: OWNER,
                    target: RISE_ENEMY,
                    definition: Def::BaronASlow.as_raw(),
                    instance: 30005,
                    duration_bits: 0x4066,
                })
        })
        .unwrap();
    assert!(b[slow].is(Opcode::ApplyBuffExtended));
    assert!(
        b[..slow]
            .iter()
            .any(|m| hit(m).is_some_and(|h| h.target == RISE_ENEMY))
    );
    checkpoint(
        &mut d,
        path,
        0x439c8149,
        0x441e9334,
        &[(729, 0xc2c80000, 74, 1)],
    )
    .await;
}

async fn orbital_strike(path: Route) {
    let mut d = aimed(BlitzBotsSolo, "Baron", C, 3, 2., FLOOR);
    walk(&mut d, 70);
    released(&d, 702, 0x845ebd9c, 70., Some(555.));
    grant_at(batch(&d.seat, 762), Def::Revealed, OWNER, 100024, 0x4066);
    checkpoint(
        &mut d,
        path,
        0x4416aeb7,
        0x44ad7efd,
        &[(762, 0xc3fb840b, 10, 1)],
    )
    .await;
}

async fn chill_winds(path: Route) {
    let mut d = instant(SoloBotsFold, "Reim", B, 1);
    walk(&mut d, 9);
    released(&d, 702, 0x56e6b50c, 11.5, Some(155.));
    grant_at(
        batch(&d.seat, 703),
        Def::ReimImmobilize,
        ENEMY,
        4194821,
        0x3c00,
    );
    checkpoint(
        &mut d,
        path,
        0x431b0000,
        0x4423eaab,
        &[(703, 0xc2a6aaab, 10, 1)],
    )
    .await;
}

async fn holy_nova(path: Route) {
    let mut d = instant(SoloBots, "Grace", B, 1);
    debit(&d, 90.);
    walk(&mut d, 30);
    released(&d, 713, 0x2885e4fb, 10., None);
    grant_at(
        batch(&d.seat, 714),
        Def::Stunned,
        RISE_ENEMY,
        4195844,
        0x3c00,
    );
    checkpoint(
        &mut d,
        path,
        0x4334eb85,
        0x43f4bddd,
        &[(714, 0xc371aaab, 10, 1)],
    )
    .await;
}

async fn binding_light(path: Route) {
    let mut d = aimed(BlitzBotsSolo, "Flicker", A, 0, 2., FLOOR);
    walk(&mut d, 52);
    released(&d, 707, 0x2c5dd12e, 5.5, Some(591.));
    grant_at(
        batch(&d.seat, 747),
        Def::FlickerAImmobilize,
        ENEMY,
        4194821,
        0x3c00,
    );
    checkpoint(
        &mut d,
        path,
        0x44163852,
        0x44dea384,
        &[708, 718, 728, 738].map(|t| (t, 0xc220f859, 10, 1)),
    )
    .await;
}

async fn overwhelm(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Yates");
    cast(&mut d, B, 2.);
    let b = batch(&d.seat, 702);
    play(
        b.iter().find(|m| m.is(Opcode::PlayTargetAbility)).unwrap(),
        OWNER,
        u32::MAX,
        2,
    );
    walk(&mut d, 32);
    released(&d, 704, 0xd5effc5d, 15., Some(109.));
    grant_at(
        batch(&d.seat, 704),
        Def::FlatSpeedBoost,
        OWNER,
        4194579,
        0x3e00,
    );
    grant_at(batch(&d.seat, 708), Def::Stunned, ENEMY, 4194820, 0x3a66);
    let m = checkpoint(
        &mut d,
        path,
        0x42de47ae,
        0x441842fd,
        &[(708, 0xc3055555, 10, 1)],
    )
    .await;
    assert_eq!(
        m.actors[&OWNER]
            .buffs
            .values()
            .filter(|b| b.prefix.definition == 21 && b.expires == Some(734))
            .count(),
        usize::from(path == Live)
    );
}

async fn twirling_silver(path: Route) {
    let mut d = instant(CasualAral, "Ringo", B, 1);
    debit(&d, 45.);
    walk(&mut d, 16);
    let m = checkpoint(&mut d, path, 0x433b0000, 0x44926000, &[]).await;
    timed(
        &m,
        path,
        OWNER,
        Def::RingoTwirlingSilver,
        (4194689, 7022),
        (0x4400, 782),
        (0x4266, 782),
    );
}

async fn demonic_judgment(path: Route) {
    let mut d = instant(BlitzBotsSolo, "Ishtar", C, 2);
    walk(&mut d, 12);
    released(&d, 702, 0xb8cfdc07, 75., Some(261.));
    let m = checkpoint(&mut d, path, 0x43828000, 0x44ec6000, &[]).await;
    for (def, id, wire) in [
        (Def::FlatSpeedBoost, 4194579, 7086),
        (Def::IshtarPassiveBAttackSpeed, 4194583, 7087),
        (Def::TalentBonusDamageAttackSpeed, 4194584, 7088),
    ] {
        timed(
            &m,
            path,
            OWNER,
            def,
            (id, wire),
            (0x4900, 902),
            (0x48b3, 902),
        );
    }
}

async fn trampoline(path: Route) {
    let mut d = aimed(SoloBots, "Petal", B, 1, 5., 0);
    debit(&d, 85.);
    walk(&mut d, 16);
    released(&d, 702, 0xbb69e93f, 14.5, None);
    let slide = ForcedMove {
        actor: OWNER,
        mode: ForcedMoveMode::Dash,
        speed: f32::from_bits(0x41149249),
        destination: [6.5, f32::from_bits(RISE_Y), 0.],
    };
    assert_eq!(
        batch(&d.seat, 702)
            .iter()
            .filter_map(Message::forced_move)
            .collect::<Vec<_>>(),
        [slide]
    );
    let m = checkpoint(&mut d, path, 0x43a28000, 0x44360000, &[]).await;
    timed(
        &m,
        path,
        OWNER,
        Def::PetalBAmp,
        (4194584, 7034),
        (0x4500, 802),
        (0x4433, 802),
    );
    assert_eq!(
        m.actors[&OWNER].position[0],
        if path == Live { 0. } else { 6.5 }
    );
}

async fn attack_of_the_pack(path: Route) {
    let mut d = instant(BlitzBotsSolo, "Fortress", C, 2);
    walk(&mut d, 12);
    released(&d, 702, 0xd6009558, 110., Some(280.));
    let m = checkpoint(&mut d, path, 0x438c0000, 0x44e96f0f, &[]).await;
    for (def, id, wire) in [
        (Def::TalentBonusAttackSpeed, 4194578, 7085),
        (Def::FortressCSteroid, 4194581, 7086),
    ] {
        timed(
            &m,
            path,
            OWNER,
            def,
            (id, wire),
            (0x4a00, 942),
            (0x49b3, 942),
        );
    }
}

async fn mooncloak(path: Route) {
    let mut d = instant(SoloBotsFold, "Flicker", C, 2);
    walk(&mut d, 49);
    released(&d, 721, 0x2a5dce08, 80., Some(195.));
    let m = checkpoint(&mut d, path, 0x4345f0a4, 0x4438c000, &[]).await;
    timed(
        &m,
        path,
        OWNER,
        Def::FlickerCStealth,
        (4194572, 7017),
        (0x4900, 921),
        (0x4840, 921),
    );
}

async fn scorcher(path: Route) {
    let mut d = aimed(SoloBots, "Reza", A, 0, 2., 0);
    debit(&d, 45.);
    walk(&mut d, 20);
    released(&d, 705, 0xac1bd834, 4.5, None);
    grant_at(
        batch(&d.seat, 706),
        Def::RezaVolatileSpark,
        RISE_ENEMY,
        4195880,
        0x4500,
    );
    checkpoint(
        &mut d,
        path,
        0x43a943d7,
        0x4422feef,
        &[(706, 0xc29e5555, 10, 1)],
    )
    .await;
}

async fn big_red_button(path: Route) {
    let mut d = aimed(BlitzBotsSolo, "Joule", C, 2, 2., FLOOR);
    walk(&mut d, 31);
    released(&d, 713, 0x0c76237b, 70., Some(385.));
    checkpoint(
        &mut d,
        path,
        0x43c4ee14,
        0x44a41cde,
        &[714, 717, 720, 724, 727, 730].map(|t| (t, 0xc2c9366f, 10, 1)),
    )
    .await;
}

async fn gythian_wall(path: Route) {
    let mut d = aimed(CasualAral, "Lance", B, 1, 2., ARAL_Y);
    debit(&d, 30.);
    walk(&mut d, 10);
    let m = checkpoint(&mut d, path, 0, 0x44887612, &[(705, 0xc29e9ee6, 10, 0)]).await;
    timed(
        &m,
        path,
        OWNER,
        Def::LanceGuard,
        (4194676, 7025),
        (0x4000, 745),
        (0x3e9a, 746),
    );
}

async fn rally_recast(path: Route) {
    let mut d = instant(CasualAral, "Inara", C, 2);
    debit(&d, 100.);
    walk(&mut d, 10);
    cast(&mut d, C, 12.);
    walk(&mut d, 5);
    let b = batch(&d.seat, 713);
    let at = point(b, 3, 12., ARAL_Y);
    released(&d, 713, 0xce77f3a1, 75., None);
    let dash = ForcedMove {
        actor: OWNER,
        mode: ForcedMoveMode::Dash,
        speed: f32::from_bits(0x42200073),
        destination: [8., f32::from_bits(ARAL_Y), 0.],
    };
    assert_eq!(
        b[at + 1..]
            .iter()
            .filter_map(Message::forced_move)
            .collect::<Vec<_>>(),
        [dash]
    );
    let m = checkpoint(
        &mut d,
        path,
        0x43180000,
        0x445cca98,
        &[(714, 0xc38fead0, 5, 0)],
    )
    .await;
    assert_eq!(
        m.actors[&OWNER].position[0],
        if path == Live { 0. } else { 8. }
    );
    timed(
        &m,
        path,
        OWNER,
        Def::InaraCSpeedBoostControl,
        (4194694, 7024),
        (0x4800, 862),
        (0x4733, 862),
    );
}

async fn acrobounce(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Ozo");
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::Entity(d.victim),
    });
    walk(&mut d, 10);
    play(
        batch(&d.seat, 702)
            .iter()
            .find(|m| m.is(Opcode::PlayTargetAbility))
            .unwrap(),
        OWNER,
        ENEMY,
        3,
    );
    let m = checkpoint(
        &mut d,
        path,
        0x437a0000,
        0x441fc000,
        &[(704, 0xc2c80000, 10, 1)],
    )
    .await;
    timed(
        &m,
        path,
        OWNER,
        Def::OzoAcrobounceFortifiedHealth,
        (4194581, 7002),
        (0x3e00, 734),
        (0x3c66, 734),
    );
    assert_eq!(
        m.actors[&OWNER].position[0],
        if path == Live { 0. } else { 2. }
    );
}

fn anchors(d: &Duel) -> Vec<(u64, u32, u32)> {
    d.seat
        .history
        .iter()
        .filter(|(t, _)| *t > 702)
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::MoveToCorrection))
                .map(|m| PositionBody::read_body(&m.body).unwrap())
                .filter(|p| p.actor == OWNER)
                .map(|p| (*t, p.x.to_bits(), p.y.to_bits()))
        })
        .collect()
}

async fn merciless_pursuit_walk(path: Route) {
    let mut d = instant(CasualAral, "Catherine", A, 1);
    debit(&d, 40.);
    d.order(Command::MoveTo(Position { x: 22., y: 0. }));
    walk(&mut d, 33);
    assert_eq!(anchors(&d), [(723, 0x40f6dae9, 0xbe664488)]);
    let m = checkpoint(&mut d, path, 0x436bcb23, 0x44926000, &[]).await;
    let (x, z) = if path == Live {
        (0x40f6dae9, 0xbe664488)
    } else {
        (0x413cd6fb, 0xbeb02690)
    };
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), [x, ARAL_Y, z]);
}

async fn rally_chase(path: Route) {
    let mut d = instant(CasualAral, "Inara", C, 2);
    debit(&d, 100.);
    walk(&mut d, 5);
    place(&d, 1, 16.);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 24);
    assert_eq!(
        anchors(&d),
        [(721, 0x409c4236, 0xbe11c241), (729, 0x40f5854e, 0xbe6505de)]
    );
    let m = checkpoint(&mut d, path, 0x431bfb85, 0x44926000, &[]).await;
    let (x, z) = if path == Live {
        (0x40f5854e, 0xbe6505de)
    } else {
        (0x410b7da2, 0xbe821e1f)
    };
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), [x, ARAL_Y, z]);
    timed(
        &m,
        path,
        OWNER,
        Def::InaraCSpeedBoost,
        (30025, 7051),
        (0x4800, 892),
        (0x4800, 892),
    );
}

delivery_routes!(
    porcupine_mortar,
    orbital_strike,
    chill_winds,
    holy_nova,
    binding_light,
    overwhelm,
    twirling_silver,
    demonic_judgment,
    trampoline,
    attack_of_the_pack,
    mooncloak,
    scorcher,
    big_red_button,
    gythian_wall,
    rally_recast,
    acrobounce,
    merciless_pursuit_walk,
    rally_chase
);
