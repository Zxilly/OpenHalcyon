//! Rank-two field and buff lifetimes from d1071df6. Check release ordering
//! before looking at each route's restored handle, duration and deadline.
use super::*;
use ActorResource::{Barrier, Energy, SecondaryResource};
use rank_delivery::rank_two;
use rank_transitions::self_order;
use retail_boundaries::resource;

fn contact(d: &Duel, t: u64, index: usize, bits: u32) {
    let target = u32::from(wire_id(d.victim));
    assert_eq!(
        impacts(&d.seat, OWNER, target),
        [(t, f32::from_bits(bits), 10, 1, 0)]
    );
    assert_eq!(
        hit(&batch(&d.seat, t)[index]).unwrap().operand.to_bits(),
        bits
    );
}

async fn pursuit(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Catherine");
    self_order(&mut d, A);
    walk(&mut d, 2);
    let b = batch(&d.seat, 702);
    let (energy, wire) = match q {
        BlitzBotsSolo => (0x43b00000, 7085),
        SoloBotsFold => (0x43200000, 7001),
        SoloBots => (0x43200000, 7034),
        _ => unreachable!(),
    };
    let rise = q == SoloBots;
    let i = 2 + usize::from(rise);
    play(&b[i], OWNER, u32::MAX, 1);
    cooldown(&b[i + 1], 0x72c2bc67, 15.);
    if rise {
        assert_eq!(b[2], resource(Energy, 0xc2200000, 0));
    } else {
        assert_eq!(b[4], resource(Energy, energy, 1));
    }
    let stun = Def::CatherineMercilessPursuitStun;
    assert_eq!(grant_at(b, stun, OWNER, 4194583, 0x3e00), 5);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        stun,
        (4194583, wire),
        (0x3e00, 732),
        (0x3d9a, 733),
    );
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}

async fn stormguard(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Catherine");
    self_order(&mut d, B);
    walk(&mut d, 2);
    let b = batch(&d.seat, 702);
    let (energy, wire) = match q {
        BlitzBotsSolo => (0x43ab0000, 7085),
        SoloBotsFold => (0x43160000, 7001),
        SoloBots => (0x43160000, 7034),
        _ => unreachable!(),
    };
    let rise = q == SoloBots;
    play(&b[usize::from(rise)], OWNER, u32::MAX, 2);
    cooldown(&b[2 + usize::from(rise)], 0x73c2bdfa, 12.5);
    if rise {
        assert_eq!(b[0], resource(Energy, 0xc2480000, 0));
    } else {
        assert_eq!(b[3], resource(Energy, energy, 1));
    }
    let shield = Def::CatherineStormguard;
    assert_eq!(grant_at(b, shield, OWNER, 4194641, 0x4400), 4);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        shield,
        (4194641, wire),
        (0x4400, 782),
        (0x43cd, 783),
    );
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}

async fn cleanse(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Gwen");
    self_order(&mut d, B);
    walk(&mut d, 2);
    let b = batch(&d.seat, 702);
    let (energy, id) = match q {
        BlitzBotsSolo => (0x43870000, 2099),
        SoloBotsFold => (0x42dc0000, 2096),
        SoloBots => (0x42dc0000, 2182),
        _ => unreachable!(),
    };
    let rise = q == SoloBots;
    let i = usize::from(rise);
    play(&b[i], OWNER, u32::MAX, 2);
    cooldown(&b[i + 1], 0x364220ee, 17.);
    if rise {
        assert_eq!(b[0], resource(Energy, 0xc2820000, 0));
    } else {
        assert_eq!(b[2], resource(Energy, energy, 1));
    }
    let grant = if rise { 3 } else { 5 };
    assert_eq!(grant_at(b, Def::GwenSelfCleanse, OWNER, id, 0x3800), grant);
    assert_eq!(
        grant_at(b, Def::GwenBActiveSpeed, OWNER, id + 1, 0x4066),
        grant + 2
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::GwenBActiveSpeed,
        (id + 1, id + 1),
        (0x4066, 746),
        (0x4033, 746),
    );
    if matches!(path, Live | Seek) {
        timed(
            &m,
            path,
            OWNER,
            Def::GwenSelfCleanse,
            (id, id),
            (0x3800, 712),
            (0x3666, 712),
        );
    } else {
        assert!(active(&m, OWNER, Def::GwenSelfCleanse).is_none());
    }
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}

async fn twirl(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Koshka");
    self_order(&mut d, B);
    walk(&mut d, 2);
    let b = batch(&d.seat, 702);
    let (release, grant, impact, damage, energy, hp, wire) = match q {
        CasualAral => (1, 13, 20, 0xc298c68a, 0x43a98000, 0x4488d397, 7025),
        BlitzBotsSolo => (9, 14, 21, 0xc286244a, 0x43fc0000, 0x44e3fdbb, 7087),
        SoloBotsFold => (8, 13, 20, 0xc2a6aaab, 0x43700000, 0x4423eaab, 7004),
        SoloBots => (10, 14, 20, 0xc2a6aaab, 0x43700000, 0x44212aab, 7036),
        _ => unreachable!(),
    };
    play(&b[release], OWNER, u32::MAX, 1);
    if q != CasualAral {
        cooldown(&b[release + 1], 0x69862fb2, 6.);
    }
    if matches!(q, CasualAral | SoloBots) {
        assert_eq!(b[release - 1], resource(Energy, 0xc2200000, 0));
    } else {
        assert_eq!(b[release + 2], resource(Energy, energy, 1));
    }
    let attacks = Def::KoshkaTwirlEmpoweredAttacks;
    assert_eq!(
        grant_at(b, Def::KoshkaHeroicPerkBloodRush, OWNER, 4194579, 0x4200),
        grant - 2
    );
    assert_eq!(
        grant_at(b, Def::KoshkaBBarrier, OWNER, 4194580, 0x4000),
        grant - 1
    );
    assert_eq!(grant_at(b, attacks, OWNER, 4194583, 0x4400), grant);
    let stacks = b[grant + 1].buff_stack().unwrap();
    assert_eq!(
        (stacks.target, stacks.instance, stacks.count),
        (OWNER, 4194583, 2)
    );
    contact(&d, 702, impact, damage);
    assert_eq!(b[impact + 1], resource(Barrier, 0x42340000, 0));
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        attacks,
        (4194583, wire),
        (0x4400, 782),
        (0x43cd, 783),
    );
    assert_eq!(active(&m, OWNER, attacks).unwrap().stacks, 2);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
    assert_eq!(m.actors[&u32::from(wire_id(d.victim))].hp.to_bits(), hp);
}

async fn fairy_dust(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Flicker");
    self_order(&mut d, B);
    walk(&mut d, 14);
    let (energy, wire, index) = match q {
        CasualAral => (0x43af8000, 7026, 2),
        BlitzBotsSolo => (0x440c4000, 7088, 3),
        SoloBotsFold => (0x43610000, 7010, 2),
        SoloBots => (0x43610000, 7043, 0),
        _ => unreachable!(),
    };
    let b = batch(&d.seat, 711);
    let first = batch(&d.seat, 702);
    if q == CasualAral {
        assert_eq!(b[0], resource(Energy, 0xc28c0000, 0));
        play(&b[1], OWNER, u32::MAX, 1);
    } else {
        play(&first[usize::from(q == SoloBots)], OWNER, u32::MAX, 1);
        cooldown(&b[0], 0x2b5dcf9b, 11.);
        if q == SoloBots {
            assert_eq!(first[0], resource(Energy, 0xc28c0000, 0));
        } else {
            assert_eq!(b[1], resource(Energy, energy, 1));
        }
    }
    let slow = Def::FlickerBSlow;
    let id = if q == SoloBots { 4195846 } else { 4194822 };
    let target = u32::from(wire_id(d.victim));
    for (tick, i) in [(712, 0), (716, index)] {
        assert_eq!(grant_at(batch(&d.seat, tick), slow, target, id, 0x30cd), i);
    }
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        target,
        slow,
        (id, wire),
        (0x30cd, 720),
        (0x30cd, 720),
    );
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}

async fn on_point_contact(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Blackfeather");
    cast(&mut d, B, 2.);
    walk(&mut d, 10);
    let (i, damage, hp, shield_wire, mark_wire) = match q {
        CasualAral => (11, 0xc2b754a6, 0x4486eab6, 7028, 7027),
        BlitzBotsSolo => (12, 0xc2a0f859, 0x44e2507a, 7087, 7088),
        SoloBotsFold => (11, 0xc2c80000, 0x441fc000, 7002, 7003),
        SoloBots => (12, 0xc2c80000, 0x441d0000, 7035, 7037),
        _ => unreachable!(),
    };
    let b = batch(&d.seat, 709);
    let target = u32::from(wire_id(d.victim));
    let mark = Def::BlackfeatherHeartThrob;
    let shield = Def::BlackfeatherSlashBarrier;
    let id = if q == SoloBots { 4195881 } else { 4194857 };
    contact(&d, 709, i, damage);
    let (live, restored) = if q == CasualAral {
        assert_eq!(b[7], resource(SecondaryResource, 0xc2700000, 0));
        assert_eq!(grant_at(b, mark, target, id, 0x4700), 12);
        assert_eq!(b[13], resource(SecondaryResource, 0x42200000, 0));
        assert_eq!(grant_at(b, shield, OWNER, 4194580, 0x4000), 14);
        assert_eq!(b[15], resource(Barrier, 0x43480000, 0));
        ((0x4700, 849), (0x46da, 850))
    } else {
        point_play(
            &batch(&d.seat, 702)[0],
            1,
            [2f32.to_bits(), if q == SoloBots { 0 } else { FLOOR }, 0],
        );
        cooldown(&b[i - 4], 0xc13a92a7, 5.5);
        assert_eq!(grant_at(b, shield, OWNER, 4194580, 0x4000), i - 3);
        assert_eq!(
            b[i - 1 - usize::from(q == SoloBots)],
            resource(SecondaryResource, 0x42200000, 1)
        );
        assert_eq!(b[i + 1], resource(SecondaryResource, 0x42a00000, 1));
        assert_eq!(b[i + 2], resource(Barrier, 0x43480000, 0));
        assert_eq!(grant_at(b, mark, target, id, 0x4400), i + 3);
        ((0x4400, 789), (0x43b3, 789))
    };
    let (_, m) = view(&mut d, path).await;
    timed(&m, path, target, mark, (id, mark_wire), live, restored);
    timed(
        &m,
        path,
        OWNER,
        shield,
        (4194580, shield_wire),
        (0x4000, 749),
        (0x3f66, 749),
    );
    assert_eq!(m.actors[&target].hp.to_bits(), hp);
}

async fn core_collapse(path: Route, q: KnownQueue) {
    let mut d = rank_two(q, "Celeste");
    cast(&mut d, B, 2.);
    walk(&mut d, 30);
    let (i, damage, hp, energy, id, wire) = match q {
        CasualAral => (11, 0xc305adb9, 0x4482305d, 0x43beced9, 588, 588),
        BlitzBotsSolo => (11, 0xc2eabf81, 0x44e0e550, 0x44074d71, 4194820, 7090),
        SoloBotsFold => (10, 0xc311d555, 0x441522fd, 0x438dc3d7, 4194820, 7012),
        SoloBots => (12, 0xc311d555, 0x44125445, 0x438dc3d7, 4195844, 7045),
        _ => unreachable!(),
    };
    let b = batch(&d.seat, 702);
    let relative = matches!(q, CasualAral | SoloBots);
    point_play(
        &b[usize::from(relative)],
        1,
        [2f32.to_bits(), if relative { 0 } else { FLOOR }, 0],
    );
    if relative {
        assert_eq!(b[0], resource(Energy, 0xc2c80000, 0));
    } else {
        assert_eq!(
            b[4],
            resource(
                Energy,
                if q == BlitzBotsSolo {
                    0x44060000
                } else {
                    0x438c0000
                },
                1
            )
        );
    }
    if q != CasualAral {
        cooldown(&b[3 + usize::from(q == SoloBots)], 0x5cfac042, 13.);
    }
    let target = u32::from(wire_id(d.victim));
    contact(&d, 716, i, damage);
    let stun = if q == CasualAral {
        i + 1
    } else {
        i - 3 - usize::from(q == SoloBots)
    };
    assert_eq!(
        grant_at(batch(&d.seat, 716), Def::Stunned, target, id, 0x3c00),
        stun
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        target,
        Def::Stunned,
        (id, wire),
        (0x3c00, 736),
        (0x3266, 736),
    );
    assert_eq!(m.actors[&target].hp.to_bits(), hp);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
}

macro_rules! queue_cases {
    ($name:ident,$queue:ident,$($case:ident),+ $(,)?)=>{
        mod $name {
            use super::*;
            $(async fn $case(path:Route) {super::$case(path,$queue).await;})+
            delivery_routes!($($case),+);
        }
    }
}
queue_cases!(
    aral,
    CasualAral,
    twirl,
    fairy_dust,
    on_point_contact,
    core_collapse
);
queue_cases!(
    fold,
    SoloBotsFold,
    pursuit,
    stormguard,
    cleanse,
    twirl,
    fairy_dust,
    on_point_contact,
    core_collapse
);
queue_cases!(
    blitz,
    BlitzBotsSolo,
    pursuit,
    stormguard,
    cleanse,
    twirl,
    fairy_dust,
    on_point_contact,
    core_collapse
);
queue_cases!(
    rise,
    SoloBots,
    pursuit,
    stormguard,
    cleanse,
    twirl,
    fairy_dust,
    on_point_contact,
    core_collapse
);

// 1104a104 +1303. A capped energy pulse is still delivered. Put the
// cast on two different pulse boundaries and check both allied streams.
async fn capped_skedaddle(path: Route, second: bool) {
    use crate::transport::micro_trace_tests::Observer as Peer;
    let mut d = rank_two(CasualAral, "Gwen");
    d.seat.room.lock().unwrap().world.entities.set_hp(0, 400.);
    d.seat.disconnect();
    d.seat.connect();
    let (mut peer, opening) = Peer::join_with_opening(&d.seat, 2);
    let mut ally = WireClientModel::default();
    ally.ingest(&opening, 701);
    d.order(Command::ActivateHealingFlask { instance: 2000 });
    let flask = Def::ItemHealingFlask;
    // The teammate joining at 701 adds three opening messages ahead of the grant.
    assert_eq!(grant_at(batch(&d.seat, 702), flask, OWNER, 2084, 0x4500), 3);
    let tick = if second { 713 } else { 707 };
    while d.tick() < tick - 1 {
        ally.ingest(&peer.drain(), d.tick());
        d.seat.step(&[]);
    }
    ally.ingest(&peer.drain(), tick - 1);
    self_order(&mut d, B);
    let witnessed = peer.drain();
    for b in [batch(&d.seat, tick), &witnessed] {
        let energy: Vec<_> = b
            .iter()
            .filter(|m| {
                ResourceChange::read(m).is_some_and(|r| r.actor == OWNER && r.resource() == Energy)
            })
            .cloned()
            .collect();
        assert_eq!(
            energy,
            [
                resource(Energy, 0x40875c2a, 0),
                resource(Energy, 0xc2820000, 0)
            ]
        );
        assert_eq!(b[..2], energy);
        let h = hit(&b[if second { 3 } else { 11 }]).unwrap();
        assert_eq!(
            (
                h.source,
                h.target,
                h.operand.to_bits(),
                h.word,
                h.byte,
                h.flag
            ),
            (OWNER, OWNER, 0x41840000, 5, 0, 0)
        );
    }
    ally.ingest(&witnessed, tick);
    let (_, m) = view(&mut d, path).await;
    let remaining = match (path, second) {
        (Live, _) => 0x4500,
        (Seek, false) => 0x44c0,
        (Seek, true) => 0x4473,
        (_, false) => 0x44b3,
        (_, true) => 0x4466,
    };
    let grant = active(&m, OWNER, flask).unwrap();
    assert_eq!(
        (
            grant.prefix.instance,
            grant.wire_instance,
            grant.prefix.duration_bits,
            grant.expires
        ),
        (
            2084,
            2084,
            remaining,
            Some(if matches!(path, Live | Seek) {
                802
            } else {
                801
            })
        )
    );
    assert_eq!(ally.actors[&OWNER].energy.to_bits(), 0x432a0000);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x432a0000);
    assert_eq!(
        m.actors[&OWNER].hp.to_bits(),
        if second { 0x43decb1c } else { 0x43d04000 }
    );
}
async fn first_flask_pulse(path: Route) {
    capped_skedaddle(path, false).await;
}
async fn second_flask_pulse(path: Route) {
    capped_skedaddle(path, true).await;
}

// Fold 7b7b7ff6. A prior witnessed BlockDebuffs is still live at slot reuse.
async fn fold_second_rose(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Blackfeather");
    let id = 4194586;
    let grant =
        crate::abilities::hero_wire::packets::apply_buff(OWNER, OWNER, id, Def::BlockDebuffs, 0.65)
            .unwrap();
    d.seat.room.lock().unwrap().scene_views[0]
        .mirror
        .observe_sent(&grant, 696);
    d.seat.model.ingest(std::slice::from_ref(&grant), 696);
    d.seat.history.insert(0, (696, vec![grant]));
    cast(&mut d, C, 8.);
    walk(&mut d, 3);
    let b = batch(&d.seat, 702);
    point_play(&b[6], 2, [8f32.to_bits(), FLOOR, 0]);
    cooldown(&b[7], 0xc03a9114, 0.2);
    assert_eq!(
        grant_at(b, Def::BlackfeatherUltBonusDefense, OWNER, 4194581, 0x3b33),
        11
    );
    assert_eq!(
        b[12],
        resource(ActorResource::FortifiedHealth, 0x42fa0000, 0)
    );
    let closes: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let u = m.buff_mutation()?;
            (u.instance == id).then_some((i, m.is(Opcode::CancelBuff), u.target, u.change))
        })
        .collect();
    assert_eq!(closes, [(13, true, OWNER, BuffChange::Cancel)]);
    assert_eq!(grant_at(b, Def::BlockDebuffs, OWNER, id, 0x3b33), 14);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(703, f32::from_bits(0xc350a762), 5, 0, 0)]
    );
    let (_, m) = view(&mut d, path).await;
    let restored = if path == Seek {
        (0x3a00, 720)
    } else {
        (0x3933, 718)
    };
    timed(
        &m,
        path,
        OWNER,
        Def::BlockDebuffs,
        (id, if path == Live { 7004 } else { 7003 }),
        (0x3b33, 720),
        restored,
    );
    timed(
        &m,
        path,
        OWNER,
        Def::BlackfeatherUltBonusDefense,
        (4194581, 7002),
        (0x3b33, 720),
        restored,
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44049628);
}

// Blitz 7773eff7. Check the release inside the arc, before the first
// landing packet could hide a spurious 042E correction.
async fn airborne_attack(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Baron");
    cast(&mut d, B, 8.);
    walk(&mut d, 7);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 3);
    point_play(&batch(&d.seat, 702)[0], 2, [8f32.to_bits(), FLOOR, 0]);
    let b = batch(&d.seat, 708);
    assert!(b[0].is(Opcode::AutoActorBounce));
    assert_eq!(
        ActorBounceBody::read_exact_or_padded(&b[0].body).unwrap(),
        ActorBounceBody {
            actor: OWNER,
            height: 3.5,
            duration: f32::from_bits(0x3f1d89d9),
            enabled: 1
        }
    );
    assert_eq!(
        b[1].forced_move().unwrap(),
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Knockback,
            speed: 13.,
            destination: [8., f32::from_bits(FLOOR), 0.]
        }
    );
    cooldown(&b[2], 0x855ebf2f, 19.);
    assert_eq!(b[3], resource(Energy, 0x44070000, 1));
    let release = batch(&d.seat, 710);
    play(&release[14], OWNER, ENEMY, 8);
    assert_eq!(grant_at(release, Def::Revealed, OWNER, 100002, 0x4066), 15);
    assert_eq!(
        grant_at(release, Def::GloballyVisible, OWNER, 100000, 0x4066),
        16
    );
    for (_, b) in d.seat.history.iter().filter(|(t, _)| *t >= 708) {
        assert!(!b.iter().any(|m| m.is(Opcode::MoveToCorrection)
            && PositionBody::read_body(&m.body).unwrap().actor == OWNER));
    }
    let arc = d.seat.model.actors[&OWNER].bounce.as_ref().unwrap();
    assert_eq!(
        (arc.started_at, arc.height.to_bits(), arc.duration.to_bits()),
        (708, 0x40600000, 0x3f1d89d9)
    );
    let (_, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!(
        a.position.map(f32::to_bits),
        [if path == Live { 0 } else { 0x40500000 }, FLOOR, 0]
    );
    assert_eq!(a.energy.to_bits(), 0x44070000);
    let sight = active(&m, OWNER, Def::Revealed).unwrap();
    let expected = match path {
        Live => (100002, 7089, 0x4066, 754),
        Seek => (100002, 100002, 0x4019, 754),
        Observer => (7092, 7092, 0x401a, 755),
        Reconnect => (4194576, 7092, 0x401a, 755),
    };
    assert_eq!(
        (
            sight.prefix.instance,
            sight.wire_instance,
            sight.prefix.duration_bits,
            sight.expires.unwrap()
        ),
        expected
    );
}

delivery_routes!(
    first_flask_pulse,
    second_flask_pulse,
    fold_second_rose,
    airborne_attack
);
