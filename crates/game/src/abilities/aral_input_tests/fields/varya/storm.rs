//! ARAL 00 #65180..66420 keeps the distant caster hidden. In
//! 07 #41659..42213 two heroes on the platform take no damage.
use super::*;

pub(super) fn storm(r: &mut Room) {
    r.world.entities.set_ability_ranks(0, [0, 0, 1]);
    r.world.entities.set_energy(0, 300.);
    r.world
        .command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
}

fn reciprocal(m: &Message, target: u32) -> bool {
    grant(m).is_some_and(|g| {
        let p = g.prefix;
        p.definition == Def::RevealToBestowersTeam.as_raw()
            && [(1500, target), (target, 1500)].contains(&(p.source, p.target))
    })
}

fn damage(m: &Message, target: u32) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|h| (h.source, h.target) == (1500, target))
}

#[tokio::test]
async fn varya_storm_refreshes_idris_lockout_on_the_platform_even_without_damage() {
    let f = fixture(include_str!(
        "../../../../modes/aral/fixtures/varya_storm_sight.tsv"
    ));
    for learned in [true, false] {
        aral_with_opponent(
            EntityTemplate::Varya,
            Some(EntityTemplate::Idris),
            |r, _| {
                r.world
                    .entities
                    .set_position(0, Position { x: -36., y: 4. });
                r.world
                    .entities
                    .set_position(1, r.world.aral_hero_pad(2).unwrap());
                r.world.entities.set_position(3, Position { x: 18., y: 4. });
                r.world.entities.set_position(5, Position { x: 32., y: 4. });
                r.world
                    .entities
                    .set_ability_ranks(1, [u8::from(learned), 0, 0]);
                let (_, mut caster) = take_scene(r, 0);
                let (_, mut defender) = take_scene(r, 1);
                let hp = r.world.entities.hp(1);
                storm(r);
                let mut instances = Vec::new();
                let lockouts = |messages: &[Message]| {
                    messages
                        .iter()
                        .filter_map(grant)
                        .filter(|g| {
                            g.prefix.target == 1501
                                && g.prefix.definition == Def::IdrisABarrierLockout.as_raw()
                        })
                        .map(|g| g.prefix)
                        .collect::<Vec<_>>()
                };
                for (def, n, marker) in [
                    (Def::VaryaStrikeHitA, 35213, 35215),
                    (Def::VaryaStrikeHitB, 35476, 35477),
                ] {
                    let (sent, received) = (0..5 * TICK_HZ)
                        .find_map(|_| {
                            let sent = advance(r, &mut caster, 1);
                            let received = drain(&mut defender);
                            strike_on(&received, def, 1501).map(|_| (sent, received))
                        })
                        .unwrap();
                    assert_eq!(r.world.entities.hp(1), hp);
                    assert!(r.world.aral_platform_remaining_ticks(2) > 0);
                    assert_eq!(lockouts(&sent), lockouts(&received));
                    for batch in [sent, received] {
                        let i = strike_on(&batch, def, 1501).unwrap();
                        compare_marker(&batch[i], &f[&n], 1501, 1500, None);
                        if n == 35213 {
                            compare_debit(&batch[i + 1], &f[&35214], 1501);
                        }
                        assert!(
                            batch
                                .iter()
                                .all(|m| !reciprocal(m, 1501) && damage(m, 1501).is_none())
                        );
                        assert_eq!(lockouts(&batch).len(), usize::from(learned));
                        if learned {
                            compare_marker(&batch[i + marker - n], &f[&marker], 1501, 1501, None);
                            instances.push(lockouts(&batch)[0].instance);
                        }
                    }
                }
                let (scene, _) = take_scene(r, 1);
                let active = lockouts(&scene);
                assert_eq!(active.len(), usize::from(learned));
                if learned {
                    assert_ne!(instances[0], instances[2]);
                    assert_eq!(active[0].instance, instances[0]);
                    assert_eq!(active[0].duration(), 7.);
                }
            },
        );
    }
}

#[tokio::test]
async fn varya_storm_marks_both_platform_heroes_but_only_damages_the_exposed_hero() {
    let f = fixture(include_str!(
        "../../../../modes/aral/fixtures/varya_storm_sight.tsv"
    ));
    aral(EntityTemplate::Varya, |r, _| {
        r.world
            .entities
            .set_position(0, Position { x: -36., y: 4. });
        r.world.entities.set_position(1, Position { x: 22., y: 4. });
        let (_, mut caster) = take_scene(r, 0);
        let (_, mut defender) = take_scene(r, 3);
        let hp = [1, 3, 5].map(|i| r.world.entities.hp(i));
        storm(r);
        let mut sent = vec![];
        let mut received = vec![];
        for _ in 0..9 * TICK_HZ {
            sent.extend(advance(r, &mut caster, 1));
            received.extend(drain(&mut defender));
            if strike_on(&sent, Def::VaryaStrikeHitC, 1503).is_some() {
                break;
            }
        }
        assert!(r.world.entities.hp(1) < hp[0]);
        assert_eq!([3, 5].map(|i| r.world.entities.hp(i)), [hp[1], hp[2]]);
        for (target, pulse, samples) in [
            (1503, 41659, [41677, 41911, 42213]),
            (1505, 41662, [41680, 41909, 42212]),
        ] {
            let first = strike_on(&received, Def::VaryaStrikeHitA, target).unwrap();
            let at = received[..first]
                .iter()
                .rposition(|m| {
                    grant(m).is_some_and(|g| {
                        g.prefix.target == target
                            && g.prefix.definition == Def::AralOnSpawnPlatform.as_raw()
                    })
                })
                .unwrap();
            for j in 0..3 {
                compare_marker(&received[at + j], &f[&(pulse + j)], target, target, None);
            }
            for view in [&sent, &received] {
                for n in samples {
                    let marker = Def::from_raw(grant(&f[&n]).unwrap().prefix.definition).unwrap();
                    let i = strike_on(view, marker, target).unwrap();
                    compare_marker(&view[i], &f[&n], target, 1500, None);
                    if marker == Def::VaryaStrikeHitA {
                        compare_debit(&view[i + 1], &f[&(n + 1)], target);
                    }
                }
                assert!(
                    view.iter()
                        .all(|m| !reciprocal(m, target) && damage(m, target).is_none())
                );
            }
            assert!(r.world.visible_index(0, (target - 1500) as usize));
        }
        let i = strike_on(&sent, Def::VaryaStrikeHitA, 1501).unwrap();
        compare_marker(&sent[i], &f[&84983], 1501, 1500, None);
        compare_marker(&sent[i + 2], &f[&84984], 1500, 1501, None);
        compare_marker(&sent[i + 3], &f[&84985], 1501, 1500, None);
        compare_hit(&sent[i + 4], &f[&84986], 1501);
    });
}

#[tokio::test]
async fn varya_storm_overlapping_circles_repeat_damage_but_share_the_hit_and_sight() {
    let f = fixture(include_str!(
        "../../../../modes/aral/fixtures/varya_passive.tsv"
    ));
    aral(EntityTemplate::Varya, |r, rx| {
        let mut defender = watch(r, &[(3, 4.)]);
        r.world.entities.set_position(5, Position { x: 18., y: 4. });
        storm(r);
        let first = (0..5 * TICK_HZ)
            .map(|_| advance(r, rx, 1))
            .find(|batch| strike_on(batch, Def::VaryaStrikeHitA, 1501).is_some())
            .unwrap();
        for sent in [first, drain(&mut defender)] {
            for target in [1501, 1503] {
                let i = strike_on(&sent, Def::VaryaStrikeHitA, target).unwrap();
                compare_marker(&sent[i], &f[&35208], target, 1500, None);
                compare_debit(&sent[i + 1], &f[&35209], target);
                compare_marker(&sent[i + 2], &f[&35210], 1500, target, None);
                compare_marker(&sent[i + 3], &f[&35211], target, 1500, None);
                compare_hit(&sent[i + 4], &f[&35212], target);
                assert!(strike_on(&sent[i + 1..], Def::VaryaStrikeHitA, target).is_none());
                assert_eq!(sent.iter().filter(|m| reciprocal(m, target)).count(), 2);
                let hits: Vec<_> = sent.iter().filter_map(|m| damage(m, target)).collect();
                assert_eq!(hits.len(), 2);
                assert!((hits[1].operand - hits[0].operand * 0.5).abs() < 0.001);
            }
        }
    });
}

#[tokio::test]
async fn varya_storm_exposes_only_the_victim_for_the_two_second_flash_at_long_range() {
    use halcyon_protocol::VisibilityBody;
    let f = fixture(include_str!(
        "../../../../modes/aral/fixtures/varya_storm_sight.tsv"
    ));
    let row = |sent: &[Message], sample| {
        let mut expected = VisibilityBody::read_body(&f[&sample].body).unwrap();
        expected.actor = 1501;
        expected.index = 1;
        let actual = sent
            .iter()
            .filter(|m| m.is(Opcode::ModifyVisibility))
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .filter(|v| (v.actor, v.index) == (expected.actor, expected.index))
            .collect::<Vec<_>>();
        assert_eq!(actual, [expected], "visibility #{sample}");
    };
    for blocked in [false, true] {
        aral(EntityTemplate::Varya, |r, rx| {
            if blocked {
                equip_at_base(r, 1, halcyon_sim::BasicItem::SeraphicShell);
            }
            r.world
                .entities
                .set_position(0, Position { x: -36., y: 4. });
            r.world.entities.set_position(1, Position { x: 22., y: 4. });
            let (_, mut defender) = take_scene(r, 1);
            assert!(!r.world.visible_index(0, 1));
            assert!(!r.world.visible_index(1, 0));
            storm(r);
            for (wave, marker, hit) in [
                (Def::VaryaStrikeHitA, 65451, 65453),
                (Def::VaryaStrikeHitB, 65694, 65695),
                (Def::VaryaStrikeHitC, 65931, 65932),
            ] {
                let first = wave == Def::VaryaStrikeHitA;
                let (attack, defense) = (0..5 * TICK_HZ)
                    .find_map(|_| {
                        let attack = advance(r, rx, 1);
                        let defense = drain(&mut defender);
                        let present = |sent: &[Message]| {
                            strike_on(sent, wave, 1501).is_some()
                                || sent.iter().any(|m| damage(m, 1501).is_some())
                        };
                        (present(&attack) || present(&defense)).then_some((attack, defense))
                    })
                    .unwrap_or_else(|| panic!("missing {wave:?}, blocked={blocked}"));
                assert!(r.world.visible_index(0, 1), "victim #{marker}");
                assert!(!r.world.visible_index(1, 0), "caster #{marker}");
                for (who, sent) in [("caster", attack), ("victim", defense)] {
                    if first {
                        row(&sent, 65471);
                    }
                    let i = strike_on(&sent, wave, 1501)
                        .unwrap_or_else(|| panic!("missing #{marker} for {who}: {sent:?}"));
                    compare_marker(&sent[i], &f[&marker], 1501, 1500, None);
                    if first {
                        compare_debit(&sent[i + 1], &f[&65452], 1501);
                    }
                    if first && blocked {
                        assert_eq!(sent[i + 2], f[&65448]);
                        compare_marker(&sent[i + 3], &f[&65449], 1501, 1501, None);
                        assert!(!sent.iter().any(|m| damage(m, 1501).is_some()));
                    } else if who == "victim" {
                        compare_hit(&sent[i + 1 + usize::from(first)], &f[&hit], 1501);
                    } else {
                        // The 00 capture only covers the defending team.
                        // The caster sees both actors after the mark.
                        let sight = i + 1 + usize::from(first);
                        assert!(sent[sight..sight + 2].iter().all(|m| reciprocal(m, 1501)));
                        compare_hit(&sent[sight + 2], &f[&hit], 1501);
                    }
                    if who == "victim" || first && blocked {
                        assert!(
                            sent.iter().all(|m| !reciprocal(m, 1501)),
                            "extra 62 for {who} #{marker}"
                        );
                    }
                }
            }
            let seconds = grant(&f[&65931]).unwrap().prefix.duration();
            // A snapshot reflects existing visibility. Only an observer
            // who can currently see both actors may resume a live pulse.
            advance(r, rx, 1);
            let (caster, mut resumed) = take_scene(r, 0);
            row(&caster, 65471);
            let index = strike_on(&caster, Def::VaryaStrikeHitC, 1501).unwrap();
            let restored = grant(&caster[index]).unwrap().prefix;
            assert!(restored.duration() > 0. && restored.duration() < seconds);
            assert!(caster[..index].iter().any(|m| m.is(Opcode::HeroSpawn)));
            let (victim, mut after) = take_scene(r, 1);
            row(&victim, 65471);
            assert!(strike_on(&victim, Def::VaryaStrikeHitC, 1501).is_none());
            assert!(victim.iter().all(|m| !reciprocal(m, 1501)));
            advance(r, &mut resumed, (seconds * TICK_HZ as f32) as u64 - 2);
            assert!(r.world.visible_index(0, 1));
            let hidden = advance(r, &mut resumed, 1);
            assert!(!r.world.visible_index(0, 1));
            row(&hidden, 66420);
            row(&drain(&mut after), 66420);
        });
    }
}

/// ARAL also expires pulses before its frames are collected.
#[tokio::test]
async fn varya_storm_starts_its_cooldown_when_the_effect_runs_out() {
    aral(EntityTemplate::Varya, |r, rx| {
        storm(r);
        let mut started = None;
        for _ in 0..12 * TICK_HZ {
            let sent = advance(r, rx, 1);
            if sent
                .iter()
                .filter_map(grant)
                .any(|g| g.prefix.source == 1500 && g.prefix.definition == Def::VaryaStorm.as_raw())
            {
                started = Some(r.world.tick);
            }
            let cooldowns: Vec<_> = sent
                .iter()
                .filter(|m| m.is(Opcode::ModifyCooldown))
                .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|row| row.owner == 1500 && row.key == 0x1419_2931)
                .map(|row| (row.value, row.mode))
                .collect();
            if started.is_some_and(|tick| r.world.tick == tick + 10 * TICK_HZ) {
                // #36651
                assert_eq!(cooldowns, [(90., 1)]);
            } else {
                assert!(cooldowns.is_empty(), "tick {}", r.world.tick);
            }
        }
        assert!(started.is_some());
    });
}
