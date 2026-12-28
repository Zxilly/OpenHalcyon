//! Rank-two field and buff lifetimes from d1071df6. Check release ordering
//! before looking at each route's restored handle, duration and deadline.
use super::*;
use ActorResource::Energy;
use rank_delivery::rank_two;
use rank_transitions::self_order;
use retail_boundaries::resource;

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
#[tokio::test]
async fn fold_second_rose() {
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
    for (path, m) in openings(&mut d).await {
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
}

// Blitz 7773eff7. Check the release inside the arc, before the first
// landing packet could hide a spurious 042E correction.
#[tokio::test]
async fn airborne_attack() {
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
    for (path, m) in openings(&mut d).await {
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
}

delivery_routes!(first_flask_pulse, second_flask_pulse);
