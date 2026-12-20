//! ARAL 04. Reconstruct target requests from the twenty recorded 0415s.
use super::*;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffDefinition as Def, ImpactBody, LevelUpBody,
    PlayTargetAbilityBody,
};
use halcyon_sim::BasicItem;

type Samples = BTreeMap<usize, Message>;

fn samples() -> Samples {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/ardan_vanguard.tsv"
    ))
    .map(|(_, index, msg)| (index, msg))
    .collect()
}

fn position(msg: &Message) -> Position {
    assert!(msg.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&msg.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn marker(msg: &Message, original: &Message) -> u32 {
    let actual = grant(msg).unwrap_or_else(|| panic!("expected buff, got {msg:?}"));
    let mut expected = grant(original).unwrap();
    expected.prefix.instance = actual.prefix.instance;
    assert_eq!(
        (actual.prefix, actual.extras),
        (expected.prefix, expected.extras)
    );
    actual.prefix.instance
}

fn equip(r: &mut Room, health: f32) {
    use BasicItem::*;
    let items: &[_] = match health {
        200. => &[Lifespring],
        500. => &[FountainOfRenewal, TravelBoots],
        650. => &[FountainOfRenewal, TravelBoots, ReflexBlock],
        1650. => &[FountainOfRenewal, Crucible, SeraphicShell, WarTreads],
        _ => panic!("unrecognized inventory HP: {health}"),
    };
    r.world.entities.set_gold(0, 30_000);
    let home = r.world.entities.position(2);
    r.world.entities.set_position(0, home);
    for &item in items {
        r.world.purchase(1, item).unwrap();
    }
}

fn wound(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) {
    // #6954 and #97085 are 29 on Karas before #7150 and #97189.
    let home = r.world.entities.position(3);
    r.world.entities.set_position(1, home);
    r.world.entities.set_gold(1, 5000);
    r.world.purchase(2, BasicItem::PoisonedShiv).unwrap();
    for i in [1, 4] {
        r.world.entities.set_position(i, Position { x: 0., y: 4. });
    }
    r.world.command(2, Command::Attack(5)).unwrap();
    for _ in 0..30 {
        advance(r, rx, 1);
        if r.world.aral_mortal_wounds().any(|w| w.target == 5) {
            r.world.command(2, Command::Stop).unwrap();
            return;
        }
    }
    panic!("missing wound on ally");
}

fn cast(r: &mut Room, target: u32) {
    let request = RequestTargetAbilityBody {
        target,
        selector: 0,
    }
    .encode_padded();
    assert!(r.receive(0, 0, request).unwrap().is_empty());
    assert!(r.seats[0].native_abilities.catalog_cast.is_some());
}

fn recipient(f: &Samples, i: usize, origin: Position) -> Position {
    match i {
        10663 => {
            assert_eq!(position(&f[&10619]), position(&f[&10765]));
            position(&f[&10619])
        }
        93426 => position(&f[&93431]),
        _ => {
            // The other five moving recipients have no simultaneous
            // position sample. Reconstruct the aim using the offset
            // independently determined by #10666 and #93429.
            let [x, _, y] = f[&(i + 3)].forced_move().unwrap().destination;
            let length = (x - origin.x).hypot(y - origin.y);
            Position {
                x: x + (x - origin.x) * 2.1 / length,
                y: y + (y - origin.y) * 2.1 / length,
            }
        }
    }
}

#[tokio::test]
async fn ardan_vanguard_all_twenty_plays_restore_the_observed_barriers_at_landing() {
    let f = samples();
    let mut counts = [0; 2];
    let mut rank = 0;
    let mut health = 0.;
    for (&i, msg) in &f {
        if msg.is(Opcode::GrantAbility) {
            rank += 1;
        }
        if let Some(delta) = AttributeChange::read(msg) {
            health += delta.value;
        }
        if !msg.is(Opcode::PlayTargetAbility) {
            continue;
        }
        let play = PlayTargetAbilityBody::read_exact_or_padded(&msg.body).unwrap();
        let ally = play.actor != play.target;
        counts[usize::from(ally)] += 1;
        let (&land, _) = f
            .range(i..)
            .find(|(_, m)| {
                grant(m).is_some_and(|b| b.prefix.definition == Def::ArdanSpeedBoost.as_raw())
            })
            .unwrap();
        aral_with_opponent(
            EntityTemplate::Ardan,
            Some(EntityTemplate::Rona),
            |r, rx| {
                equip(r, health);
                // A fresh room still has both outer towers. Keep their
                // attacks out of the unconsumed-barrier expiry check.
                for j in 0..r.world.entities.len() {
                    let actor = &r.world.entities[j];
                    if actor.kind == Kind::Tower && actor.team == 1 {
                        r.world.entities.set_position(j, Position { x: 65., y: 4. });
                    }
                }
                if let Some(wounded) = match i {
                    7101 => Some(6954),
                    97097 => Some(97085),
                    _ => None,
                } {
                    let observed = grant(&f[&wounded]).unwrap().prefix;
                    assert_eq!(
                        (observed.target, observed.definition),
                        (play.target, Def::MortalWound.as_raw())
                    );
                    wound(r, rx);
                }
                r.world.entities.set_ability_ranks(0, [rank, 3, 1]);
                let origin = position(&f[&(i + 1)]);
                r.world.entities.set_position(0, origin);
                r.world.entities.set_position(1, Position { x: 42., y: 4. });
                if ally {
                    r.world.entities.set_position(4, recipient(&f, i, origin));
                    declare_victim(r, 4, 20);
                }
                advance(r, rx, 1);
                cast(r, if ally { play.target } else { u32::MAX });
                let sent = advance(r, rx, 14);
                let mut plays = sent.iter().enumerate().filter(|(_, m)| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_body(&m.body).is_ok_and(|p| p.actor == 1500)
                });
                let (at, played) = plays.next().unwrap_or_else(|| panic!("no play for #{i}"));
                assert!(plays.next().is_none(), "duplicate play for #{i}");
                assert_eq!(
                    PlayTargetAbilityBody::read_body(&played.body).unwrap(),
                    play
                );
                assert_eq!(position(&sent[at + 1]), origin);
                marker(&sent[at + 2], &f[&(i + 2)]);
                if ally {
                    let dash = sent[at + 3]
                        .forced_move()
                        .unwrap_or_else(|| panic!("no dash after #{i}: {:?}", sent[at + 3]));
                    let sample = f[&(i + 3)].forced_move().unwrap();
                    assert_eq!(
                        (dash.actor, dash.mode, dash.speed),
                        (sample.actor, sample.mode, sample.speed)
                    );
                    near(dash.destination, sample.destination);
                    assert_eq!(position(&sent[at + 4]), origin);
                } else {
                    assert!(
                        !sent
                            .iter()
                            .filter_map(Message::forced_move)
                            .any(|d| d.actor == 1500)
                    );
                }
                let grants: Vec<_> = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(n, m)| {
                        let b = grant(m)?.prefix;
                        (b.source == 1500
                            && matches!(
                                Def::from_raw(b.definition),
                                Some(Def::ArdanSpeedBoost | Def::ArdanBarrier)
                            ))
                        .then_some(n)
                    })
                    .collect();
                assert_eq!(grants.len(), 2, "#{i}");
                let n = grants[0];
                assert_eq!(grants[1], n + 1);
                assert!(n >= at + if ally { 5 } else { 3 });
                let speed = marker(&sent[n], &f[&land]);
                let guard = marker(&sent[n + 1], &f[&(land + 1)]);
                assert_ne!(speed, guard);
                let actual = ResourceChange::read(&sent[n + 2])
                    .unwrap_or_else(|| panic!("no shield after #{land}: {:?}", sent[n + 2]));
                let mut expected = ResourceChange::read(&f[&(land + 2)]).unwrap();
                assert!(
                    (actual.value - expected.value).abs() < 0.0001,
                    "#{i} {actual:?} vs {expected:?}"
                );
                expected.value = actual.value;
                assert_eq!(actual, expected);
                let tail = advance(r, rx, 2 * TICK_HZ);
                assert!(
                    !tail.iter().filter_map(Message::buff_mutation).any(|end| {
                        end.target == play.target && [speed, guard].contains(&end.instance)
                    }),
                    "unclean expiry for #{i}"
                );
                let debit = tail
                    .iter()
                    .filter_map(ResourceChange::read)
                    .find(|c| c.actor == play.target && c.resource() == ActorResource::Barrier)
                    .unwrap_or_else(|| panic!("missing shield expiry for #{i}"));
                assert_eq!(debit.value, -actual.value);
                // Seven of the recorded barriers have an undamaged expiry.
                if let Some(observed) = f
                    .range(land + 3..)
                    .take_while(|(_, m)| !m.is(Opcode::PlayTargetAbility))
                    .filter_map(|(_, m)| ResourceChange::read(m))
                    .find(|c| c.resource() == ActorResource::Barrier && c.value < 0.)
                {
                    assert_eq!(debit, observed, "#{i}");
                }
            },
        );
    }
    assert_eq!(counts, [13, 7]);
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|h| h.source == 1500 && h.operand < 0.)
}

// Give each victim its recorded level and infusion strength. At #66395
// Ringo has level 12 but his #64131 infusion was consumed at level 11.
fn prepare_victim(r: &mut Room, f: &Samples, i: usize, target: u32) {
    let mut level = 4;
    let mut infusion = None;
    for (_, m) in f.range(..i) {
        if m.is(Opcode::LevelUp) {
            let up = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
            if up.actor == target {
                level += up.operand as u8;
            }
        }
        if let Some(b) = grant(m).filter(|b| b.prefix.target == target) {
            match Def::from_raw(b.prefix.definition) {
                Some(Def::CrystalInfusion) => infusion = Some((level, BasicItem::CrystalInfusion)),
                Some(Def::WeaponInfusion) => infusion = Some((level, BasicItem::WeaponInfusion)),
                _ => {}
            }
        }
    }
    let home = r.world.entities.position(3);
    r.world.entities.set_position(1, home);
    r.world.entities.set_gold(1, 5000);
    r.world.entities.set_xp(1, 0.);
    for current in 4..=level {
        assert_eq!(r.world.entities.level(1), current);
        if let Some((_, item)) = infusion.filter(|(l, _)| *l == current) {
            let instance = r.world.purchase(2, item).unwrap().granted.instance;
            r.world
                .command(2, Command::ConsumeInfusion { instance })
                .unwrap();
        }
        if current < level {
            let needed = r.world.native_xp_required(current).unwrap();
            r.world.award_mode_pace(0, needed);
        }
    }
}

#[tokio::test]
async fn ardan_vanguard_restores_all_recorded_impacts_and_their_source_markers() {
    // Isolate each hit in the same part of the lane. The full play tests
    // separately cover movement, group ordering, range, and view projection.
    let f = samples();
    let mut rank = 0;
    let mut totals = [0; 2];
    for (&i, m) in &f {
        if m.is(Opcode::GrantAbility) {
            rank += 1;
        }
        let Some(mut expected) = hit(m) else { continue };
        let opponent = match expected.target {
            1501 => Some(EntityTemplate::Rona),
            1502 => Some(EntityTemplate::Lorelai),
            1503 => Some(EntityTemplate::Ringo),
            _ => None,
        };
        totals[usize::from(opponent.is_some())] += 1;
        aral_with_opponent(EntityTemplate::Ardan, opponent, |r, rx| {
            let victim = if opponent.is_some() {
                prepare_victim(r, &f, i, expected.target);
                1
            } else {
                r.world.tick = 15 * TICK_HZ - 1;
                r.world.entities.set_position(1, Position { x: 55., y: 4. });
                advance(r, rx, 1);
                r.world
                    .entities
                    .iter()
                    .position(|e| e.kind == Kind::Minion && e.team == 1)
                    .unwrap()
            };
            let pos = r.world.entities.position(0);
            r.world.entities.set_position(victim, pos);
            if victim != 1 {
                declare_victim(r, victim, 57);
            }
            r.world.entities.set_ability_ranks(0, [rank, 3, 1]);
            cast(r, 1500);
            let sent = advance(r, rx, 3);
            let hits: Vec<_> = sent
                .iter()
                .enumerate()
                .filter_map(|(k, m)| hit(m).map(|h| (k, h)))
                .collect();
            assert_eq!(hits.len(), 1, "#{i}");
            let (k, actual) = hits[0];
            let target = u32::from(wire_id(r.world.entities[victim].id));
            let slow = f
                .range(..i)
                .rev()
                .find_map(|(_, m)| {
                    grant(m).filter(|b| {
                        b.prefix.definition == Def::ArdanASlow.as_raw()
                            && b.prefix.target == expected.target
                    })
                })
                .unwrap();
            let mut marker = slow.prefix;
            marker.target = target;
            let applied = grant(&sent[k - if opponent.is_some() { 3 } else { 1 }]).unwrap();
            marker.instance = applied.prefix.instance;
            assert_eq!(
                (applied.prefix, applied.extras),
                (marker, slow.extras),
                "#{i}"
            );
            if opponent.is_some() {
                for back in [2, 1] {
                    let mut original = grant(&f[&(i - back)]).unwrap().prefix;
                    let observed = grant(&sent[k - back]).unwrap().prefix;
                    if original.source == expected.target {
                        original.source = target;
                    }
                    if original.target == expected.target {
                        original.target = target;
                    }
                    original.instance = observed.instance;
                    assert_eq!(observed, original, "#{i}");
                }
            }
            // Includes four infused targets. In #93526 even one ULP of
            // drift in the sum of the three 041C groups changes the hit.
            expected.target = target;
            assert_eq!(actual, expected, "#{i}");
        });
    }
    assert_eq!(totals, [12, 20]);
}

#[tokio::test]
async fn ardan_vanguard_marks_an_enemy_camera_without_damaging_it() {
    let f = samples();
    aral(EntityTemplate::Ardan, |r, rx| {
        let camera = spawn(&f[&26939]).unwrap();
        let point = Position {
            x: camera.position[0],
            y: camera.position[2],
        };
        let start = position(&f[&33402]);
        let ally = recipient(&f, 33401, start);
        r.world.entities.set_ability_ranks(0, [2, 3, 1]);
        r.world.entities.set_position(0, start);
        r.world.entities.set_position(4, ally);
        declare_victim(r, 4, 20);
        r.world.entities.set_position(1, point);
        r.world.entities.set_position(2, point);
        r.world
            .command(
                2,
                Command::DeployVisionTotem {
                    point,
                    instance: halcyon_sim::AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        let deployed = *r.world.vision_devices().next().unwrap();
        let visible = advance(r, rx, 4);
        assert!(r.world.sees_scout_cam(0, &deployed));
        let declaration = visible
            .iter()
            .filter_map(spawn)
            .find(|b| b.actor == u32::from(wire_id(deployed.id)))
            .expect("camera not declared");
        assert_eq!(declaration.template, camera.template);
        r.world.entities.set_position(
            1,
            Position {
                x: point.x + 4.,
                y: point.y,
            },
        );
        cast(r, 1504);
        let sent = advance(r, rx, 8);
        let mut slows = sent
            .iter()
            .filter_map(grant)
            .filter(|b| b.prefix.definition == Def::ArdanASlow.as_raw());
        let observed = slows.next().expect("missing 520 on camera").prefix;
        assert!(slows.next().is_none());
        let mut expected = grant(&f[&33409]).unwrap().prefix;
        assert_eq!(expected.target, camera.actor);
        expected.target = u32::from(wire_id(deployed.id));
        expected.instance = observed.instance;
        assert_eq!(observed, expected);
        assert!(sent.iter().all(|m| hit(m).is_none()));
        assert_eq!(
            r.world
                .vision_devices()
                .next()
                .unwrap()
                .cam_health(r.world.tick),
            deployed.cam_health(r.world.tick)
        );
    });
}

#[tokio::test]
async fn ardan_vanguard_hero_hit_keeps_the_slow_and_both_reveals_with_the_damage() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Rona),
        |r, rx| {
            equip(r, 200.);
            r.world.entities.set_ability_ranks(0, [1, 3, 0]);
            let pos = position(&f[&3764]);
            r.world.entities.set_position(0, pos);
            r.world.entities.set_position(1, pos);
            let mut victim = watch_from(r, 1);
            r.visible[1].extend([1, 2]);
            cast(r, 1500);
            let sent = advance(r, rx, 3);
            let mut received = Vec::new();
            while let Ok(batch) = victim.try_recv() {
                received.extend(batch.into_records());
            }
            for batch in [sent, received] {
                let at = batch.iter().position(|m| hit(m).is_some()).unwrap();
                for (n, expected) in (3769..=3771).enumerate() {
                    marker(&batch[at - 3 + n], &f[&expected]);
                }
                let actual = hit(&batch[at]).unwrap();
                let mut sample = hit(&f[&3772]).unwrap();
                assert!(
                    (actual.operand - sample.operand).abs() < 0.001,
                    "{actual:?} vs {sample:?}"
                );
                sample.operand = actual.operand;
                assert_eq!(actual, sample);
                assert_eq!(
                    batch
                        .iter()
                        .filter_map(grant)
                        .filter(|b| {
                            b.prefix.source == 1500 && b.prefix.definition == Def::Revealed.as_raw()
                        })
                        .count(),
                    1
                );
            }
        },
    );
}

#[tokio::test]
async fn ardan_vanguard_slows_every_target_before_the_first_minion_or_hero_impact() {
    let f = samples();
    aral(EntityTemplate::Ardan, |r, rx| {
        equip(r, 200.);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        let mut minions = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.kind == Kind::Minion && e.team == 1).then_some(i));
        let victims = [minions.next().unwrap(), minions.next().unwrap(), 3, 1];
        r.world.entities.set_ability_ranks(0, [2, 3, 0]);
        let pos = position(&f[&14057]);
        r.world.entities.set_position(0, pos);
        for (n, &i) in victims.iter().enumerate() {
            r.world.entities.set_position(i, pos);
            r.world.entities.set_order(i, Command::Stop);
            declare_victim(r, i, [53, 54, 19, 17][n]);
        }
        let outside = Position {
            x: pos.x - 7.,
            y: pos.y,
        };
        r.world.entities.set_position(5, outside);
        declare_victim(r, 5, 21);
        cast(r, 1500);
        let sent = advance(r, rx, 3);
        let slows: Vec<_> = sent
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let b = grant(m)?.prefix;
                (b.definition == Def::ArdanASlow.as_raw()).then_some((i, b))
            })
            .collect();
        let hits: Vec<_> = sent
            .iter()
            .enumerate()
            .filter_map(|(i, m)| hit(m).map(|h| (i, h)))
            .collect();
        assert_eq!((slows.len(), hits.len()), (4, 4));
        assert!(slows[3].0 < hits[0].0);
        for (n, &(at, slow)) in slows.iter().enumerate() {
            let original = grant(&f[&(14062 + n)]).unwrap().prefix;
            assert_eq!(
                (slow.source, slow.duration_bits),
                (original.source, original.duration_bits)
            );
            assert_eq!(slow.target, hits[n].1.target);
            assert_eq!(at, slows[0].0 + n);
        }
        for (n, sample) in [14066, 14067].into_iter().enumerate() {
            let mut expected = hit(&f[&sample]).unwrap();
            expected.target = hits[n].1.target;
            assert_eq!(hits[n].1, expected);
        }
        assert_eq!(hits[0].0, slows[3].0 + 1);
        assert_eq!(hits[1].0, hits[0].0 + 1);
        marker(&sent[hits[2].0 - 2], &f[&14068]);
        marker(&sent[hits[2].0 - 1], &f[&14069]);
        assert_eq!([hits[2].1.target, hits[3].1.target], [1503, 1501]);
    });
}

#[tokio::test]
async fn ardan_vanguard_slow_is_cleansed_independently_of_the_two_self_buffs() {
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Lorelai),
        |r, rx| {
            r.world.entities.set_ability_ranks(0, [1, 3, 0]);
            cast(r, 1500);
            let sent = advance(r, rx, 4);
            let mut slows = sent.iter().filter_map(grant).filter(|b| {
                b.prefix.target == 1501
                    && matches!(
                        Def::from_raw(b.prefix.definition),
                        Some(Def::ArdanASlow | Def::Slow)
                    )
            });
            let slow = slows.next().unwrap().prefix;
            assert_eq!(
                (slow.source, slow.definition),
                (1500, Def::ArdanASlow.as_raw())
            );
            assert!(slows.next().is_none());
            cleanse_with_waterwall(r, rx, slow);
            let live = r.world.active_actor_buffs(1);
            for kind in [
                halcyon_sim::SimBuffKind::ArdanVanguardSpeed,
                halcyon_sim::SimBuffKind::ArdanVanguard,
            ] {
                assert_eq!(live.iter().filter(|b| b.kind == kind).count(), 1);
            }
        },
    );
}
