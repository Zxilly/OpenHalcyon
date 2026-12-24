//! ARAL 00, Core Charge. Two starts were already captured during Termination.
use super::*;
use halcyon_protocol::{ForcedMoveMode, StopActorBody};

type Trace = BTreeMap<usize, Message>;
const SOURCE: u32 = 1501;
const THRUSTER: BuffDefinition = BuffDefinition::AlphaThrusterPfx;
const INTERRUPTION: BuffDefinition = BuffDefinition::DisplacementInterruption;

fn trace() -> Trace {
    let mut f = samples();
    for (game, n, m) in fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_charge.tsv"
    )) {
        assert_eq!(game, 0);
        assert!(f.insert(n, m).is_none());
    }
    f
}

fn play(m: &Message) -> Option<PlayTargetAbilityBody> {
    m.is(Opcode::PlayTargetAbility)
        .then(|| PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|p| p.selector == 1)
}

fn point(m: &Message) -> Position {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn marker(m: &Message, def: BuffDefinition) -> Option<BuffPrefix> {
    grant(m)
        .map(|b| b.prefix)
        .filter(|b| b.definition == def.as_raw())
}

fn previous(f: &Trace, n: usize, target: u32) -> Option<Position> {
    let (_, m) = f.range(..n).rev().find(|(_, m)| {
        m.is(Opcode::MoveToCorrection)
            && PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == target)
    })?;
    Some(point(m))
}

#[test]
fn all_seventy_six_starts_show_thrusters_even_without_displacement() {
    let f = trace();
    let mut global = 0;
    let mut debits = 0;
    let mut stops = 0;
    let mut moves = 0;
    let mut standing = 0;
    let mut confirmed = 0;
    let mut shortest = 0;
    let mut mismatches = vec![];
    let mut blocked = vec![];
    let grants = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_overload.tsv"
    ))
    .filter_map(|(_, n, m)| marker(&m, BuffDefinition::AlphaCoreOverloadStacksBuff).map(|_| n))
    .collect::<Vec<_>>();
    let plays = f
        .iter()
        .filter_map(|(&i, m)| play(m).map(|p| (i, p)))
        .collect::<Vec<_>>();
    assert_eq!(plays.len(), 76);
    for (index, &(n, p)) in plays.iter().enumerate() {
        assert_eq!(p.actor, SOURCE);
        let start = point(&f[&(n + 1)]);
        if let Some(m) = f.get(&(n - 1)).filter(|m| m.is(Opcode::StopActor)) {
            let stop = StopActorBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!(
                (stop.actor, stop.values[0], stop.values[2]),
                (SOURCE, start.x, start.y)
            );
            stops += 1;
        }
        let mut i = n + 2;
        let hero_or_tower = matches!(p.target, 1502 | 1504 | 1505 | 2014 | 2015);
        for def in [BuffDefinition::Revealed, BuffDefinition::GloballyVisible] {
            if def == BuffDefinition::GloballyVisible {
                if !hero_or_tower {
                    continue;
                }
                global += 1;
            }
            let effect = marker(&f[&i], def).unwrap();
            assert_eq!(
                (effect.source, effect.target, effect.duration_bits),
                (SOURCE, SOURCE, BuffPrefix::truncated_duration_bits(2.2))
            );
            i += 1;
        }
        if n != 88362 {
            let cost = ResourceChange::read(&f[&i]).unwrap();
            assert_eq!(
                (cost.actor, cost.resource(), cost.set_mode, cost.flags),
                (SOURCE, ActorResource::Hp, 0, [1, 0])
            );
            assert!(cost.value < 0.);
            debits += 1;
            i += 1;
        }
        let thrust = marker(&f[&i], THRUSTER).unwrap();
        assert_eq!((thrust.source, thrust.target), (SOURCE, SOURCE));
        shortest += usize::from(thrust.duration_bits == BuffPrefix::truncated_duration_bits(0.1));
        let next = plays.get(index + 1).map_or(usize::MAX, |v| v.0);
        if !grants.iter().any(|j| (n..next).contains(j)) {
            let interrupt = f
                .range(i..next)
                .filter_map(|(_, m)| marker(m, INTERRUPTION))
                .find(|b| b.source == SOURCE && b.target == SOURCE)
                .unwrap();
            assert_eq!(
                interrupt.duration_bits,
                BuffPrefix::truncated_duration_bits(0.5)
            );
            assert!(f.range(i..next).any(|(_, m)| {
                marker(m, BuffDefinition::LyraBulwarkSlow)
                    .is_some_and(|b| (b.source, b.target) == (1502, SOURCE))
            }));
            blocked.push(n);
        }
        let Some(dash) = f.get(&(i + 1)).and_then(Message::forced_move) else {
            assert_eq!(
                thrust.duration_bits,
                BuffPrefix::truncated_duration_bits(0.1)
            );
            standing += 1;
            continue;
        };
        assert_eq!(
            (dash.actor, dash.mode, dash.speed),
            (SOURCE, ForcedMoveMode::Dash, 16.)
        );
        assert_eq!(point(&f[&(i + 2)]), start);
        moves += 1;
        let end = Position {
            x: dash.destination[0],
            y: dash.destination[2],
        };
        let reach = match p.target {
            2014 | 2015 => 2.6,
            1502 | 1504 | 1505 => 1.6,
            _ => 1.9,
        };
        let timer = |length: f32| {
            BuffPrefix::truncated_duration_bits(((length - 2.6) / dash.speed).max(0.1))
        };
        // A moving recipient can have a stale 042E. Infer the planar
        // range independently from the flight, projecting the offset
        // back to the ground once. #45228 and #62309 need this correction.
        let path = distance(start, end);
        let estimated = path + reach;
        let planar = path + reach * estimated / estimated.hypot(dash.destination[1]);
        if thrust.duration_bits != timer(planar) {
            mismatches.push(n);
        }
        let Some(aim) = previous(&f, n, p.target) else {
            continue;
        };
        let length = distance(start, aim);
        let norm = length.hypot(dash.destination[1]);
        let expected = Position {
            x: aim.x - (aim.x - start.x) / norm * reach,
            y: aim.y - (aim.y - start.y) / norm * reach,
        };
        if distance(expected, end) < 0.00001 {
            assert_eq!(thrust.duration_bits, timer(length), "#{n}");
            confirmed += 1;
        }
    }
    assert_eq!((global, debits, stops), (54, 75, 31));
    assert_eq!((moves, standing, confirmed), (58, 18, 33));
    assert_eq!(shortest, 56);
    assert_eq!(mismatches, [82214, 83830]);
    assert_eq!(blocked, [6710, 28675, 87298, 88362, 90649]);
}

#[test]
fn the_half_second_marker_also_follows_lance_without_cancelling_the_grant() {
    let f = trace();
    let interruptions = f
        .iter()
        .filter_map(|(&n, m)| {
            let b = marker(m, INTERRUPTION)?;
            assert_eq!(b.source, b.target);
            assert_eq!(b.duration_bits, BuffPrefix::truncated_duration_bits(0.5));
            Some((n, b.source))
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(interruptions.len(), 8);
    let wall = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/lance_wall.tsv"
    ))
    .filter_map(|(game, n, m)| (game == 0).then_some((n, m)))
    .collect::<Trace>();
    for (n, stun) in [(9299, 9306), (23961, 23976)] {
        let actor = interruptions[&n];
        let pending = marker(&wall[&(n - 3)], BuffDefinition::LanceBStunPending).unwrap();
        let push = wall[&(n - 2)].forced_move().unwrap();
        let control = marker(&wall[&stun], BuffDefinition::Stunned).unwrap();
        assert_eq!(
            (pending.target, control.target, push.actor),
            (actor, actor, actor)
        );
        assert_eq!(push.mode, ForcedMoveMode::Knockback);
        assert_eq!(point(&wall[&(n - 1)]), point(&f[&(stun + 1)]));
    }
    let (_, _, grant) = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_overload.tsv"
    ))
    .find(|(_, n, _)| *n == 23969)
    .unwrap();
    assert_eq!(
        marker(&grant, BuffDefinition::AlphaCoreOverloadStacksBuff)
            .unwrap()
            .target,
        interruptions[&23961]
    );
    // The sixth Bulwark contact is on Idris, outside Alpha's 76 plays.
    let slow = marker(&f[&99810], BuffDefinition::LyraBulwarkSlow).unwrap();
    assert_eq!((slow.source, slow.target), (1502, interruptions[&99804]));
}

fn request(r: &mut Room, target: u32) {
    let message = RequestTargetAbilityBody {
        target,
        selector: 1,
    }
    .encode_padded();
    r.receive(0, 0, message).unwrap();
}

fn opening(sent: &[Message], f: &Trace, n: usize, target: u32, hp: f32) -> Position {
    let at = sent
        .iter()
        .position(|m| play(m).is_some_and(|p| p.actor == 1500))
        .unwrap_or_else(|| panic!("no Core Charge start for #{n}"));
    let start = point(&f[&(n + 1)]);
    let actual = play(&sent[at]).unwrap();
    assert_eq!((actual.actor, actual.target), (1500, target));
    if f.get(&(n - 1)).is_some_and(|m| m.is(Opcode::StopActor)) {
        assert!(sent[at - 1].is(Opcode::StopActor));
    }
    assert_eq!(point(&sent[at + 1]), start);
    let mut i = 2;
    for def in [BuffDefinition::Revealed, BuffDefinition::GloballyVisible] {
        if let Some(sample) = marker(&f[&(n + i)], def) {
            let p = marker(&sent[at + i], def).expect("ordered sight marker");
            assert_eq!(
                (p.source, p.target, p.duration_bits),
                (1500, 1500, sample.duration_bits)
            );
            i += 1;
        }
    }
    if let Some(mut debit) = ResourceChange::read(&f[&(n + i)]) {
        debit.actor = 1500;
        debit.value = -hp * 0.02;
        assert_eq!(ResourceChange::read(&sent[at + i]), Some(debit));
        i += 1;
    }
    let expected = marker(&f[&(n + i)], THRUSTER).unwrap();
    let markers = sent
        .iter()
        .enumerate()
        .filter_map(|(j, m)| marker(m, THRUSTER).map(|p| (j, p)))
        .collect::<Vec<_>>();
    assert_eq!(markers.len(), 1, "#{n}");
    let (j, p) = markers[0];
    assert_eq!(j, at + i, "thruster immediately follows the debit at #{n}");
    assert_eq!(
        (p.source, p.target, p.duration_bits),
        (1500, 1500, expected.duration_bits),
        "#{n}"
    );
    let Some(expected) = f.get(&(n + i + 1)).and_then(Message::forced_move) else {
        assert!(!sent.iter().any(|m| m.forced_move().is_some()));
        return start;
    };
    let dash = sent[j + 1].forced_move().expect("dash after thruster");
    assert_eq!(
        (dash.actor, dash.mode, dash.speed),
        (1500, expected.mode, expected.speed)
    );
    for (a, b) in dash.destination.into_iter().zip(expected.destination) {
        assert!((a - b).abs() < 1e-5, "#{n}: {dash:?} vs {expected:?}");
    }
    assert_eq!(point(&sent[j + 2]), start);
    Position {
        x: dash.destination[0],
        y: dash.destination[2],
    }
}

#[tokio::test]
async fn bright_bulwark_interrupts_the_announced_charge_before_landing() {
    use halcyon_sim::{AbilitySlot, CastTarget};
    let f = trace();
    for (n, blocked) in [(65641, false), (6710, true)] {
        aral_with_opponent(
            EntityTemplate::Alpha,
            Some(EntityTemplate::Lyra),
            |r, rx| {
                overload::setup(r, true);
                let start = point(&f[&(n + 1)]);
                let aim = previous(&f, n, 1502).unwrap();
                r.world.entities.set_position(0, start);
                r.world.entities.set_position(1, aim);
                if blocked {
                    r.world.entities.set_ability_ranks(1, [1, 3, 0]);
                    r.world.entities.set_energy(1, 500.);
                    r.world
                        .command(
                            2,
                            Command::Cast {
                                slot: AbilitySlot::B,
                                target: CastTarget::SelfCast,
                            },
                        )
                        .unwrap();
                    advance(r, rx, TICK_HZ / 2);
                }
                // Both views already have the actors in sight before the play.
                let mut peer = watch_from(r, 1);
                r.world.command(1, Command::MoveTo(aim)).unwrap();
                advance(r, rx, 2);
                while peer.try_recv().is_ok() {}
                r.world.entities.set_position(0, start);
                r.world.entities.set_position(1, aim);
                r.world.entities.set_hp(0, 500.);
                for seat in [0, 1] {
                    r.visible[seat].extend([1, 2]);
                }
                request(r, 1501);
                let launch = advance(r, rx, 1);
                let mut other = vec![];
                while let Ok(batch) = peer.try_recv() {
                    other.extend(batch.into_records());
                }
                let end = opening(&launch, &f, n, 1501, 500.);
                assert_eq!(opening(&other, &f, n, 1501, 500.), end);
                assert_eq!(r.world.entities.position(0), start);
                let attack = |m: &Message| {
                    overload::impact(m)
                        .is_some_and(|h| h.source == 1500 && h.target == 1501 && h.operand < 0.)
                };
                assert!(!launch.iter().any(attack));
                let tail = advance(r, rx, TICK_HZ);
                other.clear();
                while let Ok(batch) = peer.try_recv() {
                    other.extend(batch.into_records());
                }
                // Nearby tower 2015 also uses selector 1.
                assert!(
                    !tail.iter().any(|m| play(m).is_some_and(|p| p.actor == 1500)
                        || marker(m, THRUSTER).is_some())
                );
                let interruptions = tail
                    .iter()
                    .filter_map(|m| marker(m, INTERRUPTION))
                    .collect::<Vec<_>>();
                assert_eq!(interruptions.len(), usize::from(blocked), "#{n}");
                assert_eq!(
                    other
                        .iter()
                        .filter_map(|m| marker(m, INTERRUPTION))
                        .collect::<Vec<_>>(),
                    interruptions
                );
                if blocked {
                    let interrupt = interruptions[0];
                    let sample = marker(&f[&6722], INTERRUPTION).unwrap();
                    assert_eq!(
                        (interrupt.source, interrupt.target, interrupt.duration_bits),
                        (1500, 1500, sample.duration_bits)
                    );
                    let slow = marker(&f[&6724], BuffDefinition::LyraBulwarkSlow).unwrap();
                    assert!(tail.iter().any(|m| {
                        marker(m, BuffDefinition::LyraBulwarkSlow).is_some_and(|b| {
                            (b.source, b.target, b.duration_bits)
                                == (1501, 1500, slow.duration_bits)
                        })
                    }));
                    assert!(!tail.iter().any(|m| m.is(Opcode::StopActor)
                        && StopActorBody::read_exact_or_padded(&m.body).unwrap().actor == 1500));
                }
                assert_eq!(tail.iter().any(attack), !blocked, "#{n}");
                assert_eq!(
                    tail.iter()
                        .any(|m| marker(m, BuffDefinition::AlphaCoreOverloadStacksBuff).is_some()),
                    !blocked
                );
                assert_eq!(r.world.entities.position(0) == end, !blocked);
            },
        );
    }
}

/// The play and the dash share one packet group, with no windup in between.
/// Only the travel separates them from the two landing hits.
#[tokio::test]
async fn the_dash_starts_with_the_play_and_lands_after_its_travel() {
    aral(EntityTemplate::Alpha, |r, rx| {
        overload::setup(r, false);
        r.world.entities.set_position(0, Position { x: 0., y: 0. });
        r.world.entities.set_position(1, Position { x: 3., y: 0. });
        request(r, 1501);
        let opening = advance(r, rx, 1);
        let start = opening
            .iter()
            .position(|m| play(m).is_some_and(|p| (p.actor, p.selector) == (1500, 1)))
            .expect("play on the cast tick");
        let dash = opening
            .iter()
            .position(|m| {
                m.forced_move()
                    .is_some_and(|d| (d.actor, d.mode) == (1500, ForcedMoveMode::Dash))
            })
            .expect("dash on the cast tick");
        assert!(start < dash);

        let hits = |sent: &[Message]| {
            sent.iter()
                .filter_map(overload::impact)
                .filter(|hit| (hit.source, hit.target) == (1500, 1501))
                .map(|hit| (hit.word, hit.byte))
                .collect::<Vec<_>>()
        };
        assert_eq!(hits(&opening), []);
        let landing = advance(r, rx, TICK_HZ / 10);
        assert_eq!(hits(&landing), [(15, 0), (3, 1)]);
    });
}

#[tokio::test]
async fn termination_keeps_the_one_hp_launch_without_a_zero_debit() {
    let f = trace();
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Varya),
        |r, rx| {
            overload::setup(r, true);
            let start = point(&f[&88363]);
            let aim = point(&f[&88331]);
            r.world.entities.set_position(0, start);
            r.world.entities.set_position(1, aim);
            cast(r, rx, &f[&88291]);
            r.world.entities.set_ability_ranks(0, [1, 5, 2]);
            r.world.command(1, Command::MoveTo(aim)).unwrap();
            advance(r, rx, 2);
            r.world.entities.set_position(0, start);
            assert_eq!(r.world.entities.hp(0), 1.);
            request(r, 1501);
            let launch = advance(r, rx, 1);
            opening(&launch, &f, 88362, 1501, 1.);
            assert_eq!(r.world.entities.hp(0), 1.);
            assert!(
                !launch
                    .iter()
                    .filter_map(ResourceChange::read)
                    .any(|c| c.actor == 1500 && c.resource() == ActorResource::Hp)
            );
        },
    );
}

#[tokio::test]
async fn lane_minions_keep_the_short_reveal_and_a_larger_standoff() {
    let f = trace();
    for (n, fix) in [(40894, 40890), (62309, 62204)] {
        aral(EntityTemplate::Alpha, |r, rx| {
            overload::setup(r, true);
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 3 * TICK_HZ + 1);
            let i = r
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap();
            r.world.entities.set_max_hp(i, 3000.);
            r.world.entities.set_hp(i, 3000.);
            let target = u32::from(wire_id(r.world.entities[i].id));
            let start = point(&f[&(n + 1)]);
            let aim = point(&f[&fix]);
            r.world.entities.set_position(0, start);
            r.world.entities.set_position(i, aim);
            r.world.entities.set_order(i, Command::Stop);
            r.world.command(1, Command::MoveTo(aim)).unwrap();
            advance(r, rx, 2);
            r.world.entities.set_position(0, start);
            r.world.entities.set_hp(0, 500.);
            r.world.entities.set_position(i, aim);
            r.world.entities.set_order(i, Command::Stop);
            declare_victim(r, i, 52);
            request(r, target);
            assert!(
                r.seats[0].native_abilities.catalog_cast.is_some(),
                "rejected #{n}"
            );
            let launch = advance(r, rx, 1);
            let end = opening(&launch, &f, n, target, 500.);
            assert!(!launch.iter().any(|m| {
                marker(m, BuffDefinition::GloballyVisible).is_some_and(|b| b.source == 1500)
            }));
            assert_eq!(r.world.entities.position(0), start);
            let tail = advance(r, rx, TICK_HZ / 2);
            assert!(
                tail.iter()
                    .any(|m| marker(m, BuffDefinition::AlphaCoreOverloadStacksBuff).is_some())
            );
            assert_eq!(r.world.entities.position(0), end);
        });
    }
}

#[tokio::test]
async fn tower_charge_from_the_directive_endpoint_keeps_the_thruster_without_a_move() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        overload::setup(r, true);
        let tower = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == 2015)
            .unwrap();
        let slot = r
            .world
            .aral_structure_slot(r.world.entities[tower].id)
            .unwrap();
        let start = point(&f[&43251]);
        r.world.entities.set_position(0, start);
        advance(r, rx, 2);
        r.world.entities.set_hp(0, 500.);
        declare_victim(r, tower, slot);
        request(r, 2015);
        let sent = advance(r, rx, 1);
        assert_eq!(opening(&sent, &f, 43250, 2015, 500.), start);
        let tail = advance(r, rx, TICK_HZ / 2);
        assert!(
            tail.iter()
                .any(|m| overload::impact(m).is_some_and(|h| h.source == 1500 && h.target == 2015))
        );
        assert_eq!(r.world.entities.position(0), start);
    });
}
