//! Seat-specific ordering at release, replacement and restoration.
use super::*;
use halcyon_protocol::BuffStack;
use rank_delivery::rank_two;

#[tokio::test]
async fn repeated_slow() {
    let mut d = rank_two(BlitzBotsSolo, "Karas");
    cast(&mut d, A, 6.);
    walk(&mut d, 4);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_reset_cooldowns(1)
        .unwrap();
    cast(&mut d, A, 6.);
    walk(&mut d, 5);
    let slow = Def::Slow;
    let b = batch(&d.seat, 703);
    assert_eq!(grant_at(b, slow, ENEMY, 4194822, 0x3f00), 8);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [703, 708].map(|t| (t, f32::from_bits(0xc2bbcc68), 10, 1, 0))
    );
    let grants: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(application)
                .filter(move |g| g.target == ENEMY && g.definition == slow.as_raw())
                .map(|g| (*t, g.instance))
        })
        .collect();
    assert_eq!(grants, [(703, 4194822)]);
    for (path, m) in openings(&mut d).await {
        let remaining = if path == Seek {
            (0x3d33, 738)
        } else {
            (0x3e33, 743)
        };
        timed(
            &m,
            path,
            ENEMY,
            slow,
            (4194822, 7086),
            (0x3f00, 738),
            remaining,
        );
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44d4e674);
    }
}

async fn crucible_pair(path: Route) {
    // 8454884c #96600. The immunity follows the barrier write. Neither
    // target has a previous activation to retire.
    let (seat, start) = crate::transport::micro_trace_tests::replay_client_until(
        "aral_crucible_ally_timeout",
        4,
        &[],
    );
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let b = batch(&d.seat, 4);
    let targets = [(OWNER, 2085, 2), (1502, 2087, 5)];
    for (actor, id, index) in targets {
        assert_eq!(grant_at(b, Def::ItemReflexBlock, actor, id, 0x3e00), index);
        assert_eq!(
            b[index + 1],
            ResourceChange {
                actor,
                value: 600.,
                index: ActorResource::Barrier.raw(),
                set_mode: 0,
                flags: [1, 0]
            }
            .message()
        );
        assert_eq!(
            grant_at(b, Def::BlockDebuffs, actor, id + 1, 0x3e00),
            index + 2
        );
        assert!(!records(&d.seat, start).iter().any(|m| {
            m.buff_mutation()
                .is_some_and(|end| end.target == actor && [id, id + 1].contains(&end.instance))
        }));
    }
    let (opening, m) = view(&mut d, path).await;
    for (actor, id, _) in targets {
        for (def, instance) in [(Def::ItemReflexBlock, id), (Def::BlockDebuffs, id + 1)] {
            let delivered = opening
                .iter()
                .filter_map(application)
                .filter(|g| g.target == actor && g.definition == def.as_raw())
                .count();
            if matches!(path, Live | Seek) {
                assert_eq!(delivered, 1);
                timed(
                    &m,
                    path,
                    actor,
                    def,
                    (instance, instance),
                    (0x3e00, 34),
                    (0x3d66, 34),
                );
                assert_eq!(m.actors[&actor].barrier, 600.);
            } else {
                assert_eq!(delivered, 0);
                assert!(active(&m, actor, def).is_none());
            }
        }
    }
}

#[tokio::test]
async fn reap_controller() {
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        SoloBotsFold.as_str(),
        Some(["Baptiste", "Gwen", "Ardan", "Lance", "Lyra", "Ringo"]),
        None,
        Some(FIRST_SEED),
    );
    let mut seat = Client::from_room(SoloBotsFold, rooms, room);
    seat.step(&[]);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let def = Def::BaptistePerkSoulStacks;
    let meter = BuffApplication {
        prefix: BuffPrefix {
            target: OWNER,
            source: OWNER,
            instance: 3150759,
            definition: def.as_raw(),
            duration_bits: 0xbc00,
        },
        extras: Some(BuffExtras {
            stacks: 0,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .unwrap();
    assert_eq!(batch(&d.seat, 1)[0], meter);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BaptisteReap {
                actor: 1,
                change: halcyon_sim::Reap::Death,
            }
            .into(),
        ],
    );
    let reset = BuffStack {
        target: OWNER,
        instance: 3150759,
        count: 0,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let stream: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| {
                    application(m)
                        .is_some_and(|g| g.target == OWNER && g.definition == def.as_raw())
                        || m.buff_stack()
                            .is_some_and(|s| s.target == OWNER && s.instance == 3150759)
                })
                .map(|m| (*t, m))
        })
        .collect();
    assert_eq!(stream, [(1, &meter), (2, &reset)]);
    for (path, m) in openings(&mut d).await {
        if matches!(path, Live | Seek) {
            let g = active(&m, OWNER, def).unwrap();
            assert_eq!(
                (g.prefix.instance, g.wire_instance),
                path.ids(3150759, 7001)
            );
            assert_eq!(
                (g.prefix.duration_bits, g.expires, g.stacks),
                (0xbc00, None, 0)
            );
        } else {
            assert!(active(&m, OWNER, def).is_none());
        }
    }
}

fn lane_swing(d: &mut Duel) -> u32 {
    let minion = {
        let mut r = d.seat.room.lock().unwrap();
        let w = &mut r.world;
        w.practice_spawn_wave();
        let i = w
            .entities
            .iter()
            .position(|u| u.kind == Kind::Minion && u.team != w.entities[0].team)
            .unwrap();
        w.entities[i].type_id = EntityTemplate::LeadMinion.as_raw();
        w.entities.set_position(i, Position { x: 1., y: 0. });
        w.entities[i].bot = false;
        w.entities[i].id
    };
    d.seat.step(&[]);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::Attack {
                source: minion,
                target: 1,
                projectile: None,
            }
            .into(),
        ],
    );
    u32::from(wire_id(minion))
}

fn single_anchor(b: &[Message], actor: u32, index: usize) {
    let anchors: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.is(Opcode::MoveToCorrection)
                && PositionBody::read_body(&m.body).unwrap().actor == actor
        })
        .collect();
    assert_eq!(
        anchors,
        [(
            index,
            &Message::position(u16::try_from(actor).unwrap(), 1., 0.)
        )]
    );
}

#[tokio::test]
async fn ylva_root() {
    let mut d = rank_two(CasualAral, "Ylva");
    cast(&mut d, C, 2.);
    walk(&mut d, 52);
    let actor = lane_swing(&mut d);
    assert_eq!((actor, d.tick()), (2092, 756));
    let b = &d.seat.history.last().unwrap().1;
    play(&b[8], actor, OWNER, 0);
    assert_eq!(grant_at(b, Def::YlvaMineRoot, actor, 4346117, 0x3f33), 9);
    single_anchor(b, actor, 10);
    assert_eq!(grant_at(b, Def::YlvaMineImpact, actor, 30007, 0x2e66), 15);
    assert!(b[16].is(Opcode::HealthImpact));
    assert_eq!(impacts(&d.seat, OWNER, actor), [(756, -450., 0x040a, 1, 0)]);
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            actor,
            Def::YlvaMineRoot,
            (4346117, 7032),
            (0x3f33, 792),
            (0x3f33, 792),
        );
        let s = &m.actors[&actor];
        assert_eq!((s.hp, s.position[0], s.position[2]), (125., 1., 0.));
    }
}

#[tokio::test]
async fn bulwark_contact() {
    let mut d = rank_two(CasualAral, "Lyra");
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 5);
    let actor = lane_swing(&mut d);
    let b = &d.seat.history.last().unwrap().1;
    assert_eq!((actor, d.tick()), (2088, 709));
    play(&b[19], actor, OWNER, 0);
    single_anchor(b, actor, 20);
    assert_eq!(grant_at(b, Def::LyraBulwarkSlow, actor, 30001, 0x3e00), 21);
    assert_eq!(grant_at(b, Def::LyraBulwarkSlow, ENEMY, 30002, 0x3e00), 22);
    assert_eq!(
        grant_at(b, Def::LyraBulwarkImmunity, actor, 30003, 0x4100),
        23
    );
    assert_eq!(hit(&b[24]).unwrap().target, actor);
    assert_eq!(impacts(&d.seat, OWNER, actor), [(709, -160., 10, 1, 0)]);
    assert_eq!(
        grant_at(b, Def::LyraBulwarkImmunity, ENEMY, 30004, 0x4100),
        25
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(709, f32::from_bits(0xc2f470de), 10, 1, 0)]
    );
    for (path, m) in openings(&mut d).await {
        let s = &m.actors[&actor];
        assert_eq!((s.hp, s.position[0], s.position[2]), (415., 1., 0.));
        timed(
            &m,
            path,
            actor,
            Def::LyraBulwarkSlow,
            (30001, 7026),
            (0x3e00, 739),
            (0x3e00, 739),
        );
        timed(
            &m,
            path,
            actor,
            Def::LyraBulwarkImmunity,
            (30003, 7028),
            (0x4100, 759),
            (0x4100, 759),
        );
    }
}

#[tokio::test]
async fn chase_anchor_after_throttle() {
    let mut d = Duel::new(CasualAral, "Ringo", 14.);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 3);
    let r = d.seat.room.lock().unwrap();
    let tick = r.world.tick;
    assert_eq!(tick, 705);
    for age in [7, 8] {
        let mut mirror = crate::replication::mirror::ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(242, 0, OWNER, 4, 16);
        spawn.hp = 600.;
        spawn.max_hp = 600.;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        mirror.observe_sent(&Message::position(1500, 0., 0.), tick - age);
        assert!(mirror.try_emit_tracked_stop(1, Position::default(), tick - 3));
        assert_eq!(mirror.recent_hero_corr(1, tick), age == 7);
        mirror.record_move_issued(1, Position { x: 10., y: 0. }, Some(2), 4., tick);
        let order = ServerMoveBody {
            selector: 16,
            values: [10., 0., 0.],
            flag: 1,
        }
        .encode();
        let mut orders = vec![order.clone()];
        mirror.anchor_aral_pursuits(&r.world, &mut orders);
        if age == 7 {
            assert_eq!(orders, [order]);
        } else {
            assert_eq!(orders, [order, Message::position(1500, 0.82, 0.)]);
        }
    }
}

// A replacement of the same Slow slot requires one explicit retirement.
// Even when an earlier phase has already closed it, the client must see
// exactly one cancellation before the new lease.
#[tokio::test]
async fn blitz_slow_replacement_across_phases() {
    let mut d = rank_two(BlitzBotsSolo, "Karas");
    cast(&mut d, A, 6.);
    walk(&mut d, 4);
    let b = batch(&d.seat, 703);
    let grant = b[grant_at(b, Def::Slow, ENEMY, 4194822, 0x3f00)].clone();
    let mut mirror = crate::replication::mirror::ClientActorMirror::default();
    let mut spawn = HeroSpawnBody::new(242, 0, ENEMY, 5, 17);
    spawn.hp = 600.;
    spawn.max_hp = 600.;
    mirror.observe_declaration(&spawn.encode(), 702, true);
    mirror.observe_sent(&grant, 703);
    let cancel = BuffMutation {
        target: ENEMY,
        instance: 4194822,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .unwrap();
    for closed in [false, true] {
        let mut frame = crate::replication::SeatTickFrame {
            phase5_cleanup_clock: vec![grant.clone()],
            ..Default::default()
        };
        if closed {
            frame.phase4_impacts_health.push(cancel.clone());
        }
        mirror.close_replaced_grants(708, &mut frame, &[Def::Slow]);
        let mut updates = frame.phase4_impacts_health;
        updates.extend(frame.phase5_cleanup_clock);
        assert_eq!(updates, [cancel.clone(), grant.clone()]);
        let mut m = WireClientModel::default();
        m.ingest(&[spawn.encode(), grant.clone()], 703);
        m.ingest(&updates, 708);
        let g = active(&m, ENEMY, Def::Slow).unwrap();
        assert_eq!(
            (g.prefix.instance, g.prefix.duration_bits, g.expires),
            (4194822, 0x3f00, Some(743))
        );
    }
}

delivery_routes!(crucible_pair);

// The two events become separate batches in the same tick. Phase four
// cannot apply the update while phase five still holds its declaration.
#[tokio::test]
async fn split_bleed_updates_follow_their_grant() {
    use halcyon_sim::{ActiveSimBuff, SimBuffKind};
    let mut d = Duel::new(CasualAral, "Fortress", 3.);
    let buff = ActiveSimBuff {
        source: 1,
        target: 2,
        instance: 18971,
        kind: SimBuffKind::FortressBleeding,
        remaining_seconds: 5.,
        stacks: 1,
    };
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BuffApplied {
                projectile: None,
                buff,
            }
            .into(),
            CombatEvent::BuffUpdated {
                target: 2,
                instance: 18971,
                remaining_seconds: Some(5.),
                stacks: Some(3),
            }
            .into(),
        ],
    );
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::FortressBleeding, ENEMY, 18971, 0x4500);
    assert!(b[i + 1].is(Opcode::ModifyBuffDuration));
    let duration = b[i + 1].buff_mutation().unwrap();
    assert_eq!(
        (duration.target, duration.instance, duration.change),
        (ENEMY, 18971, BuffChange::Duration(5.))
    );
    assert!(b[i + 2].is(Opcode::ModifyBuffStack));
    let stack = b[i + 2].buff_stack().unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (ENEMY, 18971, 3)
    );
    for path in [Live, Seek] {
        let (_, m) = view(&mut d, path).await;
        timed(
            &m,
            path,
            ENEMY,
            Def::FortressBleeding,
            (18971, 7023),
            (0x4500, 802),
            (0x4500, 802),
        );
        assert_eq!(active(&m, ENEMY, Def::FortressBleeding).unwrap().stacks, 3);
    }
}
