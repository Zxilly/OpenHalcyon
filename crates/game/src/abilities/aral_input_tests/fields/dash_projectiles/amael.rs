use super::*;

fn super_punch(r: &mut Room, rank: u8, talent: bool) {
    r.world.entities.set_ability_ranks(0, [rank, 1, 1]);
    r.world.entities.set_energy(0, 400.);
    if talent {
        r.world
            .set_named_talent(
                1,
                Some((
                    "Talent_Amael_TalentA",
                    std::num::NonZeroU8::new(20).unwrap(),
                )),
                GameData::builtin(),
            )
            .unwrap();
    }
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
}

fn cooldown(msg: &Message) -> halcyon_protocol::ModifyCooldownBody {
    assert!(msg.is(Opcode::ModifyCooldown), "{:?}", msg.known_opcode());
    halcyon_protocol::ModifyCooldownBody::read_exact_or_padded(&msg.body).unwrap()
}

#[tokio::test]
async fn amael_super_punch_charge_ends_on_release_or_timeout() {
    let f = fixture(1);
    for (elapsed, n, status, cooldown_index) in [
        (30, Some(4098), 3955, 4096),
        (11, Some(6812), 3850, 6810),
        (106, None, 16804, 17329),
    ] {
        aral(EntityTemplate::Amael, |r, rx| {
            super_punch(r, 3, true);
            let opening = advance(r, rx, elapsed);
            let play = opening
                .iter()
                .position(|m| *m == Message::ability_target_used(1500, u32::MAX, 0))
                .unwrap();
            let reveals = opening
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let b = grant(m)?.prefix;
                    (b.source == 1500 && b.target == 1500 && b.definition == Def::Revealed.as_raw())
                        .then_some(i)
                })
                .collect::<Vec<_>>();
            assert_eq!(reveals, [play + 1]);
            let marks: Vec<_> = opening
                .iter()
                .filter(|m| {
                    grant(m).is_some_and(|b| {
                        b.prefix.target == 1500
                            && matches!(
                                Def::from_raw(b.prefix.definition),
                                Some(
                                    Def::AmaelACharging
                                        | Def::AmaelAChargeControl
                                        | Def::AmaelACharged
                                )
                            )
                    })
                })
                .collect();
            let full = status != 3850;
            assert_eq!(marks.len(), 2 + usize::from(full), "{:?}", trace(&opening));
            marker(marks[0], &f[&3849]);
            marker(marks[1], &f[&3850]);
            marker(marks.last().unwrap(), &f[&status]);
            let mut sent = opening;
            if let Some(n) = n {
                assert!(!sent.iter().any(|m| m.is(Opcode::ModifyCooldown)));
                assert!(r.world.actor_cooldowns(1).unwrap()[0] <= r.world.tick);
                launch(r, &f, n, [3, 1, 1]);
                sent.extend(advance(r, rx, 13));
            }
            let changes: Vec<_> = sent
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.is(Opcode::ModifyCooldown)
                        && cooldown(m).key == cooldown(&f[&cooldown_index]).key
                })
                .collect();
            assert_eq!(changes.len(), 1, "{:?}", trace(&sent));
            let (idx, timer) = changes[0];
            let mut expected = cooldown(&f[&cooldown_index]);
            expected.owner = 1500;
            assert_eq!(cooldown(timer), expected);
            let cancelled: Vec<_> = sent[..idx]
                .iter()
                .filter(|m| m.is(Opcode::CancelBuff))
                .filter_map(Message::buff_mutation)
                .filter(|b| b.target == 1500)
                .map(|b| b.instance)
                .collect();
            let instances: Vec<_> = sent
                .iter()
                .filter_map(grant)
                .filter(|b| {
                    b.prefix.target == 1500
                        && matches!(
                            Def::from_raw(b.prefix.definition),
                            Some(
                                Def::AmaelAChargeControl | Def::AmaelACharging | Def::AmaelACharged
                            )
                        )
                })
                .map(|b| b.prefix.instance)
                .collect();
            let expected: Vec<_> = n
                .is_some()
                .then_some(instances[0])
                .into_iter()
                .chain([*instances.last().unwrap()])
                .collect();
            assert!(
                cancelled.ends_with(&expected),
                "{cancelled:?} expected {expected:?} {:?}",
                trace(&sent)
            );
            if let Some(n) = n {
                marker(&sent[idx + 1], &f[&(n - 1)]);
                assert_eq!(
                    tracked(&sent[idx + 2]).unwrap().operand,
                    Kind::AmaelClothesline as u16
                );
            } else {
                assert!(!sent.iter().any(|m| {
                    tracked(m).is_some_and(|p| p.operand == Kind::AmaelClothesline as u16)
                }));
            }
            assert!(r.world.actor_cooldowns(1).unwrap()[0] > r.world.tick + 11 * TICK_HZ);
        });
    }
}

fn amael_casts(game: u8, slot: Kind) -> impl Iterator<Item = usize> {
    fixture(game).into_iter().filter_map(move |(n, m)| {
        tracked(&m)
            .is_some_and(|p| p.operand == slot as u16)
            .then_some(n)
    })
}

#[tokio::test]
async fn amael_tracked_dash_legs_use_aim_and_terrain() {
    let mut differences = Vec::new();
    let mut examined = 0;
    for game in [1, 2] {
        let f = fixture(game);
        for n in
            amael_casts(game, Kind::AmaelClothesline).chain(amael_casts(game, Kind::AmaelForward))
        {
            aral(EntityTemplate::Amael, |r, rx| {
                let shot = tracked(&f[&n]).unwrap();
                let punch = shot.operand == Kind::AmaelClothesline as u16;
                let start = if punch {
                    n + 2
                } else {
                    // The 042E following the backstep is its starting point.
                    f.range(..n)
                        .rev()
                        .find(|(_, m)| m.forced_move().is_some())
                        .unwrap()
                        .0
                        + 1
                };
                let rank = if punch {
                    match cooldown(&f[&(n - 2)]).value {
                        12. => 3,
                        11. => 4,
                        8. => 5,
                        _ => unreachable!(),
                    }
                } else {
                    3
                };
                if punch {
                    super_punch(r, rank, true);
                    advance(r, rx, if n == 6812 { 12 } else { 31 });
                }
                launch_from(r, &f, n, start, [rank, 1, 1]);
                let sent = advance(r, rx, 21);
                let k = sent
                    .iter()
                    .position(|m| tracked(m).is_some_and(|p| p.operand == shot.operand))
                    .unwrap_or_else(|| panic!("{game} #{n} {:?}", trace(&sent)));
                let actual = tracked(&sent[k]).unwrap();
                assert_eq!(
                    (actual.profile_word, actual.values, actual.slots),
                    (shot.profile_word, shot.values, [16; 3])
                );
                marker(&sent[k - 1], &f[&(n - 1)]);
                let legs: Vec<_> = sent
                    .iter()
                    .filter_map(Message::forced_move)
                    .filter(|m| m.actor == 1500)
                    .collect();
                assert_eq!(
                    legs.len(),
                    if punch { 1 } else { 2 },
                    "{game} #{n} {:?}",
                    trace(&sent)
                );
                let actual_tip = sent[k + 1].forced_move().unwrap();
                assert_eq!(actual_tip, *legs.last().unwrap());
                let anchor = PositionBody::read_body(&sent[k + 2].body).unwrap();
                let recorded = PositionBody::read_body(&f[&(n + 2)].body).unwrap();
                let sample = f[&(n + 1)].forced_move().unwrap();
                let mut check =
                    |n,
                     observed: halcyon_protocol::ForcedMove,
                     expected: halcyon_protocol::ForcedMove| {
                        let diff = (observed.destination[0] - expected.destination[0])
                            .hypot(observed.destination[2] - expected.destination[2]);
                        // #6812 was released after about 0.60 s, before 1365.
                        // Its exact sub-tick charge cannot be recovered from 0416.
                        // #19849 has 9.0035 units of travel at a speed of 45.0004.
                        let (position_tol, speed_tol) = if n == 6812 {
                            (0.03, 0.1)
                        } else {
                            (0.005, 0.005)
                        };
                        if diff > position_tol
                            || (observed.speed - expected.speed).abs() > speed_tol
                            || (observed.destination[1] - expected.destination[1]).abs() > 0.001
                        {
                            differences
                                .push(format!("{game} #{n} {observed:?} expected {expected:?}"));
                        }
                    };
                if !punch {
                    check(start - 1, legs[0], f[&(start - 1)].forced_move().unwrap());
                }
                check(n, actual_tip, sample);
                if (anchor.x - recorded.x).hypot(anchor.y - recorded.y) > 0.002 {
                    differences.push(format!(
                        "{game} #{n} origin {anchor:?} expected {recorded:?}"
                    ));
                }
                let terminal: Vec<_> = sent
                    .iter()
                    .filter_map(|m| end(m, actual.projectile))
                    .collect();
                let reference = f.values().find_map(|m| end(m, shot.projectile)).unwrap();
                assert_eq!(terminal.len(), 1);
                assert_eq!(terminal[0].1, reference.1);
                // Captured players can steer after the dash. This caster
                // receives no further movement command, so it stays put.
                for j in [0, 2] {
                    assert!(
                        (terminal[0].0[j] - actual_tip.destination[j]).abs() < 0.001,
                        "{game} #{n} {terminal:?} {actual_tip:?}"
                    );
                }
                examined += 1;
            });
        }
    }
    assert_eq!(examined, 28);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[tokio::test]
async fn amael_dash_ending_beyond_the_lane_edge_keeps_its_elevation() {
    // The two b98d3255 parity dashes near x = -24 leave the lane sideways and
    // stop after the minimum 8 units, at (-24.86, 13.40) and (-23.73, -6.93).
    let release_selector =
        catalog::unique_recast_selector(EntityTemplate::Amael.as_raw(), AbilitySlot::A)
            .expect("Amael Super Punch release selector");
    for (start, heading) in [
        (Position { x: -24.86, y: 5.4 }, 1.),
        (Position { x: -23.73, y: 1.07 }, -1.),
    ] {
        aral(EntityTemplate::Amael, |r, rx| {
            super_punch(r, 5, true);
            advance(r, rx, 31);
            r.world.entities.set_position(0, start);
            r.receive(
                0,
                0,
                RequestPointAbilityBody {
                    coordinates: [start.x, 0., start.y + 12. * heading],
                    selector: release_selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let sent = advance(r, rx, 21);
            let k = sent
                .iter()
                .position(|m| {
                    tracked(m).is_some_and(|p| p.operand == Kind::AmaelClothesline as u16)
                })
                .unwrap_or_else(|| panic!("{:?}", trace(&sent)));
            let dash = sent[k + 1].forced_move().unwrap();
            let [x, height, y] = dash.destination;
            let landing = Position { x, y };
            assert_eq!(r.world.ground_height(landing), None, "{landing:?}");
            assert_ne!(height, 0., "{landing:?}");
            assert_eq!(Some(height), r.world.dash_height(landing));

            let projectile = tracked(&sent[k]).unwrap().projectile;
            let [(position, _)] = sent
                .iter()
                .filter_map(|m| end(m, projectile))
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            near(position, dash.destination);
        });
    }
}

fn place_victim(r: &mut Room, f: &Original, packet: usize) -> usize {
    let origin = PositionBody::read_body(&f[&packet].body).unwrap();
    let i = (origin.actor - 1500) as usize;
    r.world.entities.set_position(
        i,
        Position {
            x: origin.x,
            y: origin.y,
        },
    );
    declare_victim(r, i, 16 + i as u8);
    i
}

fn punch_contact(sent: &[Message], f: &Original, movement: usize) -> usize {
    use halcyon_protocol::ImpactBody;
    let original = f[&movement].forced_move().unwrap();
    let actor = original.actor;
    let components: Vec<_> = sent
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if !m.is(Opcode::HealthImpact) {
                return None;
            }
            let hit = ImpactBody::read_body(&m.body).unwrap();
            (hit.target == actor && hit.source == 1500 && hit.operand < 0.).then_some((i, hit))
        })
        .collect();
    assert_eq!(components.len(), 2, "target {actor}, {:?}", trace(sent));
    for ((_, hit), sample) in components.iter().zip([movement - 8, movement - 4]) {
        let expected = ImpactBody::read_body(&f[&sample].body).unwrap();
        assert_eq!(
            (hit.word, hit.byte, hit.flag),
            (expected.word, expected.byte, expected.flag)
        );
    }
    let index = components[1].0 + 1;
    let motion = sent[index]
        .forced_move()
        .unwrap_or_else(|| panic!("target {actor}: {:?}", trace(sent)));
    assert_eq!(
        (motion.actor, motion.mode, motion.speed),
        (actor, original.mode, original.speed)
    );
    let discrepancy = (motion.destination[0] - original.destination[0])
        .hypot(motion.destination[2] - original.destination[2]);
    assert!(
        discrepancy < 0.15,
        "#{movement}: recorded {original:?} vs {motion:?}"
    );
    let before = PositionBody::read_body(&f[&(movement + 1)].body).unwrap();
    let anchor = Message::position(actor as u16, before.x, before.y);
    assert_eq!(sent[index + 1], anchor);
    assert_eq!(sent[index + 3], anchor);
    let seconds =
        (motion.destination[0] - before.x).hypot(motion.destination[2] - before.y) / motion.speed;
    assert_eq!(
        sent[index + 2],
        Message::actor_bounce(actor, 10., 10. * seconds)
    );
    let lock = grant(&sent[index + 4]).unwrap();
    let sample = grant(&f[&(movement + 4)]).unwrap();
    assert_eq!(
        (
            lock.prefix.target,
            lock.prefix.source,
            lock.prefix.definition
        ),
        (actor, 1500, sample.prefix.definition)
    );
    assert_eq!(
        lock.prefix.duration_bits,
        halcyon_protocol::BuffPrefix::truncated_duration_bits(seconds)
    );
    index
}

#[tokio::test]
async fn amael_punch_displaces_each_contact_once_in_travel_order() {
    let f = fixture(2);
    aral(EntityTemplate::Amael, |r, rx| {
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        r.world.entities.set_gold(0, 1000);
        r.world
            .purchase(1, halcyon_sim::BasicItem::WeaponBlade)
            .unwrap();
        super_punch(r, 3, true);
        advance(r, rx, 30);
        for n in [6575, 6603, 6624] {
            place_victim(r, &f, n);
        }
        let mut other = watch_from(r, 3);
        let mut observer = r.test_spectator(&[0, 1, 3, 5]);
        launch(r, &f, 6557, [3, 1, 1]);
        let mut sent = Vec::new();
        let mut launch_tick = None;
        let mut contacts = Vec::new();
        for tick in 0..15 {
            let batch = advance(r, rx, 1);
            if batch.iter().any(|m| tracked(m).is_some()) {
                launch_tick = Some(tick);
            }
            for motion in batch
                .iter()
                .filter_map(Message::forced_move)
                .filter(|m| m.actor != 1500)
            {
                contacts.push((motion.actor, tick - launch_tick.unwrap()));
            }
            sent.extend(batch);
        }
        assert_eq!(contacts, [(1503, 0), (1505, 2), (1501, 4)]);
        let order = [6574, 6602, 6623].map(|n| punch_contact(&sent, &f, n));
        assert!(order.is_sorted());
        assert_eq!(r.world.amael_empower_meter(1), 1);
        assert_eq!(
            sent.iter()
                .filter_map(grant)
                .filter(|b| b.prefix.definition == Def::AmaelEmpowerMeter.as_raw())
                .count(),
            1
        );
        let mut enemy = Vec::new();
        while let Ok(batch) = other.try_recv() {
            enemy.extend(batch.into_records());
        }
        punch_contact(&enemy, &f, 6574);
        let watched = std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect::<Vec<_>>();
        for (n, start) in [6574, 6602, 6623].into_iter().zip(order) {
            let at = punch_contact(&watched, &f, n);
            assert_eq!(watched[at..at + 5], sent[start..start + 5]);
        }
    });
}

fn pose_delta(f: &Original, n: usize) -> halcyon_protocol::AttributeChange {
    let mut delta = halcyon_protocol::AttributeChange::read(&f[&n]).unwrap();
    delta.actor = 1500;
    delta
}

fn pose_instances(sent: &[Message], def: Def) -> Vec<u32> {
    sent.iter()
        .filter_map(grant)
        .filter_map(|b| {
            (b.prefix.target == 1500 && b.prefix.definition == def.as_raw())
                .then_some(b.prefix.instance)
        })
        .collect()
}

fn release_a(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, f: &Original) -> Vec<Message> {
    super_punch(r, 3, true);
    advance(r, rx, 30);
    place_victim(r, f, 4122);
    launch(r, f, 4098, [3, 1, 1]);
    advance(r, rx, 15)
}

fn release_b(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, f: &Original) -> Vec<Message> {
    r.world.entities.set_position(1, Position { x: 1., y: 4. });
    launch_from(r, f, 4360, 4269, [3, 1, 1]);
    advance(r, rx, 18)
}

#[tokio::test]
async fn amael_dash_credits_precede_contacts_and_survive_weapon_expiry() {
    use halcyon_protocol::AttributeChange as Attribute;
    let f = fixture(1);
    aral(EntityTemplate::Amael, |r, rx| {
        let first = release_a(r, rx, &f);
        let at = verify(&first, &f, 4098);
        marker(&first[at + 3], &f[&4101]);
        assert_eq!(r.world.amael_empower_meter(1), 1);
        let base = r.world.hero_stat_layers(0).wp_bonus;
        let second = release_b(r, rx, &f);
        let at = verify(&second, &f, 4360);
        for i in [3, 4, 6] {
            marker(&second[at + i], &f[&(4360 + i)]);
        }
        let bonus = pose_delta(&f, 4365);
        assert_eq!(Attribute::read(&second[at + 5]), Some(bonus));
        let ready = grant(&second[at + 6]).unwrap().prefix.instance;
        let pose = grant(&second[at + 4]).unwrap().prefix.instance;
        assert_eq!(r.world.amael_empower_meter(1), 2);
        let reconnect = |r: &Room| {
            r.ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0)
        };
        let power = |m: &Message| {
            Attribute::read(m).filter(|a| {
                a.actor == bonus.actor && a.index == bonus.index && a.layer == bonus.layer
            })
        };
        let displayed = late_openings(r).map(|opening| {
            assert_eq!(pose_instances(&opening, Def::AmaelPowerPoseDamage), [pose]);
            assert_eq!(pose_instances(&opening, Def::AmaelPowerReady), [ready]);
            let spawn = opening_hero(&opening, bonus.actor);
            assert_eq!(spawn.weapon_power_bonus, base + bonus.value);
            assert!(opening.iter().find_map(power).is_none());
            spawn.weapon_power_bonus
        });
        let mut observer = r.test_spectator(&[0]);
        let elapsed = advance(r, rx, 11 * TICK_HZ);
        let refund = pose_delta(&f, 5314);
        let observed = std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .filter_map(|m| power(&m))
            .collect::<Vec<_>>();
        assert_eq!(observed, [refund]);
        assert_eq!(displayed[0] + observed[0].value, base);
        assert_eq!(displayed[1] + refund.value, base);
        assert_eq!(r.world.hero_stat_layers(0).wp_bonus, base);
        assert_eq!(
            elapsed
                .iter()
                .filter_map(Attribute::read)
                .filter(|a| *a == refund)
                .count(),
            1
        );
        assert!(
            !elapsed
                .iter()
                .filter_map(Message::buff_mutation)
                .any(|b| b.instance == pose || b.instance == ready)
        );
        let session = reconnect(r);
        assert_eq!(pose_instances(&session, Def::AmaelPowerReady), [ready]);
        assert!(pose_instances(&session, Def::AmaelPowerPoseDamage).is_empty());
        assert!(
            !session
                .iter()
                .filter_map(Attribute::read)
                .any(|a| a == bonus)
        );
        assert_eq!(r.world.amael_empower_meter(1), 2);
        let consumed = release_b(r, rx, &f);
        let reset = crate::modes::scene::hero_passives::meter_update(1, 0);
        let index = consumed.iter().position(|m| *m == reset).unwrap();
        assert_eq!(consumed[index].known_opcode(), f[&6365].known_opcode());
        assert_eq!(consumed[index + 1].known_opcode(), f[&6366].known_opcode());
        assert_eq!(consumed[index + 1].buff_mutation().unwrap().instance, ready);
        assert_eq!(r.world.amael_empower_meter(1), 0);
        assert!(pose_instances(&reconnect(r), Def::AmaelPowerReady).is_empty());
    });
}

#[tokio::test]
async fn amael_consumes_ready_and_weapon_together_even_on_missed_dash() {
    use halcyon_protocol::AttributeChange;
    let f = fixture(1);
    aral(EntityTemplate::Amael, |r, rx| {
        release_b(r, rx, &f);
        advance(r, rx, 11 * TICK_HZ);
        let second = release_a(r, rx, &f);
        let ready = pose_instances(&second, Def::AmaelPowerReady)[0];
        let pose = pose_instances(&second, Def::AmaelPowerPoseDamage)[0];
        for i in [1, 3, 5] {
            r.world
                .entities
                .set_position(i, Position { x: -18., y: 4. });
        }
        launch_from(r, &f, 4360, 4269, [3, 1, 1]);
        let sent = advance(r, rx, 20);
        assert!(pose_instances(&sent, Def::AmaelEmpowerMeter).is_empty());
        let reset = crate::modes::scene::hero_passives::meter_update(1, 0);
        let at = sent.iter().position(|m| *m == reset).unwrap();
        for i in 0..4 {
            assert_eq!(
                sent[at + i].known_opcode(),
                f[&(12471 + i)].known_opcode(),
                "{:?}",
                trace(&sent)
            );
        }
        assert_eq!(sent[at + 1].buff_mutation().unwrap().instance, pose);
        assert_eq!(
            AttributeChange::read(&sent[at + 2]),
            Some(pose_delta(&f, 12473))
        );
        assert_eq!(sent[at + 3].buff_mutation().unwrap().instance, ready);
        assert_eq!(r.world.amael_empower_meter(1), 0);
    });
}

#[tokio::test]
async fn amael_meter_checks_the_launch_ray_once_even_when_the_victim_moves() {
    use halcyon_protocol::ImpactBody;
    let f = fixture(1);
    for (n, start, hit) in [(31356, 31360, 31383), (35105, 35108, 35147)] {
        aral(EntityTemplate::Amael, |r, rx| {
            r.world
                .entities
                .set_position(0, r.world.entities.position(2));
            super_punch(r, if n == 35105 { 5 } else { 4 }, true);
            advance(r, rx, 28);
            let victim = place_victim(r, &f, start);
            launch(r, &f, n, [if n == 35105 { 5 } else { 4 }, 1, 1]);
            let mut sent = advance(r, rx, 1);
            let pos = PositionBody::read_body(&f[&hit].body).unwrap();
            r.world
                .entities
                .set_position(victim, Position { x: pos.x, y: pos.y });
            sent.extend(advance(r, rx, 15));
            assert!(
                sent.iter().any(|m| m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|i| i.source == 1500
                        && i.target == pos.actor
                        && i.operand < 0.)),
                "#{n}: {:?}",
                trace(&sent)
            );
            assert!(
                pose_instances(&sent, Def::AmaelEmpowerMeter).is_empty(),
                "#{n}"
            );
            assert_eq!(r.world.amael_empower_meter(1), 0);
        });
    }
}

#[tokio::test]
async fn amael_revive_clears_only_a_previous_partial_meter_after_respawn() {
    let f = fixture(1);
    for progress in [false, true] {
        aral(EntityTemplate::Amael, |r, rx| {
            if progress {
                release_a(r, rx, &f);
            } else {
                advance(r, rx, 15);
            }
            assert_eq!(r.world.amael_empower_meter(1), u32::from(progress));
            r.world.entities.set_position(0, Position { x: 0., y: 4. });
            r.world.entities.set_position(1, Position { x: 1., y: 4. });
            r.world.entities.set_hp(0, 0.1);
            let mut observer = r.test_spectator(&[0, 1]);
            r.world.command(2, halcyon_sim::Command::Attack(1)).unwrap();
            let death = advance(r, rx, 45);
            assert!(death.iter().any(|m| m.is(Opcode::ActorDeath)));
            let reset = crate::modes::scene::hero_passives::meter_update(1, 0);
            assert!(!death.contains(&reset));
            r.world.entities.set_respawn(0, r.world.tick + 2);
            let revived = advance(r, rx, 7);
            let at = revived
                .iter()
                .position(|m| m.is(Opcode::ActorRespawn))
                .unwrap();
            assert_eq!(revived[at].known_opcode(), f[&39767].known_opcode());
            assert_eq!(
                revived.iter().filter(|m| **m == reset).count(),
                usize::from(progress)
            );
            if progress {
                assert_eq!(revived[at + 1].known_opcode(), f[&39768].known_opcode());
                assert_eq!(revived[at + 1], reset);
            }
            let watched = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            let at = watched
                .iter()
                .position(|m| m.is(Opcode::ActorRespawn))
                .unwrap();
            assert_eq!(
                watched.iter().filter(|m| **m == reset).count(),
                usize::from(progress)
            );
            if progress {
                assert_eq!(watched[at + 1], reset);
            }
            assert_eq!(r.world.amael_empower_meter(1), 0);
        });
    }
}

fn correction(f: &Original, index: usize) -> Position {
    let point = PositionBody::read_body(&f[&index].body).unwrap();
    Position {
        x: point.x,
        y: point.y,
    }
}

fn check_super_kick(sent: &[Message], f: &Original, play: usize, hit: usize) {
    use halcyon_protocol::{ImpactBody, StopActorBody};
    let target = Message::ability_target_used(1500, 1501, 2);
    let k = sent
        .iter()
        .position(|m| *m == target)
        .unwrap_or_else(|| panic!("missing {play}: {:?}", trace(sent)));
    assert_eq!(sent.iter().filter(|m| **m == target).count(), 1);
    let mut cost = ResourceChange::read(&f[&(play - 2)]).unwrap();
    cost.actor = 1500;
    assert_eq!(ResourceChange::read(&sent[k - 2]), Some(cost));
    let mut stop = StopActorBody::read_body(&f[&(play - 1)].body).unwrap();
    stop.actor = 1500;
    assert_eq!(StopActorBody::read_body(&sent[k - 1].body).unwrap(), stop);
    let origin = correction(f, play + 1);
    assert_eq!(sent[k + 1], Message::position(1500, origin.x, origin.y));
    marker(&sent[k + 2], &f[&(play + 2)]);
    marker(&sent[k + 3], &f[&(play + 3)]);
    let jump = sent[k + 4].forced_move().unwrap();
    let expected = f[&(play + 4)].forced_move().unwrap();
    near(jump.destination, expected.destination);
    assert!((jump.speed - expected.speed).abs() < 0.001);
    assert_eq!(sent[k + 5], sent[k + 1]);
    let hits: Vec<_> = sent
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if !m.is(Opcode::HealthImpact) {
                return None;
            }
            let damage = ImpactBody::read_body(&m.body).unwrap();
            (damage.source == 1500 && damage.target == 1501 && damage.operand < 0.)
                .then_some((i, damage))
        })
        .collect();
    assert_eq!(hits.len(), 1, "#{hit} {:?}", trace(sent));
    let (j, damage) = hits[0];
    let expected = ImpactBody::read_body(&f[&hit].body).unwrap();
    assert_eq!(
        (damage.word, damage.byte, damage.flag),
        (expected.word, expected.byte, expected.flag)
    );
    assert!(
        (damage.operand - expected.operand).abs() < 0.001,
        "#{hit}: {damage:?} vs {expected:?}"
    );
    assert_eq!(sent[j - 4], Message::actor_bounce(1501, 6., 5.));
    let victim = correction(f, hit - 3);
    assert_eq!(sent[j - 3], Message::position(1501, victim.x, victim.y));
    for (i, s, t) in [(2, 1501, 1500), (1, 1500, 1501)] {
        let actual = grant(&sent[j - i]).unwrap().prefix;
        let sample = grant(&f[&(hit - i)]).unwrap().prefix;
        assert_eq!(
            (
                actual.source,
                actual.target,
                actual.definition,
                actual.duration_bits
            ),
            (s, t, sample.definition, sample.duration_bits)
        );
    }
    marker(&sent[j + 1], &f[&(hit + 1)]);
    if hit == 18260 {
        marker(&sent[j + 2], &f[&(hit + 2)]);
        assert_eq!(
            halcyon_protocol::AttributeChange::read(&sent[j + 3]),
            Some(pose_delta(f, hit + 3))
        );
        marker(&sent[j + 4], &f[&(hit + 4)]);
    }
}

#[tokio::test]
async fn amael_credit_stays_between_equal_impacts_from_the_same_pair() {
    use halcyon_sim::{CombatEvent, Event, HeroAbilityEvent, ImpactEffect, KickKind};
    aral(EntityTemplate::Amael, |r, rx| {
        let point = Position { x: 1., y: 4. };
        r.world.entities.set_position(0, point);
        r.world.entities.set_position(1, point);
        advance(r, rx, 1);
        let hit = Event::Combat(CombatEvent::Damage {
            source: 1,
            target: 2,
            hp: r.world.entities.hp(1),
            amount: 1.,
            effect: ImpactEffect::AmaelDash { reveal: None },
            projectile: None,
            presentation: None,
        });
        let events = [
            Event::HeroAbility(HeroAbilityEvent::AmaelKick {
                source: 1,
                target: 2,
                instance: 777,
                kind: KickKind::SuperKick,
            }),
            hit.clone(),
            Event::HeroAbility(HeroAbilityEvent::AmaelMeter {
                source: 1,
                victim: Some(2),
            }),
            hit,
        ];
        let mut observer = r.test_spectator(&[0, 1]);
        let mut incomplete = r.test_spectator(&[0]);
        r.tick_observers(&events);
        r.replicate(&events);
        let missing = std::iter::from_fn(|| incomplete.try_recv().ok())
            .flatten()
            .collect::<Vec<_>>();
        assert!(pose_instances(&missing, Def::AmaelEmpowerMeter).is_empty());
        let player = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>();
        let watched = std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect::<Vec<_>>();
        for messages in [&player, &watched] {
            let order = messages
                .iter()
                .filter(|m| {
                    m.is(Opcode::HealthImpact)
                        || grant(m)
                            .is_some_and(|b| b.prefix.definition == Def::AmaelEmpowerMeter.as_raw())
                })
                .map(|m| m.known_opcode().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                order,
                [
                    Opcode::HealthImpact,
                    Opcode::ApplyBuffCompact,
                    Opcode::HealthImpact
                ]
            );
        }
    });
}

#[tokio::test]
async fn amael_super_kicks_use_the_two_recorded_levels_shields_and_contacts() {
    let f = fixture(1);
    for (hero, level, play, aim, hit) in [
        (EntityTemplate::Ylva, 5, 18229, 18222, 18260),
        (EntityTemplate::Reim, 8, 35271, 35277, 35298),
    ] {
        aral_with_opponent(EntityTemplate::Amael, Some(hero), |r, rx| {
            if hero == EntityTemplate::Ylva {
                release_b(r, rx, &f);
            }
            let current = r.world.entities.level(1);
            r.world.practice_add_levels(2, level - current).unwrap();
            r.world.entities.set_ability_ranks(0, [3, 1, 1]);
            r.world.entities.set_energy(0, 400.);
            let start = correction(&f, play + 1);
            let aimed = correction(&f, aim);
            r.world.entities.set_position(0, start);
            r.world.entities.set_position(1, aimed);
            r.world.entities.set_position(2, aimed);
            r.world
                .command(1, halcyon_sim::Command::MoveTo(aimed))
                .unwrap();
            advance(r, rx, 1);
            r.world.entities.set_position(0, start);
            let mut enemy = watch_from(r, 1);
            let mut ally = watch_from(r, 2);
            let mut observer = r.test_spectator(&[0, 1]);
            r.scene_views[2].declarations(&[HeroSpawnBody::new(
                hero.as_raw().into(),
                0,
                1501,
                1,
                17,
            )
            .encode()]);
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: 1501,
                    selector: 2,
                }
                .encode_padded(),
            )
            .unwrap();
            assert!(r.seats[0].native_abilities.cast.is_some(), "kick #{play}");
            let mut sent = advance(r, rx, 1);
            r.world.entities.set_position(1, correction(&f, hit - 3));
            sent.extend(advance(r, rx, 9));
            check_super_kick(&sent, &f, play, hit);
            let observed = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            let impact = |stream: &[Message]| {
                stream
                    .iter()
                    .position(|m| {
                        m.is(Opcode::HealthImpact)
                            && halcyon_protocol::ImpactBody::read_body(&m.body).is_ok_and(|d| {
                                d.source == 1500 && d.target == 1501 && d.operand < 0.
                            })
                    })
                    .unwrap()
            };
            let (first, other) = (impact(&sent), impact(&observed));
            let count = if hit == 18260 { 5 } else { 2 };
            assert_eq!(observed[other..other + count], sent[first..first + count]);
            for stream in [&mut ally, &mut enemy] {
                let messages: Vec<_> = std::iter::from_fn(|| stream.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .collect();
                check_super_kick(&messages, &f, play, hit);
            }
        });
    }
}

#[tokio::test]
async fn amael_a_new_walk_takes_over_the_last_part_of_super_punch() {
    use halcyon_protocol::{MovePointRequestBody, MoveToBody};
    let f = fixture(1);
    for (n, walk, corrected) in [
        (4098, 4139, 4141),
        (6812, 6857, 6859),
        (9475, 9574, 9575),
        (12139, 12211, 12212),
        (14631, 14668, 14670),
        (22139, 22168, 22170),
        (27112, 27146, 27150),
        (29528, 29581, 29586),
        (31356, 31388, 31389),
        (35105, 35151, 35152),
    ] {
        aral(EntityTemplate::Amael, |r, rx| {
            let rank = match cooldown(&f[&(n - 2)]).value {
                12. => 3,
                11. => 4,
                8. => 5,
                _ => unreachable!(),
            };
            super_punch(r, rank, true);
            advance(r, rx, if n == 6812 { 12 } else { 31 });
            launch(r, &f, n, [rank, 1, 1]);
            let mut sent = Vec::new();
            for _ in 0..4 {
                sent.extend(advance(r, rx, 1));
                if sent.iter().any(|m| tracked(m).is_some()) {
                    break;
                }
            }
            let id = sent.iter().find_map(tracked).unwrap().projectile;
            advance(r, rx, 3);
            let turning = MoveToBody::read_body(&f[&walk].body).unwrap();
            let request = MovePointRequestBody {
                x: turning.x,
                y: turning.y,
            };
            r.receive(0, 0, request.encode_padded()).unwrap();
            advance(r, rx, 1);
            let here = r.world.entities.position(0);
            let expected = correction(&f, corrected);
            // Original walk commands sample the dash at sub-tick times
            // (0.199..0.206s). The 20Hz simulation uses t = 0.20s.
            assert!(
                (here.x - expected.x).hypot(here.y - expected.y) < 0.2,
                "#{n} {here:?} vs {expected:?}"
            );
            let sent = advance(r, rx, 4);
            assert!(
                sent.contains(&Message::position(1500, here.x, here.y)),
                "#{n}: {:?}",
                trace(&sent)
            );
            let (point, _) = sent
                .iter()
                .find_map(|m| end(m, id))
                .unwrap_or_else(|| panic!("#{n}"));
            let stop = r.world.entities.position(0);
            let aim = Position {
                x: turning.x,
                y: turning.y,
            };
            assert!(
                (stop.x - aim.x).hypot(stop.y - aim.y) < (here.x - aim.x).hypot(here.y - aim.y),
                "#{n} {stop:?} -> {aim:?}"
            );
            assert_eq!([point[0], point[2]], [stop.x, stop.y]);
        });
    }
}

#[tokio::test]
async fn amael_empowered_clothesline_interrupts_charge_before_sweeping_selectors() {
    use halcyon_sim::{AbilitySlot, CastTarget, Command};
    let f = fixture(1);
    aral(EntityTemplate::Amael, |r, rx| {
        release_a(r, rx, &f);
        release_b(r, rx, &f);
        advance(r, rx, 11 * TICK_HZ);
        assert_eq!(r.world.amael_empower_meter(1), 2);
        r.world
            .entities
            .set_position(1, Position { x: -18., y: 4. });
        r.world.entities.set_position(0, correction(&f, 6257));
        assert_eq!(place_victim(r, &f, 6307), 3);
        r.world.entities.set_ability_ranks(3, [2, 2, 1]);
        r.world.entities.set_energy(3, 400.);
        r.world
            .command(
                4,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let cast = advance(r, rx, TICK_HZ);
        let charges: Vec<_> = cast
            .iter()
            .filter_map(grant)
            .filter(|a| {
                a.prefix.target == 1503
                    && [
                        Def::YlvaAChargeControl.as_raw(),
                        Def::YlvaACharging.as_raw(),
                    ]
                    .contains(&a.prefix.definition)
            })
            .map(|a| (a.prefix.definition, a.prefix.instance))
            .collect();
        for (i, n) in [6036, 6037].into_iter().enumerate() {
            assert_eq!(charges[i].0, grant(&f[&n]).unwrap().prefix.definition);
        }
        let mut spectator = r.test_spectator(&[0, 3]);
        let mut victim_only = r.test_spectator(&[3]);
        launch_from(r, &f, 6302, 6257, [3, 1, 1]);
        let sent = advance(r, rx, 16);
        let launch = sent
            .iter()
            .position(|m| tracked(m).is_some_and(|p| p.operand == Kind::AmaelForward as u16))
            .unwrap();
        marker(&sent[launch + 3], &f[&6305]);
        let i = sent
            .iter()
            .position(|m| {
                grant(m).is_some_and(|b| {
                    b.prefix.target == 1503 && b.prefix.definition == Def::Stunned.as_raw()
                })
            })
            .unwrap_or_else(|| panic!("no stun {:?}", trace(&sent)));
        let stun = grant(&sent[i]).unwrap().prefix;
        assert_eq!(stun.source, 1500);
        assert_eq!(
            stun.duration_bits,
            grant(&f[&6306]).unwrap().prefix.duration_bits
        );
        assert_eq!(
            PositionBody::read_body(&sent[i + 1].body).unwrap(),
            PositionBody::read_body(&f[&6307].body).unwrap()
        );
        assert!(
            i > launch
                && i < sent
                    .iter()
                    .position(|m| m.is(Opcode::HealthImpact))
                    .unwrap_or(usize::MAX)
        );
        for (offset, (_, id)) in charges.into_iter().enumerate() {
            let drop: Vec<_> = sent
                .iter()
                .enumerate()
                .filter_map(|(n, m)| {
                    (m.is(Opcode::CancelBuff)
                        && m.buff_mutation().is_some_and(|b| b.instance == id))
                    .then_some(n)
                })
                .collect();
            assert_eq!(drop, [i + 2 + offset], "{:?}", trace(&sent));
        }
        assert_eq!(cooldown(&sent[i + 4]), cooldown(&f[&6310]));
        for offset in 0..14 {
            let cancel = |message: &Message| {
                assert!(message.is(Opcode::CancelAbility));
                halcyon_protocol::CancelAbilityBody::read_exact_or_padded(&message.body).unwrap()
            };
            assert_eq!(cancel(&sent[i + 5 + offset]), cancel(&f[&(6311 + offset)]));
        }
        assert!(!r.world.cancel_ylva_charge(4));
        let watched = std::iter::from_fn(|| spectator.try_recv().ok())
            .flatten()
            .collect::<Vec<_>>();
        let position = watched
            .iter()
            .position(|m| m == &sent[i])
            .expect("spectator stun");
        // 01 #6306..6324. The charge is part of this controller sweep.
        assert_eq!(watched.get(position..position + 19), Some(&sent[i..i + 19]));
        let partial = std::iter::from_fn(|| victim_only.try_recv().ok())
            .flatten()
            .collect::<Vec<_>>();
        assert!(!partial.contains(&sent[i]));
        for message in &sent[i + 2..i + 5] {
            assert_eq!(partial.iter().filter(|m| *m == message).count(), 1);
            assert_eq!(watched.iter().filter(|m| *m == message).count(), 1);
        }
    });
}

#[tokio::test]
async fn amael_empowered_punch_stuns_the_wave_but_only_launches_contacts() {
    use halcyon_protocol::ImpactBody;
    let f = fixture(1);
    aral_with_opponent(
        EntityTemplate::Amael,
        Some(EntityTemplate::Reim),
        |r, rx| {
            release_a(r, rx, &f);
            release_b(r, rx, &f);
            advance(r, rx, 13 * TICK_HZ);
            assert_eq!(r.world.amael_empower_meter(1), 2);
            super_punch(r, 3, true);
            advance(r, rx, 30);
            let enemies: Vec<_> = r
                .world
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| e.team == 1 && e.kind == halcyon_sim::Kind::Minion)
                .map(|(i, _)| i)
                .collect();
            assert!(enemies.len() >= 4, "{enemies:?}");
            let mut expected = Vec::new();
            for (i, n) in [
                (enemies[3], 19603),
                (enemies[0], 19609),
                (enemies[1], 19616),
                (enemies[2], 19623),
                (1, 19629),
            ] {
                r.world.entities.set_max_hp(i, 5000.);
                r.world.entities.set_hp(i, 5000.);
                r.world.entities.set_position(i, correction(&f, n + 1));
                expected.push((u32::from(wire_id(r.world.entities[i].id)), n));
            }
            launch(r, &f, 19599, [3, 1, 1]);
            let mut sent = Vec::new();
            let mut hits = Vec::new();
            let mut fire = None;
            for tick in 0..11 {
                let batch = advance(r, rx, 1);
                if batch.iter().any(|m| tracked(m).is_some()) {
                    fire = Some(tick);
                }
                for msg in &batch {
                    if msg.is(Opcode::HealthImpact)
                        && let Ok(hit) = ImpactBody::read_body(&msg.body)
                        && hit.source == 1500
                        && hit.operand < 0.
                    {
                        hits.push((hit.target, tick - fire.unwrap()));
                    }
                }
                sent.extend(batch);
            }
            let applied: Vec<_> = sent
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let b = grant(m)?.prefix;
                    (b.source == 1500 && b.definition == Def::Stunned.as_raw()).then_some((i, b))
                })
                .collect();
            assert_eq!(
                applied.len(),
                5,
                "{applied:?} expected {expected:?}: {hits:?}"
            );
            for (actor, n) in &expected {
                let (i, b) = applied.iter().find(|(_, b)| b.target == *actor).unwrap();
                assert_eq!(b.duration_bits, grant(&f[n]).unwrap().prefix.duration_bits);
                let anchor = PositionBody::read_body(&sent[i + 1].body).unwrap();
                let at = correction(&f, n + 1);
                assert!(
                    (anchor.x - at.x).hypot(anchor.y - at.y) < 0.25,
                    "#{n} {anchor:?} vs {at:?}"
                );
                assert!(sent[*i + 2].is(Opcode::CancelAbility));
            }
            assert_eq!(
                hits,
                [(expected[3].0, 2), (expected[0].0, 2), (expected[4].0, 4)]
            );
        },
    );
}

#[tokio::test]
async fn amael_super_punch_interruption_cancels_windup_or_ready_without_a_dash() {
    use halcyon_sim::{AbilitySlot, CastTarget, Command};
    let f = fixture(2);
    for elapsed in [6, 22] {
        // b98d3255 #9391 is a Lance stun. Koshka C gives the same hostile
        // control without a wall, isolating the victim's cleanup sequence.
        aral_with_opponent(
            EntityTemplate::Amael,
            Some(EntityTemplate::Koshka),
            |r, rx| {
                super_punch(r, 3, true);
                let grant_log = advance(r, rx, elapsed);
                let control = pose_instances(&grant_log, Def::AmaelAChargeControl)[0];
                let stage = if elapsed == 6 {
                    Def::AmaelACharging
                } else {
                    Def::AmaelACharged
                };
                let id = pose_instances(&grant_log, stage)[0];
                r.world.entities.set_ability_ranks(1, [1, 1, 1]);
                r.world.entities.set_energy(1, 400.);
                r.world
                    .command(
                        2,
                        Command::Cast {
                            slot: AbilitySlot::C,
                            target: CastTarget::Entity(1),
                        },
                    )
                    .unwrap();
                let sent = advance(r, rx, 16);
                let k = sent
                    .iter()
                    .position(|m| {
                        grant(m).is_some_and(|b| {
                            b.prefix.target == 1500 && b.prefix.definition == Def::Stunned.as_raw()
                        })
                    })
                    .unwrap_or_else(|| panic!("{:?}", trace(&sent)));
                assert!(sent[k + 1].is(Opcode::MoveToCorrection));
                for (offset, instance) in [control, id].into_iter().enumerate() {
                    assert!(sent[k + 2 + offset].is(Opcode::CancelBuff));
                    assert_eq!(
                        sent[k + 2 + offset].buff_mutation().unwrap().instance,
                        instance
                    );
                }
                assert_eq!(cooldown(&sent[k + 4]), cooldown(&f[&9395]));
                for offset in 0..11 {
                    let read = |m: &Message| {
                        halcyon_protocol::CancelAbilityBody::read_exact_or_padded(&m.body).unwrap()
                    };
                    assert!(sent[k + 5 + offset].is(Opcode::CancelAbility));
                    assert_eq!(read(&sent[k + 5 + offset]), read(&f[&(9396 + offset)]));
                }
                assert!(!sent.iter().any(|m| tracked(m).is_some()));
                let reconnect = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0);
                for def in [
                    Def::AmaelAChargeControl,
                    Def::AmaelACharging,
                    Def::AmaelACharged,
                ] {
                    assert!(pose_instances(&reconnect, def).is_empty());
                }
            },
        );
    }
}
