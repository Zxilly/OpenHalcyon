//! ARAL 04. The five Gauntlets include a collapse, a sloping landing,
//! two opening impacts and three later crossings at different ranks.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ZoneAction};

type Original = BTreeMap<usize, Message>;

fn fixture() -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/ardan_gauntlet.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}
fn prepare(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    orig: &Original,
    n: usize,
    rank: u8,
) -> Position {
    let start = PositionBody::read_body(&orig[&(n + 1)].body).unwrap();
    let warning = spawn(&orig[&(n + 3)]).unwrap();
    let aim = PlayPointAbilityBody::read_exact_or_padded(&orig[&n].body).unwrap();
    // Hero 1500's skin in #605 is inherited by the arena only.
    r.scene_views[0].declarations(&[HeroSpawnBody::new(
        EntityTemplate::Ardan.as_raw().into(),
        0x0f1a_8a52,
        1500,
        0,
        16,
    )
    .encode()]);
    r.world.entities.set_ability_ranks(0, [1, 1, rank]);
    // Restore the lane's prior tower losses. In particular, the tower at
    // (17.06,1.93) fell at #64394 before the leap to (21.61,6.50).
    for (_, msg) in orig.range(..n).filter(|(_, m)| m.is(Opcode::ActorDeath)) {
        let victim = halcyon_protocol::DeathBody::read_body(&msg.body)
            .unwrap()
            .victim;
        let Some(idx) = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == victim)
        else {
            continue;
        };
        assert_eq!(r.world.entities[idx].kind, Kind::Tower);
        r.world.entities.set_hp(idx, 0.);
    }
    for i in 1..6 {
        r.world.entities.set_position(i, Position { x: 48., y: 2. });
    }
    r.world
        .command(
            1,
            halcyon_sim::Command::MoveTo(Position {
                x: warning.forward[0],
                y: 4. + warning.forward[2],
            }),
        )
        .unwrap();
    advance(r, rx, 2);
    r.world.command(1, halcyon_sim::Command::Stop).unwrap();
    r.world.entities.set_position(
        0,
        Position {
            x: start.x,
            y: start.y,
        },
    );
    let request = RequestPointAbilityBody {
        coordinates: aim.coordinates,
        selector: aim.selector,
    }
    .encode_padded();
    assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request], "#{n}");
    Position {
        x: aim.coordinates[0],
        y: aim.coordinates[2],
    }
}
fn child(sent: &[Message], template: Child) -> Option<(usize, EntitySpawnBody)> {
    sent.iter().enumerate().find_map(|(idx, m)| {
        spawn(m)
            .filter(|b| b.template == u32::from(template.as_raw()))
            .map(|b| (idx, b))
    })
}
fn circular_zone(sent: &[Message], arena: u32, recorded: &Message) -> u32 {
    let mut zones = sent.iter().filter_map(Message::zone_action);
    let Some(ZoneAction::Create {
        id,
        source,
        anchor,
        parameters,
        flag,
        suffix,
    }) = zones.next()
    else {
        panic!("missing 0421")
    };
    let Some(ZoneAction::Create {
        parameters: expected,
        flag: want,
        suffix: padding,
        ..
    }) = recorded.zone_action()
    else {
        unreachable!()
    };
    assert_eq!((source, anchor, flag), (1500, arena, want));
    assert_eq!(&parameters[..2], &expected[..2]);
    assert!((f32::from_bits(parameters[2]) - f32::from_bits(expected[2])).abs() < 0.0005);
    assert!(padding.iter().chain(suffix).all(|&b| b == 0));
    assert!(zones.next().is_none());
    id
}

fn check_spawn(sent: &[Message], orig: &Original, n: usize, count: usize) -> (usize, u32) {
    let expected = spawn(&orig[&n]).unwrap();
    let template = if count == 1 {
        Child::ArdanArenaWarningIndicator
    } else {
        Child::ArdanArena
    };
    let (at, actual) = child(sent, template).unwrap_or_else(|| panic!("#{n} missing {template:?}"));
    assert!(
        crate::transport::recording::is_recordable_message(sent[at].clone()),
        "#{n}"
    );
    assert_eq!(actual.skin, expected.skin, "#{n}");
    assert_eq!(actual.owner_actor(), expected.owner_actor());
    assert_eq!(actual.visibility_mask, expected.visibility_mask);
    for (a, b) in actual.position.into_iter().zip(expected.position) {
        assert!((a - b).abs() < 0.0001, "#{n} {a} != {b}");
    }
    assert_eq!(actual.forward[1].to_bits(), expected.forward[1].to_bits());
    for (a, b) in actual.forward.into_iter().zip(expected.forward) {
        assert!((a - b).abs() < 0.0005, "#{n} {a} != {b}");
    }
    for k in 1..=count {
        let a = grant(&sent[at + k]).unwrap().prefix;
        let b = grant(&orig[&(n + k)]).unwrap().prefix;
        assert_eq!(
            (a.target, a.source, a.definition, a.duration_bits),
            (actual.actor, 1500, b.definition, b.duration_bits),
            "#{n}+{k}"
        );
    }
    (at, actual.actor)
}

const CASTS: [(usize, usize, u8); 5] = [
    (22517, 22708, 1),
    (43528, 43715, 2),
    (65701, 65986, 3),
    (83597, 83773, 3),
    (97459, 97761, 3),
];
#[tokio::test]
async fn gauntlet_anchors_one_circle_after_travel_and_replays_only_live_state() {
    let orig = fixture();
    for (n, m, rank) in CASTS {
        aral(EntityTemplate::Ardan, |r, rx| {
            let center = prepare(r, rx, &orig, n, rank);
            let mut sent = Vec::new();
            let mut cast = None;
            let mut formed = None;
            for tick in 0..32 {
                let now = advance(r, rx, 1);
                if child(&now, Child::ArdanArenaWarningIndicator).is_some() {
                    assert!(cast.replace(tick).is_none());
                }
                if child(&now, Child::ArdanArena).is_some() {
                    assert!(formed.replace(tick).is_none());
                }
                if let Some(start) = cast
                    && (21..=23).contains(&(tick - start))
                {
                    let restored = r
                        .ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0);
                    assert_eq!(
                        child(&restored, Child::ArdanArenaWarningIndicator).is_some(),
                        tick - start < 22,
                        "#{n} reconnect after {} ticks",
                        tick - start
                    );
                }
                sent.extend(now);
            }
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("#{n} no play"));
            assert_eq!(formed.unwrap() - cast.unwrap(), 22, "#{n}");
            let (warn, warning) = check_spawn(&sent, &orig, n + 3, 1);
            assert!(!sent.iter().any(|msg| {
                (msg.is(Opcode::CancelBuff)
                    || msg.is(Opcode::DestroyEntity)
                    || msg.is(Opcode::ActorDeath))
                    && msg.body.starts_with(&warning.to_be_bytes())
            }));
            let (at, arena) = check_spawn(&sent, &orig, m, 3);
            let cipher = halcyon_protocol::MatchCipher::new(&Uuid::nil().to_string());
            assert_eq!(
                cipher.encode(&sent[play]).unwrap(),
                cipher.encode(&orig[&n]).unwrap(),
                "#{n}"
            );
            let dash = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|f| f.actor == 1500))
                .unwrap();
            assert!(
                play < warn && warn < dash && dash < at,
                "#{n} {play} {warn} {dash} {at}"
            );
            let actual = sent[dash].forced_move().unwrap();
            let expected = orig[&(n + 5)].forced_move().unwrap();
            assert_eq!(actual.destination, expected.destination, "#{n}");
            assert!((actual.speed - expected.speed).abs() < 0.0001, "#{n}");
            assert_eq!(
                cipher.encode(&sent[at - 1]).unwrap(),
                cipher.encode(&orig[&(m - 1)]).unwrap(),
                "#{m} B reset"
            );
            let zone = circular_zone(&sent, arena, &orig[&(m + 4)]);
            let snap = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(child(&snap, Child::ArdanArenaWarningIndicator).is_none());
            assert_eq!(child(&snap, Child::ArdanArena).unwrap().1.actor, arena);
            assert_eq!(circular_zone(&snap, arena, &orig[&(m + 4)]), zone);
            if n == 22517 {
                r.world.entities.set_position(
                    0,
                    Position {
                        x: center.x - 9.,
                        y: center.y,
                    },
                );
            }
            let tail = advance(r, rx, 7 * TICK_HZ);
            let teardown = tail
                .iter()
                .filter(|msg| {
                    msg.body.starts_with(&arena.to_be_bytes())
                        || matches!(msg.zone_action(),Some(ZoneAction::Destroy{id,..}) if id==zone)
                })
                .filter(|m| {
                    m.is(Opcode::CancelBuff)
                        || m.is(Opcode::DestroyZoneOfControl)
                        || m.is(Opcode::DestroyEntity)
                        || m.is(Opcode::ApplyBuffCompact)
                        || m.is(Opcode::ActorDeath)
                        || ResourceChange::read(m).is_some()
                })
                .map(|msg| msg.opcode)
                .collect::<Vec<_>>();
            let ord: &[usize] = if n == 22517 {
                &[23154, 23155, 23160]
            } else {
                &[44645, 44650, 44651, 44652, 44661]
            };
            assert_eq!(
                teardown,
                ord.iter().map(|k| orig[k].opcode).collect::<Vec<_>>(),
                "#{m} hp {}, center {center:?}, end {:?}",
                r.world.entities.hp(0),
                r.world.entities.position(0)
            );
            assert!(
                !tail.iter().any(|msg| msg.is(Opcode::DestroyEntity)
                    && msg.body.starts_with(&warning.to_be_bytes()))
            );
            let snap = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(
                child(&snap, Child::ArdanArena).is_none()
                    && snap.iter().all(|m| m.zone_action().is_none())
            );
        });
    }
}

/// Knocked out of the ring between landing and forming, Ardan gets no arena.
/// Nothing then replaces the warning, so the server has to remove it.
#[tokio::test]
async fn gauntlet_warning_is_destroyed_when_no_arena_forms() {
    let orig = fixture();
    aral(EntityTemplate::Ardan, |r, rx| {
        let center = prepare(r, rx, &orig, 22517, 1);
        let mut cast = None;
        let mut ended = Vec::new();
        for tick in 0..32 {
            let now = advance(r, rx, 1);
            assert!(child(&now, Child::ArdanArena).is_none());
            if let Some((_, warning)) = child(&now, Child::ArdanArenaWarningIndicator) {
                assert!(cast.replace((tick, warning.actor)).is_none());
            }
            let Some((start, warning)) = cast else {
                continue;
            };
            ended.extend(
                now.iter()
                    .filter(|m| {
                        m.is(Opcode::DestroyEntity) && m.body.starts_with(&warning.to_be_bytes())
                    })
                    .map(|_| tick - start),
            );
            if tick - start == 21 {
                r.world.entities.set_position(
                    0,
                    Position {
                        x: center.x - 9.,
                        y: center.y,
                    },
                );
            }
        }
        assert_eq!(ended, [22]);
        let snap = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert!(child(&snap, Child::ArdanArenaWarningIndicator).is_none());
    });
}

#[tokio::test]
async fn gauntlet_crossings_match_the_opening_and_later_stun_and_immunity_timers() {
    use halcyon_protocol::ImpactBody;
    let orig = fixture();
    for (n, rank, stunned, mark, impact) in [
        (22517, 1, 22822, 22838, 22821),
        (43528, 2, 43685, 43703, 43708),
        (43528, 2, 43816, 43832, 43813),
        (83597, 3, 83909, 83926, 83904),
        (97459, 3, 97739, 97755, 97759),
    ] {
        let opening = impact > mark;
        aral(EntityTemplate::Ardan, |r, rx| {
            let p = prepare(r, rx, &orig, n, rank);
            let pos = |distance| Position {
                x: p.x + distance,
                y: p.y,
            };
            r.world.entities.set_hp(1, 4000.);
            r.world
                .entities
                .set_position(1, pos(if opening { 7. } else { 8. }));
            if opening {
                r.world.entities.set_position(2, pos(7.1));
            }
            let mut sent = advance(r, rx, 29);
            if !opening {
                assert!(sent.iter().all(|m| {
                    grant(m).is_none_or(|b| b.prefix.definition != Def::ArdanArenaStunned.as_raw())
                }));
                // Cross the whole wall between samples.
                r.world.entities.set_position(1, pos(5.5));
                assert!(
                    r.world.visible_index(0, 1),
                    "#{mark} crossing is on the visible lane"
                );
                sent.extend(advance(r, rx, 1));
            }
            let mut order = vec![];
            for k in [stunned, mark, mark + 1] {
                let sample = grant(&orig[&k]).unwrap().prefix;
                let grants = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, m)| {
                        let b = grant(m)?.prefix;
                        (b.target == 1501 && b.source == 1500 && b.definition == sample.definition)
                            .then_some((idx, b.duration_bits))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    grants.len(),
                    1,
                    "#{k} {grants:?} sight {} hp {} position {:?}",
                    r.world.visible_index(0, 1),
                    r.world.entities.hp(1),
                    r.world.entities.position(1)
                );
                assert_eq!(grants[0].1, sample.duration_bits, "#{k}");
                order.push(grants[0].0);
            }
            let expected = ImpactBody::read_body(&orig[&impact].body).unwrap();
            let hits = sent
                .iter()
                .enumerate()
                .filter_map(|(idx, m)| {
                    if !m.is(Opcode::HealthImpact) {
                        return None;
                    }
                    let body = ImpactBody::read_body(&m.body).ok()?;
                    (body.source == 1500 && body.target == 1501 && body.operand < 0.)
                        .then_some((idx, body.word, body.byte))
                })
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 1, "#{impact} {hits:?}");
            let (at, word, byte) = hits[0];
            assert_eq!((word, byte), (expected.word, expected.byte));
            order.insert(if opening { 3 } else { 0 }, at);
            assert!(order.is_sorted(), "#{mark} {order:?}");
            let restored = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert_eq!(
                restored
                    .iter()
                    .filter_map(grant)
                    .filter(|b| b.prefix.definition == Def::ArdanArenaImmunity.as_raw())
                    .count(),
                1
            );
            r.world.entities.set_position(1, pos(8.));
            let again = advance(r, rx, 2);
            assert!(again.iter().all(|m| {
                grant(m).is_none_or(|b| b.prefix.definition != Def::ArdanArenaStunned.as_raw())
            }));
        });
    }
}

#[tokio::test]
async fn gauntlet_hits_an_unseen_crosser_without_sending_status_to_the_blind_caster() {
    aral(EntityTemplate::Ardan, |r, rx| {
        // Use the real A001 brush from the native sight test. No ally is
        // inside it when the enemy crosses the wall.
        for i in 2..6 {
            r.world.entities.set_position(i, Position { x: 48., y: 2. });
        }
        r.world.entities.set_ability_ranks(0, [1, 1, 1]);
        r.world
            .entities
            .set_position(0, Position { x: -20., y: 1. });
        r.world
            .entities
            .set_position(1, Position { x: -22.94, y: -7.5 });
        r.world
            .command(
                1,
                halcyon_sim::Command::Cast {
                    slot: halcyon_sim::AbilitySlot::C,
                    target: halcyon_sim::CastTarget::Point(Position { x: -22., y: 1. }),
                },
            )
            .unwrap();
        advance(r, rx, 29);
        r.world.entities.set_position(
            1,
            Position {
                x: -22.94,
                y: -5.37,
            },
        );
        let hp = r.world.entities.hp(1);
        let sent = advance(r, rx, 1);
        assert!(r.scene_views[0].knows(2));
        assert!(!r.world.visible_index(0, 1));
        assert!(r.world.entities.hp(1) < hp);
        assert!(
            r.world
                .active_actor_buffs(2)
                .iter()
                .any(|b| b.kind == halcyon_sim::SimBuffKind::Stun)
        );
        assert!(
            !sent
                .iter()
                .filter_map(grant)
                .any(|b| b.prefix.target == 1501
                    && matches!(
                        Def::from_raw(b.prefix.definition),
                        Some(Def::Stunned | Def::ArdanArenaStunned | Def::ArdanArenaImmunity)
                    ))
        );
    });
}
