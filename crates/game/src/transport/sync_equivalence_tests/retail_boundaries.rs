//! Delivery boundaries for fractional Rise payments, visible movement and ARAL releases.
use super::*;
use rank_delivery::rank_two;

pub(super) fn resource(kind: ActorResource, bits: u32, set_mode: u8) -> Message {
    ResourceChange {
        actor: OWNER,
        index: kind.raw(),
        value: f32::from_bits(bits),
        set_mode,
        flags: if kind == ActorResource::SpendableGold {
            [0, 0]
        } else {
            [1, 0]
        },
    }
    .message()
}

fn declaration(b: &[Message]) -> HeroSpawnBody {
    b.iter()
        .rev()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .find(|h| h.actor == OWNER)
        .unwrap()
}

struct Ledger {
    hero: &'static str,
    level: u8,
    initial: u32,
    tick: u64,
    payments: usize,
    due: usize,
    cost: f32,
    carry: u32,
}

async fn growth(path: Route, ledger: Ledger) {
    let Ledger {
        hero,
        level,
        initial,
        tick,
        payments,
        due,
        cost,
        carry,
    } = ledger;
    let mut d = interruptions::rise(hero);
    let split = hero == "Varya";
    let period = if split { 2 } else { TICK_HZ };
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.practice_add_levels(1, level - 1).unwrap();
        r.world.entities.set_xp(0, f32::from_bits(initial));
        // The starting balance already includes any partial second in the sample.
        r.world.tick = tick - tick % TICK_HZ;
    }
    d.seat.disconnect();
    d.seat.connect();
    d.seat.room.lock().unwrap().world.tick = tick;
    let start = d.seat.history.len();
    let checkpoint = match hero {
        "Inara" => Some((10, 0x43510000)),
        "Varya" if level == 5 => Some((23, 0x4301a8f6)),
        _ => None,
    };
    let (gold, xp) = if split {
        (0x3e99999a, 0x3d75c290)
    } else {
        (0x40400000, 0x3f19999a)
    };
    let mut expected = Vec::new();
    for n in 1..=payments {
        walk(&mut d, period as usize);
        let t = tick + n as u64 * period;
        expected.push((t, resource(ActorResource::SpendableGold, gold, 0)));
        expected.push((t, resource(ActorResource::Experience, xp, 0)));
        if n == due {
            expected.push((
                t,
                LevelUpBody {
                    actor: OWNER,
                    operand: 1,
                }
                .encode_padded(),
            ));
            expected.push((
                t,
                AttributeChange {
                    actor: OWNER,
                    source: u32::MAX,
                    value: cost + 16.,
                    index: 39,
                    layer: 0,
                    set_mode: 1,
                }
                .message(),
            ));
        }
        assert_eq!(
            d.seat.model.actors[&OWNER].level,
            f32::from(level + u8::from(n >= due))
        );
        if let Some((_, bits)) = checkpoint.filter(|(at, _)| *at == n) {
            let h = declaration(&seek(&d, t));
            assert_eq!(
                (h.xp.to_bits(), h.level, h.xp_required),
                (bits, f32::from(level), cost)
            );
        }
    }
    let actual: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| {
                    ResourceChange::read(m).is_some_and(|c| {
                        c.actor == OWNER
                            && matches!(
                                c.resource(),
                                ActorResource::SpendableGold | ActorResource::Experience
                            )
                    }) || (m.is(Opcode::LevelUp)
                        && LevelUpBody::read_exact_or_padded(&m.body).unwrap().actor == OWNER)
                        || AttributeChange::read(m)
                            .is_some_and(|a| a.actor == OWNER && a.index == 39)
                })
                .map(move |m| (*t, m.clone()))
        })
        .collect();
    assert_eq!(actual, expected);
    // The live handler does not store XP. Read the authoritative word from
    // the seat's corresponding declaration as well as each fresh scene.
    assert_eq!(declaration(&seek(&d, d.tick())).xp.to_bits(), carry);
    let (b, m) = view(&mut d, path).await;
    let h = declaration(&b);
    let final_level = f32::from(level + 1);
    assert_eq!(m.actors[&OWNER].level, final_level);
    assert_eq!(
        (h.xp.to_bits(), h.level, h.xp_required),
        if path == Live {
            (initial, f32::from(level), cost)
        } else {
            (carry, final_level, cost + 16.)
        }
    );
}

// +1219 Easy. A four-ULP deficit at 920 s delays the 926 s level by a second.
async fn inara_926(path: Route) {
    growth(
        path,
        Ledger {
            hero: "Inara",
            level: 10,
            initial: 0x434afffc,
            tick: 18200,
            payments: 16,
            due: 16,
            cost: 212.,
            carry: 0x3f199c00,
        },
    )
    .await;
}
// +1219 Very Hard. The 23rd pulse rounds to the checkpoint word. Keeping
// the unrounded balance defers eligibility from 433.9 to 434.0 seconds.
async fn varya_434(path: Route) {
    growth(
        path,
        Ledger {
            hero: "Varya",
            level: 5,
            initial: 0x430047ae,
            tick: 8552,
            payments: 64,
            due: 64,
            cost: 132.,
            carry: 0x3df5c200,
        },
    )
    .await;
}
async fn varya_borrowed_pulse(path: Route) {
    growth(
        path,
        Ledger {
            hero: "Varya",
            level: 1,
            initial: 0x4287cccd,
            tick: 800,
            payments: 10,
            due: 3,
            cost: 68.,
            carry: 0x3f00001a,
        },
    )
    .await;
}
// c65272bb #1517, chunks 7–8. Subtracting before the credit loses low bits.
async fn tony_credit_order(path: Route) {
    growth(
        path,
        Ledger {
            hero: "Tony",
            level: 1,
            initial: 0x427bfffb,
            tick: 1400,
            payments: 10,
            due: 10,
            cost: 68.,
            carry: 0x3f7ffe00,
        },
    )
    .await;
}

async fn anchors(mut d: Duel, path: Route, expected: &[(u64, usize, u32, u32)], end: [u32; 2]) {
    let actual: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 702)
        .flat_map(|(t, b)| {
            b.iter()
                .enumerate()
                .filter(|(_, m)| m.is(Opcode::MoveToCorrection))
                .filter_map(move |(i, m)| {
                    let p = PositionBody::read_body(&m.body).unwrap();
                    (p.actor == OWNER).then_some((*t, i, p.x.to_bits(), p.y.to_bits()))
                })
        })
        .collect();
    assert_eq!(actual, expected);
    let (_, _, x, z) = *expected.last().unwrap();
    let [x, z] = if path == Live { [x, z] } else { end };
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), [x, FLOOR, z]);
}

async fn pursuit(path: Route, long: bool) {
    let mut d = rank_two(BlitzBotsSolo, "Catherine");
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 2);
    d.order(Command::MoveTo(Position { x: 15., y: 0. }));
    walk(&mut d, if long { 16 } else { 5 });
    let b = batch(&d.seat, 702);
    play(&b[2], OWNER, u32::MAX, 1);
    cooldown(&b[3], 0x72c2bc67, 15.);
    assert_eq!(b[4], resource(ActorResource::Energy, 0x43b00000, 1));
    assert_eq!(
        grant_at(
            b,
            Def::CatherineMercilessPursuitStun,
            OWNER,
            0x400117,
            0x3e00
        ),
        5
    );
    let steps = [
        (709, 0, 0x3fe0882b, 0xbbcd5b35),
        (714, 0, 0x406332d6, 0xbc4fcb91),
        (719, 0, 0x40ab10ca, 0xbc9c74c4),
    ];
    if long {
        anchors(d, path, &steps, [0x40c20d56, 0xbcb17ac2]).await;
    } else {
        anchors(d, path, &steps[..1], [0x400740a2, 0xbbf76732]).await;
    }
}
async fn pursuit_first_correction(path: Route) {
    pursuit(path, false).await;
}
async fn pursuit_continuous_walk(path: Route) {
    pursuit(path, true).await;
}

async fn carrier(path: Route, long: bool) {
    let mut d = rank_two(BlitzBotsSolo, "Grumpjaw");
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::Entity(d.victim),
    });
    walk(&mut d, 16);
    play(&batch(&d.seat, 702)[0], OWNER, ENEMY, 3);
    let release = batch(&d.seat, 711);
    cooldown(&release[9], 0x105f6a39, 60.);
    assert_eq!(release[10], resource(ActorResource::Energy, 0x43ab0000, 1));
    assert_eq!(
        grant_at(release, Def::GrumpjawEating, OWNER, 0x40014b, 0x4200),
        11
    );
    assert_eq!(
        grant_at(release, Def::GrumpjawEaten, ENEMY, 0x40024c, 0x4200),
        12
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(711, f32::from_bits(0xc3b871e6), 10, 1, 0)]
    );
    // Give the carrier a real boost outside the replicated stat layers.
    {
        let mut r = d.seat.room.lock().unwrap();
        let w = &mut r.world;
        let origin = w.entities.position(0);
        let base = w.entities.position(2);
        w.entities.set_position(0, base);
        w.entities.set_gold(0, 5000);
        let item = w
            .purchase(1, BasicItem::SprintBoots)
            .unwrap()
            .granted
            .instance;
        w.entities.set_position(0, origin);
        w.activate_sprint_boots(1, item).unwrap();
    }
    d.order(Command::MoveTo(Position { x: 15., y: 0. }));
    walk(&mut d, if long { 16 } else { 8 });
    let steps = [
        (724, 0, 0x3fef5bc5, 0xbbdaeaa6),
        (730, 7, 0x406fe44d, 0xbc5b6786),
    ];
    if long {
        anchors(d, path, &steps, [0x40ab2543, 0xbc9c877f]).await;
    } else {
        anchors(d, path, &steps[..1], [0x403384d4, 0xbc242ffd]).await;
    }
}
async fn devour_first_correction(path: Route) {
    carrier(path, false).await;
}
async fn devour_continuous_walk(path: Route) {
    carrier(path, true).await;
}

#[tokio::test]
async fn published_leg() {
    let mut d = rank_two(SoloBots, "Inara");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: 9., y: 0. });
    d.order(Command::Attack(d.victim));
    walk(&mut d, 4);
    let ground = 0x3d75be29;
    assert_eq!(
        batch(&d.seat, 702)[0],
        ServerMoveBody {
            selector: 14,
            values: [9., f32::from_bits(ground), 0.],
            flag: 1
        }
        .encode()
    );
    // Retain the receiver's previous pursuit corner while the simulation
    // steps towards a different goal. Prediction still points at the old origin.
    {
        let mut r = d.seat.room.lock().unwrap();
        let r = &mut *r;
        let mirror = &mut r.scene_views[0].mirror;
        let old = Position { x: 1., y: 4. };
        let t = r.world.tick;
        mirror.record_move_issued(1, old, Some(6), 4., t - 1);
        let actor = mirror.get_mut(1).unwrap();
        let h = actor.hero.as_mut().unwrap();
        h.position = [1., f32::from_bits(ground), 0.];
        h.waypoint = Some(old);
        actor.predicted_pos = Position::default();
        mirror.observe_published_walks(&r.world);
        let hero = mirror.get(1).unwrap().hero.as_ref().unwrap();
        assert_eq!(
            hero.position.map(f32::to_bits),
            [1f32.to_bits(), ground, 0.2f32.to_bits()]
        );
        assert_eq!(hero.waypoint, Some(old));
    }
    for (path, m) in openings(&mut d).await {
        assert_eq!(
            m.actors[&OWNER].position.map(f32::to_bits),
            if path == Live {
                [0, ground, 0]
            } else {
                [1f32.to_bits(), ground, 0]
            }
        );
    }
}

pub(super) fn grants(b: &[Message], def: Def) -> Vec<(u32, u16)> {
    b.iter()
        .filter_map(application)
        .filter(|g| g.target == OWNER && g.definition == def.as_raw())
        .map(|g| {
            assert_eq!(g.source, OWNER);
            (g.instance, g.duration_bits)
        })
        .collect()
}

// 36d93919 #22186..22406. Allocation precedes expiry on the 30th tick.
// A fresh scene declares only the newest stance. Seek retains both live grants.
async fn strafe(path: Route, delay: usize, observer: u32) {
    const OPENING: u32 = 0x3011c2;
    const NEXT: u32 = 100008;
    let mut d = rank_two(CasualAral, "SAW");
    d.order(Command::Attack(d.victim));
    walk(&mut d, 9);
    d.order(Command::Stop);
    walk(&mut d, delay - 11);
    d.order(Command::Attack(d.victim));
    let second = if delay <= 30 { NEXT } else { OPENING };
    for (tick, index, selector, id, spin) in [
        (702, 7, 9, OPENING, 100002),
        (702 + delay as u64, 0, 10, second, 100007),
    ] {
        let b = batch(&d.seat, tick);
        play(&b[index], OWNER, ENEMY, selector);
        assert_eq!(b[index + 1], Message::position(1500, 0., 0.));
        assert_eq!(
            grant_at(b, Def::Revealed, OWNER, spin - 1, 0x4066),
            index + 2
        );
        assert_eq!(
            grant_at(b, Def::GloballyVisible, OWNER, spin - 2, 0x4066),
            index + 3
        );
        let stance = &b[index + 4];
        assert!(stance.is(Opcode::ApplyBuffExtended));
        let Fields::BuffApplication(g) = stance.fields().unwrap() else {
            unreachable!()
        };
        assert_eq!(
            g.prefix,
            BuffPrefix {
                target: OWNER,
                source: OWNER,
                instance: id,
                definition: Def::SawStrafe.as_raw(),
                duration_bits: 0x3e00
            }
        );
        assert_eq!(
            g.extras,
            Some(BuffExtras {
                stacks: 1,
                words: [0, 0, ENEMY, 0]
            })
        );
        assert_eq!(
            grant_at(b, Def::SawHeroicPerkSpinUp, OWNER, spin, 0x4300),
            index + 5
        );
    }
    let (b, m) = view(&mut d, path).await;
    let expected = match path {
        Live => vec![(OPENING, 0x3e00), (second, 0x3e00)],
        Seek if delay == 29 => vec![(NEXT, 0x3e00), (OPENING, 0x2a66)],
        Seek => vec![(second, 0x3e00)],
        Observer => vec![(observer, 0x3e00)],
        Reconnect => vec![(OPENING, 0x3e00)],
    };
    assert_eq!(grants(&b, Def::SawStrafe), expected);
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x448d4b98);
}
async fn strafe_before_expiry(path: Route) {
    strafe(path, 29, 7026).await;
}
async fn strafe_expiry_tick(path: Route) {
    strafe(path, 30, 7035).await;
}
async fn strafe_reclaimed(path: Route) {
    strafe(path, 31, 7033).await;
}

// ff8a37e1 +1261. Reproduce the capped-credit order at rank two on
// both the first and second post-activation healing pulses.
async fn flask(path: Route, second: bool) {
    let mut d = rank_two(CasualAral, "Lorelai");
    d.seat.room.lock().unwrap().world.entities.set_hp(0, 400.);
    d.seat.disconnect();
    d.seat.connect();
    d.order(Command::ActivateHealingFlask { instance: 2000 });
    walk(&mut d, if second { 10 } else { 4 });
    cast(&mut d, A, 4.);
    let activation = batch(&d.seat, 702);
    assert_eq!(
        grant_at(activation, Def::ItemHealingFlask, OWNER, 2084, 0x4500),
        0
    );
    assert_eq!(
        activation[8],
        resource(ActorResource::Barrier, 0x435c0000, 0)
    );
    let pulse = resource(ActorResource::Energy, 0x4101999a, 0);
    assert_eq!(activation[10], pulse);
    let t = if second { 713 } else { 707 };
    let b = batch(&d.seat, t);
    assert_eq!(b[0], pulse);
    assert_eq!(b[1], resource(ActorResource::Energy, 0xc28c0000, 0));
    point_play(&b[2], 0, [4f32.to_bits(), 0x3d192e1f, 0]);
    assert_eq!(b[3], Message::position(1500, 0., 0.));
    assert_eq!(grant_at(b, Def::Revealed, OWNER, 30000, 0x4066), 4);
    let h = hit(&b[if second { 17 } else { 25 }]).unwrap();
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
    let (b, m) = view(&mut d, path).await;
    let remaining = match (path, second) {
        (Live, _) => 0x4500,
        (Seek, false) => 0x44c0,
        (Seek, true) => 0x4473,
        (_, false) => 0x44b3,
        (_, true) => 0x4466,
    };
    assert_eq!(grants(&b, Def::ItemHealingFlask), [(2084, remaining)]);
    let actor = &m.actors[&OWNER];
    assert_eq!(actor.energy.to_bits(), 0x43be0000);
    assert_eq!(
        actor.hp.to_bits(),
        if second { 0x43df80aa } else { 0x43d04000 }
    );
}
async fn flask_first_release(path: Route) {
    flask(path, false).await;
}
async fn flask_second_release(path: Route) {
    flask(path, true).await;
}

delivery_routes!(
    inara_926,
    varya_434,
    varya_borrowed_pulse,
    tony_credit_order,
    pursuit_first_correction,
    pursuit_continuous_walk,
    devour_first_correction,
    devour_continuous_walk,
    strafe_before_expiry,
    strafe_expiry_tick,
    strafe_reclaimed,
    flask_first_release,
    flask_second_release
);
