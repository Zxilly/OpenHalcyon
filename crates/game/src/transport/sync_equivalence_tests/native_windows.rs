//! Rank-two releases. Exercise the native timing and geometry through
//! commands, then read the recipient's balances and remaining effects.
use super::*;
use rank_delivery::rank_two;
use rank_transitions::{ARAL_GROUND, self_order};
use retail_boundaries::resource;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Skill {
    Star,
    Nova,
    Marked,
    Repeat,
    Binding,
    Oblivion,
    Spear,
    Strike,
    Volley,
    Rocket,
    Grenade,
    Barrage,
    Mist,
    Center,
    Edge,
}
use Skill::*;

struct Window {
    skill: Skill,
    play: (u64, usize),
    energy_change: (u64, usize, u32),
    // Tick, index in the delivery batch, binary32 delta, impact presentation.
    contacts: &'static [(u64, usize, u32, u16)],
    wire: u32,
    energy: u32,
    hp: u32,
}

// These are the shipped rank-two inputs to the wire expectations below.
// Keep the data check separate from the expected packet values. In
// particular, a capped aim or an unspent refund may mask a data change.
fn check_rank_two(skill: Skill, hero: &str, slot: AbilitySlot) {
    use halcyon_data::{AbilitySlot as DataSlot, EntityTemplate, GameData};
    let parameters: &[(&str, f32)] = match skill {
        Star | Nova => &[
            ("Range", 7.),
            ("Star AOE Range", 2.1),
            ("MINION_DAMAGE_REDUCTION", 0.5),
            ("OutOfRange Structure Reduction", 0.33),
            ("Star Damage Delay", 0.6),
            ("Celeste Star Duration", 10.),
            ("Nova Damage Delay", 0.4),
            ("Nova AOE Range", 3.5),
        ],
        Binding | Marked => &[("STUN_DURATION", 0.5)],
        Oblivion => &[("CAST_DELAY", 1.)],
        Spear => &[("Range", 12.)],
        Strike => &[
            ("MissileAOERadius", 2.2),
            ("AbilityAreset", 0.55),
            ("DashSpeed", 18.),
            ("NumberOfShots", 4.),
            ("ShotTravelTime", 0.7),
            ("LockOnDurationBonus", 1.5),
        ],
        Volley => &[
            ("LockOnMaxDistanceBonus", 3.),
            ("DELAY", 1.3),
            ("Duration", 3.),
            ("SlowMagnitude", 0.6),
            ("STUN_DURATION", 0.5),
            ("Cluster Missile Range", 2.),
        ],
        Rocket => &[
            ("RANGE", 9.),
            ("DASH_DISTANCE", -4.),
            ("DASH_DURATION", 0.2),
        ],
        Grenade => &[("RANGE", 9.), ("STUN_DURATION", 0.5), ("DURATION", 5.)],
        Barrage | Repeat => &[
            ("RANGE", 18.),
            ("DURATION", 8.),
            ("SLOW_STRENGTH", 0.35),
            ("DAMAGE_REDUCTION", 0.33),
        ],
        Mist => &[
            ("GracePeriodAtStart", 0.7),
            ("StunDuration", 0.8),
            ("TrapArmDuration", 1.2),
            ("TrapAOESize", 3.),
        ],
        Center | Edge => &[
            ("Center Radius", 2.8),
            ("Percent Damage At Edge", 0.65),
            ("Reveal Duration", 3.),
        ],
    };
    let template = EntityTemplate::from_hero_id(hero).unwrap();
    let data_slot = match slot {
        A => DataSlot::A,
        B => DataSlot::B,
        C => DataSlot::C,
    };
    for &(key, value) in parameters {
        let row = GameData::builtin()
            .ability_ranks_for_slot(template, data_slot, key)
            .unwrap_or_else(|| panic!("{hero} {slot:?} {key}"));
        assert_eq!(row[1].to_bits(), value.to_bits(), "{hero} {slot:?} {key}");
    }
}

fn prepare(q: KnownQueue, skill: Skill) -> Duel {
    let (hero, slot, distance, aim, steps) = match skill {
        // At distance three from the star, only the nova connects.
        Nova => ("Celeste", A, 1., 4., 12),
        Marked => ("Magnus", B, 3., 3., 12),
        Repeat => ("Warhawk", C, 3., 3., 51),
        Star => ("Celeste", A, 3., 4., 18),
        Binding => ("Magnus", B, 3., 7., 16),
        Oblivion => ("Magnus", C, 3., 7., 28),
        Spear => ("Varya", A, 3., 10., 31),
        Strike => ("Skye", B, 3., 6., 25),
        Volley => ("Skye", C, 3., 3., 34),
        Rocket => ("Warhawk", A, 3., 7., 19),
        Grenade => ("Warhawk", B, 3., 4., 107),
        Barrage => ("Warhawk", C, 3., 3., 60),
        Mist => ("Kestrel", B, 2.5, 0., 14),
        Center => ("Baron", C, 2., 2., 65),
        Edge => ("Baron", C, 2., 6., 65),
    };
    check_rank_two(skill, hero, slot);
    let mut d = rank_two(q, hero);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: distance, y: 0. });
    if matches!(skill, Strike | Volley) {
        // Acquire a real lock. The first hit in each Skye trace is the basic.
        d.order(Command::Attack(d.victim));
        walk(&mut d, 12);
    }
    if matches!(skill, Nova | Marked | Repeat) {
        let (first, wait) = match skill {
            Nova => (A, 60),
            Marked => (A, 17),
            Repeat => (C, 6),
            _ => unreachable!(),
        };
        cast(&mut d, first, aim);
        walk(&mut d, wait);
    }
    if skill == Mist {
        self_order(&mut d, B);
        walk(&mut d, 23);
        d.order(Command::Attack(d.victim));
    } else {
        cast(&mut d, slot, aim);
    }
    walk(&mut d, steps);
    d
}

fn release(d: &Duel, q: KnownQueue, w: &Window) {
    let (t, i) = w.play;
    let b = batch(&d.seat, t);
    let height = match q {
        CasualAral if matches!(w.skill, Star | Nova | Spear) => 0,
        CasualAral => ARAL_GROUND,
        SoloBots => 0,
        _ => FLOOR,
    };
    let (selector, x): (u8, f32) = match w.skill {
        Star | Nova => (0, 4.),
        Marked => (1, 3.),
        Binding => (1, 7.),
        Oblivion => (2, 7.),
        Spear => (0, 10.),
        Strike => (2, 6.),
        Volley => (4, 3.),
        Rocket => (0, 7.),
        Grenade => (1, 4.),
        Barrage | Repeat => (2, 3.),
        Mist => (1, 0.),
        Center => (3, 2.),
        Edge => (3, 6.),
    };
    if w.skill == Mist {
        play(&b[i], OWNER, u32::MAX, selector);
    } else {
        point_play(&b[i], selector, [x.to_bits(), height, 0]);
    }
    let (t, i, bits) = w.energy_change;
    let mode = u8::from(matches!(q, BlitzBotsSolo | SoloBotsFold));
    assert_eq!(
        batch(&d.seat, t)[i],
        resource(ActorResource::Energy, bits, mode)
    );
    match w.skill {
        Nova | Marked => {
            let aim = if w.skill == Nova { 4f32 } else { 3f32 };
            point_play(
                &batch(&d.seat, 702)[if q == SoloBots { 2 } else { 1 }],
                0,
                [aim.to_bits(), height, 0],
            );
        }
        Repeat => {
            // ARAL publishes both contacts under a single point play.
            let plays: Vec<_> = d
                .seat
                .history
                .iter()
                .flat_map(|(t, b)| {
                    b.iter().filter_map(move |m| {
                        (m.is(Opcode::PlayPointAbility) && m.body.starts_with(&OWNER.to_be_bytes()))
                            .then_some(*t)
                    })
                })
                .collect();
            if q == CasualAral {
                assert_eq!(plays, [706]);
            } else {
                assert_eq!(plays, [702, 709]);
                point_play(&batch(&d.seat, 709)[0], 5, [3f32.to_bits(), height, 0]);
                if mode == 1 {
                    assert_eq!(
                        batch(&d.seat, 709)[1],
                        resource(ActorResource::Energy, bits, 1)
                    );
                }
            }
        }
        _ => {}
    }
    let target = u32::from(wire_id(d.victim));
    let expected: Vec<_> = w
        .contacts
        .iter()
        .map(|&(tick, index, bits, word)| {
            let m = &batch(&d.seat, tick)[index];
            let h = hit(m).unwrap();
            assert_eq!(
                (h.source, h.target, h.operand.to_bits()),
                (OWNER, target, bits)
            );
            (tick, f32::from_bits(bits), word, u8::from(word != 5), 0)
        })
        .collect();
    assert_eq!(impacts(&d.seat, OWNER, target), expected);
}

fn launches(d: &Duel, q: KnownQueue, skill: Skill) {
    let (slot, ground) = match q {
        CasualAral => (16, ARAL_GROUND),
        SoloBots => (14, 0x3d75be29),
        _ => (17, FLOOR),
    };
    let rocket = skill == Rocket;
    if rocket || skill == Strike {
        let (tick, index, x, speed) = match (rocket, q) {
            (true, CasualAral) => (702, 2, -4., 20.),
            (true, _) => (702, 0, -4., 20.),
            (false, CasualAral) => (715, 10, 6., 18.),
            (false, _) => (715, 1, 6., 18.),
        };
        let m = &batch(&d.seat, tick)[index];
        assert!(m.is(Opcode::AutoMoveTo));
        assert_eq!(
            m.forced_move().unwrap(),
            ForcedMove {
                actor: OWNER,
                mode: ForcedMoveMode::Dash,
                speed,
                destination: [x, f32::from_bits(ground), 0.]
            }
        );
    }
    if rocket {
        let m = &batch(&d.seat, 702)[if q == CasualAral { 4 } else { 5 }];
        let Fields::Projectile(ProjectileAction::FireDirected(p)) = m.fields().unwrap() else {
            panic!("missing rocket")
        };
        assert_eq!(
            (p.projectile, p.profile_word, p.operand, p.slots),
            (2200, 0xe82d4f29, 199, [slot; 2])
        );
        assert_eq!(
            p.values.map(f32::to_bits),
            [0, 0, 0, 0x3f800000, 0, 0x3f800000, 0, 0x41c00000]
        );
        return;
    }
    let shots: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 715)
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                if !m.is(Opcode::FirePointProjectile) {
                    return None;
                }
                let Fields::Projectile(ProjectileAction::FirePoint(p)) = m.fields().unwrap() else {
                    unreachable!()
                };
                assert_eq!(p.slots, [slot; 2]);
                Some((
                    *t,
                    p.projectile,
                    p.profile_word,
                    p.operand,
                    p.values.map(f32::to_bits),
                ))
            })
        })
        .collect();
    if skill == Spear {
        let y = if matches!(q, CasualAral | SoloBots) {
            0
        } else {
            FLOOR
        };
        let (tick, id) = if q == CasualAral {
            (721, 2201)
        } else {
            (723, 2200)
        };
        let point = [10f32.to_bits(), y, 0];
        point_play(&batch(&d.seat, 702)[if y == 0 { 4 } else { 3 }], 1, point);
        assert_eq!(shots, [(tick, id, 0x6f486dee, 132, [point[0], y, 0, 0])]);
    } else {
        let id = if q == CasualAral { 2202 } else { 2201 };
        let missile = |tick, offset: u32, x: f32, side: f32| {
            let profile = if side > 0. { 0x4578de4f } else { 0x3b78ce91 };
            (
                tick,
                id + offset,
                profile,
                111,
                [x.to_bits(), 0, 0, side.to_bits()],
            )
        };
        assert_eq!(
            shots,
            [
                missile(715, 0, 3., 1.),
                missile(717, 1, 4., -1.),
                missile(719, 2, 5., 1.),
                missile(723, 3, 6., -1.)
            ]
        );
    }
}

async fn verify(path: Route, q: KnownQueue, w: Window) {
    let mut d = prepare(q, w.skill);
    release(&d, q, &w);
    let target = u32::from(wire_id(d.victim));
    let rise = q == SoloBots;
    let aral = q == CasualAral;
    let offset = if rise { 1024 } else { 0 };
    if matches!(w.skill, Spear | Rocket | Strike) {
        launches(&d, q, w.skill);
    }
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].energy.to_bits(), w.energy);
    assert_eq!(m.actors[&target].hp.to_bits(), w.hp);
    let (tick, i, _, _) = w.contacts[0];
    let at = |t, def, id, dur| grant_at(batch(&d.seat, t), def, target, id, dur);
    let effect =
        |def, id, live, restored| timed(&m, path, target, def, (id, w.wire), live, restored);
    match w.skill {
        Nova => {
            let b = &batch(&d.seat, 769)[if q == SoloBotsFold { 11 } else { 12 }];
            assert!(b.is(Opcode::ApplyBuffExtended));
            let Fields::BuffApplication(g) = b.fields().unwrap() else {
                unreachable!()
            };
            let def = Def::CelesteStarHit;
            assert_eq!(
                g.prefix,
                BuffPrefix {
                    source: OWNER,
                    target,
                    definition: def.as_raw(),
                    instance: 30011,
                    duration_bits: 0x3c00
                }
            );
            assert_eq!(
                g.extras,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4]
                })
            );
            effect(
                def,
                30011,
                (0x3c00, 789),
                if path == Seek {
                    (0x399a, 790)
                } else {
                    (0x3999, 789)
                },
            );
        }
        Marked => {
            let (t, id, index, remaining) = if aral {
                (725, 586, 4, (0x30cd, 736))
            } else {
                (727, 4194820 + offset, 1, (0x3400, 737))
            };
            assert_eq!(at(t, Def::Stunned, id, 0x3800), index);
            effect(Def::Stunned, id, (0x3800, t + 10), remaining);
        }
        Star => {
            let def = Def::CelesteStarHit;
            assert_eq!(
                at(712, def, 30005, 0x3c00),
                i + if aral || rise { 1 } else { 3 }
            );
            effect(
                def,
                30005,
                (0x3c00, 732),
                if path == Seek {
                    (0x38cd, 733)
                } else {
                    (0x38cc, 732)
                },
            );
        }
        Binding | Oblivion => {
            let binding = w.skill == Binding;
            let def = Def::MagnusPerkSpellMark;
            let (id, index, remaining) = match (binding, q) {
                (true, CasualAral) => (30004, 21, (0x42e6, 787)),
                (false, CasualAral) => (30007, 22, (0x4300, 800)),
                (true, _) => (
                    4194873 + offset,
                    if rise {
                        10
                    } else if q == BlitzBotsSolo {
                        11
                    } else {
                        9
                    },
                    (0x431a, 790),
                ),
                (false, _) => (
                    4194873 + offset,
                    if q == BlitzBotsSolo { 12 } else { 10 },
                    (0x4333, 802),
                ),
            };
            assert_eq!(at(tick, def, id, 0x4400), index);
            effect(def, id, (0x4400, tick + 80), remaining);
        }
        Spear => {
            assert_eq!(
                at(
                    tick,
                    Def::VaryaSpearImpact,
                    if aral { 30003 } else { 30004 },
                    0x34cc
                ),
                if aral {
                    18
                } else if rise {
                    9
                } else {
                    i - 1
                }
            );
            let id = if aral { 30007 } else { 30003 };
            let b = &batch(&d.seat, 723)[if aral {
                0
            } else if rise {
                2
            } else {
                3
            }];
            assert!(b.is(Opcode::ApplyBuffExtended));
            let Fields::BuffApplication(g) = b.fields().unwrap() else {
                unreachable!()
            };
            let def = Def::SpeedDecayingUsingBuffVar;
            assert_eq!(
                g.prefix,
                BuffPrefix {
                    target: OWNER,
                    source: OWNER,
                    definition: def.as_raw(),
                    instance: id,
                    duration_bits: 0x4066
                }
            );
            assert_eq!(
                g.extras,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0x3f8ccccd, 0, 0, 0]
                })
            );
            timed(
                &m,
                path,
                OWNER,
                def,
                (id, w.wire),
                (0x4066, 767),
                if path == Seek {
                    (0x3ecc, 767)
                } else {
                    (0x3ecd, 768)
                },
            );
        }
        Strike => {
            let def = Def::SkyeLockedOnTarget;
            assert_eq!(at(715, def, 30005, 0x4480), if aral { 5 } else { 6 });
            for (tick, id) in [(727, 30009), (731, 30010), (733, 30011)] {
                assert_eq!(at(tick, Def::SkyeMissileHit, id, 0x3c00), 1);
            }
            effect(def, 4194866 + offset, (0x4480, 805), (0x4280, 805));
        }
        Volley => {
            assert_eq!(
                at(
                    739,
                    Def::Stunned,
                    if aral { 587 } else { 4194820 + offset },
                    0x3800
                ),
                if aral { 3 } else { 0 }
            );
            for (n, t) in (741..=749).step_by(2).enumerate() {
                let id = if n == 0 {
                    4194822 + offset
                } else {
                    30010 + 2 * n as u32
                };
                let start = at(
                    t,
                    Def::SkyeVolleySlow,
                    if n == 0 { 30010 } else { id - 1 },
                    0x2e66,
                );
                assert_eq!(at(t, Def::Slow, id, 0x2e66), start + 1);
            }
            effect(Def::Slow, 30018, (0x2e66, 751), (0x2e66, 751));
        }
        Rocket => {
            let def = Def::WarhawkEnhancedBasicAttack;
            assert_eq!(
                grant_at(batch(&d.seat, 702), def, OWNER, 4194583, 0x4500),
                if aral { 5 } else { 6 }
            );
            timed(
                &m,
                path,
                OWNER,
                def,
                (4194583, w.wire),
                (0x4500, 802),
                (0x440d, 803),
            );
        }
        Grenade => {
            let id = if aral { 597 } else { 4194820 + offset };
            assert_eq!(
                at(802, Def::Stunned, id, 0x3800),
                if aral {
                    i + 1
                } else {
                    i - 1 - usize::from(rise)
                }
            );
            effect(Def::Stunned, id, (0x3800, 812), (0x30cd, 813));
        }
        Barrage | Repeat => {
            let slow = Def::Slow;
            let id = 4194822 + offset;
            let pulses: Vec<_> = d
                .seat
                .history
                .iter()
                .flat_map(|(t, b)| {
                    b.iter().filter_map(move |message| {
                        let g = application(message)?;
                        (g.target == target && g.definition == slow.as_raw()).then_some((
                            *t,
                            g.source,
                            g.instance,
                            g.duration_bits,
                        ))
                    })
                })
                .collect();
            assert_eq!(
                pulses,
                // Reattaching appends the restored slow to seat history
                // at the checkpoint, between consecutive field pulses.
                (731..=759)
                    .step_by(4)
                    .chain((path == Reconnect).then_some(d.tick()))
                    .map(|t| (t, OWNER, id, 0x30cd))
                    .collect::<Vec<_>>()
            );
            if w.skill == Repeat {
                effect(
                    slow,
                    id,
                    (0x30cd, 763),
                    if path == Seek {
                        (0x2e66, 762)
                    } else {
                        (0x30cd, 764)
                    },
                );
            } else if path == Seek {
                assert!(active(&m, target, slow).is_none());
            } else {
                effect(slow, id, (0x30cd, 763), (0x30cd, 766));
            }
        }
        Mist => {
            let (index, restored) = match q {
                CasualAral => (7, (0x3733, 749)),
                BlitzBotsSolo => (10, (0x34cd, 747)),
                SoloBotsFold => (2, (0x3866, 751)),
                SoloBots => (2, (0x3400, 745)),
                _ => unreachable!(),
            };
            let id = if aral { 587 } else { 4194820 + offset };
            assert_eq!(at(tick, Def::Stunned, id, 0x3a66), index);
            effect(Def::Stunned, id, (0x3a66, tick + 16), restored);
        }
        Center | Edge => {
            // The cannon reveals the victim with a self-sourced grant.
            let id = 4194832 + offset;
            let index = match q {
                CasualAral if w.skill == Edge => 11,
                SoloBotsFold => 8,
                _ => 9,
            };
            let b = &batch(&d.seat, 762)[index];
            assert!(b.is(Opcode::ApplyBuffCompact));
            let grant = BuffPrefix {
                source: target,
                target,
                definition: Def::Revealed.as_raw(),
                instance: id,
                duration_bits: 0x4200,
            };
            assert_eq!(application(b), Some(grant));
            let (instance, wire) = path.ids(id, w.wire);
            let g = &m.actors[&target].buffs[&instance];
            let duration_bits = if path == Live { 0x4200 } else { 0x4180 };
            assert_eq!(
                (g.prefix, g.wire_instance, g.expires),
                (
                    BuffPrefix {
                        duration_bits,
                        instance,
                        ..grant
                    },
                    wire,
                    Some(822)
                )
            );
        }
    }
}

// Each row pins the play and payment separately. A delayed payment can
// land in another tick, e.g. at the launch of Varya's spear.
macro_rules! windows {
    ($name:ident, $queue:ident, $($test:ident: $skill:ident, $play:expr, $payment:expr,
      $wire:literal, $energy:literal, $hp:literal, $contacts:expr;)+) => {
        mod $name {
            use super::*;
            $(async fn $test(path: Route) {
                verify(path, $queue, Window {
                    skill: $skill,
                    play: $play,
                    energy_change: $payment,
                    contacts: $contacts,
                    wire: $wire,
                    energy: $energy,
                    hp: $hp,
                }).await;
            })+
            delivery_routes!($($test),+);
        }
    }
}

windows!(aral, CasualAral,
    supernova_radius: Nova, (763, 1), (763, 0, 0xc20c0000), 7038, 0x43d36c8b, 0x4484879b,
        &[(769, 11, 0xc2dd8649, 10)];
    binding_after_mark: Marked, (720, 1), (720, 0, 0xc28c0000), 586, 0x43b74ed9, 0x4477f6ff,
        &[(707, 19, 0xc2d5e2c2, 10),
          (725, 2, 0xc298c68a, 74)];
    overlapping_barrage: Repeat, (706, 1), (706, 0, 0xc2fa0000), 7038, 0x4336028f, 0x4438f2df,
        &[(746, 10, 0xc39b1133, 10),
          (748, 2, 0xc2ccb04f, 10),
          (756, 1, 0xc13754a6, 10),
          (758, 1, 0xc13754a6, 10)];
    star_formation: Star, (702, 1), (702, 0, 0xc20c0000), 7030, 0x43df4ed9, 0x4488653a,
        &[(712, 11, 0xc2a80d98, 10)];
    binding_light: Binding, (702, 1), (702, 0, 0xc28c0000), 7029, 0x43cb0000, 0x4488d397,
        &[(707, 19, 0xc298c68a, 74)];
    oblivion: Oblivion, (702, 1), (702, 0, 0xc2fa0000), 7032, 0x43b24ed9, 0x445e2f18,
        &[(720, 10, 0xc38f3a22, 10)];
    storm_spear: Spear, (702, 1), (702, 0, 0xc3ed8000), 7032, 0x4433e6f0, 0x4487df26,
        &[(722, 22, 0xc2a80d98, 10)];
    suri_strike: Strike, (715, 1), (715, 0, 0xc28c0000), 7030, 0x43d09db2, 0x44707335,
        &[(710, 3, 0xc264a97d, 5),
          (727, 7, 0xc2e529d0, 74),
          (731, 2, 0xc1b754a6, 74),
          (733, 2, 0xc1b754a6, 74)];
    cluster_volley: Volley, (715, 1), (715, 0, 0xc2b40000), 7055, 0x43c69db2, 0x447be87b,
        &[(710, 3, 0xc264a97d, 5),
          (741, 3, 0xc1b754a6, 394),
          (743, 3, 0xc1b754a6, 394),
          (745, 4, 0xc1b754a6, 394),
          (747, 3, 0xc1b754a6, 394),
          (749, 3, 0xc1b754a6, 394)];
    rocket_recoil: Rocket, (702, 1), (702, 0, 0xc20c0000), 7022, 0x438255c3, 0x447e9732,
        &[(703, 9, 0xc31cd3dd, 5)];
    grenade_fuse: Grenade, (702, 1), (702, 0, 0xc2340000), 597, 0x4388acce, 0x4479c829,
        &[(802, 10, 0xc32bdf5c, 10)];
    barrage_burn: Barrage, (706, 1), (706, 0, 0xc2fa0000), 7036, 0x4336028f, 0x4455663c,
        &[(746, 10, 0xc39b1133, 10),
          (756, 1, 0xc13754a6, 10)];
    armed_mist: Mist, (702, 1), (702, 0, 0xc2dc0000), 587, 0x43a6051e, 0x446ab3bd,
        &[(733, 5, 0xc272c235, 5),
          (733, 6, 0xc32fb11f, 10)];
    cannon_center: Center, (702, 1), (702, 0, 0xc2fa0000), 7031, 0x43bac9fc, 0x441585de,
        &[(762, 11, 0xc40f3a22, 10)];
    cannon_edge: Edge, (702, 1), (702, 0, 0xc2fa0000), 7031, 0x43bac9fc, 0x4447a704,
        &[(762, 15, 0xc3ba31f8, 10)];
);

windows!(blitz, BlitzBotsSolo,
    supernova_radius: Nova, (763, 0), (763, 4, 0x44116853), 7108, 0x44116853, 0x44e037e9,
        &[(769, 10, 0xc2c2816b, 10)];
    binding_after_mark: Marked, (720, 2), (725, 1, 0x44038d71), 7092, 0x44038d71, 0x44db723d,
        &[(709, 8, 0xc2bbcc68, 10),
          (727, 2, 0xc286244a, 10)];
    overlapping_barrage: Repeat, (702, 1), (706, 2, 0x43848000), 7107, 0x438c8667, 0x44b91742,
        &[(746, 8, 0xc39c4670, 10),
          (748, 1, 0xc2ce4880, 10),
          (756, 1, 0xc120f859, 10),
          (758, 1, 0xc120f859, 10)];
    star_formation: Star, (702, 1), (702, 5, 0x44164000), 7092, 0x44178d71, 0x44e65863,
        &[(712, 10, 0xc2938e51, 10)];
    binding_light: Binding, (702, 1), (707, 1, 0x440d8000), 7086, 0x440d8000, 0x44e3fdbb,
        &[(709, 8, 0xc286244a, 10)];
    oblivion: Oblivion, (702, 1), (702, 3, 0x43ff8000), 7090, 0x44010d71, 0x44ccef7f,
        &[(722, 8, 0xc37b840b, 10)];
    storm_spear: Spear, (702, 1), (723, 2, 0x445ac000), 7092, 0x445ac000, 0x44e3271b,
        &[(724, 9, 0xc2938e51, 10)];
    suri_strike: Strike, (715, 2), (715, 4, 0x440d8000), 7090, 0x44101ae2, 0x44d9b979,
        &[(706, 3, 0xc26dbdbe, 5),
          (727, 2, 0xc2c9366f, 74),
          (731, 2, 0xc1a0f859, 74),
          (733, 2, 0xc1a0f859, 74)];
    cluster_volley: Volley, (715, 0), (715, 2, 0x44088000), 7123, 0x440b1ae2, 0x44dec13d,
        &[(706, 3, 0xc26dbdbe, 5),
          (741, 3, 0xc1a0f859, 394),
          (743, 3, 0xc1a0f859, 394),
          (745, 108, 0xc1a0f859, 394),
          (747, 3, 0xc1a0f859, 394),
          (749, 3, 0xc1a0f859, 394)];
    rocket_recoil: Rocket, (702, 2), (702, 4, 0x43b18000), 7084, 0x43b42ccd, 0x44dd150c,
        &[(703, 8, 0xc313e1e2, 5)];
    grenade_fuse: Grenade, (702, 1), (702, 5, 0x43ac8000), 7107, 0x43b9e001, 0x44d982e6,
        &[(802, 10, 0xc316e8d3, 10)];
    barrage_burn: Barrage, (702, 1), (706, 2, 0x43848000), 7105, 0x438c8667, 0x44c73dbb,
        &[(746, 8, 0xc39c4670, 10),
          (756, 1, 0xc120f859, 10)];
    armed_mist: Mist, (702, 9), (702, 14, 0x43b30000), 7100, 0x43ba3334, 0x44d39bb0,
        &[(730, 13, 0xc28ad2d3, 5),
          (730, 14, 0xc31a4355, 10)];
    cannon_center: Center, (702, 0), (702, 4, 0x440ac000), 7101, 0x4416aeb7, 0x44ad7efd,
        &[(762, 10, 0xc3fb840b, 10)];
    cannon_edge: Edge, (702, 0), (702, 4, 0x440ac000), 7101, 0x4416aeb7, 0x44c380f2,
        &[(762, 10, 0xc3a37c39, 10)];
);

windows!(fold, SoloBotsFold,
    supernova_radius: Nova, (763, 0), (763, 4, 0x43a04b85), 7060, 0x43a04b85, 0x441a8aab,
        &[(769, 9, 0xc2f1aaab, 10)];
    binding_after_mark: Marked, (720, 8), (725, 1, 0x438643d7), 7020, 0x438643d7, 0x44079852,
        &[(709, 7, 0xc2e95555, 10),
          (727, 2, 0xc2a6aaab, 10)];
    overlapping_barrage: Repeat, (702, 1), (706, 2, 0x42d20000), 7054, 0x42e70f5d, 0x4399a5f9,
        &[(746, 7, 0xc39a2aab, 10),
          (748, 1, 0xc2cb8001, 10),
          (756, 1, 0xc1480000, 10),
          (758, 1, 0xc1480000, 10)];
    star_formation: Star, (702, 1), (702, 5, 0x43ac8000), 7014, 0x43ae43d7, 0x4422ada7,
        &[(712, 9, 0xc2b75555, 10)];
    binding_light: Binding, (702, 1), (707, 1, 0x439b0000), 7002, 0x439b0000, 0x4423eaab,
        &[(709, 7, 0xc2a6aaab, 10)];
    oblivion: Oblivion, (702, 1), (702, 3, 0x437f0000), 7018, 0x438143d7, 0x43d54000,
        &[(722, 7, 0xc39c4000, 10)];
    storm_spear: Spear, (702, 1), (723, 2, 0x43ed8000), 7020, 0x43ed8000, 0x4421d555,
        &[(724, 8, 0xc2b75555, 10)];
    suri_strike: Strike, (715, 2), (715, 4, 0x439b0000), 7004, 0x439e87ae, 0x4400d806,
        &[(706, 2, 0xc25d89d9, 5),
          (727, 2, 0xc2fa0000, 74),
          (731, 2, 0xc1c80000, 74),
          (733, 2, 0xc1c80000, 74)];
    cluster_volley: Volley, (715, 0), (715, 2, 0x43910000), 7061, 0x439487ae, 0x440d5806,
        &[(706, 2, 0xc25d89d9, 5),
          (741, 3, 0xc1c80000, 394),
          (743, 3, 0xc1c80000, 394),
          (745, 3, 0xc1c80000, 394),
          (747, 3, 0xc1c80000, 394),
          (749, 3, 0xc1c80000, 394)];
    rocket_recoil: Rocket, (702, 2), (702, 4, 0x43430000), 7001, 0x4346828f, 0x4410a22a,
        &[(703, 7, 0xc323d89e, 5)];
    grenade_fuse: Grenade, (702, 1), (702, 5, 0x43390000), 7084, 0x434a8ccb, 0x4409e000,
        &[(802, 9, 0xc33b8000, 10)];
    barrage_burn: Barrage, (702, 1), (706, 2, 0x42d20000), 7052, 0x42e70f5d, 0x43d2c5f9,
        &[(746, 7, 0xc39a2aab, 10),
          (756, 1, 0xc1480000, 10)];
    armed_mist: Mist, (702, 9), (702, 14, 0x43930000), 7030, 0x43970000, 0x43f86f00,
        &[(735, 5, 0xc2576276, 5),
          (735, 6, 0xc33faaab, 10)];
    cannon_center: Center, (702, 0), (702, 4, 0x43430000), 7051, 0x435a028f, 0x42e40000,
        &[(762, 9, 0xc41c4000, 10)];
    cannon_edge: Edge, (702, 0), (702, 4, 0x43430000), 7051, 0x435a028f, 0x43a66001,
        &[(762, 9, 0xc3cb1fff, 10)];
);

windows!(rise, SoloBots,
    supernova_radius: Nova, (763, 1), (763, 0, 0xc20c0000), 7106, 0x43a04b85, 0x4417caab,
        &[(769, 11, 0xc2f1aaab, 10)];
    binding_after_mark: Marked, (720, 9), (720, 8, 0xc28c0000), 7058, 0x438643d7, 0x4404c99a,
        &[(709, 9, 0xc2e95555, 10),
          (727, 3, 0xc2a6aaab, 10)];
    overlapping_barrage: Repeat, (702, 2), (702, 1, 0xc2fa0000), 7098, 0x42e70f5d, 0x43940888,
        &[(746, 9, 0xc39a2aab, 10),
          (748, 2, 0xc2cb8001, 10),
          (756, 2, 0xc1480000, 10),
          (758, 2, 0xc1480000, 10)];
    star_formation: Star, (702, 2), (702, 1, 0xc20c0000), 7048, 0x43ae43d7, 0x441fdeef,
        &[(712, 11, 0xc2b75555, 10)];
    binding_light: Binding, (702, 2), (702, 1, 0xc28c0000), 7036, 0x439b0000, 0x44212aab,
        &[(709, 9, 0xc2a6aaab, 10)];
    oblivion: Oblivion, (702, 2), (702, 1, 0xc2fa0000), 7056, 0x438143d7, 0x43cfc000,
        &[(722, 9, 0xc39c4000, 10)];
    storm_spear: Spear, (702, 2), (702, 1, 0xc3ed8000), 7057, 0x44052665, 0x441f1555,
        &[(724, 12, 0xc2b75555, 10)];
    suri_strike: Strike, (715, 3), (715, 2, 0xc28c0000), 7039, 0x439e87ae, 0x43fad99b,
        &[(706, 2, 0xc2666666, 5),
          (727, 3, 0xc2fa0000, 74),
          (731, 3, 0xc1c80000, 74),
          (733, 3, 0xc1c80000, 74)];
    cluster_volley: Volley, (715, 1), (715, 0, 0xc2b40000), 7108, 0x439487ae, 0x4409ecce,
        &[(706, 2, 0xc2666666, 5),
          (741, 4, 0xc1c80000, 394),
          (743, 4, 0xc1c80000, 394),
          (745, 4, 0xc1c80000, 394),
          (747, 4, 0xc1c80000, 394),
          (749, 4, 0xc1c80000, 394)];
    rocket_recoil: Rocket, (702, 3), (702, 2, 0xc20c0000), 7033, 0x4346828f, 0x440c3000,
        &[(703, 9, 0xc32a6666, 5)];
    grenade_fuse: Grenade, (702, 2), (702, 1, 0xc2340000), 7148, 0x434a8ccb, 0x44072000,
        &[(802, 11, 0xc33b8000, 10)];
    barrage_burn: Barrage, (702, 2), (702, 1, 0xc2fa0000), 7094, 0x42e70f5d, 0x43cd2888,
        &[(746, 9, 0xc39a2aab, 10),
          (756, 2, 0xc1480000, 10)];
    armed_mist: Mist, (702, 10), (702, 9, 0xc2dc0000), 7062, 0x43970000, 0x43f1bddd,
        &[(729, 6, 0xc2600000, 5),
          (729, 8, 0xc33faaab, 10)];
    cannon_center: Center, (702, 1), (702, 0, 0xc2fa0000), 7098, 0x435a028f, 0x42ce0000,
        &[(762, 11, 0xc41c4000, 10)];
    cannon_edge: Edge, (702, 1), (702, 0, 0xc2fa0000), 7098, 0x435a028f, 0x43a0e001,
        &[(762, 11, 0xc3cb1fff, 10)];
);
