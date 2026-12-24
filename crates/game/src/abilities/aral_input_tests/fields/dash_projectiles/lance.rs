use super::*;
use halcyon_protocol::{AttributeChange, ForcedMoveMode, ImpactBody, ModifyCooldownBody};
use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command};

fn wall_records(game: u8) -> Original {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/lance_wall.tsv"
    ))
    .filter_map(|(g, n, m)| (g == game).then_some((n, m)))
    .collect()
}

fn point(m: &Message) -> Position {
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn buff_at(sent: &[Message], id: Def) -> usize {
    sent.iter()
        .position(|m| grant(m).is_some_and(|b| b.prefix.definition == id.as_raw()))
        .unwrap_or_else(|| panic!("missing {id:?} in {:?}", trace(sent)))
}

#[tokio::test]
async fn lance_allocates_the_same_strike_instances_with_or_without_spectators() {
    let mut baseline = Vec::new();
    for count in 0..=2 {
        // The low 64 bits seed the rest of the draft, whose passives
        // can themselves allocate instances.
        aral_with_id(
            Uuid::from_u128(20261124),
            EntityTemplate::Lance,
            None,
            None,
            |r, rx| {
                r.world.entities.set_ability_ranks(0, [1; 3]);
                r.world.entities.set_position(1, Position { x: 1.5, y: 4. });
                r.world.entities.set_position(3, Position { x: 2., y: 4. });
                declare_victim(r, 3, 19);
                let viewers: Vec<_> = (0..count).map(|_| r.test_spectator(&[0, 1, 3])).collect();
                r.world.command(1, Command::Attack(2)).unwrap();
                let strikes = |record: &Message| {
                    grant(record)
                        .is_some_and(|b| b.prefix.definition == Def::LanceAutoAttackImpact.as_raw())
                };
                let hits: Vec<_> = advance(r, rx, 12).into_iter().filter(strikes).collect();
                assert_eq!(hits.len(), 2);
                if count == 0 {
                    baseline.clone_from(&hits);
                }
                assert_eq!(hits, baseline, "player with {count} spectators");
                for mut viewer in viewers {
                    let observed = std::iter::from_fn(|| viewer.try_recv().ok())
                        .flatten()
                        .filter(strikes)
                        .collect::<Vec<_>>();
                    assert_eq!(observed, hits);
                }
            },
        );
    }
}

#[tokio::test]
async fn lance_thrust_attaches_strafe_to_the_play_and_orders_secondary_impacts_first() {
    use halcyon_protocol::PlayTargetAbilityBody;
    aral(EntityTemplate::Lance, |r, rx| {
        r.world.entities.set_ability_ranks(0, [1; 3]);
        r.world.entities.set_position(1, Position { x: 1.5, y: 4. });
        r.world.entities.set_position(3, Position { x: 2., y: 4. });
        declare_victim(r, 3, 19);
        r.world.command(1, Command::Attack(2)).unwrap();
        let sent = advance(r, rx, 12);
        let first = sent
            .iter()
            .position(|m| {
                m.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|p| p.actor == 1500 && p.target == 1501)
            })
            .unwrap();
        let stance = buff_at(&sent, Def::LanceCircleStrafing);
        let b = grant(&sent[stance]).unwrap();
        assert_eq!(b.extras.unwrap().words, [0, 0, 1501, 0]);
        let strikes = sent
            .iter()
            .enumerate()
            .filter_map(|(n, m)| {
                if m.is(Opcode::HealthImpact) {
                    let hit = ImpactBody::read_body(&m.body).ok()?;
                    return (hit.source == 1500 && hit.operand < 0.)
                        .then_some((n, hit.target, hit.word));
                }
                let b = grant(m)?.prefix;
                (b.definition == Def::LanceAutoAttackImpact.as_raw()).then_some((
                    n,
                    b.target,
                    b.definition,
                ))
            })
            .collect::<Vec<_>>();
        assert_eq!(strikes.len(), 4, "{:?} {strikes:?}", trace(&sent));
        assert!(first < stance && stance < strikes[0].0);
        assert_eq!(
            strikes
                .into_iter()
                .map(|(_, actor, word)| (actor, word))
                .collect::<Vec<_>>(),
            [(1501, 5), (1503, 69), (1503, 744), (1501, 744)]
        );
        r.world.entities.set_position(1, Position { x: 12., y: 4. });
        r.world.command(1, Command::Stop).unwrap();
        let dropped = advance(r, rx, 3);
        let cancellations = dropped
            .iter()
            .filter(|m| {
                m.is(Opcode::CancelBuff)
                    && m.buff_mutation()
                        .is_some_and(|v| v.instance == b.prefix.instance)
            })
            .collect::<Vec<_>>();
        assert_eq!(cancellations.len(), 2, "{:?}", trace(&dropped));
        assert_eq!(cancellations[0], cancellations[1]);
    });
}

#[tokio::test]
async fn lance_reinforced_walls_keeps_each_barrier_with_its_own_plate_trigger() {
    let mut f = wall_records(0);
    f.extend(
        fixtures::indexed(include_str!(
            "../../../../modes/aral/fixtures/capacitor.tsv"
        ))
        .map(|(_, n, m)| (n, m)),
    );
    aral(EntityTemplate::Lance, |r, rx| {
        let spawn = r.world.entities.position(2);
        r.world.entities.set_position(0, spawn);
        r.world.entities.set_gold(0, 50_000);
        r.world.purchase(1, BasicItem::CapacitorPlate).unwrap();
        r.world
            .set_named_talent(
                1,
                Some((
                    "Talent_Lance_ReinforcedWalls",
                    std::num::NonZeroU8::new(20).unwrap(),
                )),
                GameData::builtin(),
            )
            .unwrap();
        r.world.entities.set_ability_ranks(0, [1, 5, 1]);
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        r.world.entities.set_max_hp(0, 1773.92);
        r.world.entities.set_hp(0, 1773.92);
        r.world
            .entities
            .set_position(1, Position { x: -15., y: 4. });
        for (i, x) in [(2, 1.), (4, 2.)] {
            // The barrier fixture assumes recipients without a recovery perk.
            r.world.entities[i].type_id = EntityTemplate::Ringo.as_raw();
            r.world.entities.set_position(i, Position { x, y: 4. });
            declare_victim(r, i, 16 + i as u8);
        }
        r.receive(
            0,
            0,
            RequestPointAbilityBody {
                coordinates: [3., 0., 4.],
                selector: 1,
            }
            .encode_padded(),
        )
        .unwrap();
        let sent = advance(r, rx, 8);
        let guard = buff_at(&sent, Def::LanceGuard);
        let mut ids = [0; 2];
        for (i, packet) in (11042..=11052).chain([42244]).enumerate() {
            let expected = &f[&packet];
            let actual = &sent[guard + i];
            let actor = |wire| if wire == 1505 { 1500 } else { wire };
            assert_eq!(
                actual.known_opcode(),
                expected.known_opcode(),
                "#{packet} {:?}",
                trace(&sent)
            );
            if let Some(b) = grant(expected) {
                let v = grant(actual).unwrap().prefix;
                assert_eq!(
                    (v.source, v.target, v.definition, v.duration_bits),
                    (
                        actor(b.prefix.source),
                        actor(b.prefix.target),
                        b.prefix.definition,
                        b.prefix.duration_bits
                    ),
                    "#{packet}"
                );
                if packet == 11042 {
                    ids[0] = v.instance;
                }
                if packet == 42244 {
                    ids[1] = v.instance;
                }
            } else {
                let recorded = ResourceChange::read(expected).unwrap();
                let generated = ResourceChange::read(actual).unwrap();
                assert_eq!(generated.actor, actor(recorded.actor));
                assert_eq!(generated.resource(), ActorResource::Barrier);
                assert!(
                    (generated.value - recorded.value).abs() < 0.001,
                    "#{packet}: {generated:?}"
                );
            }
        }
        r.world
            .command(1, Command::MoveTo(Position { x: 1., y: 4. }))
            .unwrap();
        let lower = advance(r, rx, 2);
        let cancelled: Vec<_> = lower
            .iter()
            .filter(|m| m.is(Opcode::CancelBuff))
            .filter_map(Message::buff_mutation)
            .filter(|b| ids.contains(&b.instance))
            .map(|b| b.instance)
            .collect();
        assert_eq!(cancelled, ids);
    });
}

fn compare_wall_records(
    sent: &[Message],
    f: &Original,
    first: usize,
    last: usize,
    blocked: bool,
) -> Vec<u32> {
    let local = |wire| match wire {
        1505 => 1500,
        1500 => 1501,
        id => id,
    };
    let impact = buff_at(sent, Def::LanceBImpact);
    let start = impact - (last - first);
    let guard = buff_at(sent, Def::LanceGuard);
    assert!(guard < start, "#{first} {:?}", trace(sent));
    let mut ids = Vec::new();
    for (actual, n) in sent[start..=impact].iter().zip(first..=last) {
        let expected = &f[&n];
        assert_eq!(
            actual.known_opcode(),
            expected.known_opcode(),
            "#{n} {:?}",
            &sent[guard..=impact]
        );
        if let Some(b) = grant(expected) {
            let mut want = b.prefix;
            let got = grant(actual).unwrap().prefix;
            want.source = local(want.source);
            want.target = local(want.target);
            want.instance = got.instance;
            assert_eq!(got, want, "#{n}");
            if got.definition == Def::IdrisABarrierLockout.as_raw() {
                ids.push(got.instance);
            }
        } else if expected.is(Opcode::ModifyCooldown) {
            let mut want = ModifyCooldownBody::read_exact_or_padded(&expected.body).unwrap();
            want.owner = local(want.owner);
            assert_eq!(
                ModifyCooldownBody::read_exact_or_padded(&actual.body).unwrap(),
                want
            );
        } else {
            let got = ImpactBody::read_body(&actual.body).unwrap();
            let mut want = ImpactBody::read_body(&expected.body).unwrap();
            want.source = local(want.source);
            want.target = local(want.target);
            assert!(
                (got.operand - want.operand).abs() < 0.001,
                "#{n} {got:?} {want:?}"
            );
            want.operand = got.operand;
            assert_eq!(got, want);
        }
    }
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        sent.iter()
            .filter_map(grant)
            .filter(|b| b.prefix.definition == Def::RevealToBestowersTeam.as_raw())
            .count(),
        4
    );
    assert_eq!(
        sent.iter()
            .any(|m| m.forced_move().is_some_and(|p| p.actor == 1501)),
        !blocked
    );
    ids
}

#[tokio::test]
async fn lance_wall_repeats_sight_and_idris_lockout_on_empty_damaging_and_shrouded_components() {
    let f = wall_records(0);
    let cp = [71138, 71142, 71146]
        .map(|n| {
            let a = AttributeChange::read(&f[&n]).unwrap();
            assert_eq!((a.actor, a.index, a.layer), (1505, 5, 1));
            a.value
        })
        .iter()
        .sum::<f32>();
    for (rank, casts) in [
        (3, &[(9287, 9294, false)][..]),
        (5, &[(71576, 71586, true), (73769, 73777, false)][..]),
    ] {
        aral_with_opponent(
            EntityTemplate::Lance,
            Some(EntityTemplate::Idris),
            |r, rx| {
                if rank == 5 {
                    for level in 4..11 {
                        let xp = r.world.native_xp_required(level).unwrap();
                        r.world.award_mode_pace(0, xp);
                    }
                    assert_eq!(r.world.entities.level(1), 11);
                    let base = r.world.entities[1].shield();
                    equip_at_base(r, 1, BasicItem::SeraphicShell);
                    let bonus = AttributeChange::read(&f[&56038]).unwrap();
                    assert!((r.world.entities[1].shield() - base - bonus.value).abs() < 0.001);
                    r.world.entities[0].item_stats.crystal = cp;
                }
                r.world.entities.set_ability_ranks(0, [1, rank, 1]);
                r.world.entities.set_ability_ranks(1, [1, 0, 0]);
                r.world.entities.set_energy(0, 400.);
                let mut defender = watch_from(r, 1);
                r.visible[1].extend([1, 2]);
                for &(first, last, blocked) in casts {
                    let before = r.world.entities.position(1);
                    let hp = r.world.entities.hp(1);
                    r.world
                        .command(
                            1,
                            Command::Cast {
                                slot: AbilitySlot::B,
                                target: CastTarget::Point(Position { x: 4.5, y: 4. }),
                            },
                        )
                        .unwrap();
                    let owner = advance(r, rx, 8);
                    let other = std::iter::from_fn(|| defender.try_recv().ok())
                        .flat_map(Delivery::into_records)
                        .collect::<Vec<_>>();
                    assert_eq!(r.world.entities.position(1) == before, blocked);
                    assert_eq!(r.world.entities.hp(1) == hp, blocked);
                    assert_eq!(
                        compare_wall_records(&owner, &f, first, last, blocked),
                        compare_wall_records(&other, &f, first, last, blocked)
                    );
                    if blocked {
                        // #73769..77 hits the same Idris while Shroud is
                        // cooling down. Let the opening window and B expire.
                        let ready = r.world.actor_cooldowns(1).unwrap()[1];
                        let ticks = ready.saturating_sub(r.world.tick).max(TICK_HZ);
                        advance(r, rx, ticks);
                        while defender.try_recv().is_ok() {}
                    }
                }
            },
        );
    }
}

/// b98d3255 #9283..9409. Both actors use the original positions. Amael
/// starts charging before Lance's lateral hit, then hits terrain.
#[tokio::test]
async fn lance_wall_interrupts_amael_only_on_arrival() {
    let f = wall_records(2);
    aral_with_opponent(
        EntityTemplate::Amael,
        Some(EntityTemplate::Lance),
        |r, rx| {
            let wp = r.world.entities[1].weapon_power();
            equip_at_base(r, 1, BasicItem::HeavySteel);
            equip_at_base(r, 1, BasicItem::BarbedNeedle);
            let bonus = [2677, 2710]
                .map(|n| AttributeChange::read(&f[&n]).unwrap().value)
                .iter()
                .sum::<f32>();
            assert!((r.world.entities[1].weapon_power() - wp - bonus).abs() < 0.001);
            r.world.entities.set_hp(1, 300.);
            r.world.entities.set_position(0, point(&f[&9283]));
            r.world.entities.set_position(1, point(&f[&9310]));
            // A zero-HP declaration is a dead actor in the movement mirror
            // and cannot witness the in-flight 042E at #9392.
            let mut victim =
                HeroSpawnBody::new(EntityTemplate::Amael.as_raw().into(), 0, 1500, 0, 16);
            victim.hp = r.world.entities.hp(0);
            victim.max_hp = r.world.entities.max_hp(0);
            r.scene_views[0].declarations(&[victim.encode()]);
            r.world.entities.set_ability_ranks(0, [3, 1, 1]);
            r.world.entities.set_energy(0, 400.);
            r.world.entities.set_ability_ranks(1, [1, 2, 1]);
            r.world.entities.set_energy(1, 400.);
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector: 0,
                }
                .encode_padded(),
            )
            .unwrap();
            let initial = advance(r, rx, 2);
            let marks = [Def::AmaelAChargeControl, Def::AmaelACharging].map(|id| {
                grant(&initial[buff_at(&initial, id)])
                    .unwrap()
                    .prefix
                    .instance
            });
            let play = PlayPointAbilityBody::read_exact_or_padded(&f[&9309].body).unwrap();
            r.world
                .command(
                    2,
                    Command::Cast {
                        slot: AbilitySlot::B,
                        target: CastTarget::Point(Position {
                            x: play.coordinates[0],
                            y: play.coordinates[2],
                        }),
                    },
                )
                .unwrap();
            let mut sent = Vec::new();
            let mut arrived = None;
            let mut hit = None;
            for tick in 0..16 {
                let batch = advance(r, rx, 1);
                for b in batch.iter().filter_map(grant) {
                    match Def::from_raw(b.prefix.definition) {
                        Some(Def::LanceBImpact) => hit = Some(tick),
                        Some(Def::Stunned) => arrived = Some(tick),
                        _ => {}
                    }
                }
                sent.extend(batch);
            }
            let guard = buff_at(&sent, Def::LanceGuard);
            let impact = buff_at(&sent, Def::LanceBImpact);
            let stun = buff_at(&sent, Def::Stunned);
            let damage = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body).is_ok_and(|h| {
                            h.source == 1501
                                && h.target == 1500
                                && h.word == ImpactBody::read_body(&f[&9320].body).unwrap().word
                        })
                })
                .unwrap();
            assert!(
                guard < damage && damage < impact && impact < stun,
                "{:?}",
                trace(&sent)
            );
            // This host starts with all three Travel stacks. Compare the debit
            // against 00 #42245 before the four 62s from the Amael recording.
            let mut debit = AttributeChange::read(&wall_records(0)[&42245]).unwrap();
            debit.actor = 1500;
            assert_eq!(
                AttributeChange::read(&sent[guard + 1]),
                Some(debit),
                "{:?}",
                &sent[guard..=impact]
            );
            for (at, sample) in [
                (guard + 2, 9314),
                (guard + 3, 9315),
                (guard + 4, 9318),
                (guard + 5, 9319),
            ] {
                let got = grant(&sent[at])
                    .unwrap_or_else(|| panic!("missing #{sample}: {:?}", &sent[guard..=impact]))
                    .prefix;
                let mut want = grant(&f[&sample]).unwrap().prefix;
                want.instance = got.instance;
                assert_eq!(got, want, "#{sample}");
            }
            assert_eq!(
                (damage, impact),
                (guard + 6, guard + 8),
                "{:?}",
                &sent[guard..=impact]
            );
            for (at, sample) in [(damage, 9320), (damage + 1, 9321)] {
                let got = ImpactBody::read_body(&sent[at].body).unwrap();
                let mut want = ImpactBody::read_body(&f[&sample].body).unwrap();
                assert!(
                    (got.operand - want.operand).abs() < 0.001,
                    "#{sample} {got:?} {want:?}"
                );
                want.operand = got.operand;
                assert_eq!(got, want, "#{sample}");
            }
            for (n, p) in [
                (guard, 9313),
                (impact, 9324),
                (impact + 1, 9325),
                (impact + 2, 9326),
                (stun, 9391),
            ] {
                let actual = grant(&sent[n]).unwrap().prefix;
                let expected = grant(&f[&p]).unwrap().prefix;
                assert_eq!(
                    (actual.source, actual.target, actual.definition),
                    (expected.source, expected.target, expected.definition)
                );
                if p == 9325 || p == 9326 {
                    assert!(
                        (actual.duration() - expected.duration()).abs() < 0.02,
                        "#{p} {} vs {}",
                        actual.duration(),
                        expected.duration()
                    );
                } else {
                    assert_eq!(actual.duration_bits, expected.duration_bits, "#{p}");
                }
            }
            let moved = sent[impact + 3].forced_move().unwrap();
            assert!(sent[impact + 4].is(Opcode::MoveToCorrection));
            assert_eq!(point(&sent[impact + 4]), point(&f[&9328]));
            let expected = f[&9327].forced_move().unwrap();
            assert_eq!(moved.mode, ForcedMoveMode::Knockback);
            assert_eq!((moved.actor, moved.speed), (expected.actor, expected.speed));
            assert!(
                (moved.destination[0] - expected.destination[0])
                    .hypot(moved.destination[2] - expected.destination[2])
                    < 0.3,
                "{moved:?} vs {expected:?}"
            );
            assert_eq!(arrived.unwrap() - hit.unwrap(), 4);
            assert!(
                sent[stun + 1].is(Opcode::MoveToCorrection),
                "{:?}",
                sent[impact..stun + 6]
                    .iter()
                    .map(|m| m.known_opcode())
                    .collect::<Vec<_>>()
            );
            let at = point(&sent[stun + 1]);
            let recorded = point(&f[&9392]);
            assert!(
                (at.x - recorded.x).hypot(at.y - recorded.y) < 0.1,
                "{at:?} vs {recorded:?}"
            );
            for (msg, id) in sent[stun + 2..stun + 4].iter().zip(marks) {
                assert_eq!(msg.buff_mutation().unwrap().instance, id);
            }
            let cooldown = |m: &Message| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!(cooldown(&sent[stun + 4]), cooldown(&f[&9395]));
            assert!(!sent.iter().any(|m| tracked(m).is_some()));
        },
    );
}

/// b98d3255 #18419..21 (hero) and #27860 (minion).
#[tokio::test]
async fn lance_rollout_reveals_a_hero_but_not_a_minion() {
    const LANCE: u32 = 1500;
    const LEVEL_TEN: f32 = 1.56;
    let f: Original = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/lance_rollout.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect();
    let reveals = |m: &Message| {
        grant(m).is_some_and(|b| b.prefix.definition == Def::RevealToBestowersTeam.as_raw())
    };
    for (n, on_hero) in [(18421, true), (27860, false)] {
        aral_with_opponent(
            EntityTemplate::Lance,
            Some(EntityTemplate::Glaive),
            |r, rx| {
                r.world
                    .set_named_talent(
                        1,
                        Some((
                            "Talent_Lance_Rollout",
                            std::num::NonZeroU8::new(10).unwrap(),
                        )),
                        GameData::builtin(),
                    )
                    .unwrap();
                let index = if on_hero {
                    1
                } else {
                    r.world.tick = 15 * TICK_HZ - 1;
                    advance(r, rx, 2);
                    let minion = r
                        .world
                        .entities
                        .iter()
                        .position(|e| e.kind == halcyon_sim::Kind::Minion && e.team == 1)
                        .expect("first wave");
                    r.world.entities.set_position(1, Position { x: 45., y: 4. });
                    declare_victim(r, minion, 52);
                    minion
                };
                r.world.entities.set_position(0, Position { x: 0., y: 4. });
                r.world
                    .entities
                    .set_position(index, Position { x: 2., y: 4. });
                r.world.entities.set_max_hp(index, 2000.);
                r.world.entities.set_hp(index, 2000.);
                r.world.entities[0].item_stats.armor_pierce = 1.;
                r.world.entities.set_ability_ranks(0, [1; 3]);
                r.world.entities.set_energy(0, 400.);
                let power = r.world.entities[0].weapon_power();
                let victim = u32::from(wire_id(r.world.entities[index].id));
                r.receive(
                    0,
                    0,
                    RequestPointAbilityBody {
                        coordinates: [5., 0., 4.],
                        selector: catalog::primary_selector(
                            EntityTemplate::Lance.as_raw(),
                            AbilitySlot::C,
                        )
                        .expect("Lance Combat Roll selector"),
                    }
                    .encode_padded(),
                )
                .unwrap();
                let sent = advance(r, rx, 20);
                let hits: Vec<_> = sent
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.is(Opcode::HealthImpact))
                    .map(|(at, m)| (at, ImpactBody::read_body(&m.body).unwrap()))
                    .filter(|(_, p)| p.target == victim && p.source == LANCE)
                    .collect();
                let [(at, got)] = hits[..] else {
                    panic!("#{n}: {hits:?}")
                };
                let recorded = ImpactBody::read_body(&f[&n].body).unwrap();
                assert!(
                    (got.operand + power * LEVEL_TEN).abs() < 0.001,
                    "{got:?} at {power}"
                );
                assert_eq!(
                    got,
                    ImpactBody {
                        source: LANCE,
                        target: victim,
                        operand: got.operand,
                        ..recorded
                    }
                );
                let expected: &[usize] = if on_hero { &[18419, 18420] } else { &[] };
                assert_eq!(
                    sent.iter().filter(|m| reveals(m)).count(),
                    expected.len(),
                    "#{n}"
                );
                let local = |actor| {
                    if actor == recorded.source {
                        LANCE
                    } else {
                        victim
                    }
                };
                for (actual, original) in sent[at - expected.len()..at].iter().zip(expected) {
                    assert_eq!(actual.known_opcode(), f[original].known_opcode());
                    let (got, want) = (grant(actual).unwrap(), grant(&f[original]).unwrap());
                    assert_eq!(got.extras, want.extras);
                    let mut want = want.prefix;
                    want.target = local(want.target);
                    want.source = local(want.source);
                    want.instance = got.prefix.instance;
                    assert_eq!(got.prefix, want, "#{original}");
                }
            },
        );
    }
}
