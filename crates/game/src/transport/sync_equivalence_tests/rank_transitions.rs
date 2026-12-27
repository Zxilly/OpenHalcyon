//! Cast admission and contact checkpoints for the native rank tables.
use super::*;
use halcyon_sim::Event;
use rank_delivery::rank_two;

pub(super) fn self_order(d: &mut Duel, slot: AbilitySlot) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::SelfCast,
    });
}

fn enemy_order(d: &mut Duel, slot: AbilitySlot) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::Entity(d.victim),
    });
}

pub(super) fn place(d: &Duel, index: usize, x: f32) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(index, Position { x, y: 0. });
}

fn contacts(d: &Duel, source: u32, target: u32, expected: &[(u64, u32, u16, u8)]) {
    let actual: Vec<_> = impacts(&d.seat, source, target)
        .into_iter()
        .map(|(tick, value, word, byte, flag)| (tick, value.to_bits(), word, byte, flag))
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|&(t, v, w, b)| (t, v, w, b, 0))
        .collect();
    assert_eq!(actual, expected);
}

pub(super) fn debit(m: &Message, actor: u32, pool: ActorResource, amount: f32) {
    assert_eq!(
        *m,
        ResourceChange {
            actor,
            index: pool.raw(),
            value: -amount,
            set_mode: 0,
            flags: [1, 0]
        }
        .message()
    );
}

async fn lanceball(path: Route, slot: AbilitySlot) {
    // The public draft excludes Lanceball. Keep Lance's roster stats and
    // install the event kit before the room declares the actor.
    let (mut d, ()) = Duel::with_setup(BlitzBotsSolo, "Lance", 2., |w| {
        w.entities[0].type_id = halcyon_data::EntityTemplate::LanceBallLance.as_raw();
    });
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);
    cast(&mut d, slot, 3.);
    walk(&mut d, 10);
    let (selector, key, seconds) = match slot {
        A => (0, 0xcd979010, 6.),
        B => (1, 0xd09794c9, 10.),
        C => (2, 0xcf979336, 4.),
    };
    let b = batch(&d.seat, 702);
    let i = point(b, selector, 3., FLOOR);
    let j = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    let expected: &[Opcode] = match slot {
        A => &[Opcode::FireDirectedProjectile, Opcode::OverrideAbility],
        B => &[Opcode::FireDirectedProjectile],
        C => &[],
    };
    assert_eq!(
        b[i + 1..j]
            .iter()
            .map(Message::known_opcode)
            .collect::<Vec<_>>(),
        expected.iter().copied().map(Some).collect::<Vec<_>>()
    );
    if slot == A {
        use halcyon_protocol::OverrideAbilityBody;
        assert_eq!(
            OverrideAbilityBody::read_exact_or_padded(&b[j - 1].body).unwrap(),
            OverrideAbilityBody {
                actor: OWNER,
                key: 0,
                replacement: 3,
                flag: 0
            }
        );
    }
    cooldown(&b[j], key, seconds);
    let (actor, mode, speed, from, to) = if slot == B {
        (ENEMY, ForcedMoveMode::Knockback, 28., 2., 12.)
    } else {
        (OWNER, ForcedMoveMode::Dash, 16., 0., 3.)
    };
    let moves: Vec<_> = b[..i].iter().filter_map(|m| m.forced_move()).collect();
    assert_eq!(
        moves,
        [ForcedMove {
            actor,
            mode,
            speed,
            destination: [to, f32::from_bits(FLOOR), 0.]
        }]
    );
    if slot == A {
        assert!(grant_at(b, Def::Stunned, ENEMY, 4194820, 0x3800) > i);
        contacts(&d, OWNER, ENEMY, &[(702, 0xc3130f0f, 5, 0)]);
    } else {
        contacts(&d, OWNER, ENEMY, &[]);
    }
    let (_, model) = view(&mut d, path).await;
    let unit = &model.actors[&actor];
    assert_eq!(unit.dashing, path == Live);
    assert_eq!(
        unit.position,
        [
            if path == Live { from } else { to },
            f32::from_bits(FLOOR),
            0.
        ]
    );
    assert_eq!(
        model.actors[&ENEMY].hp.to_bits(),
        if slot == A { 0x44d9fe1e } else { 0x44ec6000 }
    );
}

async fn lanceball_thrust(path: Route) {
    lanceball(path, A).await;
}
async fn lanceball_sweep(path: Route) {
    lanceball(path, B).await;
}
async fn lanceball_roll(path: Route) {
    lanceball(path, C).await;
}

async fn guard_front(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Lance");
    cast(&mut d, B, 4.);
    walk(&mut d, 5);
    place(&d, d.enemy, 2.);
    d.seat.step(&[(d.victim, Command::Attack(d.source))]);
    walk(&mut d, 24);
    point(batch(&d.seat, 702), 1, 4., FLOOR);
    let b = batch(&d.seat, 705);
    let i = grant_at(b, Def::LanceGuard, OWNER, 4194676, 0x4000);
    let j = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    assert_eq!(j, i + 3);
    assert!(
        b[i + 1..j]
            .iter()
            .all(|m| m.is(Opcode::ModifyActorResource))
    );
    contacts(&d, OWNER, ENEMY, &[(705, 0xc2f34b4b, 5, 0)]);
    contacts(
        &d,
        ENEMY,
        OWNER,
        &[(711, 0xc1fab0f4, 5, 0), (728, 0xc1fab0f4, 5, 0)],
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::LanceGuard,
        (4194676, 7087),
        (0x4000, 745),
        (0x3933, 745),
    );
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x4502e6ff);
}

async fn law_before_first_bite(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Fortress");
    enemy_order(&mut d, B);
    walk(&mut d, 5);
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::FortressSlow, ENEMY, 4194822, 0x4100);
    play(&b[i - 3], OWNER, ENEMY, 1);
    cooldown(&b[i - 2], 0xd70096eb, 9.5);
    let j = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    assert_eq!(j, i + 3);
    assert!(
        b[i + 1..j]
            .iter()
            .all(|m| m.is(Opcode::ModifyActorResource))
    );
    contacts(&d, OWNER, ENEMY, &[(702, 0xc286244a, 10, 1)]);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        Def::FortressSlow,
        (4194822, 7086),
        (0x4100, 752),
        (0x4080, 752),
    );
    assert!(active(&m, ENEMY, Def::FortressBleeding).is_none());
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44e3fdbb);
}

async fn hellrazor_slow(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Hero009");
    cast(&mut d, C, 4.);
    walk(&mut d, 4);
    let b = batch(&d.seat, 702);
    let i = point(b, 2, 4., FLOOR);
    cooldown(&b[i + 1], 0xee35beb6, 70.);
    let b = batch(&d.seat, 703);
    let stun = grant_at(b, Def::Stunned, ENEMY, 4194820, 0x3b33);
    let slow = grant_at(b, Def::KrulShadowsEmpowerMeSlow, ENEMY, 4194822, 0x429a);
    let stacks = grant_at(b, Def::KrulSpectralSmiteDebuff, ENEMY, 4194863, 0x4400);
    assert!(stun < slow && slow < stacks);
    let j = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    assert_eq!((j, stacks), (slow + 1, slow + 4));
    assert!(b[j + 1].is(Opcode::ModifyActorResource));
    assert!(b[j + 2].is(Opcode::DetonateProjectile));
    contacts(&d, OWNER, ENEMY, &[(703, 0xc33b8000, 10, 1)]);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        Def::KrulShadowsEmpowerMeSlow,
        (4194822, 7003),
        (0x429a, 770),
        (0x424d, 770),
    );
    timed(
        &m,
        path,
        ENEMY,
        Def::KrulSpectralSmiteDebuff,
        (4194863, 7004),
        (0x4400, 783),
        (0x43b3, 783),
    );
    assert_eq!(
        active(&m, ENEMY, Def::KrulSpectralSmiteDebuff)
            .unwrap()
            .stacks,
        3
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x4409e000);
}

async fn minimum_rage(path: Route) {
    let mut d = rank_two(CasualAral, "Hero016");
    self_order(&mut d, C);
    assert!(
        !batch(&d.seat, 702)
            .iter()
            .any(|m| m.is(Opcode::PlayTargetAbility))
    );
    d.order(Command::Attack(d.victim));
    walk(&mut d, 106);
    assert_eq!(d.tick(), 809);
    assert_eq!(d.seat.room.lock().unwrap().world.kit_resource(1), 56.);
    d.order(Command::Stop);
    self_order(&mut d, C);
    walk(&mut d, 3);
    let b = batch(&d.seat, 812);
    play(&b[0], OWNER, u32::MAX, 2);
    assert_eq!(grant_at(b, Def::RonaWhirlwind, OWNER, 30001, 0xbc00), 2);
    cooldown(&b[3], 0x1a1a5c73, 1.);
    assert_eq!(
        grant_at(b, Def::RonaWhirlwindFortification, OWNER, 30002, 0xbc00),
        4
    );
    let payments: Vec<_> = b
        .iter()
        .filter(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == OWNER && r.resource() == ActorResource::SecondaryResource
            })
        })
        .collect();
    assert_eq!(payments.len(), 1);
    debit(payments[0], OWNER, ActorResource::SecondaryResource, 12.5);
    let (_, m) = view(&mut d, path).await;
    for (def, id, wire) in [
        (Def::RonaWhirlwind, 30001, 7053),
        (Def::RonaWhirlwindFortification, 30002, 7054),
    ] {
        let g = active(&m, OWNER, def).unwrap();
        assert_eq!((g.prefix.instance, g.wire_instance), path.ids(id, wire));
        assert_eq!(
            (g.prefix.source, g.prefix.duration_bits, g.expires),
            (OWNER, 0xbc00, None)
        );
    }
}

async fn glimmershot_refund(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Kestrel");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [1, 2, 1]);
    self_order(&mut d, B);
    walk(&mut d, 27);
    cast(&mut d, A, 4.);
    walk(&mut d, 18);
    point(batch(&d.seat, 730), 0, 4., FLOOR);
    let b = batch(&d.seat, 740);
    let i = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    assert!(b[i - 1].is(Opcode::HealthImpact) && b[i + 1].is(Opcode::HealthImpact));
    assert_eq!(
        ModifyCooldownBody::read_exact_or_padded(&b[i].body).unwrap(),
        ModifyCooldownBody {
            owner: OWNER,
            key: 0x678ccd31,
            value: -1.5,
            mode: 0
        }
    );
    contacts(
        &d,
        OWNER,
        ENEMY,
        &[
            (740, 0xc2622762, 5, 0),
            (740, 0xc2055555, 10, 1),
            (741, 0xc33faaab, 10, 1),
        ],
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        Def::Stunned,
        (4194820, 7038),
        (0x3a66, 757),
        (0x3733, 757),
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x43e66bb8);
}

async fn empowered(path: Route, slot: AbilitySlot) {
    let mut d = rank_two(CasualAral, "Leo");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [1, 1, 2]);
    cast(&mut d, C, 8.);
    walk(&mut d, 14);
    place(&d, d.enemy, 3.);
    place(&d, 0, 0.);
    cast(&mut d, slot, 4.);
    walk(&mut d, 75);
    let b = batch(&d.seat, 709);
    let i = point(b, 2, 8., ARAL_GROUND);
    assert!(grant_at(b, Def::LeoCDashAndEmpower, OWNER, 4194640, 0x4600) > i);
    let b = batch(&d.seat, 728);
    point(b, u8::from(slot == B), 4., ARAL_GROUND);
    let mut hits = vec![(709, 0xc3c069ee, 5, 0)];
    let hp = if slot == A {
        hits.extend([
            (728, 0xc3a72fab, 5, 0),
            (748, 0xc2489f9b, 5, 0),
            (768, 0xc2489f9b, 5, 0),
        ]);
        0x43b81fc9
    } else {
        grant_at(b, Def::LeoBRoot, ENEMY, 4194821, 0x3e00);
        hits.push((728, 0xc3711a7c, 5, 0));
        0x440c750e
    };
    contacts(&d, OWNER, ENEMY, &hits);
    let (_, m) = view(&mut d, path).await;
    assert!(active(&m, OWNER, Def::LeoCDashAndEmpower).is_none());
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), hp);
}
pub(super) const ARAL_GROUND: u32 = 0x3d192e1f;

async fn crushing_strike_bleed(path: Route) {
    empowered(path, A).await;
}
async fn jet_cyclone_boost(path: Route) {
    empowered(path, B).await;
}

async fn shattered_fang(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.unlock_all_talents = true;
        assert_eq!(
            r.receive(0, 0, TalentSelection::Slot2.request())
                .unwrap()
                .len(),
            3
        );
        r.world.entities.set_ability_ranks(0, [1, 1, 2]);
    }
    walk(&mut d, 1);
    enemy_order(&mut d, B);
    walk(&mut d, 9);
    let b = batch(&d.seat, 703);
    play(
        b.iter().find(|m| m.is(Opcode::PlayTargetAbility)).unwrap(),
        OWNER,
        ENEMY,
        2,
    );
    let b = batch(&d.seat, 709);
    let i = grant_at(b, Def::YlvaTrap, 2084, 30004, 0xbc00);
    assert!(b[i - 1].is(Opcode::EntitySpawn));
    assert_eq!(grant_at(b, Def::YlvaTrapArming, 2084, 30005, 0x4000), i + 1);
    contacts(&d, OWNER, ENEMY, &[(709, 0xc2ef8d54, 10, 1)]);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        2084,
        Def::YlvaTrapArming,
        (30005, 7028),
        (0x4000, 749),
        (0x3f66, 749),
    );
}

async fn mine_hit(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 6.);
    cast(&mut d, C, 2.);
    walk(&mut d, 42);
    // Exercise the game projection at the sim's nonlethal contact boundary.
    publish(
        &mut d.seat,
        vec![Event::HeroAbility(HeroAbilityEvent::YlvaMineHit {
            source: 2,
            mine: 585,
            killed: false,
            skye_lock_ticks: None,
        })],
    );
    walk(&mut d, 3);
    grant_at(batch(&d.seat, 742), Def::YlvaTrapArmed, 2084, 30002, 0xbc00);
    contacts(&d, ENEMY, 2084, &[(745, 0xc1a00000, 5, 2)]);
    let (_, m) = view(&mut d, path).await;
    let g = active(&m, 2084, Def::YlvaTrapArmed).unwrap();
    assert_eq!((g.prefix.instance, g.wire_instance), path.ids(30002, 7028));
    assert_eq!(
        (g.prefix.source, g.prefix.duration_bits, g.expires),
        (OWNER, 0xbc00, None)
    );
    assert!(active(&m, 2084, Def::YlvaTrapArming).is_none());
}
async fn skedaddle(path: Route) {
    let mut d = rank_two(SoloBots, "Gwen");
    d.seat.step(&[(d.victim, Command::Attack(1))]);
    walk(&mut d, 5);
    d.seat.step(&[(d.victim, Command::Stop)]);
    self_order(&mut d, B);
    walk(&mut d, 95);
    let speed = || {
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .actor_move_speed_snapshot(0)
            .flat_bonus
    };
    assert_eq!(speed(), 0.);
    walk(&mut d, 4);
    assert_eq!(
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .actor_move_speed_snapshot(0)
            .flat_bonus,
        0.6
    );
    contacts(&d, RISE_ENEMY, OWNER, &[(705, 0xc2600000, 5, 0)]);
    let b = batch(&d.seat, 709);
    let i = grant_at(b, Def::GwenSelfCleanse, OWNER, 2182, 0x3800);
    debit(&b[i - 3], OWNER, ActorResource::Energy, 65.);
    play(&b[i - 2], OWNER, u32::MAX, 2);
    cooldown(&b[i - 1], 0x364220ee, 17.);
    assert_eq!(
        grant_at(b, Def::GwenBActiveSpeed, OWNER, 2183, 0x4066),
        i + 2
    );
    let changes: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 701)
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(AttributeChange::read)
                .filter(|a| a.actor == OWNER && a.index == 18)
                .map(|a| (*t, a.source, a.layer, a.set_mode, a.value.to_bits()))
        })
        .collect();
    assert_eq!(
        changes,
        [701, 707, 805].map(|t| (
            t,
            u32::MAX,
            1,
            0,
            if t == 707 { 0xbf19999a } else { 0x3f19999a }
        ))
    );
    let (_, m) = view(&mut d, path).await;
    assert!(active(&m, OWNER, Def::GwenBActiveSpeed).is_none());
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x441bc99a);
}

async fn active_camo(path: Route, armed: bool) {
    let (mut d, ()) = Duel::with_setup(SoloBotsFold, "Kestrel", 2., |w| {
        if armed {
            w.entities.set_gold(0, 20000);
            for _ in 0..2 {
                w.purchase(1, BasicItem::Sorrowblade).unwrap();
            }
        }
    });
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_ability_ranks(0, [2; 3]);
        r.world.entities.set_ability_ranks(1, [1; 3]);
    }
    // Fire away from the enemy to initialize Glimmershot without a refund.
    cast(&mut d, A, -4.);
    walk(&mut d, 17);
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: A,
            target: CastTarget::Point(Position::default()),
        },
    )]);
    walk(&mut d, 15);
    self_order(&mut d, B);
    walk(&mut d, 48);
    self_order(&mut d, B);
    contacts(&d, ENEMY, OWNER, &[(722, 0xc2855555, 10, 1)]);
    // With the short damage lock ignored, the second order is on cooldown.
    let (release, rejected, energy) = if armed {
        (736, 785, 0x43838000)
    } else {
        (785, 736, 0x43898000)
    };
    assert!(
        !batch(&d.seat, rejected)
            .iter()
            .any(|m| m.is(Opcode::PlayTargetAbility))
    );
    let b = batch(&d.seat, release);
    let i = grant_at(b, Def::KestrelStealth, OWNER, 4194592, 0x3ccd);
    // The mist's child declaration and grants precede the cooldown.
    play(&b[i - 6], OWNER, u32::MAX, 1);
    cooldown(&b[i - 2], 0x678ccd31, 10.);
    assert_eq!(
        b[i - 1],
        ResourceChange {
            actor: OWNER,
            index: ActorResource::Energy.raw(),
            value: f32::from_bits(energy),
            set_mode: 1,
            flags: [1, 0]
        }
        .message()
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(
        (
            m.actors[&OWNER].hp.to_bits(),
            m.actors[&OWNER].energy.to_bits()
        ),
        (0x4427b223, 0x43898000)
    );
    if armed {
        assert!(active(&m, OWNER, Def::KestrelStealth).is_none());
    } else {
        timed(
            &m,
            path,
            OWNER,
            Def::KestrelStealth,
            (4194592, 7069),
            (0x3ccd, 810),
            (0x3ccd, 810),
        );
    }
}

async fn camouflage_lock(path: Route) {
    active_camo(path, false).await;
}
async fn camouflage_short_lock(path: Route) {
    active_camo(path, true).await;
}

delivery_routes!(
    camouflage_lock,
    camouflage_short_lock,
    lanceball_thrust,
    lanceball_sweep,
    lanceball_roll,
    guard_front,
    law_before_first_bite,
    hellrazor_slow,
    minimum_rage,
    glimmershot_refund,
    crushing_strike_bleed,
    jet_cyclone_boost,
    shattered_fang,
    mine_hit,
    skedaddle
);
