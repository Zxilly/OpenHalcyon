//! Lane attacks from the official captures. Fixtures bind the recording's
//! handles to the shorter setup. Here the logical and rewritten handles are
//! fixed too, including the fresh seat's residual sight timer.
use super::*;

#[derive(Debug, PartialEq)]
enum Contact {
    Swing(u8),
    Anchor(u32, u32),
    Sight(u32),
    Strike(u32, u16, u8),
    Vamp(u32),
    Mark(u32),
}
use Contact::*;

fn lane(id: &str, target: u32) -> (Duel, usize) {
    let (seat, start) = replay_client(id);
    let (enemy, victim) = {
        let r = seat.room.lock().unwrap();
        let i = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == target)
            .unwrap();
        (i, r.world.entities[i].id)
    };
    (
        Duel {
            seat,
            source: 1,
            victim,
            enemy,
        },
        start,
    )
}

struct Opening {
    id: &'static str,
    target: u32,
    hp: u32,
    // Original release, wire reservation, spectator and new seat.
    sight: [u32; 4],
    steps: &'static [(u64, Contact)],
}

async fn first(path: Route, case: Opening) -> WireClientModel {
    let target = case.target;
    let (mut d, start) = lane(case.id, target);
    let mut actual = vec![];
    for (tick, b) in &d.seat.history[start..] {
        for m in b {
            let step = if m.is(Opcode::PlayTargetAbility) {
                let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                if p.actor != OWNER {
                    continue;
                }
                assert_eq!(p.target, target);
                Swing(p.selector)
            } else if m.is(Opcode::MoveToCorrection) {
                let p = PositionBody::read_body(&m.body).unwrap();
                if p.actor != OWNER {
                    continue;
                }
                Anchor(p.x.to_bits(), p.y.to_bits())
            } else if let Some(g) = application(m) {
                if g.target == OWNER && matches!(g.definition, 61 | 66) {
                    assert!(m.is(Opcode::ApplyBuffCompact));
                    assert_eq!(
                        (g.source, g.definition, g.duration_bits),
                        (OWNER, 61, 0x4066)
                    );
                    Sight(g.instance)
                } else if g.target == target && g.definition == 641 {
                    assert!(m.is(Opcode::ApplyBuffCompact));
                    assert_eq!((g.source, g.duration_bits), (OWNER, 0x4700));
                    Mark(g.instance)
                } else {
                    continue;
                }
            } else if let Some(h) = hit(m) {
                if (h.source, h.target) == (OWNER, target) {
                    assert_eq!(h.flag, 0);
                    Strike(h.operand.to_bits(), h.word, h.byte)
                } else if h.target == OWNER && (h.operand > 0. || h.source == u32::MAX) {
                    assert_eq!((h.source, h.word, h.byte, h.flag), (u32::MAX, 5, 0, 0));
                    Vamp(h.operand.to_bits())
                } else {
                    continue;
                }
            } else {
                continue;
            };
            actual.push((*tick, step));
        }
    }
    assert_eq!(actual, case.steps);
    let tick = case.steps[0].0;
    assert_eq!(d.tick(), tick + 13);
    let (_, m) = view(&mut d, path).await;
    let [logical, sent, observer, rejoin] = case.sight;
    let (id, wire, duration) = match path {
        Live => (logical, sent, 0x4066),
        Seek => (logical, logical, 0x3e32),
        Observer => (observer, observer, 0x3e33),
        Reconnect => (4194576, rejoin, 0x3e33),
    };
    let sight = active(&m, OWNER, Def::Revealed).unwrap();
    assert_eq!(
        sight.prefix,
        BuffPrefix {
            target: OWNER,
            source: OWNER,
            instance: id,
            definition: 61,
            duration_bits: duration
        }
    );
    assert_eq!(
        (sight.wire_instance, sight.expires),
        (wire, Some(tick + 44))
    );
    assert!(active(&m, OWNER, Def::GloballyVisible).is_none());
    // The Rise minion was originally declared outside seat sight. Only
    // a fresh declaration has a health baseline for its delta.
    let hp = if d.seat.queue == SoloBots && path == Live {
        0
    } else {
        case.hp
    };
    assert_eq!(m.actors[&target].hp.to_bits(), hp);
    m
}

async fn vox_resonance_vamp(path: Route) {
    first(
        path,
        Opening {
            id: "aral_vox_strike_tank_12886",
            target: 2085,
            hp: 0x43bf8000,
            sight: [101404, 8444, 8489, 8496],
            steps: &[
                (310, Swing(10)),
                (310, Anchor(0x42242a09, 0x4079bfe6)),
                (310, Sight(101404)),
                (316, Strike(0xc29e0000, 5, 0)),
                (316, Vamp(0x407ccccd)),
                (316, Strike(0xc2080000, 1, 1)),
                (316, Vamp(0x3fd9999a)),
            ],
        },
    )
    .await;
}

async fn assisted_inara(path: Route) {
    first(
        path,
        Opening {
            id: "rise_solo_inara_strike_ranged_18079",
            target: 2203,
            hp: 0x43c2999a,
            sight: [100635, 7600, 7603, 7604],
            steps: &[
                (442, Swing(10)),
                (442, Sight(100635)),
                (446, Strike(0xc2ab999a, 5, 0)),
            ],
        },
    )
    .await;
}

async fn first_tank_mark(path: Route) {
    let m = first(
        path,
        Opening {
            id: "aral_blackfeather_strike_tank_20586",
            target: 2085,
            hp: 0x42effbfc,
            sight: [101404, 8445, 8487, 8494],
            steps: &[
                (310, Swing(8)),
                (310, Anchor(0xc21dee1b, 0x4091f698)),
                (310, Sight(101404)),
                (314, Strike(0xc2ea0000, 5, 0)),
                (314, Mark(4344361)),
            ],
        },
    )
    .await;
    timed(
        &m,
        path,
        2085,
        Def::BlackfeatherHeartThrob,
        (4344361, 8463),
        (0x4700, 454),
        (0x468d, 455),
    );
}

async fn first_lead_mark(path: Route) {
    let m = first(
        path,
        Opening {
            id: "aral_blackfeather_strike_lead_20918",
            target: 2089,
            hp: 0x43e18e34,
            sight: [101497, 8542, 8584, 8593],
            steps: &[
                (350, Swing(8)),
                (350, Anchor(0xc221faa7, 0x409c0a1c)),
                (350, Sight(101497)),
                (354, Strike(0xc2ea0000, 5, 0)),
                (354, Mark(4345385)),
            ],
        },
    )
    .await;
    timed(
        &m,
        path,
        2089,
        Def::BlackfeatherHeartThrob,
        (4345385, 8560),
        (0x4700, 494),
        (0x468d, 495),
    );
}

const VAMP_LEAD: &str = "aral_blackfeather_strike_lead_17383";
async fn retail_heartthrob_impacts(path: Route) {
    let mut m = first(
        path,
        Opening {
            id: VAMP_LEAD,
            target: 2089,
            hp: 0x44190000,
            sight: [101496, 8540, 8583, 8593],
            steps: &[
                (350, Swing(8)),
                (350, Anchor(0xc0e145a2, 0x409611ac)),
                (350, Sight(101496)),
                (353, Strike(0xc3360000, 5, 0)),
                (353, Vamp(0x4191999a)),
                (353, Mark(4345385)),
            ],
        },
    )
    .await;
    timed(
        &m,
        path,
        2089,
        Def::BlackfeatherHeartThrob,
        (4345385, 8558),
        (0x4700, 493),
        (0x4680, 493),
    );
    // 8454884c, Blackfeather 1505 -> lead 5002. Feed the recorded follow-up
    // impacts to each handler, with only the actor IDs rebound. Keep the
    // intervening ability damage and exclude other actors' return fire.
    // Wave 47 CX1: continuing this L6 [505,500,460,463,458] replay for
    // 29 ticks without the intervening cast pays c0e8ba2e and c168ba2e
    // (10,1,0) AFTER the weapon hits, vamp 3f3a2e8b/3fba2e8b. Retail
    // #17591..92 and #17724..25 pay the pairs below before weapon damage.
    for (tick, damage, word, byte, hp, vamp) in [
        (367, 0xc0e8ba2f, 16, 1, 0x44172e8c, 0x3f3a2e8c),
        (367, 0xc2e38000, 79, 0, 0x43f57d18, 0x41360000),
        (367, 0xc2700000, 67, 1, 0x43d77d18, 0x40c00000),
        (381, 0xc168ba2f, 16, 1, 0x43d03747, 0x3fba2e8c),
        (381, 0xc3360000, 5, 0, 0x436a6e8e, 0x40ee8150),
    ] {
        let pair = [
            Message::health_impact(2089, OWNER, f32::from_bits(damage), word, byte, 0),
            Message::health_impact(OWNER, u32::MAX, f32::from_bits(vamp), 5, 0, 0),
        ];
        let before = m.actors[&OWNER].hp;
        let limit = m.actors[&OWNER].full().unwrap().hp;
        m.ingest(&pair, tick);
        assert_eq!(m.actors[&2089].hp.to_bits(), hp);
        assert_eq!(
            m.actors[&OWNER].hp.to_bits(),
            (before + f32::from_bits(vamp)).min(limit).to_bits()
        );
    }
}
async fn heartthrob_stack_cap(path: Route) {
    const HEARTTHROB: u8 = 1;
    let (mut d, start) = lane(VAMP_LEAD, 2089);
    let stacks = |d: &Duel| {
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .kit_mark_stacks(d.victim, HEARTTHROB)
    };
    let mark = |m: &WireClientModel| active(m, 2089, Def::BlackfeatherHeartThrob).unwrap();
    let b = mark(&d.seat.model);
    assert_eq!(
        (
            b.prefix.instance,
            b.wire_instance,
            b.stacks,
            b.prefix.duration_bits
        ),
        (4345385, 8558, 1, 0x4700)
    );
    for (tick, prior) in [(367, 1), (381, 2)] {
        while d.tick() < tick - 1 {
            d.seat.step(&[]);
        }
        assert_eq!(stacks(&d), prior);
        d.seat.step(&[]);
        assert_eq!(stacks(&d), 2);
        assert_eq!(mark(&d.seat.model).stacks, 2);
    }
    let plays: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .map(move |m| {
                    (
                        *t,
                        PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap(),
                    )
                })
        })
        .filter(|(_, p)| p.actor == OWNER)
        .map(|(t, p)| (t, p.target, p.selector))
        .collect();
    assert_eq!(plays, [(350, 2089, 8), (364, 2089, 7), (378, 2089, 8)]);
    let (_, m) = view(&mut d, path).await;
    let b = mark(&m);
    let (id, wire) = path.ids(4345385, 8558);
    assert_eq!(
        (
            b.prefix.target,
            b.prefix.source,
            b.prefix.instance,
            b.wire_instance,
            b.stacks
        ),
        (2089, OWNER, id, wire, 2)
    );
}

delivery_routes!(
    vox_resonance_vamp,
    assisted_inara,
    first_tank_mark,
    first_lead_mark,
    retail_heartthrob_impacts,
    heartthrob_stack_cap
);
